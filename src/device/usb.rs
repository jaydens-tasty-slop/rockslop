//! Raw bulk pipes to a USB interface (libusb via rusb, statically linked).
//! Reads are a byte stream: one bulk read may return a data phase and the
//! status that follows it together (both ROMs do this).

use crate::err;
use rusb::{Context, DeviceHandle, Direction, TransferType, UsbContext};
use std::time::{Duration, Instant};

pub struct Link {
    h: DeviceHandle<Context>,
    iface: u8,
    ep_in: u8,
    ep_out: u8,
    mps: usize,
    pending: Vec<u8>,
    /// the port's courtesy lock, if it has one: let go after the handle
    _port: Option<std::sync::Arc<port_lock::Held>>,
}

/// Per-port courtesy locks: other tools on a test bench (auto-rockbox)
/// keep `/tmp/auto-rockbox-usb-<bus>-<ports>.lock` for each port they
/// drive. A link to a port holds that file's lock exclusively while it is
/// open, if the file exists (it is made only where rockslop is kept to one
/// port: `lock_port`). A link opened
/// again while an older one lives shares the hold: one per port per
/// process.
#[cfg(unix)]
mod port_lock {
    use std::collections::BTreeMap;
    use std::os::unix::io::AsRawFd;
    use std::sync::{Arc, Mutex, Weak};

    #[derive(Debug)]
    pub struct Held(#[allow(dead_code)] std::fs::File);

    static HELD: Mutex<BTreeMap<String, Weak<Held>>> = Mutex::new(BTreeMap::new());

    /// Ok(None): the port has no lock file. Err: another tool holds it.
    pub fn take(port: &str) -> Result<Option<Arc<Held>>, String> {
        let p = format!("/tmp/auto-rockbox-usb-{port}.lock");
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = held.get(&p).and_then(Weak::upgrade) {
            return Ok(Some(h));
        }
        let Ok(f) = std::fs::File::open(&p) else { return Ok(None) };
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(super::held(&p));
        }
        let h = Arc::new(Held(f));
        held.retain(|_, w| w.strong_count() > 0);
        held.insert(p, Arc::downgrade(&h));
        Ok(Some(h))
    }
}

#[cfg(not(unix))]
mod port_lock {
    pub struct Held;

    pub fn take(_port: &str) -> Result<Option<std::sync::Arc<Held>>, String> {
        Ok(None)
    }
}

/// `port`'s lock for a whole job, the player's restart and its card
/// included; the file is made if there is none. None where there are no
/// such locks.
#[cfg(unix)]
pub fn lock_port(port: &str) -> Result<PortLock, String> {
    if let Some(h) = port_lock::take(port)? {
        return Ok(PortLock(Some(h)));
    }
    // (made by another tool meanwhile: it's there, then)
    let _ = std::fs::OpenOptions::new().write(true).create_new(true).open(format!("/tmp/auto-rockbox-usb-{port}.lock"));
    match port_lock::take(port)? {
        Some(h) => Ok(PortLock(Some(h))),
        None => Err(err!(E206, "could not make the lock file for USB port {port} in /tmp")),
    }
}

/// A port held (`lock_port`).
pub struct PortLock(#[allow(dead_code)] Option<std::sync::Arc<port_lock::Held>>);

/// Another tool holds the player: `lock` is the lock file it holds.
pub fn held(lock: &str) -> String {
    err!(E205, "another tool holds the player ({lock})")
}

/// The one port rockslop may look at (`5-3.1.1`, Linux's name for it), for
/// a test bench with several players alike on it: devices and disks on any
/// other port are as if unplugged. Set to anything that is no port, it
/// matches none.
pub const PORT_VAR: &str = "ROCKSLOP_USB_PORT";

pub fn only_port() -> Option<String> {
    #[cfg(test)]
    if let Some(p) = super::bench::only_port() {
        return Some(p);
    }
    std::env::var_os(PORT_VAR).map(|p| p.to_string_lossy().into_owned())
}

/// Whether a device on `port` may be looked at (`PORT_VAR`).
pub fn wanted(port: Option<&str>) -> bool {
    only_port().is_none_or(|p| port == Some(p.as_str()))
}

/// Whether `p` names a port: a bus, a dash, and hub ports with dots.
pub fn is_port(p: &str) -> bool {
    let num = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    p.split_once('-').is_some_and(|(bus, ports)| num(bus) && ports.split('.').all(num))
}

/// The devices on the bus, those on a port rockslop may look at.
fn devices() -> rusb::Result<Vec<rusb::Device<Context>>> {
    Ok(ctx().devices()?.iter().filter(|d| wanted(port_name(d).as_deref())).collect())
}

/// A device's port, as Linux names it in sysfs: "5-3.1.4".
fn port_name(d: &rusb::Device<Context>) -> Option<String> {
    let ports = d.port_numbers().ok().filter(|p| !p.is_empty())?;
    Some(format!("{}-{}", d.bus_number(), ports.iter().map(u8::to_string).collect::<Vec<_>>().join(".")))
}

thread_local! {
    static CTX: Context = Context::new().expect("libusb init");
}

pub fn ctx() -> Context {
    CTX.with(|c| c.clone())
}

/// A vendor id of the chips rockslop knows, or of its Rockbox builds.
pub fn ours(vid: u16) -> bool {
    matches!(vid, 0x301a | 0x10d6 | 0x1209)
}

/// One of our devices on the bus.
#[derive(Clone, Debug)]
pub struct Attached {
    pub vid: u16,
    pub pid: u16,
    /// this process can open it
    pub ok: bool,
    /// its USB serial: the SL6801 and SL6806 share 301a:2800 and tell
    /// their modes apart only by it
    pub serial: Option<String>,
}

thread_local! {
    /// Serials by (bus, address), and when they were asked for.
    static SERIALS: std::cell::RefCell<std::collections::HashMap<(u8, u8), (Option<String>, Instant)>> = Default::default();
}

/// A device's serial, from the kernel's copy where there is one (Linux:
/// no request reaches the device, no permission needed), else asked once
/// per arrival; a download mode that gave none is asked again now and then,
/// as only the serial tells its chip.
fn serial_of(d: &rusb::Device<Context>, desc: &rusb::DeviceDescriptor) -> Option<String> {
    let key = (d.bus_number(), d.address());
    let shared = (desc.vendor_id(), desc.product_id()) == (super::yp3::VID, super::yp3::PID_ROM);
    if let Some((s, t)) = SERIALS.with(|m| m.borrow().get(&key).cloned()) {
        if s.is_some() || !shared || t.elapsed() < Duration::from_secs(2) {
            return s;
        }
    }
    let mut s = None;
    if cfg!(target_os = "linux") {
        if let Ok(ports) = d.port_numbers() {
            let path = format!("/sys/bus/usb/devices/{}-{}/serial", d.bus_number(), ports.iter().map(u8::to_string).collect::<Vec<_>>().join("."));
            s = std::fs::read_to_string(path).ok().map(|t| t.trim().to_string());
        }
    }
    if s.is_none() && desc.serial_number_string_index().is_some() {
        s = d.open().ok().and_then(|h| h.read_serial_number_string_ascii(desc).ok());
    }
    SERIALS.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 64 {
            m.clear();
        }
        m.insert(key, (s.clone(), Instant::now()));
    });
    s
}

/// Every attached device of ours.
pub fn list() -> Vec<Attached> {
    #[cfg(test)]
    if let Some(l) = super::bench::list() {
        return l;
    }
    let mut out: Vec<Attached> = match devices() {
        Ok(devs) => devs
            .into_iter()
            .filter_map(|d| {
                let desc = d.device_descriptor().ok()?;
                let (vid, pid) = (desc.vendor_id(), desc.product_id());
                ours(vid).then(|| Attached { vid, pid, ok: d.open().is_ok() || via_disk(vid, pid), serial: serial_of(&d, &desc) })
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    for (vid, pid, serial) in from_windows(&windows_ids()) {
        match out.iter_mut().find(|o| (o.vid, o.pid) == (vid, pid) && (serial.is_none() || o.serial.is_none() || o.serial == serial)) {
            Some(o) => o.serial = o.serial.take().or(serial),
            None => out.push(Attached { vid, pid, ok: false, serial }),
        }
    }
    out
}

/// Our devices among Windows' instance IDs: (vid, pid, serial). The ID ends
/// in the serial, where there is one.
fn from_windows(ids: &[String]) -> Vec<(u16, u16, Option<String>)> {
    ids.iter()
        .filter_map(|id| {
            let (vid, pid) = device_ids(id).filter(|(v, _)| ours(*v))?;
            Some((vid, pid, id.rsplit('\\').next().filter(|s| !s.contains('&')).map(str::to_string)))
        })
        .collect()
}

/// The serials libusb couldn't read, from Windows' instance IDs: it can't
/// open a player on Windows' own disk driver, and only the serial tells its
/// chip and mode. Two with the same ids get one each.
fn fill_serials(all: &mut [Plugged], ids: &[String]) {
    for (vid, pid, serial) in from_windows(ids) {
        let alike = |p: &&mut Plugged| (p.vid, p.pid) == (vid, pid);
        if serial.is_none() || all.iter_mut().filter(alike).any(|p| p.serial == serial) {
            continue;
        }
        if let Some(p) = all.iter_mut().filter(alike).find(|p| p.serial.is_none()) {
            p.serial = serial;
        }
    }
}

/// Any device on the bus, ours or not (the unknown-player path): its ids,
/// and the strings it names itself by.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Plugged {
    /// where it sits (bus, address): a device plugged in again is new
    pub at: (u8, u8),
    pub vid: u16,
    pub pid: u16,
    pub serial: Option<String>,
    pub maker: Option<String>,
    pub product: Option<String>,
    /// an Actions download mode's chip id, where it was read
    pub chip: Option<u16>,
}

impl Plugged {
    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vid, self.pid)
    }

    /// Its maker's and product's names, as far as it gives them.
    pub fn names(&self, sep: &str) -> String {
        [&self.maker, &self.product].into_iter().flatten().map(String::as_str).collect::<Vec<_>>().join(sep)
    }

    /// Its ids, names and serial, on one line.
    pub fn describe(&self) -> String {
        let mut s = self.id();
        for (a, b) in [("", self.names(" / ")), ("serial ", self.serial.clone().unwrap_or_default())] {
            if !b.is_empty() {
                s += &format!("  {a}{b}");
            }
        }
        s
    }
}

thread_local! {
    /// Maker and product by (bus, address): read once per arrival.
    static NAMES: std::cell::RefCell<std::collections::HashMap<(u8, u8), (Option<String>, Option<String>)>> = Default::default();
}

/// A device's maker and product strings: from the kernel's copy where
/// there is one (Linux), else asked once per arrival.
fn names_of(d: &rusb::Device<Context>, desc: &rusb::DeviceDescriptor) -> (Option<String>, Option<String>) {
    let key = (d.bus_number(), d.address());
    if let Some(n) = NAMES.with(|m| m.borrow().get(&key).cloned()) {
        return n;
    }
    let mut n = (None, None);
    let sysfs = d.port_numbers().ok().filter(|_| cfg!(target_os = "linux")).map(|ports| {
        format!("/sys/bus/usb/devices/{}-{}", d.bus_number(), ports.iter().map(u8::to_string).collect::<Vec<_>>().join("."))
    });
    if let Some(dir) = sysfs {
        let read = |f: &str| std::fs::read_to_string(format!("{dir}/{f}")).ok().map(|t| t.trim().to_string());
        n = (read("manufacturer"), read("product"));
    } else if let Ok(h) = d.open() {
        n = (h.read_manufacturer_string_ascii(desc).ok(), h.read_product_string_ascii(desc).ok());
    }
    NAMES.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 128 {
            m.clear();
        }
        m.insert(key, n.clone());
    });
    n
}

/// Every device on the bus but hubs.
pub fn all() -> Vec<Plugged> {
    #[cfg(test)]
    if let Some(l) = super::bench::all() {
        return l;
    }
    let Ok(devs) = devices() else { return Vec::new() };
    let mut all: Vec<Plugged> = devs
        .into_iter()
        .filter_map(|d| {
            let desc = d.device_descriptor().ok()?;
            if desc.class_code() == 0x09 {
                return None;
            }
            let (maker, product) = names_of(&d, &desc);
            Some(Plugged {
                at: (d.bus_number(), d.address()),
                vid: desc.vendor_id(),
                pid: desc.product_id(),
                serial: serial_of(&d, &desc),
                maker,
                product,
                chip: None,
            })
        })
        .collect();
    fill_serials(&mut all, &windows_ids());
    all
}

/// A device's descriptors, for triage's archive: from the system's copy,
/// nothing is opened.
pub fn descriptors(p: &Plugged) -> Option<String> {
    #[cfg(test)]
    if super::bench::on() {
        return Some("simulated\n".into());
    }
    let d = devices().ok()?.into_iter().find(|d| (d.bus_number(), d.address()) == p.at)?;
    let desc = d.device_descriptor().ok()?;
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ");
    let mut s = format!(
        "device {:04x}:{:04x} release {} usb {} class {:02x}/{:02x}/{:02x} ep0 {} configurations {} speed {:?}\n",
        desc.vendor_id(), desc.product_id(), desc.device_version(), desc.usb_version(), desc.class_code(), desc.sub_class_code(),
        desc.protocol_code(), desc.max_packet_size(), desc.num_configurations(), d.speed()
    );
    for i in 0..desc.num_configurations() {
        let Ok(c) = d.config_descriptor(i) else {
            s += &format!("configuration {i}: not readable\n");
            continue;
        };
        s += &format!("configuration {} power {} mA extra [{}]\n", c.number(), c.max_power(), hex(c.extra()));
        for a in c.interfaces().flat_map(|i| i.descriptors().collect::<Vec<_>>()) {
            s += &format!("  interface {}.{} class {:02x}/{:02x}/{:02x} extra [{}]\n", a.interface_number(), a.setting_number(), a.class_code(), a.sub_class_code(), a.protocol_code(), hex(a.extra()));
            for e in a.endpoint_descriptors() {
                s += &format!("    endpoint {:02x} {:?} {} bytes interval {}\n", e.address(), e.transfer_type(), e.max_packet_size(), e.interval());
            }
        }
    }
    Some(s)
}

/// Linux: the disks on a device, by the kernel's copy: name and size.
/// (Asking the player itself would take a mounted card from under the
/// system.)
#[cfg(target_os = "linux")]
pub fn disks(p: &Plugged) -> Vec<String> {
    use std::path::Path;
    let dirs = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let read = |d: &Path, f: &str| std::fs::read_to_string(d.join(f)).unwrap_or_default().trim().to_string();
    let here = |d: &Path| (read(d, "busnum").parse(), read(d, "devnum").parse()) == (Ok(p.at.0), Ok(p.at.1));
    let Some(dev) = dirs(Path::new("/sys/bus/usb/devices")).into_iter().find(|d| here(d)) else { return Vec::new() };
    let mut out = Vec::new();
    let mut at = vec![(dev, 0)];
    while let Some((d, deep)) = at.pop() {
        for e in dirs(&d) {
            let blocks = dirs(&e.join("block"));
            for b in &blocks {
                out.push(format!("{} / {} / {}, {} blocks of 512 bytes", read(&e, "vendor"), read(&e, "model"), read(&e, "rev"), read(b, "size")));
            }
            // interface, host, target, disk
            if blocks.is_empty() && deep < 4 && e.is_dir() && !e.is_symlink() {
                at.push((e, deep + 1));
            }
        }
    }
    out
}

pub fn present(vid: u16, pid: u16) -> bool {
    list().iter().any(|a| (a.vid, a.pid) == (vid, pid))
}

/// Windows: a download mode on Windows' own disk driver, which libusb
/// can't open, is reached through it instead (spt.rs).
#[cfg(windows)]
fn via_disk(vid: u16, pid: u16) -> bool {
    super::spt::reachable(vid, pid)
}

#[cfg(not(windows))]
fn via_disk(_: u16, _: u16) -> bool {
    false
}

/// Whether libusb will be able to open (vid, pid) once it shows up: on
/// Windows, whether a driver package for it is installed. Only Windows needs
/// one.
#[cfg(windows)]
pub fn driver_ready(vid: u16, pid: u16) -> bool {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    // a folder that can't be read says nothing: go on as if it were there
    let Ok(dir) = std::fs::read_dir(std::path::Path::new(&root).join("INF")) else { return true };
    dir.flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("oem") && n.ends_with(".inf")
        })
        .filter_map(|e| std::fs::read(e.path()).ok())
        .any(|inf| inf_serves(&inf, vid, pid))
}

#[cfg(not(windows))]
pub fn driver_ready(_: u16, _: u16) -> bool {
    true
}

/// Whether a driver package's INF puts (vid, pid) on a driver libusb can
/// use. INFs are UTF-16 or an 8-bit text.
#[cfg_attr(not(windows), allow(dead_code))]
fn inf_serves(inf: &[u8], vid: u16, pid: u16) -> bool {
    let text: String = match inf {
        [0xff, 0xfe, rest @ ..] => {
            String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
        }
        _ => String::from_utf8_lossy(inf).into_owned(),
    };
    let text = text.to_ascii_uppercase();
    text.contains(&format!("VID_{vid:04X}&PID_{pid:04X}")) && ["WINUSB", "LIBUSBK", "LIBUSB0"].iter().any(|d| text.contains(d))
}

/// Windows: the instance IDs of the present USB devices.
#[cfg(windows)]
pub fn windows_ids() -> Vec<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT,
        CR_SUCCESS,
    };
    let filter: Vec<u16> = "USB".encode_utf16().chain([0]).collect();
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut len = 0u32;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, filter.as_ptr(), flags) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), buf.as_mut_ptr(), len, flags) } != CR_SUCCESS {
        return Vec::new();
    }
    String::from_utf16_lossy(&buf).split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

#[cfg(not(windows))]
fn windows_ids() -> Vec<String> {
    Vec::new()
}

/// A Windows USB device instance ID, `USB\VID_1209&PID_0001\...`: its
/// (vid, pid). Not an interface of a composite device (`...&MI_00\...`).
pub fn device_ids(id: &str) -> Option<(u16, u16)> {
    let hw = id.to_ascii_uppercase();
    let hw = hw.strip_prefix("USB\\")?.split('\\').next()?;
    let mut parts = hw.split('&');
    let vid = u16::from_str_radix(parts.next()?.strip_prefix("VID_")?, 16).ok()?;
    let pid = u16::from_str_radix(parts.next()?.strip_prefix("PID_")?, 16).ok()?;
    parts.next().is_none().then_some((vid, pid))
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_device_ids() {
        assert_eq!(super::device_ids(r"USB\VID_1209&PID_0001\5&E57B0DF&0&7"), Some((0x1209, 0x0001)));
        assert_eq!(super::device_ids(r"USB\VID_301A&PID_2800\20201111000001"), Some((0x301a, 0x2800)));
        assert_eq!(super::device_ids(r"usb\vid_10d6&pid_10d6\x"), Some((0x10d6, 0x10d6)));
        assert_eq!(super::device_ids(r"USB\VID_1209&PID_0001&MI_00\6&65CFE5F&0&0000"), None);
        assert_eq!(super::device_ids(r"USB\ROOT_HUB30\4&1"), None);
        assert_eq!(super::device_ids(""), None);
    }

    /// Windows, its own disk driver on a player in download mode: libusb
    /// lists it and can't open it, so it comes without a serial (rockbox
    /// issue 61: triage said NOT YET).
    #[test]
    fn download_mode_libusb_cannot_open() {
        use crate::triage::{pick_family, Class, Family};
        let dev = |at, vid, pid, serial: Option<&str>| super::Plugged { at: (1, at), vid, pid, serial: serial.map(str::to_string), ..Default::default() };
        let ids = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mouse = dev(2, 0x046d, 0xc52b, None);
        let mut bus = vec![mouse.clone(), dev(5, 0x301a, 0x2800, None)];
        assert_eq!(Class::of(&bus[1]), Class::Unknown);
        super::fill_serials(&mut bus, &ids(&[r"USB\ROOT_HUB30\4&1", r"USB\VID_046D&PID_C52B\5&1", r"USB\VID_301A&PID_2800\20201111000001"]));
        assert_eq!(pick_family(&[mouse.clone()], &bus, Family::Sl6801), Some(&bus[1]));
        assert_eq!(Class::of(&bus[1]), Class::Known { family: Family::Sl6801, rom: true });
        assert_eq!(bus[0].serial, None, "only a player's");
        // one of each chip, the same ids: each serial once
        let mut two = vec![dev(5, 0x301a, 0x2800, Some("20201111000001")), dev(6, 0x301a, 0x2800, None)];
        super::fill_serials(&mut two, &ids(&[r"USB\VID_301A&PID_2800\20201111000001", r"USB\VID_301A&PID_2800\20220320000001"]));
        assert_eq!(Class::of(&two[1]).family(), Some(Family::Sl6806));
        // no serial in the ID: none made up
        let mut none = vec![dev(5, 0x301a, 0x2800, None)];
        super::fill_serials(&mut none, &ids(&[r"USB\VID_301A&PID_2800\5&E57B0DF&0&7"]));
        assert_eq!(none[0].serial, None);
    }

    #[test]
    fn port_names() {
        assert!(["5-3.1.1", "1-2", "10-14.4"].iter().all(|p| super::is_port(p)));
        assert!(["", "5", "5-", "-3", "5-3.", "5-3.1.1 ", "usb5", "5-3:1.0"].iter().all(|p| !super::is_port(p)));
    }

    #[test]
    fn driver_packages() {
        let zadig = "[Strings]\r\nDeviceName = \"TS17 Download Mode\"\r\nDeviceID = \"VID_10D6&PID_10D6\"\r\n[USB_Install]\r\nInclude = winusb.inf\r\n";
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain(zadig.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert!(super::inf_serves(zadig.as_bytes(), 0x10d6, 0x10d6));
        assert!(super::inf_serves(&utf16, 0x10d6, 0x10d6));
        assert!(!super::inf_serves(&utf16, 0x10d6, 0xb00b), "another id's package");
        assert!(!super::inf_serves(b"DeviceID = \"VID_10D6&PID_10D6\"\r\nServiceBinary = adfu.sys", 0x10d6, 0x10d6), "a driver libusb can't use");
        assert!(!super::inf_serves(b"", 0x10d6, 0x10d6));
    }

    #[cfg(unix)]
    #[test]
    fn port_locks() {
        use super::port_lock::take;
        use std::os::unix::io::AsRawFd;
        let port = format!("test-{}", std::process::id());
        let p = format!("/tmp/auto-rockbox-usb-{port}.lock");
        let ex = |f: &std::fs::File| unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        assert!(take(&port).unwrap().is_none(), "no file, no lock (and none made)");
        assert!(!std::path::Path::new(&p).exists());
        std::fs::write(&p, b"").unwrap();
        let a = take(&port).unwrap().expect("held");
        let b = take(&port).unwrap().expect("held again");
        assert!(std::sync::Arc::ptr_eq(&a, &b), "a link opened again shares the hold");
        let other = std::fs::File::open(&p).unwrap();
        assert!(!ex(&other), "another tool can't have it meanwhile");
        drop((a, b));
        assert!(ex(&other), "let go with the last link");
        assert!(take(&port).unwrap_err().starts_with("E205"), "held by another tool");
        drop(other);
        std::fs::remove_file(&p).unwrap();
    }
}

/// Wait until (vid, pid) shows up (and stays up for ~0.3 s).
pub fn wait_for(vid: u16, pid: u16, timeout: Duration, mut tick: impl FnMut(f32)) -> bool {
    let t0 = Instant::now();
    let mut stable = 0;
    while t0.elapsed() < timeout {
        if list().iter().any(|a| (a.vid, a.pid) == (vid, pid) && a.ok) {
            stable += 1;
            if stable >= 3 {
                return true;
            }
        } else {
            stable = 0;
        }
        tick(t0.elapsed().as_secs_f32());
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// The player answered with nothing.
pub(super) fn empty() -> String {
    err!(E218, "usb read: empty")
}

fn usb_err(what: &str, e: rusb::Error) -> String {
    // Windows opens only a device on the WinUSB driver: one on any other
    // driver, or none, is "not supported"
    let denied = e == rusb::Error::Access || (cfg!(windows) && e == rusb::Error::NotSupported);
    match e {
        _ if denied => err!(
            E212,
            "{what}: permission denied. {}",
            if cfg!(target_os = "linux") {
                "Install the udev rule (see README) or run as root."
            } else if cfg!(target_os = "macos") {
                "macOS needs root to take the device from its mass storage driver: run from Terminal with sudo."
            } else {
                "The device needs the WinUSB driver (Zadig)."
            }
        ),
        rusb::Error::Busy => err!(E213, "{what}: the device is busy (another tool is using it?)"),
        rusb::Error::NoDevice => err!(E214, "{what}: the device went away"),
        rusb::Error::Timeout => err!(E215, "{what}: timed out"),
        e => err!(E216, "{what}: {e}"),
    }
}

impl Link {
    /// Open the first (vid, pid) whose serial `want` takes, on a port no
    /// other tool holds (`port_lock`), detach any kernel driver and claim
    /// the first interface that has a bulk IN/OUT pair.
    pub fn open_with(vid: u16, pid: u16, want: impl Fn(Option<&str>) -> bool) -> Result<Link, String> {
        let (dev, port) = pick(vid, pid, want)?;
        Link::claim(dev, port)
    }

    fn claim(dev: rusb::Device<Context>, port: Option<std::sync::Arc<port_lock::Held>>) -> Result<Link, String> {
        let cfg = dev.active_config_descriptor().or_else(|_| dev.config_descriptor(0)).map_err(|e| usb_err("descriptor", e))?;
        let mut found = None;
        for intf in cfg.interfaces() {
            for alt in intf.descriptors() {
                let mut i = None;
                let mut o = None;
                let mut mps = 64;
                for ep in alt.endpoint_descriptors() {
                    if ep.transfer_type() == TransferType::Bulk {
                        match ep.direction() {
                            Direction::In => {
                                i = Some(ep.address());
                                mps = ep.max_packet_size() as usize;
                            }
                            Direction::Out => o = Some(ep.address()),
                        }
                    }
                }
                if let (Some(i), Some(o)) = (i, o) {
                    found = Some((alt.interface_number(), i, o, mps));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let (iface, ep_in, ep_out, mps) = found.ok_or_else(|| err!(E211, "no bulk endpoints"))?;
        let h = dev.open().map_err(|e| usb_err("open", e))?;
        if rusb::supports_detach_kernel_driver() {
            if h.kernel_driver_active(iface).unwrap_or(false) {
                h.detach_kernel_driver(iface).map_err(|e| usb_err("detach kernel driver", e))?;
            }
        }
        h.claim_interface(iface).map_err(|e| usb_err("claim", e))?;
        Ok(Link { h, iface, ep_in, ep_out, mps: mps.max(64), pending: Vec::new(), _port: port })
    }

    /// A USB reset, for a device that stopped answering. If it comes back as
    /// a new device it is opened again, but only on the port it was on, with
    /// a serial `want` takes. Err: it isn't there any more.
    pub fn revive(&mut self, want: impl Fn(Option<&str>) -> bool) -> Result<(), String> {
        self.pending.clear();
        if self.h.reset().is_ok() {
            return Ok(());
        }
        let was = self.h.device();
        let (d, at) = (was.device_descriptor().map_err(|e| usb_err("descriptor", e))?, port_name(&was));
        let gone = || usb_err("usb reset", rusb::Error::NoDevice);
        let at = at.ok_or_else(gone)?;
        let t0 = Instant::now();
        loop {
            let back = devices().unwrap_or_default().into_iter().find(|n| {
                port_name(n).as_ref() == Some(&at)
                    && n.device_descriptor().is_ok_and(|x| (x.vendor_id(), x.product_id()) == (d.vendor_id(), d.product_id()) && want(serial_of(n, &x).as_deref()))
            });
            if let Some(l) = back.and_then(|n| Link::claim(n, self._port.clone()).ok()) {
                *self = l;
                return Ok(());
            }
            if t0.elapsed() > Duration::from_secs(5) {
                return Err(gone());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn serial(&self) -> Option<String> {
        let d = self.h.device().device_descriptor().ok()?;
        self.h.read_serial_number_string_ascii(&d).ok()
    }

    pub fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), String> {
        let n = self.h.write_bulk(self.ep_out, data, timeout).map_err(|e| usb_err("usb write", e))?;
        if n != data.len() {
            return Err(err!(E217, "short write {n}/{}", data.len()));
        }
        Ok(())
    }

    /// Exactly n bytes from the IN stream.
    pub fn read(&mut self, n: usize, timeout: Duration) -> Result<Vec<u8>, String> {
        let deadline = Instant::now() + timeout;
        while self.pending.len() < n {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(usb_err("usb read", rusb::Error::Timeout));
            }
            let mut buf = vec![0u8; (n - self.pending.len() + 13).div_ceil(self.mps) * self.mps + self.mps * 8];
            match self.h.read_bulk(self.ep_in, &mut buf, left) {
                Ok(0) => return Err(empty()),
                Ok(k) => self.pending.extend_from_slice(&buf[..k]),
                Err(e) => return Err(usb_err("usb read", e)),
            }
        }
        let rest = self.pending.split_off(n);
        Ok(std::mem::replace(&mut self.pending, rest))
    }

    /// Discard anything a previous session left unread.
    pub fn drain(&mut self) {
        self.pending.clear();
        let mut buf = vec![0u8; 4096];
        while let Ok(k) = self.h.read_bulk(self.ep_in, &mut buf, Duration::from_millis(50)) {
            if k == 0 {
                break;
            }
        }
    }
}

/// The first (vid, pid) whose serial `want` takes, on a port no other tool
/// holds, with that port's courtesy lock.
fn pick(vid: u16, pid: u16, want: impl Fn(Option<&str>) -> bool) -> Result<(rusb::Device<Context>, Option<std::sync::Arc<port_lock::Held>>), String> {
    let devs = devices().map_err(|e| usb_err("usb", e))?;
    let mut held = None;
    for d in devs.into_iter().filter(|d| d.device_descriptor().is_ok_and(|x| x.vendor_id() == vid && x.product_id() == pid && want(serial_of(d, &x).as_deref()))) {
        match port_name(&d).map_or(Ok(None), |p| port_lock::take(&p)) {
            Ok(lock) => return Ok((d, lock)),
            Err(e) => held = Some(e),
        }
    }
    Err(held.unwrap_or_else(|| err!(E210, "{vid:04x}:{pid:04x} not connected")))
}

/// A device's control pipe alone: no interface is claimed, so a kernel
/// driver (usb-storage under Rockbox's disk) keeps the rest. Only a
/// request to the device itself goes through this way.
pub struct Control {
    h: DeviceHandle<Context>,
    _port: Option<std::sync::Arc<port_lock::Held>>,
}

/// How a control request went.
pub enum Sent {
    Done,
    /// stalled: the device doesn't take it
    Refused,
    /// failed some other way; it may have been taken all the same (a
    /// device that resets on it can drop the status stage)
    Unsure(String),
}

impl Control {
    pub fn open(vid: u16, pid: u16) -> Result<Control, String> {
        let (dev, port) = pick(vid, pid, |_| true)?;
        let h = dev.open().map_err(|e| usb_err("open", e))?;
        Ok(Control { h, _port: port })
    }

    /// A vendor request with no data, host to device.
    pub fn vendor_out(&self, request: u8, value: u16, index: u16, timeout: Duration) -> Sent {
        let rt = rusb::request_type(Direction::Out, rusb::RequestType::Vendor, rusb::Recipient::Device);
        match self.h.write_control(rt, request, value, index, &[], timeout) {
            Ok(_) => Sent::Done,
            Err(rusb::Error::Pipe) => Sent::Refused,
            Err(e) => Sent::Unsure(e.to_string()),
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.h.release_interface(self.iface);
    }
}

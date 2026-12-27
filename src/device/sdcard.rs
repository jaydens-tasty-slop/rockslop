//! The player's microSD card, as Rockbox's USB mass storage exposes it
//! (inquiry vendor "Rockbox", product "Internal Storage"), or in a card
//! reader (`readers`: past Rockbox's USB disk): find its
//! volume, mount it if the desktop has not, read files back past the
//! host's cache, and eject it.

use super::Kind;
use crate::err;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct Card {
    pub mount: PathBuf,
    /// the volume's block device / drive (platform specific)
    pub volume: String,
    /// the whole disk
    pub disk: String,
    /// its filesystem, as the system names it ("vfat", "exfat", "FAT32"...)
    pub fs: String,
}

/// The card errors a damaged filesystem, a fake card (sold as bigger than
/// it is: past its real size it loses what it is given) or a worn-out one
/// makes: mounting it, making folders and files, writing, flushing,
/// reading back. Not a full card (E510, E524), the wrong filesystem, or
/// waits.
pub const CARD_FAULTS: [&str; 7] = ["E502", "E520", "E521", "E522", "E523", "E540", "E541"];

/// Said beside a card fault (the CLI, and the GUI's tip, translated).
/// Formatting first: a SanDisk card still holding music failed every
/// read-back (rockbox issue 27), then took the install once formatted.
pub const SUSPECT: &str = "If the card already held files, copy off what you want to keep, format it FAT32, then try again: that has fixed this before. If it still fails, the card may be fake (sold as bigger than it really is) or worn out: put in another card. To test it, use a card reader and f3 (H2testw on Windows).";

/// An error a fake or worn-out card makes (`CARD_FAULTS`).
pub fn card_fault(e: &str) -> bool {
    CARD_FAULTS.iter().any(|c| e.strip_prefix(c).is_some_and(|rest| rest.starts_with(": ")))
}

/// How to format a card FAT32 (README), for a card Rockbox can't read.
pub const FAT32_GUIDE: &str = "https://github.com/jaydens-tasty-slop/rockslop#format-a-card-fat32";

/// Whether Rockbox can read a filesystem of this name: FAT (12, 16, 32)
/// only. None if the system didn't say.
pub fn is_fat(fs: &str) -> Option<bool> {
    let fs = fs.trim().to_ascii_lowercase();
    if fs.is_empty() {
        return None;
    }
    Some(matches!(fs.as_str(), "vfat" | "msdos" | "fat" | "fat12" | "fat16" | "fat32"))
}

/// The card is exFAT (or other), which Rockbox can't read: stop before
/// writing anything to it.
pub fn not_fat(fs: &str) -> String {
    let fs = match fs.to_ascii_lowercase().as_str() {
        "exfat" => "exFAT".to_string(),
        // Linux's FUSE drivers (exfat-fuse, ntfs-3g)
        "fuseblk" => "exFAT or NTFS".to_string(),
        _ => fs.to_string(),
    };
    err!(
        E511,
        "Rockbox can't read this card: it is formatted {fs}, and Rockbox needs FAT32. Nothing was written to it. Put in a FAT32 card, or copy this one's files to the computer and format it FAT32 (FAT32 GUIDE), then press SYNC THE CARD"
    )
}

pub enum Look {
    /// Rockbox's disk is not on the system (yet)
    Absent,
    /// the disk is there but holds no card
    NoMedia,
    /// a volume that is not mounted
    Unmounted(String),
    Ready(Card),
    /// more than one player's Rockbox disk: which card is which, nothing
    /// tells
    Several(usize),
}

/// What a wait for the card does with what it sees.
#[derive(Clone, Copy, PartialEq)]
pub enum Tick {
    Go,
    /// another player's disk: as if there were none
    NotThis,
    Cancel,
}

/// Whether a Rockbox disk on USB device `usb` (vendor, product; None where
/// the system doesn't say) may be a `kind` player's (None: any player's):
/// one on another family's Rockbox, or another maker's, never is. (Read
/// on Linux; on macOS and Windows any player's counts.)
#[cfg(target_os = "linux")]
fn family(usb: Option<(u16, u16)>, kind: Option<Kind>) -> bool {
    match (usb, kind) {
        (Some((v, p)), Some(k)) => v == super::ROCKBOX_VID && k.rockbox_pids().contains(&p),
        _ => true,
    }
}

/// Wait for a `kind` player's card (any player's: None) to be mounted (by
/// the desktop, or by us).
pub fn wait_card(kind: Option<Kind>, timeout: Duration, mut tick: impl FnMut(&Look, f32) -> Tick) -> Result<Card, String> {
    // a simulated player has no card, and the disks here are real players'
    #[cfg(test)]
    if super::bench::on() {
        return Err("no card on the bench".into());
    }
    let t0 = Instant::now();
    // the unmounted volume: which, since when, failed mounts, next attempt
    let mut vol: Option<(String, Instant)> = None;
    let mut fails = 0;
    let mut next = Instant::now();
    let mut said = String::new();
    loop {
        let look = imp::look(kind);
        let el = t0.elapsed().as_secs_f32();
        let now = match &look {
            Look::Absent => "no Rockbox disk".to_string(),
            Look::NoMedia => "Rockbox disk with no card".to_string(),
            Look::Unmounted(v) => format!("{v} is not mounted"),
            Look::Ready(c) => format!("{} mounted at {}", c.volume, c.mount.display()),
            Look::Several(n) => format!("{n} Rockbox disks"),
        };
        if now != said {
            crate::log::line("CARD", &now);
            said = now;
        }
        let look = match tick(&look, el) {
            Tick::Cancel => return Err(err!(E501, "cancelled")),
            Tick::NotThis => Look::Absent,
            Tick::Go => look,
        };
        let no_card = matches!(look, Look::NoMedia);
        let several = if let Look::Several(n) = look { Some(n) } else { None };
        match look {
            Look::Ready(c) => return Ok(c),
            Look::Unmounted(v) => {
                if vol.as_ref().map(|(x, _)| *x != v).unwrap_or(true) {
                    vol = Some((v.clone(), Instant::now()));
                    fails = 0;
                }
                // Counted from when the volume appeared: the system's own
                // automounter goes first, and the system needs a moment to
                // look at a new volume before it will mount it.
                let seen = vol.as_ref().map(|(_, t)| t.elapsed()).unwrap_or_default();
                if seen > imp::AUTOMOUNT && Instant::now() >= next {
                    next = Instant::now() + Duration::from_secs(3);
                    if let Err(e) = imp::mount(&v) {
                        crate::log::line("CARD", &format!("mounting {v}: {e}"));
                        fails += 1;
                        if fails == 5 {
                            return Err(err!(E502, "could not mount the player's card: {e}"));
                        }
                    }
                }
            }
            _ => vol = None,
        }
        if t0.elapsed() > timeout {
            if let Some(n) = several {
                return Err(err!(E505, "{n} players running Rockbox are plugged in, and nothing tells which card is this one's: unplug the others, then SYNC THE CARD"));
            }
            return Err(if no_card {
                err!(E504, "the player saw no microSD card: push one all the way in, then restart the player (unplug it, turn it off and on, plug it back in)")
            } else {
                err!(
                    E503,
                    "Rockbox never showed its USB disk. If its USB Mode is Charge Only, set it to Mass Storage (Settings > General Settings > System > USB), or unplug the player, hold any key and plug it back in"
                )
            });
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// What is there right now (no mounting, no device traffic): a `kind`
/// player's Rockbox disk (None: any player's).
pub fn look(kind: Option<Kind>) -> Look {
    #[cfg(test)]
    if super::bench::on() {
        return Look::Absent;
    }
    imp::look(kind)
}

/// A card in a card reader: a removable volume that isn't Rockbox's USB
/// disk, with a filesystem a card may have.
pub struct Reader {
    pub card: Card,
    /// the volume's name ("YP4CARD"), or its mount point's
    pub label: String,
    /// the volume's size in bytes, where the system says
    pub size: u64,
}

/// A card that turned up in a card reader, for the user to confirm.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub mount: PathBuf,
    pub label: String,
    pub size: u64,
    pub fs: String,
    /// what rockslop last put on it, from its `.rockbox/rockslop.txt`
    /// ("yp3 4.0 accessible"): a card rockslop has set up before
    pub record: Option<String>,
}

/// Cards in card readers: those mounted, and volumes not mounted (yet).
pub fn readers() -> (Vec<Reader>, Vec<String>) {
    #[cfg(test)]
    if super::bench::on() {
        return (Vec::new(), Vec::new());
    }
    // kept to one player's port, a card reader is somewhere else
    if super::usb::only_port().is_some() {
        return (Vec::new(), Vec::new());
    }
    let rockbox = match imp::look(None) {
        Look::Ready(c) => Some(c.disk),
        _ => None,
    };
    let (mut ready, idle) = imp::readers();
    ready.retain(|r| Some(&r.card.disk) != rockbox.as_ref() && card_fs(&r.card.fs));
    (ready, idle)
}

/// A filesystem a microSD card may come with: FAT, or exFAT (refused
/// later, with the fix); not a computer's own disks'.
fn card_fs(fs: &str) -> bool {
    is_fat(fs) == Some(true) || matches!(fs.to_ascii_lowercase().as_str(), "exfat" | "fuseblk")
}

/// Mount a volume a reader shows (where the desktop doesn't).
pub fn mount(vol: &str) -> Result<(), String> {
    #[cfg(test)]
    assert!(!super::bench::on(), "a real disk, from a simulated job: {vol}");
    imp::mount(vol)
}

/// How long the desktop gets to mount a new volume itself.
pub fn automount() -> Duration {
    imp::AUTOMOUNT
}

/// A card's room: bytes free, its size, and its allocation unit (on FAT
/// a cluster: every file takes whole ones, so 1800 small files want far
/// more than their bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
    pub cluster: u64,
}

impl Space {
    /// What `size` bytes take on the card.
    pub fn alloc(&self, size: u64) -> u64 {
        size.div_ceil(self.cluster) * self.cluster
    }
}

pub fn space(card: &Card) -> Option<Space> {
    imp::space(&card.mount)
}

/// Bytes free on the card.
pub fn free_space(card: &Card) -> Option<u64> {
    space(card).map(|s| s.free)
}

/// statvfs: on FAT, Linux and macOS give the cluster as the block size.
#[cfg(unix)]
fn statvfs_space(p: &Path) -> Option<Space> {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let unit = s.f_frsize as u64;
    Some(Space { free: s.f_bavail as u64 * unit, total: s.f_blocks as u64 * unit, cluster: unit.clamp(512, 1 << 20) })
}

#[cfg(test)]
thread_local! {
    /// Files and folders flushed on this thread.
    pub static FLUSHED: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Flush a written file to the card.
pub fn sync_file(f: &std::fs::File) -> std::io::Result<()> {
    #[cfg(test)]
    FLUSHED.with(|c| c.set((c.get().0 + 1, c.get().1)));
    f.sync_all()
}

/// Flush a folder's own entries, after making or removing something in it:
/// flushing a file doesn't, and a long name takes several. A card pulled
/// with half of one written is damaged, and Linux then won't write to it.
/// (Windows has no such call; its removable disks aren't cached so.)
pub fn sync_dir(dir: &Path) {
    #[cfg(test)]
    FLUSHED.with(|c| c.set((c.get().0, c.get().1 + 1)));
    #[cfg(unix)]
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    #[cfg(not(unix))]
    let _ = dir;
}

/// Remove a file so that a card pulled at any moment stays sound: its entry
/// goes first and is flushed, and only then its clusters are free. (Held
/// open, Linux frees them when it is closed; together, they reach the card
/// in any order, and an entry can be left that points at free clusters.)
pub fn remove(p: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let held = std::fs::File::open(p);
    std::fs::remove_file(p)?;
    if let Some(dir) = p.parent() {
        sync_dir(dir);
        #[cfg(unix)]
        if held.map(drop).is_ok() {
            sync_dir(dir);
        }
    }
    Ok(())
}

/// Make the next reads come from the card, not the host's cache; returns
/// the (possibly new) mount point.
pub fn drop_cache(card: &mut Card) -> Result<(), String> {
    imp::drop_cache(card)
}

/// Open a file to read it as the card holds it: after drop_cache, or one
/// this run hasn't written.
pub fn open_back(path: &Path) -> std::io::Result<std::fs::File> {
    imp::open_uncached(path)
}

/// Read a file as the card holds it (after drop_cache).
pub fn read_back(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    std::io::Read::read_to_end(&mut open_back(path)?, &mut data)?;
    Ok(data)
}

/// The card, or the player it is in, was unplugged: its disk is gone.
/// (Windows: its drive letter; the mount elsewhere may outlive the disk.)
pub fn gone(card: &Card) -> bool {
    !card.mount.is_dir() || cfg!(unix) && !card.volume.is_empty() && !Path::new(&card.volume).exists()
}

/// The error is a plain reason, without a number: callers only log it.
pub fn eject(card: &Card) -> Result<(), String> {
    #[cfg(test)]
    if card.disk.is_empty() {
        return Ok(()); // a test's folder
    }
    imp::eject(card)
}

/// Let go of the card's volume but leave the disk (and the player) on
/// the bus. A plain reason on error, as eject's.
pub fn unmount(card: &Card) -> Result<(), String> {
    imp::unmount(card)
}

/// Run a helper tool (udisksctl, diskutil); stdout, or stderr as the error
/// (a plain reason: callers that fail with it give it a number).
#[cfg(unix)]
fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    let out = c.output().map_err(|e| format!("{cmd}: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("{cmd} failed") } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    /// a desktop automounter's head start
    pub const AUTOMOUNT: Duration = Duration::from_millis(2500);
    use std::os::unix::io::AsRawFd;

    fn read(p: impl AsRef<Path>) -> String {
        std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
    }

    /// udisksctl, through the host when we run inside a flatpak
    fn udisks(args: &[&str]) -> Result<String, String> {
        if Path::new("/.flatpak-info").exists() {
            let mut a = vec!["--host", "udisksctl"];
            a.extend_from_slice(args);
            run("flatpak-spawn", &a)
        } else {
            run("udisksctl", args)
        }
    }

    /// The Rockbox disks in `block` (/sys/block) a `kind` player's may be.
    /// `port`: only on that USB port (`usb::PORT_VAR`); a disk whose port
    /// sysfs doesn't show isn't.
    fn rockbox_disks(block: &Path, kind: Option<Kind>, port: Option<&str>) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(block) else { return Vec::new() };
        let mut out = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let dev = e.path().join("device");
            if !is_rockbox(&dev) {
                continue;
            }
            let usb = usb_of(&dev);
            if !family(usb.as_ref().map(|u| u.1), kind) || port.is_some_and(|p| usb.is_none_or(|u| u.0 != p)) {
                continue;
            }
            out.push(name);
        }
        out.sort();
        out
    }

    /// A disk's SCSI device (`/sys/block/X/device`) is Rockbox's USB disk.
    fn is_rockbox(dev: &Path) -> bool {
        read(dev.join("vendor")) == "Rockbox" && read(dev.join("model")).starts_with("Internal Storage")
    }

    /// The USB device a disk's SCSI device is on, its port and its ids: the
    /// first directory up its real path with USB ids.
    fn usb_of(dev: &Path) -> Option<(String, (u16, u16))> {
        let mut p = std::fs::canonicalize(dev).ok()?;
        while p.pop() {
            let (v, d) = (read(p.join("idVendor")), read(p.join("idProduct")));
            if !v.is_empty() {
                let port = p.file_name()?.to_string_lossy().into_owned();
                return Some((port, (u16::from_str_radix(&v, 16).ok()?, u16::from_str_radix(&d, 16).ok()?)));
            }
        }
        None
    }

    /// (device, mount point, filesystem)
    fn mounts() -> Vec<(String, PathBuf, String)> {
        let s = read("/proc/self/mountinfo");
        let unesc = |s: &str| s.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
        s.lines()
            .filter_map(|l| {
                let (a, b) = l.split_once(" - ")?;
                let mp = a.split(' ').nth(4)?;
                let mut f = b.split(' ');
                let (fs, src) = (f.next()?, f.next()?);
                Some((src.to_string(), PathBuf::from(unesc(mp)), fs.to_string()))
            })
            .collect()
    }

    pub fn look(kind: Option<Kind>) -> Look {
        look_in(Path::new("/sys/block"), &mounts(), kind, crate::device::usb::only_port().as_deref())
    }

    fn look_in(block: &Path, mounts: &[(String, PathBuf, String)], kind: Option<Kind>, port: Option<&str>) -> Look {
        let disks = rockbox_disks(block, kind, port);
        if disks.len() > 1 {
            return Look::Several(disks.len());
        }
        let Some(disk) = disks.first() else { return Look::Absent };
        let at = block.join(disk);
        if read(at.join("size")).parse::<u64>().unwrap_or(0) == 0 {
            return Look::NoMedia;
        }
        let mut parts: Vec<String> = std::fs::read_dir(&at)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.starts_with(disk.as_str()) && at.join(n).join("partition").exists())
                    .collect()
            })
            .unwrap_or_default();
        parts.sort();
        let vol = format!("/dev/{}", parts.first().unwrap_or(disk));
        match mounts.iter().cloned().find(|(src, _, _)| *src == vol) {
            Some((_, mp, fs)) => Look::Ready(Card { mount: mp, volume: vol, disk: format!("/dev/{disk}"), fs }),
            None => Look::Unmounted(vol),
        }
    }

    pub fn mount(vol: &str) -> Result<(), String> {
        udisks(&["mount", "--no-user-interaction", "-b", vol]).map(|_| ())
    }

    /// Removable disks (card readers, the SD slot): each one's first
    /// partition, or the disk itself.
    pub fn readers() -> (Vec<Reader>, Vec<String>) {
        let (mut ready, mut idle) = (Vec::new(), Vec::new());
        let Ok(rd) = std::fs::read_dir("/sys/block") else { return (ready, idle) };
        let mounts = mounts();
        let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        names.sort();
        for disk in names {
            let removable = read(format!("/sys/block/{disk}/removable")) == "1" || disk.starts_with("mmcblk");
            // a player's own disk is no card reader, whoever's it is
            if !removable || is_rockbox(&Path::new("/sys/block").join(&disk).join("device")) || read(format!("/sys/block/{disk}/size")).parse::<u64>().unwrap_or(0) == 0 {
                continue;
            }
            let mut parts: Vec<String> = std::fs::read_dir(format!("/sys/block/{disk}"))
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.file_name().to_string_lossy().to_string())
                        .filter(|n| n.starts_with(disk.as_str()) && Path::new(&format!("/sys/block/{disk}/{n}/partition")).exists())
                        .collect()
                })
                .unwrap_or_default();
            parts.sort();
            let part = parts.first().cloned();
            let vol = format!("/dev/{}", part.as_deref().unwrap_or(&disk));
            let sectors = read(match &part {
                Some(p) => format!("/sys/block/{disk}/{p}/size"),
                None => format!("/sys/block/{disk}/size"),
            });
            match mounts.iter().find(|(src, _, _)| *src == vol) {
                Some((_, mp, fs)) => ready.push(Reader {
                    label: mp.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    size: sectors.parse::<u64>().unwrap_or(0) * 512,
                    card: Card { mount: mp.clone(), volume: vol, disk: format!("/dev/{disk}"), fs: fs.clone() },
                }),
                None => idle.push(vol),
            }
        }
        (ready, idle)
    }

    pub fn space(p: &Path) -> Option<Space> {
        statvfs_space(p)
    }

    pub fn drop_cache(_card: &mut Card) -> Result<(), String> {
        Ok(()) // per file, in open_uncached
    }

    pub fn open_uncached(path: &Path) -> std::io::Result<std::fs::File> {
        let f = std::fs::File::open(path)?;
        // Written pages are clean once synced; DONTNEED drops them, so the
        // reads that follow go to the card.
        f.sync_all()?;
        unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        Ok(f)
    }

    pub fn unmount(card: &Card) -> Result<(), String> {
        udisks(&["unmount", "--no-user-interaction", "-b", &card.volume]).map(|_| ())
    }

    pub fn eject(card: &Card) -> Result<(), String> {
        udisks(&["unmount", "--no-user-interaction", "-b", &card.volume])?;
        // power-off also tells the player the host is done with the disk
        let _ = udisks(&["power-off", "--no-user-interaction", "-b", &card.disk]);
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A sysfs with a Rockbox disk `disk` (holding a card, one
        /// partition) on USB device `usb` (vendor, product; None: no USB
        /// ids up its path).
        fn plug(sys: &Path, disk: &str, usb: Option<(u16, u16)>, host: u32) {
            let port = sys.join(format!("devices/usb5/5-{host}"));
            let scsi = port.join(format!("5-{host}:1.0/host{host}/target{host}:0:0/{host}:0:0:0"));
            std::fs::create_dir_all(&scsi).unwrap();
            if let Some((v, p)) = usb {
                std::fs::write(port.join("idVendor"), format!("{v:04x}\n")).unwrap();
                std::fs::write(port.join("idProduct"), format!("{p:04x}\n")).unwrap();
            }
            std::fs::write(scsi.join("vendor"), "Rockbox \n").unwrap();
            std::fs::write(scsi.join("model"), "Internal Storage\n").unwrap();
            let b = sys.join("block").join(disk);
            std::fs::create_dir_all(b.join(format!("{disk}1"))).unwrap();
            std::fs::write(b.join(format!("{disk}1/partition")), "1\n").unwrap();
            std::fs::write(b.join("size"), "124735488\n").unwrap();
            std::os::unix::fs::symlink(&scsi, b.join("device")).unwrap();
        }

        fn vol(l: Look) -> String {
            match l {
                Look::Absent => "absent".into(),
                Look::NoMedia => "no media".into(),
                Look::Unmounted(v) => v,
                Look::Ready(c) => format!("{} at {}", c.volume, c.mount.display()),
                Look::Several(n) => format!("{n} disks"),
            }
        }

        /// rockslop-cli flashed a TS17 while an M7 running Rockbox was in
        /// USB storage, and took the M7's card for the TS17's: the only
        /// Rockbox disk there, the TS17 not up yet.
        #[test]
        fn another_familys_disk() {
            let sys = std::env::temp_dir().join(format!("rockslop-test-sysfs-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&sys);
            let block = sys.join("block");
            let m7 = (crate::device::ROCKBOX_VID, crate::device::sl6806::PID_ROCKBOX_M7);
            let ts17 = (crate::device::ROCKBOX_VID, crate::device::ts17::PID_ROCKBOX);
            plug(&sys, "sdb", Some(m7), 6);
            assert_eq!(vol(look_in(&block, &[], Some(Kind::Ts17), None)), "absent");
            assert_eq!(vol(look_in(&block, &[], Some(Kind::Yp3), None)), "absent");
            assert_eq!(vol(look_in(&block, &[], Some(Kind::Yp4), None)), "/dev/sdb1");
            assert_eq!(vol(look_in(&block, &[], None, None)), "/dev/sdb1");
            // then the TS17's own
            plug(&sys, "sdc", Some(ts17), 7);
            let mounts = [("/dev/sdc1".to_string(), PathBuf::from("/media/u/TS17"), "vfat".to_string())];
            assert_eq!(vol(look_in(&block, &mounts, Some(Kind::Ts17), None)), "/dev/sdc1 at /media/u/TS17");
            assert_eq!(vol(look_in(&block, &mounts, Some(Kind::Yp4), None)), "/dev/sdb1");
            assert_eq!(vol(look_in(&block, &mounts, None, None)), "2 disks");
            // another maker's Rockbox counts for none of them; a disk whose
            // USB ids sysfs doesn't show, for each
            plug(&sys, "sdd", Some((0x0781, 0x74d1)), 8);
            assert_eq!(vol(look_in(&block, &mounts, Some(Kind::Ts17), None)), "/dev/sdc1 at /media/u/TS17");
            plug(&sys, "sde", None, 9);
            assert_eq!(vol(look_in(&block, &mounts, Some(Kind::Ts17), None)), "2 disks");
            assert_eq!(vol(look_in(&block, &mounts, Some(Kind::Yp3), None)), "/dev/sde1");
            std::fs::remove_dir_all(&sys).unwrap();
        }

        /// Each model's own Rockbox disk is taken for its family's, and
        /// for no other's: the ids as the builds show them (USB_PRODUCT_ID
        /// in Rockbox's config).
        #[test]
        fn each_models_disk() {
            // (as Rockbox's builds show them; every model is one of these)
            let ids = [(1, Kind::Yp3), (2, Kind::Ts17), (3, Kind::Ts17), (4, Kind::Yp4), (5, Kind::Yp4), (6, Kind::Yp4)];
            for b in crate::device::board::Board::ALL {
                assert!(ids.contains(&(b.rockbox_pid(), b.kind())) && b.kind().rockbox_pids().contains(&b.rockbox_pid()), "{b:?}");
            }
            for (n, kind) in ids {
                let sys = std::env::temp_dir().join(format!("rockslop-test-model-{n}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&sys);
                plug(&sys, "sdb", Some((0x1209, n)), 6);
                for k in [Kind::Yp3, Kind::Ts17, Kind::Yp4] {
                    assert_eq!(vol(look_in(&sys.join("block"), &[], Some(k), None)), if k == kind { "/dev/sdb1" } else { "absent" }, "{n:#06x}, {k:?}");
                }
                std::fs::remove_dir_all(&sys).unwrap();
            }
        }

        /// Kept to one port (`usb::PORT_VAR`): two players alike, and only
        /// the disk on that port is ever the card; until it's there, there
        /// is none.
        #[test]
        fn one_ports_disk() {
            let sys = std::env::temp_dir().join(format!("rockslop-test-port-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&sys);
            let block = sys.join("block");
            let yp3 = Some((crate::device::ROCKBOX_VID, crate::device::yp3::PID_ROCKBOX));
            let mounts = [("/dev/sdb1".to_string(), PathBuf::from("/media/u/OTHER"), "vfat".to_string())];
            let at = |port| vol(look_in(&block, &mounts, Some(Kind::Yp3), Some(port)));
            plug(&sys, "sdb", yp3, 6);
            assert_eq!(at("5-7"), "absent", "the other player's disk alone, mounted");
            assert_eq!(at("5-6"), "/dev/sdb1 at /media/u/OTHER");
            plug(&sys, "sdc", yp3, 7);
            assert_eq!(at("5-7"), "/dev/sdc1");
            assert_eq!(at("5-6"), "/dev/sdb1 at /media/u/OTHER");
            assert_eq!((at("5"), at(""), at("5-70")), ("absent".into(), "absent".into(), "absent".into()));
            assert_eq!(vol(look_in(&block, &mounts, Some(Kind::Yp3), None)), "2 disks", "no port named: as ever");
            // a disk whose port sysfs doesn't show is not the port's
            plug(&sys, "sdd", None, 8);
            assert_eq!(at("5-8"), "absent");
            std::fs::remove_dir_all(&sys).unwrap();
        }
    }
}

/// Reading diskutil's text output (macOS; here so the tests run anywhere).
#[cfg(any(test, target_os = "macos"))]
mod diskutil {
    /// `Key: value` from `diskutil info`.
    pub fn field<'a>(info: &'a str, key: &str) -> Option<&'a str> {
        info.lines().find_map(|l| l.trim().strip_prefix(key).map(|v| v.trim()))
    }

    /// The bytes in a size line: "31.9 GB (31914983424 Bytes) (exactly ...)".
    pub fn bytes(v: &str) -> Option<u64> {
        let (_, rest) = v.split_once('(')?;
        rest.split_whitespace().next()?.parse().ok()
    }

    /// The whole disk is Rockbox's USB disk (its SCSI vendor and product).
    pub fn rockbox(info: &str) -> bool {
        field(info, "Device / Media Name:").map(|m| m.contains("Rockbox") || m.contains("Internal Storage")).unwrap_or(false)
    }

    /// `diskutil list`: each whole disk ("disk4") and its partitions
    /// ("disk4s1", ...), in order.
    pub fn disks(list: &str) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        for l in list.lines() {
            if let Some(d) = l.strip_prefix("/dev/") {
                let d = d.split_whitespace().next().unwrap_or_default();
                out.push((d.to_string(), Vec::new()));
            } else if let (Some((disk, parts)), Some(id)) = (out.last_mut(), l.split_whitespace().last()) {
                let slice = id.strip_prefix(disk.as_str()).and_then(|r| r.strip_prefix('s'));
                if slice.map(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).unwrap_or(false) {
                    parts.push(id.to_string());
                }
            }
        }
        out
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    use super::diskutil::{disks, field, rockbox};

    /// macOS mounts every external volume itself, after checking a FAT one
    /// (fsck_msdos), which takes a while on a big card: mount it only if
    /// that never happens
    pub const AUTOMOUNT: Duration = Duration::from_secs(30);

    fn info(target: &str) -> Option<String> {
        run("diskutil", &["info", target]).ok()
    }

    /// From the Rockbox disk to its volume. A mounted volume carries the
    /// card's own name, so the disk is what says Rockbox. (Which USB
    /// device a disk is on isn't read here: any player's counts.)
    pub fn look(_kind: Option<Kind>) -> Look {
        let list = run("diskutil", &["list", "external", "physical"]).unwrap_or_default();
        let ours: Vec<_> = disks(&list).into_iter().filter_map(|(d, p)| info(&d).filter(|i| rockbox(i)).map(|i| (d, p, i))).collect();
        if ours.len() > 1 {
            return Look::Several(ours.len());
        }
        for (disk, parts, i) in ours {
            if field(&i, "Disk Size:").map(|s| s.starts_with("0 B")).unwrap_or(false) {
                return Look::NoMedia;
            }
            // the first partition, or the disk itself if it has none
            let vol = parts.into_iter().next().unwrap_or_else(|| disk.clone());
            let vi = info(&vol).unwrap_or_default();
            return match (field(&vi, "Mounted:"), field(&vi, "Mount Point:")) {
                (Some("Yes"), Some(mp)) if !mp.is_empty() => Look::Ready(Card {
                    mount: PathBuf::from(mp),
                    volume: format!("/dev/{vol}"),
                    disk: format!("/dev/{disk}"),
                    // "msdos", "exfat"
                    fs: field(&vi, "Type (Bundle):").unwrap_or_default().to_string(),
                }),
                _ => Look::Unmounted(vol),
            };
        }
        Look::Absent
    }

    pub fn mount(vol: &str) -> Result<(), String> {
        run("diskutil", &["mount", vol]).map(|_| ())
    }

    /// External disks' first volumes (or the disk itself).
    pub fn readers() -> (Vec<Reader>, Vec<String>) {
        let (mut ready, mut idle) = (Vec::new(), Vec::new());
        let list = run("diskutil", &["list", "external", "physical"]).unwrap_or_default();
        for (disk, parts) in disks(&list) {
            let Some(i) = info(&disk) else { continue };
            if rockbox(&i) || field(&i, "Disk Size:").is_some_and(|s| s.starts_with("0 B")) {
                continue;
            }
            let vol = parts.into_iter().next().unwrap_or_else(|| disk.clone());
            let vi = info(&vol).unwrap_or_default();
            match (field(&vi, "Mounted:"), field(&vi, "Mount Point:")) {
                (Some("Yes"), Some(mp)) if !mp.is_empty() => ready.push(Reader {
                    label: field(&vi, "Volume Name:").unwrap_or_default().to_string(),
                    size: field(&vi, "Volume Total Space:").or(field(&vi, "Disk Size:")).and_then(super::diskutil::bytes).unwrap_or(0),
                    card: Card {
                        mount: PathBuf::from(mp),
                        volume: format!("/dev/{vol}"),
                        disk: format!("/dev/{disk}"),
                        fs: field(&vi, "Type (Bundle):").unwrap_or_default().to_string(),
                    },
                }),
                _ => idle.push(vol),
            }
        }
        (ready, idle)
    }

    pub fn space(p: &Path) -> Option<Space> {
        statvfs_space(p)
    }

    /// Unmount and mount again: the only sure way past the unified cache.
    pub fn drop_cache(card: &mut Card) -> Result<(), String> {
        for verb in ["unmount", "mount"] {
            run("diskutil", &[verb, &card.volume]).map_err(|e| err!(E530, "{e}"))?;
        }
        let i = info(&card.volume).ok_or_else(|| err!(E531, "card vanished after remount"))?;
        card.mount = PathBuf::from(field(&i, "Mount Point:").ok_or_else(|| err!(E532, "card did not remount"))?);
        Ok(())
    }

    pub fn open_uncached(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::File::open(path)
    }

    pub fn unmount(card: &Card) -> Result<(), String> {
        run("diskutil", &["unmount", &card.volume]).map(|_| ())
    }

    pub fn eject(card: &Card) -> Result<(), String> {
        run("diskutil", &["eject", &card.disk]).map(|_| ())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;

    /// (Windows mounts volumes itself; look never reports one unmounted)
    pub const AUTOMOUNT: Duration = Duration::from_secs(0);
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_STORAGE_EJECT_MEDIA,
        IOCTL_STORAGE_MEDIA_REMOVAL, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    struct H(HANDLE);
    impl Drop for H {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open_volume(letter: char, access: u32) -> Option<H> {
        let p = wide(&format!("\\\\.\\{letter}:"));
        let h = unsafe {
            CreateFileW(p.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
        };
        (h != INVALID_HANDLE_VALUE).then_some(H(h))
    }

    fn ioctl(h: &H, code: u32, input: &[u8], out: &mut [u8]) -> bool {
        let mut n = 0u32;
        unsafe {
            DeviceIoControl(
                h.0,
                code,
                input.as_ptr().cast(),
                input.len() as u32,
                out.as_mut_ptr().cast(),
                out.len() as u32,
                &mut n,
                std::ptr::null_mut(),
            ) != 0
        }
    }

    fn is_rockbox(letter: char) -> bool {
        let Some(h) = open_volume(letter, 0) else { return false };
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let qb = unsafe { std::slice::from_raw_parts((&q as *const STORAGE_PROPERTY_QUERY).cast::<u8>(), std::mem::size_of_val(&q)) };
        let mut buf = vec![0u8; 1024];
        if !ioctl(&h, IOCTL_STORAGE_QUERY_PROPERTY, qb, &mut buf) {
            return false;
        }
        let d = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
        let s = |off: u32| -> String {
            if off == 0 || off as usize >= buf.len() {
                return String::new();
            }
            let b = &buf[off as usize..];
            String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).trim().to_string()
        };
        s(d.VendorIdOffset) == "Rockbox" && s(d.ProductIdOffset).starts_with("Internal Storage")
    }

    /// (Which USB device a drive is on isn't read here: any player's
    /// counts.)
    pub fn look(_kind: Option<Kind>) -> Look {
        let mask = unsafe { GetLogicalDrives() };
        let n = (2..26u32).filter(|&i| mask & (1 << i) != 0 && is_rockbox((b'A' + i as u8) as char)).count();
        if n > 1 {
            return Look::Several(n);
        }
        for i in 2..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = wide(&format!("{letter}:\\"));
            if unsafe { GetDriveTypeW(root.as_ptr()) } < 2 || !is_rockbox(letter) {
                continue;
            }
            let mount = PathBuf::from(format!("{letter}:\\"));
            if std::fs::read_dir(&mount).is_err() {
                return Look::NoMedia;
            }
            // "FAT32", "exFAT", "NTFS"
            let mut name = [0u16; 32];
            let ok = unsafe {
                GetVolumeInformationW(
                    root.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                )
            };
            let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            let fs = if ok != 0 { String::from_utf16_lossy(&name[..n]) } else { String::new() };
            return Look::Ready(Card { mount, volume: letter.to_string(), disk: letter.to_string(), fs });
        }
        Look::Absent
    }

    pub fn mount(_vol: &str) -> Result<(), String> {
        Ok(()) // Windows mounts volumes itself
    }

    /// Removable drives (card readers): Windows mounts them itself.
    pub fn readers() -> (Vec<Reader>, Vec<String>) {
        let mut ready = Vec::new();
        let mask = unsafe { GetLogicalDrives() };
        for i in 2..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = wide(&format!("{letter}:\\"));
            // DRIVE_REMOVABLE
            if unsafe { GetDriveTypeW(root.as_ptr()) } != 2 || is_rockbox(letter) {
                continue;
            }
            let (mut label, mut name) = ([0u16; 64], [0u16; 32]);
            let ok = unsafe {
                GetVolumeInformationW(
                    root.as_ptr(),
                    label.as_mut_ptr(),
                    label.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                )
            };
            if ok == 0 {
                continue; // no card in the reader
            }
            let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
            let mut total = 0u64;
            unsafe { GetDiskFreeSpaceExW(root.as_ptr(), std::ptr::null_mut(), &mut total, std::ptr::null_mut()) };
            ready.push(Reader {
                label: text(&label),
                size: total,
                card: Card { mount: PathBuf::from(format!("{letter}:\\")), volume: letter.to_string(), disk: letter.to_string(), fs: text(&name) },
            });
        }
        (ready, Vec::new())
    }

    pub fn space(p: &Path) -> Option<Space> {
        let w = wide(&p.to_string_lossy());
        let (mut free, mut total) = (0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) } == 0 {
            return None;
        }
        // the cluster wants the root ("E:\\"), which the mount is
        let (mut spc, mut bps, mut nfree, mut ntotal) = (0u32, 0u32, 0u32, 0u32);
        let ok = unsafe { GetDiskFreeSpaceW(w.as_ptr(), &mut spc, &mut bps, &mut nfree, &mut ntotal) } != 0;
        let cluster = if ok { spc as u64 * bps as u64 } else { 32 << 10 };
        Some(Space { free, total, cluster: cluster.clamp(512, 1 << 20) })
    }

    fn letter(card: &Card) -> char {
        card.volume.chars().next().unwrap_or('Z')
    }

    /// The lock fails while any file on the volume is open, and Windows
    /// Defender opens each file just written to scan it: keep trying a while.
    fn lock(h: &H) -> bool {
        let t0 = std::time::Instant::now();
        loop {
            if ioctl(h, FSCTL_LOCK_VOLUME, &[], &mut []) {
                return true;
            }
            if t0.elapsed() > Duration::from_secs(20) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Lock + dismount: the next access mounts it fresh, with no cache.
    pub fn drop_cache(card: &mut Card) -> Result<(), String> {
        let h = open_volume(letter(card), GENERIC_READ | GENERIC_WRITE).ok_or_else(|| err!(E533, "cannot open the card's volume"))?;
        if !lock(&h) {
            return Err(err!(E534, "the card is in use by another program"));
        }
        ioctl(&h, FSCTL_DISMOUNT_VOLUME, &[], &mut []);
        Ok(())
    }

    pub fn open_uncached(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::File::open(path)
    }

    pub fn unmount(card: &Card) -> Result<(), String> {
        let h = open_volume(letter(card), GENERIC_READ | GENERIC_WRITE).ok_or("cannot open the card's volume")?;
        if !lock(&h) {
            return Err("the card is in use by another program".into());
        }
        ioctl(&h, FSCTL_DISMOUNT_VOLUME, &[], &mut []);
        Ok(())
    }

    pub fn eject(card: &Card) -> Result<(), String> {
        let h = open_volume(letter(card), GENERIC_READ | GENERIC_WRITE).ok_or("cannot open the card's volume")?;
        if !lock(&h) {
            return Err("the card is in use by another program".into());
        }
        ioctl(&h, FSCTL_DISMOUNT_VOLUME, &[], &mut []);
        ioctl(&h, IOCTL_STORAGE_MEDIA_REMOVAL, &[0u8], &mut []);
        ioctl(&h, IOCTL_STORAGE_EJECT_MEDIA, &[], &mut []);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::diskutil::*;

    #[test]
    fn filesystems() {
        use super::is_fat;
        // Linux, macOS, Windows names
        for fat in ["vfat", "msdos", "FAT32", "FAT", "fat16"] {
            assert_eq!(is_fat(fat), Some(true), "{fat}");
        }
        for not in ["exfat", "exFAT", "NTFS", "ntfs3", "fuseblk", "hfs"] {
            assert_eq!(is_fat(not), Some(false), "{not}");
        }
        // what a card reader may show: FAT, and exFAT to refuse with the fix
        for fs in ["vfat", "FAT32", "msdos", "exfat", "exFAT", "fuseblk"] {
            assert!(super::card_fs(fs), "{fs}");
        }
        for fs in ["ext4", "NTFS", "apfs", "btrfs", ""] {
            assert!(!super::card_fs(fs), "{fs}");
        }
        assert_eq!(bytes("31.9 GB (31914983424 Bytes) (exactly 62333952 512-Byte-Units)"), Some(31914983424));
        assert_eq!(bytes("0 B"), None);
        assert_eq!(is_fat(""), None);
        assert!(super::not_fat("exfat").starts_with("E511") && super::not_fat("exfat").contains("formatted exFAT"));
    }

    const LIST: &str = "/dev/disk4 (external, physical):
   #:                       TYPE NAME                    SIZE       IDENTIFIER
   0:     FDisk_partition_scheme                        *15.5 GB    disk4
   1:                 DOS_FAT_32 STICK                   15.5 GB    disk4s1

/dev/disk6 (external, physical):
   #:                       TYPE NAME                    SIZE       IDENTIFIER
   0:     FDisk_partition_scheme                        *31.7 GB    disk6
   1:                 DOS_FAT_32 MY CARD                 31.7 GB    disk6s1
   2:                 DOS_FAT_32 SECOND              1.0 GB     disk6s2

/dev/disk7 (external, physical):
   #:                       TYPE NAME                    SIZE       IDENTIFIER
   0:                            BARE                   *8.0 GB     disk7
";

    #[test]
    fn diskutil_list() {
        let d = disks(LIST);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0], ("disk4".to_string(), vec!["disk4s1".to_string()]));
        assert_eq!(d[1], ("disk6".to_string(), vec!["disk6s1".to_string(), "disk6s2".to_string()]));
        // a card with no partition table is its own volume
        assert_eq!(d[2], ("disk7".to_string(), vec![]));
        assert!(disks("").is_empty());
    }

    #[test]
    fn diskutil_info() {
        let whole = "   Device Identifier:         disk6
   Device Node:               /dev/disk6
   Whole:                     Yes
   Device / Media Name:       Rockbox Internal Storage
   Disk Size:                 31.7 GB (31719424000 Bytes) (exactly 61952000 512-Byte-Units)
";
        // what is mounted names the card, not the player
        let part = "   Device Identifier:         disk6s1
   Device Node:               /dev/disk6s1
   Whole:                     No
   Part of Whole:             disk6
   Volume Name:               MY CARD
   Mounted:                   Yes
   Mount Point:               /Volumes/MY CARD
   Device / Media Name:       Untitled 1
";
        assert!(rockbox(whole));
        assert!(!rockbox(part));
        assert!(!rockbox("   Device / Media Name:       SanDisk Ultra\n"));
        assert_eq!(field(part, "Mounted:"), Some("Yes"));
        assert_eq!(field(part, "Mount Point:"), Some("/Volumes/MY CARD"));
        assert_eq!(field(whole, "Mount Point:"), None);
    }
}

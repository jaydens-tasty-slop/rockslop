//! The real backend: finds players on USB and runs flash / restore jobs.
//!
//! A flash is: identify the player in download mode, back up its whole
//! flash (skipped when an identical backup is on file), check the package's
//! expectations against it, write only the sectors that change (never the
//! bootloader or the per-unit sectors), checksum, reboot into Rockbox, then
//! copy the card files over Rockbox's own USB disk, read them back, eject.

use super::backup::{self, Backup};
use super::board;
use super::flag;
use super::keytest;
use super::rdm::{Rdm, XIP_RUN};
use super::sdcard::{self, Look};
use super::sl6801_triage;
use super::touchtest;
use super::sl6806::{self, Rom};
use super::ts17::{self, Ts17};
use super::usb;
use super::yp3::{self, crc32, Yp3};
use super::*;
use crate::err;
use crate::pkg::{hex, sha256, Package};
use crate::triage;
use std::cell::Cell;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

/// VID, download-mode PID, stock PID, and Rockbox's PIDs (VID 0x1209:
/// one per model where the models' builds differ).
fn ident(kind: Kind) -> (u16, u16, u16, &'static [u16]) {
    match kind {
        Kind::Yp3 => (yp3::VID, yp3::PID_ROM, yp3::PID_STOCK, kind.rockbox_pids()),
        Kind::Ts17 => (ts17::VID, ts17::PID_ADFU, ts17::PID_STOCK, kind.rockbox_pids()),
        // stock's USB disk has the download mode's id: the serial tells
        Kind::Yp4 => (yp3::VID, yp3::PID_ROM, yp3::PID_ROM, kind.rockbox_pids()),
    }
}

/// One session with a player in download mode.
enum Dev {
    Yp3(Yp3),
    Ts17(Ts17),
    Yp4(Rom),
}

impl Dev {
    /// What its keys read, if they were tested.
    fn keys(&self) -> Vec<String> {
        match self {
            Dev::Yp3(y) => y.keys.clone(),
            _ => Vec::new(),
        }
    }

    /// `Outcome::other`, for the flag written, if it is new here.
    fn other(&self, f: Option<flag::Flag>, fresh: bool) -> Option<board::Board> {
        match self {
            Dev::Yp3(y) if fresh => f.and_then(|f| keytest::other(f.board, y.tested)),
            _ => None,
        }
    }
}

/// Courtesy lock shared with the rockbox-yp3 dev tools, so a flash never
/// interleaves with their traffic: the family's file (`/tmp/yp3dev.lock`),
/// held alone. Kept to one port (`usb::PORT_VAR`), as auto-rockbox does:
/// that port's file alone, and the family's shared with whoever is on
/// other ports; a tool that takes the whole family still keeps out, and
/// is kept out.
pub(crate) struct DevLock(#[allow(dead_code)] Option<std::fs::File>, #[allow(dead_code)] Option<usb::PortLock>);

#[cfg(unix)]
pub(crate) fn dev_lock(kind: Kind) -> Result<DevLock, String> {
    // (a simulated player isn't one the dev tools drive)
    #[cfg(test)]
    if super::bench::on() {
        return Ok(DevLock(None, None));
    }
    lock_in(&format!("/tmp/{}dev.lock", kind.id()), usb::only_port().as_deref())
}

#[cfg(unix)]
fn lock_in(family: &str, port: Option<&str>) -> Result<DevLock, String> {
    use std::os::unix::io::AsRawFd;
    let port = port.map(usb::lock_port).transpose()?;
    let Ok(f) = std::fs::OpenOptions::new().write(true).open(family) else { return Ok(DevLock(None, port)) };
    let how = if port.is_some() { libc::LOCK_SH } else { libc::LOCK_EX };
    if unsafe { libc::flock(f.as_raw_fd(), how | libc::LOCK_NB) } != 0 {
        return Err(usb::held(family));
    }
    Ok(DevLock(Some(f), port))
}

#[cfg(not(unix))]
pub(crate) fn dev_lock(_kind: Kind) -> Result<DevLock, String> {
    Ok(DevLock(None, None))
}

pub struct Real {
    guarded: HashMap<Kind, Instant>,
    rdm: Rdm,
    /// the stock image the last flash of each player put on the card
    stock: HashMap<Kind, Backup>,
    /// the unknown-player path is open (`Cmd::Survey`): the bus as last
    /// reported, and the chip ids of Actions download modes by where they sit
    survey: Option<Vec<usb::Plugged>>,
    chips: HashMap<(u8, u8), Option<u16>>,
    /// the model the user picked (`Cmd::Pick`): its download-mode key
    picked: Option<board::Board>,
    /// a player language was picked here and burnt: the card's own `lang:`
    /// setting, which would override it, goes at the next card sync
    lang_picked: std::collections::HashSet<Kind>,
    /// an install that ended at its card step: what the end of a card sync
    /// has to say of it
    owed: HashMap<Kind, Outcome>,
    #[cfg(feature = "bench")]
    pub bench: super::switches::Switches,
}

impl Real {
    pub fn new() -> Real {
        Real {
            guarded: HashMap::new(),
            rdm: Rdm::new(),
            stock: HashMap::new(),
            survey: None,
            chips: HashMap::new(),
            picked: None,
            lang_picked: Default::default(),
            owed: HashMap::new(),
            #[cfg(feature = "bench")]
            bench: Default::default(),
        }
    }

    /// Every device on the bus, when it changed; an Actions download mode
    /// with its chip id (read once per arrival, by the ROM's identify
    /// command, which writes nothing).
    fn survey_bus(&mut self, ev: &Sink) {
        let mut all = usb::all();
        for p in all.iter_mut().filter(|p| (p.vid, p.pid) == (ts17::VID, ts17::PID_ADFU)) {
            if !self.chips.contains_key(&p.at) {
                let Ok(_l) = dev_lock(Kind::Ts17) else { continue };
                let chip = Ts17::open().and_then(|mut t| t.identify()).ok();
                self.chips.insert(p.at, chip);
            }
            p.chip = self.chips[&p.at];
        }
        if self.survey.as_ref() != Some(&all) {
            ev.send(Event::Bus(all.clone()));
            self.survey = Some(all);
        }
    }
}

/// One player of a family at a time: two look the same on USB (the
/// SL6801's and SL6806's download modes give one id and one serial on
/// every unit, and Rockbox one id per build), so nothing tells which one
/// a job would reach, or whose card it would fill.
fn one_player(kind: Kind) -> Result<(), String> {
    let n = players(&usb::list(), kind);
    if n > 1 {
        return Err(err!(E219, "{n} {} players are plugged in, and nothing tells them apart on USB: unplug all but the one to install. Nothing was written", kind.name()));
    }
    Ok(())
}

/// How many of a family's players are on the bus, in any mode: two alike
/// (the same ids, the same serial) are still two.
fn players(list: &[usb::Attached], kind: Kind) -> usize {
    seen_in(list).iter().filter(|s| s.kind == kind).count()
}

/// What is on the bus, each family in each mode once.
fn seen_now() -> Vec<Seen> {
    let mut out = Vec::new();
    for s in seen_in(&usb::list()) {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Each device as each family it can be: one entry per device and family.
fn seen_in(list: &[usb::Attached]) -> Vec<Seen> {
    let mut out = Vec::new();
    for a in list {
        let (v, p, ok) = (a.vid, a.pid, a.ok);
        // 301a:2800 is the YP3's download mode, and the YP4 family's
        // download mode and stock: only the serial tells them apart
        let shared = (v, p) == (yp3::VID, yp3::PID_ROM);
        let sl6806 = yp3::is_sl6806(a.serial.as_deref());
        for kind in [Kind::Yp3, Kind::Ts17, Kind::Yp4] {
            if shared && sl6806 != (kind == Kind::Yp4) {
                continue;
            }
            let (vid, rom, stock, rb) = ident(kind);
            let mode = if kind == Kind::Yp4 && a.serial.as_deref() == Some(yp3::SERIAL_SL6806_STOCK) {
                Mode::Stock
            } else if v == vid && p == rom {
                Mode::Rom
            } else if v == vid && p == stock {
                Mode::Stock
            } else if v == ROCKBOX_VID && rb.contains(&p) {
                Mode::Rockbox
            } else {
                continue;
            };
            // only download mode is opened, and the TS17's stock firmware (to
            // kick it there): a disk the system keeps to itself (Windows'
            // and macOS's own storage driver) is no obstacle otherwise
            let opened = mode == Mode::Rom || (kind == Kind::Ts17 && mode == Mode::Stock);
            let board = match (mode, p) {
                // (the YP3 family's one build doesn't say which model)
                (Mode::Rockbox, p) if kind != Kind::Yp3 => board::Board::of_rockbox_pid(p),
                _ => None,
            };
            out.push(Seen { kind, mode, access: ok || !opened, board });
        }
    }
    out
}

/// Wait for the player to show up in one of `modes` (stably).
fn wait_mode(kind: Kind, modes: &[Mode], timeout: Duration, mut tick: impl FnMut(f32)) -> Option<Mode> {
    // (a simulated player is there at once, or never)
    #[cfg(test)]
    let timeout = if super::bench::on() { Duration::from_millis(50) } else { timeout };
    let t0 = Instant::now();
    let mut stable = (None, 0);
    while t0.elapsed() < timeout {
        let m = seen_now().into_iter().find(|s| s.kind == kind && modes.contains(&s.mode)).map(|s| s.mode);
        stable = if m.is_some() && m == stable.0 { (m, stable.1 + 1) } else { (m, 1) };
        if m.is_some() && stable.1 >= 3 {
            return m;
        }
        tick(t0.elapsed().as_secs_f32());
        pause(Duration::from_millis(150));
    }
    None
}

fn mv_text(mv: Option<u32>) -> String {
    mv.map(|m| format!("{}.{:02} V", m / 1000, m % 1000 / 10)).unwrap_or_else(|| "--".into())
}

/// Enough charge to flash: 3.3 V or more, or no reading at all (nothing
/// then says the cell is low). The background check and the probe both
/// mark the CELL line with it, so one reading never shows pass and fail.
fn cell_ok(mv: Option<u32>) -> bool {
    mv.is_none_or(|m| m >= 3300)
}

impl Backend for Real {
    fn scan(&mut self, ev: &Sink) -> Vec<Seen> {
        let now = seen_now();
        // the unknown-player path: hands off (the guard writes the PMU)
        if self.survey.is_some() {
            self.survey_bus(ev);
            return now;
        }
        // Nothing stops the charger while a player sits in download mode:
        // look at it every minute.
        for s in &now {
            if s.mode != Mode::Rom || !s.access {
                continue;
            }
            if self.guarded.get(&s.kind).map(|t| t.elapsed() < Duration::from_secs(60)) == Some(true) {
                continue;
            }
            // its chip not known for sure: it isn't touched (it is asked for
            // its serial again, so a later look may know)
            if s.kind == Kind::Yp3 && !usb::list().iter().any(|a| (a.vid, a.pid) == (yp3::VID, yp3::PID_ROM) && yp3::is_sl6801(a.serial.as_deref())) {
                continue;
            }
            self.guarded.insert(s.kind, Instant::now());
            let Ok(_lock) = dev_lock(s.kind) else { continue };
            let r = match s.kind {
                Kind::Yp3 => Yp3::open().and_then(|mut y| y.battery_guard().map(|(mv, c, st)| (Some(mv), c, st))),
                Kind::Ts17 => Ts17::open().and_then(|mut t| {
                    t.install()?;
                    t.charger_guard()
                }),
                // its ROM has no way to the charger (the Done screen says unplug)
                Kind::Yp4 => continue,
            };
            if let Ok((mv, charging, stopped)) = r {
                let what = if stopped {
                    "CHARGER STOPPED"
                } else if charging {
                    "CHARGING"
                } else {
                    "CHARGER OFF"
                };
                ev.probe("CELL", format!("{}  {what}", mv_text(mv)), Some(cell_ok(mv)));
            }
        }
        now
    }

    fn run(&mut self, cmd: Cmd, ev: &Sink) -> Result<(), String> {
        match cmd {
            Cmd::Watch(_) => Ok(()),
            Cmd::Pick(b) => {
                self.picked = Some(b);
                Ok(())
            }
            Cmd::Kick(kind) => {
                let _l = dev_lock(kind)?;
                kick(kind, ev)
            }
            Cmd::Probe(kind) => {
                let _l = dev_lock(kind)?;
                ev.phase(Phase::Connect);
                let mut d = self.connect(kind, false, ev)?;
                self.guarded.insert(kind, Instant::now());
                self.probe(&mut d, ev)?;
                ev.send(Event::Ready);
                Ok(())
            }
            Cmd::Flash { kind, package, any_board, model, pick, ask, lang } => {
                let _l = dev_lock(kind)?;
                let r = self.flash(kind, &package, any_board, model, pick, ask, lang.as_deref(), ev);
                if r.is_err() {
                    charger_safe(kind);
                }
                r
            }
            Cmd::Flag(action) => {
                let _l = dev_lock(Kind::Yp3)?;
                let r = self.flag(action, ev);
                if r.is_err() {
                    charger_safe(Kind::Yp3);
                }
                r
            }
            Cmd::Boot(kind) => {
                let _l = dev_lock(kind)?;
                ev.phase(Phase::Connect);
                let d = self.connect(kind, false, ev)?;
                self.guarded.insert(kind, Instant::now());
                self.reboot(d, kind, None, ev)?;
                ev.send(Event::Done(Outcome { replug: kind == Kind::Yp4, ..Default::default() }));
                Ok(())
            }
            Cmd::Restore { kind, image, force, unsummed } => {
                let _l = dev_lock(kind)?;
                let r = self.restore(kind, &image, force, unsummed, ev);
                if r.is_err() {
                    charger_safe(kind);
                }
                r
            }
            Cmd::FindStock(kind) => {
                let _l = dev_lock(kind)?;
                let r = self.find_stock(kind, ev);
                // (it stays in download mode while the user picks)
                charger_safe(kind);
                r
            }
            Cmd::Sync { kind, package } => {
                let _l = dev_lock(kind)?;
                self.sync(kind, &package, ev)
            }
            Cmd::FindCard => {
                let offer = find_reader(ev)?;
                ev.send(Event::CardOffer(offer));
                Ok(())
            }
            Cmd::SyncTo { kind, package, mount } => self.sync_to(kind, &package, &mount, ev),
            Cmd::Survey(on) => {
                // an empty list first: the next scan reports the bus
                self.survey = on.then(Vec::new);
                self.chips.clear();
                Ok(())
            }
            Cmd::Triage { usb, answers } => self.triage(usb, &answers, ev),
        }
    }
}

/// After a failure with the player still in download mode, make sure it is
/// not left charging unsupervised.
fn charger_safe(kind: Kind) {
    // two alike: the job was refused (E219), and the first to answer may be
    // the other one
    if one_player(kind).is_err() {
        return;
    }
    match kind {
        Kind::Yp3 => {
            if let Ok(mut y) = Yp3::open() {
                let _ = y.charge_off();
            }
        }
        Kind::Ts17 => {
            if let Ok(mut t) = Ts17::open() {
                let _ = t.install().and_then(|_| t.charger_guard());
            }
        }
        // nothing to do from its ROM: the failure screen says unplug
        Kind::Yp4 => {}
    }
}

/// A YP3-family player whose flash is laid out as `img`'s (a restore), or as
/// a package's (`TABLE`). On another layout the boot loader reaches into
/// what would be written, and the boot ROM won't start a broken one
/// (clean-room facts F-0298..F-0300): never, whatever the brakes.
/// The refusals of a CPU, and of a flash chip, that aren't the family's.
fn wrong_cpu(what: &str) -> String {
    err!(E262, "CPU check failed: {what}")
}

fn wrong_flash(what: &str) -> String {
    err!(E263, "FLASH check failed: {what}")
}

/// The probe's look at where a player's flash (its start, `head`; the TS17
/// family's descrambled) puts the firmware: what it found, or what is wrong
/// and the refusal. (The YP3 family's is checked after the backup.)
fn nor(kind: Kind, head: &[u8]) -> Result<String, (String, String)> {
    let failed = |v: &str| format!("NOR check failed: {v}");
    match kind {
        Kind::Yp3 => Ok("2 MiB".into()),
        Kind::Yp4 => match sl6806::window(head) {
            Some((lo, hi)) => Ok(format!("4 MiB, FIRM @ 0x{lo:X}, PSMP @ 0x{hi:X}")),
            None => {
                let v = "no boot header and partition table rockslop knows";
                Err((v.into(), err!(E268, "{}", failed(v))))
            }
        },
        // the firmware goes in fw0_sys: refuse a player whose table puts it
        // anywhere else (another model, another layout)
        Kind::Ts17 => match head.get(0x1000..).and_then(|t| (t.get(..4)? == b"ACPT").then(|| ts17::partition(t, "fw0_sys"))) {
            None => {
                let v = "no ACPT partition table at 0x1000";
                Err((v.into(), err!(E264, "{}", failed(v))))
            }
            Some(Some((off, size))) if (off, off.wrapping_add(size)) == ts17::WRITABLE => Ok("4 MiB, fw0_sys @ 0x14000".into()),
            Some(p) => {
                let v = match p {
                    Some((o, s)) => format!("fw0_sys at 0x{o:X} +0x{s:X}, not 0x{:X} +0x{:X}", ts17::SYS, ts17::WRITABLE.1 - ts17::SYS),
                    None => "no fw0_sys in the partition table".into(),
                };
                let e = err!(E265, "{}", failed(&v));
                Err((v, e))
            }
        },
    }
}

/// Where rockslop may write on this player.
fn window_of(kind: Kind, cur: &[u8]) -> Result<(u32, u32), String> {
    backup::window(kind, cur).ok_or_else(|| err!(E269, "this player's partition table isn't one rockslop knows: nothing was written"))
}

/// `id`, if it is a TS17 or TS28 (as the flash has it: `named`), unknown if
/// its boot loader isn't theirs. The other families' as it is. Every
/// maker's Actions players answer alike on USB, and others have this chip:
/// only the flash says which player it is.
fn lark_only(named: &board::Ident, id: board::Ident, cur: &[u8]) -> Result<board::Ident, String> {
    if named.kind != Kind::Ts17 {
        return Ok(id);
    }
    if !named.known() {
        return Err(err!(E163, "this Actions player is not a TS17 or TS28 ({}): their Rockbox can't run on it. Nothing was written", named.why));
    }
    Ok(match ts17::other_loader(cur) {
        Some(sum) => board::Ident { boards: Vec::new(), why: format!("{}, but a boot loader rockslop doesn't know, sha256 {}", id.why, &sum[..16]), ..id },
        None => id,
    })
}

/// Which of `flash`'s checks stops an ordinary install on this player, for
/// triage's report (`id`: what its flash says it is; `chip`: the refusal of
/// its flash chip or CPU, if one isn't known). Only those that go by
/// the player, not by the package.
pub(super) fn verdict(kind: Kind, cur: &[u8], id: &board::Ident, chip: Option<String>) -> String {
    let names = |b: &[board::Board]| b.iter().map(|b| b.name()).collect::<Vec<_>>().join(" or ");
    let checks = move || -> Result<String, String> {
        chip.map_or(Ok(()), Err)?;
        let head = if kind == Kind::Ts17 { ts17::head_in_cells(cur) } else { cur.to_vec() };
        nor(kind, &head).map_err(|e| e.1)?;
        same_layout(kind, cur, None)?;
        window_of(kind, cur)?;
        let mut named = id.clone();
        let new_stock = board::new_stock(kind, cur);
        if let Some(b) = &new_stock {
            named.boards = b.clone();
        }
        let id = lark_only(&named, named.clone(), cur)?;
        let new = new_stock.is_some() || board::new_version(kind, cur);
        if new || kind == Kind::Yp3 && in_partition(kind, cur, flag::SECTOR, flag::END).is_some() {
            flag_room(cur)?;
        }
        match &id.boards[..] {
            [] if board::cpr_table(kind, cur) => Err(board::front_keys()),
            [] if new => Ok("none: a new stock version, and its owner is asked which model it is".into()),
            [] => Err(board::unknown(&id)),
            b => Ok(format!("none, with a package for the {}", names(b))),
        }
    };
    match checks() {
        Ok(s) => format!("what stops an ordinary install: {s}"),
        // (MODEL has the why)
        Err(e) => format!("what stops an ordinary install: {}", e.replace(TRIAGE_IT, "").replace(&format!(" ({})", id.why), "").replace(". Nothing was written", "")),
    }
}

/// What to do about a player that is refused for good, after E304's words
/// (a restore of another player's image is refused without it).
const TRIAGE_IT: &str = ". TRIAGE IT reads the player without writing anything, for a bug report: that's how its own Rockbox gets made.";

/// Where a YP3-family player's partition table is, by its flash's first
/// sector (the family's place, where that says nothing one can read).
fn table_in(head: &[u8]) -> u32 {
    let at = yp3::table_at(head);
    if at % yp3::SECTOR == 0 && at < Kind::Yp3.geometry().unit.0 { at } else { yp3::TABLE }
}

fn same_layout(kind: Kind, cur: &[u8], img: Option<&[u8]>) -> Result<(), String> {
    let at = yp3::table_elsewhere(cur);
    // (an install: the MP230's own layout has packages too, `for_layout`)
    let fine = match img {
        Some(i) => at == yp3::table_elsewhere(i),
        None => at.is_none() || backup::boot(kind, cur) == backup::Boot::Is(board::Board::Mp230),
    };
    if kind != Kind::Yp3 || fine {
        return Ok(());
    }
    Err(err!(
        E304,
        "this player's flash is laid out differently (its partition table is at 0x{:06x}): this would overwrite part of its boot loader, and it would not start again. Nothing was written{}",
        at.unwrap_or(yp3::TABLE),
        if img.is_none() { TRIAGE_IT } else { "" }
    ))
}

/// A package or an image for players with their partition table at `made`,
/// on this one: no switch goes past it. The boot loader would copy
/// Rockbox's start from the wrong place, or be written over itself.
fn for_layout(cur: &[u8], made: u32) -> Result<(), String> {
    let at = yp3::table_at(cur);
    if at == made {
        return Ok(());
    }
    Err(err!(E307, "this package is for players with their partition table at 0x{made:06x}, and this one's is at 0x{at:06x}: Rockbox would not start on it. Nothing was written"))
}

fn kick(kind: Kind, ev: &Sink) -> Result<(), String> {
    match kind {
        Kind::Ts17 => {
            ev.info("stock firmware on the bus: asking it for download mode");
            let id = ts17::kick_stock()?;
            ev.ok(format!("{id} acknowledged 0xCB: rebooting into ADFU"));
            if wait_mode(kind, &[Mode::Rom], Duration::from_secs(30), |_| {}).is_none() {
                return Err(err!(E251, "the player did not come back in download mode"));
            }
            ev.send(Event::Ready);
            Ok(())
        }
        // Rockbox running: it restarts in download mode when asked. If it
        // can't be asked, the wait for the keys goes on as before.
        Kind::Yp3 => {
            match recovery_request(yp3::PID_ROCKBOX, ev) {
                Ok(()) if wait_mode(kind, &[Mode::Rom], Duration::from_secs(20), |_| {}).is_some() => {
                    ev.ok("Rockbox restarted in download mode")
                }
                Ok(()) => ev.warn("the player did not come back in download mode: enter it by hand"),
                Err(e) => ev.warn(format!("{e}: enter download mode by hand")),
            }
            // the job is over either way
            ev.send(Event::Ready);
            Ok(())
        }
        Kind::Yp4 => Err(err!(
            E253,
            "the YP4, M7 and D30 enter download mode by hand: switch it off, then hold its key while connecting USB (YP4 M, M7 Power + Vol-, D30 Vol-)"
        )),
    }
}

/// Rockbox's recovery request (usb_core.c, in builds with
/// HAVE_REBOOT_RECOVERY: the YP3 family's releases): a vendor request to
/// the device that restarts the player in its download mode, no keys.
/// Rockbox is showing its card, so the computer lets go of it first. The
/// error is a plain reason.
fn recovery_request(pid: u16, ev: &Sink) -> Result<(), String> {
    let c = usb::Control::open(ROCKBOX_VID, pid)?;
    match sdcard::look(Some(Kind::Yp3)) {
        Look::Ready(card) => {
            sdcard::unmount(&card).map_err(|e| format!("could not unmount the player's card ({e})"))?;
            ev.dim(format!("unmounted the player's card ({})", card.mount.display()));
        }
        Look::Several(_) => return Err("more than one player's card is on this computer".into()),
        _ => {}
    }
    ev.info("asking Rockbox to restart in download mode");
    match c.vendor_out(0x52, 0x5242, 0x5243, Duration::from_secs(2)) {
        usb::Sent::Done => Ok(()),
        usb::Sent::Refused => Err("this Rockbox build doesn't take the request".into()),
        // a player that restarts at once can drop the status stage
        usb::Sent::Unsure(e) => {
            ev.dim(format!("the request: {e}"));
            Ok(())
        }
    }
}

/// The YP4 family's download mode, answering. It may close soon after it
/// opens with nothing asked of it, so a flash asks for it only once the
/// user has pressed FLASH; if it doesn't answer, the user connects again
/// holding its `key` (`wait`), and the job goes on the moment it does.
fn rom_session(ev: &Sink, wait: bool, key: &str) -> Result<Rom, String> {
    let answering = || Rom::open().and_then(|mut r| {
        r.header()?;
        r.answers();
        Ok(r)
    });
    let t0 = Instant::now();
    let limit = Duration::from_secs(300);
    let mut asked = false;
    loop {
        let here = seen_now().iter().any(|s| s.kind == Kind::Yp4 && s.mode == Mode::Rom);
        let tried = if here { Some(answering()) } else { None };
        match tried {
            Some(Ok(r)) => {
                if asked {
                    ev.send(Event::NeedRom(false));
                    ev.ok("download mode is back");
                }
                return Ok(r);
            }
            Some(Err(e)) if !wait => return Err(e),
            Some(Err(e)) => ev.dim(format!("download mode not answering: {e}")),
            None if !wait => return Err(err!(E283, "the player is not in download mode: switch it off, then hold {key} while connecting USB")),
            None => {}
        }
        if !asked {
            ev.send(Event::NeedRom(true));
            ev.warn(format!("switch the player off, then hold {key} while connecting USB, and keep holding until it links"));
            asked = true;
        }
        // a session that closed may stay on the bus: wait for it to go,
        // then for it to come back
        while t0.elapsed() < limit && seen_now().iter().any(|s| s.kind == Kind::Yp4 && s.mode == Mode::Rom) {
            std::thread::sleep(Duration::from_millis(150));
        }
        let left = limit.saturating_sub(t0.elapsed());
        if left.is_zero() || wait_mode(Kind::Yp4, &[Mode::Rom], left, |_| {}).is_none() {
            ev.send(Event::NeedRom(false));
            return Err(sl6806::no_rom());
        }
    }
}

impl Real {
    /// `wait`: a YP4 that isn't answering is asked for again (a flash).
    fn connect(&mut self, kind: Kind, wait: bool, ev: &Sink) -> Result<Dev, String> {
        one_player(kind)?;
        let (vid, rom, _, _) = ident(kind);
        ev.info(format!("attaching to {vid:04x}:{rom:04x}"));
        Ok(match kind {
            Kind::Yp3 => Dev::Yp3(Yp3::open()?),
            Kind::Ts17 => Dev::Ts17(Ts17::open()?),
            Kind::Yp4 => Dev::Yp4(rom_session(ev, wait, board::Board::rom_key_of(self.picked))?),
        })
    }

    /// Identity checks; every one must pass before anything is written.
    fn probe(&mut self, d: &mut Dev, ev: &Sink) -> Result<(), String> {
        ev.phase(Phase::Probe);
        ev.send(Event::Lang(None));
        // a failed check is marked on the panel; its value goes in the error
        let fail = |k: &str, v: String| -> String {
            ev.probe(k, v.clone(), Some(false));
            v
        };
        let cpu_fail = |id: u32| wrong_cpu(&fail("CPU", format!("CPUID {id:08x}")));
        let low_battery = |mv: u32| err!(E270, "battery too low to flash safely ({})", mv_text(Some(mv)));
        match d {
            Dev::Yp3(y) => {
                let inq = y.inquiry()?;
                if !inq.contains("SMTLINK") {
                    return Err(err!(E260, "USB check failed: {}", fail("USB", format!("301a:2800 {inq}"))));
                }
                ev.probe("USB", format!("301a:2800 {inq}"), Some(true));
                let serial = y.serial.clone().unwrap_or_default();
                ev.probe("CHIP", format!("SL6801 (serial {serial})"), Some(yp3::is_sl6801(Some(&serial))));
                let info = y.info()?;
                ev.probe("PAYLOAD", "svc @0x806000 ONLINE", Some(true));
                if info[8] != yp3::CPUID {
                    return Err(cpu_fail(info[8]));
                }
                ev.probe("CPU", format!("CORTEX-M4 r0p1 (0x{:08X})", info[8]), Some(true));
                let j = y.jedec()?;
                match yp3::chip(j) {
                    Some((name, _)) => ev.probe("FLASH", format!("{name} 2 MiB ({:02x} {:02x} {:02x})", j[0], j[1], j[2]), Some(true)),
                    None => {
                        let v = format!("JEDEC {:02x} {:02x} {:02x}", j[0], j[1], j[2]);
                        ev.past(wrong_flash(&fail("FLASH", v)))?;
                    }
                }
                // which board: the table's header, else the settings
                // sector's record (a hint; the whole flash decides after
                // the backup)
                let at = table_in(&y.read_sector(0)?);
                let table = y.read_sector(at)?;
                let mut settings = Vec::new();
                let (lo, hi) = Kind::Yp3.geometry().unit;
                for a in (lo..hi).step_by(yp3::SECTOR as usize) {
                    settings.extend(y.read_sector(a)?);
                }
                let id = board::fake(Kind::Yp3, board::from_probe(Kind::Yp3, &table, &settings[..yp3::SECTOR as usize]));
                ev.send(Event::Unit(backup::Unit { kind: Kind::Yp3, fingerprint: Some(crc32(&settings)), table: table.get(..0x1C).map(<[u8]>::to_vec) }));
                model_line(&id, ev);
                ev.probe("FLAG", flag::describe(&y.read_sector(flag::SECTOR)?, &table), None);
                ev.send(Event::Lang(crate::langslot::name_in(&y.read_sector(crate::langslot::YP3_OFFSET)?)));
                let (mv, charging, stopped) = y.battery_guard()?;
                let what = if stopped {
                    "CHARGER STOPPED"
                } else if charging {
                    "CHARGING"
                } else {
                    "CHARGER OFF"
                };
                ev.probe("CELL", format!("{}  {what}", mv_text(Some(mv))), Some(cell_ok(Some(mv))));
                if !cell_ok(Some(mv)) {
                    ev.past(low_battery(mv))?;
                }
            }
            Dev::Ts17(t) => {
                let chip = t.identify()?;
                ev.probe("USB", "10d6:10d6 ADFU", Some(true));
                if chip != ts17::CHIP {
                    fail("CHIP", format!("0x{chip:04x}"));
                    return Err(ts17::wrong_chip(chip));
                }
                ev.probe("CHIP", format!("ACTIONS LARK 0x{chip:04X}"), Some(true));
                let (_, vtor) = t.install()?;
                ev.probe("HOOK", format!("gadget bus @0x01018000, VTOR {vtor:08x}"), Some(true));
                let cpuid = t.read32(0xE000_ED00)?;
                if cpuid != ts17::CPUID {
                    return Err(cpu_fail(cpuid));
                }
                ev.probe("CPU", format!("CORTEX-M4F r0p1 (0x{cpuid:08X})"), Some(true));
                t.nor_setup(false)?;
                let head = t.read_chunk(0)?;
                // the TS28 has the same chip and layout: only its model name differs
                // which model: the TS17, the TS28, or another (the flash
                // refuses that unless the user goes ahead)
                model_line(&board::lark(ts17::model(&head).as_deref()), ev);
                match nor(Kind::Ts17, &head) {
                    Ok(v) => ev.probe("NOR", v, Some(true)),
                    Err((v, e)) => {
                        fail("NOR", v);
                        ev.past(e)?;
                    }
                }
                let (mv, charging, stopped) = t.charger_guard()?;
                let what = if stopped {
                    "CHARGER STOPPED"
                } else if charging {
                    "CHARGER GUARDED"
                } else {
                    "CHARGER OFF"
                };
                ev.probe("CELL", format!("{}  {what}", mv_text(mv)), Some(cell_ok(mv)));
                if let Some(m) = mv.filter(|&m| !cell_ok(Some(m))) {
                    ev.past(low_battery(m))?;
                }
            }
            Dev::Yp4(r) => {
                ev.probe("USB", format!("301a:2800 SMTLINK (serial {})", r.serial().unwrap_or_default()), Some(true));
                ev.probe("CHIP", "SL6806", Some(true));
                let head = r.header()?;
                match nor(Kind::Yp4, &head) {
                    Ok(v) => ev.probe("NOR", v, Some(true)),
                    Err((v, e)) => {
                        fail("NOR", v);
                        return Err(e);
                    }
                }
                let mut unit = Vec::new();
                let (lo, hi) = Kind::Yp4.geometry().unit;
                for a in (lo..hi).step_by(sl6806::SECTOR as usize) {
                    unit.extend(r.read(a, sl6806::SECTOR)?);
                }
                ev.send(Event::Unit(backup::Unit { kind: Kind::Yp4, fingerprint: Some(crc32(&unit)), table: backup::table_line(Kind::Yp4, &head) }));
                model_line(&board::sl6806(&head), ev);
                // its ROM can't read the cell: the user said it's charged
                ev.probe("CELL", "not readable in download mode", None);
            }
        }
        Ok(())
    }

    /// The whole flash, as stored (TS17: raw cells). Reuses sectors from
    /// earlier backups when the player's own CRCs say they are identical.
    fn dump(&mut self, d: &mut Dev, ev: &Sink) -> Result<Vec<u8>, String> {
        self.dump_all(d, ev).map_err(|e| self.lost(d, "Nothing was written.", e))
    }

    /// `e`, or if a YP4-family player's download mode is lost, the way on.
    fn lost(&self, d: &Dev, state: &str, e: String) -> String {
        if !matches!(d, Dev::Yp4(r) if r.lost) {
            return e;
        }
        let key = match self.picked.and_then(board::Board::rom_key) {
            Some(k) => k.to_string(),
            None => "its key (YP4: M; M7: POWER + VOL-; D30: VOL-)".into(),
        };
        err!(E285, "the player's download mode stopped answering, and trying again didn't bring it back ({e}). {state} Unplug the player and hold its power key (the YP4's: the centre of the pad) 10 seconds or more. If it starts, switch it off. Then hold {key} while connecting USB, keep holding until it links, and run the same install or restore again")
    }

    fn dump_all(&mut self, d: &mut Dev, ev: &Sink) -> Result<Vec<u8>, String> {
        ev.phase(Phase::Backup);
        match d {
            Dev::Yp3(y) => {
                let g = Kind::Yp3.geometry();
                let n = g.size / g.sector;
                ev.info("sector CRC32 scan on the player");
                let crcs = y.flash_crcs(0, n)?;
                // known sectors: erased, or in a backup already on disk
                let mut known: HashMap<u32, Vec<u8>> = HashMap::new();
                let blank = vec![0xffu8; g.sector as usize];
                known.insert(crc32(&blank), blank);
                for b in backup::list(Kind::Yp3).iter().take(4) {
                    if let Ok(img) = std::fs::read(&b.path) {
                        for s in img.chunks(g.sector as usize) {
                            known.entry(crc32(s)).or_insert_with(|| s.to_vec());
                        }
                    }
                }
                let mut img = Vec::with_capacity(g.size as usize);
                let mut read = 0;
                ev.info(format!("dumping {} KiB", g.size / 1024));
                for i in 0..n {
                    let addr = i * g.sector;
                    ev.sector(i, Sect::Read);
                    // (never the model flag from a backup: it ends in a CRC
                    // of itself, so the CRC32 of its sector is the same
                    // for every model)
                    let data = match known.get(&crcs[i as usize]).filter(|_| addr != flag::SECTOR) {
                        Some(s) => s.clone(),
                        None => {
                            read += 1;
                            let mut s = y.read_sector(addr)?;
                            if crc32(&s) != crcs[i as usize] {
                                s = y.read_sector(addr)?;
                                if crc32(&s) != crcs[i as usize] {
                                    ev.sector(i, Sect::Bad);
                                    return Err(err!(E401, "sector 0x{addr:06x} reads inconsistently"));
                                }
                            }
                            s
                        }
                    };
                    hex_feed(ev, addr, &data[..256], 4);
                    img.extend_from_slice(&data);
                    let w = addr >= yp3::lowest(&img) && addr < g.writable.1;
                    ev.sector(i, if w { Sect::Same } else { Sect::Protected });
                    ev.progress((i + 1) as f32 / n as f32);
                }
                ev.ok(format!("{n} sectors captured ({read} read, {} already known); CRC32 verified", n - read));
                Ok(img)
            }
            Dev::Ts17(t) => {
                let g = Kind::Ts17.geometry();
                t.nor_setup(true)?;
                let chunk = Ts17::chunk_size();
                let per = chunk / g.sector;
                let mut img = Vec::with_capacity(g.size as usize);
                ev.info(format!("dumping {} KiB of raw NOR cells", g.size / 1024));
                for c in 0..g.size / chunk {
                    let off = c * chunk;
                    for k in 0..per {
                        ev.sector(c * per + k, Sect::Read);
                    }
                    let data = t.read_chunk(off)?;
                    hex_feed(ev, off, &data[..512], 2);
                    img.extend_from_slice(&data);
                    for k in 0..per {
                        let a = off + k * g.sector;
                        let w = a >= g.writable.0 && a < g.writable.1;
                        ev.sector(c * per + k, if w { Sect::Same } else { Sect::Protected });
                    }
                    ev.progress((c + 1) as f32 * 0.5 / (g.size / chunk) as f32);
                }
                ev.info("second pass: comparing");
                for c in 0..g.size / chunk {
                    let off = c * chunk;
                    if t.read_chunk(off)? != img[off as usize..(off + chunk) as usize] {
                        return Err(err!(E402, "flash at 0x{off:06x} reads inconsistently"));
                    }
                    ev.progress(0.5 + (c + 1) as f32 * 0.5 / (g.size / chunk) as f32);
                }
                ev.ok(format!("{} sectors captured; two reads agree", g.size / g.sector));
                Ok(img)
            }
            Dev::Yp4(r) => {
                let g = Kind::Yp4.geometry();
                let win = sl6806::window(&r.header()?).unwrap_or((g.size, g.size));
                let n = g.size / g.sector;
                let mut img = Vec::with_capacity(g.size as usize);
                ev.info(format!("reading {} KiB, each sector checked against the ROM's CRC", g.size / 1024));
                for i in 0..n {
                    let a = i * g.sector;
                    ev.sector(i, Sect::Read);
                    let data = r.read(a, g.sector)?;
                    if r.crc(a, g.sector)? != sl6806::crc16(&data) {
                        ev.sector(i, Sect::Bad);
                        return Err(err!(E403, "flash at 0x{a:06x} reads inconsistently"));
                    }
                    if i % 4 == 0 {
                        hex_feed(ev, a, &data[..256], 4);
                    }
                    img.extend_from_slice(&data);
                    let w = a >= win.0 && a < win.1;
                    ev.sector(i, if w { Sect::Same } else { Sect::Protected });
                    ev.progress((i + 1) as f32 / n as f32);
                }
                ev.ok(format!("{n} sectors captured; CRC-16 verified"));
                Ok(img)
            }
        }
    }

    fn keep_backup(&mut self, kind: Kind, img: &[u8], ev: &Sink) -> Result<Backup, String> {
        let fp = backup::fingerprint(kind, img);
        let stock = backup::is_stock_now(kind, img, fp);
        ev.probe("UNIT", format!("fingerprint {fp:08x}"), None);
        ev.probe("FIRMWARE", backup::firmware_is(kind, img, stock), None);
        if let Some(b) = backup::find_same(kind, fp, img) {
            ev.ok(format!("identical backup already on file: {}", b.path.display()));
            // (by what it holds, whatever an older version named it)
            return Ok(Backup { stock, ..b });
        }
        let b = backup::save(kind, fp, stock, img)?;
        ev.ok(format!("backup -> {}", b.path.display()));
        Ok(b)
    }

    /// The target image: the current flash with the package's segments laid
    /// over it. Refuses anything outside the writable window (on the TS17,
    /// from Rockbox's place behind the rescue stub on).
    fn compose(&self, kind: Kind, win: (u32, u32), cur: &[u8], segs: &[(crate::pkg::Seg, Vec<u8>)]) -> Result<Vec<u8>, String> {
        let g = kind.geometry();
        let lo = if kind == Kind::Ts17 { ts17::APP } else { win.0 };
        let mut img = cur.to_vec();
        for (seg, data) in segs {
            let cells = match kind {
                Kind::Yp3 | Kind::Yp4 => data.clone(),
                Kind::Ts17 => {
                    let mut p = data.clone();
                    p.resize(p.len().div_ceil(XIP_RUN) * XIP_RUN, 0xff);
                    self.rdm.encode(&p, XIP_RUN)
                }
            };
            let start = seg.offset;
            let end = start as usize + cells.len().div_ceil(g.sector as usize) * g.sector as usize;
            if start < lo || end > win.1 as usize || start % g.sector != 0 {
                return Err(err!(E153, "package writes 0x{start:06x}..0x{end:06x}, outside the safe window 0x{lo:06x}..0x{:06x}", win.1));
            }
            if let Some((at, _)) = flag::place(kind).filter(|&(a, b)| start < b && end > a as usize) {
                return Err(err!(E160, "package writes 0x{start:06x}..0x{end:06x}, over the sector 0x{at:06x} that holds the model flag"));
            }
            img[start as usize..start as usize + cells.len()].copy_from_slice(&cells);
            img[start as usize + cells.len()..end].fill(0xff);
        }
        Ok(img)
    }

    /// Write every sector of `want` that differs from `cur` (writable window
    /// only), then checksum the result against the player.
    fn program(&mut self, d: &mut Dev, kind: Kind, win: (u32, u32), cur: &[u8], want: &[u8], ev: &Sink) -> Result<usize, String> {
        self.program_all(d, kind, win, cur, want, ev).map_err(|e| self.lost(d, "Its firmware may be only partly written until this is done again.", e))
    }

    fn program_all(&mut self, d: &mut Dev, kind: Kind, win: (u32, u32), cur: &[u8], want: &[u8], ev: &Sink) -> Result<usize, String> {
        let g = kind.geometry();
        let ss = g.sector as usize;
        let mut todo: Vec<u32> = (win.0 / g.sector..win.1 / g.sector)
            .filter(|&i| cur[i as usize * ss..(i as usize + 1) * ss] != want[i as usize * ss..(i as usize + 1) * ss])
            .collect();
        if kind == Kind::Ts17 {
            stub_last(&self.rdm, want, &mut todo);
        } else {
            first_last(kind, win, cur, want, &mut todo);
        }
        ev.phase(Phase::Write);
        ev.info(format!("{} of {} sectors differ", todo.len(), (win.1 - win.0) / g.sector));
        if let Dev::Ts17(t) = d {
            t.nor_setup(true)?;
        }
        #[cfg(feature = "bench")]
        self.bench.stops_in(todo.len())?;
        for (k, &i) in todo.iter().enumerate() {
            #[cfg(feature = "bench")]
            self.bench.stop_at(k)?;
            let addr = i * g.sector;
            let data = &want[i as usize * ss..(i as usize + 1) * ss];
            ev.sector(i, Sect::Erase);
            ev.send(Event::Hex(addr, data[..16].to_vec()));
            let r = match d {
                Dev::Yp3(y) => y.write_sector(addr, data).map(|_| ()),
                Dev::Ts17(t) => t.write_sector(addr, data),
                Dev::Yp4(r) => {
                    let was = r.silences;
                    let done = r.write_sector(addr, data, win).map(|_| ());
                    if done.is_ok() && r.silences > was {
                        ev.dim(format!("0x{addr:06x} download mode stopped answering: USB reset, sector written again, ok"));
                    }
                    done
                }
            };
            if let Err(e) = r {
                ev.sector(i, Sect::Bad);
                return Err(e);
            }
            ev.sector(i, Sect::Good);
            ev.progress((k + 1) as f32 / todo.len().max(1) as f32);
            if k % 32 == 0 {
                ev.dim(format!("0x{addr:06x} erase / program / verify ok"));
            }
        }
        #[cfg(feature = "bench")]
        self.bench.stop_at(todo.len())?;
        ev.phase(Phase::Check);
        let (lo, hi) = (win.0 / g.sector, win.1 / g.sector);
        let mismatch = |a: u32| err!(E321, "checksum mismatch at 0x{a:06x}");
        match d {
            Dev::Yp3(y) => {
                ev.info("CRC32 of every writable sector, computed on the player");
                let crcs = y.flash_crcs(lo, hi - lo)?;
                for (k, c) in crcs.iter().enumerate() {
                    let i = lo + k as u32;
                    if *c != crc32(&want[i as usize * ss..(i as usize + 1) * ss]) {
                        ev.sector(i, Sect::Bad);
                        return Err(mismatch(i * g.sector));
                    }
                    ev.progress((k + 1) as f32 / (hi - lo) as f32);
                }
                // the CRC32 can't tell one model flag from another
                let (a, b) = (flag::SECTOR as usize, flag::END as usize);
                if y.read_sector(flag::SECTOR)? != want[a..b] {
                    ev.sector(flag::SECTOR / g.sector, Sect::Bad);
                    return Err(mismatch(flag::SECTOR));
                }
            }
            Dev::Ts17(t) => {
                ev.info("reading the writable window back");
                let chunk = Ts17::chunk_size();
                let mut off = g.writable.0 & !(chunk - 1);
                while off < g.writable.1 {
                    let data = t.read_chunk(off)?;
                    for (k, s) in data.chunks(ss).enumerate() {
                        let a = off + (k * ss) as u32;
                        if a >= g.writable.0 && a < g.writable.1 && s != &want[a as usize..a as usize + ss] {
                            ev.sector(a / g.sector, Sect::Bad);
                            return Err(mismatch(a));
                        }
                    }
                    off += chunk;
                    ev.progress((off - g.writable.0) as f32 / (g.writable.1 - g.writable.0) as f32);
                }
            }
            Dev::Yp4(r) => {
                ev.info("reading the writable window back");
                for i in lo..hi {
                    let a = i * g.sector;
                    if r.read(a, g.sector)? != want[a as usize..a as usize + ss] {
                        ev.sector(i, Sect::Bad);
                        return Err(mismatch(a));
                    }
                    ev.progress((i - lo + 1) as f32 / (hi - lo) as f32);
                }
            }
        }
        let sum = sha256(&want[win.0 as usize..win.1 as usize]);
        ev.ok(format!("flash checksum OK  sha256 {}..{}", &hex(&sum)[..8], &hex(&sum)[56..]));
        Ok(todo.len())
    }

    /// The model flag, once the images are in and checked (a flag on a
    /// player whose firmware didn't land would mislead Rockbox): its sector
    /// alone, through the same verified write. `flash`: the whole flash as
    /// it is now. With nothing to say (None), a flag already there is
    /// erased (one left behind would still name a model, and Rockbox would
    /// charge at a known build's current); other data there stays
    /// (rockslop issue 9's YP3).
    fn put_flag(&mut self, d: &mut Dev, kind: Kind, flash: &[u8], flag: Option<flag::Flag>, ev: &Sink) -> Result<(), String> {
        match flag {
            Some(f) => {
                self.set_flag(d, kind, flash, Some(f), ev)?;
                ev.ok(format!("model flag: {} ({})", f.id(), f.how.text()));
            }
            None if matches!(flag::read(kind, flag::sector_of(kind, flash)), flag::Reading::Flag(_)) => {
                self.set_flag(d, kind, flash, None, ev)?;
                ev.ok("model flag cleared: Rockbox tells the model itself");
            }
            None => ev.info("no model flag written: Rockbox tells the model itself"),
        }
        Ok(())
    }

    /// The model flag alone: read it, or rewrite its sector and restart the
    /// player. The firmware is not touched.
    fn flag(&mut self, action: FlagAction, ev: &Sink) -> Result<(), String> {
        let kind = Kind::Yp3;
        self.owed.remove(&kind);
        ev.phase(Phase::Connect);
        let mut d = self.connect(kind, false, ev)?;
        self.guarded.insert(kind, Instant::now());
        self.probe(&mut d, ev)?;
        let Dev::Yp3(y) = &mut d else { unreachable!("the YP3 family") };
        let at = table_in(&y.read_sector(0)?);
        let table = y.read_sector(at)?;
        let sector = y.read_sector(flag::SECTOR)?;
        let (mut picked, mut says) = (false, Vec::new());
        let flag = match action {
            FlagAction::Show => {
                ev.send(Event::Ready);
                return Ok(());
            }
            FlagAction::Clear => None,
            FlagAction::Set(b, how) => {
                let Some(firm) = flag::firm_len(&table) else {
                    return Err(err!(E161, "this player's partition table has no FIRM entry: no model flag was written"));
                };
                // a build known for this model alone is recorded as known,
                // as an install would
                // (its boot loader and table both, as an install has them)
                let mut boot = Vec::with_capacity(kind.geometry().writable.0 as usize);
                for a in (0..at).step_by(yp3::SECTOR as usize) {
                    boot.extend(y.read_sector(a)?);
                }
                boot.extend(&table);
                let named = match backup::boot(kind, &boot) {
                    backup::Boot::Is(b) => vec![b],
                    backup::Boot::Shared(bs) => bs,
                    _ => Vec::new(),
                };
                // (its device record tells the YP3-T28M where the table is
                // one rockslop doesn't know)
                let id = board::from_probe(kind, &table, &y.read_sector(kind.geometry().unit.0)?);
                if let Some(e) = flag::foreign(id.told(), b) {
                    ev.past(e)?;
                }
                // (no switch: a layout of its own, or none rockslop knows; and
                // a YP3-B27's table names it: another name, another panel)
                if b.own_layout() != (at != yp3::TABLE) || b.own_layout() && named != [b] || named == [board::Board::Yp3B27] && b != board::Board::Yp3B27 {
                    return Err(flag::not_for(&id.label(), b));
                }
                let known = board::faked(kind).unwrap_or_else(|| named.clone());
                if let Some(w) = flag::against(&known, b, how) {
                    ev.warn(w);
                }
                // picked in the app: a YP3-S or YP3-A is checked by its keys
                let pick = if how == flag::How::Gui && known != [b] {
                    let models = [board::Board::Yp3S, board::Board::Yp3A, board::Board::Yp3A2];
                    ask_model(ev, flag::Question::Picked, Some((b, how)), &known, &models, how, false, &mut |t| match t {
                        KeyTest::Models(models) => key_test(y, models, ev),
                        KeyTest::Check(b) => key_check(y, b, ev),
                        KeyTest::Awake => {
                            y.awake();
                            Ok(None)
                        }
                    })?
                } else {
                    Some((b, how))
                };
                picked = known != [b];
                says.clone_from(&known);
                pick.map(|(b, how)| flag::vouch(flag::Flag { board: b, how: if known == [b] { flag::How::Known } else { how }, firm }, &named))
            }
        };
        match (flag, flag::read(kind, &sector)) {
            // nothing of rockslop's to clear: other data there stays
            // (rockslop issue 9's YP3)
            (None, flag::Reading::Erased) => ev.ok("no model flag on it: nothing to clear"),
            (None, flag::Reading::Other) => ev.ok("no model flag on it: its sector holds other data, left as it is"),
            (_, there) => {
                if there == flag::Reading::Other {
                    // no backup of the whole flash is taken here
                    let kept = backup::save_sector(kind, flag::SECTOR, &sector)?;
                    ev.ok(format!("backup -> {}", kept.display()));
                }
                // only the flag's sector is read and written: the rest of
                // the image is a blank for `program`, which looks at that
                // window alone
                let mut flash = vec![0xff; kind.geometry().size as usize];
                flash[flag::SECTOR as usize..flag::END as usize].copy_from_slice(&sector);
                self.set_flag(&mut d, kind, &flash, flag, ev)?;
                match flag {
                    Some(f) => ev.ok(format!("model flag: {} ({})", f.id(), f.how.text())),
                    None => ev.ok("model flag cleared: Rockbox tells the model itself"),
                }
            }
        }
        let (keys, other) = (d.keys(), d.other(flag, picked));
        self.reboot(d, kind, None, ev)?;
        ev.phase(Phase::Done);
        ev.send(Event::Done(Outcome { model: flag, fresh: flag.is_some() && picked, known: says, keys, other, ..Default::default() }));
        Ok(())
    }

    /// Write `flag` (None: erase the sector) over the flag sector of `flash`.
    fn set_flag(&mut self, d: &mut Dev, kind: Kind, flash: &[u8], flag: Option<flag::Flag>, ev: &Sink) -> Result<(), String> {
        let mut want = flash.to_vec();
        let sector = flag.map_or_else(|| vec![0xff; yp3::SECTOR as usize], |f| f.encode());
        let Some((a, b)) = flag::place(kind) else { return Ok(()) };
        want[a as usize..b as usize].copy_from_slice(&sector);
        self.program(d, kind, (a, b), flash, &want, ev)?;
        Ok(())
    }

    /// Restart the player out of download mode and wait for it on USB:
    /// into `into`, or whatever its flash holds (None). True once it's up.
    fn reboot(&mut self, d: Dev, kind: Kind, into: Option<Mode>, ev: &Sink) -> Result<bool, String> {
        ev.phase(Phase::Reboot);
        match d {
            Dev::Yp3(mut y) => y.boot()?,
            Dev::Ts17(mut t) => t.boot()?,
            // rockslop can't restart it: unplugged, it stays in download
            // mode (the YP4, by hand) until its power key is held
            Dev::Yp4(_) => {
                ev.warn("unplug the player, then hold its power key (the YP4's: the d-pad's centre) 10 s: it restarts into its firmware");
                return Ok(false);
            }
        }
        ev.warn(match into {
            Some(Mode::Rockbox) => "rebooting into Rockbox",
            Some(_) => "rebooting into stock firmware",
            None => "rebooting into what its flash holds",
        });
        pause(Duration::from_millis(800));
        let up: &[Mode] = match into {
            Some(m) => &[m, Mode::Rom],
            None => &[Mode::Stock, Mode::Rockbox, Mode::Rom],
        };
        match wait_mode(kind, up, Duration::from_secs(45), |_| {}) {
            Some(Mode::Rom) => {
                let what = if into.is_some() { "the new firmware" } else { "the firmware in its flash" };
                Err(err!(E331, "the player came back in download mode: {what} did not start"))
            }
            Some(m) => {
                ev.ok(if into.is_none() && m == Mode::Rockbox { "Rockbox is up" } else if into.is_none() { "its stock firmware is up" } else { "firmware is up" });
                Ok(true)
            }
            None => {
                ev.warn("nothing came back within 45 s: if the player's screen stays dark, switch it on");
                Ok(false)
            }
        }
    }

    /// TS17: Rockbox only ever goes in behind the rescue stub. A stub that's
    /// there is never touched (one that isn't rockslop's frozen stub is
    /// only noted). Where there's none (stock, or a Rockbox from before the
    /// stub), rockslop's own goes into `want`: program() writes sectors in
    /// order, so the stub is written and verified before any of Rockbox,
    /// and a flash cut short after that leaves the stub in charge.
    fn rescue(&self, cur: &[u8], want: &mut [u8], ev: &Sink) -> Result<(), String> {
        let s = ts17::RESCUE as usize..(ts17::RESCUE + ts17::SECTOR) as usize;
        if ts17::has_stub(&self.rdm, &cur[s.clone()]) {
            if ts17::is_frozen(&self.rdm, &cur[s]) {
                ev.ok("rescue stub in place: left alone");
            } else {
                ev.warn("a rescue stub that isn't rockslop's is in place: left alone");
            }
            return Ok(());
        }
        want[s].copy_from_slice(&self.rdm.encode(ts17::stub()?, XIP_RUN));
        ev.info("new install: the rescue stub goes in first");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn flash(&mut self, kind: Kind, path: &Path, any_board: bool, model: Option<board::Board>, pick: Option<(board::Board, flag::How)>, ask: Option<flag::How>, lang: Option<&str>, ev: &Sink) -> Result<(), String> {
        let t0 = Instant::now();
        let mut pkg = package_for(kind, path)?;
        ev.phase(Phase::Connect);
        let mut d = self.connect(kind, true, ev)?;
        let g = kind.geometry();
        ev.send(Event::Layout { sectors: g.size / g.sector, sector_size: g.sector });
        self.probe(&mut d, ev)?;
        self.guarded.insert(kind, Instant::now());

        let cur = self.dump(&mut d, ev)?;
        let bk = self.keep_backup(kind, &cur, ev)?;
        same_layout(kind, &cur, None)?;
        let win = window_of(kind, &cur)?;
        // which board, from the whole flash: is the package for it? (a YP4
        // and a D30 look the same there, and a YP3 and a YP3-A in a build
        // both run: the model the user picked decides)
        let mut named = identify(kind, &cur);
        let new_stock = board::new_stock(kind, &cur);
        if let Some(boards) = &new_stock {
            named.boards = boards.clone();
        }
        let mut id = board::fake(kind, named.clone());
        let told = id.boards.clone();
        let had = flag::on(kind, &cur);
        // a YP4, M7 or D30 whose flash doesn't tell: the one its flag says,
        // unless another was picked now
        if let Some(f) = had.filter(|f| kind == Kind::Yp4 && model.is_none() && id.boards.len() != 1 && (id.boards.is_empty() || id.boards.contains(&f.board))) {
            let why = format!("{}, its model flag says {} ({})", id.why, f.id(), f.how.text());
            // (one rockslop doesn't know stays unknown, but a package for
            // another model than its flag's is refused as such)
            let boards = if id.boards.is_empty() && pkg.boards().iter().any(|p| p == f.board.id()) { Vec::new() } else { vec![f.board] };
            id = board::Ident { boards, why, ..id };
        }
        if let Some(m) = model.filter(|m| id.boards.len() > 1 && id.boards.contains(m)) {
            id = board::Ident { boards: vec![m], why: format!("{}, picked as the {}", id.why, m.name()), ..id };
        }
        model_line(&id, ev);
        let mut id = lark_only(&named, id, &cur)?;
        // a YP3-M800 is what its flash says, not a pick: one that says
        // nothing is refused, not taken at its owner's word
        let as_m800 = |p: Option<(board::Board, flag::How)>| p.is_some_and(|p| p.0 == board::Board::Yp3M800) && told != [board::Board::Yp3M800];
        if as_m800(pick) && told.is_empty() && had.is_none() && !any_board {
            ev.past(board::unknown(&id))?;
        }
        let pick = pick.filter(|_| !as_m800(pick) || told.is_empty() && !board::b27(kind, &cur));
        // the YP3 family's model for the flag: one named on the command
        // line, the unit's own flag, or the pick; asked for below, if the
        // build can't say and there's no flag to go by
        let picked = pick;
        let (mut pick, asking) = if kind == Kind::Yp3 { flag::start(&told, had, pick) } else { (None, flag::Question::None) };
        // (nor asked about, once forced)
        let asking = if ask.is_some() && kind == Kind::Yp3 && !as_m800(pick) { asking } else { flag::Question::None };
        if let Some(f) = had.filter(|f| pick == Some((f.board, f.how))) {
            ev.info(format!("its model flag says {} ({})", f.id(), f.how.text()));
        }
        // a stock version rockslop hasn't seen, on a boot loader it knows:
        // an install like any other once it's said which model it is, as
        // long as it writes only inside the player's own firmware
        let new = new_stock.is_some() || board::new_version(kind, &cur);
        // (forced past its other checks, a player with a table rockslop
        // doesn't know still gets those of its partitions)
        let unlisted = new || kind == Kind::Yp3 && backup::boot(kind, &cur) == backup::Boot::Unknown;
        // a YP3-CPR: its front keys do nothing in Rockbox. One whose Right
        // is seen is no such player; forced, it goes on as the YP3-S, whose
        // screen it has, and nothing is asked
        let as_yp3s = any_board && board::cpr_table(kind, &cur);
        if let (false, true, Dev::Yp3(y)) = (any_board, board::cpr_table(kind, &cur), &mut d) {
            if ask.is_none() || !right_seen(y, ev)? {
                ev.past(board::front_keys())?;
            }
        }
        // an MP230 or K177 by its flash, but not by its Up key
        if let (false, backup::Boot::Is(board::Board::Mp230), Dev::Yp3(y)) = (any_board, backup::boot(kind, &cur), &mut d) {
            // (nobody has read a K177's Up yet: asked for before its first
            // install)
            let up = if backup::is_k177(&cur) && backup::is_stock(kind, &cur) {
                let up = if ask.is_some() { up_pressed(y, ev)? } else { None };
                if let Some(theirs) = up {
                    crate::newstock::set_up_elsewhere(&cur, !theirs);
                }
                up
            } else {
                Some(!crate::newstock::up_elsewhere(&cur))
            };
            match up {
                Some(true) => {}
                Some(false) => ev.past(board::up_elsewhere())?,
                None => ev.past(board::no_up())?,
            }
        }
        let (ask, asking) = if as_yp3s { (None, flag::Question::None) } else { (ask, asking) };
        if as_yp3s {
            pick = Some((board::Board::Yp3S, picked.map_or(flag::How::Cli, |p| p.1)));
            id = board::Ident { boards: vec![board::Board::Yp3S], why: format!("{}, taken as the YP3-S", id.why), ..id };
            ev.warn("a YP3-CPR: flashing it as a YP3-S, as asked. Its front keys won't work in Rockbox");
        }
        // forced on a YP3-B27, a Rockbox that knows the YP3-M800 knows it
        // too: its own flag, for its own panel
        let knows_b27 = pkg.boards().iter().filter_map(|p| board::Board::from_id(p)).any(|b| [board::Board::Yp3M800, board::Board::Yp3B27].contains(&b));
        let as_b27 = any_board && knows_b27 && told.is_empty() && board::b27(kind, &cur);
        let asking = if as_b27 { flag::Question::None } else { asking };
        if as_b27 {
            pick = Some((board::Board::Yp3B27, picked.map_or(flag::How::Cli, |p| p.1)));
        }
        if new {
            flag_room(&cur)?;
            if ask.is_none() && pick.is_none() && id.boards.is_empty() && !(any_board && new_stock.is_some()) {
                ev.past(which_first())?;
            }
        }
        // a model chosen by hand goes in the flag over the firmware's word
        // (`ask`: the app's, else the command line's way to change it)
        let over = pick.filter(|_| kind == Kind::Yp3 && asking == flag::Question::None).and_then(|(m, _)| flag::against(&told, m, ask.unwrap_or(flag::How::Cli)));
        // asked now where the package can't be judged before: nothing is
        // written yet
        let answer = |pick, y: &mut Yp3| -> Result<_, String> {
            let Some(how) = ask else { return Ok(pick) };
            let models = match (new, &told[..]) {
                (true, []) if !serves(&pkg, false) => board::TOUCH.to_vec(),
                (true, []) => board::buttons(&pkg.boards()),
                (true, _) => told.clone(),
                _ => model_choices(&told, &pkg.boards()),
            };
            ask_model(ev, asking, pick, &told, &models, how, new, &mut |t| match t {
                KeyTest::Models(models) => key_test(y, models, ev),
                KeyTest::Check(b) => key_check(y, b, ev),
                KeyTest::Awake => {
                    y.awake();
                    Ok(None)
                }
            })
        };
        let early = new && id.boards.len() != 1;
        if let (true, true, Dev::Yp3(y)) = (early, ask.is_some() || pick.is_some(), &mut d) {
            // (a touchscreen player and a package for none: no question
            // changes that)
            if told == board::TOUCH && !serves(&pkg, true) {
                return Err(touch());
            }
            pick = answer(pick, y)?;
            if let Some((m, how)) = pick {
                id = board::Ident { boards: vec![m], why: format!("{}, {}", id.why, how.text()), ..id };
                model_line(&id, ev);
            }
        }
        match board::fits(&pkg.boards(), &id) {
            Ok(()) if over.is_some() => ev.warn(over.unwrap_or_default()),
            // the player plugged in isn't the one picked: say so plainly
            // (with two plugged in, the user may think it's the other)
            Ok(()) if model.is_some_and(|m| id.boards.len() == 1 && !id.boards.contains(&m)) => {
                ev.warn(format!("this player is the {}, not the {} picked: installing for the {}", id.label(), model.map_or("", |m| m.name()), id.label()));
            }
            Ok(()) => {}
            Err(None) if any_board => {
                ev.warn(format!("{}: flashing anyway, as asked", id.label()));
                if kind == Kind::Yp4 {
                    ev.warn(super::SCREEN_RISK);
                }
            }
            Err(None) => ev.past(board::unknown(&id))?,
            // a model with no build yet: no release will do
            Err(Some(b)) if b.port_issue().is_some() => ev.past(board::no_port(b))?,
            Err(Some(b)) => ev.past(err!(
                E156,
                "this package is not for the {} (it is for {}): get a newer release. Nothing was written",
                b.name(),
                pkg.boards().join(", ")
            ))?,
        }
        // forced or not, a touchscreen model and the rest never get each
        // other's Rockbox; and the model flag's place must be free in
        // no partition of its own, and on a table rockslop doesn't list free
        if kind == Kind::Yp3 {
            for_layout(&cur, pkg.layout())?;
            match board::has_touch(&cur) {
                Some(true) if !serves(&pkg, true) => {
                    return Err(match id.boards[..] {
                        [b] if b.port_issue().is_some() => board::no_port(b),
                        _ => super::touch(),
                    })
                }
                Some(false) if !serves(&pkg, false) => return Err(super::buttons()),
                _ => {}
            }
            if unlisted || in_partition(kind, &cur, flag::SECTOR, flag::END).is_some() {
                flag_room(&cur)?;
            }
        }
        // a player of the YP4 family whose table is another board's, or
        // whose stock has data in either: forced or not
        if kind == Kind::Yp4 {
            let tone = sl6806::partitions(&cur).and_then(|t| t.1.into_iter().find(|p| p.name == "TONE")).map(|p| p.offset);
            if tone != Some(sl6806::TONE) {
                return Err(another_table(&format!("its TONE is {}, not at 0x{:06x}", tone.map_or("missing".into(), |t| format!("at 0x{t:06x}")), sl6806::TONE)));
            }
            let slot = pkg.lang_slot().transpose()?.map(|s| (s.offset, s.offset + s.size, "the player's language"));
            own_places(kind, &cur, flag::place(kind).map(|(a, b)| (a, b, "the model flag")).into_iter().chain(slot))?;
        }
        // what goes on the card for the way back
        // (this unit's, or one with its exact boot region: never another
        // model's or version's)
        // (none of several that differ: which is its own, nothing says)
        let fit = backup::fitting(kind, &cur, &id.boards);
        let stock = if bk.stock && fit.len() < 2 { Some(bk.clone()) } else { only(fit).map(|(b, _)| b) };
        match &stock {
            Some(b) => self.stock.insert(kind, b.clone()),
            None => self.stock.remove(&kind),
        };

        // a build that can't say which model, or a pick that isn't the
        // player's own flag: nothing is written yet, so the user is asked now
        if let (false, Some(_), Dev::Yp3(y)) = (early, ask, &mut d) {
            pick = answer(pick, y)?;
            if let Some(w) = pick.filter(|_| asking != flag::Question::None).and_then(|(m, how)| flag::against(&told, m, how)) {
                ev.warn(w);
            }
        }

        ev.phase(Phase::Verify);
        // what the package expects of the player's flash: its boot loader,
        // and the partition table's start
        let mut table_differs = false;
        // a model whose boot loader is another's has pins of its own, and a
        // unit known by its flash may have any the package is built for
        let one = match id.boards.as_slice() {
            [b] => Some(b.id()),
            _ => None,
        };
        // (one it can't name by its firmware, as after an install cut short
        // early, with FLASH ANYWAY: the model picked, if the boot loader and
        // the table are that model's)
        let of_pick = pick.map(|(m, _)| m).filter(|m| {
            any_board && id.boards.is_empty() && match backup::boot(kind, &cur) {
                backup::Boot::Is(b) => b == *m,
                backup::Boot::Shared(bs) => bs.contains(m),
                _ => false,
            }
        });
        for e in &pkg.expect_of(one.or(of_pick.map(|m| m.id())), &cur) {
            let (a, b) = (e.offset as usize, e.offset as usize + e.size as usize);
            if b <= cur.len() && sha256(&cur[a..b]) == e.sha256 {
                ev.probe("BOOTLOADER", format!("sha256 {}..{} KNOWN", &hex(&e.sha256)[..4], &hex(&e.sha256)[60..]), Some(true));
                continue;
            }
            ev.probe("BOOTLOADER", format!("0x{a:06x}+{:x} UNKNOWN", e.size), Some(false));
            if table_pin(kind, e.offset) {
                table_differs = true;
            } else {
                // (known by its flash: it's the package that is too old)
                let newer = if one.is_some() { ". Get a newer Rockbox release" } else { "" };
                ev.past(err!(E301, "this player's boot loader (0x{a:06x}) is not the one the package was built for; nothing was written{newer}"))?;
            }
        }
        // a known boot loader with another table: a new stock version goes
        // on, and FLASH ANYWAY for the rest, if the package writes only
        // inside the player's own firmware partition, as its table gives it
        if table_differs && !any_board && !new {
            ev.past(err!(
                E303,
                "this player's partition table is not the one the package was built for (its boot loader is): it may well work. Nothing was written"
            ))?;
        }
        if pkg.files.is_empty() {
            pkg.verify(|f, _| ev.progress(f))?;
        }
        let mut segs = pkg.read_flash()?;
        if segs.is_empty() {
            return Err(err!(E152, "the package has no firmware image"));
        }
        if kind == Kind::Ts17 {
            match segs.iter().find(|(s, _)| s.offset == ts17::APP) {
                Some((_, data)) => ts17::check_app(data)?,
                None => return Err(err!(E157, "this TS17 package has no Rockbox image for 0x{:06x}", ts17::APP)),
            }
        }
        // the firmware goes inside the player's own firmware partition, or
        // not at all: no switch goes past that
        if kind == Kind::Yp3 {
            for (_, image) in segs.iter().filter(|(s, _)| s.offset == win.0) {
                for_layout(&cur, yp3::made_for(image))?;
            }
            let firm = inside_firm(kind, &cur, &segs)?;
            if new || table_differs {
                ev.info(format!("a partition table rockslop hasn't seen: every write lies inside the player's own firmware partition ({firm})"));
            }
        }
        if let Some(slot) = pkg.lang_slot().transpose()? {
            if let Some(seg) = lang_seg(kind, &pkg, slot, &cur, lang, table_differs || unlisted, ev)? {
                segs.push(seg);
                if lang.is_some() {
                    self.lang_picked.insert(kind);
                }
            }
        }
        let mut want = self.compose(kind, win, &cur, &segs)?;
        ev.ok(format!("{} image(s), {} KiB, sha256 verified", segs.len(), segs.iter().map(|s| s.1.len()).sum::<usize>() / 1024));
        if kind == Kind::Ts17 {
            self.rescue(&cur, &mut want, ev)?;
        }

        let written = self.program(&mut d, kind, win, &cur, &want, ev)?;
        let mut written_flag = None;
        ev.dim(format!("{written} sectors rewritten"));
        if kind == Kind::Yp3 {
            written_flag = flag::firm_len(flag::table_of(kind, &cur)).and_then(|firm| flag::choose(&told, pick, firm)).map(|f| flag::vouch(f, if new { &[] } else { &named.boards }));
            self.put_flag(&mut d, kind, &want, written_flag, ev)?;
        }
        // (only over blank flash or another flag: nothing else there is ours)
        if kind == Kind::Yp4 && flag::read(kind, flag::sector_of(kind, &want)) != flag::Reading::Other {
            let f = flag::firm_len(flag::table_of(kind, &cur)).and_then(|firm| flag::choose_yp4(&id.boards, &named.boards, had, picked, &pkg.boards(), firm));
            self.put_flag(&mut d, kind, &want, f, ev)?;
        }

        let mut out = Outcome { backup: Some(bk.path.clone()), model: written_flag, fresh: written_flag.is_some_and(|f| (new || told != [f.board]) && had.map(|h| h.board) != Some(f.board)), keys: d.keys(), ..Default::default() };
        out.other = d.other(written_flag, out.fresh);
        out.known.clone_from(&told);
        self.owed.remove(&kind);
        // (a YP3-CPR's is known, and doesn't work)
        if new && !as_yp3s {
            out.new = crate::newstock::NewStock::of(&cur, backup::fingerprint(kind, &cur), bk.stock);
        }
        if kind == Kind::Yp3 && !pkg.files.is_empty() {
            self.owed.insert(kind, Outcome { backup: None, ..out.clone() });
        }
        // rockslop can't restart the YP4 family: the user does, and its
        // Rockbox then shows its card over USB
        if kind == Kind::Yp4 && pkg.files.is_empty() {
            out.replug = true;
            ev.phase(Phase::Done);
            ev.dim(format!("total {:.1} s", t0.elapsed().as_secs_f32()));
            ev.send(Event::Done(out));
            return Ok(());
        }
        if kind == Kind::Yp4 {
            drop(d);
            (out.files, out.bytes, out.reset) = sync_card(kind, &pkg, stock.as_ref(), true, None, self.lang_picked.contains(&kind), ev)?;
            self.lang_picked.remove(&kind);
            out.restart = out.reset > 0 && !pkg.usb_reload();
            out.card = true;
            ev.phase(Phase::Done);
            ev.dim(format!("total {:.1} s", t0.elapsed().as_secs_f32()));
            ev.send(Event::Done(out));
            return Ok(());
        }
        // a Rockbox disk on this computer while the player is still in
        // download mode is another player's
        let other = match sdcard::look(Some(kind)) {
            Look::Ready(c) => Some(c.volume),
            Look::Unmounted(v) => Some(v),
            _ => None,
        };
        let up = self.reboot(d, kind, Some(Mode::Rockbox), ev)?;
        if !up {
            // the flash is done: with the player switched back on, the
            // card is what's left (SYNC THE CARD)
            if !pkg.files.is_empty() {
                ev.phase(Phase::Sync);
            }
            return Err(super::not_back(kind));
        }
        if pkg.files.is_empty() {
            ev.phase(Phase::Done);
            ev.send(Event::Done(out));
            return Ok(());
        }
        (out.files, out.bytes, out.reset) = sync_card(kind, &pkg, stock.as_ref(), false, other, self.lang_picked.contains(&kind), ev)?;
        self.lang_picked.remove(&kind);
        self.owed.remove(&kind);
        out.restart = out.reset > 0 && !pkg.usb_reload();
        out.card = true;
        ev.phase(Phase::Done);
        ev.dim(format!("total {:.1} s", t0.elapsed().as_secs_f32()));
        ev.send(Event::Done(out));
        Ok(())
    }

    /// Only the card, for a player whose flash holds the package's firmware
    /// already: no download mode, so no Down+RESET.
    fn sync(&mut self, kind: Kind, path: &Path, ev: &Sink) -> Result<(), String> {
        let t0 = Instant::now();
        let pkg = card_package(kind, path, ev)?;
        // the stock backup a flash here chose for this player, if any: with
        // no flash to read, nothing tells which other one is its
        let stock = self.stock.get(&kind).cloned();
        // a YP4 left in download mode (the flash's card step ran out of
        // time): the user restarts it first
        let by_hand = kind == Kind::Yp4 && seen_now().iter().any(|s| s.kind == kind && s.mode == Mode::Rom);
        let (files, bytes, reset) = sync_card(kind, &pkg, stock.as_ref(), by_hand, None, self.lang_picked.contains(&kind), ev)?;
        self.lang_picked.remove(&kind);
        ev.phase(Phase::Done);
        ev.dim(format!("total {:.1} s", t0.elapsed().as_secs_f32()));
        let restart = reset > 0 && !pkg.usb_reload();
        ev.send(Event::Done(Outcome { files, bytes, card: true, reset, restart, ..self.owed.remove(&kind).unwrap_or_default() }));
        Ok(())
    }

    /// Only the card, in a card reader the user confirmed (`find_reader`).
    fn sync_to(&mut self, kind: Kind, path: &Path, mount: &Path, ev: &Sink) -> Result<(), String> {
        let t0 = Instant::now();
        let pkg = card_package(kind, path, ev)?;
        let Some(r) = sdcard::readers().0.into_iter().find(|r| r.card.mount == mount) else {
            return Err(err!(E513, "the card in the card reader went away: put it back, then try again"));
        };
        let stock = self.stock.get(&kind).cloned();
        let (files, bytes, reset) = fill_card(kind, &pkg, stock.as_ref(), r.card, true, self.lang_picked.contains(&kind), ev)?;
        self.lang_picked.remove(&kind);
        ev.phase(Phase::Done);
        ev.dim(format!("total {:.1} s", t0.elapsed().as_secs_f32()));
        ev.send(Event::Done(Outcome { files, bytes, card: true, reset, ..self.owed.remove(&kind).unwrap_or_default() }));
        Ok(())
    }

    /// Which of the stock backups here fit the player, from its whole flash
    /// (`Event::Stocks`). Nothing is written.
    fn find_stock(&mut self, kind: Kind, ev: &Sink) -> Result<(), String> {
        let g = kind.geometry();
        ev.phase(Phase::Connect);
        let mut d = self.connect(kind, true, ev)?;
        ev.send(Event::Layout { sectors: g.size / g.sector, sector_size: g.sector });
        self.probe(&mut d, ev)?;
        let cur = self.dump(&mut d, ev)?;
        let id = identify(kind, &cur);
        model_line(&id, ev);
        let fit = backup::fitting(kind, &cur, &id.boards);
        if fit.is_empty() {
            return Err(none_fits(kind, &id, None));
        }
        ev.send(Event::Stocks(fit.into_iter().map(|(b, _)| b).collect()));
        ev.send(Event::Ready);
        Ok(())
    }

    fn restore(&mut self, kind: Kind, image: &Path, force: bool, unsummed: bool, ev: &Sink) -> Result<(), String> {
        let g = kind.geometry();
        self.owed.remove(&kind);
        let (img, sure) = backup::load_sure(kind, image)?;
        if !sure && !force && !unsummed {
            ev.past(backup::no_sum(image))?;
        }
        let win = backup::window(kind, &img).ok_or_else(|| err!(E428, "this image has no partition table rockslop knows: nothing was written"))?;
        ev.phase(Phase::Connect);
        let mut d = self.connect(kind, true, ev)?;
        ev.send(Event::Layout { sectors: g.size / g.sector, sector_size: g.sector });
        for i in 0..g.size / g.sector {
            let a = i * g.sector;
            if a < win.0 || a >= win.1 {
                ev.sector(i, Sect::Protected);
            }
        }
        self.probe(&mut d, ev)?;
        ev.phase(Phase::Verify);
        if sure {
            ev.ok(format!("{} loaded, checksum OK", image.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
        } else {
            ev.warn(format!("no checksum to check it by, as agreed: {}", image.display()));
        }
        match backup::known(kind, &img) {
            Some((_, v)) => ev.ok(format!("known stock firmware: {v}")),
            None => ev.warn("rockslop does not recognise this firmware"),
        }
        let cur = self.dump(&mut d, ev)?;
        let id = identify(kind, &cur);
        model_line(&id, ev);
        same_layout(kind, &cur, Some(&img))?;
        let win = if force || super::no_brakes() {
            // whatever the image is, only this player's own window
            // (its own image always goes back)
            if backup::fits(kind, &img, &cur, &id.boards).is_err() {
                over_another(kind, &cur)?;
                if kind == Kind::Yp4 {
                    ev.warn(format!("this image isn't this player's. {}", super::SCREEN_RISK));
                }
            }
            ev.warn("no model, unit or boot checks (--effing-send-it, or no brakes): writing it as asked");
            // the way back from whatever this is
            self.keep_backup(kind, &cur, ev)?;
            backup::window(kind, &cur).ok_or_else(|| err!(E431, "this player has no partition table rockslop knows: nothing was written"))?
        } else {
            // the way back writes only what is this player's: a backup of
            // this unit, or this model's known stock, and either with the
            // player's own boot loader and table (the same model and stock
            // version). Nothing else is written in its place: the user
            // agreed to this one.
            if let Err(why) = backup::fits(kind, &img, &cur, &id.boards) {
                let fit: Vec<Backup> = backup::fitting(kind, &cur, &id.boards).into_iter().map(|(b, _)| b).collect();
                if fit.is_empty() {
                    return Err(none_fits(kind, &id, Some(&why)));
                }
                let e = which(Some(&why), &fit);
                ev.send(Event::Stocks(fit));
                return Err(e);
            }
            // the YP4 family: the window is the unit's own, and the image's
            // must be the same one
            if backup::window(kind, &cur) != Some(win) {
                return Err(err!(E429, "this image's partition table is not this player's: nothing was written"));
            }
            win
        };
        if backup::fingerprint(kind, &cur) != backup::fingerprint(kind, &img) {
            ev.info("the image's settings and calibration sectors differ from the player's (another unit, or settings saved since): the player's stay");
        }
        // only the writable window comes from the backup
        let want = back_to(kind, &cur, &img, win);
        self.program(&mut d, kind, win, &cur, &want, ev)?;
        let stock = sure && backup::is_stock_now(kind, &img, backup::fingerprint(kind, &img));
        #[cfg(feature = "bench")]
        if self.bench.stay {
            drop(d);
            charger_safe(kind);
            ev.warn("ROCKSLOP_BENCH_STAY: the flash is read back and right. The player stays in download mode, not restarted");
            ev.phase(Phase::Done);
            ev.send(Event::Done(Outcome { restored: true, stock, ..Default::default() }));
            return Ok(());
        }
        self.reboot(d, kind, stock.then_some(Mode::Stock), ev)?;
        ev.phase(Phase::Done);
        ev.send(Event::Done(Outcome { restored: true, stock, replug: kind == Kind::Yp4, ..Default::default() }));
        Ok(())
    }
}

impl Real {
    /// Triage: whatever can be read from the player without writing to it
    /// (the flash as a backup reads it, the board and firmware checks
    /// skipped), packed into an archive in the backups' folder.
    fn triage(&mut self, usb: usb::Plugged, answers: &[(String, String)], ev: &Sink) -> Result<(), String> {
        // the device as it is now: its strings (it may have been named by
        // its family's ids alone), and the chip id already read
        let usb = usb::all()
            .into_iter()
            .find(|p| (p.vid, p.pid) == (usb.vid, usb.pid) && (usb.serial.is_none() || p.serial == usb.serial))
            .map_or(usb.clone(), |p| usb::Plugged { chip: usb.chip, ..p });
        let mut a = triage::Archive::new(&usb, answers);
        match usb::descriptors(&usb) {
            Some(d) => a.add_note("usb.txt", d, "the USB descriptors"),
            None => a.todo("usb: the descriptors couldn't be read"),
        }
        ev.phase(Phase::Connect);
        ev.info(format!("triage: {} ({})", usb.id(), a.class().label(&usb)));
        match a.class().readable() {
            Some(kind) => {
                let _l = dev_lock(kind)?;
                let mut d = self.connect(kind, false, ev)?;
                let chip = facts(&mut d, &mut a, ev)?;
                let g = kind.geometry();
                ev.send(Event::Layout { sectors: g.size / g.sector, sector_size: g.sector });
                let img = self.dump(&mut d, ev)?;
                let id = board::from_image(kind, &img);
                ev.probe("MODEL", format!("{} ({})", id.label(), id.why), None);
                a.model(&id);
                for (k, v) in super::prints::of(kind, &img) {
                    a.fact(k, v);
                }
                a.fact("VERDICT", verdict(kind, &img, &id, chip));
                let loader = kind == Kind::Yp3 && backup::known_loader(&img);
                a.add("flash.bin", img, "the whole SPI NOR, as a backup reads it");
                boot_rom(&mut d, &mut a, ev)?;
                helpers(&mut d, &mut a, loader, ev)?;
            }
            None => {
                ev.warn("not in download mode for a chip rockslop reads: the archive holds what USB tells");
                if (usb.vid, usb.pid) == (ts17::VID, ts17::PID_STOCK) {
                    actions_stock(&usb, &mut a, ev)?;
                }
                if let Some(c) = usb.chip {
                    a.fact("CHIP", format!("0x{c:04X}"));
                }
                a.todo(triage::NO_FLASH);
            }
        }
        let r = a.save(&backup::dir())?;
        ev.ok(format!("triage archive -> {}", r.path.display()));
        ev.phase(Phase::Done);
        ev.send(Event::Triaged(r));
        Ok(())
    }
}

/// An Actions player in its own firmware: its identity, its disk's name and
/// size. Each is best effort. On Windows (its disk driver lets commands
/// through) the player is asked; elsewhere that would take its disk away
/// from the system, so only what the system knows goes in.
fn actions_stock(usb: &usb::Plugged, a: &mut triage::Archive, ev: &Sink) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    for d in usb::disks(usb) {
        ev.probe("DISK", d.clone(), None);
        a.fact("DISK", d);
    }
    #[cfg(windows)]
    for n in super::spt::disk_names(usb.vid, usb.pid) {
        a.fact("WINDOWS DISK", n);
    }
    let _ = usb;
    if !cfg!(any(windows, test)) {
        a.todo("stock's identity: asked for on Windows only");
        return Ok(());
    }
    let _l = dev_lock(Kind::Ts17)?;
    for (k, r) in ts17::stock_says() {
        match r {
            Ok(v) => {
                ev.probe(k, v.clone(), None);
                a.fact(k, v);
            }
            Err(e) => {
                ev.warn(format!("{k}: {e}"));
                a.todo(&format!("{k}: {e}"));
            }
        }
    }
    Ok(())
}

/// What the player says about itself, for triage: read only, no pass or
/// fail (the helpers the reads take go to RAM, as for any backup). Returns
/// what an install would refuse of them, if anything (`verdict`).
fn facts(d: &mut Dev, a: &mut triage::Archive, ev: &Sink) -> Result<Option<String>, String> {
    let cpu_is = |id: u32, want: u32| (id != want).then(|| wrong_cpu(&format!("CPUID {id:08x}")));
    let mut stop = None;
    ev.phase(Phase::Probe);
    let mut put = |k: &str, v: String| {
        ev.probe(k, v.clone(), None);
        a.fact(k, v);
    };
    match d {
        Dev::Yp3(y) => {
            put("USB", y.inquiry()?);
            put("SERIAL", y.serial.clone().unwrap_or_default());
            let cpu = y.info()?[8];
            put("CPU", format!("CPUID 0x{cpu:08X}"));
            let j = y.jedec()?;
            let jedec = format!("JEDEC {:02x} {:02x} {:02x}", j[0], j[1], j[2]);
            stop = cpu_is(cpu, yp3::CPUID).or_else(|| yp3::chip(j).is_none().then(|| wrong_flash(&jedec)));
            put("FLASH", jedec);
            // the third byte is the size's log2: the payload reads 2 MiB
            if (0x16..0x20).contains(&j[2]) {
                a.todo(&format!("flash: the chip is {} MiB; rockslop's payload reads only its first 2 MiB", 1u32 << (j[2] - 20)));
            }
        }
        Dev::Ts17(t) => {
            put("CHIP", format!("0x{:04X}", t.identify()?));
            t.install()?;
            let cpu = t.read32(0xE000_ED00)?;
            put("CPU", format!("CPUID 0x{cpu:08X}"));
            stop = cpu_is(cpu, ts17::CPUID);
        }
        Dev::Yp4(r) => put("SERIAL", r.serial().unwrap_or_default()),
    }
    Ok(stop)
}

/// The chip's boot ROM, where a read path rockslop has reaches it: the
/// SL6801's, through its ROM's own memory read.
fn boot_rom(d: &mut Dev, a: &mut triage::Archive, ev: &Sink) -> Result<(), String> {
    match d {
        Dev::Yp3(y) => {
            let (lo, hi) = yp3::BOOT_ROM;
            ev.info(format!("reading the boot ROM, {} KiB", (hi - lo) / 1024));
            let mut rom = Vec::with_capacity((hi - lo) as usize);
            for at in (lo..hi).step_by(0x1000) {
                rom.extend(y.read_mem(at, 0x1000)?);
                ev.progress((at + 0x1000 - lo) as f32 / (hi - lo) as f32);
            }
            a.add("bootrom.bin", rom, "the SL6801's boot ROM");
        }
        // TODO(triage): the Lark's and the SL6806's boot ROMs: no read path
        // in rockslop reaches them yet
        Dev::Ts17(_) | Dev::Yp4(_) => a.todo(triage::NO_BOOT_ROM),
    }
    Ok(())
}

/// The hook for each port's later triage work (TODO.md, "Triage mode"): a
/// RAM-only helper payload reading PMU registers (never writing them), GPIO
/// inputs with pulls on and off, every ADC channel and the LCD controller's
/// id; then the active tests with the user (each button in turn, a red
/// screen, the backlight, a tone). Each adds its results to the archive.
/// `loader`: the boot loader is one of the YP3 family's that rockslop knows.
fn helpers(d: &mut Dev, a: &mut triage::Archive, loader: bool, ev: &Sink) -> Result<(), String> {
    match d {
        // each best effort: what the dumps before them read is saved anyway
        Dev::Yp3(y) => {
            ev.info("reading the PMU's and the SoC's registers");
            match sl6801_triage::snapshot(y, &mut |f| ev.progress(f)) {
                Ok(snap) => a.add("registers.txt", snap.into_bytes(), "the PMU's registers and the SoC's clock, GPIO, trim, LCD and ADC blocks, in download mode"),
                Err(e) => {
                    ev.warn(format!("register snapshot: {e}"));
                    a.todo(&format!("registers: the snapshot stopped ({e})"));
                }
            }
            if let Err(e) = keys(y, a, loader, ev) {
                ev.send(Event::Keys(None));
                ev.warn(format!("key test: {e}"));
                a.fact("KEY LEVELS", "not measured: the key test stopped");
                a.todo(&format!("keys: the key test stopped ({e})"));
            }
            a.todo(triage::LATER_SL6801);
        }
        Dev::Ts17(_) | Dev::Yp4(_) => {
            a.fact("KEY LEVELS", "not measured: no key test for this chip yet");
            a.todo(triage::LATER);
        }
    }
    Ok(())
}

/// Triage's key capture on the SL6801: the keys at rest, then each one
/// pressed once while rockslop samples the pads, the ladder and the PMU.
/// Touch keys are looked for where the YP3-B27 has them, and only with the
/// family's `loader`: elsewhere those pins could be anything's.
fn keys(y: &mut Yp3, a: &mut triage::Archive, loader: bool, ev: &Sink) -> Result<(), String> {
    let ladder = sl6801_triage::ladder_on(y)?;
    if !ladder {
        ev.warn("the key ladder's ADC didn't start: keys on it won't show");
    }
    let pulls = sl6801_triage::pulls(y)?;
    let t0 = Instant::now();
    let mut front = None;
    let (mut rest, mut steps) = (Vec::new(), Vec::new());
    let r = capture(y, ev, t0, ladder, &pulls, loader, &mut front, &mut rest, &mut steps);
    // the pulls as found, whatever happened
    let back = sl6801_triage::pulls_back(y, &pulls);
    ev.send(Event::Keys(None));
    if let Some(f) = &front {
        let (line, all) = f.as_ref().map_or_else(|e| (format!("not read: {e}"), format!("not read: {e}\n")), |k| k.say());
        ev.probe("TOUCH KEYS", line.clone(), None);
        a.fact("TOUCH KEYS", line);
        a.add("touch-keys.txt", format!("# Touch keys: register 0x31 of a chip at I2C 0x2C (GPIO1.11, GPIO1.13), two bytes a reading; nothing was set up in it\n{all}").into_bytes(), "what the front's touch keys say");
    }
    // one that stopped half-way: what it got to is worth keeping
    let stopped = r.as_ref().err().filter(|_| !steps.is_empty()).cloned();
    if let Some(e) = &stopped {
        ev.warn(format!("key test: {e}"));
        a.todo(&format!("keys: the key test stopped after {} ({e})", steps.last().map_or("", |s| &s.key)));
    } else if !r? {
        back?;
        ev.warn("key test: not started, so left out");
        a.fact("KEY LEVELS", "not measured: the key test wasn't started");
        a.todo("keys: the key test wasn't started");
        return Ok(());
    } else {
        back?;
    }
    let (csv, sum, fact, named) = sl6801_triage::report(&rest, &steps, ladder, pulls.mask);
    ev.probe("KEYS", fact.clone(), None);
    a.fact("KEYS", fact);
    if let Some(n) = named {
        a.fact("OTHER KEYS", n);
    }
    let idle = sl6801_triage::idle(&rest);
    let press = |key: &str| steps.iter().find(|s| s.key == key).and_then(|s| sl6801_triage::press(&s.samples, &idle));
    // (rockslop knows no model with touch keys)
    let touch = steps.iter().any(|s| s.got == KeyGot::Touch);
    let looks = keytest::looks_like(&keytest::Keys { idle: idle.at.ladder, right: press("right"), left: press("left"), up: press("up"), down: press("down"), vol_up: press("vol+"), vol_down: press("vol-") }).filter(|_| !touch);
    let levels = sl6801_triage::key_levels(&idle, &steps, ladder, looks.map(board::Board::name));
    a.fact("KEY LEVELS", if stopped.is_some() { format!("{levels} (the key test stopped there)") } else { levels });
    // (kept before the player is asked anything more: it may not answer)
    a.add("keys.txt", sum.into_bytes(), "the key capture: the keys at rest, then each key rockslop asked for and what it changed");
    a.add("keys.csv", csv.into_bytes(), "every sample of the key capture: pads pulled up and down, ladder, PMU");
    if stopped.is_none() && matches!(looks, Some(board::Board::Yp3S | board::Board::Yp3A | board::Board::Yp3A2)) {
        a.fact("CARD DETECT", sl6801_triage::card_detect(y).map_or_else(|e| format!("not read: {e}"), sl6801_triage::card_detect_says));
    }
    if let Some(as_theirs) = keytest::up_as_mp230(&press("up")).filter(|_| stopped.is_none()) {
        let head = y.read_sector(0)?;
        if yp3::mp230_header(&head) {
            crate::newstock::set_up_elsewhere(&head, !as_theirs);
            if !as_theirs {
                a.fact("UP KEY", "not where a YP3-A3's is (0x6a0 to 0x82f)");
            }
        }
    }
    // the model flag another model's than the keys: the owner picked wrong
    let set = if stopped.is_none() { flag::read(Kind::Yp3, &y.read_sector(flag::SECTOR)?) } else { flag::Reading::Other };
    if let (Some(k), flag::Reading::Flag(f)) = (looks, set) {
        if f.board != k {
            let s = format!("Rockbox is set to the {}, but the keys are a {}'s: rockslop-cli board-flag set {}", f.board.name(), k.name(), k.id());
            ev.warn(s.clone());
            a.fact("MODEL", s);
        }
    }
    Ok(())
}

/// The key test that names a model: the keys at rest, then Right and Left
/// (or, on a player with no Right, Vol+ and Vol-), each pressed once. What
/// the presses look like, if they fit one of `models` alone.
fn key_test(y: &mut Yp3, models: &[board::Board], ev: &Sink) -> Result<Option<board::Board>, String> {
    let ladder = sl6801_triage::ladder_on(y)?;
    if !ladder {
        ev.warn("the key ladder's ADC didn't start: the key test can't tell");
        return Ok(None);
    }
    let looks = pressed(y, ev, press_keys)?.and_then(|k| keytest::looks_like(&k)).filter(|b| models.contains(b) || b.twin().is_some());
    ev.info(match looks {
        Some(b) => format!("the key test: it looks like the {}", b.name()),
        None => "the key test couldn't tell".into(),
    });
    y.tested = looks;
    Ok(looks)
}

/// The check of a YP3-S, YP3-A or YP3-A2 picked (`b`): Right, Left too if
/// Right isn't that one's, and Up and Down for the YP3-A and the YP3-A2, which
/// Right doesn't tell apart. What it is, if they say. Best effort: a player that
/// answers no more says so in the steps after this.
fn key_check(y: &mut Yp3, b: board::Board, ev: &Sink) -> Result<Option<board::Board>, String> {
    if !sl6801_triage::ladder_on(y)? {
        ev.warn("the key ladder's ADC didn't start: the key check can't tell");
        return Ok(None);
    }
    let is = pressed(y, ev, |y, ev, t0, pulls| {
        let idle = at_rest(y, ev, t0, pulls)?;
        let right = one_key(y, ev, t0, pulls, &idle, "RIGHT")?.flatten();
        let picked = b.twin().unwrap_or(b);
        let is = match keytest::right_of(&right) {
            Some(r) if r != picked => keytest::right_left(&right, &one_key(y, ev, t0, pulls, &idle, "LEFT")?.flatten()),
            r => r,
        };
        if is != Some(board::Board::Yp3A) {
            return Ok(is);
        }
        let up = one_key(y, ev, t0, pulls, &idle, "UP")?.flatten();
        Ok(keytest::a_or_a2(&up, &one_key(y, ev, t0, pulls, &idle, "DOWN")?.flatten()))
    })?;
    y.tested = is;
    Ok(is)
}

/// Whether Right, pressed once, shows on the pads or the ladder: a touch key
/// doesn't.
fn right_seen(y: &mut Yp3, ev: &Sink) -> Result<bool, String> {
    if !sl6801_triage::ladder_on(y)? {
        ev.warn("the key ladder's ADC didn't start: the key check can't tell");
        return Ok(false);
    }
    pressed(y, ev, |y, ev, t0, pulls| {
        let idle = at_rest(y, ev, t0, pulls)?;
        Ok(one_key(y, ev, t0, pulls, &idle, "RIGHT")?.flatten().is_some())
    })
}

/// Whether Up, pressed once, is an MP230's (`keytest::up_as_mp230`). None:
/// no press seen.
fn up_pressed(y: &mut Yp3, ev: &Sink) -> Result<Option<bool>, String> {
    if !sl6801_triage::ladder_on(y)? {
        ev.warn("the key ladder's ADC didn't start: the key check can't tell");
        return Ok(None);
    }
    pressed(y, ev, |y, ev, t0, pulls| {
        let idle = at_rest(y, ev, t0, pulls)?;
        Ok(keytest::up_as_mp230(&one_key(y, ev, t0, pulls, &idle, "UP")?.flatten()))
    })
}

/// `f`, with the pads' pulls put back after it, whatever happened.
fn pressed<T>(y: &mut Yp3, ev: &Sink, f: impl FnOnce(&mut Yp3, &Sink, Instant, &sl6801_triage::Pulls) -> Result<T, String>) -> Result<T, String> {
    let pulls = sl6801_triage::pulls(y)?;
    let r = f(y, ev, Instant::now(), &pulls);
    let back = sl6801_triage::pulls_back(y, &pulls);
    ev.send(Event::Keys(None));
    back?;
    r
}

/// The keys at rest, hands off.
fn at_rest(y: &mut Yp3, ev: &Sink, t0: Instant, pulls: &sl6801_triage::Pulls) -> Result<sl6801_triage::Idle, String> {
    let (mut rest, r0, mut said) = (Vec::new(), Instant::now(), u32::MAX);
    while r0.elapsed() < Duration::from_secs(KEYS_REST as u64) {
        let left = KEYS_REST - r0.elapsed().as_secs() as u32;
        if left != said {
            said = left;
            ev.send(Event::Keys(Some(KeyStep::Rest(left))));
        }
        rest.push(sl6801_triage::sample(y, t0, true, pulls)?);
    }
    Ok(sl6801_triage::idle(&rest))
}

/// One key of `KEY_ASK`, pressed once. Some(None): not on the player; None:
/// no answer.
fn one_key(y: &mut Yp3, ev: &Sink, t0: Instant, pulls: &sl6801_triage::Pulls, idle: &sl6801_triage::Idle, name: &str) -> Result<Option<Option<sl6801_triage::Press>>, String> {
    let k = KEY_ASK.iter().position(|k| *k == name).unwrap_or(0);
    #[cfg(feature = "bench")]
    if let Some(l) = super::switches::fed_key(name) {
        ev.warn(format!("test switch ROCKSLOP_BENCH_KEYS: {name} taken as 0x{l:03x}, not pressed (at rest 0x{:03x}, read)", idle.at.ladder));
        return Ok(Some(Some(sl6801_triage::Press { ladder: Some(l), pad_up: false, pad_dn: false })));
    }
    let (said, samples) = ask(y, ev, t0, true, pulls, idle, &|s| KeyStep::Ask(k, s))?;
    let (got, none) = match said {
        Said::Got(KeyGot::NotOnPlayer) => (Some(None), "not on the player"),
        Said::Got(KeyGot::Seen) => (sl6801_triage::press(&samples, idle).map(Some), "pressed, but nothing seen"),
        Said::Got(_) => (None, "pressed, but nothing seen"),
        Said::Timeout => (None, "not pressed in time"),
        Said::NoMore => (None, "skipped"),
    };
    let read = got.flatten().map_or(none.into(), |p| p.read());
    ev.info(format!("key {name}: {read} (at rest 0x{:03x})", idle.at.ladder));
    if y.keys.is_empty() {
        y.keys.push(format!("at rest 0x{:03x}", idle.at.ladder));
    }
    y.keys.push(format!("{name} {read}"));
    Ok(got)
}

/// The presses of the key test (`ask`'s way): None if the user gave up or a
/// key wasn't seen.
fn press_keys(y: &mut Yp3, ev: &Sink, t0: Instant, pulls: &sl6801_triage::Pulls) -> Result<Option<keytest::Keys>, String> {
    let idle = at_rest(y, ev, t0, pulls)?;
    let mut keys = keytest::Keys { idle: idle.at.ladder, ..Default::default() };
    let one = |name: &str, y: &mut Yp3| one_key(y, ev, t0, pulls, &idle, name);
    match one("RIGHT", y)? {
        None => return Ok(None),
        Some(Some(right)) => {
            keys.right = Some(right);
            match one("LEFT", y)? {
                Some(left) => keys.left = left,
                None => return Ok(None),
            }
            if keytest::a_like(&keys.right, &keys.left) {
                for (name, slot) in [("UP", 0), ("DOWN", 1)] {
                    let Some(p) = one(name, y)? else { return Ok(None) };
                    *[&mut keys.up, &mut keys.down][slot] = p;
                }
            }
        }
        // no Right: Vol+ and Vol-
        Some(None) => {
            for (name, slot) in [("VOL+", 0), ("VOL-", 1)] {
                let Some(p) = one(name, y)? else { return Ok(None) };
                *[&mut keys.vol_up, &mut keys.vol_down][slot] = p;
            }
        }
    }
    Ok(Some(keys))
}

type Samples = Vec<sl6801_triage::Sample>;

/// Wait for one of the user's answers `to` a step of the key capture. None:
/// they want no key test, or nobody is there.
fn answer(y: &mut Yp3, ev: &Sink, step: KeyStep, to: &[KeyInput]) -> Option<KeyInput> {
    ev.send(Event::Keys(Some(step)));
    let waiting = Instant::now();
    while waiting.elapsed() <= Duration::from_secs(KEYS_WAIT as u64) {
        match key_input() {
            Some(KeyInput::NoMore) => return None,
            Some(k) if to.contains(&k) => return Some(k),
            _ => {
                y.awake();
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    None
}

/// The key capture: whether the front keys click, the user's START, the
/// keys at rest, each of `KEY_ASK` in turn (touch keys left out: a chip
/// reads them, no pad; if one answers, `chip`, it is asked), then keys not
/// listed until the user says there are no more. False: never started. What
/// it got to before an error stays in `rest` and `steps`.
fn capture(y: &mut Yp3, ev: &Sink, t0: Instant, ladder: bool, pulls: &sl6801_triage::Pulls, loader: bool, chip: &mut Option<Result<touchtest::Keys, String>>, rest: &mut Samples, steps: &mut Vec<sl6801_triage::Step>) -> Result<bool, String> {
    let Some(front) = answer(y, ev, KeyStep::Front, &[KeyInput::Click, KeyInput::Touch]) else { return Ok(false) };
    if answer(y, ev, KeyStep::Wait, &[KeyInput::Start]).is_none() {
        return Ok(false);
    }
    let (r0, mut said) = (Instant::now(), u32::MAX);
    while r0.elapsed() < Duration::from_secs(KEYS_REST as u64) {
        let left = KEYS_REST - r0.elapsed().as_secs() as u32;
        if left != said {
            said = left;
            ev.send(Event::Keys(Some(KeyStep::Rest(left))));
        }
        rest.push(sl6801_triage::sample(y, t0, ladder, pulls)?);
    }
    let idle = sl6801_triage::idle(rest);
    if front == KeyInput::Touch && loader {
        let mut said = (usize::MAX, 0);
        let step = |k, left| {
            if said != (k, left) {
                said = (k, left);
                ev.send(Event::Keys(Some(KeyStep::Touch(k, left))));
            }
            key_input()
        };
        let got = touchtest::keys(y, keys_ask(), step, |g| ev.send(Event::KeyGot(g)));
        if let Err(e) = &got {
            ev.warn(format!("touch keys: {e}"));
        }
        *chip = Some(got);
    }
    let asked = matches!(chip, Some(Ok(c)) if !c.keys.is_empty());
    for (k, name) in KEY_ASK.iter().enumerate() {
        if front == KeyInput::Touch && k < KEYS_FRONT {
            if !asked {
                ev.send(Event::KeyGot(KeyGot::Touch));
            }
            steps.push(sl6801_triage::Step { key: name.to_lowercase(), got: KeyGot::Touch, samples: Vec::new() });
            continue;
        }
        let (said, samples) = ask(y, ev, t0, ladder, pulls, &idle, &|s| KeyStep::Ask(k, s))?;
        let got = match said {
            Said::Got(g) => g,
            Said::NoMore | Said::Timeout => KeyGot::NothingSeen,
        };
        ev.send(Event::KeyGot(got));
        steps.push(sl6801_triage::Step { key: name.to_lowercase(), got, samples });
    }
    for n in 0..KEYS_OTHERS {
        let (said, samples) = ask(y, ev, t0, ladder, pulls, &idle, &|s| KeyStep::Other(n, s))?;
        let got = match said {
            Said::Got(KeyGot::NotOnPlayer) | Said::NoMore | Said::Timeout => break,
            Said::Got(g) => g,
        };
        ev.send(Event::KeyGot(got));
        steps.push(sl6801_triage::Step { key: format!("other {}", n + 1), got, samples });
    }
    Ok(true)
}

/// How asking for one key ended.
enum Said {
    Got(KeyGot),
    NoMore,
    Timeout,
}

/// One key: samples until it's pressed and let go, the user answers, or
/// `keys_ask()` passes with nothing held.
fn ask(y: &mut Yp3, ev: &Sink, t0: Instant, ladder: bool, pulls: &sl6801_triage::Pulls, idle: &sl6801_triage::Idle, step: &dyn Fn(u32) -> KeyStep) -> Result<(Said, Samples), String> {
    let (start, wait) = (Instant::now(), keys_ask());
    let (mut out, mut said, mut on, mut off, mut held) = (Vec::new(), u32::MAX, 0, 0, false);
    loop {
        let gone = start.elapsed().as_secs() as u32;
        if gone >= wait && !held {
            return Ok((Said::Timeout, out));
        }
        let left = wait.saturating_sub(gone);
        if left != said {
            said = left;
            ev.send(Event::Keys(Some(step(left))));
        }
        match key_input() {
            Some(KeyInput::NotOnPlayer) => return Ok((Said::Got(KeyGot::NotOnPlayer), out)),
            Some(KeyInput::NothingSeen) => return Ok((Said::Got(KeyGot::NothingSeen), out)),
            Some(KeyInput::NoMore) => return Ok((Said::NoMore, out)),
            _ => {}
        }
        let s = sl6801_triage::sample(y, t0, ladder, pulls)?;
        let a = sl6801_triage::away(&s, idle);
        out.push(s);
        // pressed: two samples away from rest; let go: three back
        if a {
            (on, off) = (on + 1, 0);
            held |= on >= 2;
        } else {
            (on, off) = (0, off + 1);
            if held && off >= 3 {
                return Ok((Said::Got(KeyGot::Seen), out));
            }
        }
    }
}

/// The one backup there is; none of several.
fn only<T>(mut v: Vec<T>) -> Option<T> {
    v.pop().filter(|_| v.is_empty())
}

/// The user says which of the stock backups `of` goes on: the image given
/// isn't the player's (`why`), or none was, and these differ.
pub fn which(why: Option<&str>, of: &[Backup]) -> String {
    let each: Vec<String> = of.iter().map(|b| format!("{} ({})", b.path.display(), backup::what(b.kind, b))).collect();
    let head = match why {
        Some(w) => format!("this image is not this player's: {w}. The stock backups on this computer that fit it"),
        None => "several stock backups on this computer could be this player's, and they differ".into(),
    };
    err!(E432, "{head}: {}. Nothing was written", each.join("; "))
}

/// No stock backup here is the player's (`why`: nor is the image given).
fn none_fits(kind: Kind, id: &board::Ident, why: Option<&str>) -> String {
    // what is here, to pick from (or to see that none is)
    let here: Vec<String> = backup::list(kind)
        .into_iter()
        .filter(|b| b.stock)
        .map(|b| format!("{} ({})", b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), backup::what(kind, &b)))
        .collect();
    let model = if id.boards.is_empty() { "a model rockslop doesn't know".to_string() } else { id.boards.iter().map(|b| b.name()).collect::<Vec<_>>().join(" or ") };
    err!(
        E427,
        "{}No stock backup on this computer is this player's ({model}); the stock ones here: {}. Its own may be on its card, .rockbox/{}-...-stock.bin, left there when rockslop flashed it: use that file. Nothing was written",
        why.map_or(String::new(), |w| format!("this image is not this player's: {w}. ")),
        if here.is_empty() { "none".to_string() } else { here.join("; ") },
        kind.id()
    )
}

/// Which board, from the whole flash. With Rockbox on it a YP3-S and a
/// YP3-A look the same: this unit's own stock backup, if this computer has
/// one, says which.
fn identify(kind: Kind, cur: &[u8]) -> board::Ident {
    let id = board::from_image(kind, cur);
    if id.boards.len() < 2 {
        return id;
    }
    let fp = backup::fingerprint(kind, cur);
    // (only if the stock says which: a build boards share doesn't)
    match backup::stock_of(kind, &id.boards, fp).filter(|(b, _)| b.fingerprint == fp) {
        Some((_, img)) => match (board::of_image(kind, &img), backup::known(kind, &img)) {
            (Some(b), Some((_, v))) if id.boards.contains(&b) => board::Ident { kind, boards: vec![b], why: format!("{}; its stock backup is {v}", id.why) },
            _ => id,
        },
        None => id,
    }
}

/// The YP3 and YP4 families' sectors, in the order to write them: an install
/// writes the firmware's first one first, and a restore takes Rockbox's away
/// last. So a flash cut short always has one there that tells
/// (`backup::marks_unfinished`).
fn first_last(kind: Kind, win: (u32, u32), cur: &[u8], want: &[u8], todo: &mut [u32]) {
    let ss = kind.geometry().sector;
    let marked = |f: &[u8]| backup::marks_unfinished(kind, &f[win.0 as usize..(win.0 + ss) as usize]);
    if todo.first() == Some(&(win.0 / ss)) && marked(cur) && !marked(want) {
        todo.rotate_left(1);
    }
}

/// The TS17's sectors, in the order to write them. The rescue stub is the
/// way into download mode by keys while the rest is half written: a new one
/// goes in first (it is the window's first sector), and one a restore takes
/// away stays until all the rest is there.
fn stub_last(rdm: &Rdm, want: &[u8], todo: &mut Vec<u32>) {
    let stub = ts17::RESCUE / ts17::SECTOR;
    if todo.first() == Some(&stub) && !ts17::has_stub(rdm, &want[ts17::RESCUE as usize..]) {
        todo.rotate_left(1);
    }
}

/// The flash a restore writes: the player's own, with the window from
/// the image. Stock never carries a model flag, so an image of stock
/// holding one (taken after rockslop set it) goes back without.
fn back_to(kind: Kind, cur: &[u8], img: &[u8], win: (u32, u32)) -> Vec<u8> {
    let mut want = cur.to_vec();
    let (a, b) = (win.0 as usize, win.1 as usize);
    want[a..b].copy_from_slice(&img[a..b]);
    if kind == Kind::Yp3 && backup::is_stock(kind, img) && matches!(flag::read(kind, flag::sector_of(kind, img)), flag::Reading::Flag(_)) {
        want[flag::SECTOR as usize..flag::END as usize].fill(0xff);
    }
    want
}

/// The probe panel's MODEL line, and the board for the UI.
fn model_line(id: &board::Ident, ev: &Sink) {
    ev.probe("MODEL", format!("{} ({})", id.label(), id.why), Some(id.known()));
    ev.send(Event::Board(id.clone()));
}

/// The language slot to lay over the image: the language asked for, else
/// the one the player's slot holds now (an update keeps it), else English
/// (the slot erased). None on a player whose partition table rockslop
/// hasn't seen, unless its sectors are free there (outside every partition,
/// erased or a slot already), and on the TS17 (no build of it has a slot).
fn lang_seg(
    kind: Kind,
    pkg: &Package,
    slot: crate::langslot::Slot,
    cur: &[u8],
    lang: Option<&str>,
    new_table: bool,
    ev: &Sink,
) -> Result<Option<(crate::pkg::Seg, Vec<u8>)>, String> {
    use crate::langslot::{self, ENGLISH};
    if kind == Kind::Ts17 {
        return Ok(None);
    }
    let Some(now) = cur.get(slot.offset as usize..slot.offset as usize + slot.size as usize) else {
        return Err(err!(E177, "the package's language slot (0x{:06x}, {} bytes) lies past the player's flash", slot.offset, slot.size));
    };
    let taken = in_partition(kind, cur, slot.offset, slot.offset + slot.size).is_some();
    let free = !taken && (langslot::name_in(now).is_some() || now.iter().all(|&b| b == 0xff));
    if taken || new_table && !free {
        ev.warn("rockslop hasn't seen its partition table, and something else is where the language goes: it stays, and the player shows English");
        return Ok(None);
    }
    let name = match (lang, langslot::name_in(now)) {
        (Some(l), _) => l.to_string(),
        (None, Some(had)) if pkg.languages().contains(&had) => had,
        (None, Some(had)) => {
            ev.warn(format!("this release has no {had}: the player shows English"));
            ENGLISH.into()
        }
        (None, None) => ENGLISH.into(),
    };
    let data = langslot::image(pkg, &name, slot)?;
    ev.ok(format!("player language: {name}"));
    Ok(Some((crate::pkg::Seg { offset: slot.offset, size: slot.size, sha256: sha256(&data) }, data)))
}

/// Whether a package's pin at `offset` is on the partition table (not the
/// boot loader below it): the SL6801's table at 0xD000.
fn table_pin(kind: Kind, offset: u32) -> bool {
    kind == Kind::Yp3 && (yp3::TABLE..kind.geometry().writable.0).contains(&offset)
}

/// Every segment the package writes lies inside the player's own FIRM
/// partition, as its partition table gives it (the SL6801's: 16-byte
/// entries after a 16-byte header, each a name, an offset and a length).
/// Its span, for the log; else why not (E302).
fn inside_firm(kind: Kind, cur: &[u8], segs: &[(crate::pkg::Seg, Vec<u8>)]) -> Result<String, String> {
    let firm = (kind == Kind::Yp3).then(|| yp3::entries(cur).into_iter().find(|e| &e.0 == b"FIRM").map(|e| (e.1, e.2))).flatten();
    let why = match firm {
        None => "rockslop can't tell where this player's firmware partition ends".to_string(),
        Some((off, len)) => {
            let end = off as u64 + len as u64;
            // (its last sector is written whole)
            let sector = kind.geometry().sector as u64;
            match segs.iter().find(|(s, d)| (s.offset as u64) < off as u64 || (s.offset as u64 + d.len() as u64).next_multiple_of(sector) > end) {
                None => return Ok(format!("FIRM 0x{off:06x}..0x{end:06x}")),
                Some((s, d)) => format!(
                    "the package writes 0x{:06x}..0x{:06x}, past this player's firmware partition (0x{off:06x}..0x{end:06x})",
                    s.offset,
                    s.offset as u64 + d.len() as u64
                ),
            }
        }
    };
    Err(err!(E302, "{why}: nothing goes past that. Nothing was written"))
}

/// The partition of the player's own table that a range touches, if any.
fn in_partition(kind: Kind, cur: &[u8], from: u32, to: u32) -> Option<String> {
    let parts: Vec<(String, u32, u32)> = match kind {
        Kind::Yp3 => yp3::entries(cur).into_iter().map(|(n, at, len)| (String::from_utf8_lossy(&n).into(), at, len)).collect(),
        Kind::Yp4 => sl6806::partitions(cur).map(|t| t.1).unwrap_or_default().into_iter().map(|p| (p.name, p.offset, p.length)).collect(),
        Kind::Ts17 => Vec::new(),
    };
    parts.into_iter().find(|(_, at, len)| *at < to && from < at.saturating_add(*len)).map(|p| p.0)
}

/// Another player's image forced onto a YP3-family player: only where its
/// boot loader is one rockslop knows (no brakes: a warning) and its own
/// firmware starts where the family's does (never on an MP230 or K177), so the boot loader and what it
/// starts stay out of the way.
fn over_another(kind: Kind, cur: &[u8]) -> Result<(), String> {
    if kind != Kind::Yp3 {
        return Ok(());
    }
    let firm = yp3::entries(cur).into_iter().find(|e| &e.0 == b"FIRM").map(|e| e.1);
    let why = if firm != Some(kind.geometry().writable.0) {
        "its own firmware doesn't start where the image's does"
    } else if !backup::known_loader(cur) && !super::no_brakes() {
        "rockslop doesn't know its boot loader"
    } else {
        return Ok(());
    };
    Err(err!(E306, "this image isn't this player's, and {why}: it could end up not starting at all. Nothing was written. TRIAGE IT, so it can be supported"))
}

/// A YP4-family player whose partition table no package's model has.
fn another_table(why: &str) -> String {
    err!(E305, "this player's partition table is another model's than the package is for ({why}). It may have another screen, and charge its battery differently. Nothing was written. TRIAGE IT, so it can be supported")
}

/// The places rockslop picked itself on a family (not the package's image)
/// have to lie outside every partition of the player's own table, whatever
/// they hold now.
fn own_places(kind: Kind, cur: &[u8], places: impl Iterator<Item = (u32, u32, &'static str)>) -> Result<(), String> {
    for (a, b, what) in places {
        if let Some(name) = in_partition(kind, cur, a, b) {
            return Err(another_table(&format!("its {name} is where {what} would go, 0x{a:06x}..0x{b:06x}")));
        }
    }
    Ok(())
}

/// On a stock version rockslop hasn't seen, the model flag's sector must be
/// free: outside every partition, and erased or holding a flag already.
fn flag_room(cur: &[u8]) -> Result<(), String> {
    let why = if in_partition(Kind::Yp3, cur, flag::SECTOR, flag::END).is_some() {
        "is part of the player's own partitions"
    } else if flag::read(Kind::Yp3, flag::sector_of(Kind::Yp3, cur)) == flag::Reading::Other {
        "holds other data"
    } else {
        return Ok(());
    };
    Err(err!(E167, "this player has a stock version rockslop hasn't seen, and the place for its model (0x{:06x}) {why}. Nothing was written. TRIAGE IT, so it can be supported", flag::SECTOR))
}

/// Whether a package is for a YP3-family model with a touchscreen, or one
/// without (`touch`). One that names no model it knows is for either.
fn serves(pkg: &Package, touch: bool) -> bool {
    let its: Vec<bool> = pkg.boards().iter().filter_map(|p| board::Board::from_id(p)).map(board::Board::touch).collect();
    its.is_empty() || its.contains(&touch)
}

fn package_for(kind: Kind, path: &Path) -> Result<Package, String> {
    let pkg = Package::open(path)?;
    if board::Board::kind_of_target(pkg.get("target").unwrap_or("")) != Some(kind) {
        return Err(err!(E150, "this package is for {}, not {}", pkg.get("target").unwrap_or("?"), kind.name()));
    }
    Ok(pkg)
}

/// The package for a job that is only the card's, checked whole: that fills
/// in its list of files, which says what the card needs room for and which
/// plugins on it are stale.
fn card_package(kind: Kind, path: &Path, ev: &Sink) -> Result<Package, String> {
    let mut pkg = package_for(kind, path)?;
    ev.phase(Phase::Sync);
    ev.info("checking the package");
    pkg.verify(|_, _| {})?;
    Ok(pkg)
}

/// Copy the package's card tree onto the player's card (a file it holds
/// already, unchanged, stays as it is) and read what was written back;
/// then put the stock backup there too, or take it from there when this
/// computer has none.
/// Returns the files and bytes on the card, and the settings reset.
/// `by_hand`: the player is in download mode, and only the user can
/// restart it into Rockbox (the YP4 family: unplug it, hold its power key,
/// plug it back in). Until it leaves download mode, a Rockbox disk on this
/// computer is another player's, and stays not this one's; so is `other`,
/// the one there before a flash restarted it, and a card set up for
/// another family's player.
/// `forget_lang`: a player language was picked here, so the card's own
/// `lang:` setting goes (it would override the slot).
fn sync_card(kind: Kind, pkg: &Package, stock: Option<&Backup>, by_hand: bool, other: Option<String>, forget_lang: bool, ev: &Sink) -> Result<(usize, u64, usize), String> {
    ev.phase(Phase::Sync);
    if by_hand {
        ev.warn("unplug the player, then hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more: it starts Rockbox. Then plug it back in: its card is next");
        ev.send(Event::NeedRestart(true));
    }
    ev.info("waiting for Rockbox's USB disk");
    let mut asked = false;
    let mut no_disk = false;
    let mut hinted = 0.0;
    let mut several = false;
    let mut restart = by_hand;
    // still in download mode (looked at about once a second); when its
    // Rockbox was first seen on USB
    let mut here = by_hand;
    let mut looked = -1.0;
    let mut up: Option<f32> = (!by_hand).then_some(0.0);
    let mut others: std::collections::HashSet<String> = other.into_iter().collect();
    let mut foreign = None;
    let r = sdcard::wait_card(Some(kind), Duration::from_secs(600), |look, el| {
        if by_hand && el - looked >= 1.0 {
            looked = el;
            let seen = seen_now();
            here = seen.iter().any(|s| s.kind == kind && s.mode == Mode::Rom);
            if up.is_none() && seen.iter().any(|s| s.kind == kind && s.mode == Mode::Rockbox) {
                up = Some(el);
            }
        }
        let vol = match look {
            Look::Ready(c) => Some(&c.volume),
            Look::Unmounted(v) => Some(v),
            _ => None,
        };
        // no disk at all: those there before are gone, and the next to
        // turn up may be this one's, whatever its name
        if matches!(look, Look::Absent) {
            others.clear();
        }
        if here {
            others.extend(vol.cloned());
        }
        if let Look::Ready(c) = look {
            if !others.contains(&c.volume) {
                if let Some(b) = foreign_card(kind, &c.mount) {
                    ev.warn(format!("the card at {} is set up for the {}: another player's, so it is left alone", c.mount.display(), b.name()));
                    others.insert(c.volume.clone());
                    foreign = Some(b);
                }
            }
        }
        let other = vol.is_some_and(|v| others.contains(v));
        // in download mode still, nothing on the disk side is this one's
        let none_here = here || other || matches!(look, Look::Absent);
        // restarted: its Rockbox on USB, or a disk that may be its
        if restart && (up.is_some() || !none_here) {
            restart = false;
            ev.send(Event::NeedRestart(false));
        }
        // Rockbox is up but offers no disk: the card's settings can keep
        // it to charging (USB Mode, on both players), or it missed the
        // connect. Said again every two minutes: one line is easily missed.
        let absent = none_here && up.is_some_and(|t| el - t > 25.0);
        if absent != no_disk {
            no_disk = absent;
            ev.send(Event::NeedDisk(absent));
        }
        if absent && el >= hinted {
            hinted = el + 120.0;
            ev.warn("no USB disk from Rockbox yet: if it is set to charge only, unplug the player, hold any key and plug it back in (or set Settings > General Settings > System > USB > USB Mode to Mass Storage)");
        }
        // two players' disks: which card is this one's, nothing tells
        let many = matches!(look, Look::Several(_)) && !here;
        if many != several {
            several = many;
            ev.send(Event::Several(many));
            if many {
                ev.warn("more than one player running Rockbox is plugged in: unplug all but the one being installed, and the card step goes on");
            }
        }
        let none = matches!(look, Look::NoMedia) && !here;
        if none != asked {
            asked = none;
            ev.send(Event::NeedCard(none));
            if none {
                ev.warn("the player sees no microSD card: push one all the way in, then restart the player (unplug it, turn it off and on, plug it back in)");
            }
        }
        if other {
            sdcard::Tick::NotThis
        } else {
            sdcard::Tick::Go
        }
    });
    if restart {
        ev.send(Event::NeedRestart(false));
    }
    // never restarted (as far as USB tells: builds before 2026-12-18 had
    // the YP3's id)
    let card = r.map_err(|e| match (e.starts_with("E503"), foreign) {
        (true, Some(b)) => err!(
            E507,
            "the only card that turned up is set up for the {}, not this player: nothing was written to it. If it really is this player's card, delete its .rockbox folder (the music stays), then SYNC THE CARD",
            b.name()
        ),
        (true, None) if by_hand && up.is_none() => err!(
            E506,
            "the player didn't come back running Rockbox. Unplug it, hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more, plug it back in, then SYNC THE CARD. If Rockbox is running, set its USB Mode to Mass Storage (Settings > General Settings > System > USB)"
        ),
        _ => e,
    })?;
    if asked {
        ev.send(Event::NeedCard(false));
    }
    if no_disk {
        ev.send(Event::NeedDisk(false));
    }
    if several {
        ev.send(Event::Several(false));
    }
    fill_card(kind, pkg, stock, card, false, forget_lang, ev)
}

/// The card part of a sync, once the card is mounted: through Rockbox's
/// USB disk, or in a card reader (`reader`: the player is off, and starts
/// with the card's new settings).
fn fill_card(
    kind: Kind,
    pkg: &Package,
    stock: Option<&Backup>,
    card: sdcard::Card,
    reader: bool,
    forget_lang: bool,
    ev: &Sink,
) -> Result<(usize, u64, usize), String> {
    let was = sdcard::Card { mount: card.mount.clone(), volume: card.volume.clone(), disk: card.disk.clone(), fs: card.fs.clone() };
    ev.warn("leave it plugged in until the card is ejected");
    let r = fill(kind, pkg, stock, card, reader, forget_lang, ev);
    if r.is_err() && !CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
        // the disk can take a moment to go
        for _ in 0..10 {
            if sdcard::gone(&was) {
                return Err(err!(E542, "the card went away before its files were all on it (unplugged?). Plug it back in and run the card copy again: that puts right what was cut short"));
            }
            if was.volume.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    r
}

fn fill(
    kind: Kind,
    pkg: &Package,
    stock: Option<&Backup>,
    mut card: sdcard::Card,
    reader: bool,
    forget_lang: bool,
    ev: &Sink,
) -> Result<(usize, u64, usize), String> {
    ev.ok(format!("card online: {}", card.mount.display()));
    // Rockbox reads FAT only; SDXC cards (64 GB and up) come exFAT
    if sdcard::is_fat(&card.fs) == Some(false) {
        ev.past(sdcard::not_fat(&card.fs))?;
    }
    let total = pkg.card_bytes();
    let keep: std::collections::HashSet<&str> = pkg.files.iter().map(|f| f.path.as_str()).collect();
    // What an older package of ours put there and the new one lacks goes
    // (plugins and codecs wouldn't start any more); the owner's own stays.
    let last = std::fs::read_to_string(card.mount.join(RECORD)).ok();
    let ours = leftovers::Ours::read(&card.mount, last.is_some());
    let switch = last.is_some_and(|n| n.lines().find_map(|l| l.strip_prefix("flavour=")) != pkg.get("flavour"));
    let mut old = leftovers::find(&card.mount, pkg, &ours, switch);
    // the accessible build's voice file, 2.5 MB no other build can speak
    if switch {
        old.go.extend(old.other.extract_if(.., |f| f.0 == VOICE).map(|f| f.0));
    }
    let stale: Vec<PathBuf> = old.go.iter().map(|rel| card.mount.join(rel)).collect();
    // The firmware is in flash. A copy on the card (Rockbox's own packaging
    // puts one there) makes Rockbox offer, once USB lets go, to reboot into
    // it from the card, which these players can't do ("ROLO error").
    let boot = format!(".rockbox/rockbox.{}", pkg.get("target").unwrap_or(kind.id()));
    let old_boot = (!keep.contains(boot.as_str())).then(|| card.mount.join(&boot));
    if let Some(sp) = sdcard::space(&card) {
        // (the filesystem too: what a log has to show when a sync fails)
        let fs = if card.fs.is_empty() { "filesystem unknown" } else { card.fs.as_str() };
        ev.dim(format!("card: {fs}, {} MiB free of {} MiB, {} KiB clusters", sp.free >> 20, sp.total >> 20, sp.cluster >> 10));
        let gone: Vec<&Path> = stale.iter().map(|p| p.as_path()).chain(old_boot.as_deref()).collect();
        let (need, back) = room(&card.mount, pkg.files.iter().map(|f| (f.path.as_str(), f.size)), &pkg.dirs, &gone, &sp);
        if sp.free + back < need + (1 << 20) {
            return Err(err!(E510, "the card needs {} MiB free; it has {} MiB", need >> 20, (sp.free + back) >> 20));
        }
    }
    // After one cut short, a file that looks right may share its clusters
    // with one written now: all of them are read back at the end.
    let cut_short = start_record(&card.mount);
    if cut_short {
        ev.warn("the last copy to this card was cut short: this one puts it right, and checks every file again at the end");
    }
    if old_boot.as_ref().is_some_and(|p| sdcard::remove(p).is_ok()) {
        ev.dim(format!("removed {boot}: the firmware is in flash, not on the card"));
    }
    if let Err(e) = leftovers::start(&card.mount, pkg, &ours) {
        ev.dim(format!("could not note this package's files on the card: {e}"));
    }
    let mut removed = 0;
    for rel in &old.go {
        match leftovers::remove(&card.mount, rel, pkg) {
            Ok(()) => removed += 1,
            Err(e) if leftovers::binary(rel) => ev.warn(format!("could not remove {rel} from the card ({e}): it is from another build, and won't start")),
            Err(e) => ev.dim(format!("could not remove {rel}, from an older build: {e}")),
        }
    }
    if removed > 0 {
        ev.dim(format!("removed {removed} files an older build left"));
    }
    for (kept, why) in [(&old.stay, "a setting or theme uses them"), (&old.other, "they are for a switch back")] {
        if let Some((first, _)) = kept.first() {
            ev.dim(format!("{} files of another build stay, as {why}: {first}{}", kept.len(), if kept.len() > 1 { "..." } else { "" }));
        }
    }
    if old.theirs > 0 {
        ev.dim(format!("{} plugins or codecs aren't rockslop's: they stay, and start only if they are for this build", old.theirs));
    }
    // The accessible build's voice file, 2.5 MB no other build can speak.
    // (Only that build's own: a voice file the user put there stays. Where
    // there is a list, it has gone already.)
    let note = std::fs::read_to_string(card.mount.join(RECORD)).unwrap_or_default();
    if !ours.listed() && !keep.contains(VOICE) && note.lines().any(|l| l == "flavour=accessible") && sdcard::remove(&card.mount.join(VOICE)).is_ok() {
        ev.dim(format!("removed {VOICE}: only the accessible build speaks from it"));
    }
    // a switch to another build: what it can't use goes back to its default
    let reset = match reset_settings(&card.mount, &pkg.reset(), pkg.get("flavour")) {
        Ok(0) => 0,
        Ok(n) => {
            let what = pkg.get("flavour").map_or(String::new(), |f| format!(" for the {f} build"));
            ev.ok(format!("reset {n} theme settings{what}: settings, playlists and the rest stay"));
            n
        }
        Err(e) => {
            ev.warn(format!("could not reset the theme settings ({e}): pick a theme in Settings > Theme Settings"));
            0
        }
    };
    // the player's own language setting would override the slot
    if forget_lang {
        match drop_from_config(&card.mount, &["lang".to_string()]) {
            Ok(0) => {}
            Ok(_) => ev.ok("cleared the player's own language setting: it follows the language picked here"),
            Err(e) => ev.warn(format!("could not clear the player's language setting ({e}): pick the language in Settings > Language")),
        }
    }
    for dir in &pkg.dirs {
        let _ = make_dirs(&card.mount.join(dir));
    }
    // A file the card already holds as the package has it stays as it is:
    // reading it is much quicker than writing it, and checks it as well.
    // Only the files written are read back afterwards.
    let mut done = 0u64;
    let mut sums: Vec<(String, [u8; 32])> = Vec::new();
    let (mut same, mut same_bytes, mut written) = (0usize, 0u64, 0usize);
    let mut fresh = std::collections::HashSet::new();
    let wrote = Rc::new(Cell::new(false));
    let mount = card.mount.clone();
    pkg.for_each_card_file(
        |rel, size| {
            let (ev, name) = (ev.clone(), rel.to_string());
            card_file(mount.join(rel), size, wrote.clone(), move || ev.send(Event::File(name.clone(), size)))
        },
        |rel, sum| {
            let size = pkg.files.iter().find(|f| f.path == rel).map(|f| f.size).unwrap_or(0);
            done += size;
            ev.progress(done as f32 / total.max(1) as f32 * 0.7);
            if wrote.get() {
                written += 1;
                fresh.insert(rel.to_string());
            }
            if wrote.get() || cut_short {
                sums.push((rel.to_string(), sum));
            }
            if !wrote.get() {
                same += 1;
                same_bytes += if cut_short { 0 } else { size };
                ev.send(Event::Unchanged(rel.to_string(), size));
            }
            Ok(())
        },
    )?;
    ev.ok(format!("{written} files written"));
    if same > 0 {
        ev.ok(format!("{same} files already on the card match the package: left as they are"));
    }
    let stock_copy = match stock.map(|b| stock_to_card(&card, b, ev)) {
        Some(Err(e)) => {
            ev.warn(format!("could not copy the stock firmware to the card: {e}"));
            None
        }
        Some(Ok(c)) => c,
        None => None,
    };
    if !sums.is_empty() || stock_copy.is_some() {
        sdcard::drop_cache(&mut card)?;
    }
    if !sums.is_empty() {
        ev.info(if cut_short { "reading the files back from the card" } else { "reading the written files back from the card" });
    }
    // the files left as they were are checked already. All the rest are
    // read, a bad one or not: how many are bad tells a card that lost one
    // file from one that keeps little of what it is given.
    let mut checked = same_bytes;
    let mut bad: Vec<&str> = Vec::new();
    for (k, (rel, sum)) in sums.iter().enumerate() {
        let data = sdcard::read_back(&card.mount.join(rel)).map_err(|e| err!(E540, "{rel}: {e}"))?;
        if sha256(&data) != *sum {
            bad.push(rel);
        }
        checked += data.len() as u64;
        if k % 4 == 0 {
            ev.send(Event::ReadBack(rel.clone(), data.len() as u64));
        }
        ev.progress(0.7 + 0.3 * checked as f32 / total.max(1) as f32);
    }
    if let Some(first) = bad.first() {
        return Err(misread(&bad, sums.len(), first));
    }
    if !sums.is_empty() {
        ev.ok(format!("{} files read back: sha256 OK", sums.len()));
    }
    if let Some((rel, img)) = stock_copy {
        stock_read_back(&card.mount, &rel, &img, ev);
    } else if stock.is_none() {
        if let Some(b) = backup::on_card(kind, &card.mount).iter().find_map(|p| backup::import(kind, p).ok()) {
            ev.ok(format!("stock firmware found on the card: {}", b.path.display()));
        }
    }
    if let Err(e) = leftovers::finish(&card.mount, pkg, &ours, &fresh, &old) {
        ev.dim(format!("could not note this package's files on the card: {e}"));
    }
    if let Err(e) = write_record(&card.mount, |k| pkg.get(k)) {
        ev.warn(format!("could not note the build on the card ({e}): the next switch resets the theme again"));
    }
    ev.phase(Phase::Eject);
    match sdcard::eject(&card) {
        Ok(()) => ev.ok("card ejected"),
        Err(e) => ev.warn(format!("could not eject the card ({e}); eject it before unplugging")),
    }
    if reset > 0 && reader {
        ev.ok("the player loads the reset theme when it starts");
    } else if reset > 0 && pkg.usb_reload() {
        ev.ok("the player loads the reset theme when USB lets go");
    } else if reset > 0 {
        // the running build loaded the old settings before the card was
        // touched, and writes them back when any setting changes
        ev.warn("restart the player before changing any setting: that loads the reset theme");
    }
    Ok((written + same, total, reset))
}

/// A package's card step on a folder, for tests.
#[cfg(test)]
pub(super) fn fill_test_card(kind: Kind, package: &Path, mount: &Path) -> Result<(usize, u64, usize), String> {
    let ev = Sink(std::sync::mpsc::channel().0);
    let pkg = card_package(kind, package, &ev)?;
    // no volume or disk: nothing for eject to act on
    let card = sdcard::Card { mount: mount.into(), volume: String::new(), disk: String::new(), fs: "vfat".into() };
    fill_card(kind, &pkg, None, card, true, false, &ev)
}

/// Wait for a card to turn up in a card reader: a volume that wasn't there
/// when the wait began (the player's card, taken out of it). Nothing is
/// written to it here: the user says first whether it's the one.
fn find_reader(ev: &Sink) -> Result<sdcard::Offer, String> {
    use std::collections::HashSet;
    use std::sync::atomic::Ordering;
    ev.info("waiting for the player's card in a card reader");
    let vols = |(ready, idle): (Vec<sdcard::Reader>, Vec<String>)| -> HashSet<String> { ready.iter().map(|r| r.card.volume.clone()).chain(idle).collect() };
    // what was there before; a volume that goes away is new when it's back
    let mut before = vols(sdcard::readers());
    let mut unmounted: HashMap<String, Instant> = HashMap::new();
    let mut tried: HashSet<String> = HashSet::new();
    let t0 = Instant::now();
    loop {
        if CANCEL.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let (ready, idle) = sdcard::readers();
        if let Some(r) = ready.iter().find(|r| !before.contains(&r.card.volume)) {
            let record = std::fs::read_to_string(r.card.mount.join(RECORD)).ok().map(|t| {
                let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").trim().to_string();
                ["target", "version", "flavour"].map(get).iter().filter(|v| !v.is_empty()).cloned().collect::<Vec<_>>().join(" ")
            });
            ev.ok(format!("a card turned up: {} at {}", r.label, r.card.mount.display()));
            return Ok(sdcard::Offer { mount: r.card.mount.clone(), label: r.label.clone(), size: r.size, fs: r.card.fs.clone(), record });
        }
        // a new volume the desktop doesn't mount: mount it, once
        for v in idle.iter().filter(|v| !before.contains(*v)) {
            let since = *unmounted.entry(v.clone()).or_insert_with(Instant::now);
            if since.elapsed() > sdcard::automount() && tried.insert(v.clone()) {
                if let Err(e) = sdcard::mount(v) {
                    ev.dim(format!("mounting {v}: {e}"));
                }
            }
        }
        let now = vols((ready, idle));
        before.retain(|v| now.contains(v));
        unmounted.retain(|v, _| now.contains(v));
        tried.retain(|v| now.contains(v));
        if t0.elapsed() > Duration::from_secs(900) {
            return Err(err!(E514, "no card turned up in a card reader"));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// The card's note of the package it was last set up from (Rockbox
/// ignores it): which of a touch player's builds it has.
const RECORD: &str = ".rockbox/rockslop.txt";

/// The accessible build's voice file (pkg.rs checks that it brings one).
const VOICE: &str = ".rockbox/langs/english.voice";

/// The note's line while a sync is under way: left there, it was cut short.
const UNFINISHED: &str = "unfinished=1";

/// Marks the card's note, the rest of it as it was; whether the last sync
/// was cut short.
fn start_record(mount: &Path) -> bool {
    let p = mount.join(RECORD);
    let note = std::fs::read_to_string(&p).unwrap_or_default();
    if note.lines().any(|l| l == UNFINISHED) {
        return true;
    }
    let _ = make_dirs(&mount.join(".rockbox"));
    if let Ok(f) = std::fs::File::create(&p) {
        let _ = (&f).write_all(format!("{note}{UNFINISHED}\n").as_bytes());
        sdcard::sync_dir(&mount.join(".rockbox"));
        let _ = sdcard::sync_file(&f);
    }
    false
}

/// The other family's player a card is set up for, as its `.rockbox` says
/// (rockslop's note, or Rockbox's rockbox-info.txt). None: this family's,
/// or nothing rockslop knows.
fn foreign_card(kind: Kind, mount: &Path) -> Option<board::Board> {
    let read = |p: &str| std::fs::read_to_string(mount.join(p)).unwrap_or_default();
    let (note, info) = (read(RECORD), read(".rockbox/rockbox-info.txt"));
    let targets = note.lines().filter_map(|l| l.strip_prefix("target=")).chain(info.lines().filter_map(|l| l.strip_prefix("Target:")));
    targets.filter_map(|t| board::Board::ALL.into_iter().find(|b| b.target() == t.trim())).find(|b| b.kind() != kind)
}

fn write_record<'a>(mount: &Path, meta: impl Fn(&str) -> Option<&'a str>) -> std::io::Result<()> {
    let mut s = String::from("# rockslop: the package this card was last set up from\n");
    for k in ["target", "version", "flavour"] {
        if let Some(v) = meta(k) {
            s += &format!("{k}={v}\n");
        }
    }
    let mut f = std::fs::File::create(mount.join(RECORD))?;
    std::io::Write::write_all(&mut f, s.as_bytes())?;
    sdcard::sync_file(&f)
}

/// A switch to a build that can't use the other's theme: the package's
/// `reset=` names the config.cfg settings to drop, so Rockbox uses its
/// defaults for them. Only on a switch (the card's note names another
/// build, or none): an upgrade keeps every setting.
fn reset_settings(mount: &Path, keys: &[String], flavour: Option<&str>) -> Result<usize, String> {
    if keys.is_empty() {
        return Ok(0);
    }
    let note = std::fs::read_to_string(mount.join(RECORD)).unwrap_or_default();
    let had = note.lines().find_map(|l| l.strip_prefix("flavour="));
    if had.is_some() && had == flavour {
        return Ok(0);
    }
    drop_from_config(mount, keys)
}

/// Drop the lines that set `keys` from the card's config.cfg; the most
/// lines one file lost.
fn drop_from_config(mount: &Path, keys: &[String]) -> Result<usize, String> {
    // Rockbox writes changed settings to config.cfg.new, and the next
    // boot renames that over config.cfg: both, then
    let mut most = 0;
    for name in [".rockbox/config.cfg", ".rockbox/config.cfg.new"] {
        let p = mount.join(name);
        let Ok(cfg) = std::fs::read(&p) else { continue };
        let (kept, n) = drop_settings(&cfg, keys);
        if n > 0 {
            let mut f = std::fs::File::create(&p).map_err(|e| format!("{name}: {e}"))?;
            std::io::Write::write_all(&mut f, &kept).map_err(|e| format!("{name}: {e}"))?;
            sdcard::sync_file(&f).map_err(|e| format!("{name}: {e}"))?;
        }
        most = most.max(n);
    }
    Ok(most)
}

/// config.cfg without the lines that set `keys` (`name: value`, names
/// matched as Rockbox does, case aside); every other byte as it was.
fn drop_settings(cfg: &[u8], keys: &[String]) -> (Vec<u8>, usize) {
    let mut n = 0;
    let mut out = Vec::with_capacity(cfg.len());
    for line in cfg.split_inclusive(|&b| b == b'\n') {
        let name = line.iter().position(|&b| b == b':').map(|i| line[..i].trim_ascii());
        if name.is_some_and(|k| keys.iter().any(|x| x.as_bytes().eq_ignore_ascii_case(k))) {
            n += 1;
        } else {
            out.extend_from_slice(line);
        }
    }
    (out, n)
}

/// A folder and those above it, as create_dir_all, each new one flushed to
/// the card.
pub(super) fn make_dirs(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(up) = dir.parent() {
        make_dirs(up)?;
        std::fs::create_dir_all(dir)?;
        sdcard::sync_dir(up);
    }
    Ok(())
}

type Chunks = Box<dyn FnMut(&[u8]) -> Result<(), String>>;

/// Where one card file's bytes go. Where the card holds a file of the same
/// size, they are compared with it as they come and written only from the
/// first difference on (a rebuilt plugin differs in its first few KiB, so
/// that costs little); otherwise the file is written whole. `wrote` says
/// whether anything was written; `writing` runs as the first write starts.
///
/// The card can be pulled at any moment, so what it holds has to make sense
/// at each. Only a file of the same size is written over, which leaves its
/// clusters alone; any other goes first and is made anew (emptied, made
/// longer or shorter in place, its entry and its clusters can disagree, and
/// Linux then stops writing to the card, or the next file takes them). One
/// half written over doesn't pass for a plugin: its first bytes, which name
/// its build, are blank until the rest is on the card.
fn card_file(p: PathBuf, size: u64, wrote: Rc<Cell<bool>>, mut writing: impl FnMut() + 'static) -> Result<Chunks, String> {
    use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom};
    const HEAD: u64 = 512;
    struct Out {
        w: BufWriter<std::fs::File>,
        /// the first bytes, written last, and how many there are to hold
        head: Vec<u8>,
        hold: usize,
    }
    // at 0 the file is made, or written over whole; past 0, from there
    fn open_at(p: &Path, at: u64, size: u64) -> Result<Out, String> {
        let old = std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len());
        let over = size > 0 && old == Some(size);
        let open = || {
            if at > 0 || over {
                let mut f = std::fs::OpenOptions::new().write(true).open(p)?;
                if at == 0 {
                    f.write_all(&vec![0; size.min(HEAD) as usize])?;
                    sdcard::sync_file(&f)?;
                }
                f.seek(SeekFrom::Start(if at == 0 { size.min(HEAD) } else { at }))?;
                return Ok(f);
            }
            if old.is_some() {
                sdcard::remove(p)?;
            }
            let f = std::fs::File::create(p)?;
            // its name goes to the card before its bytes
            if let Some(parent) = p.parent() {
                sdcard::sync_dir(parent);
            }
            Ok(f)
        };
        if at == 0 {
            if let Some(parent) = p.parent() {
                make_dirs(parent).map_err(|e| full(&e).unwrap_or_else(|| err!(E520, "{}: {e}", parent.display())))?;
            }
        }
        let f = open().map_err(|e: std::io::Error| full(&e).unwrap_or_else(|| err!(E521, "{}: {e}", p.display())))?;
        let hold = if at == 0 && over { size.min(HEAD) as usize } else { 0 };
        Ok(Out { w: BufWriter::with_capacity(256 << 10, f), head: Vec::new(), hold })
    }
    enum To {
        /// the card's copy, how far it matches, a buffer for its bytes
        Compare(BufReader<std::fs::File>, u64, Vec<u8>),
        Write(Out),
    }
    let same_size = std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() == size);
    let mut to = match same_size.then(|| sdcard::open_back(&p).ok()).flatten() {
        Some(f) => To::Compare(BufReader::with_capacity(256 << 10, f), 0, Vec::new()),
        None => {
            writing();
            To::Write(open_at(&p, 0, size)?)
        }
    };
    wrote.set(matches!(to, To::Write(_)));
    let mut left = size;
    Ok(Box::new(move |chunk: &[u8]| {
        if let To::Compare(card, at, buf) = &mut to {
            buf.resize(chunk.len(), 0);
            if card.read_exact(buf).is_ok() && buf[..] == *chunk {
                *at += chunk.len() as u64;
                left = left.saturating_sub(chunk.len() as u64);
            } else {
                let at = *at;
                writing();
                wrote.set(true);
                to = To::Write(open_at(&p, at, size)?);
            }
        }
        if let To::Write(o) = &mut to {
            let write_err = |e: std::io::Error| full(&e).unwrap_or_else(|| err!(E522, "card write: {e}"));
            let sync_err = |e: std::io::Error| full(&e).unwrap_or_else(|| err!(E523, "card sync: {e}"));
            let (head, body) = chunk.split_at(chunk.len().min(o.hold - o.head.len()));
            o.head.extend_from_slice(head);
            o.w.write_all(body).map_err(write_err)?;
            left = left.saturating_sub(chunk.len() as u64);
            if left == 0 {
                o.w.flush().map_err(write_err)?;
                let f = o.w.get_mut();
                // The clusters it took, before its entry that points at
                // them (Linux flushes a file's entry first, a folder's
                // last): the other way round, a card pulled in between
                // holds a file whose clusters are free for the next one.
                if let Some(parent) = p.parent() {
                    sdcard::sync_dir(parent);
                }
                sdcard::sync_file(f).map_err(sync_err)?;
                if !o.head.is_empty() {
                    f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&o.head)).map_err(write_err)?;
                    sdcard::sync_file(f).map_err(sync_err)?;
                }
            }
        }
        Ok(())
    }))
}

/// Read the stock backup's copy back from the card. One that isn't right
/// goes, so that nothing takes it for good; its checksum file stays if the
/// copy can't be removed, and says what it is.
pub(super) fn stock_read_back(mount: &Path, rel: &str, img: &[u8], ev: &Sink) {
    let p = mount.join(rel);
    if sdcard::read_back(&p).is_ok_and(|d| d == img) {
        ev.send(Event::ReadBack(rel.to_string(), img.len() as u64));
        ev.ok(format!("stock firmware copied to the card: {rel}"));
        return;
    }
    drop_copy(&p);
    ev.warn("the stock firmware did not read back correctly from the card");
}

/// Remove a copy just written, then its checksum file.
fn drop_copy(p: &Path) {
    if sdcard::remove(p).is_ok() || !p.exists() {
        let _ = sdcard::remove(&backup::sidecar(p));
    }
}

/// Write a copy of the stock backup to the card (`.rockbox/<its name>`,
/// with its checksum file), where another computer can find it: the path
/// and image to read back, or None when it is there already. Errors are
/// plain reasons: a failure here only warns.
pub(super) fn stock_to_card(card: &sdcard::Card, b: &Backup, ev: &Sink) -> Result<Option<(String, Vec<u8>)>, String> {
    let name = b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let rel = format!(".rockbox/{name}");
    let (dst, dst_sum) = (card.mount.join(&rel), backup::sidecar(&card.mount.join(&rel)));
    let (img, sure) = backup::load_sure(b.kind, &b.path)?;
    if !sure {
        return Err(backup::no_sum(&b.path));
    }
    // a listed firmware is sure whatever its checksum says of the sectors
    // outside it (settings, calibration): what is damaged there gets no
    // new checksum, and takes no sound copy's place
    match backup::sums(&b.path, &img) {
        Some(false) => return Err(backup::mismatch(&b.path)),
        None if std::fs::read(&dst).is_ok_and(|d| backup::sums(&dst, &d) == Some(true)) => {
            ev.dim(format!("stock firmware already on the card: {rel}"));
            return Ok(None);
        }
        _ => {}
    }
    let sum = backup::sum_line(&name, &img).into_bytes();
    if std::fs::read(&dst_sum).is_ok_and(|s| s == sum) && std::fs::read(&dst).is_ok_and(|d| d == img) {
        ev.dim(format!("stock firmware already on the card: {rel}"));
        return Ok(None);
    }
    if let Some(free) = sdcard::free_space(card).filter(|&f| f < img.len() as u64 + (64 << 10)) {
        ev.warn(format!("no room on the card for the stock firmware ({} KiB free)", free >> 10));
        return Ok(None);
    }
    ev.send(Event::File(rel.clone(), img.len() as u64));
    // (an old checksum there goes first: a copy cut short has none)
    let _ = std::fs::remove_file(&dst_sum);
    let write = |p: &Path, data: &[u8]| std::fs::File::create(p).and_then(|mut f| f.write_all(data).and_then(|_| sdcard::sync_file(&f)));
    if let Err(e) = write(&dst, &img).and_then(|_| write(&dst_sum, &sum)) {
        drop_copy(&dst);
        return Err(e.to_string());
    }
    Ok(Some((rel, img)))
}

/// What the package takes on the card, and what the card gives back as
/// the sync goes: the package's files already there (written over in
/// place) and the files removed first (`gone`). Whole clusters each, and
/// one for each folder still to make: 1800 files on 32 KiB clusters take
/// half again their bytes.
fn room<'a>(mount: &Path, files: impl Iterator<Item = (&'a str, u64)>, dirs: &[String], gone: &[&Path], sp: &sdcard::Space) -> (u64, u64) {
    let on_card = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file()).map_or(0, |m| sp.alloc(m.len()));
    let (mut need, mut old) = (0, 0);
    for (rel, size) in files {
        need += sp.alloc(size);
        old += on_card(&mount.join(rel));
    }
    need += dirs.iter().filter(|d| !mount.join(d).is_dir()).count() as u64 * sp.cluster;
    old += gone.iter().map(|p| on_card(p)).sum::<u64>();
    (need, old)
}

/// E524: the card filled up during the sync. Not a card fault.
fn full(e: &std::io::Error) -> Option<String> {
    (e.kind() == std::io::ErrorKind::StorageFull).then(|| err!(E524, "the card is full: free some space on it, or format it"))
}

/// E541: files read back from the card as other than what was written,
/// and how many (what to do is the front ends' card-fault warning).
fn misread(bad: &[&str], of: usize, first: &str) -> String {
    let what = match bad.len() {
        1 => format!("{first} did not read back correctly from the card"),
        n => format!("{n} of {of} files did not read back correctly from the card (the first: {first})"),
    };
    err!(E541, "{what}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_flash_layout_is_refused() {
        let boot = |at: u32| [&b"HLKJ"[..], &[0; 28], &at.to_le_bytes()].concat();
        let (ours, theirs) = (boot(yp3::TABLE), boot(0x11000));
        assert_eq!(same_layout(Kind::Yp3, &ours, None), Ok(()));
        assert_eq!(same_layout(Kind::Yp3, &theirs, Some(&theirs)), Ok(()), "its own stock goes back");
        assert!(same_layout(Kind::Yp3, &theirs, None).unwrap_err().starts_with("E304"));
        assert!(same_layout(Kind::Yp3, &theirs, Some(&ours)).unwrap_err().starts_with("E304"));
        assert!(same_layout(Kind::Yp3, &ours, Some(&theirs)).unwrap_err().starts_with("E304"));
        assert_eq!(same_layout(Kind::Ts17, &theirs, None), Ok(()));
        // its words are a key to translate by
        let e = same_layout(Kind::Yp3, &theirs, None).unwrap_err();
        let back = same_layout(Kind::Yp3, &theirs, Some(&ours)).unwrap_err();
        assert!(e.ends_with(TRIAGE_IT) && e.starts_with(&back) && e.len() > back.len());
        for e in [e, back] {
            let key = e["E304: ".len()..].replace("0x011000", "0x{0}");
            assert!(include_str!("../../assets/lang/strings.txt").lines().any(|l| l == key), "{key}");
        }
    }

    /// The dev tools' locks: alone on the family without a port; with one,
    /// that port alone, beside others on theirs, and never beside a tool
    /// that takes the family.
    #[cfg(unix)]
    #[test]
    fn locks_with_the_dev_tools() {
        use std::os::unix::io::AsRawFd;
        let family = std::env::temp_dir().join(format!("rockslop-test-family-{}.lock", std::process::id()));
        std::fs::write(&family, b"").unwrap();
        let family = family.to_str().unwrap();
        let (a, b) = (format!("test-a{}", std::process::id()), format!("test-b{}", std::process::id()));
        let file = |p: &str| format!("/tmp/auto-rockbox-usb-{p}.lock");
        let held = |r: Result<DevLock, String>, by: &str| r.err().is_some_and(|e| e.starts_with("E205") && e.contains(by));
        let flock = |p: &str, how| {
            let f = std::fs::File::open(p).unwrap();
            (unsafe { libc::flock(f.as_raw_fd(), how | libc::LOCK_NB) } == 0).then_some(f)
        };
        // auto-rockbox on another port
        let arb = flock(family, libc::LOCK_SH).unwrap();
        assert!(held(lock_in(family, None), family), "no port named: the family is in use");
        let job = lock_in(family, Some(&a)).ok().expect("beside it, on its own port");
        assert!(flock(&file(&a), libc::LOCK_EX).is_none(), "its port is its own for the whole job");
        drop(arb);
        assert!(flock(family, libc::LOCK_EX).is_none(), "a tool that takes the family waits for it");
        drop(job);
        // that tool first; then the port in use
        let all = flock(family, libc::LOCK_EX).expect("let go");
        assert!(held(lock_in(family, Some(&a)), family));
        drop(all);
        std::fs::write(file(&b), b"").unwrap();
        let other = flock(&file(&b), libc::LOCK_EX).unwrap();
        assert!(held(lock_in(family, Some(&b)), &file(&b)));
        drop(other);
        assert!(lock_in(family, Some(&b)).is_ok() && lock_in(family, None).is_ok());
        for f in [file(&a), file(&b), family.to_string()] {
            std::fs::remove_file(f).unwrap();
        }
    }

    /// E541 says how much of the card was bad, and what to do about it.
    #[test]
    fn misread_counts() {
        assert_eq!(misread(&["a"], 10, "a"), "E541: a did not read back correctly from the card");
        let many = misread(&["a", "b", "c"], 10, "a");
        assert_eq!(many, "E541: 3 of 10 files did not read back correctly from the card (the first: a)");
        assert!(sdcard::card_fault(&many) && sdcard::card_fault("E522: card write: Input/output error"));
        assert!(!sdcard::card_fault("E510: the card needs 9 MiB free; it has 1 MiB") && !sdcard::card_fault("E219: two"));
    }

    /// A card that fills up mid-sync says so (E524), not that it may be
    /// fake: /dev/full answers every write with ENOSPC, as a full card does.
    #[cfg(target_os = "linux")]
    #[test]
    fn full_card_says_full() {
        let mut sink = card_file(PathBuf::from("/dev/full"), 4, Rc::new(Cell::new(false)), || {}).unwrap();
        let e = sink(b"abcd").unwrap_err();
        assert!(e.starts_with("E524: the card is full"), "{e}");
        assert!(!sdcard::card_fault(&e));
    }

    /// The space check counts whole clusters, a cluster for each folder
    /// still to make, and gives back what the sync writes over or removes.
    #[test]
    fn room_counts_clusters() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-room-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".rockbox/rocks")).unwrap();
        std::fs::write(dir.join(".rockbox/a.bmp"), vec![0u8; 40000]).unwrap();
        std::fs::write(dir.join(".rockbox/rocks/old.rock"), b"stale").unwrap();
        let sp = sdcard::Space { free: 0, total: 0, cluster: 32 << 10 };
        assert_eq!((sp.alloc(0), sp.alloc(1), sp.alloc(32 << 10), sp.alloc((32 << 10) + 1)), (0, 32 << 10, 32 << 10, 64 << 10));
        let files = [(".rockbox/a.bmp", 40000), (".rockbox/b.txt", 1)];
        let dirs = [".rockbox".to_string(), ".rockbox/rocks".to_string(), ".rockbox/codecs".to_string()];
        let gone = [dir.join(".rockbox/rocks/old.rock")];
        let gone: Vec<&Path> = gone.iter().map(|p| p.as_path()).collect();
        // a.bmp 64 KiB, b.txt 32 KiB, codecs/ 32 KiB; a.bmp and old.rock back
        assert_eq!(room(&dir, files.into_iter(), &dirs, &gone, &sp), (128 << 10, 96 << 10));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// E219's count: two players alike in download mode (one id, one
    /// serial) are two, and so are two running Rockbox; one is one.
    #[test]
    fn players_alike_are_counted() {
        let rom = usb::Attached { vid: yp3::VID, pid: yp3::PID_ROM, ok: true, serial: Some("20201111000001".into()) };
        let (_, _, _, rb) = ident(Kind::Yp3);
        let rockbox = usb::Attached { vid: ROCKBOX_VID, pid: rb[0], ok: true, serial: None };
        assert_eq!(players(&[rom.clone()], Kind::Yp3), 1);
        assert_eq!(players(&[rom.clone(), rom.clone()], Kind::Yp3), 2);
        assert_eq!(players(&[rockbox.clone(), rockbox.clone()], Kind::Yp3), 2);
        assert_eq!(players(&[rom.clone(), rockbox], Kind::Yp3), 2);
        assert_eq!(players(&[rom.clone(), rom], Kind::Ts17), 0);
        // the YP4's, M7's and D30's Rockbox are the YP4 family's, not the YP3's
        let yp4 = usb::Attached { vid: ROCKBOX_VID, pid: 0x0004, ok: true, serial: None };
        let m7 = usb::Attached { vid: ROCKBOX_VID, pid: 0x0005, ok: true, serial: None };
        let yp3 = usb::Attached { vid: ROCKBOX_VID, pid: 0x0001, ok: true, serial: None };
        assert_eq!(players(&[yp3.clone(), yp4.clone(), m7.clone()], Kind::Yp3), 1);
        assert_eq!(players(&[yp3, yp4.clone(), m7.clone()], Kind::Yp4), 2);
        let d30 = usb::Attached { vid: ROCKBOX_VID, pid: 0x0006, ok: true, serial: None };
        let seen = seen_in(&[yp4, m7, d30]);
        assert!(seen.iter().all(|s| s.kind == Kind::Yp4 && s.mode == Mode::Rockbox));
        assert_eq!(seen.iter().map(|s| s.board).collect::<Vec<_>>(), [Some(board::Board::Yp4), Some(board::Board::M7), Some(board::Board::D30)]);
    }

    /// One rule for the CELL line and for refusing: 3.3 V or more passes,
    /// below fails, and no reading at all passes (nothing says it's low).
    #[test]
    fn the_cell_passes_from_3_3_v_or_without_a_reading() {
        assert!(!cell_ok(Some(2800)));
        assert!(!cell_ok(Some(3299)));
        assert!(cell_ok(Some(3300)));
        assert!(cell_ok(Some(4100)));
        assert!(cell_ok(None));
    }

    /// FLASH ANYWAY past another partition table: only while every write
    /// lies inside the player's own FIRM (rockslop#12's table: FIRM at
    /// 0xE000, 0x178418 long).
    #[test]
    fn writes_inside_the_players_firm() {
        let mut cur = vec![0xffu8; 0x200000];
        let table = "03000000030000000000000000000000\
                     4649524d00e000001884170014520000\
                     544f4e45007018003820000077910000\
                     5053504d00c01f000040000000000000";
        let t: Vec<u8> = (0..table.len()).step_by(2).map(|i| u8::from_str_radix(&table[i..i + 2], 16).unwrap()).collect();
        cur[0xd000..0xd000 + t.len()].copy_from_slice(&t);
        let seg = |offset: u32, n: usize| (crate::pkg::Seg { offset, size: n as u32, sha256: [0; 32] }, vec![0u8; n]);
        assert_eq!(inside_firm(Kind::Yp3, &cur, &[seg(0xe000, 0x142000)]), Ok("FIRM 0x00e000..0x186418".into()));
        let past = inside_firm(Kind::Yp3, &cur, &[seg(0xe000, 0x180000)]).unwrap_err();
        assert!(past.starts_with("E302") && past.contains("0x00e000..0x18e000"), "{past}");
        assert!(inside_firm(Kind::Yp3, &cur, &[seg(0xd000, 0x1000)]).is_err(), "below FIRM");
        cur[0xd010..0xd014].copy_from_slice(b"NOPE");
        assert!(inside_firm(Kind::Yp3, &cur, &[seg(0xe000, 0x1000)]).unwrap_err().contains("can't tell"));
        assert!(inside_firm(Kind::Ts17, &cur, &[seg(0x14000, 0x1000)]).is_err(), "only the SL6801's table is read");
        assert!(table_pin(Kind::Yp3, 0xd000) && !table_pin(Kind::Yp3, 0) && !table_pin(Kind::Ts17, 0xd000));
    }

    /// The M7's card, which a TS17 flash took for its own: its note and
    /// rockbox-info.txt say whose it is.
    #[test]
    fn another_familys_card() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-foreign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".rockbox")).unwrap();
        assert_eq!(foreign_card(Kind::Ts17, &dir), None, "a card with nothing on it");
        let info = dir.join(".rockbox/rockbox-info.txt");
        std::fs::write(&info, "Target: m7\nTarget id: 112\nVersion: 1df135c\n").unwrap();
        assert_eq!(foreign_card(Kind::Ts17, &dir), Some(board::Board::M7));
        assert_eq!(foreign_card(Kind::Yp4, &dir), None);
        std::fs::write(&info, "Target: ipodvideo\n").unwrap();
        assert_eq!(foreign_card(Kind::Ts17, &dir), None, "a target rockslop doesn't know");
        std::fs::remove_file(&info).unwrap();
        // rockslop's own note: the YP3 family's, both its targets
        write_record(&dir, |k| (k == "target").then_some("yp3")).unwrap();
        assert_eq!(foreign_card(Kind::Yp3, &dir), None);
        assert_eq!(foreign_card(Kind::Yp4, &dir), Some(board::Board::Yp3));
        write_record(&dir, |k| (k == "target").then_some("yp3t28m")).unwrap();
        assert_eq!(foreign_card(Kind::Yp3, &dir), None);
        assert_eq!(foreign_card(Kind::Ts17, &dir), Some(board::Board::Yp3T28m));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn settings_reset() {
        let cfg = b"# .cfg file created by rockbox\r\nwps: /.rockbox/wps/Liquid Rock.wps\r\nvolume: -20\r\nUI Viewport : -\r\n# wps: kept, a comment\r\nicon tint: on\nlang: /.rockbox/langs/deutsch.lng";
        let keys: Vec<String> = ["wps", "ui viewport", "icon tint"].map(String::from).to_vec();
        let (kept, n) = drop_settings(cfg, &keys);
        assert_eq!(n, 3);
        assert_eq!(kept, b"# .cfg file created by rockbox\r\nvolume: -20\r\n# wps: kept, a comment\r\nlang: /.rockbox/langs/deutsch.lng");
        assert_eq!(drop_settings(cfg, &[]).0, cfg);
    }

    /// A card switching builds and back, then upgraded: the theme settings
    /// go only when it switches to the build that can't use them.
    #[test]
    fn settings_reset_on_switch_only() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-switch-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".rockbox")).unwrap();
        let cfg = dir.join(".rockbox/config.cfg");
        let themed = "wps: /.rockbox/wps/Rock You.wps\nvolume: -20\n";
        let keys = vec!["wps".to_string()];
        let set_up = |f: Option<&'static str>| write_record(&dir, move |k| if k == "flavour" { f } else { Some("x") }).unwrap();
        std::fs::write(&cfg, themed).unwrap();
        // no note (a card from before): reset
        assert_eq!(reset_settings(&dir, &keys, Some("accessible")).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "volume: -20\n");
        set_up(Some("accessible"));
        // accessible again (an upgrade): kept
        std::fs::write(&cfg, themed).unwrap();
        assert_eq!(reset_settings(&dir, &keys, Some("accessible")).unwrap(), 0);
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), themed);
        // one without a list: kept
        assert_eq!(reset_settings(&dir, &[], Some("other")).unwrap(), 0);
        set_up(Some("other"));
        // and back to accessible: reset
        assert_eq!(reset_settings(&dir, &keys, Some("accessible")).unwrap(), 1);
        // a setting changed since boot: Rockbox's config.cfg.new, which
        // the next boot renames over config.cfg, is reset as well
        set_up(Some("other"));
        let new = dir.join(".rockbox/config.cfg.new");
        std::fs::write(&cfg, themed).unwrap();
        std::fs::write(&new, "wps: /.rockbox/wps/Rock You.wps\nvolume: -12\n").unwrap();
        assert_eq!(reset_settings(&dir, &keys, Some("accessible")).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "volume: -12\n");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "volume: -20\n");
        // no config.cfg at all (a fresh card): nothing to do
        std::fs::remove_file(&cfg).unwrap();
        std::fs::remove_file(&new).unwrap();
        assert_eq!(reset_settings(&dir, &keys, Some("accessible")).unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A package from when the touch players had two builds still installs,
    /// theme reset included: its MANIFEST's `flavour=` is only a word now.
    #[test]
    fn a_package_that_names_an_old_flavour() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-flavour-{}", std::process::id()));
        let mount = dir.join("card");
        std::fs::create_dir_all(mount.join(".rockbox")).unwrap();
        let ev = Sink(std::sync::mpsc::channel().0);
        let cfg = mount.join(".rockbox/config.cfg");
        for (lines, left) in [("flavour=enhanced\n", "wps: x\nvolume: -20\n"), ("flavour=vanilla\nreset=wps\n", "volume: -20\n"), ("", "wps: x\nvolume: -20\n")] {
            std::fs::write(&cfg, "wps: x\nvolume: -20\n").unwrap();
            let path = dir.join("p.tar.xz");
            let files: [(&str, &[u8]); 2] = [("flash/0x00015000.bin", b"core"), ("card/.rockbox/a.txt", b"a")];
            std::fs::write(&path, crate::pkg::tests::package_of(&format!("format=2\ntarget=ts28\nversion=x\n{lines}"), &files)).unwrap();
            let pkg = card_package(Kind::Ts17, &path, &ev).unwrap();
            let card = sdcard::Card { mount: mount.clone(), volume: String::new(), disk: String::new(), fs: "vfat".into() };
            fill_card(Kind::Ts17, &pkg, None, card, true, false, &ev).unwrap();
            assert_eq!(std::fs::read_to_string(&cfg).unwrap(), left, "{lines:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Feeds `chunks` to a card file at `p` the way a sync does; says
    /// whether it wrote and how often `writing` ran.
    fn feed(p: &Path, chunks: &[&[u8]]) -> (bool, usize) {
        let wrote = Rc::new(Cell::new(false));
        let starts = Rc::new(Cell::new(0));
        let s = starts.clone();
        let size = chunks.iter().map(|c| c.len() as u64).sum();
        let mut sink = card_file(p.to_path_buf(), size, wrote.clone(), move || s.set(s.get() + 1)).unwrap();
        for c in chunks {
            sink(c).unwrap();
        }
        drop(sink);
        (wrote.get(), starts.get())
    }

    #[test]
    fn a_card_file_is_written_only_from_where_it_differs() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-cardfile-{}", std::process::id()));
        let p = dir.join(".rockbox/rocks/x.rock");
        let chunks: [&[u8]; 3] = [b"abcd", b"efgh", b"ij"];
        // missing, directory and all: made
        assert_eq!(feed(&p, &chunks), (true, 1));
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghij");
        // as the package has it: left alone
        assert_eq!(feed(&p, &chunks), (false, 0));
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghij");
        // the same size, different in the second chunk: written from there
        std::fs::write(&p, b"abcdeXghij").unwrap();
        assert_eq!(feed(&p, &chunks), (true, 1));
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghij");
        // different only in the last byte
        std::fs::write(&p, b"abcdefghiJ").unwrap();
        assert_eq!(feed(&p, &chunks), (true, 1));
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghij");
        // longer or shorter: written afresh
        std::fs::write(&p, b"abcdefghijkl").unwrap();
        assert_eq!(feed(&p, &chunks), (true, 1));
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghij");
        std::fs::write(&p, b"abcd").unwrap();
        assert_eq!(feed(&p, &chunks), (true, 1));
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghij");
        // past the bytes held back, in chunks that straddle them; over a
        // longer file, a shorter one, one of the same size, an empty one
        let long: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8 + 1).collect();
        let parts: Vec<&[u8]> = [&long[..300], &long[300..900], &long[900..]].to_vec();
        for old in [3000, 700, 2000, 40, 0] {
            std::fs::write(&p, vec![7u8; old]).unwrap();
            assert_eq!(feed(&p, &parts), (true, 1));
            assert!(std::fs::read(&p).unwrap() == long, "over {old} bytes");
        }
        // cut short, it is no plugin of either build: its head is blank
        std::fs::write(&p, vec![7u8; 2000]).unwrap();
        let mut sink = card_file(p.clone(), 2000, Rc::new(Cell::new(false)), || {}).unwrap();
        sink(parts[0]).unwrap();
        sink(parts[1]).unwrap();
        drop(sink);
        assert_eq!(std::fs::read(&p).unwrap()[..512], [0u8; 512]);
        assert_eq!(feed(&p, &parts), (true, 1));
        assert!(std::fs::read(&p).unwrap() == long);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A sync of only the card knows the package's files: it counts the room
    /// they take, and only plugins the package lacks go.
    #[test]
    fn a_card_only_sync_knows_its_files() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-cardonly-{}", std::process::id()));
        let (path, mount) = (dir.join("p.tar.xz"), dir.join("card"));
        std::fs::create_dir_all(mount.join(".rockbox/rocks")).unwrap();
        std::fs::write(mount.join(".rockbox/rocks/kept.rock"), b"plugin").unwrap();
        std::fs::write(mount.join(".rockbox/rocks/old.rock"), b"stale").unwrap();
        let listed = |rel: &str| std::fs::write(mount.join(leftovers::LIST), format!("{}  {rel}\n", crate::pkg::hex(&sha256(b"stale")))).unwrap();
        listed(".rockbox/rocks/old.rock");
        let files: [(&str, &[u8]); 3] =
            [("flash/0x0000e000.bin", b"core"), ("card/.rockbox/rocks/kept.rock", b"plugin"), ("card/.rockbox/fallback.fnt", b"font")];
        std::fs::write(&path, crate::pkg::tests::package_of("format=2\ntarget=yp3\nboards=yp3\nversion=x\n", &files)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ev = Sink(tx);
        let pkg = card_package(Kind::Yp3, &path, &ev).unwrap();
        assert_eq!((pkg.files.len(), pkg.card_bytes()), (2, 10));
        // no volume or disk: nothing for eject to act on
        let card = |fs: &str| sdcard::Card { mount: mount.clone(), volume: String::new(), disk: String::new(), fs: fs.into() };
        // Rockbox can't read exFAT: refused with the card as it was
        let e = fill_card(Kind::Yp3, &pkg, None, card("exfat"), true, false, &ev).unwrap_err();
        assert!(e.starts_with("E511"), "{e}");
        assert!(mount.join(".rockbox/rocks/old.rock").exists() && !mount.join(RECORD).exists());
        assert_eq!(fill_card(Kind::Yp3, &pkg, None, card("vfat"), true, false, &ev).unwrap(), (2, 10, 0));
        let same: Vec<String> = rx.try_iter().filter_map(|e| if let Event::Unchanged(f, _) = e { Some(f) } else { None }).collect();
        assert_eq!(same, [".rockbox/rocks/kept.rock"]);
        assert!(!mount.join(".rockbox/rocks/old.rock").exists());
        assert_eq!(std::fs::read(mount.join(".rockbox/fallback.fnt")).unwrap(), b"font");
        // one that can't be removed is told
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let held = mount.join(".rockbox/rocks/held");
            std::fs::create_dir_all(&held).unwrap();
            std::fs::write(held.join("old.rock"), b"stale").unwrap();
            listed(".rockbox/rocks/held/old.rock");
            let mode = |m| std::fs::set_permissions(&held, std::fs::Permissions::from_mode(m)).unwrap();
            mode(0o555);
            let r = fill_card(Kind::Yp3, &pkg, None, card("vfat"), true, false, &ev);
            mode(0o755);
            assert!(r.is_ok(), "{r:?}");
            let told = rx.try_iter().any(|e| matches!(e, Event::Log(super::super::Lvl::Warn, s) if s.starts_with("could not remove .rockbox/rocks/held/old.rock")));
            assert!(told || !held.join("old.rock").exists(), "said, or (as root) gone");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Unplugged partway: E542, that says to run it again, and no advice to
    /// format the card.
    #[test]
    fn an_unplugged_card_says_run_it_again() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-gone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, ev) = (dir.join("p.tar.xz"), Sink(std::sync::mpsc::channel().0));
        let files: [(&str, &[u8]); 2] = [("flash/0x0000e000.bin", b"core"), ("card/.rockbox/a.txt", b"a")];
        std::fs::write(&path, crate::pkg::tests::package_of("format=2\ntarget=yp3\nboards=yp3\nversion=x\n", &files)).unwrap();
        // a mount that isn't there, under a file: nothing can be made in it
        let card = sdcard::Card { mount: path.join("card"), volume: String::new(), disk: String::new(), fs: "vfat".into() };
        let e = fill_card(Kind::Yp3, &card_package(Kind::Yp3, &path, &ev).unwrap(), None, card, true, false, &ev).unwrap_err();
        assert!(e.starts_with("E542") && !sdcard::card_fault(&e), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A sync cut short can leave a file that looks right and shares its
    /// clusters with one still to be written (a hard link here): the next
    /// sync reads every file back, and says so.
    #[test]
    fn after_a_cut_every_file_is_read_back() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-cut-{}", std::process::id()));
        let (path, mount) = (dir.join("p.tar.xz"), dir.join("card"));
        let rocks = mount.join(".rockbox/rocks");
        std::fs::create_dir_all(&rocks).unwrap();
        let files: [(&str, &[u8]); 3] =
            [("flash/0x0000e000.bin", b"core"), ("card/.rockbox/rocks/a.rock", b"plugin a"), ("card/.rockbox/rocks/b.rock", b"plugin b")];
        std::fs::write(&path, crate::pkg::tests::package_of("format=2\ntarget=yp3\nboards=yp3\nversion=2\n", &files)).unwrap();
        let ev = Sink(std::sync::mpsc::channel().0);
        let pkg = card_package(Kind::Yp3, &path, &ev).unwrap();
        // no volume or disk: nothing for eject to act on
        let card = || sdcard::Card { mount: mount.clone(), volume: String::new(), disk: String::new(), fs: "vfat".into() };
        let sync = || fill_card(Kind::Yp3, &pkg, None, card(), true, false, &ev);
        let note = || std::fs::read_to_string(mount.join(RECORD)).unwrap();
        std::fs::write(mount.join(RECORD), "target=yp3\nversion=1\nflavour=x\n").unwrap();
        assert!(!start_record(&mount), "nothing was cut short before this one");
        assert_eq!(note(), "target=yp3\nversion=1\nflavour=x\nunfinished=1\n", "what the card had is still known");
        std::fs::write(rocks.join("a.rock"), b"plugin a").unwrap();
        std::fs::hard_link(rocks.join("a.rock"), rocks.join("b.rock")).unwrap();
        let e = sync().unwrap_err();
        assert!(e.starts_with("E541") && sdcard::card_fault(&e), "{e}");
        assert!(note().contains(UNFINISHED), "not done yet");
        // each its own again: repaired, and the note is the new package's
        std::fs::remove_file(rocks.join("b.rock")).unwrap();
        assert_eq!(sync().unwrap(), (2, 16, 0));
        assert!(note().ends_with("\ntarget=yp3\nversion=2\n"), "{}", note());
        for (n, d) in &files[1..] {
            assert_eq!(std::fs::read(mount.join(&n[5..])).unwrap(), *d);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Back from the accessible build, its voice file goes; one the user put
    /// there, on any other build, stays.
    #[test]
    fn the_accessible_voice_goes_with_its_build() {
        let dir = std::env::temp_dir().join(format!("rockslop-test-voice-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("card/.rockbox/langs")).unwrap();
        let (mount, voice) = (dir.join("card"), dir.join("card").join(VOICE));
        let ev = Sink(std::sync::mpsc::channel().0);
        let install = |flavour: &str| {
            let name = format!("card/{VOICE}");
            let mut files: Vec<(&str, &[u8])> = vec![("flash/0x0000e000.bin", b"core"), ("card/.rockbox/a.txt", b"a")];
            if flavour.contains("accessible") {
                files.push((&name, b"voice"));
            }
            let path = dir.join("p.tar.xz");
            std::fs::write(&path, crate::pkg::tests::package_of(&format!("format=2\ntarget=yp3\nboards=yp3\nversion=x\n{flavour}"), &files)).unwrap();
            let card = sdcard::Card { mount: mount.clone(), volume: String::new(), disk: String::new(), fs: "vfat".into() };
            fill_card(Kind::Yp3, &card_package(Kind::Yp3, &path, &ev).unwrap(), None, card, true, false, &ev).unwrap();
        };
        install("");
        std::fs::write(&voice, b"mine").unwrap();
        install("");
        assert_eq!(std::fs::read(&voice).unwrap(), b"mine");
        install("flavour=accessible\n");
        assert_eq!(std::fs::read(&voice).unwrap(), b"voice");
        install("flavour=accessible\n");
        assert!(voice.exists());
        install("");
        assert!(!voice.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The player a real package is for.
    fn kind_of(p: &Path) -> Kind {
        board::Board::kind_of_target(Package::open(p).unwrap().get("target").unwrap()).unwrap()
    }

    /// Triage's look at the card detect pads on a real YP3-S or YP3-A in
    /// download mode, and that the GPIO's registers are as they were after
    /// it. Nothing is written to flash or card.
    /// `ROCKSLOP_USB_PORT=5-3.3 cargo test --release --lib a_real_card_detect -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_real_card_detect() {
        let port = usb::only_port().expect("ROCKSLOP_USB_PORT, the one player's");
        let _l = dev_lock(Kind::Yp3).unwrap();
        let mut y = Yp3::open().unwrap();
        // (the banks' levels, at 0x10 of each, are inputs: they may move)
        let regs = |y: &mut Yp3| -> Vec<(u32, u32)> { (0x4008_1000..0x4008_1100).step_by(4).filter(|a| a % 0x40 != 0x10).map(|a| (a, y.read32(a).unwrap())).collect() };
        let was = regs(&mut y);
        let of = |at: u32| was.iter().find(|r| r.0 == at).unwrap().1;
        println!("{port}: GPIO1.6 function {:x}, direction {}; GPIO3.12 function {:x}, direction {}", of(0x4008_1040) >> 24 & 0xf, of(0x4008_1054) >> 12 & 3, of(0x4008_10c4) >> 16 & 0xf, of(0x4008_10d4) >> 24 & 3);
        let r = sl6801_triage::card_detect(&mut y);
        let now = regs(&mut y);
        println!("{}", sl6801_triage::card_detect_says(r.unwrap()));
        let differ: Vec<_> = was.iter().zip(&now).filter(|(a, b)| a != b).collect();
        println!("{} registers compared, differing: {differ:x?}", was.len());
        assert!(differ.is_empty());
    }

    /// Two real packages' card files, on a folder: the old one's on an empty
    /// card, the new one's over them, and the new one's again.
    /// With ROCKSLOP_CARD_NOLIST, as if an older rockslop had filled the card.
    /// `ROCKSLOP_CARD=OLD.tar.xz,NEW.tar.xz cargo test --release --lib real_packages_fill -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_packages_fill_a_card() {
        let var = std::env::var("ROCKSLOP_CARD").expect("ROCKSLOP_CARD=OLD.tar.xz,NEW.tar.xz");
        let [old, new] = var.split(',').map(|p| card_package(kind_of(Path::new(p)), Path::new(p), &Sink(std::sync::mpsc::channel().0)).unwrap()).collect::<Vec<_>>().try_into().ok().unwrap();
        // (named as the bench's: it clears away what a killed run leaves)
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("target/bench-scratch/card-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut left = 0;
        for (name, pkg) in [("old", &old), ("new", &new), ("new again", &new)] {
            // no volume or disk: nothing for eject to act on
            let card = sdcard::Card { mount: dir.clone(), volume: String::new(), disk: String::new(), fs: "vfat".into() };
            let sp = sdcard::Space { free: 0, total: 0, cluster: 32 << 10 };
            let (need, had) = room(&dir, pkg.files.iter().map(|f| (f.path.as_str(), f.size)), &pkg.dirs, &[], &sp);
            assert!(need >= pkg.card_bytes());
            let (tx, rx) = std::sync::mpsc::channel();
            let (files, bytes, _) = fill_card(kind_of(&pkg.path), pkg, None, card, true, false, &Sink(tx)).unwrap();
            assert_eq!((files, bytes), (pkg.files.len(), pkg.card_bytes()));
            let same = rx.try_iter().filter(|e| matches!(e, Event::Unchanged(..))).count();
            pkg.for_each_card_file(
                |_, _| Ok(Box::new(|_: &[u8]| Ok(())) as Chunks),
                |rel, sum| {
                    assert!(sha256(&std::fs::read(dir.join(rel)).unwrap()) == sum, "{rel}");
                    Ok(())
                },
            )
            .unwrap();
            // a card from before rockslop kept a list: the public table knows
            if name == "old" && std::env::var_os("ROCKSLOP_CARD_NOLIST").is_some() {
                std::fs::remove_file(dir.join(leftovers::LIST)).unwrap();
            }
            println!("{name}: {files} files, {bytes} bytes, {same} already there; on 32 KiB clusters {} KiB, {} KiB of it given back", need >> 10, had >> 10);
            left = files - same;
        }
        assert_eq!(left, 0, "a second sync writes nothing");
        // (the old one's files that are still there: none is anyone's)
        for f in old.files.iter().filter(|f| !new.files.iter().any(|n| n.path.eq_ignore_ascii_case(&f.path))) {
            println!("only in the old one: {} ({} bytes), {}", f.path, f.size, if dir.join(&f.path).exists() { "STAYS" } else { "removed" });
        }
        for f in new.files.iter().filter(|f| !old.files.iter().any(|o| o.path == f.path)) {
            println!("only in the new one: {} ({} bytes)", f.path, f.size);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// One real package's card step on a mounted card (a FAT32 image in a VM,
    /// say, that can lose its power): `ROCKSLOP_CARD_AT=MOUNT,PACKAGE.tar.xz`.
    /// Says each file as its writing starts, then how the step ended.
    #[test]
    #[ignore]
    fn real_package_onto_a_card() {
        let var = std::env::var("ROCKSLOP_CARD_AT").expect("ROCKSLOP_CARD_AT=MOUNT,PACKAGE.tar.xz");
        let (mount, package) = var.split_once(',').unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let said = std::thread::spawn(move || {
            for e in rx {
                match e {
                    Event::File(f, _) => println!("WRITING {f}"),
                    Event::Log(_, s) => println!("LOG {s}"),
                    _ => {}
                }
            }
        });
        let r = {
            let ev = Sink(tx);
            let kind = kind_of(Path::new(package));
            let pkg = card_package(kind, Path::new(package), &ev).unwrap();
            // no volume or disk: nothing for eject to act on
            let card = sdcard::Card { mount: mount.into(), volume: String::new(), disk: String::new(), fs: "vfat".into() };
            fill_card(kind, &pkg, None, card, true, false, &ev)
        };
        said.join().unwrap();
        println!("ENDED {r:?}");
    }

    /// A package may not write over the flag's sector; its neighbours are
    /// fine, and a stock image's way back leaves the flag erased.
    #[test]
    fn the_flag_sector_is_not_the_packages() {
        let seg = |offset: u32, len: usize| (crate::pkg::Seg { offset, size: len as u32, sha256: [0; 32] }, vec![1u8; len]);
        let r = Real::new();
        let win = Kind::Yp3.geometry().writable;
        let cur = vec![0xffu8; Kind::Yp3.geometry().size as usize];
        assert!(r.compose(Kind::Yp3, win, &cur, &[seg(0xE000, 0x150000 - 0xE000)]).is_ok());
        assert!(r.compose(Kind::Yp3, win, &cur, &[seg(0x1FA000, 0x1000)]).is_ok());
        for (at, len) in [(0x1FB000, 1), (0x1FA000, 0x1001), (0x1FB000, 0x1000)] {
            let e = r.compose(Kind::Yp3, win, &cur, &[seg(at, len)]).unwrap_err();
            assert!(e.starts_with("E160"), "{e}");
        }
    }

    #[test]
    fn the_way_back_clears_the_flag() {
        let g = Kind::Yp3.geometry();
        let mut cur = vec![0xffu8; g.size as usize];
        let f = flag::Flag { board: board::Board::Yp3A, how: flag::How::Known, firm: 0x178418 };
        let at = flag::SECTOR as usize;
        cur[at..at + 0x1000].copy_from_slice(&f.encode());
        let mut stock = vec![0xffu8; g.size as usize];
        stock[0xE000..0xF000].fill(0x5a);
        assert_eq!(flag::read(Kind::Yp3, flag::sector_of(Kind::Yp3, &cur)), flag::Reading::Flag(f));
        let back = back_to(Kind::Yp3, &cur, &stock, g.writable);
        assert_eq!(flag::read(Kind::Yp3, flag::sector_of(Kind::Yp3, &back)), flag::Reading::Erased);
        // a stock image that holds one (taken after `board-flag set`) too
        let mut flagged = stock.clone();
        flagged[at..at + 0x1000].copy_from_slice(&f.encode());
        assert_eq!(flag::read(Kind::Yp3, flag::sector_of(Kind::Yp3, &back_to(Kind::Yp3, &stock, &flagged, g.writable))), flag::Reading::Erased);
        // data of another kind in the sector (rockslop issue 9) comes back
        let mut other = stock.clone();
        other[at..at + 0x1000].fill(0x33);
        assert_eq!(back_to(Kind::Yp3, &cur, &other, g.writable)[at..at + 0x1000], other[at..at + 0x1000]);
        // and the unit's own sectors stay the player's
        assert_eq!(back_to(Kind::Yp3, &cur, &stock, g.writable)[g.unit.0 as usize..], cur[g.unit.0 as usize..]);
    }
}

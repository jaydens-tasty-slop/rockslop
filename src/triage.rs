//! Triage: what rockslop can find out about a player it doesn't support
//! yet, packed into one archive the user attaches to an issue on the
//! Rockbox port's GitHub. Passive and read-only: the USB ids and strings,
//! the quiz's answers, and, in download mode for a chip rockslop reads,
//! the whole flash (read as a backup is) and the boot ROM where a read path
//! reaches it. Nothing is written to the player.
//!
//! The archive is a zip (stored, not compressed): GitHub takes .zip, .gz
//! and .tgz attachments, not .tar.xz. A `triage.json` manifest comes first.

use crate::device::board::Board;
use crate::device::usb::{self, Plugged};
use crate::device::{backup, ts17, yp3, Kind};
use crate::err;
use crate::pkg::{hex, sha256};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// What triage can't read yet, for the archive's to-do list.
/// Where a kit goes that its owner would rather not post (the new-player
/// form and the site's triage page say the same).
pub const KIT_EMAIL: &str = "rockslop@jayd.ml";

/// How to leave download mode, by chip: what triage leaves the player in
/// (each `tr` key, for the GUI; the CLI prints them as they are). From the
/// ports' notes (2026-12-15):
/// - SL6801: the centre key held 10 s restarts it into its firmware (the
///   YP3, YP3-S and YP3-A, unplugged, by hand, 2026-12-15); unplugged,
///   RESET leaves it off (on USB a reset can land in download mode again
///   with the first YP3 release); unplugging alone doesn't end it.
/// - SL6806: unplugged, the YP4 stayed in it (by hand, 2026-12-15),
///   though its ROM reads as if it ends when the host goes quiet; the
///   power key held 10 s restarted it.
/// - Lark: RESET, or on/off held about 7 s (the TS17's), restarts it into
///   its firmware; held with USB in, it may come back in download mode.
/// Left alone, it doesn't end.
pub const WAY_OUT: [&str; 5] = [
    "To leave download mode: hold its power key (on most, the centre key) 10 seconds or more, and it restarts into its firmware. Or unplug USB and press the reset pinhole without holding any key: it stays off until you hold the power key. Unplugging alone doesn't end it.",
    "To leave download mode: unplug USB, then hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more: it restarts into its firmware.",
    "To leave download mode: unplug USB, then press the reset pinhole, or hold the power key about 10 seconds. The player restarts into its firmware.",
    "If the player is in a download mode, to leave it: unplug USB, then press its reset pinhole if it has one, or hold its power key 10 seconds or more. A player with a power slide switch: slide it off, then on.",
    "Don't leave it in download mode: it doesn't switch itself off.",
];

/// The way out of download mode for a device triage read (none for a
/// player in its own firmware): the steps, and whether to add that it
/// doesn't end by itself (`WAY_OUT[4]`).
pub fn way_out(c: Class) -> Option<(&'static str, bool)> {
    match c {
        Class::Known { rom: false, .. } | Class::Rockbox(_) => None,
        Class::Known { family: Family::Sl6801, .. } => Some((WAY_OUT[0], true)),
        Class::Known { family: Family::Sl6806, .. } => Some((WAY_OUT[1], true)),
        Class::Known { family: Family::Lark, .. } => Some((WAY_OUT[2], true)),
        Class::Actions | Class::Unknown => Some((WAY_OUT[3], true)),
    }
}
pub const KIT_PRIVATE: &str = "The kit holds a copy of your player's firmware and its settings, including its Bluetooth address.";

pub const NO_FLASH: &str = "flash: not read (rockslop reads it in download mode, for a chip it knows)";
pub const NO_BOOT_ROM: &str = "boot ROM: no read path in rockslop for this chip yet";
pub const LATER: &str = "helper payloads (PMU registers, GPIO, ADC, LCD id) and the active tests (buttons, screen, backlight, tone): each port's later work";
pub const LATER_SL6801: &str = "the LCD controller's id, and the active screen, backlight and tone tests: later";

/// A chip rockslop knows, by the player it first came in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    Sl6801,
    Sl6806,
    Lark,
}

impl Family {
    pub fn chip(self) -> &'static str {
        match self {
            Family::Sl6801 => "SL6801",
            Family::Sl6806 => "SL6806",
            Family::Lark => "Actions Lark",
        }
    }

    /// The supported family with this chip.
    pub fn kind(self) -> Kind {
        match self {
            Family::Sl6801 => Kind::Yp3,
            Family::Sl6806 => Kind::Yp4,
            Family::Lark => Kind::Ts17,
        }
    }

    pub fn of(kind: Kind) -> Family {
        match kind {
            Kind::Yp3 => Family::Sl6801,
            Kind::Yp4 => Family::Sl6806,
            Kind::Ts17 => Family::Lark,
        }
    }
}

/// What a USB device is, by its ids.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// a chip rockslop knows, in its stock firmware or in download mode
    /// (`rom`). An Actions stock firmware (10d6:b00b, every maker's) could be
    /// a Lark: walked to download mode as one, never called one (`chip`)
    Known { family: Family, rom: bool },
    /// an Actions chip that isn't a Lark, or whose id couldn't be read
    Actions,
    /// running our Rockbox already
    Rockbox(Board),
    Unknown,
}

impl Class {
    pub fn of(p: &Plugged) -> Class {
        let known = |family, rom| Class::Known { family, rom };
        match (p.vid, p.pid, p.serial.as_deref()) {
            (yp3::VID, yp3::PID_STOCK, _) => known(Family::Sl6801, false),
            (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6801)) => known(Family::Sl6801, true),
            (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6806)) => known(Family::Sl6806, true),
            (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6806_STOCK)) => known(Family::Sl6806, false),
            (ts17::VID, ts17::PID_STOCK, _) => known(Family::Lark, false),
            (ts17::VID, ts17::PID_ADFU, _) if p.chip == Some(ts17::CHIP) => known(Family::Lark, true),
            (ts17::VID, _, _) => Class::Actions,
            (0x1209, pid, _) => Board::of_rockbox_pid(pid).map_or(Class::Unknown, Class::Rockbox),
            _ => Class::Unknown,
        }
    }

    pub fn family(self) -> Option<Family> {
        match self {
            Class::Known { family, .. } => Some(family),
            _ => None,
        }
    }

    /// The chip, as far as USB tells: an Actions player in its own firmware
    /// may have any of Actions' chips.
    pub fn chip(self) -> Option<&'static str> {
        match self {
            Class::Known { family: Family::Lark, rom: false } | Class::Actions => Some("Actions"),
            _ => self.family().map(Family::chip),
        }
    }

    /// The family whose flash rockslop can read from here: a known chip in
    /// download mode.
    pub fn readable(self) -> Option<Kind> {
        match self {
            Class::Known { family, rom: true } => Some(family.kind()),
            _ => None,
        }
    }

    /// For the manifest and the CLI.
    pub fn label(self, p: &Plugged) -> String {
        let mode = |rom| if rom { "download mode" } else { "stock firmware" };
        match self {
            Class::Known { family: Family::Lark, rom: false } => "Actions, in its own firmware".into(),
            Class::Known { family, rom } => format!("{} {}", family.chip(), mode(rom)),
            Class::Actions => match p.chip {
                Some(c) => match OLDER_ACTIONS.iter().find(|a| a.0 == c) {
                    Some((_, name)) => format!("Actions {name} (0x{c:04x}), not a Lark: no Rockbox port"),
                    None => format!("an Actions chip (0x{c:04x}), not a Lark"),
                },
                None => "an Actions chip".into(),
            },
            Class::Rockbox(b) => format!("running Rockbox ({})", b.name()),
            Class::Unknown => "unknown".into(),
        }
    }
}

/// Before an Actions player goes to download mode: `WAY_OUT[3]` follows.
pub const ACTIONS_FIRST: &str = "First, how to get out again. rockslop doesn't know your player, so it can't promise that this works.";

/// Older Actions MP3-player chips (not Zephyr, not a Lark) by the id their
/// download mode answers with, which no Rockbox port runs on (Ts17, from
/// actions_flash's chip table; rockbox issue 34's player is an ATJ2157).
const OLDER_ACTIONS: &[(u16, &str)] = &[(0x3051, "ATJ2157"), (0x10d6, "ATJ2127")];

/// The devices on the bus now that weren't in `base`.
fn new<'a>(base: &[Plugged], now: &'a [Plugged]) -> Vec<&'a Plugged> {
    now.iter().filter(|p| !base.iter().any(|b| same(b, p))).collect()
}

/// The same device, as far as the bus tells: its port and ids.
pub fn same(a: &Plugged, b: &Plugged) -> bool {
    (a.at, a.vid, a.pid) == (b.at, b.vid, b.pid)
}

/// The device the unknown path is about: one that turned up since `base`
/// (a chip rockslop knows first), else the one chip of ours already
/// plugged in, if there is just one (not a player running Rockbox:
/// there's nothing to triage in that; and with two, which one is unknown).
pub fn pick<'a>(base: &[Plugged], now: &'a [Plugged]) -> Option<&'a Plugged> {
    pick_new(base, now).or_else(|| match plugged_in(now).as_slice() {
        [one] => Some(*one),
        _ => None,
    })
}

/// Only a device that turned up since `base` (a chip rockslop knows first).
pub fn pick_new<'a>(base: &[Plugged], now: &'a [Plugged]) -> Option<&'a Plugged> {
    let new = new(base, now);
    let ours = |p: &&Plugged| Class::of(p) != Class::Unknown;
    new.iter().copied().find(ours).or(new.first().copied())
}

/// The chips of ours on the bus that triage could read or walk to
/// download mode.
fn plugged_in(now: &[Plugged]) -> Vec<&Plugged> {
    now.iter().filter(|p| usb::ours(p.vid) && matches!(Class::of(p), Class::Known { .. } | Class::Actions)).collect()
}

/// Whether `p` was on the bus at the start (`base`): taken only because
/// nothing new turned up, so a device that does turn up wins.
pub fn was_there(base: &[Plugged], p: &Plugged) -> bool {
    base.iter().any(|b| same(b, p))
}

/// While the user looks for a `family`'s download mode: only a device of
/// that family that turned up since `base` (download mode first).
pub fn pick_family<'a>(base: &[Plugged], now: &'a [Plugged], family: Family) -> Option<&'a Plugged> {
    let new: Vec<&Plugged> = new(base, now).into_iter().filter(|p| Class::of(p).family() == Some(family)).collect();
    new.iter().copied().find(|p| Class::of(p).readable().is_some()).or(new.first().copied())
}

/// How a family's download mode shows on the bus (what's linked on the
/// payload screen, say): the backend looks the device up again.
pub fn in_download_mode(kind: Kind) -> Plugged {
    let (vid, pid, serial, chip) = match kind {
        Kind::Yp3 => (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6801), None),
        Kind::Yp4 => (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6806), None),
        Kind::Ts17 => (ts17::VID, ts17::PID_ADFU, None, Some(ts17::CHIP)),
    };
    Plugged { vid, pid, serial: serial.map(str::to_string), chip, ..Default::default() }
}

/// The finished archive: where it is, and the issue to attach it to.
#[derive(Clone, Debug)]
pub struct Report {
    pub path: PathBuf,
    pub title: String,
    pub body: String,
    /// it holds the player's flash: its firmware and settings (the owner
    /// may rather email it)
    pub firmware: bool,
    /// the model its flash says it is, where rockslop knows it ("YP3", "YP3-S
    /// or YP3-A"): no new player, so a bug report is what it's for
    pub known: Option<String>,
}

impl Report {
    /// A new issue on GitHub, filled in: the rockbox repository's new-player form, rockslop's block in its
    /// `rockslop` field (the rest of the form is the reporter's); for a
    /// model rockslop knows, a bug report.
    pub fn url(&self) -> String {
        match &self.known {
            // (cut at the end, if it must be: what decides an install is first)
            Some(m) => crate::issue_form_url(None, "body", &format!("{m}: "), &self.body),
            None => crate::issue_form_url(Some("new-player.yml"), "rockslop", &self.title, &self.body),
        }
    }
}

/// What triage found, building up.
pub struct Archive {
    usb: Plugged,
    class: Class,
    answers: Vec<(String, String)>,
    stamp: String,
    facts: Vec<(String, String)>,
    files: Vec<(String, Vec<u8>, String)>,
    todo: Vec<String>,
    known: Option<String>,
}

impl Archive {
    /// `answers`: the quiz's questions and answers so far.
    pub fn new(usb: &Plugged, answers: &[(String, String)]) -> Archive {
        Archive {
            usb: usb.clone(),
            class: Class::of(usb),
            answers: answers.to_vec(),
            stamp: backup::stamp_now(),
            facts: Vec::new(),
            files: Vec::new(),
            todo: Vec::new(),
            known: None,
        }
    }

    pub fn class(&self) -> Class {
        self.class
    }

    /// Something read from the player ("CPU", "CORTEX-M4 ...").
    pub fn fact(&mut self, key: &str, val: impl Into<String>) {
        self.facts.push((key.to_string(), val.into()));
    }

    /// What the flash says the player is (MODEL), from `id`.
    pub fn model(&mut self, id: &crate::device::board::Ident) {
        self.fact("MODEL", format!("{} ({})", id.label(), id.why));
        self.known = id.known().then(|| id.label());
    }

    /// A file for the archive; `what` says what it is.
    pub fn add(&mut self, name: &str, data: Vec<u8>, what: &str) {
        self.files.push((name.to_string(), data, what.to_string()));
    }

    /// A text for the archive that isn't the player's firmware.
    pub fn add_note(&mut self, name: &str, text: String, what: &str) {
        self.add(name, text.into_bytes(), what);
    }

    /// Something triage can't read yet.
    pub fn todo(&mut self, s: &str) {
        self.todo.push(s.to_string());
    }

    pub fn name(&self) -> String {
        let f = match self.class.chip() {
            Some("SL6801") => "sl6801",
            Some("SL6806") => "sl6806",
            Some("Actions") => "actions",
            Some(_) => "lark",
            None => "unknown",
        };
        format!("triage-{f}-{}.zip", self.stamp)
    }

    pub fn manifest(&self) -> Value {
        let u = &self.usb;
        json!({
            "triage": 1,
            "rockslop": crate::VERSION,
            "os": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            "time": format!("{} UTC", self.stamp),
            "usb": {
                "id": u.id(),
                "serial": u.serial,
                "manufacturer": u.maker,
                "product": u.product,
                "chip": u.chip.map(|c| format!("0x{c:04x}")),
                "class": self.class.label(u),
            },
            "family": self.class.chip(),
            "quiz": self.answers.iter().map(|(q, a)| json!({ "q": q, "a": a })).collect::<Vec<_>>(),
            "facts": self.facts.iter().map(|(k, v)| json!({ "key": k, "value": v })).collect::<Vec<_>>(),
            "files": self.files.iter().map(|(n, d, w)| json!({ "name": n, "size": d.len(), "sha256": hex(&sha256(d)), "what": w })).collect::<Vec<_>>(),
            "todo": self.todo,
        })
    }

    pub fn zip(&self) -> Vec<u8> {
        let man = serde_json::to_vec_pretty(&self.manifest()).unwrap_or_default();
        let mut entries: Vec<(&str, &[u8])> = vec![("triage.json", &man)];
        entries.extend(self.files.iter().map(|(n, d, _)| (n.as_str(), d.as_slice())));
        zip(&entries, &self.stamp)
    }

    /// Saved in `dir` (the backups' folder, or a scratch one for the demo).
    pub fn save(&self, dir: &Path) -> Result<Report, String> {
        let path = dir.join(self.name());
        std::fs::create_dir_all(dir)
            .and_then(|_| std::fs::write(&path, self.zip()))
            .map_err(|e| err!(E430, "could not save the triage archive {}: {e}", path.display()))?;
        Ok(Report { path: path.clone(), title: self.title(), body: self.body(&path), firmware: self.has_firmware(), known: self.known.clone() })
    }

    fn has_firmware(&self) -> bool {
        self.files.iter().any(|f| f.0 == "flash.bin")
    }

    /// The form's own title starts "New player: ".
    fn title(&self) -> String {
        let what = self.class.chip().unwrap_or("unknown");
        format!("New player: {what} ({})", self.usb.id())
    }

    /// The issue's text: short, as a link carries it.
    fn body(&self, path: &Path) -> String {
        let u = &self.usb;
        let mut s = String::new();
        // a model rockslop knows: a bug report, which starts with the bug
        if self.known.is_some() {
            s += "What went wrong? (what you did, and what happened)\n\n";
        }
        s += &format!("Triage from rockslop {} ({} {}, {} UTC)\n\n", crate::VERSION, std::env::consts::OS, std::env::consts::ARCH, self.stamp);
        // the file's name only: its folder names the user's account
        let file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        s += &format!("Please attach {file}: drag the file itself in, its name alone doesn't bring it (rockslop shows where it saved it).\n\n");
        // (a serial that isn't a chip's own, the same on each, may be the unit's)
        let mut u = u.clone();
        let own = u.serial.as_deref().is_some_and(|s| ![yp3::SERIAL_SL6801, yp3::SERIAL_SL6806, yp3::SERIAL_SL6806_STOCK].contains(&s));
        if own {
            u.serial = Some("left out here".into());
        }
        s += &format!("- USB: {}\n", u.describe());
        s += &format!("- What: {}\n", self.class.label(&u));
        // what decides an install first: a long text is cut from its end
        let place = |k: &str| crate::device::prints::FIRST.iter().position(|f| *f == k);
        let mut first: Vec<_> = self.facts.iter().filter_map(|(k, v)| Some((place(k)?, k, v))).collect();
        first.sort_by_key(|f| f.0);
        for (_, k, v) in first {
            s += &format!("- {k}: {v}\n");
        }
        for (q, a) in &self.answers {
            s += &format!("- {q} {a}\n");
        }
        for (k, v) in self.facts.iter().filter(|f| place(&f.0).is_none()) {
            s += &format!("- {k}: {v}\n");
        }
        for (n, d, _) in &self.files {
            s += &format!("- {n}: {} bytes, sha256 {}\n", d.len(), &hex(&sha256(d))[..16]);
        }
        if self.has_firmware() {
            s += &format!("\n{KIT_PRIVATE} If you'd rather not post that publicly, email it to {KIT_EMAIL} instead, with the issue's number in the subject.\n");
        }
        s
    }
}

/// MS-DOS date and time from a `stamp_now` stamp (20261213-221500).
fn dos_time(stamp: &str) -> (u16, u16) {
    let n = |a: usize, b: usize| stamp.get(a..b).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let (y, mo, d, h, mi, s) = (n(0, 4).max(1980), n(4, 6).max(1), n(6, 8).max(1), n(9, 11), n(11, 13), n(13, 15));
    ((h << 11) | (mi << 5) | (s / 2), ((y - 1980) << 9) | (mo << 5) | d)
}

/// A zip of `files`, stored (no compression): any unzip opens it.
pub fn zip(files: &[(&str, &[u8])], stamp: &str) -> Vec<u8> {
    let (time, date) = dos_time(stamp);
    let mut out = Vec::new();
    let mut central = Vec::new();
    let le16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let le32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
    for (name, data) in files {
        let (crc, len, at) = (crc32fast::hash(data), data.len() as u32, out.len() as u32);
        // local header: signature, version 2.0, UTF-8 names, stored
        le32(&mut out, 0x0403_4b50);
        for x in [20, 0x0800, 0, time, date] {
            le16(&mut out, x);
        }
        for x in [crc, len, len] {
            le32(&mut out, x);
        }
        le16(&mut out, name.len() as u16);
        le16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        // its central directory entry
        le32(&mut central, 0x0201_4b50);
        for x in [20, 20, 0x0800, 0, time, date] {
            le16(&mut central, x);
        }
        for x in [crc, len, len] {
            le32(&mut central, x);
        }
        for x in [name.len() as u16, 0, 0, 0, 0] {
            le16(&mut central, x);
        }
        le32(&mut central, 0);
        le32(&mut central, at);
        central.extend_from_slice(name.as_bytes());
    }
    let (cd_at, cd_len) = (out.len() as u32, central.len() as u32);
    out.extend_from_slice(&central);
    le32(&mut out, 0x0605_4b50);
    for x in [0, 0, files.len() as u16, files.len() as u16] {
        le16(&mut out, x);
    }
    le32(&mut out, cd_len);
    le32(&mut out, cd_at);
    le16(&mut out, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(vid: u16, pid: u16, serial: Option<&str>) -> Plugged {
        Plugged { at: (1, pid as u8), vid, pid, serial: serial.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn classes() {
        let k = |family, rom| Class::Known { family, rom };
        assert_eq!(Class::of(&dev(0x301a, 0x2801, None)), k(Family::Sl6801, false));
        assert_eq!(Class::of(&dev(0x301a, 0x2800, Some("20201111000001"))), k(Family::Sl6801, true));
        assert_eq!(Class::of(&dev(0x301a, 0x2800, Some("20220320000001"))), k(Family::Sl6806, true));
        assert_eq!(Class::of(&dev(0x301a, 0x2800, Some("20221008000002"))), k(Family::Sl6806, false));
        assert_eq!(Class::of(&dev(0x301a, 0x2800, Some("12345"))), Class::Unknown, "a serial rockslop doesn't know");
        assert_eq!(Class::of(&dev(0x10d6, 0xb00b, None)), k(Family::Lark, false));
        let mut adfu = dev(0x10d6, 0x10d6, None);
        assert_eq!(Class::of(&adfu), Class::Actions, "no chip id read: an Actions chip");
        adfu.chip = Some(0x2351);
        assert_eq!(Class::of(&adfu), k(Family::Lark, true));
        assert_eq!(Class::of(&adfu).readable(), Some(Kind::Ts17));
        adfu.chip = Some(0x3051);
        assert_eq!(Class::of(&adfu), Class::Actions);
        assert_eq!(Class::Actions.label(&adfu), "Actions ATJ2157 (0x3051), not a Lark: no Rockbox port");
        adfu.chip = Some(0x1234);
        assert_eq!(Class::Actions.label(&adfu), "an Actions chip (0x1234), not a Lark");
        // every maker's Actions player has this id
        let stock = dev(0x10d6, 0xb00b, None);
        assert_eq!(Class::of(&stock).label(&stock), "Actions, in its own firmware");
        let a = Archive::new(&stock, &[]);
        assert!(a.name().starts_with("triage-actions-") && a.title() == "New player: Actions (10d6:b00b)");
        assert!(!format!("{} {}", a.manifest(), a.body(Path::new("x"))).contains("TS17"));
        assert_eq!(Class::of(&dev(0x1209, 0x0003, None)), Class::Rockbox(Board::Ts28));
        assert_eq!(Class::of(&dev(0x1209, 0x0004, None)), Class::Rockbox(Board::Yp4));
        assert_eq!(Class::of(&dev(0x1209, 0x0005, None)), Class::Rockbox(Board::M7));
        assert_eq!(Class::of(&dev(0x1209, 0x0006, None)), Class::Rockbox(Board::D30));
        assert_eq!(Class::of(&dev(0x046d, 0xc52b, None)), Class::Unknown);
        for kind in [Kind::Yp3, Kind::Ts17, Kind::Yp4] {
            assert_eq!(Class::of(&in_download_mode(kind)), Class::Known { family: Family::of(kind), rom: true });
        }
    }

    #[test]
    fn picks_what_turned_up() {
        let mouse = dev(0x046d, 0xc52b, None);
        let player = dev(0x301a, 0x2801, None);
        let phone = dev(0x18d1, 0x4ee1, None);
        assert!(pick(&[mouse.clone()], &[mouse.clone()]).is_none());
        assert_eq!(pick(&[mouse.clone()], &[mouse.clone(), phone.clone()]), Some(&phone));
        assert_eq!(pick(&[mouse.clone()], &[mouse.clone(), phone.clone(), player.clone()]), Some(&player), "a known chip first");
        assert_eq!(pick(&[mouse.clone(), player.clone()], &[mouse.clone(), player.clone()]), Some(&player), "one of ours, plugged in already");
        let rockbox = dev(0x1209, 0x0001, None);
        assert!(pick(&[rockbox.clone()], &[rockbox.clone()]).is_none(), "not a player running Rockbox already");
        assert_eq!(pick(&[rockbox.clone(), player.clone()], &[rockbox.clone(), player.clone()]), Some(&player));
        // two of ours there already (another session's on a bench, say):
        // neither, until one turns up
        let rom = Plugged { at: (5, 9), ..dev(0x301a, 0x2800, Some("20201111000001")) };
        let both = [player.clone(), rom.clone()];
        assert!(pick(&both, &both).is_none(), "which one is unknown");
        let yp4 = Plugged { at: (5, 11), ..dev(0x301a, 0x2800, Some("20220320000001")) };
        let more = [player.clone(), rom.clone(), yp4.clone()];
        assert_eq!(pick(&both, &more), Some(&yp4));
        assert!(pick_new(&[rom.clone()], &[rom.clone()]).is_none(), "only what turned up");
        assert!(was_there(&[rom.clone()], &rom) && !was_there(&[rom.clone()], &yp4));
    }

    #[test]
    fn picks_the_family_while_looking_for_download_mode() {
        let other = Plugged { at: (5, 3), ..dev(0x1209, 0x0001, None) };
        let stick = Plugged { at: (5, 7), ..dev(0x0781, 0x5581, None) };
        let stock = dev(0x301a, 0x2801, None);
        let rom = dev(0x301a, 0x2800, Some("20201111000001"));
        let base = [other.clone()];
        assert!(pick_family(&base, &[other.clone()], Family::Sl6801).is_none(), "not a player already there");
        assert!(pick_family(&base, &[other.clone(), stick.clone()], Family::Sl6801).is_none(), "nor another device");
        assert_eq!(pick_family(&base, &[other.clone(), stock.clone()], Family::Sl6801), Some(&stock));
        assert_eq!(pick_family(&base, &[stock.clone(), rom.clone()], Family::Sl6801), Some(&rom), "download mode first");
    }

    #[test]
    fn archive_and_issue() {
        let mut a = Archive::new(&dev(0x301a, 0x2800, Some("20201111000001")), &[("Does it have a touchscreen?".into(), "NO".into())]);
        a.fact("CPU", "CORTEX-M4");
        a.add("flash.bin", vec![0xff; 2 << 20], "the whole SPI NOR");
        let z = a.zip();
        // two entries, the manifest first, and the end record says so
        assert_eq!(&z[..4], &[0x50, 0x4b, 3, 4]);
        assert_eq!(&z[30..41], b"triage.json");
        let end = &z[z.len() - 22..];
        assert_eq!(&end[..4], &[0x50, 0x4b, 5, 6]);
        assert_eq!(u16::from_le_bytes([end[10], end[11]]), 2);
        let man = a.manifest();
        assert_eq!(man["family"], "SL6801");
        assert_eq!(man["files"][0]["size"], 2 << 20);
        let dir = std::env::temp_dir().join(format!("rockslop-triage-test-{}", std::process::id()));
        let r = a.save(&dir).unwrap();
        assert!(r.path.exists() && r.title.contains("SL6801"));
        let url = r.url();
        assert!(url.len() < 6500 && url.contains("attach"), "{}", url.len());
        assert!(!r.body.contains(&dir.display().to_string()), "no folder, so no account name, in a public issue");
        assert!(url.contains("template=new-player.yml") && r.known.is_none());
        // a model rockslop knows: a bug report, not a new player
        let id = crate::device::board::Ident { kind: Kind::Yp3, boards: vec![Board::Yp3], why: "stock yp3_2.0.43".into() };
        a.model(&id);
        let r = a.save(&dir).unwrap();
        assert_eq!(r.known.as_deref(), Some("YP3"));
        let url = r.url();
        assert!(!url.contains("template=") && url.contains("/issues/new?body=What%20went%20wrong") && url.ends_with("&title=YP3%3A%20"), "{url}");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(dos_time("20261213-221530"), ((22 << 11) | (15 << 5) | 15, (46 << 9) | (12 << 5) | 13));
    }
}

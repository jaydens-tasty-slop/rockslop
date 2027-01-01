//! Which player model a unit is. A family ([`Kind`]: one boot ROM
//! protocol, one flash layout) can hold several boards that look alike on
//! USB: the YP3, YP3-S, YP3-A and YP3-T28M all show the same ROM, serial
//! and bootloader. What tells them apart is in their flash:
//!
//! - the stock firmware, by the SHA-256 of the firmware window (the same
//!   on every unit of a board and version): this decides;
//! - the settings sector's device record (`...MP3---MP3-------T90026...`):
//!   a hint only (few units seen per board, and stock rewrites the sector);
//!   a name rockslop doesn't know makes the unit unknown.
//!
//! Once Rockbox is on a unit only the record is left: a YP3-S and a YP3-A
//! then look the same, which is fine where one image serves both.
//!
//! The TS17 and TS28 share a chip, boot chain and layout; the model text in
//! the boot chain's version block (NOR 0x1338) names them, stock or not.
//! Their Rockbox builds differ, so each has its own package target.

use super::backup::{self, Boot};
use super::ts17;
use super::Kind;
use crate::err;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Board {
    Yp3,
    Yp3S,
    Yp3A,
    Yp3T28m,
    /// the YP3-T28M's look-alike with a 2.4" screen (the Jolike M4): its
    /// device record is the T28M's, and nothing proven tells the two apart
    /// (F-0307, F-0322): only its owner can. Not supported yet (rockbox
    /// issue 52)
    Yp3T24m,
    /// a YP3 look-alike with power and volume keys on the side (sold as the
    /// MP3-01F): known, not supported yet (rockbox#16)
    Yp3V,
    /// the YP3's board with a clip on the back, M and volume keys on the
    /// side and three keys on the front: its own keys and card detect
    /// (F-0317, F-0318; rockbox issue 60), not supported yet
    Yp3C,
    /// looks just like a YP3-A, with a panel, a reset pin and a card detect
    /// of its own (F-0324 to F-0326; rockbox issue 65): only its stock, or
    /// its keys, tell the two apart, never its owner or a picture
    Yp3A2,
    /// a touchscreen player with a slide switch (sold as the Zenwire K1, and
    /// as P1): its own panel, touch part and key bands (F-0330 to F-0332;
    /// rockbox issue 66). Not supported yet
    Yp3T24ms,
    /// flat touch keys on the front (sold as the DODOSOUL M800): the
    /// YP3-B27's board with another panel set-up (F-0360 to F-0362; rockbox
    /// issue 72). Only its stock tells the two apart, never the name on the
    /// box: one player of each has been seen
    Yp3M800,
    /// the same with its own panel set-up (sold as the AiMoonsa B27;
    /// F-0333 to F-0335, rockbox issue 68): known by its flash, never picked
    /// by eye (it looks like the YP3-M800)
    Yp3B27,
    /// the YP3-A's hardware, as far as its stock tells, behind a boot loader
    /// and partition table of its own (F-0298 to F-0303; rockbox issue 42):
    /// its Rockbox is an image for 0x12000, and nobody else's
    Mp230,
    Ts17,
    Ts28,
    Yp4,
    M7,
    D30,
    /// the D30's boot loader, USB identity and Bluetooth name on another
    /// board: the YP4's kind of panel, twice the D30's charge current
    /// (Y4-F-0257 to 0259; rockbox issue 67). Only its partition table
    /// tells. Not supported yet
    P20,
}

/// The key held while USB goes in that starts a model's download mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootKey {
    Down,
    Left,
    /// its owner's word is Left; not tried by anyone else
    LeftElseRight,
    Right,
    VolUp,
    M,
    PowerVolDown,
    VolDown,
    /// both volume keys and the round key on the front
    FrontBothVol,
}

/// How a model is switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    /// hold the centre key
    Centre,
    /// a slide switch
    Switch,
    /// hold Power
    Power,
}

impl Board {
    /// Each model's keys, in one place (the site's player pages): the
    /// download key and how it switches off. The GUI's steps and the CLI's
    /// words go by these.
    pub fn keys(self) -> (BootKey, Off) {
        match self {
            Board::Yp3 => (BootKey::Down, Off::Centre),
            Board::Yp3S => (BootKey::Left, Off::Switch),
            Board::Yp3A => (BootKey::Right, Off::Switch),
            Board::Yp3A2 => (BootKey::LeftElseRight, Off::Switch),
            Board::Yp3V | Board::Yp3T28m | Board::Yp3T24m | Board::Yp3M800 | Board::Yp3B27 => (BootKey::VolUp, Off::Power),
            Board::Yp3T24ms => (BootKey::VolUp, Off::Switch),
            // (Right: its owner says so, rockbox issue 73; the switch as on the YP3-A)
            Board::Mp230 => (BootKey::Right, Off::Switch),
            Board::Yp3C => (BootKey::M, Off::Centre),
            Board::Ts17 => (BootKey::Down, Off::Power),
            Board::Ts28 => (BootKey::VolUp, Off::Power),
            Board::Yp4 => (BootKey::M, Off::Centre),
            Board::M7 => (BootKey::PowerVolDown, Off::Power),
            Board::D30 => (BootKey::VolDown, Off::Power),
            Board::P20 => (BootKey::FrontBothVol, Off::Power),
        }
    }

    /// The YP4 family's download-mode key in capitals; None outside the
    /// family.
    pub fn rom_key(self) -> Option<&'static str> {
        if self.kind() != Kind::Yp4 {
            return None;
        }
        Some(match self.keys().0 {
            BootKey::PowerVolDown => "POWER + VOL-",
            BootKey::VolDown => "VOL-",
            BootKey::FrontBothVol => "\u{25cf} + VOL+ + VOL-",
            _ => "M",
        })
    }

    /// The same for a model that may not be known (a restore from the CLI
    /// with only the family named): the YP4's, the first of them.
    pub fn rom_key_of(model: Option<Board>) -> &'static str {
        model.and_then(Board::rom_key).unwrap_or("M")
    }

    pub const ALL: [Board; 18] = [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Yp3T28m, Board::Yp3T24m, Board::Yp3V, Board::Yp3C, Board::Yp3A2, Board::Yp3T24ms, Board::Yp3M800, Board::Yp3B27, Board::Mp230, Board::Ts17, Board::Ts28, Board::Yp4, Board::M7, Board::D30, Board::P20];

    /// As packages list it (`boards=yp3,yp3-s`) and the website names it.
    pub fn id(self) -> &'static str {
        match self {
            Board::Yp3 => "yp3",
            Board::Yp3S => "yp3-s",
            Board::Yp3A => "yp3-a",
            Board::Yp3T28m => "yp3-t28m",
            Board::Yp3T24m => "yp3-t24m",
            Board::Yp3V => "yp3-v",
            Board::Yp3C => "yp3-c",
            Board::Yp3A2 => "yp3-a2",
            Board::Yp3T24ms => "yp3-t24ms",
            Board::Yp3M800 => "yp3-m800",
            Board::Yp3B27 => "yp3-b27",
            Board::Mp230 => "yp3-mp230",
            Board::Ts17 => "ts17",
            Board::Ts28 => "ts28",
            Board::Yp4 => "yp4",
            Board::M7 => "m7",
            Board::D30 => "d30",
            Board::P20 => "p20",
        }
    }

    /// The release asset (`rockbox-<target>-<tag>`) its Rockbox comes
    /// under: the YP3 family shares one, but for the YP3-T28M (a touch
    /// player: its own two builds, packaged as the YP3 family's, MANIFEST
    /// `target=yp3`). `yp3t28m`, not `yp3-t28m`: `rockbox-yp3-...` is the
    /// YP3's, and would take the T28M's packages for its own.
    pub fn target(self) -> &'static str {
        match self {
            Board::Yp3T28m | Board::Yp3T24m | Board::Yp3T24ms => "yp3t28m",
            Board::Yp3 | Board::Yp3S | Board::Yp3A | Board::Yp3V | Board::Yp3C | Board::Yp3A2 | Board::Yp3M800 | Board::Yp3B27 => "yp3",
            Board::Mp230 => "yp3mp230",
            Board::Ts17 => "ts17",
            Board::Ts28 => "ts28",
            Board::Yp4 => "yp4",
            Board::M7 => "m7",
            Board::D30 => "d30",
            Board::P20 => "p20",
        }
    }

    /// The per-unit sectors that fingerprint a unit (its settings or
    /// calibration): never written.
    pub fn unit(self) -> (u32, u32) {
        match self {
            Board::Ts28 => (0x324000, 0x329000),
            b => b.kind().geometry().unit,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Board::Yp3 => "YP3",
            Board::Yp3S => "YP3-S",
            Board::Yp3A => "YP3-A",
            Board::Yp3T28m => "YP3-T28M",
            Board::Yp3T24m => "YP3-T24M",
            Board::Yp3V => "YP3-V",
            Board::Yp3C => "YP3-C",
            Board::Yp3A2 => "YP3-A2",
            Board::Yp3T24ms => "YP3-T24MS",
            Board::Yp3M800 => "YP3-M800",
            Board::Yp3B27 => "YP3-B27",
            Board::Mp230 => "YP3-A3",
            Board::Ts17 => "TS17",
            Board::Ts28 => "TS28",
            Board::Yp4 => "YP4",
            Board::M7 => "M7",
            Board::D30 => "D30",
            Board::P20 => "P20",
        }
    }

    /// The brand it's sold under, as shown beside its name (None for a
    /// player sold without one).
    pub const fn brand(self) -> Option<&'static str> {
        match self {
            Board::Ts17 => Some("Tengsen / CONODO"),
            Board::Ts28 => Some("CONODO"),
            Board::M7 => Some("AGPTEK M7"),
            Board::D30 => Some("NVPONE A30"),
            Board::Yp3A => Some("ZYZY"),
            Board::Yp3T24m => Some("Jolike M4"),
            Board::Yp3T24ms => Some("Zenwire K1 / P1"),
            Board::Yp3M800 => Some("DODOSOUL M800"),
            Board::Yp3B27 => Some("AiMoonsa B27"),
            Board::Yp3 | Board::Yp3S | Board::Yp3T28m | Board::Yp3V | Board::Yp3C | Board::Yp3A2 | Board::Mp230 | Board::Yp4 | Board::P20 => None,
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Board::Yp3 | Board::Yp3S | Board::Yp3A | Board::Yp3T28m | Board::Yp3T24m | Board::Yp3V | Board::Yp3C | Board::Yp3A2 | Board::Yp3T24ms | Board::Yp3M800 | Board::Yp3B27 | Board::Mp230 => Kind::Yp3,
            Board::Ts17 | Board::Ts28 => Kind::Ts17,
            Board::Yp4 | Board::M7 | Board::D30 | Board::P20 => Kind::Yp4,
        }
    }

    /// The USB id its Rockbox shows (VID ROCKBOX_VID; USB_PRODUCT_ID in
    /// Rockbox's config). No default: a new model must say its own, or its
    /// card is never found (the D30's wasn't).
    pub fn rockbox_pid(self) -> u16 {
        match self {
            Board::Yp3 | Board::Yp3S | Board::Yp3A | Board::Yp3T28m | Board::Yp3T24m | Board::Yp3V | Board::Yp3C | Board::Yp3A2 | Board::Yp3T24ms | Board::Yp3M800 | Board::Yp3B27 | Board::Mp230 => super::yp3::PID_ROCKBOX,
            Board::Ts17 => super::ts17::PID_ROCKBOX,
            Board::Ts28 => super::ts17::PID_ROCKBOX_TS28,
            Board::Yp4 => super::sl6806::PID_ROCKBOX_YP4,
            Board::M7 => super::sl6806::PID_ROCKBOX_M7,
            // (the P20 has no Rockbox yet: the D30's, whose variant it is to be)
            Board::D30 | Board::P20 => super::sl6806::PID_ROCKBOX_D30,
        }
    }

    /// Whose Rockbox shows `pid`: the first model with it (the YP3 for its
    /// family, which has one build).
    pub fn of_rockbox_pid(pid: u16) -> Option<Board> {
        Board::ALL.into_iter().find(|b| b.rockbox_pid() == pid)
    }

    /// The family a package target belongs to.
    pub fn kind_of_target(target: &str) -> Option<Kind> {
        Board::ALL.into_iter().find(|b| b.target() == target).map(Board::kind)
    }

    /// A model rockslop offers only once a release is for it: the newest
    /// release's package for its target names it (MANIFEST `boards=`). Its
    /// port is new, so its family's packages before that weren't.
    pub fn waits(self) -> bool {
        matches!(self, Board::Yp3T28m | Board::Yp3T24m | Board::Yp3V | Board::Yp3C | Board::Yp3A2 | Board::Yp3T24ms | Board::Yp3M800 | Board::Yp3B27 | Board::Mp230 | Board::P20)
    }

    /// Whether rockslop offers it (on the select and link screens, in the
    /// quiz), given the models the newest release's package for its target
    /// is for (`listed`; None while not known): any other model always, a
    /// model that waits once that package names it.
    pub fn listed(self, listed: Option<&[String]>) -> bool {
        !self.waits() || listed.is_some_and(|l| l.iter().any(|m| m == self.id()))
    }

    /// The Rockbox issue a model's port is followed in, while there is no
    /// build for it: a flash says so, where it would say "get a newer
    /// release".
    pub fn port_issue(self) -> Option<u32> {
        match self {
            Board::Yp3V => Some(16),
            Board::Yp3A2 => Some(65),
            Board::Yp3T24m => Some(52),
            Board::Yp3T24ms => Some(66),
            Board::Yp3M800 => Some(72),
            Board::Yp3B27 => Some(68),
            Board::Mp230 => Some(42),
            Board::P20 => Some(67),
            _ => None,
        }
    }

    /// Whether a YP3-family model has a touchscreen: it needs another
    /// Rockbox than the rest.
    pub fn touch(self) -> bool {
        matches!(self, Board::Yp3T28m | Board::Yp3T24m | Board::Yp3T24ms)
    }

    /// Whether its flash is laid out unlike the rest of the YP3 family's: it
    /// has a Rockbox and flag names of its own (`flag::Flag::id`).
    pub fn own_layout(self) -> bool {
        self == Board::Mp230
    }

    /// The model it can't be told from by looking at it.
    pub fn twin(self) -> Option<Board> {
        match self {
            Board::Yp3A2 => Some(Board::Yp3A),
            Board::Yp3B27 => Some(Board::Yp3M800),
            _ => None,
        }
    }

    /// A model that only its flash names, whatever its owner picked: one
    /// with a look-alike.
    pub fn by_flash(self) -> bool {
        self.twin().is_some() || self == Board::Yp3M800
    }

    /// The models somebody can pick by eye (the MP230's flash tells it: what
    /// it looks like isn't known well enough).
    pub fn by_eye(kind: Kind) -> impl Iterator<Item = Board> {
        Board::of(kind).filter(|&b| b.twin().is_none() && b != Board::Mp230)
    }

    pub fn from_id(id: &str) -> Option<Board> {
        // (what people read is YP3-A3)
        let id = if id == "yp3-a3" { "yp3-mp230" } else { id };
        Board::ALL.into_iter().find(|b| b.id() == id)
    }

    /// The boards of a family.
    pub fn of(kind: Kind) -> impl Iterator<Item = Board> {
        Board::ALL.into_iter().filter(move |b| b.kind() == kind)
    }
}

/// What a unit's flash says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    pub kind: Kind,
    /// the boards it can be: one, or a few that look the same once Rockbox
    /// is on them; none: a player of this family rockslop doesn't know
    pub boards: Vec<Board>,
    /// how it was told, for the probe line and the log ("stock yp3_2.0.0")
    pub why: String,
}

/// The YP3 family's touchscreen players that share a device record: only
/// their owner can say which.
pub const TOUCH: [Board; 2] = [Board::Yp3T28m, Board::Yp3T24m];

/// The models a stock version rockslop hasn't seen can be, touchscreens
/// apart: what its owner is asked.
pub const BUTTONS: [Board; 5] = [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Yp3V, Board::Yp3C];

/// `BUTTONS`, and the YP3-A2 with a package for it: the key test may find
/// one, though nobody is asked to tell it from a YP3-A.
pub fn buttons(pkg: &[String]) -> Vec<Board> {
    BUTTONS.into_iter().chain([Board::Yp3A2].into_iter().filter(|b| pkg.iter().any(|p| p == b.id()))).collect()
}

/// `Ident::why` of a guess: nothing on the player said it.
pub(crate) const NO_RECORD: &str = "no device record";

impl Ident {
    /// The models the player's own flash names (its partition table, device
    /// record or model text). None for a guess made for want of any.
    pub fn told(&self) -> &[Board] {
        if self.why.starts_with(NO_RECORD) { &[] } else { &self.boards }
    }

    pub fn known(&self) -> bool {
        !self.boards.is_empty()
    }

    /// "YP3", "YP3-S or YP3-A", or "unknown YP3-family player".
    pub fn label(&self) -> String {
        match self.boards.as_slice() {
            [] => format!("unknown {}-family player", self.kind.name()),
            b => b.iter().map(|b| b.name()).collect::<Vec<_>>().join(" or "),
        }
    }
}

/// The CRC-32 of the settings store's records: started at 0, and not
/// inverted at the end.
fn store_crc(parts: &[&[u8]]) -> u32 {
    let mut h = crc32fast::Hasher::new_with_initial(!0);
    parts.iter().for_each(|p| h.update(p));
    !h.finalize()
}

/// The model field of the settings store's device record, if it has one
/// ("T90026"). The store is a list of records (F-0128, F-0329): 0x55 0xaa,
/// a status (bit 0: current), a CRC over the name, the value and this
/// header with FF for the CRC, the value's length, an id, the name's length,
/// the name and the value. What follows the field is the unit's own, and
/// stays out of this. No record proves nothing.
pub fn device_record(settings: &[u8]) -> Option<String> {
    let mut at = 0;
    while let Some(h) = settings.get(at..at + 12).filter(|h| h[..2] == [0x55, 0xaa]) {
        let value = at + 12 + h[11] as usize;
        let end = value + u16::from_le_bytes([h[7], h[8]]) as usize;
        let (name, v) = (settings.get(at + 12..value)?, settings.get(value..end)?);
        let crc = store_crc(&[name, v, &h[..3], &[0xff; 4], &h[7..]]);
        if h[2] & 1 == 1 && name == b"device_id" && v.len() == 64 && v[6..22] == *b"MP3---MP3-------" && h[3..7] == crc.to_le_bytes() {
            return Some(v[22..28].iter().take_while(|c| c.is_ascii_alphanumeric()).map(|&c| c as char).collect());
        }
        at = end;
    }
    None
}

/// A settings store with a device record of this model field after another
/// record, for the tests.
#[cfg(test)]
pub fn store(model: &str) -> Vec<u8> {
    let v = format!("XXXXXXMP3---MP3-------{model:-<42}");
    let mut out = Vec::new();
    for (id, name, value) in [(1u8, &b"first"[..], &b"1"[..]), (2, b"device_id", v.as_bytes())] {
        let mut h = [0x55, 0xaa, 0xff, 0xff, 0xff, 0xff, 0xff, value.len() as u8, 0, id, 0, name.len() as u8];
        let crc = store_crc(&[name, value, &h]);
        h[3..7].copy_from_slice(&crc.to_le_bytes());
        out.extend([&h, name, value].concat());
    }
    out
}

/// A TS17-family player from its model text ("xlx_58209_TS17_01").
pub fn lark(model: Option<&str>) -> Ident {
    let kind = Kind::Ts17;
    match model {
        Some(m) if ts17::is_ts17(m) => Ident { kind, boards: vec![Board::Ts17], why: format!("model {m}") },
        Some(m) if ts17::is_ts28(m) => Ident { kind, boards: vec![Board::Ts28], why: format!("model {m}") },
        Some(m) => Ident { kind, boards: Vec::new(), why: format!("model {m}") },
        None => Ident { kind, boards: Vec::new(), why: "no model text".into() },
    }
}

/// A YP4-family player from its boot header: the table's place tells the
/// M7 from the YP4 and D30.
pub fn sl6806(img: &[u8]) -> Ident {
    let kind = Kind::Yp4;
    let boards: Vec<Board> = super::sl6806::boards(img).iter().filter_map(|b| Board::from_id(b)).collect();
    let why = match (super::sl6806::partitions(img), super::sl6806::font(img)) {
        (Some((0xf000, _)), Some(f)) => format!("partition table at 0xf000, FONT at 0x{f:x}"),
        (Some((at, _)), _) => format!("partition table at 0x{at:x}"),
        (None, _) => "no boot header rockslop knows".into(),
    };
    Ident { kind, boards, why }
}

/// For trying the model question on a player rockslop knows (cargo feature
/// `bench`, never in a release; the demo's player too): `ROCKSLOP_FAKE_BOARDS=yp3-s,yp3-a` says a
/// YP3-family build is one those models share, and an empty value that
/// rockslop doesn't know it. It steers what is asked and offered, never
/// what is vouched for: only the flash makes a flag a known build's
/// (`flag::vouch`), and RETURN TO STOCK's checks never see it.
#[cfg(feature = "bench")]
pub fn faked(kind: Kind) -> Option<Vec<Board>> {
    let v = std::env::var("ROCKSLOP_FAKE_BOARDS").ok()?;
    (kind == Kind::Yp3).then(|| v.split(',').map(str::trim).filter_map(Board::from_id).filter(|b| b.kind() == kind).collect())
}
#[cfg(not(feature = "bench"))]
pub fn faked(_: Kind) -> Option<Vec<Board>> {
    None
}

/// `id` as `faked` has it, saying so.
pub fn fake(kind: Kind, id: Ident) -> Ident {
    match faked(kind) {
        Some(boards) => Ident { boards, why: format!("{}; faked, as asked", id.why), ..id },
        None => id,
    }
}

/// At probe time on the YP3 family, from two sectors: the table's
/// names the board of a stock build rockslop knows, with Rockbox on it or
/// not; else the settings sector's device record hints. The whole flash
/// decides after the backup (`from_image`).
pub fn from_probe(kind: Kind, table: &[u8], settings: &[u8]) -> Ident {
    match backup::boards_of_table(kind, table)[..] {
        [] => from_settings(kind, settings),
        [b] => Ident { kind, boards: vec![b], why: format!("the {}'s partition table", b.name()) },
        ref bs => Ident { kind, boards: bs.to_vec(), why: format!("a partition table the {} share", names(bs)) },
    }
}

/// From the settings sector alone (a quick look at the YP3 at probe time).
pub fn from_settings(kind: Kind, settings: &[u8]) -> Ident {
    match kind {
        Kind::Ts17 => lark(None),
        Kind::Yp4 => sl6806(&[]),
        Kind::Yp3 => match device_record(settings).as_deref() {
            // (90026: rockbox issue 61's)
            Some(t @ ("T90026" | "90026")) => Ident { kind, boards: vec![Board::Yp3], why: format!("device record {t}") },
            // (both carry it)
            Some("T90008") => Ident { kind, boards: TOUCH.to_vec(), why: "device record T90008".into() },
            Some("T90013") => Ident { kind, boards: vec![Board::Yp3T24ms], why: "device record T90013".into() },
            Some("T90209") => Ident { kind, boards: vec![Board::Yp3C], why: "device record T90209".into() },
            Some("90225") => Ident { kind, boards: vec![Board::Yp3V], why: "device record 90225".into() },
            Some(t) => Ident { kind, boards: Vec::new(), why: format!("device record {t}") },
            None => Ident { kind, boards: vec![Board::Yp3S, Board::Yp3A], why: NO_RECORD.into() },
        },
    }
}

/// From a whole-flash image. A unit is a board only on an exact match of
/// its boot region (`backup::boot`), which nothing writes, so it holds with
/// Rockbox on it too; its firmware then says stock (which version) or
/// Rockbox. Another board's stock firmware, stock rockslop doesn't know, or
/// a boot region it doesn't know make an unknown player: the older markers
/// (the device record, the table's layout) only say what it looks like. The
/// TS17 family has no boot list yet: its model text decides.
pub fn from_image(kind: Kind, img: &[u8]) -> Ident {
    let stock = backup::is_stock(kind, img);
    let rockbox = !stock && backup::rockbox_in(kind, img);
    let what = if stock {
        "stock"
    } else if rockbox {
        "Rockbox on it"
    } else {
        "firmware that is neither whole stock nor Rockbox"
    };
    let unknown = if stock { "stock firmware rockslop doesn't know" } else { what };
    let none = |why: String| Ident { kind, boards: Vec::new(), why };
    match backup::boot(kind, img) {
        // (its flash layout names it, whatever its firmware is, and only
        // the image for that layout can go on it)
        Boot::Is(Board::Mp230) => Ident { kind, boards: vec![Board::Mp230], why: format!("its own firmware is the {}; {what}, told by its boot loader and partition table", if backup::is_k177(img) { "K177" } else { "MP230" }) },
        // (its look, its keys and its owner would all say YP3-A)
        _ if stock && new_loader(kind, img) && signs(img) == Some(true) => {
            Ident { kind, boards: vec![Board::Yp3A2], why: "a stock version rockslop hasn't seen, set up for the YP3-A2".into() }
        }
        // (as told by its stock's three signs, its record gone)
        _ if stock && new_loader(kind, img) && set_up(img).fits() == Some(Board::Yp3T24ms) => {
            Ident { kind, boards: vec![Board::Yp3T24ms], why: "a stock version rockslop hasn't seen, set up for the YP3-T24MS".into() }
        }
        // (its table names it, unless another model's stock was put on it; its
        // own stock isn't on `KNOWN`)
        Boot::Is(Board::Yp3B27) if !stock || set_up(img).fits().is_none() => {
            Ident { kind, boards: vec![Board::Yp3B27], why: format!("{what}, the YP3-B27's boot loader and partition table") }
        }
        _ if new_loader(kind, img) && set_up(img).other() == Some(Board::Yp3B27) => {
            Ident { kind, boards: vec![Board::Yp3B27], why: "a stock version rockslop hasn't seen, set up for the YP3-B27".into() }
        }
        // (its device record may be the YP3-B27's too: it names neither)
        _ if new_loader(kind, img) && m800(img) => {
            let why = if stock { "a stock version rockslop hasn't seen, set up for the YP3-M800".into() } else { format!("{what}, over a YP3-M800's stock") };
            Ident { kind, boards: vec![Board::Yp3M800], why }
        }
        // a boot loader rockslop knows, and only its stock is new. The device
        // record says which model, or its owner does (`ask_model`)
        _ if new_version(kind, img) => {
            let id = from_settings(kind, flag_unit(kind, img));
            let len = super::flag::firm_len(super::flag::table_of(kind, img)).unwrap_or(0);
            let like = match len {
                T24M_LEN => ", the length the YP3-T24M's has",
                _ if cpr_table(kind, img) => ", the YP3-CPR's, which has touch keys on the front",
                _ => "",
            };
            let new = format!("{what}, a stock version rockslop hasn't seen (firmware length 0x{len:x}{like})");
            // its set-up is another model's than its record says: neither is
            // believed, its owner is asked
            match set_up(img).fits() {
                Some(b) if !id.told().is_empty() && !id.told().contains(&b) => none(format!("{new}, {}, but set up for the {}", id.why, b.name())),
                _ => Ident { kind, boards: id.told().to_vec(), why: format!("{new}, {}", id.why) },
            }
        }
        Boot::Is(b) => match backup::known(kind, img) {
            Some((s, v)) if s == b => Ident { kind, boards: vec![b], why: format!("stock {v}") },
            Some((s, v)) => none(format!("the {}'s boot loader and partition table, the {}'s firmware ({v})", b.name(), s.name())),
            None if rockbox => Ident { kind, boards: vec![b], why: format!("Rockbox on it, the {}'s boot loader and partition table", b.name()) },
            None => none(format!("the {}'s boot loader and partition table, {unknown}", b.name())),
        },
        // a build more than one board runs: the unit can't say which
        Boot::Shared(bs) => match backup::known(kind, img) {
            Some((s, v)) if bs.contains(&s) => Ident { kind, boards: bs.clone(), why: format!("stock {v}, which the {} share", names(&bs)) },
            Some((s, v)) => none(format!("the {}'s boot loader and partition table, the {}'s firmware ({v})", names(&bs), s.name())),
            None if rockbox => Ident { kind, boards: bs.clone(), why: format!("Rockbox on it, a boot loader and partition table the {} share", names(&bs)) },
            None => none(format!("the {}'s boot loader and partition table, {unknown}", names(&bs))),
        },
        Boot::Unknown => none(format!(
            "{what}, {}: another model, or a stock version it hasn't seen{}",
            super::prints::new_part(kind, img),
            looks_like(kind, img)
        )),
        Boot::Unchecked => {
            if let Some((board, version)) = backup::known(kind, img) {
                return Ident { kind, boards: vec![board], why: format!("stock {version}") };
            }
            // the model text names it, stock or not
            let id = lark(ts17::model_in_cells(img).as_deref());
            Ident { why: format!("{what}, {}", id.why), ..id }
        }
    }
}

/// The unit's own sectors of an image (the device record is there).
fn flag_unit(kind: Kind, img: &[u8]) -> &[u8] {
    let (a, b) = kind.geometry().unit;
    img.get(a as usize..b as usize).unwrap_or(&[])
}

/// The FIRM length of the one YP3-T24M seen: a hint for the log, no proof
/// (a table names the stock installed last).
const T24M_LEN: u32 = 0x1c7488;

/// A boot loader rockslop knows, with a partition table it doesn't.
fn new_loader(kind: Kind, img: &[u8]) -> bool {
    kind == Kind::Yp3 && backup::boot(kind, img) == Boot::Unknown && backup::known_loader(img)
}

/// What stock in the firmware window sets up, as far as it can be found
/// there: signs of the board that stock was built for (F-0327, F-0328).
/// (Rockbox writes over some or all of it.)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SetUp {
    /// the charge setting, mA
    pub charge: Option<u32>,
    /// the key ladder's table: each key's upper limit, then 0s
    pub keys: Option<Limits>,
    /// the panel's reset on GPIO1.4 (else GPIO1.10)
    pub reset4: Option<bool>,
}

pub type Limits = [u32; 16];

/// A key table's limits, as in `SetUp`. (Rows side by side with one key
/// number are one: so are two that are no key.)
const fn limits<const N: usize>(of: [u32; N]) -> Limits {
    let (mut l, mut i) = ([0; 16], 0);
    while i < N {
        l[i] = of[i];
        i += 1;
    }
    l
}

/// Each model's set-up in its own stock: charge setting, key table, panel
/// reset on GPIO1.4. All the limits count: four boards start with 0x150.
const SET_UPS: [(Board, u32, Limits, bool); 10] = [
    (Board::Yp3, 150, limits([0x5c0, 0xc90, 0xd00, 0xf50, 0xff0]), false),
    (Board::Yp3S, 200, limits([0x150, 0x250, 0x5a0, 0x850, 0xb90, 0xfe0]), false),
    (Board::Yp3A, 300, limits([0x50, 0x250, 0x410, 0x6a0, 0x860, 0x900, 0xb10, 0xf00]), false),
    // (a later build of its stock, with more rows: rockbox issue 75)
    (Board::Yp3A, 300, limits([0x50, 0x250, 0x410, 0x6a0, 0x860, 0x900, 0xb10, 0xb30, 0xea0, 0xf00]), false),
    (Board::Yp3A2, 200, limits([0x200, 0x5a0, 0xa50, 0xd00, 0xfe0]), true),
    (Board::Yp3V, 150, limits([0x590, 0x690, 0x900, 0xc90, 0xf00]), false),
    (Board::Yp3C, 150, limits([0x250, 0x380, 0x700, 0x900, 0xb90, 0xd90, 0xff0]), false),
    (Board::Yp3T28m, 300, limits([0x390, 0xc90, 0xd00, 0xf40, 0xff0]), false),
    (Board::Yp3T24ms, 300, limits([0x150, 0x790, 0xd00, 0xf00, 0xff0]), false),
    (Board::Yp3M800, 150, limits([0x150, 0x490, 0xd00, 0xf00, 0xfe0]), false),
];

/// The same for a board whose stock was only seen in its maker's update file
/// (the YP3-B27, F-0333 to F-0335): the one player read had Rockbox on it.
const OTHERS: [(Board, u32, Limits, bool); 1] = [(Board::Yp3B27, 150, limits([0x150, 0x490, 0xd00, 0xf50, 0xfe0]), false)];

pub fn set_up(img: &[u8]) -> SetUp {
    // (the boot loader has the same run of pads, on every board: never there)
    let (a, b) = (super::yp3::firmware_at(img), Kind::Yp3.geometry().writable.1);
    let Some(firm) = img.get(a as usize..b as usize) else { return SetUp::default() };
    let after = |run: &[u8]| -> Vec<usize> { firm.windows(run.len()).enumerate().filter(|(_, w)| *w == run).map(|(i, _)| i + run.len()).collect() };
    let word = |at: usize| firm.get(at..at + 4).map(|w| u32::from_le_bytes(w.try_into().unwrap()));
    let reset = after(&[0x00, 0x0e, 0x03, 0x00, 0x00, 0x16, 0x03, 0x00, 0x00, 0x1e, 0x03, 0x00]).into_iter().filter(|at| at % 4 == 0).find_map(|at| {
        // GPIO3.10's word follows, or comes after one more; then the reset's
        let k = (0..2).find(|k| word(at + 4 * k) == Some(0x35600))?;
        match word(at + 4 * k + 4)? {
            0x120cb => Some(true),
            0x150cb => Some(false),
            _ => None,
        }
    });
    // rows of upper limit, key, flag; rows side by side for one key are one
    let keys = after(&[0x00, 0xb0, 0x71, 0x0b, 0x38, 0x04, 0x00, 0x00]).into_iter().find_map(|at| {
        let (mut l, mut n, mut last) = ([0; 16], 0, None);
        for i in 0..16 {
            let (limit, key) = (word(at + 12 * i)?, word(at + 12 * i + 4)?);
            // (the table ends, or never was one)
            if limit >= 0x1000 || n > 0 && limit <= l[n - 1] || limit == 0 {
                break;
            }
            n += (last != Some(key)) as usize;
            (l[n - 1], last) = (limit, Some(key));
        }
        (n > 0).then_some(l)
    });
    let charge = match after(&[0x02, 0x01, 0x01, 0x00, 0x01, 0x00, 0x02, 0x02])[..] {
        [at] => word(at).filter(|c| [150_000, 200_000, 300_000].contains(c)).map(|c| c / 1000),
        _ => None,
    };
    SetUp { charge, keys, reset4: reset }
}

impl SetUp {
    /// The model all three signs fit. It says which stock is there, not what
    /// the board is: one build may turn up on two boards.
    pub fn fits(&self) -> Option<Board> {
        self.of(&SET_UPS)
    }

    /// The other board they fit, one no build is for.
    pub fn other(&self) -> Option<Board> {
        self.of(&OTHERS)
    }

    fn of<T: Copy>(&self, all: &[(T, u32, Limits, bool)]) -> Option<T> {
        let its = (self.charge?, self.keys?, self.reset4?);
        all.iter().find(|s| its == (s.1, s.2, s.3)).map(|s| s.0)
    }

    /// For a report.
    pub fn say(&self) -> String {
        let or = |v: Option<String>| v.unwrap_or("not found".into());
        format!(
            "charge {}, key limits {}, panel reset {}: {}",
            or(self.charge.map(|c| format!("{c} mA"))),
            or(self.keys.map(|l| l.iter().take_while(|l| **l > 0).map(|l| format!("{l:03x}")).collect::<Vec<_>>().join(" "))),
            or(self.reset4.map(|r| if r { "GPIO1.4" } else { "GPIO1.10" }.into())),
            self.fits().or(self.other()).map_or("no one model's".into(), |b| format!("as the {}'s", b.name()))
        )
    }
}

/// Whose stock Rockbox was put over, where it left no key table: runs of
/// pad words that only the YP3-M800's and the YP3-B27's have (the touch key
/// chip's two), and of the two only the YP3-M800's (its card's six; F-0362).
/// Only past where Rockbox's image ends: its own tables have the second run.
fn left_behind(img: &[u8]) -> Option<Board> {
    const ROCKBOX_END: usize = 0x150000;
    let firm = img.get(ROCKBOX_END..Kind::Yp3.geometry().writable.1 as usize)?;
    let has = |run: &[u32]| {
        let run: Vec<u8> = run.iter().flat_map(|w| w.to_le_bytes()).collect();
        firm.windows(run.len()).step_by(4).any(|w| w == run)
    };
    if !has(&[0x130c0, 0x13080]) {
        return None;
    }
    Some(if has(&[0x32598, 0x3359b, 0x33d9b, 0x3459b, 0x34d9b, 0x32d90]) { Board::Yp3M800 } else { Board::Yp3B27 })
}

/// The YP3-M800 or the YP3-B27 by the stock on it, all three signs of it;
/// once Rockbox is over that and no flag holds, by what is left.
fn touch_keys(img: &[u8]) -> Option<Board> {
    let s = set_up(img);
    if let Some(b) = s.fits().or(s.other()) {
        return [Board::Yp3M800, Board::Yp3B27].contains(&b).then_some(b);
    }
    let gone = s.keys.is_none() && !backup::is_stock(Kind::Yp3, img) && super::flag::on(Kind::Yp3, img).is_none();
    gone.then(|| left_behind(img)).flatten()
}

fn m800(img: &[u8]) -> bool {
    touch_keys(img) == Some(Board::Yp3M800)
}

/// Whether a YP3-family player has the YP3-B27's stock on it, or did.
pub fn b27(kind: Kind, img: &[u8]) -> bool {
    kind == Kind::Yp3 && touch_keys(img) == Some(Board::Yp3B27)
}

/// Whether stock in the firmware window is set up for a YP3-A2: its panel's
/// reset pin (which no other board's stock on file has), its keys and its
/// charge setting. None: not that pin, or no such set-up there; Some(false):
/// the pin without the rest, another board.
fn signs(img: &[u8]) -> Option<bool> {
    let s = set_up(img);
    s.reset4?.then(|| s.fits() == Some(Board::Yp3A2))
}

/// Stock whose three signs are all there and are no model's: another board,
/// also when its device record is a YP3's (the YP3-B27's stock takes the
/// YP3's version numbers; its record isn't known). A touchscreen's
/// record still names those: a YP3-T24M's signs aren't known. Nor is a
/// YP3-T24MS's only a new version of a model its owner could name.
fn no_ones(img: &[u8]) -> bool {
    let s = set_up(img);
    let all = s.charge.is_some() && s.keys.is_some() && s.reset4.is_some();
    all && s.fits().is_none_or(|b| b == Board::Yp3T24ms) && !from_settings(Kind::Yp3, flag_unit(Kind::Yp3, img)).told().iter().any(|b| b.touch())
}

/// Whether a YP3-family player is only a stock version rockslop hasn't
/// seen: its boot loader is one it knows, and its partition table, which
/// isn't, has a FIRM where every model's is. Not with a device record of a
/// model rockslop doesn't know: that is another board.
pub fn new_version(kind: Kind, img: &[u8]) -> bool {
    new_loader(kind, img)
        && signs(img).is_none()
        && super::yp3::entries(img).iter().any(|e| &e.0 == b"FIRM" && e.1 == kind.geometry().writable.0)
        && (m800(img) || set_up(img).other() == Some(Board::Yp3B27) || !b27(kind, img) && !no_ones(img) && record_known(img))
}

/// The partition table (up to FIRM's length, 0x1b0d88) of the YP3-CPR: a
/// YP3-S's screen, but touch keys on the front, which Rockbox doesn't read
/// (rockbox issues 69 and 70, one player). Nobody has its flash yet, so
/// whether a YP3-S has this table too isn't known: one whose Right key is
/// seen is taken for a new version like any other.
const CPR_TABLE: &str = "cd38cdb0f3828ac8990612d50340591b5bd63e72540ef1114721b328e9c4a8a1";

/// Whether a player has the YP3-CPR's partition table.
pub fn cpr_table(kind: Kind, img: &[u8]) -> bool {
    new_version(kind, img) && img.get(0xD000..0xD01C).is_some_and(|t| backup::digest(t) == CPR_TABLE)
}

/// The refusal for an MP230 or K177 whose Up key reads where theirs isn't.
/// The user may go ahead anyway.
pub fn up_elsewhere() -> String {
    err!(
        E312,
        "this player's Up key reads at another level than a YP3-A3's: it may be another player inside, and in Rockbox Up may act as Down. Nothing was written"
    )
}

/// The refusal for a K177 with its stock whose Up key nobody pressed.
pub fn no_up() -> String {
    err!(E314, "rockslop has to check this player's Up key first, and saw no press of it. Nothing was written. Install again, and press Up once when asked")
}

/// The refusal for a YP3-CPR. The user may go ahead anyway, as a YP3-S.
pub fn front_keys() -> String {
    err!(
        E309,
        "this is a YP3-CPR: Rockbox can't read its front touch keys yet, so you couldn't use the menus. TRIAGE IT helps to get them working. If Rockbox is on it already, RETURN TO STOCK. Nothing was written"
    )
}

/// A boot loader and partition table rockslop lists, with stock it
/// doesn't: another build of the same length, or one listed by its table
/// alone. Two models can share a table, so it doesn't say which: the model
/// its device record gives, if any, for an install to go on or ask.
pub fn new_stock(kind: Kind, img: &[u8]) -> Option<Vec<Board>> {
    let new = kind == Kind::Yp3
        && backup::boot(kind, img) != Boot::Is(Board::Mp230)
        && matches!(backup::boot(kind, img), Boot::Is(_) | Boot::Shared(_))
        && backup::known(kind, img).is_none()
        && backup::is_stock(kind, img)
        && signs(img).is_none();
    if new && m800(img) {
        return Some(vec![Board::Yp3M800]);
    }
    // (listed by its table alone, and that is no other model's)
    if new && backup::boot(kind, img) == Boot::Is(Board::Yp3B27) && set_up(img).fits().is_none() {
        return Some(vec![Board::Yp3B27]);
    }
    (new && !no_ones(img) && record_known(img)).then(|| from_settings(kind, flag_unit(kind, img)).told().to_vec())
}

/// The device record in a YP3-family image.
pub fn record_of(img: &[u8]) -> Option<String> {
    device_record(flag_unit(Kind::Yp3, img))
}

/// No device record, or one of a model rockslop knows.
fn record_known(img: &[u8]) -> bool {
    record_of(img).is_none_or(|t| ["T90026", "90026", "T90008", "T90013", "T90209", "90225"].contains(&t.as_str()))
}

/// Whether a YP3-family player has a touchscreen, as far as its flash
/// tells: by its device record, else by a partition table rockslop knows,
/// else by what its stock sets up.
pub fn has_touch(img: &[u8]) -> Option<bool> {
    let table = super::flag::table_of(Kind::Yp3, img);
    match device_record(flag_unit(Kind::Yp3, img)).as_deref() {
        Some("T90008" | "T90013") => Some(true),
        Some("T90026" | "90026" | "T90209" | "90225") => Some(false),
        _ => backup::boards_of_table(Kind::Yp3, table).first().copied().or_else(|| set_up(img).fits()).map(Board::touch),
    }
}

/// The refusal for a model with no Rockbox package yet: no release will do.
pub fn no_port(b: Board) -> String {
    err!(
        E159,
        "the {} isn't supported yet: no Rockbox package is for it. Its port is followed in {}/{}. Nothing was written",
        b.name(),
        crate::ISSUES,
        b.port_issue().unwrap_or_default()
    )
}

/// "YP3 and YP3-A".
fn names(bs: &[Board]) -> String {
    bs.iter().map(|b| b.name()).collect::<Vec<_>>().join(" and ")
}

/// What the older markers say an unknown unit looks like, for its message.
fn looks_like(kind: Kind, img: &[u8]) -> String {
    let hint = match kind {
        Kind::Yp4 => sl6806(img),
        Kind::Ts17 => lark(ts17::model_in_cells(img).as_deref()),
        Kind::Yp3 => from_settings(kind, flag_unit(kind, img)),
    };
    if b27(kind, img) {
        return format!(" (it is set up as a {})", Board::Yp3B27.name());
    }
    match hint.boards.as_slice() {
        [] => format!(" ({})", hint.why),
        bs => format!(" (it looks like the {}: {})", bs.iter().map(|b| b.name()).collect::<Vec<_>>().join(" or "), hint.why),
    }
}

/// The model a whole-flash image comes from, if it tells.
pub fn of_image(kind: Kind, img: &[u8]) -> Option<Board> {
    match from_image(kind, img).boards[..] {
        [b] => Some(b),
        _ => None,
    }
}

/// The sectors that fingerprint the unit an image comes from.
pub fn unit_of(kind: Kind, img: &[u8]) -> (u32, u32) {
    match kind {
        Kind::Ts17 => lark(ts17::model_in_cells(img).as_deref()).boards.first().map_or(kind.geometry().unit, |b| b.unit()),
        Kind::Yp3 | Kind::Yp4 => kind.geometry().unit,
    }
}

/// The refusal for a player rockslop doesn't know (the user may go ahead).
pub fn unknown(id: &Ident) -> String {
    err!(
        E158,
        "rockslop doesn't know this player ({}): it may be another model in the {} family. Nothing was written",
        id.why,
        id.kind.name()
    )
}

/// Whether a package listing `boards` may go on a unit identified as `id`:
/// every board it could be must be listed. `Err(None)`: an unknown player
/// (the user may go ahead anyway); `Err(Some(board))`: one it isn't for.
pub fn fits(boards: &[String], id: &Ident) -> Result<(), Option<Board>> {
    if id.boards.is_empty() {
        return Err(None);
    }
    match id.boards.iter().find(|b| !boards.iter().any(|x| x == b.id())) {
        Some(b) => Err(Some(*b)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(name: &str) -> Vec<u8> {
        let mut s = store(name);
        s.resize(0x4000, 0xff);
        s
    }

    /// The probe's two sectors: the table's header names a known stock
    /// build's board (its FIRM length), whatever the device record says;
    /// an unknown one leaves the record to hint.
    #[test]
    fn probe_reads_the_table_first() {
        let table = |len: u32| {
            let mut t = vec![0xffu8; 0x1000];
            t[..0x10].copy_from_slice(&[3, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            t[0x10..0x14].copy_from_slice(b"FIRM");
            t[0x14..0x18].copy_from_slice(&0xE000u32.to_le_bytes());
            t[0x18..0x1C].copy_from_slice(&len.to_le_bytes());
            t
        };
        let none = vec![0xff; 0x4000];
        let yp3 = settings("T90026");
        for (len, b) in [
            (0x192B18, Board::Yp3),
            (0x192570, Board::Yp3), // the Genai GN-408
            (0x194880, Board::Yp3), // rockbox issue 61
            (0x174190, Board::Yp3S),
            (0x174270, Board::Yp3S),
            (0x1713A8, Board::Yp3S), // rockslop#6
            (0x174158, Board::Yp3S), // rockbox issue 55
            (0x1B9550, Board::Yp3A),
            (0x1B1A00, Board::Yp3A),
            (0x1B1D40, Board::Yp3A), // rockbox issue 56
            (0x1B1B28, Board::Yp3A),
            (0x194B40, Board::Yp3C),
            (0x1C7450, Board::Yp3T28m),
            (0x17B6F8, Board::Yp3V),
            (0x192868, Board::Yp3C), // rockbox issue 60
        ] {
            let id = from_probe(Kind::Yp3, &table(len), &none);
            assert_eq!(id.boards, [b], "FIRM length 0x{len:x}");
            assert_eq!(id.why, format!("the {}'s partition table", b.name()));
        }
        // a build the YP3 and the YP3-A both carry (rockslop issue 17):
        // neither, whatever the record says; the pick decides
        for s in [&none, &yp3] {
            let id = from_probe(Kind::Yp3, &table(0x178418), s);
            assert_eq!(id.boards, [Board::Yp3, Board::Yp3A]);
            assert_eq!(id.why, "a partition table the YP3 and YP3-A share");
            assert_eq!(fits(&["yp3".into(), "yp3-s".into(), "yp3-a".into(), "yp3-v".into()], &id), Ok(()));
        }
        // never the YP3-A it looks like, whatever its record says
        for s in [&none, &yp3] {
            assert_eq!(from_probe(Kind::Yp3, &table(0x1CB8C0), s).boards, [Board::Yp3A2]);
        }
        // an unknown build: the record, or no record
        assert_eq!(from_probe(Kind::Yp3, &table(0x180000), &yp3).boards, [Board::Yp3]);
        assert_eq!(from_probe(Kind::Yp3, &table(0x180000), &none).boards, [Board::Yp3S, Board::Yp3A]);
        assert_eq!(from_probe(Kind::Yp3, &[], &none).boards, [Board::Yp3S, Board::Yp3A]);
    }

    #[test]
    fn device_records() {
        let yp3 = settings("T90026");
        assert_eq!(device_record(&yp3).as_deref(), Some("T90026"));
        assert_eq!(from_settings(Kind::Yp3, &yp3).boards, [Board::Yp3]);
        let t28m = settings("T90008");
        assert_eq!(from_settings(Kind::Yp3, &t28m).boards, TOUCH);
        // another T-number: unknown, not a match
        let other = settings("T90099");
        assert!(!from_settings(Kind::Yp3, &other).known());
        // other characters before it, and the YP3's name without its T
        let later = settings("90026");
        assert_eq!(from_settings(Kind::Yp3, &later).boards, [Board::Yp3]);
        // rockbox issue 65's board: a name that is no model's
        let new = settings("YP3");
        assert_eq!(device_record(&new).as_deref(), Some("YP3"));
        assert!(!from_settings(Kind::Yp3, &new).known());
        // replaced by a later one; a store that ends in the middle of one
        let mut old = settings("T90099");
        old[12 + 5 + 1 + 2] = 0xfe;
        assert_eq!(device_record(&old), None);
        assert_eq!(device_record(&settings("T90026")[..90]), None);
        assert_eq!(from_settings(Kind::Yp3, &settings("90225")).boards, [Board::Yp3V]);
        // none (the YP3-S and YP3-A have none)
        assert_eq!(from_settings(Kind::Yp3, &vec![0xff; 0x4000]).boards, [Board::Yp3S, Board::Yp3A]);
    }

    #[test]
    fn lark_models() {
        assert_eq!(lark(Some("xlx_58209_TS17_01")).boards, [Board::Ts17]);
        assert_eq!(lark(Some("xlx_TS28")).boards, [Board::Ts28]);
        assert!(!lark(Some("xlx_TS28_X")).known(), "the TS28's text is whole, or a suffix");
        assert!(!lark(Some("xlx_TS170")).known());
        assert!(!lark(None).known());
        // from a dump (the NOR's raw cells, as backups keep them), with
        // Rockbox in it: the model text still names it, and the TS28's
        // per-unit sectors are its own
        for (name, board) in [(&b"xlx_58209_TS17_01"[..], Board::Ts17), (b"xlx_TS28", Board::Ts28)] {
            let mut img = vec![0xffu8; Kind::Ts17.geometry().size as usize];
            let mut field = vec![0u8; 0x40];
            field[0x18..0x18 + name.len()].copy_from_slice(name);
            img[0x1320..0x1360].copy_from_slice(&crate::device::rdm::Rdm::new().encode(&field, crate::device::rdm::XIP_RUN));
            img[0x20000..0x20007].copy_from_slice(b"Rockbox");
            let id = from_image(Kind::Ts17, &img);
            assert_eq!(id.boards, [board], "{}", id.why);
            assert!(id.why.starts_with("Rockbox on it, model"), "{}", id.why);
            assert_eq!(unit_of(Kind::Ts17, &img), board.unit());
        }
        assert_eq!(Board::kind_of_target("ts28"), Some(Kind::Ts17));
        assert_eq!(Board::kind_of_target("yp3"), Some(Kind::Yp3));
        assert_eq!(Board::kind_of_target("yp3-s"), None, "not a target");
        let ts28 = vec!["ts28".to_string()];
        let id = Ident { kind: Kind::Ts17, boards: vec![Board::Ts17], why: String::new() };
        assert_eq!(fits(&ts28, &id), Err(Some(Board::Ts17)));
    }

    #[test]
    fn packages_fit_boards() {
        let old = vec!["yp3".to_string()];
        let merged: Vec<String> = ["yp3", "yp3-s", "yp3-a"].map(String::from).to_vec();
        let id = |b: &[Board]| Ident { kind: Kind::Yp3, boards: b.to_vec(), why: String::new() };
        assert_eq!(fits(&old, &id(&[Board::Yp3])), Ok(()));
        assert_eq!(fits(&old, &id(&[Board::Yp3S, Board::Yp3A])), Err(Some(Board::Yp3S)));
        assert_eq!(fits(&merged, &id(&[Board::Yp3S, Board::Yp3A])), Ok(()));
        assert_eq!(fits(&merged, &id(&[Board::Yp3T28m])), Err(Some(Board::Yp3T28m)));
        assert_eq!(fits(&merged, &id(&[])), Err(None));
    }
}

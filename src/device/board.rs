//! Which player model a unit is. A family ([`Kind`]: one boot ROM
//! protocol, one flash layout) can hold several boards that look alike on
//! USB: the YP3, YP3-S, YP3-A and YP3-T28M all show the same ROM, serial
//! and bootloader. What tells them apart is in their flash:
//!
//! - the stock firmware, by the SHA-256 of the firmware window (the same
//!   on every unit of a board and version): this decides;
//! - the settings sector's device record (`CBKJ01MP3...T90026...`): a
//!   hint only (seen on one unit per board, and stock rewrites the sector);
//!   a T-number rockslop doesn't know makes the unit unknown.
//!
//! Once Rockbox is on a unit only the record is left: a YP3-S and a YP3-A
//! then look the same, which is fine where one image serves both.

use super::backup;
use super::Kind;
use crate::err;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Board {
    Yp3,
    Yp3S,
    Yp3A,
    Yp3T28m,
    Ts17,
}

impl Board {
    pub const ALL: [Board; 5] = [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Yp3T28m, Board::Ts17];

    /// As packages list it (`boards=yp3,yp3-s`) and the website names it.
    pub fn id(self) -> &'static str {
        match self {
            Board::Yp3 => "yp3",
            Board::Yp3S => "yp3-s",
            Board::Yp3A => "yp3-a",
            Board::Yp3T28m => "yp3-t28m",
            Board::Ts17 => "ts17",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Board::Yp3 => "YP3",
            Board::Yp3S => "YP3-S",
            Board::Yp3A => "YP3-A",
            Board::Yp3T28m => "YP3-T28M",
            Board::Ts17 => "TS17",
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Board::Yp3 | Board::Yp3S | Board::Yp3A | Board::Yp3T28m => Kind::Yp3,
            Board::Ts17 => Kind::Ts17,
        }
    }

    pub fn from_id(id: &str) -> Option<Board> {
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

impl Ident {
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

/// The settings sector's device record, if it has one ("T90026").
pub fn device_record(settings: &[u8]) -> Option<String> {
    let at = settings.windows(6).position(|w| w == b"CBKJ01")?;
    let rec = &settings[at..settings.len().min(at + 96)];
    let text: String = rec.iter().take_while(|c| (0x20..0x7f).contains(*c)).map(|&c| c as char).collect();
    text.split('-').find(|t| t.len() == 6 && t.starts_with('T') && t[1..].bytes().all(|c| c.is_ascii_digit())).map(str::to_string)
}

/// From the settings sector alone (a quick look at probe time).
pub fn from_settings(kind: Kind, settings: &[u8]) -> Ident {
    match kind {
        Kind::Ts17 => Ident { kind, boards: vec![Board::Ts17], why: "download mode".into() },
        Kind::Yp3 => match device_record(settings).as_deref() {
            Some("T90026") => Ident { kind, boards: vec![Board::Yp3], why: "device record T90026".into() },
            Some("T90008") => Ident { kind, boards: vec![Board::Yp3T28m], why: "device record T90008".into() },
            Some(t) => Ident { kind, boards: Vec::new(), why: format!("device record {t}") },
            None => Ident { kind, boards: vec![Board::Yp3S, Board::Yp3A], why: "no device record".into() },
        },
    }
}

/// From a whole-flash image: known stock firmware decides; with Rockbox on
/// it, the record; stock rockslop doesn't know, without a record it knows,
/// is an unknown player.
pub fn from_image(kind: Kind, img: &[u8]) -> Ident {
    let (a, b) = kind.geometry().unit;
    let hint = from_settings(kind, img.get(a as usize..b as usize).unwrap_or(&[]));
    if let Some((board, version)) = backup::known(kind, img) {
        return Ident { kind, boards: vec![board], why: format!("stock {version}") };
    }
    if !backup::is_stock(kind, img) {
        return Ident { why: format!("Rockbox on it, {}", hint.why), ..hint };
    }
    let why = format!("unknown stock firmware, {}", hint.why);
    match hint.boards.as_slice() {
        // the record names one board: stock rockslop hasn't seen yet
        [one] => Ident { why, boards: vec![*one], kind },
        _ => Ident { kind, boards: Vec::new(), why },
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

    fn settings(rec: &[u8]) -> Vec<u8> {
        let mut s = vec![0xffu8; 0x4000];
        s[0x2e..0x2e + rec.len()].copy_from_slice(rec);
        s
    }

    #[test]
    fn device_records() {
        let yp3 = settings(b"CBKJ01MP3---MP3-------T90026----------D5B2C10030CF644520--------U");
        assert_eq!(device_record(&yp3).as_deref(), Some("T90026"));
        assert_eq!(from_settings(Kind::Yp3, &yp3).boards, [Board::Yp3]);
        let t28m = settings(b"CBKJ01MP3---MP3-------T90008----------D5B1C1000EEF999684");
        assert_eq!(from_settings(Kind::Yp3, &t28m).boards, [Board::Yp3T28m]);
        // another T-number: unknown, not a match
        let other = settings(b"CBKJ01MP3---MP3-------T90099----------D5B1C1000EEF999684");
        assert!(!from_settings(Kind::Yp3, &other).known());
        // none (the YP3-S and YP3-A have none)
        assert_eq!(from_settings(Kind::Yp3, &settings(b"")).boards, [Board::Yp3S, Board::Yp3A]);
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

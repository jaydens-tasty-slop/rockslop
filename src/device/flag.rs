//! The model flag: which YP3-family model a unit is, written into its
//! flash for Rockbox to trust before it guesses. One Rockbox package runs
//! on every model of the family, so the flash is the only place the model
//! the user chose can go.
//!
//! One record at the start of the sector 0x1FB000 (the rest stays erased),
//! little-endian, 0x24 bytes: "RSLPFLAG", a u16 version (1), a u8 how the
//! model was decided, a zero byte, the u32 FIRM length the partition
//! table holds (0xD018) when it was written, the model's id (16 bytes,
//! NUL-padded), and the CRC-32 of the first 0x20 bytes. Stock firmware
//! reflashed by another tool changes the FIRM length, which retires the
//! flag. Format agreed with the Rockbox side (2026-12-16, 12-18).

use super::board::Board;
use super::yp3::{crc32, SECTOR as SIZE, TABLE, WRITABLE};
use super::Kind;

/// Where the flag's sector is: the last of the writable window, below the
/// settings sector.
pub const SECTOR: u32 = WRITABLE.1 - SIZE;
pub const END: u32 = WRITABLE.1;
const LEN: usize = 0x24;
const MAGIC: &[u8; 8] = b"RSLPFLAG";
const VERSION: u16 = 1;

/// How the model was decided.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    /// the stock firmware on it is known for this model alone
    Known = 1,
    /// the key test said so and the owner confirmed
    Tested = 2,
    /// picked in the app, with no key test result to go by
    Gui = 3,
    /// named on the command line (`flash yp3-a`, `board-flag set`)
    Cli = 4,
}

impl How {
    fn from_byte(b: u8) -> Option<How> {
        [How::Known, How::Tested, How::Gui, How::Cli].into_iter().find(|h| *h as u8 == b)
    }

    pub fn text(self) -> &'static str {
        match self {
            How::Known => "known stock build",
            How::Tested => "key test, confirmed",
            How::Gui => "picked in the app",
            How::Cli => "named on the command line",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Flag {
    pub board: Board,
    pub how: How,
    /// the FIRM partition's length when it was written
    pub firm: u32,
}

/// What a flag sector holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reading {
    Erased,
    /// data that is no flag (rockslop issue 9's YP3 keeps some there)
    Other,
    Flag(Flag),
}

/// The FIRM partition's length, from the partition table sector (or an
/// image from 0xD000 on).
pub fn firm_len(table: &[u8]) -> Option<u32> {
    let word = |a: usize| table.get(a..a + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    (table.get(0x10..0x14)? == b"FIRM").then(|| word(0x18)).flatten()
}

/// The table sector of a whole-flash image.
pub fn table_of(img: &[u8]) -> &[u8] {
    img.get(TABLE as usize..(TABLE + SIZE) as usize).unwrap_or(&[])
}

/// The flag sector of a whole-flash image.
pub fn sector_of(img: &[u8]) -> &[u8] {
    img.get(SECTOR as usize..END as usize).unwrap_or(&[])
}

impl Flag {
    /// The whole sector: the record, then erased flash.
    pub fn encode(&self) -> Vec<u8> {
        let mut s = vec![0xffu8; SIZE as usize];
        s[..8].copy_from_slice(MAGIC);
        s[8..10].copy_from_slice(&VERSION.to_le_bytes());
        s[10] = self.how as u8;
        s[11] = 0;
        s[12..16].copy_from_slice(&self.firm.to_le_bytes());
        s[16..0x20].fill(0);
        let id = self.board.id().as_bytes();
        s[16..16 + id.len()].copy_from_slice(id);
        let crc = crc32(&s[..0x20]);
        s[0x20..LEN].copy_from_slice(&crc.to_le_bytes());
        s
    }

    /// A record that checks out (magic, version, CRC, a family model, a
    /// known `how`): says nothing of whether it still fits the firmware.
    pub fn decode(sector: &[u8]) -> Option<Flag> {
        let r = sector.get(..LEN)?;
        let word = |a: usize| u32::from_le_bytes([r[a], r[a + 1], r[a + 2], r[a + 3]]);
        if &r[..8] != MAGIC || r[8..10] != VERSION.to_le_bytes() || word(0x20) != crc32(&r[..0x20]) {
            return None;
        }
        let id = &r[16..0x20];
        let id = std::str::from_utf8(&id[..id.iter().position(|&c| c == 0).unwrap_or(id.len())]).ok()?;
        let board = Board::from_id(id).filter(|b| b.kind() == Kind::Yp3)?;
        Some(Flag { board, how: How::from_byte(r[10])?, firm: word(12) })
    }

    /// Whether the firmware is still the one it was written for.
    pub fn current(&self, table: &[u8]) -> bool {
        firm_len(table) == Some(self.firm)
    }
}

pub fn read(sector: &[u8]) -> Reading {
    match Flag::decode(sector) {
        Some(f) => Reading::Flag(f),
        None if sector.iter().all(|&b| b == 0xff) => Reading::Erased,
        None => Reading::Other,
    }
}

/// What the probe and `board-flag show` say of a sector.
pub fn describe(sector: &[u8], table: &[u8]) -> String {
    match read(sector) {
        Reading::Erased => "none".into(),
        Reading::Other => "none (the sector holds other data, not a flag)".into(),
        Reading::Flag(f) => {
            let state = if f.current(table) { "valid" } else { "stale: the firmware changed since" };
            format!("{} ({}, FIRM 0x{:x}, {state})", f.board.id(), f.how.text(), f.firm)
        }
    }
}

/// The flag an install writes. `boards`: what the flash says the unit can
/// be; `pick`: the model the user chose, if they did, and how it is
/// recorded. Sure (one board, the pick, if any, agreeing): the build
/// decides. A build several boards run, or none known: the pick, if it is
/// one of them, with no key test result behind it. A pick the firmware
/// disagrees with doesn't override it. With nothing to go by, nothing:
/// Rockbox's own detection is left to it.
pub fn choose(boards: &[Board], pick: Option<(Board, How)>, firm: u32) -> Option<Flag> {
    let family = |b: &Board| b.kind() == Kind::Yp3;
    let pick = pick.filter(|(b, _)| family(b));
    match (boards, pick) {
        ([b], _) if family(b) => Some(Flag { board: *b, how: How::Known, firm }),
        (bs, Some((b, how))) if bs.is_empty() || bs.contains(&b) => Some(Flag { board: b, how, firm }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag(board: Board, how: How) -> Flag {
        Flag { board, how, firm: 0x178418 }
    }

    #[test]
    fn the_record_is_as_agreed() {
        let s = flag(Board::Yp3A, How::Known).encode();
        assert_eq!(s.len(), 0x1000);
        assert_eq!(&s[..8], b"RSLPFLAG");
        assert_eq!(&s[8..12], &[1, 0, 1, 0]);
        assert_eq!(&s[12..16], &0x178418u32.to_le_bytes());
        assert_eq!(&s[16..21], b"yp3-a");
        assert!(s[21..0x20].iter().all(|&b| b == 0));
        assert_eq!(&s[0x20..0x24], &crc32(&s[..0x20]).to_le_bytes());
        assert!(s[0x24..].iter().all(|&b| b == 0xff));
        assert_eq!(Flag::decode(&s), Some(flag(Board::Yp3A, How::Known)));
        // the longest id fills its field (the CRC makes it unambiguous)
        assert_eq!(Flag::decode(&flag(Board::Yp3T28m, How::Gui).encode()), Some(flag(Board::Yp3T28m, How::Gui)));
    }

    #[test]
    fn what_is_not_a_flag() {
        let s = flag(Board::Yp3S, How::Tested).encode();
        assert_eq!(read(&s), Reading::Flag(flag(Board::Yp3S, How::Tested)));
        assert_eq!(read(&[0xff; 0x1000]), Reading::Erased);
        // data of another kind, such as rockslop issue 9's
        assert_eq!(read(&[0x33; 0x1000]), Reading::Other);
        assert_eq!(read(&[0u8; 0x1000]), Reading::Other);
        for at in [0, 8, 10, 12, 16, 0x1f, 0x20, 0x23] {
            let mut bad = s.clone();
            bad[at] ^= 1;
            assert_eq!(read(&bad), Reading::Other, "byte {at:#x} flipped");
        }
        // a CRC-true record of another version, another family, an unknown
        // id, or an unknown how
        let resign = |mut b: Vec<u8>| {
            let c = crc32(&b[..0x20]);
            b[0x20..0x24].copy_from_slice(&c.to_le_bytes());
            b
        };
        let mut v2 = s.clone();
        v2[8] = 2;
        let mut how = s.clone();
        how[10] = 5;
        let mut ts17 = s.clone();
        ts17[16..21].copy_from_slice(b"ts17\0");
        let mut nul = s.clone();
        nul[16] = 0;
        for bad in [v2, how, ts17, nul] {
            assert_eq!(read(&resign(bad)), Reading::Other);
        }
        assert_eq!(read(&s[..0x23]), Reading::Other);
    }

    #[test]
    fn a_flag_retires_with_its_firmware() {
        let mut table = vec![0xffu8; 0x1000];
        table[0x10..0x14].copy_from_slice(b"FIRM");
        table[0x18..0x1c].copy_from_slice(&0x178418u32.to_le_bytes());
        let f = flag(Board::Yp3A, How::Known);
        assert_eq!(firm_len(&table), Some(0x178418));
        assert!(f.current(&table));
        assert!(describe(&f.encode(), &table).starts_with("yp3-a (known stock build, FIRM 0x178418, valid)"));
        table[0x18] ^= 1;
        assert!(!f.current(&table));
        assert!(describe(&f.encode(), &table).contains("stale"));
        assert_eq!(firm_len(&[0xff; 0x1000]), None);
        assert_eq!(describe(&[0xff; 0x1000], &table), "none");
    }

    /// The vector the Rockbox side checks its reader against.
    #[test]
    fn the_golden_record() {
        let s = flag(Board::Yp3A, How::Tested).encode();
        let want = ["52534c50464c4147", "0100", "02", "00", "18841700", "7970332d61", &"00".repeat(11), "c970265f"].concat();
        let got: String = s[..0x24].iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn which_flag_an_install_writes() {
        use Board::*;
        let f = |board, how| Some(Flag { board, how, firm: 7 });
        let gui = |b| Some((b, How::Gui));
        // sure: one board, the pick agreeing or none
        assert_eq!(choose(&[Yp3S], None, 7), f(Yp3S, How::Known));
        assert_eq!(choose(&[Yp3S], gui(Yp3S), 7), f(Yp3S, How::Known));
        // a build several boards run: the pick among them, else nothing
        assert_eq!(choose(&[Yp3, Yp3A], gui(Yp3A), 7), f(Yp3A, How::Gui));
        assert_eq!(choose(&[Yp3, Yp3A], Some((Yp3, How::Cli)), 7), f(Yp3, How::Cli));
        assert_eq!(choose(&[Yp3, Yp3A], None, 7), None);
        assert_eq!(choose(&[Yp3, Yp3A], gui(Yp3S), 7), None);
        // an unknown build: the pick, else nothing
        assert_eq!(choose(&[], gui(Yp3V), 7), f(Yp3V, How::Gui));
        assert_eq!(choose(&[], None, 7), None);
        // the firmware disagrees with the pick: the firmware stands
        assert_eq!(choose(&[Yp3], gui(Yp3A), 7), f(Yp3, How::Known));
        // never another family's model
        assert_eq!(choose(&[Ts17], None, 7), None);
        assert_eq!(choose(&[], gui(Yp4), 7), None);
    }
}

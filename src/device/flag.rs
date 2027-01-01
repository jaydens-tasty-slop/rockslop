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
//!
//! The YP4 family (YP4, M7, D30) keeps the same record at 0x3F7000, inside
//! stock's FONT partition, in the zeros after its fonts: only an install
//! writes it there (a restore brings the zeros back). Each of its models
//! has a Rockbox of its own, so there it says which package fits a player
//! whose flash doesn't tell.
//!
//! The YP3-A3, with the YP3 family's chip and another flash layout, has a
//! Rockbox of its own and two ids, by its stock: `yp3-mp230`, `yp3-k177`.

use super::board::Board;
use super::yp3::{self, crc32, SECTOR as SIZE, WRITABLE};
use super::Kind;
use crate::err;

/// Where the flag's sector is: the last of the writable window, below the
/// settings sector.
pub const SECTOR: u32 = WRITABLE.1 - SIZE;
pub const END: u32 = WRITABLE.1;
const LEN: usize = 0x24;
const MAGIC: &[u8; 8] = b"RSLPFLAG";
const VERSION: u16 = 1;

/// Where a family's flag sector is; the Actions players have none.
pub fn place(kind: Kind) -> Option<(u32, u32)> {
    match kind {
        Kind::Yp3 => Some((SECTOR, END)),
        Kind::Yp4 => Some((0x3F7000, 0x3F8000)),
        Kind::Ts17 => None,
    }
}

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
/// image from its table on).
pub fn firm_len(table: &[u8]) -> Option<u32> {
    let word = |a: usize| table.get(a..a + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    (table.get(0x10..0x14)? == b"FIRM").then(|| word(0x18)).flatten()
}

/// The table sector of a whole-flash image (the YP4 family's is where its
/// boot header says).
pub fn table_of(kind: Kind, img: &[u8]) -> &[u8] {
    let at = match kind {
        Kind::Yp3 => Some(yp3::table_at(img)),
        Kind::Yp4 => super::sl6806::partitions(img).map(|p| p.0),
        Kind::Ts17 => None,
    };
    at.and_then(|a| img.get(a as usize..a.checked_add(SIZE)? as usize)).unwrap_or(&[])
}

/// The flag sector of a whole-flash image.
pub fn sector_of(kind: Kind, img: &[u8]) -> &[u8] {
    place(kind).and_then(|(a, b)| img.get(a as usize..b as usize)).unwrap_or(&[])
}

/// The K177: the YP3-A3 whose stock has this FIRM length (F-0353).
const K177: (u32, &str) = (0x17_9970, "yp3-k177");

impl Flag {
    /// The model's id as Rockbox reads it.
    pub fn id(&self) -> &'static str {
        if self.board == Board::Mp230 && self.firm == K177.0 { K177.1 } else { self.board.id() }
    }

    /// The whole sector: the record, then erased flash.
    pub fn encode(&self) -> Vec<u8> {
        let mut s = vec![0xffu8; SIZE as usize];
        s[..8].copy_from_slice(MAGIC);
        s[8..10].copy_from_slice(&VERSION.to_le_bytes());
        s[10] = self.how as u8;
        s[11] = 0;
        s[12..16].copy_from_slice(&self.firm.to_le_bytes());
        s[16..0x20].fill(0);
        let id = self.id().as_bytes();
        s[16..16 + id.len()].copy_from_slice(id);
        let crc = crc32(&s[..0x20]);
        s[0x20..LEN].copy_from_slice(&crc.to_le_bytes());
        s
    }

    /// A record that checks out (magic, version, CRC, a family model, a
    /// known `how`): says nothing of whether it still fits the firmware.
    pub fn decode(kind: Kind, sector: &[u8]) -> Option<Flag> {
        let r = sector.get(..LEN)?;
        let word = |a: usize| u32::from_le_bytes([r[a], r[a + 1], r[a + 2], r[a + 3]]);
        if &r[..8] != MAGIC || r[8..10] != VERSION.to_le_bytes() || word(0x20) != crc32(&r[..0x20]) {
            return None;
        }
        let id = &r[16..0x20];
        let id = std::str::from_utf8(&id[..id.iter().position(|&c| c == 0).unwrap_or(id.len())]).ok()?;
        let board = if id == K177.1 { Some(Board::Mp230) } else { Board::from_id(id) }.filter(|b| b.kind() == kind)?;
        Some(Flag { board, how: How::from_byte(r[10])?, firm: word(12) })
    }

    /// Whether the firmware is still the one it was written for.
    pub fn current(&self, table: &[u8]) -> bool {
        firm_len(table) == Some(self.firm)
    }
}

/// The flag of a whole-flash image that still holds: its firmware is the
/// one it was written for.
pub fn on(kind: Kind, img: &[u8]) -> Option<Flag> {
    match read(kind, sector_of(kind, img)) {
        // (a layout of its own has flags of its own)
        Reading::Flag(f) if f.current(table_of(kind, img)) && (kind != Kind::Yp3 || f.board.own_layout() == yp3::table_elsewhere(img).is_some()) => Some(f),
        _ => None,
    }
}

pub fn read(kind: Kind, sector: &[u8]) -> Reading {
    match Flag::decode(kind, sector) {
        Some(f) => Reading::Flag(f),
        None if sector.iter().all(|&b| b == 0xff) => Reading::Erased,
        // (stock's own zeros)
        None if kind == Kind::Yp4 && sector.iter().all(|&b| b == 0) => Reading::Erased,
        None => Reading::Other,
    }
}

/// What the probe and `board-flag show` say of a sector.
pub fn describe(sector: &[u8], table: &[u8]) -> String {
    match read(Kind::Yp3, sector) {
        Reading::Erased => "none".into(),
        Reading::Other => "none (the sector holds other data, not a flag)".into(),
        Reading::Flag(f) => {
            let state = if f.current(table) { "valid" } else { "stale: the firmware changed since" };
            format!("{} ({}, FIRM 0x{:x}, {state})", f.id(), f.how.text(), f.firm)
        }
    }
}

/// What to say of a model chosen by hand (`how`: on the command line or in
/// the app) that the firmware isn't known for: Rockbox runs it as the
/// model chosen, and how to choose another. `known`: the models the build
/// is known for (none: an unknown build, nothing to say).
pub fn against(known: &[Board], b: Board, how: How) -> Option<String> {
    if known.is_empty() || known.contains(&b) {
        return None;
    }
    let names = known.iter().map(|k| k.name()).collect::<Vec<_>>().join(" / ");
    let again = if how == How::Cli { "rockslop-cli board-flag set MODEL" } else { "WRONG MODEL? PICK ANOTHER" };
    Some(format!(
        "its firmware is the {names}'s, but the model flag says the {}, as chosen: Rockbox runs it as that. If the screen or keys look wrong: {again}",
        b.name()
    ))
}

/// A flag for a model that runs another Rockbox than this player does (a
/// YP3's on a YP3-T28M): never right, however it was chosen. `named`: the
/// models the player's own flash names (none: not told, nothing to say).
pub fn foreign(named: &[Board], b: Board) -> Option<String> {
    if named.is_empty() || named.iter().any(|n| n.target() == b.target()) {
        return None;
    }
    let names = named.iter().map(|k| k.name()).collect::<Vec<_>>().join(" / ");
    Some(not_for(&names, b))
}

pub fn not_for(names: &str, b: Board) -> String {
    err!(E162, "this player is the {names}: a model flag for the {} is not for it. Nothing was written", b.name())
}

/// What an install has to ask about the model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Question {
    None,
    /// the build can't say, and there's no flag to go by
    Which,
    /// nothing, but a YP3-S or YP3-A just picked is checked by its keys
    Picked,
    /// the player's flag says `had`, the user picked `pick`
    Differs { had: Board, pick: Board },
}

/// Where an install's model starts, before anyone is asked: a model named
/// on the command line; else the unit's own flag (`had`, from `on`), unless
/// it was written as a known build that `boards` no longer names alone;
/// else the pick. And what to ask: which model, for a build that can't say
/// with no flag of its own to go by; which of the two, for a pick that
/// isn't the flag's model (but where the flag is a known build's: the
/// firmware itself says that one). A model nobody can tell by eye (the
/// YP3-A2) is what its flash says, whatever was picked or flagged: the
/// pick, or an older rockslop's flag, is only its look. So is the
/// YP3-A3. A YP3-B27 whose flash doesn't tell is what its flag says.
pub fn start(boards: &[Board], had: Option<Flag>, pick: Option<(Board, How)>) -> (Option<(Board, How)>, Question) {
    if matches!(boards, [b] if b.by_flash() || b.own_layout()) {
        // (its stock says YP3-M800, but its owner set it to the YP3-B27 for
        // its colours: the panel is what counts)
        let set = had.filter(|f| boards == [Board::Yp3M800] && f.board == Board::Yp3B27);
        return (set.map(|f| (f.board, f.how)), Question::None);
    }
    // (a YP3-B27 whose flash no longer tells: its flag does, over any pick,
    // as another model's name would give it another panel's set-up)
    if let Some(f) = had.filter(|f| boards.is_empty() && f.board == Board::Yp3B27) {
        return (Some((f.board, f.how)), Question::None);
    }
    let kept = had.filter(|f| f.how != How::Known || boards == [f.board]);
    match (pick, kept) {
        (Some(p @ (_, How::Cli)), _) => (Some(p), Question::None),
        (p, Some(f)) => {
            let other = p.map(|(b, _)| b).filter(|b| *b != f.board && f.how != How::Known && b.target() == f.board.target());
            (Some((f.board, f.how)), other.map_or(Question::None, |pick| Question::Differs { had: f.board, pick }))
        }
        (p, None) => (p, if boards.len() != 1 { Question::Which } else { Question::None }),
    }
}

/// The flag an install writes. `boards`: what the flash says the unit can
/// be; `pick`: the model the user chose, if they did, and how it is
/// recorded (`start`, or the answer to the question). A build known for
/// one model: that model, as a known build, unless the user chose another
/// (Rockbox then charges at the family's lowest current, so a wrong
/// choice is safe). Otherwise the choice; with none, nothing: Rockbox's
/// own detection is left to it. Only the build's own model is ever
/// recorded as known: that is what lets Rockbox charge at its current.
pub fn choose(boards: &[Board], pick: Option<(Board, How)>, firm: u32) -> Option<Flag> {
    let family = |b: &Board| b.kind() == Kind::Yp3;
    let pick = pick.filter(|(b, _)| family(b));
    match (boards, pick) {
        ([b], None) if family(b) => Some(Flag { board: *b, how: How::Known, firm }),
        ([b], Some((p, _))) if p == *b => Some(Flag { board: *b, how: How::Known, firm }),
        (_, Some((b, How::Known))) => Some(Flag { board: b, how: How::Gui, firm }),
        (_, Some((b, how))) => Some(Flag { board: b, how, firm }),
        _ => None,
    }
}

/// The flag an install writes on a YP4, M7 or D30: the one model it is
/// (`boards`), as a known one where its own flash names it (`named`), else
/// as its flag had it or as it was picked. On a player rockslop doesn't
/// know, none but the one there, if the package (`pkg`) is for that.
pub fn choose_yp4(boards: &[Board], named: &[Board], had: Option<Flag>, pick: Option<(Board, How)>, pkg: &[String], firm: u32) -> Option<Flag> {
    let had = had.filter(|f| boards.is_empty() && pkg.iter().any(|p| p == f.board.id()) || boards == [f.board]);
    match boards {
        [b] if named == [*b] => Some(Flag { board: *b, how: How::Known, firm }),
        [b] if had.is_none() => Some(Flag { board: *b, how: pick.map_or(How::Cli, |p| p.1), firm }),
        _ => had,
    }
}

/// Stock lengths of YP3-As that older Rockbox releases don't know (0x1b9a88:
/// not even 8e6f7061fd-261228, which takes one without a flag for a YP3):
/// on a known build's word those would charge at our own YP3-A's current,
/// and a flag outlives the package it came with.
const LATER: [u32; 3] = [0x1b1b28, 0x1b1d40, 0x1b9a88];

/// The flag as recorded: a known build only where the flash itself names
/// that model alone (`named`: the unit's own identification, never a faked
/// one), else as named by hand. Rockbox charges at a model's own current
/// on a known build's word alone.
pub fn vouch(f: Flag, named: &[Board]) -> Flag {
    if f.how == How::Known && (named != [f.board] || (f.board == Board::Yp3A && LATER.contains(&f.firm))) {
        Flag { how: How::Cli, ..f }
    } else {
        f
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
        // which leaves every flag's sector with one CRC32: only its bytes
        // tell two apart
        assert_eq!(crc32(&s), crc32(&flag(Board::Yp3S, How::Gui).encode()));
        assert!(s[0x24..].iter().all(|&b| b == 0xff));
        assert_eq!(Flag::decode(Kind::Yp3, &s), Some(flag(Board::Yp3A, How::Known)));
        // the longest id fills its field (the CRC makes it unambiguous)
        assert_eq!(Flag::decode(Kind::Yp3, &flag(Board::Yp3T28m, How::Gui).encode()), Some(flag(Board::Yp3T28m, How::Gui)));
    }

    #[test]
    fn what_is_not_a_flag() {
        let s = flag(Board::Yp3S, How::Tested).encode();
        assert_eq!(read(Kind::Yp3, &s), Reading::Flag(flag(Board::Yp3S, How::Tested)));
        assert_eq!(read(Kind::Yp3, &[0xff; 0x1000]), Reading::Erased);
        // data of another kind, such as rockslop issue 9's
        assert_eq!(read(Kind::Yp3, &[0x33; 0x1000]), Reading::Other);
        assert_eq!(read(Kind::Yp3, &[0u8; 0x1000]), Reading::Other);
        for at in [0, 8, 10, 12, 16, 0x1f, 0x20, 0x23] {
            let mut bad = s.clone();
            bad[at] ^= 1;
            assert_eq!(read(Kind::Yp3, &bad), Reading::Other, "byte {at:#x} flipped");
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
            assert_eq!(read(Kind::Yp3, &resign(bad)), Reading::Other);
        }
        assert_eq!(read(Kind::Yp3, &s[..0x23]), Reading::Other);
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
        // a build several boards run: the choice, else nothing
        assert_eq!(choose(&[Yp3, Yp3A], gui(Yp3A), 7), f(Yp3A, How::Gui));
        assert_eq!(choose(&[Yp3, Yp3A], Some((Yp3, How::Cli)), 7), f(Yp3, How::Cli));
        assert_eq!(choose(&[Yp3, Yp3A], Some((Yp3S, How::Cli)), 7), f(Yp3S, How::Cli));
        assert_eq!(choose(&[Yp3, Yp3A], None, 7), None);
        // an unknown build: the choice, else nothing
        assert_eq!(choose(&[], gui(Yp3V), 7), f(Yp3V, How::Gui));
        assert_eq!(choose(&[], None, 7), None);
        // the user chose another model than the build's: theirs, never
        // as a known build
        assert_eq!(choose(&[Yp3], Some((Yp3A, How::Cli)), 7), f(Yp3A, How::Cli));
        assert_eq!(choose(&[Yp3], Some((Yp3A, How::Tested)), 7), f(Yp3A, How::Tested));
        assert_eq!(choose(&[Yp3, Yp3A], Some((Yp3A, How::Known)), 7), f(Yp3A, How::Gui));
        // never another family's model
        assert_eq!(choose(&[Ts17], None, 7), None);
        assert_eq!(choose(&[], gui(Yp4), 7), None);
    }

    /// A reinstall keeps the model the unit was given, but asks when the
    /// pick is another; a model named on the command line replaces it.
    #[test]
    fn where_an_install_starts() {
        use Board::*;
        let had = |board, how| Some(Flag { board, how, firm: 7 });
        let (gui, cli) = (Some((Yp3, How::Gui)), Some((Yp3S, How::Cli)));
        // nothing on it: a shared or unknown build asks, a known one doesn't
        assert_eq!(start(&[Yp3, Yp3A], None, gui), (gui, Question::Which));
        assert_eq!(start(&[], None, None), (None, Question::Which));
        assert_eq!(start(&[Yp3A], None, None), (None, Question::None));
        // its own flag, and another pick: which of the two is asked
        let differs = Question::Differs { had: Yp3A, pick: Yp3 };
        assert_eq!(start(&[Yp3, Yp3A], had(Yp3A, How::Tested), gui), (Some((Yp3A, How::Tested)), differs));
        assert_eq!(start(&[Yp3], had(Yp3A, How::Gui), gui), (Some((Yp3A, How::Gui)), differs));
        assert_eq!(start(&[], had(Yp3S, How::Gui), Some((Yp3A, How::Gui))), (Some((Yp3S, How::Gui)), Question::Differs { had: Yp3S, pick: Yp3A }));
        // the same pick, none, a known build's, or a model with another
        // Rockbox: nothing to ask
        assert_eq!(start(&[], had(Yp3, How::Cli), gui), (Some((Yp3, How::Cli)), Question::None));
        assert_eq!(start(&[], had(Yp3A, How::Gui), None), (Some((Yp3A, How::Gui)), Question::None));
        assert_eq!(start(&[Yp3A], had(Yp3A, How::Known), gui), (Some((Yp3A, How::Known)), Question::None));
        assert_eq!(start(&[], had(Yp3A, How::Gui), Some((Yp3T28m, How::Gui))), (Some((Yp3A, How::Gui)), Question::None));
        // but not a known build's flag that the build no longer names
        assert_eq!(start(&[Yp3, Yp3A], had(Yp3, How::Known), None), (None, Question::Which));
        // a model named on the command line wins
        assert_eq!(start(&[Yp3, Yp3A], had(Yp3A, How::Tested), cli), (cli, Question::None));
    }

    /// A choice the firmware disagrees with is said plainly, with the way
    /// to change it; one it agrees with, or an unknown build, says nothing.
    #[test]
    fn a_choice_against_the_firmware() {
        use Board::*;
        let w = against(&[Yp3], Yp3A, How::Cli).unwrap();
        assert!(w.starts_with("its firmware is the YP3's, but the model flag says the YP3-A"), "{w}");
        assert!(w.ends_with("rockslop-cli board-flag set MODEL"), "{w}");
        let w = against(&[Yp3, Yp3A], Yp3S, How::Gui).unwrap();
        assert!(w.contains("the YP3 / YP3-A's") && w.ends_with("WRONG MODEL? PICK ANOTHER"), "{w}");
        assert_eq!(against(&[Yp3, Yp3A], Yp3A, How::Cli), None);
        assert_eq!(against(&[], Yp3V, How::Cli), None);
    }

    /// Only the flash vouches for a known build: one a faked identification
    /// says names the model alone is recorded as named by hand.
    #[test]
    fn only_the_flash_vouches() {
        use Board::*;
        assert_eq!(vouch(flag(Yp3A, How::Known), &[Yp3A]).how, How::Known);
        assert_eq!(vouch(flag(Yp3A, How::Known), &[Yp3]).how, How::Cli);
        assert_eq!(vouch(flag(Yp3A, How::Known), &[Yp3, Yp3A]).how, How::Cli);
        assert_eq!(vouch(flag(Yp3A, How::Known), &[]).how, How::Cli);
        assert_eq!(vouch(flag(Yp3A, How::Tested), &[Yp3]).how, How::Tested);
        for firm in LATER {
            assert_eq!(vouch(Flag { firm, ..flag(Yp3A, How::Known) }, &[Yp3A]).how, How::Cli);
        }
    }
}

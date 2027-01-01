//! Firmware backups: whole-flash images kept in the user's data directory,
//! one per (player, unit, content), with a sha256sum-format sidecar.
//!
//!   <data>/rockslop/backups/yp3-1a2b3c4d-20261106-231500-stock.bin
//!   <data>/rockslop/backups/yp3-1a2b3c4d-20261106-231500-stock.bin.sha256
//!
//! A flash also leaves a copy of the stock backup on the player's card, as
//! `.rockbox/<the same name>`, so it can be found from another computer.

use super::board::Board;
use super::rdm::{Rdm, BOOT_RUN, XIP_RUN};
use super::sdcard::{self, Look};
use super::yp3::crc32;
use super::Kind;
use crate::err;
use crate::pkg::{hex, sha256, unhex32};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct Backup {
    pub path: PathBuf,
    pub kind: Kind,
    /// identifies the unit (its calibration / settings sectors)
    pub fingerprint: u32,
    pub stamp: String,
    pub stock: bool,
}

/// rockslop's own folder in the user's data directory: the backups, and
/// the GUI's settings.
pub fn data_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(d) = super::bench::data_dir() {
        return d;
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.unwrap_or_else(|| PathBuf::from(".")).join("rockslop")
}

pub fn dir() -> PathBuf {
    data_dir().join("backups")
}

/// Local time is not worth a dependency: backups are stamped in UTC.
pub fn stamp_now() -> String {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (s.div_euclid(86400), s.rem_euclid(86400));
    // civil_from_days (H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

fn parse(path: &Path) -> Option<Backup> {
    let name = path.file_name()?.to_str()?.strip_suffix(".bin")?;
    let mut it = name.split('-');
    let kind = match it.next()? {
        "yp3" => Kind::Yp3,
        "ts17" => Kind::Ts17,
        "yp4" => Kind::Yp4,
        _ => return None,
    };
    let fingerprint = u32::from_str_radix(it.next()?, 16).ok()?;
    let stamp = format!("{}-{}", it.next()?, it.next()?);
    let stock = it.next()? == "stock";
    Some(Backup { path: path.to_path_buf(), kind, fingerprint, stamp, stock })
}

/// Every backup on file for `kind`, newest first.
pub fn list(kind: Kind) -> Vec<Backup> {
    let Ok(rd) = std::fs::read_dir(dir()) else { return Vec::new() };
    let mut v: Vec<Backup> = rd.filter_map(|e| parse(&e.ok()?.path())).filter(|b| b.kind == kind).collect();
    v.sort_by(|a, b| b.stamp.cmp(&a.stamp));
    v
}

/// The backups on this computer that are stock, newest first, with what they
/// hold. By their contents: versions before 2026-12-24 also named a flash
/// `-stock` that an install or a restore had half written. And only those
/// that are what they were (`load_sure`).
pub fn stocks(kind: Kind) -> Vec<(Backup, Vec<u8>)> {
    let named = list(kind).into_iter().filter(|b| b.stock);
    let all: Vec<_> = named.filter_map(|b| load_sure(kind, &b.path).ok().filter(|(i, sure)| *sure && is_stock(kind, i)).map(|(i, _)| (b, i))).collect();
    let bad: Vec<bool> = all.iter().map(|(b, i)| altered(kind, i, b.fingerprint, &all)).collect();
    all.into_iter().zip(bad).filter(|(_, bad)| !bad).map(|(x, _)| x).collect()
}

/// The backups named stock that aren't among `stocks`: half written,
/// altered since, without a checksum, or not readable.
pub fn left_out(kind: Kind) -> Vec<Backup> {
    let good: Vec<PathBuf> = stocks(kind).into_iter().map(|(b, _)| b.path).collect();
    list(kind).into_iter().filter(|b| b.stock && !good.contains(&b.path)).collect()
}

/// The newest backup here that may be the player's own stock (as `own`
/// has it) but for its checksum, which can't be read: never taken unless
/// the user says so.
pub fn unsummed(kind: Kind, boards: &[Board], unit: Option<&Unit>) -> Option<Backup> {
    list(kind).into_iter().filter(|b| b.stock).find(|b| {
        load_sure(kind, &b.path).is_ok_and(|(i, sure)| !sure && is_stock_now(kind, &i, b.fingerprint) && can_be_own(kind, &i, boards, unit.filter(|u| u.kind == kind)))
    })
}

/// A stock backup on this computer for one of `boards` (by its known stock
/// firmware, or its model text): the unit's own (`fingerprint`) if there is
/// one.
pub fn stock_of(kind: Kind, boards: &[Board], fingerprint: u32) -> Option<(Backup, Vec<u8>)> {
    let mut all = stocks(kind);
    all.sort_by_key(|(b, _)| b.fingerprint != fingerprint);
    // (a build boards share is each one's stock)
    all.into_iter().find(|(_, img)| super::board::from_image(kind, img).boards.iter().any(|x| boards.contains(x)))
}

/// What a probe reads of the player that a backup of it has too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    pub kind: Kind,
    /// `fingerprint`, where a probe can read it (not the TS17 family)
    pub fingerprint: Option<u32>,
    /// `table_line`
    pub table: Option<Vec<u8>>,
}

/// An image's partition table as far as nothing rewrites it (the TS17
/// family has none to go by).
pub fn table_line(kind: Kind, img: &[u8]) -> Option<Vec<u8>> {
    match kind {
        Kind::Yp3 => {
            let at = super::yp3::table_at(img) as usize;
            img.get(at..at.checked_add(0x1C)?).map(<[u8]>::to_vec)
        }
        Kind::Yp4 => {
            let (at, parts) = super::sl6806::partitions(img)?;
            img.get(at as usize..at as usize + 16 + 16 * parts.len()).map(<[u8]>::to_vec)
        }
        Kind::Ts17 => None,
    }
}

/// The stock backups here that may be the player's own.
#[derive(Clone, Debug)]
pub enum Own {
    None,
    One(Backup),
    /// different firmware, and nothing says which is its own: the user picks
    Several(Vec<Backup>),
}

/// The stock backups that may be the own one of a player that says it is
/// one of `boards` (none: it hasn't said) and that `unit` was read from.
pub fn own(kind: Kind, boards: &[Board], unit: Option<&Unit>) -> Own {
    let unit = unit.filter(|u| u.kind == kind);
    let can: Vec<_> = stocks(kind).into_iter().filter(|(_, i)| can_be_own(kind, i, boards, unit)).collect();
    let fp = unit.and_then(|u| u.fingerprint);
    let mut left = distinct(kind, can, fp, boards.is_empty() && unit.is_none_or(|u| u.table.is_none()));
    match left.len() {
        0 => Own::None,
        1 => Own::One(left.remove(0).0),
        _ => Own::Several(left.into_iter().map(|(b, _)| b).collect()),
    }
}

/// Of the images a player may take: this unit's (`fp`), if any is, else
/// all; and of those with the same firmware the newest alone.
fn distinct(kind: Kind, mut can: Vec<(Backup, Vec<u8>)>, fp: Option<u32>, by_model: bool) -> Vec<(Backup, Vec<u8>)> {
    if can.iter().any(|(b, _)| Some(b.fingerprint) == fp) {
        can.retain(|(b, _)| Some(b.fingerprint) == fp);
    }
    let mut seen = Vec::new();
    can.retain(|(_, img)| {
        let key = (firmware(kind, img), if by_model { models(kind, img) } else { Vec::new() });
        let new = !seen.contains(&key);
        seen.push(key);
        new
    });
    can
}

/// The models an image's boot region is (the TS17 family: its model text);
/// none if it's none rockslop knows.
fn models(kind: Kind, img: &[u8]) -> Vec<Board> {
    match boot(kind, img) {
        Boot::Is(b) => vec![b],
        Boot::Shared(bs) => bs,
        Boot::Unknown => Vec::new(),
        Boot::Unchecked => super::board::from_image(kind, img).boards,
    }
}

/// Whether an image can be the own one of a player that says it is one of
/// `boards` (none: it hasn't said) and that `unit` was read from. One that
/// doesn't tell its model can (the unit's own may be a version rockslop
/// doesn't know); one with another model's boot region or firmware can't.
pub fn can_be_own(kind: Kind, img: &[u8], boards: &[Board], unit: Option<&Unit>) -> bool {
    let of = models(kind, img);
    let table = unit.filter(|u| u.kind == kind).and_then(|u| u.table.as_ref());
    table.is_none_or(|t| table_line(kind, img).as_ref() == Some(t))
        && (of.is_empty() || boards.is_empty() || of.iter().any(|b| boards.contains(b)))
        && (of.is_empty() || known(kind, img).is_none_or(|(b, _)| of.contains(&b)))
}

/// The newest backup named stock that can't be read, or whose checksum is
/// wrong: for where there is no other, so that the restore says so.
pub fn unread(kind: Kind) -> Option<Backup> {
    list(kind).into_iter().find(|b| b.stock && load_sure(kind, &b.path).is_err())
}

/// Whether an image may go back onto the player whose flash is `cur`
/// (`boards`: what it was identified as). It must have the player's own
/// boot region: the same model, and the stock version it came with. Then
/// it may be stock (this model's known stock, or any with no Rockbox in
/// it: with that boot region, the same model's and version's), or this
/// unit's own backup. The unit's sectors are no proof on their own: the
/// YP3's settings sector changes as the player runs. The reason if not.
pub fn fits(kind: Kind, img: &[u8], cur: &[u8], boards: &[Board]) -> Result<(), String> {
    if !boot_same(kind, img, cur) {
        return Err("its boot loader and partition table are another model's, or another stock version's".into());
    }
    match known(kind, img) {
        Some((b, _)) if boards == [b] => return Ok(()),
        // a build boards share: with the same boot region, the unit's
        // own stock whichever of them it is
        Some((b, _)) if !boards.is_empty() && matches!(boot(kind, img), Boot::Shared(ref s) if s.contains(&b) && boards.iter().all(|x| s.contains(x))) => return Ok(()),
        // half-written firmware names no model, or stock rockslop doesn't
        // know: the boot region, which nothing writes, does
        Some((b, _)) if boards.is_empty() && models(kind, cur).contains(&b) => return Ok(()),
        Some((b, v)) => return Err(format!("it is the {}'s firmware ({v}), and this player is the {}", b.name(), label(boards))),
        None => {}
    }
    if is_stock(kind, img) || fingerprint(kind, img) == fingerprint(kind, cur) {
        return Ok(());
    }
    let what = if rockbox_in(kind, img) { "it has Rockbox in it" } else { "it is not whole stock firmware" };
    Err(format!("{what}, and it is another unit's"))
}

fn label(boards: &[Board]) -> String {
    match boards {
        [] => "unknown".into(),
        bs => bs.iter().map(|b| b.name()).collect::<Vec<_>>().join(" or "),
    }
}

/// The stock backups on this computer that `fits` the player: this unit's
/// own, if there is one, else any. More than one: they differ, and nothing
/// says which is its own.
pub fn fitting(kind: Kind, cur: &[u8], boards: &[Board]) -> Vec<(Backup, Vec<u8>)> {
    let can = stocks(kind).into_iter().filter(|(_, img)| fits(kind, img, cur, boards).is_ok()).collect();
    distinct(kind, can, Some(fingerprint(kind, cur)), false)
}

/// What a backup holds, for a list: the model and stock version rockslop
/// knows it as, else the model its boot region says, and whether it has
/// Rockbox in it.
pub fn what(kind: Kind, b: &Backup) -> String {
    let (img, sure) = match load_sure(kind, &b.path) {
        Ok(i) => i,
        Err(e) => return format!("unreadable: {e}"),
    };
    match known(kind, &img) {
        Some((board, v)) => format!("{} stock {v}", board.name()),
        None => {
            let model = super::board::of_image(kind, &img).map_or("model unknown", Board::name);
            let holds = match is_stock_now(kind, &img, b.fingerprint) {
                true if sure => "stock",
                true => "no readable checksum file",
                false if rockbox_in(kind, &img) => "Rockbox in it",
                false => "not whole stock firmware",
            };
            let v = version(kind, &img).filter(|_| holds == "stock").map_or(String::new(), |v| format!(" {v}"));
            format!("{model}, {holds}{v}")
        }
    }
}

/// An existing backup with exactly this content, if any: its file read,
/// not only its checksum (the file may have been damaged since).
pub fn find_same(kind: Kind, fingerprint: u32, image: &[u8]) -> Option<Backup> {
    let want = sha256(image);
    list(kind).into_iter().filter(|b| b.fingerprint == fingerprint).find(|b| read_sum(&b.path) == Some(want) && std::fs::read(&b.path).is_ok_and(|d| d == image))
}

/// Which unit an image is from: its per-unit sectors' CRC32. The TS17
/// family's settings store there changes whenever stock saves its
/// settings, so it is told by its Bluetooth address instead, hashed
/// (the first 4 bytes of its SHA-256): backup names and triage kits leave
/// the machine, and the address itself would say more than which unit.
pub fn fingerprint(kind: Kind, img: &[u8]) -> u32 {
    let (a, b) = super::board::unit_of(kind, img);
    let unit = &img[a as usize..b as usize];
    match kind {
        Kind::Ts17 => match super::ts17::bt_address(unit) {
            Some(mac) => {
                let h = sha256(mac.as_bytes());
                u32::from_be_bytes([h[0], h[1], h[2], h[3]])
            }
            None => crc32(unit),
        },
        Kind::Yp3 | Kind::Yp4 => crc32(unit),
    }
}

/// Whole stock firmware, as far as the image itself tells: known, or with
/// no Rockbox in it and not half written. (The name "Rockbox" is first some
/// 18% into an image, so an install cut short can leave a mix without it.)
/// Rockbox's first sector is in every half-written flash: an install writes
/// it first, a restore takes it away last (`real::first_last`).
/// - The YP3 and YP4 families: `marks_unfinished` of the first firmware
///   sector. On the YP4 family the partitions' checksums tell too. (Not on
///   the YP3's: FIRM's doesn't match on any YP3 with its own stock, five of
///   five; it does on the YP3-S.)
/// - The TS17 family: the same of the rescue stub.
///
/// A restore of a version before 2026-12-24 left no such sign on a YP3:
/// `altered` finds those by the unit's own backup, if that is a build
/// rockslop knows; else the user picks (`own`).
pub fn is_stock(kind: Kind, img: &[u8]) -> bool {
    if known(kind, img).is_some() {
        return true;
    }
    let at = match kind {
        Kind::Ts17 => super::ts17::RESCUE,
        // (another flash layout's firmware starts further up)
        Kind::Yp3 => super::yp3::firmware_at(img),
        Kind::Yp4 => window(kind, img).map_or(kind.geometry().writable.0, |w| w.0),
    } as usize;
    let first = img.get(at..at + kind.geometry().sector as usize).unwrap_or_default();
    !rockbox_in(kind, img) && !marks_unfinished(kind, first) && !(kind == Kind::Yp4 && whole(img) == Some(false)) && firm_sum(kind, img) != Some(false)
}

/// MP230: whether FIRM matches the CRC-16 its table entry gives (it does on
/// the one with stock that was read, F-0300; not so on the family's).
fn firm_sum(kind: Kind, img: &[u8]) -> Option<bool> {
    if kind != Kind::Yp3 || boot(kind, img) != Boot::Is(Board::Mp230) {
        return None;
    }
    let (_, at, len) = super::yp3::entries(img).into_iter().find(|e| &e.0 == b"FIRM")?;
    let crc = img.get(super::yp3::TABLE_MP230 as usize + 0x1C..)?.get(..4)?;
    let is = super::sl6806::crc16(img.get(at as usize..at.checked_add(len)? as usize)?).to_le_bytes();
    Some(crc[..2] == is || crc[2..] == is)
}

/// Whether the first sector rockslop writes of a player's firmware is one
/// that no stock has: blank, the rescue stub (TS17 family), or on the YP3
/// and YP4 families no build time in the image's header, the word at 4.
/// Rockbox's images have 0 there, and every stock on file has a time
/// (SL6801: F-0289; the YP4's, M7's and D30's too).
pub fn marks_unfinished(kind: Kind, first: &[u8]) -> bool {
    first.iter().all(|&b| b == 0xff)
        || match kind {
            Kind::Ts17 => super::ts17::has_stub(&Rdm::new(), first),
            Kind::Yp3 | Kind::Yp4 => matches!(first.get(4..8), Some([0, 0, 0, 0] | [0xff, 0xff, 0xff, 0xff])),
        }
}

/// YP4 family: whether each partition below the settings matches the CRC-16
/// its table entry gives (Y4-F-0008: it does on the YP4, M7 and D30). None:
/// the table gives none for the firmware.
fn whole(img: &[u8]) -> Option<bool> {
    let (_, parts) = super::sl6806::partitions(img)?;
    let sums = parts.iter().filter(|p| p.name != "PSMP" && p.crc != 0);
    let ok = |p: &super::sl6806::Part| img.get(p.offset as usize..(p.offset + p.length) as usize).is_some_and(|d| super::sl6806::crc16(d) == p.crc);
    let all: Vec<(bool, bool)> = sums.map(|p| (p.name == "FIRM", ok(p))).collect();
    all.iter().any(|s| s.0).then(|| all.iter().all(|s| s.1))
}

/// What tells one firmware from another: the known build, or a digest of
/// the window (on the YP3 family of what its table's entries cover: some
/// units hold other data between them).
fn firmware(kind: Kind, img: &[u8]) -> String {
    if let Some((b, v)) = known(kind, img) {
        return format!("{b:?} {v}");
    }
    let win = match (kind, window(kind, img)) {
        (Kind::Yp3, Some(w)) if super::yp3::entries(img).iter().any(|e| &e.0 == b"FIRM") => entries_only(img, w),
        _ => plain_window(kind, img).unwrap_or_default(),
    };
    hex(&sha256(&win))
}

/// Whether `img`, a flash of unit `fp`, isn't the stock its unit came with,
/// going by a stock backup in `here`: the same unit's, with the same
/// partition table (the FIRM checksum too, which only a stock update
/// writes), and a build rockslop knows, which `img` is not. It was altered
/// since, or half written. Two that rockslop doesn't know prove nothing of
/// each other, and their dates don't either (the computer's clock may have
/// been wrong): the user picks.
fn altered(kind: Kind, img: &[u8], fp: u32, here: &[(Backup, Vec<u8>)]) -> bool {
    let table = |i: &[u8]| table_line(kind, i).map(|t| (t, (kind == Kind::Yp3).then(|| i.get(super::yp3::table_at(i) as usize + 0x1C..)?.get(..4).map(<[u8]>::to_vec)).flatten()));
    let Some(mine) = table(img).filter(|_| known(kind, img).is_none()) else { return false };
    here.iter().any(|(b, i)| b.fingerprint == fp && known(kind, i).is_some() && table(i).as_ref() == Some(&mine))
}

/// Whether a flash of unit `fp`, read or picked now, is whole stock: by
/// itself, and by the unit's own backups here.
pub fn is_stock_now(kind: Kind, img: &[u8], fp: u32) -> bool {
    known(kind, img).is_some() || is_stock(kind, img) && !altered(kind, img, fp, &stocks(kind))
}

/// When stock was built, by its image's header: the word at 4, YYMMDDhhmm in
/// decimal (F-0289). `firm`: the image, from its first byte.
pub fn build_time(kind: Kind, firm: &[u8]) -> Option<u32> {
    let w = firm.get(4..8).filter(|_| kind != Kind::Ts17)?;
    Some(u32::from_le_bytes(w.try_into().unwrap())).filter(|t| (1_000_000_000..u32::MAX).contains(t))
}

/// The version a YP3-family image's stock names itself by.
fn version(kind: Kind, img: &[u8]) -> Option<String> {
    let end = kind.geometry().writable.1 as usize;
    crate::newstock::version(img.get(super::yp3::firmware_at(img) as usize..end).filter(|_| kind == Kind::Yp3)?)
}

/// What the firmware on a player is, for its owner (`stock`: `is_stock_now`).
/// Rockbox only with its name in it: whatever else rockslop doesn't know is
/// no sign that somebody changed it.
pub fn firmware_is(kind: Kind, img: &[u8], stock: bool) -> String {
    let at = if kind == Kind::Yp3 { super::yp3::firmware_at(img) } else { window(kind, img).map_or(0, |w| w.0) };
    let built = || {
        let time = build_time(kind, img.get(at as usize..).unwrap_or_default()).map_or(String::new(), |t| format!(", built {t}"));
        version(kind, img).map_or(String::new(), |v| format!(" ({v})")) + &time
    };
    match stock {
        true if known(kind, img).is_some() => "STOCK".into(),
        true => format!("STOCK, a version rockslop doesn't know{}", built()),
        false if rockbox_in(kind, img) => "ROCKBOX".into(),
        false => format!("UNKNOWN FIRMWARE{}", built()),
    }
}

/// Rockbox's name anywhere in it: raw, or (TS17) in the firmware window as
/// XIP reads it.
pub fn rockbox_in(kind: Kind, img: &[u8]) -> bool {
    let plain = match kind {
        Kind::Yp3 | Kind::Yp4 => None,
        Kind::Ts17 => {
            let (a, b) = kind.geometry().writable;
            Some(Rdm::new().decode(&img[a as usize..b as usize], XIP_RUN))
        }
    };
    has_rockbox(img) || plain.is_some_and(|p| has_rockbox(&p))
}

/// Is the player's partition table where its boot chain keeps it?
fn has_table(kind: Kind, img: &[u8]) -> bool {
    match kind {
        // (another layout's own stock can go back to it too)
        Kind::Yp3 => {
            let at = super::yp3::table_at(img) as usize;
            at.checked_add(0x14).and_then(|end| img.get(at + 0x10..end)) == Some(b"FIRM")
        }
        Kind::Ts17 => img.get(0x1000..0x1000 + BOOT_RUN).is_some_and(|c| Rdm::new().decode(c, BOOT_RUN).starts_with(b"ACPT")),
        Kind::Yp4 => super::sl6806::window(img).is_some(),
    }
}

/// What a unit's boot region says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Boot {
    /// exactly one board's
    Is(Board),
    /// a boot region more than one board's stock carries: only the unit
    /// itself can tell them apart
    Shared(Vec<Board>),
    /// no board's rockslop knows: another model, or a stock version (an
    /// update rewrites the table) it hasn't seen
    Unknown,
    /// a family rockslop has no list for yet (TS17, TS28)
    Unchecked,
}

/// The SL6801's boot loader, the same on the YP3, YP3-S, YP3-A and
/// YP3-T28M (yp3-a, from each board's flash); the YP3-V's differs.
const SL6801_BOOT: (u32, u32, &str) = (0x0, 0xD000, "47fe9ad6074d83b8d2a0619bdfb66a021bd94ba4e86abdfaeda574952ed038af");

/// Each board's boot region, the bytes below the firmware that nobody
/// writes, as SHA-256s of ranges: the SL6801's boot loader, then its
/// table's header and FIRM entry (offset and length: stock's own size,
/// so each board's), stopping before the FIRM checksum, which moves; the
/// SL6806's everything below FIRM (stock writes only PSMP: yp4, Y4-F-0079,
/// 0080). An exact match is the only way a unit counts as a board.
pub(super) const BOOTS: &[(Board, &[(u32, u32, &str)])] = &[
    (Board::Yp3, &[SL6801_BOOT, (0xD000, 0xD01C, "3b8c6abe37c52ede4ade536275ee0cb772b68861ed78b27246c7728fefc66661")]),
    // the Genai GN-408-1-P (Brazil): a YP3 (its device record T90026, its
    // keys) with the brand's logo, in its own build of yp3_2.0.43: FIRM
    // length 0x192570, TONE at 0x1a1000 (rockslop#2's triage kit)
    (Board::Yp3, &[SL6801_BOOT, (0xD000, 0xD01C, "ca23eb0ca75fbaa89fd8fbabe086e5a4d1ad8e6750e9f273d96eae092b9e9983")]),
    // a YP3 (device record T90026, the YP3's keys, with its own ladder
    // levels) in another stock build: FIRM length 0x178418, TONE at
    // 0x187000 (a triage kit emailed 2026-12-17). YP3-A units carry it
    // too (rockslop issue 17: an A that read as a YP3), so it names
    // neither: the user's pick stands
    (Board::Yp3, &[SL6801_BOOT, (0xD000, 0xD01C, "7f5e4a43c8e1d59e2a1c01dd9da47e06db30d482e467acecd8e621f5ed53bf65")]),
    (Board::Yp3A, &[SL6801_BOOT, (0xD000, 0xD01C, "7f5e4a43c8e1d59e2a1c01dd9da47e06db30d482e467acecd8e621f5ed53bf65")]),
    // a YP3 (its keys, panel and charge setting: F-0316) with the YP3-V's
    // boot loader, which goes with later production, not with a board:
    // Kmart Australia's Anko JLR-80852, stock yp3_2.0.46 2511171203, FIRM
    // length 0x194880, no device record (rockbox issue 61's kit). Rockbox
    // that doesn't list the length takes it for a YP3-V by that boot
    // loader: the model flag an install writes tells it
    (Board::Yp3, &[
        (0x0, 0xD000, "9cf1022ab7c08a02905d31ff729fe4df8cdab5e2c34be2dae2383d23af05afd9"),
        (0xD000, 0xD01C, "3e396bd5d7e93440f83fc55d2db9b41dd44bad247a65a9efa3093497a9b4800e"),
    ]),
    (Board::Yp3S, &[SL6801_BOOT, (0xD000, 0xD01C, "8fcf7b63b576031a34b279cb81cfefd8ddf13f0423a168ef53c6296a6c35b7ad")]),
    // the black YP3-S's stock build (FIRM length 0x174270): rockslop#3,
    // #4, #11; the same board (new-targets/YP3-S.md, 2026-12-10)
    (Board::Yp3S, &[SL6801_BOOT, (0xD000, 0xD01C, "11fe0efc6ad6c546f3e988fd9aff10c238176ad190e7cffb7c77b98692015751")]),
    // an S board (Left for download mode, the ST7735S panel; the S's build
    // runs it), stock yp3_2.0.43 2308151638: FIRM length 0x1713a8
    // (rockslop#6, from the owner's posted table bytes and hashes)
    (Board::Yp3S, &[SL6801_BOOT, (0xD000, 0xD01C, "18a014b952364fa1731a034609ff250cc03befcd30ffa0e94089d036f1c8562c")]),
    // an S board (all four keys at the S's ladder levels, GPIO3.12 idle high,
    // Left for download mode, no device record) that calls itself YP3_40,
    // stock yp3_2.0.43 2306261109: FIRM length 0x174158 (rockbox issue 55's
    // triage kit; the S's board and charge setting: F-0312)
    (Board::Yp3S, &[SL6801_BOOT, (0xD000, 0xD01C, "610a0be8d82cbbf61059b239f121a408b8fea997602916a76936a9d8d54d47d7")]),
    (Board::Yp3A, &[SL6801_BOOT, (0xD000, 0xD01C, "045cf3956f8f58ff92726816e47fbf25b0d474d3f8f2c5420c310dc586a2ea0d")]),
    // a YP3-A board (its key levels, Right for download mode, no device
    // record) in the black YP3-S's case, stock yp3_2.0.0 2604221652: FIRM
    // length 0x1b1a00, TONE at 0x1c0000 (rockbox#24's triage kit). The
    // PHONEPACE M200's rebuild of it, yp3_2.0.0 2604271504, has the same
    // header (rockbox issue 33; yp3-a's clean-room facts F-0287..F-0291)
    (Board::Yp3A, &[SL6801_BOOT, (0xD000, 0xD01C, "bbcf0cf97d87ac887815dfe574896ac6f2ff5731676bd13cb7d0ee9d61a4140d")]),
    // the Junglee JNG-5007MP: an A board (its ladder levels, GPIO3.12 low
    // though pulled up, Right for download mode, no device record), stock
    // yp3_2.0.0 2409131252: FIRM length 0x1b1d40 (rockbox issue 56's
    // kit; the A's board and charge setting: F-0313)
    (Board::Yp3A, &[SL6801_BOOT, (0xD000, 0xD01C, "07e8192f7a1ccea8557e92a0098e1f4a8328abf9df342dfd1c7825abd958990b")]),
    // a YP3-A by its keys (all of them low: a further load on the ladder)
    // with a micro-USB socket: FIRM length 0x1b1b28, TONE at 0x1c0000 (an
    // emailed triage kit, 2026-12-26; listed on yp3-a's word). Its stock
    // firmware hasn't been seen
    (Board::Yp3A, &[SL6801_BOOT, (0xD000, 0xD01C, "d00a6842b9651e0a9f0a1aed938b050b376585796ec936bf7cc96ece17cdf0e1")]),
    // a YP3-A board (its set-up and ladder, all keys low as the last one's,
    // no device record) in the YP3-S's case with a micro-USB socket, stock
    // yp3_2.0.0 2603231641: FIRM length 0x1b9a88, TONE at 0x1c8000 (rockbox
    // issue 75's kit)
    (Board::Yp3A, &[SL6801_BOOT, (0xD000, 0xD01C, "d4ea9b339d3d785a3ed29241d78b9da83583c564a4df759917e53f51aad5ec78")]),
    (Board::Yp3T28m, &[SL6801_BOOT, (0xD000, 0xD01C, "17e88783fc0261f5bff665adc5dd5d466b1fe14939247d851fcb08e8f5e1b110")]),
    // the YP3-V's boot loader is the others' but for its header word 0x1c
    // (0x500, not 0x400) and that header's CRC16 (yp3-a, clean-room facts;
    // rockbox#22's triage kit); FIRM 0xe000 + 0x17b6f8
    (Board::Yp3V, &[
        (0x0, 0xD000, "9cf1022ab7c08a02905d31ff729fe4df8cdab5e2c34be2dae2383d23af05afd9"),
        (0xD000, 0xD01C, "84fd79ab5ff2aa6fcb9d0aeea3f3dac8fa383f8644c0c7d43ff71c6480e3f42c"),
    ]),
    // the Audiocular M61 (MP3-01F on the back): the YP3-V's board and boot
    // loader in another stock build, FIRM length 0x17b0a0 (yp3-a,
    // clean-room facts F-0283..F-0286; rockbox issue 32's triage kits)
    (Board::Yp3V, &[
        (0x0, 0xD000, "9cf1022ab7c08a02905d31ff729fe4df8cdab5e2c34be2dae2383d23af05afd9"),
        (0xD000, 0xD01C, "ca4001fd3f6ffc4ea09337f82a08396586bdf1dcd08cb062b42e6ac7bb552eb6"),
    ]),
    // the YP3-C, a clip-on player without a name: the YP3's board and boot
    // loader with keys and a card detect of its own (F-0317, F-0318), stock
    // yp3_2.0.43 2312051634: FIRM length 0x192868, TONE at 0x1a1000, device
    // record T90209 (rockbox issue 60's kit)
    (Board::Yp3C, &[SL6801_BOOT, (0xD000, 0xD01C, "799b41dee30bea9f87826073434e44e1800ff6c6f2587c93f3bb85a4bd1d1033")]),
    // a second YP3-C (its keys, device record T90209): FIRM length 0x194b40,
    // TONE at 0x1a3000 (its owner's stock backup, 2026-12-26)
    (Board::Yp3C, &[SL6801_BOOT, (0xD000, 0xD01C, "84d4bb823ad0a054164a17244804a009474d401d55e51ea6196d7dcc11863974")]),
    // the YP3-A2: FIRM length 0x1cb8c0, TONE at 0x1da000 (rockbox issue 65's
    // two kits; F-0324)
    (Board::Yp3A2, &[SL6801_BOOT, (0xD000, 0xD01C, "26ca17fa126fc1b9821a9eb14ea9d65aa9bc195bc89052fe88477d2acfbe6ee0")]),
    // the YP3-T24MS: the YP3-V's boot loader, FIRM length 0x1de1d8, TONE at
    // 0x1ed000 (rockbox issue 66's kit; F-0330)
    (Board::Yp3T24ms, &[
        (0x0, 0xD000, "9cf1022ab7c08a02905d31ff729fe4df8cdab5e2c34be2dae2383d23af05afd9"),
        (0xD000, 0xD01C, "2e5c2ce2571d14da236ea87951628f32b36a58c76d393afe6b7449be54490bc7"),
    ]),
    // the YP3-M800: FIRM length 0x1cd140, TONE at 0x1dc000 (rockbox issue
    // 72's kit; F-0360 to F-0362)
    (Board::Yp3M800, &[SL6801_BOOT, (0xD000, 0xD01C, "8c80a1f03af4c66ca353c8991ed053387bcb6bfbef66956070396dafa6b1eea0")]),
    (Board::Yp4, &[(0x0, 0x10000, "4711cbd2906865965017aa9523102140c8eeb40a522fdbf9a4cbc6b2f10d9068")]),
    (Board::M7, &[(0x0, 0xC000, "f8b706e0d89ad2c4be973d1cab8ca3b6efb1c07fae8f871c543da4d77478d816")]),
    (Board::D30, &[(0x0, 0x10000, "ff7dcb6868054b492096a4c6f459ba802f1f63dfb4e0ffd454f79f915e500c09")]),
    // FIRM length 0x1c9aa0, stock yp3_2.0.46_251112 (F-0333; rockbox issue
    // 68's flash has the same boot loader and table)
    (Board::Yp3B27, &[
        (0x0, 0xD000, "9cf1022ab7c08a02905d31ff729fe4df8cdab5e2c34be2dae2383d23af05afd9"),
        (0xD000, 0xD01C, "9bb71ebde23eb733a6f341199d58dd2f17ba90ef57bcd9a890ed97f6d1efeafa"),
    ]),
    // its loader's payload, and its table with stock's FIRM length and CRC
    // (F-0343; `boot` checks the header's words too, but for the unit's own)
    (Board::Mp230, &[
        (0x60, 0x10a58, "e38602828b673099d2b73046365bf8cdef5399a5c97189ca432efd846ecf5253"),
        (super::yp3::TABLE_MP230, 0x11020, "d9b907b87f0b83a73f72dee6c2314d8821faa1aa5e21a33f1caf59c4d5654470"),
    ]),
    // the K177, the same board and boot loader with stock K177_yp3_1.6.23:
    // FIRM length 0x179970 (F-0353; rockbox issue 71's dump)
    (Board::Mp230, &[
        (0x60, 0x10a58, "e38602828b673099d2b73046365bf8cdef5399a5c97189ca432efd846ecf5253"),
        (super::yp3::TABLE_MP230, 0x11020, K177_TABLE),
    ]),
    // the D30's boot loader, a table of its own (rockbox issue 67's kit)
    (Board::P20, &[(0x0, 0x10000, "601e96ddce1b51147b5b28720cc6abac92f258307484489d94c86d439f03a5a1")]),
];

/// The partition table a K177 has, with Rockbox on it too.
const K177_TABLE: &str = "91c091dac935dc0db79e76392175734c1d9db5e7eb5811bd6b8d942196ba2b60";

pub fn is_k177(img: &[u8]) -> bool {
    let table = super::yp3::TABLE_MP230 as usize;
    img.get(table..table + 0x20).is_some_and(|t| digest(t) == K177_TABLE)
}

/// The SHA-256 `BOOTS` and `KNOWN` go by. (The tests have no stock
/// firmware: made-up bytes stand in for each row's.)
pub(super) fn digest(b: &[u8]) -> String {
    let h = hex(&sha256(b));
    #[cfg(test)]
    let h = super::bench::stands_for(&h).unwrap_or(h);
    h
}

/// Which board an image's boot region is, exactly.
pub fn boot(kind: Kind, img: &[u8]) -> Boot {
    if !BOOTS.iter().any(|(b, _)| b.kind() == kind) {
        return Boot::Unchecked;
    }
    let hit = |ranges: &[(u32, u32, &str)]| ranges.iter().all(|&(a, b, h)| img.get(a as usize..b as usize).is_some_and(|r| digest(r) == h));
    let header = |b: Board| b != Board::Mp230 || super::yp3::mp230_header(img);
    let boards = each_once(BOOTS.iter().filter(|(b, r)| b.kind() == kind && header(*b) && hit(r)).map(|(b, _)| *b));
    match boards[..] {
        [] => Boot::Unknown,
        [b] => Boot::Is(b),
        _ => Boot::Shared(boards),
    }
}

/// Whether rockslop knows a part of a boot region, and whose it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Known {
    Of(Vec<Board>),
    No,
    /// a family rockslop has no list for
    NoList,
}

/// The SL6806 boot regions of `BOOTS` in their two parts: the boot loader
/// below the table, and the table (`table_line`). For triage's report; a
/// player is still only known by the whole.
const SL6806_PARTS: &[(Board, &str, &str)] = &[
    (Board::Yp4, "0576b660d86b481c5c0807d6eaaee02d3e7cfbb9fa35d2ba7f54419e7ddb8b30", "b813ca82fa7c0aa5232e9bf284ddfde2c5b931e74aec1c31ffba7d4aa1476917"),
    (Board::D30, "0576b660d86b481c5c0807d6eaaee02d3e7cfbb9fa35d2ba7f54419e7ddb8b30", "6536c08cb008489205f7b5cfe99d3a8109d77a22b5f2bda78e2ad84f4da311c8"),
    (Board::M7, "cd43935c6cfe659fae1de385781184545c2c6c4d8f391fed7c09fe177af8c6d0", "074b1a7e72b631eae6305bbe8bf48bc076bb3c0b2d577429b48f63dbdfbe18a5"),
];

/// Whose an image's boot loader is, and whose its partition table, each by
/// itself: which of the two is new.
pub fn parts_known(kind: Kind, img: &[u8]) -> (Known, Known) {
    use super::prints::either;
    let sum = |a: usize, b: usize| img.get(a..b).map(digest);
    match kind {
        Kind::Yp3 => {
            let row = |k: usize, hs: [((u32, u32), Option<String>); 2]| {
                let its = |r: &(u32, u32, &str)| hs.iter().any(|(at, h)| (r.0, r.1) == *at && h.as_deref() == Some(r.2));
                either(each_once(BOOTS.iter().filter(|(b, r)| b.kind() == kind && its(&r[k])).map(|(b, _)| *b)))
            };
            let at = |a: u32, b: u32| ((a, b), sum(a as usize, b as usize));
            (row(0, [at(0, 0xD000), at(0x60, 0x10a58)]), row(1, [at(0xD000, 0xD01C), at(0x11000, 0x11020)]))
        }
        Kind::Yp4 => {
            let loader = super::sl6806::partitions(img).and_then(|(at, _)| sum(0, at as usize));
            let table = table_line(kind, img).map(|t| digest(&t));
            let row = |h: Option<String>, of: fn(&(Board, &'static str, &'static str)) -> &'static str| either(SL6806_PARTS.iter().filter(|p| h.as_deref() == Some(of(p))).map(|p| p.0).collect());
            // (the whole known, so are both)
            let whole = |k| if let (Known::No, Boot::Is(b)) = (&k, boot(kind, img)) { Known::Of(vec![b]) } else { k };
            (whole(row(loader, |p| p.1)), whole(row(table, |p| p.2)))
        }
        Kind::Ts17 => (if super::ts17::other_loader(img).is_none() { Known::Of(vec![Board::Ts17, Board::Ts28]) } else { Known::No }, Known::NoList),
    }
}

/// Whether an SL6801 image's boot loader (below the partition table) is
/// one rockslop knows, whatever its table says.
pub fn known_loader(img: &[u8]) -> bool {
    let sum = |a: usize, b: usize| img.get(a..b).map(digest);
    let (h, other) = (sum(0, super::yp3::TABLE as usize), sum(0x60, 0x10a58));
    BOOTS.iter().any(|(b, r)| b.kind() == Kind::Yp3 && if *b == Board::Mp230 { other.as_deref() } else { h.as_deref() } == Some(r[0].2))
}

/// The boards whose stock builds have this table header (the SL6801's
/// sector at 0xD000, the MP230's at 0x11000): its FIRM entry gives stock's own length, which
/// nothing rewrites, so it holds with Rockbox on the unit too. Usually one;
/// more where boards share a build. A hint for the probe: the boot loader
/// is checked once the whole flash is read.
pub fn boards_of_table(kind: Kind, sector: &[u8]) -> Vec<Board> {
    let of = |n: usize| sector.get(..n).map(digest);
    let (h, longer) = (of(0x1C), of(0x20));
    each_once(BOOTS.iter().filter(|(b, r)| {
        b.kind() == kind && r.iter().any(|&(a, e, x)| (a, e) == (0xD000, 0xD01C) && h.as_deref() == Some(x) || (a, e) == (0x11000, 0x11020) && longer.as_deref() == Some(x))
    }).map(|(b, _)| *b))
}

/// The boards, in order, each once.
fn each_once(boards: impl Iterator<Item = Board>) -> Vec<Board> {
    let mut out = Vec::new();
    for b in boards {
        if !out.contains(&b) {
            out.push(b);
        }
    }
    out
}

/// The bytes of an image's boot region that must be the player's own for
/// it to be written back: the ranges `BOOTS` hashes. (The TS17 family has
/// no such list, and its boot chain is the same on each model: its model
/// text and where its table puts the firmware.)
pub fn boot_same(kind: Kind, a: &[u8], b: &[u8]) -> bool {
    let end = match kind {
        // (a table elsewhere is in what a restore writes: all of its sector)
        Kind::Yp3 => Some(super::yp3::table_elsewhere(a).map_or(0xD01C, |_| super::yp3::firmware_at(a) as usize)),
        Kind::Yp4 => window(kind, a).map(|w| w.0 as usize),
        Kind::Ts17 => {
            let of = |i: &[u8]| (super::ts17::model_in_cells(i), super::ts17::firmware_in_cells(i));
            return of(a) == of(b);
        }
    };
    end.is_none_or(|e| a.get(..e).is_some() && a.get(..e) == b.get(..e))
}

/// Stock firmware rockslop knows, by the SHA-256 of its firmware window
/// (what a restore writes; it is the same on every unit of a board). It
/// also tells the boards of a family apart. Add versions as they turn up.
pub(super) const KNOWN: &[(Board, &str, &str)] = &[
    (Board::Yp3, "yp3_2.0.43", "72c3484c208998740a8f7e5e69856947b81dce7a57ade8bc55a4b6f5ac9a9d44"),
    (Board::Yp3, "yp3_2.0.43 (Genai GN-408)", "179d8f0be1a4a44d1b5ee03bf4409055e8c156a03f9ab98d1bf6a5504693fd05"),
    (Board::Yp3, "FIRM 0x178418 build", "15732a19b54767621ff4276610bc26531c16a9a778142247240c49ce234e5310"),
    (Board::Yp3, "yp3_2.0.46 2511171203 (Anko JLR-80852)", "0a1d1c5671414390b7b52116840c055b07fb967d8ff68ccce1acac6e562ef8c6"),
    (Board::Yp3S, "yp3_2.0.43", "c5a3e26f050372be223dbdbf9adbfacaf7d84e457d95b4cd1914ccbd4dded338"),
    (Board::Yp3S, "yp3_2.0.43 2412061556 (black)", "45dad81483a8e69de03b7a532d19211ab51b10d6a2da5331e4696d6e53920e7c"),
    (Board::Yp3S, "yp3_2.0.43 2308151638", "64f25714b2b9d9d51b90dfcf548d3d9fddfaa82152d22c2fd3b68ec917b6b1b0"),
    (Board::Yp3S, "yp3_2.0.43 2306261109", "4ef060a3ed71fb0179ae1622a048f487a03181dd96c0fcc885d92778ec56eeee"),
    (Board::Yp3A, "yp3_2.0.0", "bd9e351bae0d1424166807ec8e82ef19c91c81274c8d8c4fbca8376efb7668c4"),
    // rockbox#24's unit (an A board in the black YP3-S's case), from its
    // owner's stock backup
    (Board::Yp3A, "yp3_2.0.0 2604221652", "0e27abc980d4229c09c8380eb1bb19de0cd30cf8c9a23e8370051023ab9e700f"),
    (Board::Yp3A, "yp3_2.0.0 2604271504 (PHONEPACE M200)", "0badf41ef20a5007708ea275104b00515ed0faea7fe4c4ec3c564e43ca94437f"),
    (Board::Yp3A, "yp3_2.0.0 2409131252 (Junglee JNG-5007MP)", "e5ed28facb3b2011b0850906a2743c86e378cf025ade403f062350b95097ac39"),
    (Board::Yp3A, "yp3_2.0.0 2603231641", "79ff783caee6d938b068285daf1f2ccc8c93b9e3a23fe47c3da151084ed6cd6c"),
    (Board::Yp3T28m, "yp3_2.0.43", "0e625c689ef465a3d5b4e41b6665e61869e28d9f5223316585108f77e142d891"),
    (Board::Yp3V, "rockbox#22's unit", "9bb4c3685a43344a5c35487740e69cfcf975b64286b940eb1170b603df66f596"),
    (Board::Yp3V, "Audiocular M61 (FIRM 0x17b0a0 build)", "553dab0ec90f54f89a9521d6de9b6f7fdd352c40b10385d8bd758a651ac01d00"),
    (Board::Yp3C, "yp3_2.0.43 2312051634", "a199807e43ccbd0f943d237460f785e1e4c6b7d890d14c56a347284fa7443027"),
    (Board::Yp3A2, "yp3_2.0.43 2404030933", "3b0a847b3cbc707438979c65c9dec780c3651a71b368a57cb78a77f4cadd7297"),
    (Board::Yp3C, "FIRM 0x194b40 build", "107df2effbfa2f63660ac0f7a2835ea774af79955d41fb94ddca169046a4bfcb"),
    (Board::Yp3T24ms, "yp3_2.0.46 2606251846 (Zenwire K1)", "59b3db15f2b055f0bcc4eb2ab516444fad76f19ba28242bdd8223b21e0c1d8ca"),
    (Board::Yp3M800, "yp3_2.0.43 2306271141", "2634b4d5bdeeecc4ccec112ddb4acde9db79c56a2eaf28e7ba0ce5f22199aadc"),
    (Board::Ts17, "TS17, 2026 units", "00d56c7165c63e1812a549b968310f978ee558bff6db5e2457615765bb9cf249"),
    // SL6806: FIRM up to the staging sector (`known_window`)
    (Board::Yp4, "YP4 1.3.3", "0d1f283f36f949fb5ce42e6ceda2820703b30920885ae62acb20dca9d4a5a4d1"),
    (Board::M7, "M7 1.3.7", "2b63bee039bd62486c56f7664885b5050ccef915b5a094f2ee10993373a7fe30"),
    (Board::D30, "D30 1.3.0", "1e91e47f2831dcc7cf7e4c6e6bc163705bd7d211d7350799cd1581b5ef045d17"),
    (Board::P20, "P20 1.3.6", "62dafec7abd0503fe934533022a699687d38cf968696262d72b278d93dbdf1b8"),
];

/// Where a restore writes on the unit an image is from: the family's
/// window, or (YP4 family) the one the image's own table gives.
pub fn window(kind: Kind, img: &[u8]) -> Option<(u32, u32)> {
    match kind {
        Kind::Yp4 => super::sl6806::window(img),
        Kind::Yp3 => super::yp3::window(img),
        Kind::Ts17 => Some(kind.geometry().writable),
    }
}

/// What `KNOWN` hashes: the restore window, but on the YP4 family only up
/// to the sector its ROM's WRITERAM programs, which holds other bytes on
/// some stock units (nothing writes below it at run time).
fn known_window(kind: Kind, img: &[u8]) -> Option<(u32, u32)> {
    match kind {
        Kind::Yp4 => window(kind, img).map(|(lo, _)| (lo, super::sl6806::STAGE)),
        _ => window(kind, img),
    }
}

/// `KNOWN`'s YP3-family builds again, hashed with only the window's bytes
/// its partition table's entries cover (`entries_only`): some units hold
/// data where no entry is and every other unit is erased (rockslop issue
/// 9's YP3, after its TONE), around firmware that is otherwise stock.
const KNOWN_ENTRIES: &[(Board, &str, &str)] = &[
    (Board::Yp3, "yp3_2.0.43", "739c75d5cfca0edf0ed232818deac41f9a1a0ca18c08d1fea6cdd397521de2d8"),
    (Board::Yp3, "yp3_2.0.43 (Genai GN-408)", "867fd0fc668296fce7c675eff36081cf3156b6897b5ef1b59731581e844141ff"),
    (Board::Yp3, "FIRM 0x178418 build", "aaaadcfbae55b8b5471d5f550471ca18edb053417f362e32c8dc8e6baf289313"),
    (Board::Yp3, "yp3_2.0.46 2511171203 (Anko JLR-80852)", "db525dcf036698464248d28631f0ddce3d4b51c01272382b4863430940975512"),
    (Board::Yp3S, "yp3_2.0.43", "24dbe877648aba80a58014d632fa297baa01a6ed75fbb88cd5c448fa491336b3"),
    (Board::Yp3S, "yp3_2.0.43 2306261109", "a2d49096b66f65ba16fea930a05e15cb570c9aff011ad7a3b3103fcfda074352"),
    (Board::Yp3A, "yp3_2.0.0", "c9a34ac2105e99fc6385ced571e3b5c75a1346a2e1f7e4a3a14ebf7740ccdc38"),
    (Board::Yp3A, "yp3_2.0.0 2604221652", "2e0471690219ae50622925a0db56473037d87a8eaa6495a04757eef4b46e661c"),
    (Board::Yp3A, "yp3_2.0.0 2604271504 (PHONEPACE M200)", "74fb5692179499d59dec77df907b3b8f9f16ea0cda206e3c68667039f93edb97"),
    (Board::Yp3A, "yp3_2.0.0 2409131252 (Junglee JNG-5007MP)", "2a76042828e83896b75257367c1ca11cafff4a688522cbd0cf215d931af3cec2"),
    (Board::Yp3A, "yp3_2.0.0 2603231641", "804d7f71ab72945fe63f33341920d3f4d3c552a2f304e2ec6560da76d169e83b"),
    (Board::Yp3T28m, "yp3_2.0.43", "45aac8e06f524f0280c577caaf4a26a6d4bdb743e04c465f538cc520464a90b3"),
    (Board::Yp3V, "rockbox#22's unit", "3880a4be8b5ba9ea178a05dfcc3bc658714e054b7c865bed5520ef30f634935b"),
    (Board::Yp3V, "Audiocular M61 (FIRM 0x17b0a0 build)", "046e53c16cbe198aab99bead24e4cc380d7c1bd49aaf4406de7eb798aa817d56"),
    (Board::Yp3C, "yp3_2.0.43 2312051634", "541b650c741cb9dce48b114ea2884088be394c93ca463ba308656c551f9e4cd3"),
    (Board::Yp3A2, "yp3_2.0.43 2404030933", "e2b7ef19c1e5561e96a04860b85b20ee4d682ad3b38d3788c680f768854cc130"),
    (Board::Yp3C, "FIRM 0x194b40 build", "bebb72f0a167507e4ebe37cd49c8c51a97b3c0546b33a704d4e27691b17df5a5"),
    (Board::Yp3T24ms, "yp3_2.0.46 2606251846 (Zenwire K1)", "65f0e71428927fd4eb0bffc333a461d67b6f0957f822ef85742c39fccced2aa3"),
    (Board::Yp3M800, "yp3_2.0.43 2306271141", "600a2cd69a349f67249e826b5b053d617a2339512aa45fe5ad890aa6e7d730df"),
];

/// The window `(a, b)` with only its partition table's entries kept, the
/// rest erased.
fn entries_only(img: &[u8], (a, b): (u32, u32)) -> Vec<u8> {
    let mut w = vec![0xff; (b - a) as usize];
    for (_, off, len) in super::yp3::entries(img) {
        let (lo, hi) = (off.max(a), off.saturating_add(len).min(b));
        if lo < hi {
            w[(lo - a) as usize..(hi - a) as usize].copy_from_slice(&img[lo as usize..hi as usize]);
        }
    }
    w
}

/// SHA-256 of what a YP3-family player's partitions hold in the window
/// (`KNOWN_ENTRIES`' rows): the same on every unit with that stock.
pub fn partitions_sum(img: &[u8]) -> String {
    hex(&sha256(&entries_only(img, Kind::Yp3.geometry().writable)))
}

/// `known_window`'s bytes. Stock never carries a model flag: one rockslop
/// wrote isn't part of it.
fn plain_window(kind: Kind, img: &[u8]) -> Option<Vec<u8>> {
    let (a, b) = known_window(kind, img)?;
    let mut win = img.get(a as usize..b as usize)?.to_vec();
    if kind == Kind::Yp3 {
        win[(super::flag::SECTOR - a) as usize..(super::flag::END - a) as usize].fill(0xff);
    }
    Some(win)
}

/// The known stock firmware an image holds, if any: its board and version.
pub fn known(kind: Kind, img: &[u8]) -> Option<(Board, &'static str)> {
    let (a, b) = known_window(kind, img)?;
    let win = plain_window(kind, img)?;
    let row = |rows: &'static [(Board, &'static str, &'static str)], h: String| rows.iter().find(|k| k.0.kind() == kind && k.2 == h).map(|k| (k.0, k.1));
    row(KNOWN, digest(&win))
        .or_else(|| (kind == Kind::Yp3).then(|| row(KNOWN_ENTRIES, digest(&entries_only(img, (a, b))))).flatten())
}

/// An image from outside the backups folder, checked.
pub struct Checked {
    pub data: Vec<u8>,
    /// the known stock firmware it holds: its board and version
    pub known: Option<(Board, &'static str)>,
    pub stock: bool,
    /// it has Rockbox's name in it
    pub rockbox: bool,
    /// it is what it was when it was taken (`load_sure`)
    pub sure: bool,
}

/// The checks an image from outside the backups folder (the player's card,
/// a file the user picked) must pass to be flashed at all: its size, its
/// checksum file, the player's partition table, and firmware where the
/// firmware goes. What firmware it is is the caller's call.
pub fn check_image(kind: Kind, path: &Path) -> Result<Checked, String> {
    let g = kind.geometry();
    let (img, sure) = load_sure(kind, path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if !has_table(kind, &img) {
        return Err(err!(E424, "{name} is not a {} flash backup (no partition table)", kind.name()));
    }
    let w = &img[g.writable.0 as usize..g.writable.1 as usize];
    if w.iter().all(|&b| b == 0xff) || w.iter().all(|&b| b == 0) {
        return Err(err!(E425, "{name} has no firmware in it (that part is blank)"));
    }
    Ok(Checked { sure, rockbox: rockbox_in(kind, &img), known: known(kind, &img), stock: is_stock_now(kind, &img, fingerprint(kind, &img)), data: img })
}

/// Take a stock image into the backups folder, or find the backup that
/// already holds it. It gets a checksum there, so one that has none it can
/// be checked by is refused, unless rockslop knows the firmware.
pub fn import(kind: Kind, path: &Path) -> Result<Backup, String> {
    let c = check_image(kind, path)?;
    if !c.stock {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        return Err(err!(
            E426,
            "{name} {}",
            if c.rockbox { "has Rockbox in it: it is not stock firmware" } else { "is not whole stock firmware: an install or a restore was cut short, or something changed it" }
        ));
    }
    if !c.sure {
        return Err(no_sum(path));
    }
    let fp = fingerprint(kind, &c.data);
    match find_same(kind, fp, &c.data) {
        Some(b) => Ok(b),
        None => save(kind, fp, true, &c.data),
    }
}

/// A stock backup on the card of a player running Rockbox, if one is
/// plugged in (its disk is mounted if need be), taken into the backups:
/// RETURN TO STOCK's next place to look after this computer.
pub fn from_card(kind: Kind) -> Result<Option<Backup>, String> {
    // several players' cards: which is this one's, nothing tells
    if matches!(sdcard::look(Some(kind)), Look::Absent | Look::NoMedia | Look::Several(_)) {
        return Ok(None);
    }
    // unplugged meanwhile, or not mountable: nothing found
    let card = match sdcard::wait_card(Some(kind), Duration::from_secs(15), |look, _| if matches!(look, Look::Absent) { sdcard::Tick::Cancel } else { sdcard::Tick::Go }) {
        Ok(c) => c,
        Err(e) => {
            crate::log::line("CARD", &format!("no search for a stock backup: {e}"));
            return Ok(None);
        }
    };
    let mut failed = None;
    for p in on_card(kind, &card.mount) {
        match import(kind, &p) {
            Ok(b) => return Ok(Some(b)),
            Err(e) => failed = Some(e),
        }
    }
    failed.map_or(Ok(None), Err)
}

/// Stock backups on a card rockslop has flashed: `.rockbox/<kind>-*-stock.bin`, newest first.
pub fn on_card(kind: Kind, mount: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(mount.join(".rockbox")) else { return Vec::new() };
    let mut v: Vec<Backup> = rd.filter_map(|e| parse(&e.ok()?.path())).filter(|b| b.kind == kind && b.stock).collect();
    v.sort_by(|a, b| b.stamp.cmp(&a.stamp));
    v.into_iter().map(|b| b.path).collect()
}

/// The checksum file next to a backup.
pub fn sidecar(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".sha256");
    PathBuf::from(s)
}

/// What a checksum file says of `image`, as sha256sum has it.
pub fn sum_line(name: &str, image: &[u8]) -> String {
    format!("{}  {name}\n", hex(&sha256(image)))
}

fn read_sum(path: &Path) -> Option<[u8; 32]> {
    let s = std::fs::read_to_string(sidecar(path)).ok()?;
    unhex32(s.split_whitespace().next()?)
}

/// Whether an image read from `path` matches the checksum file beside it
/// (none: there is none that can be read).
pub fn sums(path: &Path, image: &[u8]) -> Option<bool> {
    read_sum(path).map(|want| sha256(image) == want)
}

/// An image that isn't what its checksum file says.
pub fn mismatch(path: &Path) -> String {
    err!(E423, "{} is damaged (checksum mismatch)", path.display())
}

pub fn save(kind: Kind, fingerprint: u32, stock: bool, image: &[u8]) -> Result<Backup, String> {
    let (stamp, name) = free_name(|s| format!("{}-{fingerprint:08x}-{s}-{}.bin", kind.id(), if stock { "stock" } else { "other" }));
    let path = store(name, image)?;
    Ok(Backup { path, kind, fingerprint, stamp, stock })
}

/// A stamp, and the name with it that no file in the backup folder has: a
/// backup is never written over (two in one second, or a clock set back).
fn free_name(name: impl Fn(&str) -> String) -> (String, String) {
    loop {
        let s = stamp_now();
        let n = name(&s);
        if !dir().join(&n).exists() {
            return (s, n);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Keep one sector of a player's flash, where no whole backup is taken.
/// (Its name is not a backup's: `list` passes it over.)
pub fn save_sector(kind: Kind, at: u32, data: &[u8]) -> Result<PathBuf, String> {
    store(free_name(|s| format!("sector-0x{at:x}-{}-{s}.bin", kind.id())).1, data)
}

/// Write a file and force it to the disk: the erase that follows may be the
/// last this computer does before its power goes. (A folder on a file system
/// that has no such call, some network drives', is taken as it is.)
fn write_through(p: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::File::create(p)?;
    std::io::Write::write_all(&mut f, data)?;
    match sdcard::sync_file(&f) {
        Err(e) if !matches!(e.kind(), std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput) => Err(e),
        _ => Ok(()),
    }
}

/// A file in the backup folder, read back, with its checksum beside it,
/// all of it on the disk (the folder's entries too) when this returns.
fn store(name: String, image: &[u8]) -> Result<PathBuf, String> {
    let d = dir();
    let made: Vec<_> = d.ancestors().take_while(|a| !a.exists()).filter_map(Path::parent).map(Path::to_path_buf).collect();
    std::fs::create_dir_all(&d).map_err(|e| err!(E410, "backup folder {}: {e}", d.display()))?;
    made.iter().for_each(|up| sdcard::sync_dir(up));
    let path = d.join(&name);
    let tmp = d.join(format!(".{name}.part"));
    write_through(&tmp, image).map_err(|e| err!(E411, "write backup: {e}"))?;
    if !std::fs::read(&tmp).map(|r| r == image).unwrap_or(false) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err!(E412, "backup did not read back from disk"));
    }
    std::fs::rename(&tmp, &path).map_err(|e| err!(E413, "backup: {e}"))?;
    write_through(&sidecar(&path), sum_line(&name, image).as_bytes()).map_err(|e| err!(E414, "backup checksum: {e}"))?;
    sdcard::sync_dir(&d);
    Ok(path)
}

/// Load a backup (or any image the user picked), and whether it is sure to
/// be what it was when it was taken: it matches its checksum file, or its
/// firmware is a stock build rockslop knows. Without a checksum file that
/// can be read nothing tells; one that says otherwise is an error.
pub fn load_sure(kind: Kind, path: &Path) -> Result<(Vec<u8>, bool), String> {
    let (data, size) = (std::fs::read(path).map_err(|e| err!(E421, "{}: {e}", path.display()))?, kind.geometry().size as usize);
    if data.len() != size {
        return Err(err!(E422, "{} is {} bytes; a full flash image is {size}", path.display(), data.len()));
    }
    match sums(path, &data) {
        Some(true) => Ok((data, true)),
        sum => match (known(kind, &data).is_some(), sum) {
            (false, Some(_)) => Err(mismatch(path)),
            (sure, _) => Ok((data, sure)),
        },
    }
}

/// An image nothing says is undamaged (`load_sure`).
pub fn no_sum(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    err!(E433, "{name} has no readable checksum file (.sha256) beside it, so rockslop can't tell whether it is damaged")
}

/// Does the image carry Rockbox anywhere (plain, or TS17 cells decoded)?
pub fn has_rockbox(plain: &[u8]) -> bool {
    plain.windows(7).any(|w| w[0] == b'R' && w == b"Rockbox")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TS17 takes back a TS17's stock, not a TS28's, nor one whose table
    /// puts the firmware elsewhere: the rescue stub goes with a restore,
    /// and a stock that doesn't start leaves no way into download mode.
    #[test]
    fn another_lark_models_stock() {
        let image = |model: &str, sys: u32, fill: u8| {
            let mut head = vec![0u8; 0x200];
            head[..12].copy_from_slice(b"ACPT\x01\x01\xe8\x02\x01\x00\x18\x00");
            head[16..23].copy_from_slice(b"fw0_sys");
            head[28..32].copy_from_slice(&sys.to_le_bytes());
            head[32..36].copy_from_slice(&(0x1BB000 - sys).to_le_bytes());
            let mut version = vec![0u8; 0x40];
            version[0x18..0x18 + model.len()].copy_from_slice(model.as_bytes());
            let mut img = vec![fill; Kind::Ts17.geometry().size as usize];
            img[0x1000..0x1200].copy_from_slice(&Rdm::new().encode(&head, XIP_RUN));
            img[0x1320..0x1360].copy_from_slice(&Rdm::new().encode(&version, XIP_RUN));
            img
        };
        let mine = image("xlx_58209_TS17_01", 0x14000, 1);
        let fits = |img: &[u8]| fits(Kind::Ts17, img, &mine, &[Board::Ts17]);
        assert_eq!(fits(&image("xlx_58209_TS17_01", 0x14000, 2)), Ok(()), "another TS17's");
        assert!(fits(&image("xlx_TS28", 0x14000, 2)).is_err());
        assert!(fits(&image("xlx_58209_TS17_01", 0x18000, 2)).is_err());
    }

    /// A YP3 with data where no table entry is matches by its entries;
    /// every such row is a build `KNOWN` has.
    #[test]
    fn entries_only_window() {
        for k in KNOWN_ENTRIES {
            assert!(KNOWN.iter().any(|r| (r.0, r.1) == (k.0, k.1)), "{} {} is not in KNOWN", k.0.name(), k.1);
        }
        let mut img = vec![0xffu8; 2 << 20];
        let mut put = |at: usize, name: &[u8; 4], off: u32, len: u32| {
            img[at..at + 4].copy_from_slice(name);
            img[at + 4..at + 8].copy_from_slice(&off.to_le_bytes());
            img[at + 8..at + 12].copy_from_slice(&len.to_le_bytes());
        };
        put(0xd010, b"FIRM", 0xe000, 0x1000);
        put(0xd020, b"TONE", 0x10000, 0x38);
        put(0xd030, b"PSMP", 0x1fc000, 0x4000);
        img[0xe000..0xf000].fill(0x11);
        img[0x10000..0x10038].fill(0x22);
        let win = (0xe000, 0x1fc000);
        let clean = entries_only(&img, win);
        assert_eq!(clean, img[0xe000..0x1fc000], "an erased unit is its own window");
        let mut junk = img.clone();
        junk[0x10038..0x10100].fill(0x33);
        junk[0x1fb000..0x1fc000].fill(0);
        assert_eq!(entries_only(&junk, win), clean, "data where no entry is");
        junk[0xe800] = 0;
        assert_ne!(entries_only(&junk, win), clean, "the firmware itself");
    }

    /// A TS17 is the same unit after stock saves its settings: its
    /// Bluetooth address names it, hashed; without one, the range's CRC.
    #[test]
    fn ts17_unit_ids() {
        let mut img = vec![0xffu8; 4 << 20];
        let crc = fingerprint(Kind::Ts17, &img);
        img[0x3334f8..0x3334fe].copy_from_slice(b"BT_MAC");
        img[0x333508..0x333514].copy_from_slice(b"0123456789ab");
        let id = fingerprint(Kind::Ts17, &img);
        assert_ne!(id, crc);
        assert_eq!(format!("{id:08x}"), hex(&sha256(b"0123456789ab"))[..8], "the address's hash, not the address");
        img[0x335000..0x335010].fill(0x5a);
        assert_eq!(fingerprint(Kind::Ts17, &img), id, "settings saved since");
        img[0x333508] = b'f';
        assert_ne!(fingerprint(Kind::Ts17, &img), id, "another unit");
    }

    /// What a picked image goes through before RETURN TO STOCK takes it.
    #[test]
    fn image_checks() {
        let path = std::env::temp_dir().join(format!("rockslop-test-{}.bin", std::process::id()));
        let check = |img: &[u8]| {
            std::fs::write(&path, img).unwrap();
            check_image(Kind::Yp3, &path).map(|c| (c.known, c.stock)).map_err(|e| e[..4].to_string())
        };
        let mut img = vec![0xffu8; 2 << 20];
        img[0xd010..0xd014].copy_from_slice(b"FIRM");
        assert_eq!(check(&img), Err("E425".into()), "blank firmware window");
        img[0x10000..0x10004].copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(check(&img), Ok((None, false)), "its first sector blank: half written");
        img[0xe000..0xe008].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(check(&img), Ok((None, true)), "unknown firmware");
        assert_eq!(check(&img[..1 << 20]), Err("E422".into()), "size");
        img[0x20000..0x20007].copy_from_slice(b"Rockbox");
        assert_eq!(check(&img), Ok((None, false)), "not stock");
        assert_eq!(import(Kind::Yp3, &path).map_err(|e| e[..4].to_string()).err(), Some("E426".into()));
        img[0xd010] = 0;
        assert_eq!(check(&img), Err("E424".into()), "no partition table");
        img[..4].copy_from_slice(b"HLKJ");
        img[0x20..0x24].copy_from_slice(&0x11000u32.to_le_bytes());
        assert_eq!(check(&img), Err("E424".into()), "none where its boot loader looks");
        img[0x11010..0x11014].copy_from_slice(b"FIRM");
        assert_eq!(check(&img), Ok((None, false)), "another layout's table");
        let _ = std::fs::remove_file(&path);
        assert!(KNOWN.iter().all(|k| unhex32(k.2).is_some()));
    }

    #[test]
    fn stamp_shape() {
        let s = super::stamp_now();
        assert_eq!(s.len(), 15);
        assert!(s.starts_with("20"));
    }

    /// The YP4 family's stock is known by FIRM up to the staging sector,
    /// from the unit's own table (the M7's FIRM is lower).
    #[test]
    fn sl6806_known_window() {
        let mut img = vec![0xffu8; 0x400000];
        let mut put = |o: usize, b: &[u8]| img[o..o + b.len()].copy_from_slice(b);
        put(0, b"HLKJ");
        put(0x20, &0xb000u32.to_le_bytes());
        for (k, w) in [2u32, 3, 0x30, 0].iter().enumerate() {
            put(0xb000 + k * 4, &w.to_le_bytes());
        }
        put(0xb010, b"FIRM");
        put(0xb014, &0xc000u32.to_le_bytes());
        put(0xb018, &0x1000u32.to_le_bytes());
        put(0xb020, b"PSMP");
        put(0xb024, &0x3fc000u32.to_le_bytes());
        put(0xb028, &0x4000u32.to_le_bytes());
        assert_eq!(window(Kind::Yp4, &img), Some((0xc000, 0x3fc000)));
        assert_eq!(known_window(Kind::Yp4, &img), Some((0xc000, 0x3fb000)));
        assert_eq!(known(Kind::Yp4, &img), None);
        assert_eq!(known_window(Kind::Yp3, &img), Some(Kind::Yp3.geometry().writable));
    }

    /// A restore takes only the player's own boot region, and then only
    /// this unit's backup or this model's known stock.
    #[test]
    fn restore_takes_only_what_fits() {
        let g = Kind::Yp3.geometry();
        let cur = vec![0x5au8; g.size as usize];
        assert_eq!(boot(Kind::Yp3, &cur), Boot::Unknown);
        assert_eq!(boot(Kind::Ts17, &cur), Boot::Unchecked);
        // the table's moving checksum doesn't count; the FIRM entry does
        let mut img = cur.clone();
        img[0xD01D] ^= 1;
        assert!(boot_same(Kind::Yp3, &img, &cur));
        img[0xD018] ^= 1;
        assert!(!boot_same(Kind::Yp3, &img, &cur));
        assert!(fits(Kind::Yp3, &img, &cur, &[Board::Yp3]).is_err());
        // stock with the player's boot region fits, from any unit (the
        // settings sector changes as a player runs)
        let (a, _) = g.unit;
        let mut stock = cur.clone();
        stock[a as usize] ^= 1;
        assert_eq!(fits(Kind::Yp3, &stock, &cur, &[Board::Yp3]), Ok(()));
        // Rockbox: this unit's own backup only
        let mut own = cur.clone();
        own[0xE000..0xE007].copy_from_slice(b"Rockbox");
        assert_eq!(fits(Kind::Yp3, &own, &cur, &[Board::Yp3]), Ok(()));
        let mut other = own.clone();
        other[a as usize] ^= 1;
        assert!(fits(Kind::Yp3, &other, &cur, &[Board::Yp3]).is_err());
    }
}
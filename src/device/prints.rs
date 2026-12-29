//! What decides an install, in short lines for triage's report: a report
//! whose kit never arrives can still be judged. Only what every player with
//! the same stock shares: no Bluetooth address, no serial, no calibration.

use super::backup::{self, Known};
use super::board::{self, Board};
use super::{sl6806, ts17, yp3, Kind};
use crate::pkg::{hex, sha256};

/// The report's first lines, in this order (`triage::Archive::body`).
pub const FIRST: [&str; 10] = ["MODEL", "BOOT LOADER", "TABLE", "PARTITIONS", "FIRM", "BUILD", "VERSION", "RECORD", "KEY LEVELS", "VERDICT"];

/// The most partitions a line names.
const MOST: usize = 12;

struct Table {
    at: u32,
    sum: Option<String>,
    parts: Vec<(String, u32, u32)>,
}

fn table(kind: Kind, img: &[u8]) -> Option<Table> {
    let sum = |b: Option<&[u8]>| b.map(|b| hex(&sha256(b)));
    match kind {
        Kind::Yp3 => {
            let at = yp3::table_elsewhere(img).unwrap_or(yp3::TABLE);
            let parts: Vec<_> = yp3::entries_at(img, at).into_iter().map(|(n, o, l)| (String::from_utf8_lossy(&n).into_owned(), o, l)).collect();
            // (up to FIRM's length: its checksum moves)
            (!parts.is_empty()).then(|| Table { at, sum: sum(img.get(at as usize..).and_then(|t| t.get(..0x1C))), parts })
        }
        Kind::Yp4 => {
            let (at, parts) = sl6806::partitions(img)?;
            Some(Table { at, sum: sum(backup::table_line(kind, img).as_deref()), parts: parts.into_iter().map(|p| (p.name, p.offset, p.length)).collect() })
        }
        Kind::Ts17 => {
            let (raw, parts) = ts17::table_in_cells(img)?;
            Some(Table { at: 0x1000, sum: sum(Some(&raw)), parts })
        }
    }
}

fn known(k: &Known) -> String {
    match k {
        Known::Of(b) => format!("known: {}", b.iter().map(|b| b.name()).collect::<Vec<_>>().join(", ")),
        Known::No => "unknown".into(),
        Known::NoList => "rockslop has no list of these".into(),
    }
}

/// The lines from the whole flash.
pub fn of(kind: Kind, img: &[u8]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let (loader, tab) = backup::parts_known(kind, img);
    let t = table(kind, img);
    let end = match (kind, &t) {
        (_, Some(t)) => t.at,
        (Kind::Ts17, _) => 0x1000,
        _ => yp3::TABLE,
    };
    let sum = |a: u32, b: u32| img.get(a as usize..b as usize).map(|r| hex(&sha256(r)));
    out.push(("BOOT LOADER", format!("0x0-0x{end:x}, sha256 {}, {}", sum(0, end).unwrap_or_default(), known(&loader))));
    let Some(t) = t else {
        out.push(("TABLE", "none rockslop can read".into()));
        return out;
    };
    out.push(("TABLE", format!("at 0x{:x}, sha256 {}, {}", t.at, t.sum.unwrap_or_default(), known(&tab))));
    let mut parts: Vec<String> = t.parts.iter().take(MOST).map(|(n, o, l)| format!("{n} 0x{o:x}+0x{l:x}")).collect();
    if t.parts.len() > MOST {
        parts.push(format!("{} more", t.parts.len() - MOST));
    }
    out.push(("PARTITIONS", parts.join(", ")));

    let rockbox = backup::rockbox_in(kind, img);
    let name = if kind == Kind::Ts17 { "fw0_sys" } else { "FIRM" };
    let firm = t.parts.iter().find(|p| p.0 == name).and_then(|(_, o, l)| Some((*o, *l, o.checked_add(*l)?)));
    let bytes = firm.and_then(|(a, _, b)| img.get(a as usize..b as usize));
    if let (Some((a, l, _)), Some(b)) = (firm, bytes) {
        let whose = if rockbox { " (Rockbox is on it, not stock)" } else { "" };
        out.push(("FIRM", format!("0x{a:x}, length 0x{l:x}, sha256 {}{whose}", hex(&sha256(b)))));
    } else {
        out.push(("FIRM", "none in the table, or past the flash's end".into()));
    }
    out.push((
        "BUILD",
        match backup::known(kind, img) {
            Some((b, v)) => format!("listed: {v}, the {}'s", b.name()),
            None if rockbox => "not stock now: Rockbox is on it".into(),
            None if kind == Kind::Yp3 => format!("not listed, partitions sha256 {}", backup::partitions_sum(img)),
            None => "not listed".into(),
        },
    ));
    if let Some(b) = bytes.filter(|_| !rockbox && kind != Kind::Ts17) {
        // the image header's build time, YYMMDDhhmm in decimal (F-0289)
        let time = b.get(4..8).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).filter(|t| (1_000_000_000..u32::MAX).contains(t));
        let text = if kind == Kind::Yp3 { crate::newstock::version(b) } else { None };
        out.push(("VERSION", format!("{}, build time {}", text.unwrap_or_else(|| "no name found".into()), time.map_or("none".into(), |t| t.to_string()))));
    }
    if kind == Kind::Yp3 && !rockbox {
        out.push(("SET UP", board::set_up(img).say()));
    }
    match kind {
        Kind::Yp3 => out.push(("RECORD", board::record_of(img).unwrap_or_else(|| "none".into()))),
        Kind::Ts17 => out.push(("RECORD", ts17::model_in_cells(img).map_or("no model text".into(), |m| format!("model text {m}")))),
        Kind::Yp4 => {}
    }
    out
}

/// Which of the boot loader and the partition table is new to rockslop.
pub fn new_part(kind: Kind, img: &[u8]) -> &'static str {
    match backup::parts_known(kind, img) {
        (Known::No, Known::No) => "a boot loader and a partition table rockslop doesn't know",
        (Known::No, _) => "a boot loader rockslop doesn't know, with a partition table it knows",
        (_, Known::No) => "a partition table rockslop doesn't know, with a boot loader it knows",
        _ => "a boot loader and a partition table rockslop knows, but not together",
    }
}

/// The boards, each once, or `No`.
pub(super) fn either(b: Vec<Board>) -> Known {
    if b.is_empty() { Known::No } else { Known::Of(b) }
}

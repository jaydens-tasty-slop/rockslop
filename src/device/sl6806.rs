//! SmartLink SL6806 players (YP4, M7, D30): what rockslop knows so far,
//! from the yp4 port's measurements. Not wired in yet: flashing waits
//! for the 6806 service payload.
//!
//! The boot ROM's download mode (hold M while connecting USB) answers as
//! 301a:2800 like the SL6801's, told apart by its serial
//! (`yp3::SERIAL_SL6806`). Its WRITERAM erases and programs NOR sector
//! `STAGE` as it goes, so nothing is staged before the whole flash has
//! been read and kept, and `STAGE` is written back last.

pub const FLASH_SIZE: u32 = 4 << 20;
pub const SECTOR: u32 = 4096;
/// Rockbox's image goes from 0x10000; the loader and its table below,
/// and PSMP (settings) above, stay.
pub const WRITABLE: (u32, u32) = (0x10000, 0x3fc000);
/// The sector the ROM's WRITERAM programs: the gap between TONE and
/// PSMP, outside every partition (blank in the YP4's stock).
pub const STAGE: u32 = 0x3fb000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub offset: u32,
    pub length: u32,
    pub crc: u16,
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// The boot header's partition table. "HLKJ" at 0 and the table's offset
/// at +0x20 (u32 LE). At the table: a count, three words (3, 0x30, 0), then
/// 16-byte entries {name[4], offset, length, u16 0, u16 crc}. FIRM, the
/// one booted, comes first. Returns the table's offset and the entries,
/// or None for anything else, a table that leaves the loader's 64 KiB
/// or a partition that leaves the flash.
pub fn partitions(img: &[u8]) -> Option<(u32, Vec<Part>)> {
    if img.get(..4)? != b"HLKJ" {
        return None;
    }
    let at = u32_at(img, 0x20)?;
    if at >= WRITABLE.0 {
        return None;
    }
    let t = at as usize;
    let count = u32_at(img, t)? as usize;
    if count == 0 || count > 64 || (u32_at(img, t + 4)?, u32_at(img, t + 8)?) != (3, 0x30) {
        return None;
    }
    let mut parts = Vec::with_capacity(count);
    for k in 0..count {
        let e = img.get(t + 16 + k * 16..t + 32 + k * 16)?;
        let name = String::from_utf8_lossy(&e[..4]).trim_end_matches('\0').to_string();
        let (offset, length) = (u32_at(e, 4)?, u32_at(e, 8)?);
        if offset.checked_add(length)? > FLASH_SIZE {
            return None;
        }
        parts.push(Part { name, offset, length, crc: u16::from_le_bytes([e[14], e[15]]) });
    }
    Some((at, parts))
}

/// Which boards an image's header allows, by its table's offset: the M7's
/// sits at 0xb000, the YP4's and D30's at 0xf000 (those two are told apart
/// by their stock windows' hashes, when known). Board ids as packages name
/// them.
pub fn boards(img: &[u8]) -> &'static [&'static str] {
    match partitions(img) {
        Some((0xb000, _)) => &["m7"],
        Some((0xf000, _)) => &["yp4", "d30"],
        _ => &[],
    }
}

/// The header's layout fits where rockslop writes: FIRM first, at the
/// window's start, and no partition rockslop keeps (PSMP) inside it.
pub fn fits(parts: &[Part]) -> bool {
    let firm = parts.first().is_some_and(|p| p.name == "FIRM" && p.offset == WRITABLE.0);
    let kept = parts.iter().filter(|p| p.name == "PSMP").all(|p| p.offset >= WRITABLE.1);
    firm && kept
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header laid out as the YP4's, with the table at `at`.
    fn image(at: u32, parts: &[(&str, u32, u32)]) -> Vec<u8> {
        let mut img = vec![0xffu8; 0x11000];
        img[..4].copy_from_slice(b"HLKJ");
        img[0x20..0x24].copy_from_slice(&at.to_le_bytes());
        let t = at as usize;
        for (k, w) in [parts.len() as u32, 3, 0x30, 0].iter().enumerate() {
            img[t + k * 4..t + k * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        for (k, (name, off, len)) in parts.iter().enumerate() {
            let e = t + 16 + k * 16;
            img[e..e + 4].fill(0);
            img[e..e + name.len()].copy_from_slice(name.as_bytes());
            img[e + 4..e + 8].copy_from_slice(&off.to_le_bytes());
            img[e + 8..e + 12].copy_from_slice(&len.to_le_bytes());
            img[e + 12..e + 16].copy_from_slice(&[0, 0, 0x34, 0x12]);
        }
        img
    }

    // the YP4's offsets, FIRM's and TONE's lengths (yp4's measurements);
    // the other lengths fill the gaps
    const YP4: [(&str, u32, u32); 5] =
        [("FIRM", 0x10000, 0x1aaf44), ("PICS", 0x1db000, 0xab000), ("FONT", 0x286000, 0x173000), ("TONE", 0x3f9000, 0x1571), ("PSMP", 0x3fc000, 0x4000)];

    #[test]
    fn yp4_header() {
        let img = image(0xf000, &YP4);
        let (at, parts) = partitions(&img).unwrap();
        assert_eq!(at, 0xf000);
        assert_eq!(parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["FIRM", "PICS", "FONT", "TONE", "PSMP"]);
        assert_eq!((parts[3].offset, parts[3].length, parts[3].crc), (0x3f9000, 0x1571, 0x1234));
        assert!(fits(&parts));
        assert_eq!(boards(&img), ["yp4", "d30"]);
        // the staging sector is outside every partition
        assert!(parts.iter().all(|p| STAGE + SECTOR <= p.offset || STAGE >= p.offset + p.length));
        assert_eq!(boards(&image(0xb000, &YP4)), ["m7"]);
    }

    #[test]
    fn odd_headers() {
        let img = image(0xf000, &YP4);
        let mut bad = img.clone();
        bad[0] = b'X';
        assert_eq!(partitions(&bad), None, "no HLKJ");
        assert_eq!(boards(&bad), [] as [&str; 0]);
        assert_eq!(partitions(&image(0x10000, &YP4)), None, "a table past the loader");
        assert_eq!(partitions(&image(0xf000, &[("FIRM", 0x10000, 0x400000)])), None, "past the flash");
        assert_eq!(boards(&image(0xc000, &YP4)), [] as [&str; 0], "a table offset no known board has");
        let moved = image(0xf000, &[("FIRM", 0x20000, 0x1000), ("PSMP", 0x3fc000, 0x4000)]);
        assert!(!fits(&partitions(&moved).unwrap().1), "FIRM elsewhere");
        let low = image(0xf000, &[("FIRM", 0x10000, 0x1000), ("PSMP", 0x3f0000, 0x4000)]);
        assert!(!fits(&partitions(&low).unwrap().1), "PSMP inside the window");
    }
}

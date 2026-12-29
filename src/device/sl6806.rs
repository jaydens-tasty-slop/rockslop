//! SmartLink SL6806 players (YP4, M7, D30), from the yp4 port's
//! measurements (docs/yp4/README.md).
//!
//! The boot ROM's download mode (hold M while connecting USB) answers as
//! 301a:2800 like the SL6801's, told apart by its serial
//! (`yp3::SERIAL_SL6806`). rockslop drives the flash with the ROM's own
//! commands, and only five of them (`Op`): after INIT, its read, 4 KiB
//! erase, program (a page at a time: `PAGE`) and CRC all work in both
//! download modes. Nothing
//! is staged in RAM: the ROM's WRITERAM programs NOR sector `STAGE` as it
//! goes. The M-key mode is the ROM's, so a flash cut short is recovered
//! by holding M while connecting again.

use super::bot::{Bot, Data, Pipe};
use super::yp3::{PID_ROM, SERIAL_SL6806, VID};
use crate::err;
use std::time::Duration;

/// Rockbox's USB ids (VID 0x1209, pid.codes), one per build: the YP4's,
/// the M7's (from 2026-12-18; builds before then answered as the YP3's
/// 0x0001) and the D30's.
pub const PID_ROCKBOX_YP4: u16 = 0x0004;
pub const PID_ROCKBOX_M7: u16 = 0x0005;
pub const PID_ROCKBOX_D30: u16 = 0x0006;

pub const FLASH_SIZE: u32 = 4 << 20;
pub const SECTOR: u32 = 4096;
/// What one program command carries: a flash page. The ROM programs page by
/// page and doesn't read USB meanwhile; with more on its way than its buffer
/// takes, a packet can lose its first bytes, and the ROM then waits for them
/// for good (yp4, on a real YP4: 14 silences in about 1,900 commands of
/// 4096 bytes, none in 4,096 of 256).
pub const PAGE: u32 = 256;
/// The YP4's window: Rockbox's image goes from FIRM (0x10000); the loader
/// and its table below, and PSMP (settings) above, stay. Each unit's own
/// table decides (`window`): the M7's FIRM is at 0xc000.
pub const WRITABLE: (u32, u32) = (0x10000, 0x3fc000);
/// The sector the ROM's WRITERAM programs: the gap between TONE and
/// PSMP, outside every partition (blank in the YP4's stock).
pub const STAGE: u32 = 0x3fb000;
/// Where stock's TONE starts on the YP4, M7 and D30. The P20 has the D30's
/// boot loader and names, but another panel and charge current, and its
/// TONE at `TONE_P20`: the table alone tells (Y4-F-0256 to 0259), with
/// Rockbox on it as well.
pub const TONE: u32 = 0x3f9000;
pub const TONE_P20: u32 = 0x3f7000;

/// The ROM commands rockslop sends, and no others (smtlink_dump's
/// encodings). yp4 found 04 hangs the ROM, 06 erases the whole chip, 0x83
/// and up hang it, and WRITERAM (09) programs NOR: none can be expressed.
#[derive(Clone, Copy, Debug)]
enum Op {
    Program = 2,
    Erase4k = 3,
    Read = 7,
    Init = 0x81,
    Crc = 0x82,
}

fn cdb(op: Op, len: u32, addr: u32) -> [u8; 16] {
    let mut c = [0u8; 16];
    c[0] = 0xc0;
    c[1] = op as u8;
    c[2..6].copy_from_slice(&len.to_le_bytes());
    c[6..10].copy_from_slice(&addr.to_le_bytes());
    c
}

/// The ROM's flash checksum: CRC-16, polynomial 0x1021, from 0xffff.
pub fn crc16(d: &[u8]) -> u16 {
    const TABLE: [u16; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut t = i as u16;
            t ^= t >> 4;
            table[i] = t ^ (t << 5) ^ (t << 12);
            i += 1;
        }
        table
    };
    let mut crc = 0xffffu16;
    for &b in d {
        crc = (crc << 8) ^ TABLE[((crc >> 8) as u8 ^ b) as usize];
    }
    crc
}

/// What a sector needs to hold `new`: nothing, or erasing, then
/// programming unless the new contents are blank.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    Same,
    Rewrite { program: bool },
}

pub fn plan(old: &[u8], new: &[u8]) -> Plan {
    if old == new {
        Plan::Same
    } else {
        Plan::Rewrite { program: new.iter().any(|&b| b != 0xff) }
    }
}

/// The SL6806 boot ROM in download mode.
pub struct Rom {
    bot: Bot,
    ready: bool,
    /// how often a step is tried in all (`TRIES`; fewer until it answers)
    tries: u32,
    /// how often it stopped answering, and was reset
    pub silences: u32,
    /// it went silent, and no try brought it back
    pub lost: bool,
}

/// The ROM may stop answering in the middle of a write (`PAGE` says why, and
/// keeps it from happening as far as is known). A USB reset brings it back,
/// though not always at the first try.
const TRIES: u32 = 16;
/// Until it has answered once: a download mode that closed never will, and
/// the user is asked to connect again. (A real YP4 left silent by a stopped
/// install took one reset here, and two in a row later.)
const FIRST_TRIES: u32 = 4;

/// A step that failed.
enum Fail {
    /// no answer, or a wrong one: worth a reset and another try
    Silent(String),
    /// the ROM answers, and the result is bad
    Bad(String),
}

impl From<String> for Fail {
    fn from(e: String) -> Fail {
        Fail::Silent(e)
    }
}

impl Rom {
    /// Opens 301a:2800, and only an SL6806's: nothing is sent to another chip.
    pub fn open() -> Result<Rom, String> {
        let mut bot = Bot::new(Pipe::open(VID, PID_ROM, |s| s == Some(SERIAL_SL6806))?, false, true);
        bot.drain();
        match bot.serial() {
            Some(s) if s == SERIAL_SL6806 => Ok(Rom { bot, ready: false, tries: FIRST_TRIES, silences: 0, lost: false }),
            s => Err(err!(E280, "the player in download mode is not an SL6806 (serial {}): nothing was sent to it", s.unwrap_or_else(|| "unknown".into()))),
        }
    }

    pub fn serial(&self) -> Option<String> {
        self.bot.serial()
    }

    /// It answers: from here on it is worth all the tries.
    pub fn answers(&mut self) {
        self.tries = TRIES;
    }

    /// `step`, from its start again after a USB reset each time the ROM
    /// goes silent in it.
    fn steady<T>(&mut self, mut step: impl FnMut(&mut Rom) -> Result<T, Fail>) -> Result<T, String> {
        let mut n = 1;
        loop {
            let e = match step(self) {
                Ok(v) => return Ok(v),
                Err(Fail::Bad(e)) => return Err(e),
                Err(Fail::Silent(e)) if n >= self.tries => {
                    self.lost = true;
                    return Err(e);
                }
                Err(Fail::Silent(e)) => e,
            };
            crate::log::line("ROM", &format!("{e}: USB reset, try {} of {}", n + 1, self.tries));
            // (unplugged: the first error says more)
            if self.bot.revive(|s| s == Some(SERIAL_SL6806)).is_err() {
                self.lost = true;
                return Err(e);
            }
            // the kernel's disk driver may ask it something first
            super::pause(Duration::from_millis(if n == 1 { 300 } else { 2000 }));
            self.bot.drain();
            self.ready = false;
            self.silences += 1;
            n += 1;
        }
    }

    fn exec(&mut self, op: Op, len: u32, addr: u32, data: Data, timeout: Duration) -> Result<Vec<u8>, String> {
        // the NOR is set up by INIT, before any other flash command: without
        // it a program or CRC can wedge the ROM's USB until M+USB
        if !self.ready {
            self.bot.exec(&cdb(Op::Init, 2, 0), 16, Data::None, Duration::from_secs(2))?;
            self.ready = true;
        }
        self.bot.exec(&cdb(op, len, addr), 16, data, timeout)
    }

    /// Up to a sector from `addr`.
    pub fn read(&mut self, addr: u32, n: u32) -> Result<Vec<u8>, String> {
        self.steady(|r| Ok(r.read_once(addr, n)?))
    }

    fn read_once(&mut self, addr: u32, n: u32) -> Result<Vec<u8>, String> {
        let n = n.min(SECTOR);
        self.exec(Op::Read, n, addr, Data::In(n as usize), Duration::from_secs(2))
    }

    /// The boot header and its table, where the flash has them (the rest
    /// blank): enough for `partitions` and `boards`.
    pub fn header(&mut self) -> Result<Vec<u8>, String> {
        let mut img = self.read(0, SECTOR)?;
        let at = u32::from_le_bytes([img[0x20], img[0x21], img[0x22], img[0x23]]) & !(SECTOR - 1);
        if &img[..4] == b"HLKJ" && at >= SECTOR && at < WRITABLE.0 {
            img.resize(at as usize, 0xff);
            img.extend(self.read(at, SECTOR)?);
        }
        Ok(img)
    }

    /// The whole flash, a sector at a time (~5 s).
    pub fn read_all(&mut self, mut progress: impl FnMut(f32)) -> Result<Vec<u8>, String> {
        let mut img = Vec::with_capacity(FLASH_SIZE as usize);
        for a in (0..FLASH_SIZE).step_by(SECTOR as usize) {
            img.extend(self.read(a, SECTOR)?);
            progress((a + SECTOR) as f32 / FLASH_SIZE as f32);
        }
        Ok(img)
    }

    /// The ROM's CRC-16 of `n` bytes from `addr`.
    pub fn crc(&mut self, addr: u32, n: u32) -> Result<u16, String> {
        self.steady(|r| Ok(r.crc_once(addr, n)?))
    }

    fn crc_once(&mut self, addr: u32, n: u32) -> Result<u16, String> {
        let d = self.exec(Op::Crc, n, addr, Data::In(2), Duration::from_secs(5))?;
        Ok(u16::from_le_bytes([d[0], d[1]]))
    }

    /// One sector to `data`: left as it is if it holds it already, else
    /// erased, programmed and checked by the ROM's CRC. Only inside the
    /// unit's window (`window`). Says whether it wrote. If the ROM goes
    /// silent, the whole sector is done again from its read: an erase or a
    /// program cut short leaves anything in it.
    pub fn write_sector(&mut self, addr: u32, data: &[u8], win: (u32, u32)) -> Result<bool, String> {
        let sane = win.0 >= 2 * SECTOR && win.1 <= FLASH_SIZE - SECTOR;
        if !sane || data.len() != SECTOR as usize || addr % SECTOR != 0 || addr < win.0 || addr + SECTOR > win.1 {
            return Err(err!(E281, "refused a write of {} bytes at 0x{addr:06x}: outside 0x{:06x}..0x{:06x}", data.len(), win.0, win.1));
        }
        let mut wrote = false;
        self.steady(|r| r.write_once(addr, data, &mut wrote))?;
        Ok(wrote)
    }

    fn write_once(&mut self, addr: u32, data: &[u8], wrote: &mut bool) -> Result<(), Fail> {
        let old = self.read_once(addr, SECTOR)?;
        let Plan::Rewrite { program } = plan(&old, data) else { return Ok(()) };
        *wrote = true;
        self.exec(Op::Erase4k, SECTOR, addr, Data::None, Duration::from_secs(3))?;
        super::pause(Duration::from_millis(2));
        if program {
            // the sector's first page last: cut short in the firmware's first
            // sector, its header is missing (`backup::marks_unfinished`).
            // (A blank page is there already, erased)
            for (i, page) in data.chunks(PAGE as usize).enumerate().rev().filter(|(_, p)| p.iter().any(|&b| b != 0xff)) {
                self.exec(Op::Program, PAGE, addr + i as u32 * PAGE, Data::Out(page), Duration::from_secs(3))?;
            }
        }
        let (got, want) = (self.crc_once(addr, SECTOR)?, crc16(data));
        if got != want {
            return Err(Fail::Bad(err!(E282, "sector 0x{addr:06x} did not verify (CRC {got:04x}, expected {want:04x})")));
        }
        Ok(())
    }
}

/// The user didn't bring download mode back in time.
pub fn no_rom() -> String {
    err!(E284, "the player did not come back in download mode within 5 minutes; nothing was written")
}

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
/// sits at 0xb000, the YP4's and D30's at 0xf000. Those two have the same
/// entries; their stock layouts (YP4 1.3.3, D30 1.3.0: one version each
/// seen) put FONT at 0x286000 and 0x2c0000. rockslop never writes the
/// table, so that still tells with Rockbox on the player; another FONT
/// offset leaves both. The P20 has the D30's boot loader and its TONE
/// elsewhere (`TONE`). Board ids as packages name them.
pub fn boards(img: &[u8]) -> &'static [&'static str] {
    match partitions(img) {
        Some((0xb000, _)) => &["m7"],
        Some((0xf000, parts)) if parts.iter().any(|p| p.name == "TONE" && p.offset == TONE_P20) => &["p20"],
        Some((0xf000, parts)) => match parts.iter().find(|p| p.name == "FONT").map(|p| p.offset) {
            Some(0x286000) => &["yp4"],
            Some(0x2c0000) => &["d30"],
            _ => &["yp4", "d30"],
        },
        _ => &[],
    }
}

/// Where its table puts FONT, for the log ("FONT at 0x286000").
pub fn font(img: &[u8]) -> Option<u32> {
    partitions(img)?.1.iter().find(|p| p.name == "FONT").map(|p| p.offset)
}

/// Where rockslop may write on this unit, from its own table: from FIRM
/// (the first entry, above the table) up to PSMP (settings), both on
/// sector boundaries. None for any other layout: nothing is written then.
pub fn window(img: &[u8]) -> Option<(u32, u32)> {
    let (at, parts) = partitions(img)?;
    let firm = parts.first().filter(|p| p.name == "FIRM")?;
    let psmp = parts.iter().find(|p| p.name == "PSMP")?;
    let (lo, hi) = (firm.offset, psmp.offset);
    let ok = lo > at && lo % SECTOR == 0 && hi % SECTOR == 0 && hi > lo && hi <= FLASH_SIZE - SECTOR;
    ok.then_some((lo, hi))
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
        assert_eq!(window(&img), Some(WRITABLE));
        assert_eq!(boards(&img), ["yp4"]);
        // the D30's stock layout moves FONT; another offset leaves both
        let mut d30 = YP4;
        d30[2] = ("FONT", 0x2c0000, 0xca39c);
        assert_eq!(boards(&image(0xf000, &d30)), ["d30"]);
        d30[2].1 = 0x290000;
        assert_eq!(boards(&image(0xf000, &d30)), ["yp4", "d30"]);
        // the staging sector is outside every partition
        assert!(parts.iter().all(|p| STAGE + SECTOR <= p.offset || STAGE >= p.offset + p.length));
        assert_eq!(boards(&image(0xb000, &YP4)), ["m7"]);
        // the M7's FIRM sits right above its table
        let m7 = image(0xb000, &[("FIRM", 0xc000, 0x1000), ("PSMP", 0x3fc000, 0x4000)]);
        assert_eq!(window(&m7), Some((0xc000, 0x3fc000)));
    }

    #[test]
    fn rom_commands() {
        // CRC-16/CCITT-FALSE's check value
        assert_eq!(crc16(b"123456789"), 0x29b1);
        assert_eq!(crc16(&[]), 0xffff);
        assert_eq!(cdb(Op::Crc, 0x1000, 0x3f9000)[..10], [0xc0, 0x82, 0, 0x10, 0, 0, 0, 0x90, 0x3f, 0]);
        assert_eq!(cdb(Op::Init, 2, 0)[..3], [0xc0, 0x81, 2]);
        let (blank, data) = (vec![0xffu8; 4096], vec![0x5au8; 4096]);
        assert_eq!(plan(&data, &data), Plan::Same);
        assert_eq!(plan(&blank, &data), Plan::Rewrite { program: true });
        assert_eq!(plan(&data, &blank), Plan::Rewrite { program: false });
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
        let w = |parts: &[(&str, u32, u32)]| window(&image(0xf000, parts));
        assert_eq!(w(&[("PICS", 0x10000, 0x1000), ("FIRM", 0x20000, 0x1000), ("PSMP", 0x3fc000, 0x4000)]), None, "FIRM not first");
        assert_eq!(w(&[("FIRM", 0x10000, 0x1000)]), None, "no PSMP");
        assert_eq!(w(&[("FIRM", 0xe000, 0x1000), ("PSMP", 0x3fc000, 0x4000)]), None, "FIRM below the table");
        assert_eq!(w(&[("FIRM", 0x10800, 0x1000), ("PSMP", 0x3fc000, 0x4000)]), None, "FIRM off a sector");
        assert_eq!(w(&[("FIRM", 0x10000, 0x1000), ("PSMP", 0xf000, 0x1000)]), None, "PSMP below FIRM");
        assert_eq!(w(&[("FIRM", 0x10000, 0x1000), ("PSMP", 0x400000, 0)]), None, "PSMP past the flash");
    }
}

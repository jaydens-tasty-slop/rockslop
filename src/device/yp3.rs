//! YP3 (SmartLink SL6801) boot ROM recovery mode, USB 301a:2800.
//!
//! The ROM speaks USB mass storage BOT with vendor CDBs (0xC0 | cmd);
//! protocol from smtlink_dump.c (Smartlink firmware dumper). Everything
//! that touches flash goes through the rockbox-yp3 service payload
//! (payloads/yp3/svc.c, loaded at 0x806000) exactly as yp3dev/yp3.py does:
//! the ROM's own flash commands hang in the watchdog-return ROM state.

use super::bot::{Bot, Data, Pipe};
use crate::err;
use std::time::Duration;

pub const VID: u16 = 0x301a;
pub const PID_ROM: u16 = 0x2800;
pub const PID_STOCK: u16 = 0x2801;
pub const PID_ROCKBOX: u16 = 0x0001; // VID 0x1209

pub const FLASH_SIZE: u32 = 2 * 1024 * 1024;
pub const SECTOR: u32 = 4096;
/// The payload refuses writes outside this (bootloader + partition table
/// below, settings/calibration above).
pub const WRITABLE: (u32, u32) = (0xE000, 0x1FC000);
/// The partition table (FIRM, TONE, PSMP), below the firmware.
pub const TABLE: u32 = 0xD000;

/// The partition table's entries in a flash image: after a 16-byte header,
/// up to 8 of 16 bytes, each a name, an offset and a length (a slot with
/// no name is skipped).
pub fn entries(img: &[u8]) -> Vec<([u8; 4], u32, u32)> {
    entries_at(img, table_at(img))
}

/// The same of a table at `table`.
pub fn entries_at(img: &[u8], table: u32) -> Vec<([u8; 4], u32, u32)> {
    let word = |a: usize| img.get(a..a + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    (0..8)
        .filter_map(|i| (table as usize).checked_add(16 + 16 * i))
        .filter_map(|e| {
            let name: [u8; 4] = img.get(e..e.checked_add(4)?)?.try_into().ok()?;
            name.iter().all(u8::is_ascii_alphanumeric).then_some((name, word(e + 4)?, word(e + 8)?))
        })
        .collect()
}
/// Where a boot loader's own header puts the partition table, if that isn't
/// `TABLE`: another flash layout (rockbox issues 42 and 44: 0x11000, inside
/// what a package for `TABLE` writes).
pub fn table_elsewhere(img: &[u8]) -> Option<u32> {
    let at = u32::from_le_bytes(img.get(0x20..0x24)?.try_into().ok()?);
    (img.starts_with(b"HLKJ") && at != TABLE).then_some(at)
}

/// Where a flash image's partition table is.
pub fn table_at(img: &[u8]) -> u32 {
    table_elsewhere(img).unwrap_or(TABLE)
}

/// The MP230's partition table. Its boot loader is longer than the
/// family's (F-0298): it ends at 0x10a57, and FIRM starts at 0x12000.
pub const TABLE_MP230: u32 = 0x11000;

/// The first words of the MP230's boot loader header (F-0298, F-0303):
/// magic, load address, entry, the payload's offset, length and CRC-16.
pub const HEADER_MP230: [u32; 6] = [0x4a4b_4c48, 0x81_fc00, 0x82_0041, 0x60, 0x1_09f8, 0xbfda];

pub fn mp230_header(img: &[u8]) -> bool {
    let word = |i: usize| img.get(4 * i..4 * i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    (0..HEADER_MP230.len()).all(|i| word(i) == Some(HEADER_MP230[i])) && word(8) == Some(TABLE_MP230)
}

/// The lowest address to write on a player whose flash starts with `head`:
/// past its boot loader and partition table, and never below `WRITABLE`.
pub fn lowest(head: &[u8]) -> u32 {
    table_at(head).saturating_add(SECTOR).clamp(WRITABLE.0, WRITABLE.1)
}

/// Where a flash image's firmware may be written. None: a table further up
/// than the family's, with no FIRM right behind it.
pub fn window(img: &[u8]) -> Option<(u32, u32)> {
    let lo = lowest(img);
    let ok = lo == WRITABLE.0 || entries(img).iter().any(|e| &e.0 == b"FIRM" && e.1 == lo);
    ok.then_some((lo, WRITABLE.1))
}

/// Where the partition table is on the players a Rockbox image is made for,
/// by the load and entry words in its header: the boot loader copies its
/// start from another place on each (F-0300).
pub fn made_for(image: &[u8]) -> u32 {
    let word = |a: usize| image.get(a..a + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if (word(0x10), word(0x14)) == (Some(0x80_4c40), Some(0x80_4c41)) { TABLE_MP230 } else { TABLE }
}

/// Where an SL6801 image's firmware starts: the sector after its partition
/// table, wherever that is.
pub fn firmware_at(img: &[u8]) -> u32 {
    table_at(img).saturating_add(SECTOR)
}

pub const CPUID: u32 = 0x410F_C241;
/// The NOR chips rockslop writes, by their RDID bytes: the P25Q16H most
/// units carry (docs/hardware.md), and the GigaDevice GD25Q16 on some
/// (rockslop issue 9). The number tells the payload which idle state to
/// insist on before an erase or a program (svc.c, flash_idle_ok).
pub const CHIPS: &[([u8; 3], &str, u32)] = &[([0x85, 0x60, 0x15], "P25Q16H", 0), ([0xc8, 0x40, 0x15], "GD25Q16", 1)];

/// A chip rockslop writes: its name and the payload's number for it.
pub fn chip(jedec: [u8; 3]) -> Option<(&'static str, u32)> {
    CHIPS.iter().find(|c| c.0 == jedec).map(|c| (c.1, c.2))
}
pub const CHARGE_LIMIT_MV: u32 = 4180;
/// The SL6801's boot ROM in download mode answers with this serial.
pub const SERIAL_SL6801: &str = "20201111000001";
/// Its boot ROM, at the bottom of the address space.
pub const BOOT_ROM: (u32, u32) = (0, 0x5c000);
/// The SL6806's boot ROM (YP4, M7, D30) answers as 301a:2800 too, with
/// this serial. Its WRITERAM writes flash, so nothing here may run on it.
pub const SERIAL_SL6806: &str = "20220320000001";
/// And so does the YP4's stock firmware, as a USB disk, with this one.
pub const SERIAL_SL6806_STOCK: &str = "20221008000002";

/// The SL6801's download mode, for sure: every one seen so far, on Linux,
/// Windows and macOS, gave this very serial. Nothing is sent to a player
/// that gives another or none.
pub fn is_sl6801(serial: Option<&str>) -> bool {
    serial == Some(SERIAL_SL6801)
}

/// An SL6806 player's serial, in download mode or stock's.
pub fn is_sl6806(serial: Option<&str>) -> bool {
    matches!(serial, Some(SERIAL_SL6806 | SERIAL_SL6806_STOCK))
}

pub(super) const CMD_WRITERAM: u8 = 9;
pub(super) const CMD_RUNRAM: u8 = 10;
pub(super) const LOAD: u32 = 0x806000;
pub(super) const ENTRY: u32 = 0x806001;
pub(super) const ARGS: u32 = 0x806c00;
const RESULT: u32 = 0x806c40;
pub(super) const STAGE: u32 = 0x807000;
pub(super) const SVC_MAGIC: u32 = 0x5653_3359;
pub(super) const REPLY_MAGIC: u32 = 0x5052_3359;
// ROM reply buffer: descriptor 0x800de8 + 8; the tiny reader sits after it
pub(super) const TINY_AT: u32 = 0x800de8 + 8 + 64;

const SVC: &[u8] = include_bytes!("../../payloads/yp3/svc.bin");
/// The same, refusing to write below 0x12000 instead of 0xE000.
pub(super) const SVC_12000: &[u8] = include_bytes!("../../payloads/yp3/svc-12000.bin");

/// smtlink_dump.c read_mem for the 6801: copy `len` bytes from the address
/// in the CDB to the reply buffer (memcpy at ROM 0xb2a).
const TINY: [u16; 10] = [0xf8d4, 0x2210, 0xf8d4, 0x1219, 0x80e2, 0xf640, 0x332b, 0xf104, 0x0008, 0x4718];

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
pub enum Op {
    Info = 0,
    Read32 = 1,
    Write32 = 2,
    PmuRead = 3,
    PmuWrite = 4,
    Boot = 5,
    ResetToRom = 6,
    FlashCrc = 7,
    FlashSector = 8,
    FlashRead = 9,
    Jedec = 10,
}

const STATUS: [&str; 12] = [
    "ok",
    "bad_args",
    "spi_busy",
    "spi_timeout",
    "flash_state",
    "wel",
    "wip_timeout",
    "verify",
    "stage_crc",
    "pmu",
    "pmu_flags",
    "unchanged",
];

pub struct Yp3 {
    bot: Bot,
    tiny_loaded: bool,
    svc_loaded: bool,
    /// the lowest address to write (`lowest`), once its header is read
    low: Option<u32>,
    pub serial: Option<String>,
    /// the payload's number for the NOR chip, once read (`jedec`); an
    /// unknown chip gets the P25Q16H's checks, which refuse anything else
    chip: Option<u32>,
    /// what the keys tested here read, for a report
    pub keys: Vec<String>,
    /// and the model they said it is
    pub tested: Option<super::board::Board>,
    /// when `awake` last asked it something
    asked: std::time::Instant,
}

fn cdb(cmd: u8, len: u32, addr: u32) -> [u8; 16] {
    let mut c = [0u8; 16];
    c[0] = 0xc0;
    c[1] = cmd;
    c[2..6].copy_from_slice(&len.to_le_bytes());
    c[6..10].copy_from_slice(&addr.to_le_bytes());
    c
}

pub fn crc32(d: &[u8]) -> u32 {
    crc32fast::hash(d)
}

/// A sector write the payload reported as failed (the simulator's failure
/// demo raises it too).
pub fn sector_failed(addr: u32, why: &str) -> String {
    err!(E315, "sector 0x{addr:06x}: {why}")
}

impl Yp3 {
    pub fn open() -> Result<Yp3, String> {
        // one without a serial (so far) is opened only to ask it again
        let pipe = match Pipe::open(VID, PID_ROM, is_sl6801) {
            Err(e) if e.starts_with("E210") => Pipe::open(VID, PID_ROM, |s| !is_sl6806(s))?,
            p => p?,
        };
        let mut bot = Bot::new(pipe, false, true);
        let serial = bot.serial();
        if is_sl6806(serial.as_deref()) {
            return Err(err!(E267, "this is a YP4-family player (YP4, M7 or D30), not a YP3: pick the YP4 family. Nothing was written"));
        }
        if !is_sl6801(serial.as_deref()) {
            return Err(err!(
                E286,
                "the player in download mode doesn't say which chip it has (serial {}), and what rockslop sends a YP3 would damage a YP4, M7 or D30: nothing was sent to it. Unplug it, then hold its key and plug it in again, into another USB port if this comes back",
                serial.as_deref().unwrap_or("unknown")
            ));
        }
        bot.drain();
        Ok(Yp3 { bot, tiny_loaded: false, svc_loaded: false, low: None, serial, chip: None, keys: Vec::new(), asked: std::time::Instant::now(), tested: None })
    }

    /// A command that may run twice (it reads, or puts the same bytes at the
    /// same place in RAM). On Windows another program's command to the disk
    /// can come between two of ours, and ours then fails (E224): once more
    /// before the job ends over it. Never for a flash write.
    fn twice<'a>(&mut self, cdb: &[u8], cdb_len: u8, data: impl Fn() -> Data<'a>, timeout: Duration) -> Result<Vec<u8>, String> {
        match self.bot.exec(cdb, cdb_len, data(), timeout) {
            Err(e) if e.starts_with("E224") => {
                crate::log::line("USB", &format!("{e}: once more"));
                super::pause(Duration::from_millis(300));
                self.bot.exec(cdb, cdb_len, data(), timeout)
            }
            r => r,
        }
    }

    /// While a question is open: something asked now and then, or Windows may
    /// put the player to sleep, and the next command gets no answer. What
    /// goes wrong here shows at that command.
    pub fn awake(&mut self) {
        if self.asked.elapsed() > Duration::from_secs(1) {
            let _ = self.inquiry();
            self.asked = std::time::Instant::now();
        }
    }

    /// SCSI INQUIRY: vendor/product string ("SMTLINK DEVICE 2.00").
    pub fn inquiry(&mut self) -> Result<String, String> {
        let mut c = [0u8; 16];
        c[0] = 0x12;
        c[4] = 0x24;
        let d = self.twice(&c, 6, || Data::In(0x24), Duration::from_secs(2))?;
        Ok(String::from_utf8_lossy(&d[8..]).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string())
    }

    pub fn write_mem(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        for (i, chunk) in data.chunks(1024).enumerate() {
            let a = addr + (i * 1024) as u32;
            self.twice(&cdb(CMD_WRITERAM, chunk.len() as u32, a), 16, || Data::Out(chunk), Duration::from_secs(2))?;
        }
        Ok(())
    }

    /// RAM read, 64 bytes per ROM transaction.
    pub fn read_mem(&mut self, addr: u32, n: usize) -> Result<Vec<u8>, String> {
        if !self.tiny_loaded {
            let code: Vec<u8> = TINY.iter().flat_map(|h| h.to_le_bytes()).collect();
            self.write_mem(TINY_AT, &code)?;
            self.tiny_loaded = true;
        }
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let k = (n - out.len()).min(64);
            let a = addr + out.len() as u32;
            let d = self.twice(&cdb(CMD_RUNRAM, a, TINY_AT | 1), 16, || Data::In(k), Duration::from_secs(2))?;
            out.extend_from_slice(&d);
        }
        Ok(out)
    }

    fn load_svc(&mut self) -> Result<(), String> {
        if !self.svc_loaded {
            let svc = if self.low.is_some_and(|l| l > WRITABLE.0) { SVC_12000 } else { SVC };
            self.write_mem(LOAD, svc)?;
            let back = self.read_mem(LOAD, svc.len())?;
            if back != svc {
                return Err(err!(E230, "payload did not read back from RAM"));
            }
            self.svc_loaded = true;
        }
        Ok(())
    }

    /// Run one payload op; (status, the 16 reply words).
    pub fn call(&mut self, op: Op, a: [u32; 3], stage: Option<&[u8]>, timeout: Duration) -> Result<(&'static str, [u32; 16]), String> {
        self.load_svc()?;
        let mut args = Vec::with_capacity(128);
        for w in [SVC_MAGIC, op as u32, a[0], a[1], a[2]] {
            args.extend_from_slice(&w.to_le_bytes());
        }
        args.resize(128, 0); // also clears RESULT
        self.write_mem(ARGS, &args)?;
        if let Some(s) = stage {
            self.write_mem(STAGE, s)?;
        }
        let run = cdb(CMD_RUNRAM, 0, ENTRY);
        let mut raw = match op {
            Op::FlashSector | Op::Boot | Op::ResetToRom => self.bot.exec(&run, 16, Data::In(64), timeout)?,
            _ => self.twice(&run, 16, || Data::In(64), timeout)?,
        };
        let words = |r: &[u8]| -> [u32; 16] {
            let mut w = [0u32; 16];
            for i in 0..16 {
                w[i] = u32::from_le_bytes(r[i * 4..i * 4 + 4].try_into().unwrap());
            }
            w
        };
        let mut w = words(&raw);
        if w[0] != REPLY_MAGIC || w[1] != op as u32 {
            // the RESULT mirror is authoritative (yp3dev reads it)
            raw = self.read_mem(RESULT, 64)?;
            w = words(&raw);
            if w[0] != REPLY_MAGIC || w[1] != op as u32 {
                return Err(err!(E231, "{op:?}: bad payload reply"));
            }
        }
        let st = STATUS.get(w[2] as usize).copied().unwrap_or("unknown");
        Ok((st, w))
    }

    pub fn ok(&mut self, op: Op, a: [u32; 3]) -> Result<[u32; 16], String> {
        let (st, w) = self.call(op, a, None, Duration::from_secs(5))?;
        if st != "ok" {
            return Err(err!(E232, "{op:?}: {st}"));
        }
        Ok(w)
    }

    /// One 32-bit word of the SoC's address space, through the payload.
    pub fn read32(&mut self, addr: u32) -> Result<u32, String> {
        Ok(self.ok(Op::Read32, [addr, 0, 0])?[3])
    }

    /// A 32-bit write (a peripheral's register: never flash, never the
    /// PMU); the word read back after it.
    pub fn write32(&mut self, addr: u32, v: u32) -> Result<u32, String> {
        Ok(self.ok(Op::Write32, [addr, v, 0])?[3])
    }

    pub fn info(&mut self) -> Result<[u32; 16], String> {
        self.ok(Op::Info, [0; 3])
    }

    pub fn jedec(&mut self) -> Result<[u8; 3], String> {
        let w = self.ok(Op::Jedec, [0; 3])?;
        let b = w[3].to_le_bytes();
        let j = [b[0], b[1], b[2]];
        self.chip = Some(chip(j).map_or(0, |c| c.1));
        Ok(j)
    }

    pub fn pmu_read(&mut self, idx: u32) -> Result<u32, String> {
        Ok(self.ok(Op::PmuRead, [idx, 0, 0])?[3])
    }

    pub fn pmu_write(&mut self, idx: u32, v: u32) -> Result<(), String> {
        self.ok(Op::PmuWrite, [idx, v, 0]).map(|_| ())
    }

    /// Battery mV (stock method) and charge enable; charging is switched
    /// off at CHARGE_LIMIT_MV, since nothing in ROM USB stops it.
    pub fn battery_guard(&mut self) -> Result<(u32, bool, bool), String> {
        let mv = self.millivolts()?;
        let charge = self.pmu_read(0x17)?;
        let mut stopped = false;
        if charge & 4 != 0 && mv >= CHARGE_LIMIT_MV {
            self.pmu_write(0x17, charge & !4)?;
            stopped = true;
        }
        Ok((mv, charge & 4 != 0 && !stopped, stopped))
    }

    /// The cell's mV (stock's method; arb's yp3 power.py). A PMU that lost
    /// power (a flat cell; the YP3-S's chord with its slide switch off)
    /// comes back with the ADC off (PMU[0x47] bit 0), and every sample
    /// reads 0, which is 2.80 V: it's switched on in a write of its own (a
    /// sample asked in the same write converts nothing) and left on, as
    /// stock does. A 0 after that gets one more try, then counts.
    fn millivolts(&mut self) -> Result<u32, String> {
        let mut r47 = self.pmu_read(0x47)?;
        if r47 & 1 == 0 {
            r47 |= 1;
            self.pmu_write(0x47, r47)?;
        }
        let mut raw = 0;
        for _ in 0..2 {
            self.pmu_write(0x47, r47 | 0x10)?;
            super::pause(Duration::from_millis(50));
            raw = self.pmu_read(0x2e)? & 127;
            self.pmu_write(0x47, r47 & !0x10)?;
            if raw != 0 {
                break;
            }
        }
        Ok((2800.0 + 14.173 * raw as f32) as u32)
    }

    /// A PMU that lost all power (the YP3-S's and YP3-A's download chord is
    /// done with the slide switch off; a flat cell) reads PMU00/20 =
    /// 0x48/0x3c, and the payload won't reset from that (on the YP3 a
    /// reset from it once booted to a dark screen). Set the pair the
    /// board set-up leaves, each write read back, first: from that the
    /// reset starts Rockbox (yp3-a, on the YP3-A, 2026-12-14). Anything
    /// else is left for the payload to judge.
    fn warm_pmu(&mut self) -> Result<(), String> {
        let (p00, p20) = (self.pmu_read(0)?, self.pmu_read(0x20)?);
        if p00 & !0x80 != 0x48 || p20 != 0x3c {
            return Ok(());
        }
        for (reg, v) in [(0x20, 0x2f), (0, 0x08)] {
            self.pmu_write(reg, v)?;
            let got = self.pmu_read(reg)?;
            if got != v {
                return Err(err!(E332, "the player's power chip didn't take the start-up setting (PMU{reg:02x} reads 0x{got:02x}, not 0x{v:02x}): switch it off and on to start it"));
            }
        }
        Ok(())
    }

    /// Stop charging regardless (before leaving the player in ROM USB).
    pub fn charge_off(&mut self) -> Result<(), String> {
        let charge = self.pmu_read(0x17)?;
        if charge & 4 != 0 {
            self.pmu_write(0x17, charge & !4)?;
        }
        Ok(())
    }

    /// CRC32 of `count` sectors from `start` (computed on the player).
    pub fn flash_crcs(&mut self, start: u32, count: u32) -> Result<Vec<u32>, String> {
        let mut out = Vec::new();
        let mut s = start;
        while s < start + count {
            let n = (start + count - s).min(256);
            let (st, _) = self.call(Op::FlashCrc, [s * SECTOR, n, 0], None, Duration::from_secs(8))?;
            if st != "ok" {
                return Err(err!(E320, "flash CRC: {st}"));
            }
            let raw = self.read_mem(STAGE, n as usize * 4)?;
            out.extend(raw.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())));
            s += n;
        }
        Ok(out)
    }

    pub fn read_sector(&mut self, addr: u32) -> Result<Vec<u8>, String> {
        self.ok(Op::FlashRead, [addr, SECTOR, 0])?;
        self.read_mem(STAGE, SECTOR as usize)
    }

    /// The player's own lowest address to write: from its boot loader's
    /// header, and from then on with the payload that keeps to it too.
    fn low(&mut self) -> Result<u32, String> {
        if let Some(l) = self.low {
            return Ok(l);
        }
        let l = lowest(&self.read_sector(0)?);
        self.low = Some(l);
        if l > WRITABLE.0 {
            self.svc_loaded = false;
        }
        Ok(l)
    }

    /// Erase + program + verify one sector on the player. Ok(false) if it
    /// already matched.
    pub fn write_sector(&mut self, addr: u32, data: &[u8]) -> Result<bool, String> {
        assert_eq!(data.len(), SECTOR as usize);
        if addr < self.low()? || addr >= WRITABLE.1 {
            return Err(err!(E310, "refusing to write protected sector 0x{addr:06x}"));
        }
        let chip = match self.chip {
            Some(c) => c,
            None => self.jedec().map(|j| chip(j).map_or(0, |c| c.1))?,
        };
        let (st, _) = self.call(Op::FlashSector, [addr, crc32(data), chip], Some(data), Duration::from_secs(8))?;
        match st {
            "ok" => Ok(true),
            "unchanged" => Ok(false),
            e => Err(sector_failed(addr, e)),
        }
    }

    /// Reset into the flashed image (clears the recovery reason). The
    /// player drops off USB, so no reply is expected.
    pub fn boot(&mut self) -> Result<(), String> {
        self.load_svc()?;
        self.warm_pmu()?;
        let mut args = Vec::new();
        for w in [SVC_MAGIC, Op::Boot as u32, 0, 0, 0] {
            args.extend_from_slice(&w.to_le_bytes());
        }
        args.resize(128, 0);
        self.write_mem(ARGS, &args)?;
        // A reply means the PMU flags looked wrong and it did not reset.
        match self.bot.exec(&cdb(CMD_RUNRAM, 0, ENTRY), 16, Data::In(64), Duration::from_millis(2500)) {
            Ok(r) => {
                let st = u32::from_le_bytes(r[8..12].try_into().unwrap());
                Err(err!(E330, "reset refused: {}", STATUS.get(st as usize).unwrap_or(&"?")))
            }
            Err(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_table_elsewhere() {
        let boot = |at: u32| [&b"HLKJ"[..], &[0; 28], &at.to_le_bytes()].concat();
        assert_eq!(super::table_elsewhere(&boot(super::TABLE)), None);
        assert_eq!(super::table_elsewhere(&boot(0x11000)), Some(0x11000));
        assert_eq!(super::table_elsewhere(&[0xff; 0x24]), None, "no boot loader header to go by");
        assert_eq!(super::table_elsewhere(b"HLKJ"), None);
    }
}

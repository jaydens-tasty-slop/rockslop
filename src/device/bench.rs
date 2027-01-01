//! Simulated players for the tests, at the level of the USB commands: the
//! drivers, their write guards and the whole install code run as they are,
//! and every erase and program that would reach a flash is written down.
//! Each test thread has its own bench, with its own data folder, brakes
//! and port (`usb::PORT_VAR`). Nothing here holds stock firmware: made-up
//! bytes stand in for the regions the tables know by hash (`stands_for`).

use super::bot::Data;
use super::rdm::{Rdm, XIP_RUN};
use super::usb::{self, Attached};
use super::{backup, sl6806, ts17, yp3, Kind, Mode, ROCKBOX_VID};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

pub struct Player {
    pub kind: Kind,
    pub port: &'static str,
    pub mode: Mode,
    pub flash: Vec<u8>,
    /// every erase and program: (start, end), whatever it changed
    pub writes: Vec<(u32, u32)>,
    /// files and folders forced to this computer's disk before the first
    pub flushed: (usize, usize),
    /// the cable goes, or the cell, after this many erases and programs
    pub cut: Option<usize>,
    /// commands it was sent
    pub heard: usize,
    /// the serial it gives, where that isn't its chip's own
    pub serial: Option<Option<&'static str>>,
    /// an SL6806's ROM that goes silent at every so manieth command, until
    /// a USB reset (0: never), and how often it did
    pub silent_every: usize,
    pub silences: usize,
    /// a YP3 on Windows' disk driver: every so manieth command fails there
    /// (0: never), lost or done in turn; and the next with it, if `twice`
    pub fails_every: usize,
    pub fails_twice: bool,
    /// the sector write that fails there, counted from 1 (0: none)
    pub fails_write: usize,
    pub failed: usize,
    /// silent for good after so many commands: no reset helps (a key that
    /// puts u32::MAX on the ladder: silent while it's pressed)
    pub deaf_after: usize,
    /// USB resets it got
    pub revived: usize,
    /// the chip id an Actions ROM answers
    pub chip: u16,
    /// writes to an Actions player's RAM and jumps into it, and restarts of
    /// its stock firmware into download mode
    pub loaded: usize,
    pub kicks: usize,
    silent: bool,
    /// INIT since the last reset
    init: bool,
    ram: Vec<u8>,
    regs: HashMap<u32, u32>,
    /// the YP3 family's key ladder, now
    pub ladder: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// its other registers, as written
    pub words: HashMap<u32, u32>,
    /// the pads (bank, number) something on the board holds low: a card in
    /// its slot
    pub low: Vec<(u32, u32)>,
    /// pads that became an output
    pub driven: Vec<(u32, u32)>,
}

/// The SL6801's GPIO banks: a pad's field of `bits` bits in the words at `at`.
fn pad(words: &HashMap<u32, u32>, at: u32, (b, n): (u32, u32), bits: u32) -> u32 {
    let per = 32 / bits;
    words.get(&(0x4008_1000 + 0x40 * b + at + 4 * (n / per))).copied().unwrap_or(0) >> (bits * (n % per)) & ((1 << bits) - 1)
}

impl Player {
    pub fn new(kind: Kind, port: &'static str, flash: Vec<u8>) -> Player {
        assert_eq!(flash.len(), kind.geometry().size as usize);
        let regs = match kind {
            // PMU: up, the charger off, the ADC on, a cell at about 4.07 V
            Kind::Yp3 => HashMap::from([(0, 0x08), (0x20, 0x2f), (0x47, 1), (0x2e, 90)]),
            Kind::Ts17 => HashMap::from([(ts17::BAT_ADC, 3900 * 1024 / 300)]),
            Kind::Yp4 => HashMap::new(),
        };
        Player { kind, port, mode: Mode::Rom, flash, writes: Vec::new(), flushed: (0, 0), cut: None, heard: 0, serial: None, silent_every: 0, silences: 0, fails_every: 0, fails_twice: false, fails_write: 0, failed: 0, deaf_after: usize::MAX, revived: 0, chip: ts17::CHIP, loaded: 0, kicks: 0, silent: false, init: false, ram: vec![0; 0x40000], regs, ladder: std::sync::Arc::new(0xff0.into()), words: HashMap::new(), low: Vec::new(), driven: Vec::new() }
    }

    fn ids(&self) -> (u16, u16, Option<&'static str>) {
        let (vid, pid, own) = self.own_ids();
        (vid, pid, self.serial.unwrap_or(own))
    }

    fn own_ids(&self) -> (u16, u16, Option<&'static str>) {
        match (self.kind, self.mode) {
            (k, Mode::Rockbox) => (ROCKBOX_VID, k.rockbox_pids()[0], None),
            (Kind::Yp3, Mode::Rom) => (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6801)),
            (Kind::Yp3, Mode::Stock) => (yp3::VID, yp3::PID_STOCK, None),
            (Kind::Ts17, Mode::Rom) => (ts17::VID, ts17::PID_ADFU, None),
            (Kind::Ts17, Mode::Stock) => (ts17::VID, ts17::PID_STOCK, None),
            (Kind::Yp4, Mode::Rom) => (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6806)),
            (Kind::Yp4, Mode::Stock) => (yp3::VID, yp3::PID_ROM, Some(yp3::SERIAL_SL6806_STOCK)),
        }
    }

    fn restart(&mut self) {
        self.mode = if backup::is_stock(self.kind, &self.flash) { Mode::Stock } else { Mode::Rockbox };
    }

    fn ram(&mut self, addr: u32, n: usize) -> &mut [u8] {
        let base = if self.kind == Kind::Yp3 { 0x80_0000 } else { 0x0101_0000 };
        let a = addr.checked_sub(base).expect("an address in RAM") as usize;
        &mut self.ram[a..a + n]
    }

    fn word(&mut self, addr: u32) -> u32 {
        le(self.ram(addr, 4), 0)
    }

    fn put(&mut self, addr: u32, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            self.ram(addr + 4 * i as u32, 4).copy_from_slice(&w.to_le_bytes());
        }
    }

    fn write(&mut self, addr: u32, data: &[u8]) {
        if self.writes.is_empty() {
            self.flushed = super::sdcard::FLUSHED.get();
        }
        self.writes.push((addr, addr + data.len() as u32));
        self.flash[addr as usize..addr as usize + data.len()].copy_from_slice(data);
    }

    /// A page into the chip itself: bits only go from 1 to 0, an erase alone
    /// brings them back.
    fn page(&mut self, addr: u32, data: &[u8]) {
        let was = &self.flash[addr as usize..addr as usize + data.len()];
        let data: Vec<u8> = was.iter().zip(data).map(|(a, b)| a & b).collect();
        self.write(addr, &data);
    }

    fn exec(&mut self, c: &[u8], data: Data) -> Result<Vec<u8>, String> {
        self.heard += 1;
        // an Actions player's own firmware: a disk that says who it is
        if (self.kind, self.mode) == (Kind::Ts17, Mode::Stock) {
            return match c[0] {
                0xcc => Ok(b"ACTIONSUSBD".to_vec()),
                0xcb => {
                    self.kicks += 1;
                    self.mode = Mode::Rom;
                    Ok(vec![0; 2])
                }
                0x12 => Ok(b"\0\x80\x02\x02\x1f\0\0\0ACTIONS MADE-UP PLAYER  1.00".to_vec()),
                0x25 => Ok(vec![0, 0, 0x0f, 0xff, 0, 0, 2, 0]),
                _ => Err("a command its firmware doesn't know".into()),
            };
        }
        if self.mode != Mode::Rom || self.cut == Some(self.writes.len()) {
            return Err("the device went away".into());
        }
        if self.kind != Kind::Yp4 && (self.heard > self.deaf_after || self.ladder.load(std::sync::atomic::Ordering::Relaxed) == u32::MAX) {
            return Err("no answer".into());
        }
        match self.kind {
            Kind::Yp3 => {
                let run = c[0] == 0xc0 && c[1] == yp3::CMD_RUNRAM && le(c, 6) == yp3::ENTRY;
                let op = if run { self.word(yp3::ARGS + 4) } else { 0 };
                let fails = match op {
                    8 => self.fails_write == self.writes.len() + 1,
                    5 => false,
                    _ => self.fails_every > 0 && (self.heard % self.fails_every == 0 || self.fails_twice && self.heard > self.fails_every && self.heard % self.fails_every == 1),
                };
                if fails {
                    self.failed += 1;
                    if self.failed % 2 == 0 {
                        self.sl6801(c, data)?;
                    }
                    return Err("E224: a command through Windows' disk driver failed (Windows error 31)".into());
                }
                self.sl6801(c, data)
            }
            Kind::Yp4 => self.sl6806(c, data),
            Kind::Ts17 => self.adfu(c, data),
        }
    }

    /// The SL6801's ROM, with the reader and the payload it is given to run.
    fn sl6801(&mut self, c: &[u8], data: Data) -> Result<Vec<u8>, String> {
        if c[0] == 0x12 {
            let mut d = vec![0u8; 0x24];
            d[8..8 + 14].copy_from_slice(b"SMTLINK DEVICE");
            return Ok(d);
        }
        let (len, addr) = (le(c, 2), le(c, 6));
        match (c[1], data) {
            (yp3::CMD_WRITERAM, Data::Out(d)) => self.ram(addr, d.len()).copy_from_slice(d),
            // (triage reads the boot ROM too: here it's blank)
            (yp3::CMD_RUNRAM, Data::In(n)) if addr == yp3::TINY_AT | 1 && !(0x80_0000..0x84_0000).contains(&len) => return Ok(vec![0; n]),
            (yp3::CMD_RUNRAM, Data::In(n)) if addr == yp3::TINY_AT | 1 => return Ok(self.ram(len, n).to_vec()),
            (yp3::CMD_RUNRAM, Data::In(_)) if addr == yp3::ENTRY => return self.payload(),
            _ => panic!("the SL6801's ROM has no command {:02x?}", &c[..10]),
        }
        Ok(Vec::new())
    }

    fn payload(&mut self) -> Result<Vec<u8>, String> {
        let a: Vec<u32> = (0..5).map(|i| self.word(yp3::ARGS + 4 * i)).collect();
        assert_eq!(a[0], yp3::SVC_MAGIC);
        let ss = yp3::SECTOR as usize;
        let mut w = [0u32; 16];
        (w[0], w[1]) = (yp3::REPLY_MAGIC, a[1]);
        match a[1] {
            0 => w[8] = yp3::CPUID,
            // (about as slow as a real one: a key capture takes all it can get)
            1 if a[2] == super::sl6801_triage::ADC_KEYS => {
                std::thread::sleep(std::time::Duration::from_millis(5));
                w[3] = self.ladder.load(std::sync::atomic::Ordering::Relaxed);
            }
            // a bank's levels: a plain input's, by its pull and the board
            1 if (0x4008_1000..0x4008_1100).contains(&a[2]) && a[2] % 0x40 == 0x10 => {
                let b = (a[2] - 0x4008_1010) / 0x40;
                w[3] = (0..32).filter(|n| {
                    let p = (b, *n);
                    let up = pad(&self.words, 0x24, p, 2) == 2 && pad(&self.words, 0x2c, p, 2) == 2;
                    pad(&self.words, 0, p, 4) == 0 && pad(&self.words, 0x14, p, 2) == 0 && up && !self.low.contains(&p)
                }).fold(0, |w, n| w | 1 << n);
            }
            // the I2C controller: nobody on the bus answers
            1 if a[2] == 0x4008_9010 => w[3] = 0x8000,
            1 => w[3] = self.words.get(&a[2]).copied().unwrap_or(0),
            2 => {
                let out = |w: &HashMap<u32, u32>| -> Vec<(u32, u32)> { (0..4).flat_map(|b| (0..32).map(move |n| (b, n))).filter(|p| pad(w, 0, *p, 4) == 0 && pad(w, 0x14, *p, 2) != 0).collect() };
                let was = out(&self.words);
                // (its commands are done at once, and so is its reset)
                let done = match a[2] {
                    0x4008_9000 => 1 << 31,
                    0x4008_9004 => 1 << 31 | 0xf,
                    _ => 0,
                };
                self.words.insert(a[2], a[3] & !done);
                self.driven.extend(out(&self.words).into_iter().filter(|p| !was.contains(p)));
                w[3] = a[3];
            }
            3 => w[3] = self.regs.get(&a[2]).copied().unwrap_or(0),
            4 => drop(self.regs.insert(a[2], a[3])),
            5 => {
                self.restart();
                return Err("the device went away".into());
            }
            7 => {
                let at = a[2] as usize;
                let crcs: Vec<u32> = self.flash[at..at + a[3] as usize * ss].chunks(ss).map(yp3::crc32).collect();
                self.put(yp3::STAGE, &crcs);
            }
            8 => {
                let s = self.ram(yp3::STAGE, ss).to_vec();
                assert_eq!(yp3::crc32(&s), a[3], "the sector as sent");
                // (the payload that keeps off this player's table does it)
                if yp3::lowest(&self.flash) > yp3::WRITABLE.0 {
                    assert!(self.ram(yp3::LOAD, yp3::SVC_12000.len()) == yp3::SVC_12000, "the payload for this layout");
                }
                self.write(a[2], &s);
            }
            9 => {
                let s = self.flash[a[2] as usize..(a[2] + a[3]) as usize].to_vec();
                self.ram(yp3::STAGE, s.len()).copy_from_slice(&s);
            }
            10 => w[3] = u32::from_le_bytes([0x85, 0x60, 0x15, 0]),
            op => panic!("payload op {op}"),
        }
        Ok(w.iter().flat_map(|x| x.to_le_bytes()).collect())
    }

    fn sl6806(&mut self, c: &[u8], data: Data) -> Result<Vec<u8>, String> {
        let (len, addr) = (le(c, 2), le(c, 6));
        let r = addr as usize..(addr + len) as usize;
        assert!(self.init || self.silent || self.heard > self.deaf_after || c[1] == 0x81, "INIT comes first, after a reset too");
        if !self.silent && self.silent_every > 0 && self.heard % self.silent_every == 0 {
            self.silent = true;
            self.silences += 1;
            // the command was lost, or done and its answer lost, or cut short
            match (self.silences % 3, c[1], data) {
                (1, 2, Data::Out(d)) => self.page(addr, d),
                (2, 2, Data::Out(d)) => self.page(addr, &d[..d.len() / 2]),
                (1, 3, _) => self.write(addr, &[0xff; 0x1000]),
                (2, 3, _) => self.write(addr, &[0xff; 0x700]),
                _ => {}
            }
            return Err("no answer".into());
        }
        if self.silent || self.heard > self.deaf_after {
            return Err("no answer".into());
        }
        match (c[1], data) {
            (0x81, _) => self.init = true,
            (2, Data::Out(d)) => {
                // (more than a page in one command can silence the ROM for good)
                assert!(d.len() == sl6806::PAGE as usize && addr % sl6806::PAGE == 0, "a page a command");
                self.page(addr, d);
            }
            (3, _) => self.write(addr, &[0xff; 0x1000]),
            (7, Data::In(_)) => return Ok(self.flash[r].to_vec()),
            (0x82, _) => return Ok(sl6806::crc16(&self.flash[r]).to_le_bytes().to_vec()),
            _ => panic!("the SL6806's ROM has no command {:02x?}", &c[..10]),
        }
        Ok(Vec::new())
    }

    /// The Actions ROM, with the hook and the gadget it is given to run.
    fn adfu(&mut self, c: &[u8], data: Data) -> Result<Vec<u8>, String> {
        if c[0] == 0xcc {
            let mut d = vec![0u8; 0x12];
            d[..7].copy_from_slice(b"\0CADFUD");
            d[7..9].copy_from_slice(&self.chip.to_be_bytes());
            return Ok(d);
        }
        let addr = le(c, 9);
        match (le(c, 1), data) {
            (ts17::CMD_READRAM, Data::In(n)) => return Ok(self.ram(addr, n).to_vec()),
            (ts17::CMD_WRITERAM, Data::Out(d)) => {
                self.loaded += 1;
                self.ram(addr, d.len()).copy_from_slice(d);
                if addr == ts17::HOOK_CTL && d == ts17::HOOK_ARM.to_le_bytes() {
                    self.gadget();
                }
            }
            _ => self.loaded += 1,
        }
        Ok(Vec::new())
    }

    fn gadget(&mut self) {
        let mut out = Vec::new();
        for i in 0..self.word(ts17::GADGET_ARGS) {
            let o: Vec<u32> = (0..4).map(|k| self.word(ts17::GADGET_ARGS + 16 + 16 * i + 4 * k)).collect();
            let (at, val, mask) = (o[1], o[2], o[3]);
            let reg = self.regs.get(&at).copied().unwrap_or(0);
            match o[0] {
                1 if at == ts17::WDT_CTL => return self.restart(),
                1 => drop(self.regs.insert(at, val)),
                2 => out.push(if at == 0xE000_ED00 { ts17::CPUID } else { reg }),
                5 => out.push(1), // come true at once
                6 => {}
                7 => drop(self.regs.insert(at, reg & !mask | val)),
                // NOR through the XIP window, descrambled if the randomizer is on
                10 => {
                    assert_eq!(at, ts17::WINDOW);
                    let off = self.regs[&(ts17::REMAP2 + 4)] as usize;
                    let mut d = self.flash[off..off + 4 * mask as usize].to_vec();
                    if self.regs.get(&ts17::NOR_CTL).is_some_and(|r| r & ts17::RANDOMIZER != 0) {
                        d = Rdm::new().decode(&d, XIP_RUN);
                    }
                    self.ram(val, d.len()).copy_from_slice(&d);
                }
                11 => {
                    let a: Vec<u32> = (0..4).map(|k| self.word(val + 4 * k)).collect();
                    match at {
                        ts17::ROM_NOR_READ => {
                            let d = self.flash[a[1] as usize..(a[1] + a[3]) as usize].to_vec();
                            self.ram(a[2], d.len()).copy_from_slice(&d);
                        }
                        ts17::ROM_NOR_WRITE => {
                            let d = self.ram(a[2], a[3] as usize).to_vec();
                            self.page(a[1], &d);
                        }
                        ts17::ROM_NOR_ERASE => self.write(a[1], &vec![0xff; a[2] as usize]),
                        f => panic!("ROM call {f:#x}"),
                    }
                    out.push(0);
                }
                k => panic!("gadget op {k}"),
            }
        }
        let mut st = [0u32; 16];
        (st[0], st[3]) = (out.len() as u32, ts17::FAULT_TABLE);
        self.put(ts17::GADGET_BUF, &st);
        self.put(ts17::GADGET_BUF + 64, &out);
        self.put(ts17::HOOK_CTL + 8, &[ts17::HOOK_DONE]);
    }
}

fn le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

#[derive(Default)]
struct Bench {
    players: Vec<Rc<RefCell<Player>>>,
    brakes_off: bool,
    port: Option<&'static str>,
    data: PathBuf,
    /// the made-up regions' hashes, and the table rows' they stand for
    stands: Rc<HashMap<String, String>>,
}

thread_local! {
    static BENCH: RefCell<Option<Bench>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&Bench) -> T) -> Option<T> {
    BENCH.with(|b| b.borrow().as_ref().map(f))
}

pub fn on() -> bool {
    with(|_| ()).is_some()
}
pub fn brakes_off() -> Option<bool> {
    with(|b| b.brakes_off)
}
pub fn only_port() -> Option<String> {
    with(|b| b.port.map(str::to_string)).flatten()
}
pub fn data_dir() -> Option<PathBuf> {
    with(|b| b.data.clone())
}
pub fn stands_for(hash: &str) -> Option<String> {
    with(|b| b.stands.get(hash).cloned()).flatten()
}

fn there() -> Option<Vec<Rc<RefCell<Player>>>> {
    with(|b| b.players.clone()).map(|v| v.into_iter().filter(|p| usb::wanted(Some(p.borrow().port))).collect())
}

pub fn list() -> Option<Vec<Attached>> {
    there().map(|v| {
        v.iter()
            .map(|p| {
                let (vid, pid, serial) = p.borrow().ids();
                Attached { vid, pid, ok: true, serial: serial.map(str::to_string) }
            })
            .collect()
    })
}

/// The bus as triage sees it.
pub fn all() -> Option<Vec<usb::Plugged>> {
    there().map(|v| {
        let each = v.iter().enumerate();
        each.map(|(i, p)| {
            let (vid, pid, serial) = p.borrow().ids();
            usb::Plugged { at: (1, i as u8 + 1), vid, pid, serial: serial.map(str::to_string), ..Default::default() }
        })
        .collect()
    })
}

/// A session with a simulated player.
pub struct Wire(Rc<RefCell<Player>>);

pub fn open(vid: u16, pid: u16, want: &dyn Fn(Option<&str>) -> bool) -> Option<Result<Wire, String>> {
    let hit = |p: &Rc<RefCell<Player>>| {
        let (v, d, s) = p.borrow().ids();
        (v, d) == (vid, pid) && want(s)
    };
    there().map(|v| v.into_iter().find(hit).map(Wire).ok_or_else(|| format!("E210: {vid:04x}:{pid:04x} not connected")))
}

impl Wire {
    pub fn serial(&self) -> Option<String> {
        self.0.borrow().ids().2.map(str::to_string)
    }
    pub fn revive(&mut self) -> Result<(), String> {
        let mut p = self.0.borrow_mut();
        p.revived += 1;
        if p.mode != Mode::Rom || p.cut == Some(p.writes.len()) {
            return Err("the device went away".into());
        }
        (p.silent, p.init) = (false, false);
        Ok(())
    }
    pub fn exec(&mut self, cdb: &[u8], data: Data) -> Result<Vec<u8>, String> {
        self.0.borrow_mut().exec(cdb, data)
    }
}

#[cfg(test)]
mod tests {
    use crate::device::flag::How::{self, Gui, Known};
    use super::super::board::{store, Board};
    use super::super::real::Real;
    use super::super::{flag, put_model_input, Backend, Cmd, Event, FlagAction, KeyInput, KeyStep, Lvl, ModelInput, ModelStep, Outcome, Sink, KEY_ASK, KEY_INPUT};
    use super::*;
    use crate::pkg::{hex, sha256, tests::package_of};
    use std::path::Path;

    const YP3S: [Board; 9] = [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Yp3T28m, Board::Yp3V, Board::Yp3C, Board::Yp3A2, Board::Yp3M800, Board::Yp3B27];

    /// Bytes that are nobody's firmware.
    fn noise(seed: u32, n: usize) -> Vec<u8> {
        let mut x = 0x2545_f491 ^ seed.wrapping_mul(0x9e37_79b9) | 1;
        let mut v = vec![0u8; n];
        for w in v.chunks_mut(4) {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            w.copy_from_slice(&x.to_le_bytes()[..w.len()]);
        }
        v
    }

    fn lay(img: &mut [u8], at: usize, data: &[u8]) {
        img[at..at + data.len()].copy_from_slice(data);
    }

    fn words(img: &mut [u8], at: usize, ws: &[u32]) {
        for (i, w) in ws.iter().enumerate() {
            lay(img, at + 4 * i, &w.to_le_bytes());
        }
    }

    /// A made-up player: its flash, and where its boot loader and partition
    /// table end, as whoever laid it out knows (not as rockslop reads it).
    #[derive(Clone)]
    struct Shape {
        name: String,
        kind: Kind,
        flash: Vec<u8>,
        boot_end: u32,
    }

    /// An SL6801 or SL6806 flash: a boot loader up to `table`, saying in
    /// its header where the table is (`says`), then the partitions.
    fn hlkj(name: &str, kind: Kind, loader: u32, magic: &[u8; 4], says: u32, table: u32, parts: &[(&[u8; 4], u32, u32)]) -> Shape {
        let g = kind.geometry();
        let mut img = vec![0xffu8; g.size as usize];
        lay(&mut img, 0, &noise(loader, table as usize));
        lay(&mut img, 0, magic);
        words(&mut img, 0x20, &[says]);
        words(&mut img, table as usize, &[parts.len() as u32, 3, 0x30, 0]);
        for (i, (n, off, len)) in parts.iter().enumerate() {
            let e = table as usize + 16 + 16 * i;
            lay(&mut img, e, *n);
            lay(&mut img, *off as usize, &noise(loader ^ len ^ i as u32, *len as usize));
            // (the settings' entry has none)
            let crc = if *n == b"PSMP" { 0 } else { sl6806::crc16(&img[*off as usize..(off + len) as usize]) as u32 };
            words(&mut img, e + 4, &[*off, *len, if kind == Kind::Yp4 { crc << 16 } else { crc }]);
        }
        let boot_end = parts.iter().map(|p| p.1).min().unwrap_or(g.writable.0);
        Shape { name: name.into(), kind, flash: img, boot_end }
    }

    fn sl6801(name: &str, loader: u32, magic: &[u8; 4], says: u32, table: u32, firm: (u32, u32)) -> Shape {
        hlkj(name, Kind::Yp3, loader, magic, says, table, &[(b"FIRM", firm.0, firm.1), (b"PSMP", 0x1FC000, 0x4000)])
    }

    /// The MP230 (F-0298, F-0300): its header's words, table and FIRM.
    fn mp230(name: &str, loader: u32, firm: u32) -> Shape {
        let mut s = sl6801(name, loader, b"HLKJ", yp3::TABLE_MP230, yp3::TABLE_MP230, (0x12000, firm));
        words(&mut s.flash, 0, &yp3::HEADER_MP230);
        s
    }

    fn sl6806(name: &str, loader: u32, magic: &[u8; 4], table: u32, firm: u32, font: u32) -> Shape {
        let mut s = hlkj(name, Kind::Yp4, loader, magic, table, table, &[(b"FIRM", firm, 0x1aa000), (b"PICS", 0x1db000, 0xab000), (b"FONT", font, 0x1000), (b"TONE", 0x3f9000, 0x1571), (b"PSMP", 0x3fc000, 0x4000)]);
        // (zeros where the model flag goes)
        s.flash[0x3F7000..0x3F8000].fill(0);
        s
    }

    /// A P20: the D30's kind, its table as rockbox issue 67's.
    fn p20(name: &str, loader: u32) -> Shape {
        hlkj(name, Kind::Yp4, loader, b"HLKJ", 0xf000, 0xf000, &[(b"FIRM", 0x10000, 0x1aa030), (b"PICS", 0x1fb000, 0x165b2c), (b"FONT", 0x361000, 0x89fe9), (b"TONE", 0x3f7000, 0x31a9), (b"PSMP", 0x3fc000, 0x4000)])
    }

    /// An Actions flash: `parts` is its partition table (None: none), and
    /// `boot_end` where fw0_sys starts.
    fn lark(name: &str, model: &str, sys: Option<(u32, u32)>, boot_end: u32) -> Shape {
        let g = Kind::Ts17.geometry();
        // (the models share their boot chain, not their firmware)
        let mut plain = noise(77, g.size as usize);
        lay(&mut plain, boot_end as usize, &noise(model.bytes().map(u32::from).sum(), (g.writable.1 - boot_end) as usize));
        let mut t = noise(78, 0x1000);
        t[0x338..0x358].fill(0);
        lay(&mut t, 0x338, model.as_bytes());
        if let Some((off, size)) = sys {
            t[..16 + 2 * 24].fill(0);
            lay(&mut t, 0, b"ACPT\x01\x01\xe8\x02\x02\x00\x18\x00");
            for (i, (n, o, s)) in [(b"fw0_rec\0", 0x4000, off - 0x4000), (b"fw0_sys\0", off, size)].into_iter().enumerate() {
                lay(&mut t, 16 + 24 * i, n);
                words(&mut t, 16 + 24 * i + 12, &[o, s, o]);
            }
        }
        lay(&mut plain, 0x1000, &t);
        Shape { name: name.into(), kind: Kind::Ts17, flash: Rdm::new().encode(&plain, XIP_RUN), boot_end }
    }

    /// The firmware window as `backup::known` hashes it.
    fn window_hash(s: &Shape) -> String {
        let (a, mut b) = backup::window(s.kind, &s.flash).unwrap();
        if s.kind == Kind::Yp4 {
            b = sl6806::STAGE;
        }
        hex(&sha256(&s.flash[a as usize..b as usize]))
    }

    /// Every layout in rockslop's tables, one player each, and those it
    /// doesn't know.
    fn shapes() -> (Vec<Shape>, HashMap<String, String>) {
        let mut out: Vec<Shape> = Vec::new();
        let mut stands = HashMap::new();
        let mut loaders: Vec<&str> = Vec::new();
        for (i, (board, ranges)) in backup::BOOTS.iter().enumerate() {
            let name = format!("{} (table row {i})", board.name());
            let nth = loaders.iter().position(|l| *l == ranges[0].2).unwrap_or(loaders.len());
            if nth == loaders.len() {
                loaders.push(ranges[0].2);
            }
            let seed = 1000 + nth as u32;
            let s = match board {
                Board::Yp4 => sl6806(&name, seed, b"HLKJ", 0xf000, 0x10000, 0x286000),
                Board::D30 => sl6806(&name, seed, b"HLKJ", 0xf000, 0x10000, 0x2c0000),
                Board::P20 => p20(&name, seed),
                // (the second row is the K177's)
                Board::Mp230 => mp230(&name, seed, if out.iter().any(|s| s.name.starts_with("YP3-A3")) { 0x179970 } else { 0x16f050 }),
                Board::M7 => sl6806(&name, seed, b"HLKJ", 0xb000, 0xc000, 0x286000),
                _ => sl6801(&name, seed, b"HLKJ", 0xD000, 0xD000, (0xE000, 0x17_0000 + 0x1000 * i as u32)),
            };
            // (a build two boards share is one flash)
            if stands.values().any(|h| h == ranges.last().unwrap().2) {
                continue;
            }
            for (a, b, h) in ranges.iter() {
                stands.insert(hex(&sha256(&s.flash[*a as usize..*b as usize])), h.to_string());
            }
            // (the MP230's stock is told by its own checksum)
            match backup::KNOWN.iter().find(|k| k.0 == *board) {
                Some(known) => drop(stands.insert(window_hash(&s), known.2.to_string())),
                None => assert!([Board::Mp230, Board::Yp3B27].contains(board), "{board:?}: each board has a known stock build"),
            }
            out.push(s);
        }
        let ts17 = lark("TS17", "xlx_58209_TS17_01", Some((0x14000, 0x1a7000)), 0x14000);
        stands.insert(window_hash(&ts17), backup::KNOWN.iter().find(|k| k.0 == Board::Ts17).unwrap().2.to_string());
        stands.insert(hex(&sha256(&ts17.flash[..0x1000])), ts17::LOADER_FOR_TESTS.to_string());
        out.push(ts17);
        out.push(lark("TS28", "xlx_TS28", Some((0x14000, 0x1a7000)), 0x14000));
        // each of those with Rockbox on it
        for mut s in out.clone() {
            s.name += ", Rockbox on it";
            let at = backup::window(s.kind, &s.flash).unwrap().0 as usize + 0x2000;
            let mark = b"Rockbox built from noise\0\0\0\0\0\0\0\0";
            let mark = if s.kind == Kind::Ts17 { Rdm::new().encode(mark, XIP_RUN) } else { mark.to_vec() };
            lay(&mut s.flash, at, &mark);
            out.push(s);
        }
        // what rockslop doesn't know
        out.extend([
            sl6801("table at 0x11000", 1, b"HLKJ", 0x11000, 0x11000, (0x12000, 0x170000)),
            // rockbox issue 71's: the MP230's boot loader and FIRM length,
            // stock of its own
            sl6801(MP230S_LOADER, 1, b"HLKJ", 0x11000, 0x11000, (0x12000, 0x178568)),
            sl6801("table at 0x9000", 2, b"HLKJ", 0x9000, 0x9000, (0xA000, 0x170000)),
            sl6801("unknown build", 3, b"HLKJ", 0xD000, 0xD000, (0xE000, 0x171800)),
            sl6801("known boot loader, FIRM at 0x10000", 1000, b"HLKJ", 0xD000, 0xD000, (0x10000, 0x170000)),
            sl6801("unknown build, FIRM at 0x10000", 4, b"HLKJ", 0xD000, 0xD000, (0x10000, 0x170000)),
            sl6801("unknown header, table at 0x11000", 5, b"XXXX", 0x11000, 0x11000, (0x12000, 0x170000)),
            sl6801("unknown header, table at 0xD000", 6, b"XXXX", 0xD000, 0xD000, (0xE000, 0x171000)),
            sl6806("YP4-like, another FONT", 7, b"HLKJ", 0xf000, 0x10000, 0x290000),
            sl6806("YP4-like, FIRM at 0x18000", 8, b"HLKJ", 0xf000, 0x18000, 0x286000),
            sl6806("YP4-like, unknown header", 9, b"XXXX", 0xf000, 0x10000, 0x286000),
            sl6806("YP4-like, table at 0x11000", 10, b"HLKJ", 0x11000, 0x12000, 0x286000),
            lark("Lark, another model", "xlx_TS99", Some((0x14000, 0x1a7000)), 0x14000),
            lark("Lark, fw0_sys at 0x18000", "xlx_58209_TS17_01", Some((0x18000, 0x1a3000)), 0x18000),
            lark("Lark, no partition table", "xlx_58209_TS17_01", None, 0x18000),
        ]);
        (out, stands)
    }

    /// The packages of a family, as releases are made: the image where its
    /// firmware goes, and pins on the boot region of the board it is for.
    fn packages(kind: Kind, shapes: &[Shape], dir: &Path) -> Vec<(String, PathBuf)> {
        packages_for(kind, shapes, dir, &YP3S.map(|b| b.id()).join(","))
    }

    /// The same, the YP3 family's for these models.
    fn packages_for(kind: Kind, shapes: &[Shape], dir: &Path, yp3s: &str) -> Vec<(String, PathBuf)> {
        let of = |ids: &str, at: u32, pins: &[(u32, u32)], like: &Shape| {
            let mut data = noise(500, 0x5000);
            words(&mut data, 0, &[0x0100_1000, 0x1000_1001]);
            lay(&mut data, 0x40, b"Rockbox");
            let target = if kind == Kind::Yp4 { ids } else { kind.id() };
            let mut m = format!("format=2\ntarget={target}\nboards={ids}\nversion=bench\n");
            for (a, b) in pins {
                m += &format!("expect={a:#x} {:#x} {}\n", b - a, hex(&sha256(&like.flash[*a as usize..*b as usize])));
            }
            if kind == Kind::Yp3 {
                // (a release since the model flag)
                m += "lang_ids=0x1\nlang_slot=0x1e3000,0x10000,0xde3000\n";
            }
            // the YP3-V's boot loader is its own, and so are its pins
            let v = shapes.iter().find(|s| s.name.starts_with("YP3-V")).filter(|_| kind == Kind::Yp3);
            for (a, b) in pins.iter().filter(|_| v.is_some()) {
                m += &format!("expect.yp3-v={a:#x} {:#x} {}\n", b - a, hex(&sha256(&v.unwrap().flash[*a as usize..*b as usize])));
            }
            let p = dir.join(format!("{}-{at:x}.tar.xz", ids.replace(',', "-")));
            std::fs::write(&p, package_of(&m, &[(&format!("flash/0x{at:08x}.bin"), &data)])).unwrap();
            (ids.to_string(), p)
        };
        let like = |n: &str| shapes.iter().find(|s| s.name.starts_with(n)).unwrap();
        match kind {
            Kind::Yp3 => vec![of(yp3s, 0xE000, &[(0, 0xD000), (0xD000, 0xD018)], like("YP3 ")), (Board::Mp230.id().into(), mp230_package(shapes, dir, "mp230", &[]))],
            Kind::Ts17 => vec![of("ts17,ts28", ts17::APP, &[(0, 0x1000)], like("TS17"))],
            Kind::Yp4 => vec![of("yp4", 0x10000, &[(0, 0x10000)], like("YP4 ")), of("m7", 0xc000, &[(0, 0xc000)], like("M7 "))],
        }
    }

    /// An MP230's package, with these lines of its MANIFEST or words of its
    /// image otherwise.
    fn mp230_package(shapes: &[Shape], dir: &Path, name: &str, but: &[(&str, &str)]) -> PathBuf {
        let s = shapes.iter().find(|s| s.name.starts_with("YP3-A3")).unwrap();
        let mut data = noise(501, 0x6000);
        let entry = if but.iter().any(|b| b.0 == "image") { [0x80_4c00, 0x80_4c01] } else { [0x80_4c40, 0x80_4c41] };
        words(&mut data, 0, &[0x30, 0]);
        words(&mut data, 0x10, &entry);
        lay(&mut data, 0x40, b"Rockbox");
        let mut m = String::new();
        for (k, v) in [("format", "4"), ("target", "yp3"), ("layout", "0x11000"), ("boards", "yp3-mp230"), ("version", "bench"), ("lang_ids", "0x1"), ("lang_slot", "0x1e3000,0x10000,0xde3000")] {
            let v = but.iter().find(|b| b.0 == k).map_or(v, |b| b.1);
            m += &if v.is_empty() { String::new() } else { format!("{k}={v}\n") };
        }
        for (a, b) in [(0x60, 0x10a58), (0x11000, 0x11018)] {
            m += &format!("expect={a:#x} {:#x} {}\n", b - a, hex(&sha256(&s.flash[a..b])));
        }
        let p = dir.join(format!("{name}.tar.xz"));
        std::fs::write(&p, package_of(&m, &[("flash/0x00012000.bin", &data)])).unwrap();
        p
    }

    /// The MP230: its own package alone goes on, from 0x12000 up and with no
    /// model flag, and its stock comes back whole. Every other pairing of
    /// player and package is refused, whatever the switches; and one that is
    /// an MP230 but for a word gets nothing.
    #[test]
    fn an_mp230() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("mp230"));
        let s = all.iter().find(|s| s.name.starts_with("YP3-A3")).unwrap();
        let a = all.iter().find(|s| s.name.starts_with("YP3-A (")).unwrap();
        let own = mp230_package(&all, &dir, "own", &[]);
        let theirs = packages(Kind::Yp3, &all, &dir).remove(0).1;
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        // as the app installs it, whatever model was picked
        let go = |flash: &[u8], pick: Board, lang: Option<&str>| {
            let c = Cmd::Flash { kind: Kind::Yp3, package: own.clone(), any_board: false, model: Some(pick), pick: Some((pick, How::Gui)), ask: Some(How::Gui), lang: lang.map(str::to_string) };
            run_asked(Player::new(Kind::Yp3, "5-1", flash.to_vec()), c, vec![], &[], false, &data, &stands)
        };
        for pick in [Board::Mp230, Board::Yp3A, Board::Yp3] {
            let (r, p, asked, _) = go(&s.flash, pick, None);
            assert_eq!((r, asked.len()), (Ok(()), 0), "{pick:?}");
            assert!(p.writes.iter().all(|w| w.0 >= 0x12000 && w.1 <= 0x18000 || w.0 >= flag::SECTOR && w.1 <= flag::END), "{pick:?}: {:x?}", p.writes);
            assert_eq!(p.writes[0].0, 0x12000, "the sector that marks it unfinished goes first");
            assert_eq!(p.writes.last().unwrap().0, flag::SECTOR, "and the flag last");
            assert_eq!(p.flash[0x18000..flag::SECTOR as usize], s.flash[0x18000..flag::SECTOR as usize], "the rest is stock's");
            assert_eq!(p.flash[flag::END as usize..], s.flash[flag::END as usize..]);
            assert_eq!(&p.flash[flag::SECTOR as usize + 16..][..10], b"yp3-mp230\0");
            assert_eq!(flag::on(Kind::Yp3, &p.flash), Some(flag::Flag { board: Board::Mp230, how: How::Known, firm: 0x16f050 }));
            let kept = named_stock(&data);
            assert_eq!(kept.len(), 1, "one backup, of stock");
            // an update writes nothing that is there already
            let (r, q, ..) = go(&p.flash, pick, None);
            assert!(r == Ok(()) && q.writes.is_empty(), "{r:?} {:x?}", q.writes);
            let back = Cmd::Restore { kind: Kind::Yp3, image: kept[0].clone(), force: false, unsummed: false };
            let (r, q, o) = run_told(Player::new(Kind::Yp3, "5-1", p.flash), back, false, &data, &stands);
            assert!(r == Ok(()) && q.flash == s.flash && o.is_some_and(|o| o.stock), "{r:?}");
            assert_eq!(q.writes.last().unwrap().0, 0x12000, "and comes away last");
        }
        // cut at any sector, the install and the way back both still go on
        let rockbox = go(&s.flash, Board::Mp230, None).1.flash;
        let kept = named_stock(&data).remove(0);
        for cut in 0..7 {
            let (r, p) = job_cut(s, flash(Kind::Yp3, own.clone(), false), Some(cut), &data, &stands);
            assert!(r.is_err() && p.flash[..0x12000] == s.flash[..0x12000]);
            let half = Shape { flash: p.flash, ..s.clone() };
            let (r, p) = job(&half, flash(Kind::Yp3, own.clone(), false), false, &data, &stands);
            assert!(r == Ok(()) && p.flash == rockbox, "again, after {cut}: {r:?}");
            assert_eq!(named_stock(&data), [kept.clone()], "half an install is no stock");
            let (r, p) = job(&half, Cmd::Restore { kind: Kind::Yp3, image: kept.clone(), force: false, unsummed: false }, false, &data, &stands);
            assert!(r == Ok(()) && p.flash == s.flash, "back, after {cut}: {r:?}");
        }
        // nobody else's, nor on anybody else: no switch goes past it
        let refused = |s: &Shape, package: &Path, any: bool, off: bool, codes: &[&str]| {
            let (r, p) = job(s, flash(Kind::Yp3, package.into(), any), off, &data, &stands);
            assert!(r.as_ref().is_err_and(|e| codes.iter().any(|c| e.starts_with(c))) && p.writes.is_empty(), "{}, {}, {any} {off}: {r:?}", s.name, package.display());
        };
        let words_of = mp230_package(&all, &dir, "words", &[("image", "")]);
        let no_layout = mp230_package(&all, &dir, "no-layout", &[("layout", "")]);
        let odd = mp230_package(&all, &dir, "odd", &[("layout", "here")]);
        let for_all = mp230_package(&all, &dir, "for-all", &[("boards", "yp3,yp3-a,yp3-mp230")]);
        for any in [false, true] {
            for off in [false, true] {
                refused(a, &own, any, off, if off { &["E307"] } else { &["E156"] });
                refused(s, &theirs, any, off, if off { &["E307"] } else { &["E159"] });
                for p in [&words_of, &no_layout, &odd] {
                    refused(s, p, any, off, &["E307"]);
                }
                refused(a, &for_all, any, off, &["E307"]);
                // its layout, and one word or byte of the boot loader or the
                // table another: the K177, or a version nobody has read
                for (at, what) in [(0x08, "entry"), (0x14, "CRC"), (0x4000, "payload"), (0x11018, "FIRM's length"), (0x1101c, "FIRM's CRC")] {
                    let mut o = Shape { name: what.into(), ..s.clone() };
                    o.flash[at] ^= 1;
                    refused(&o, &own, any, off, &["E304"]);
                    refused(&o, &theirs, any, off, &["E304"]);
                }
                // rockbox issue 71's player: the MP230's boot loader and FIRM
                // length, with another stock, so another checksum of it
                let mut o = Shape { name: "the MP230's loader, unknown stock".into(), ..s.clone() };
                lay(&mut o.flash, 0x12000, &noise(71, 0x100000));
                words(&mut o.flash, 0x12004, &[2_403_221_802]);
                words(&mut o.flash, 0x1101c, &[0x1234]);
                for p in [&own, &theirs, &for_all] {
                    refused(&o, p, any, off, &["E304"]);
                }
            }
        }
        // its header's own word (0x1c) is the unit's, and changes nothing
        let mut unit = s.clone();
        unit.flash[0x1c] ^= 1;
        assert_eq!(job(&unit, flash(Kind::Yp3, own.clone(), false), false, &dir.join("unit"), &stands).0, Ok(()));
        // a model flag: neither on it nor for it
        for (s, b) in [(s, Board::Yp3A), (a, Board::Mp230)] {
            for off in [false, true] {
                let (r, p) = job(s, Cmd::Flag(FlagAction::Set(b, How::Cli)), off, &data, &stands);
                assert!(r.as_ref().is_err_and(|e| e.starts_with("E162")) && p.writes.is_empty(), "{}: {r:?}", s.name);
            }
        }
        // another model's flash, sent anyway, and its on another's
        let img = |s: &Shape, n: &str| {
            let p = dir.join(n);
            keep(&p, &s.flash);
            p
        };
        for (on, image) in [(s, img(a, "a.img")), (a, img(s, "s.img"))] {
            for off in [false, true] {
                let (r, p) = job(on, Cmd::Restore { kind: Kind::Yp3, image: image.clone(), force: true, unsummed: false }, off, &data, &stands);
                assert!(r.as_ref().is_err_and(|e| e.starts_with("E304")) && p.writes.is_empty(), "{}: {r:?}", on.name);
            }
        }
    }

    /// A K177: the MP230's package goes on it and comes off again, and its
    /// backup says which of the two it was. One whose Up key triage read
    /// where rockbox issue 44's is: the install stops, unless told to go on,
    /// until triage reads Up in place, whatever its stock has saved since.
    #[test]
    fn a_k177() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("k177"));
        let mut s = all.iter().filter(|s| s.name.starts_with("YP3-A3") && !s.name.contains("Rockbox")).nth(1).unwrap().clone();
        lay(&mut s.flash, 0x2cea0, b"\0K177_yp3_1.6.23\0");
        let crc = crate::device::sl6806::crc16(&s.flash[0x12000..0x12000 + 0x179970]).to_le_bytes();
        // (its text in, its checksum again: the row's hash goes with it)
        let was = hex(&sha256(&s.flash[0x11000..0x11020]));
        lay(&mut s.flash, 0x1101c, &[crc[0], crc[1], 0, 0]);
        let mut stands = (*stands).clone();
        let row = stands.get(&was).unwrap().clone();
        stands.insert(hex(&sha256(&s.flash[0x11000..0x11020])), row);
        let stands = Rc::new(stands);
        let own = mp230_package(&all, &dir, "own", &[]);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let install = |flash: &[u8], any_board, up: &[(&'static str, u32)]| {
            let c = Cmd::Flash { kind: Kind::Yp3, package: own.clone(), any_board, model: Some(Board::Mp230), pick: None, ask: Some(How::Gui), lang: None };
            let p = Player::new(Kind::Yp3, "5-1", flash.to_vec());
            p.ladder.store(0xfe6, std::sync::atomic::Ordering::Relaxed);
            run_asked(p, c, vec![], up, false, &data, &stands)
        };
        // before its first install, one press of Up; without it, or with
        // nobody there to press it, nothing is written
        for up in [0x69f, 0x830, 0x9e2, 0xaa8] {
            let (r, p, ..) = install(&s.flash, false, &[("UP", up)]);
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E312")) && p.writes.is_empty(), "{up:#x}: {r:?}");
        }
        let (r, p, ..) = install(&s.flash, false, &[]);
        assert!(r.as_ref().is_err_and(|e| e.starts_with("E314")) && p.writes.is_empty(), "{r:?}");
        let (r, p) = job(&s, flash(Kind::Yp3, own.clone(), false), false, &data, &stands);
        assert!(r.as_ref().is_err_and(|e| e.starts_with("E314")) && p.writes.is_empty(), "{r:?}");
        let theirs = [("UP", 0x7fe)];
        let (r, p, asked, _) = install(&s.flash, false, &theirs);
        assert_eq!((r, asked.len()), (Ok(()), 0));
        assert!(p.writes.iter().all(|w| w.0 >= 0x12000 && w.1 <= 0x18000 || w.0 >= flag::SECTOR && w.1 <= flag::END), "{:x?}", p.writes);
        assert_eq!(&p.flash[flag::SECTOR as usize + 16..][..9], b"yp3-k177\0");
        assert_eq!(flag::on(Kind::Yp3, &p.flash).map(|f| (f.board, f.how, f.id())), Some((Board::Mp230, How::Known, "yp3-k177")));
        // its test build is offered through the release list, with stock on
        // it and with Rockbox and the flag yp3-k177
        for f in [&s.flash, &p.flash] {
            let (r, _, events) = run_by(Real::new(), Player::new(Kind::Yp3, "5-1", f.clone()), Cmd::Probe(Kind::Yp3), false, &data, &stands);
            let id = events.into_iter().filter_map(|e| if let Event::Board(i) = e { Some(i) } else { None }).last().unwrap();
            assert_eq!((r, &id.boards[..]), (Ok(()), &[Board::Mp230][..]));
            let list = |only: Option<&str>, target: &str| crate::releases::Release {
                id: 1,
                tag: "x".into(),
                date: String::new(),
                prerelease: only.is_some(),
                only: only.map(String::from),
                assets: vec![crate::releases::Asset { name: format!("rockbox-{target}-x.tar.xz"), url: String::new(), size: 1, sha256: None }],
            };
            let l = crate::releases::List { releases: vec![list(None, "yp3"), list(Some("yp3-mp230"), "yp3mp230")], stale: None };
            let b = id.boards[0];
            let (_, a) = l.pick(b.target(), Some(b), crate::releases::Flavour::Standard, None).unwrap();
            assert_eq!(a.name, "rockbox-yp3mp230-x.tar.xz");
        }
        // an update asks nothing; the flag alone is written and cleared too
        let (r, q, ..) = install(&p.flash, false, &[]);
        assert!(r == Ok(()) && q.writes.is_empty(), "{r:?}");
        let mut bare = Shape { flash: p.flash.clone(), ..s.clone() };
        bare.flash[flag::SECTOR as usize..flag::END as usize].fill(0xff);
        let (r, q) = job(&bare, Cmd::Flag(FlagAction::Set(Board::Mp230, How::Cli)), false, &data, &stands);
        assert!(r == Ok(()) && q.flash == p.flash, "{r:?}");
        let (r, q) = job(&Shape { flash: p.flash.clone(), ..s.clone() }, Cmd::Flag(FlagAction::Clear), false, &data, &stands);
        assert!(r == Ok(()) && q.flash == bare.flash, "{r:?}");
        let kept = named_stock(&data);
        assert_eq!(kept.len(), 1);
        let list = there(&data, &stands, || backup::list(Kind::Yp3).iter().map(|b| backup::what(Kind::Yp3, b)).collect::<Vec<_>>());
        assert!(list.iter().filter(|l| l.contains("K177_yp3_1.6.23")).count() == 1, "{list:?}");
        let on = p.flash;
        let why = there(&data, &stands, || super::super::board::from_image(Kind::Yp3, &on).why);
        assert!(why.contains("is the K177"), "with Rockbox on it too: {why}");
        let back = Cmd::Restore { kind: Kind::Yp3, image: kept[0].clone(), force: false, unsummed: false };
        let (r, p) = run(Player::new(Kind::Yp3, "5-1", on.clone()), back, false, &data, &stands);
        assert!(r == Ok(()) && p.flash == s.flash, "{r:?}");
        // the MP230's stock, forced: nothing but its own goes back
        let image = dir.join("mp230.img");
        keep(&image, &all.iter().find(|s| s.name.starts_with("YP3-A3")).unwrap().flash);
        for off in [false, true] {
            let (r, p) = job(&s, Cmd::Restore { kind: Kind::Yp3, image: image.clone(), force: true, unsummed: false }, off, &data, &stands);
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E306")) && p.writes.is_empty(), "{r:?}");
        }
        // the family's package: no switch goes past it
        for off in [false, true] {
            let (r, p) = job(&s, flash(Kind::Yp3, packages(Kind::Yp3, &all, &dir).remove(0).1, true), off, &data, &stands);
            assert!(r.is_err() && p.writes.is_empty(), "{r:?}");
        }
        let triage = |up: u32| {
            let p = Player::new(Kind::Yp3, "5-1", s.flash.clone());
            p.ladder.store(0xff0, std::sync::atomic::Ordering::Relaxed);
            let usb = crate::triage::in_download_mode(Kind::Yp3);
            let (r, p, _, mut said) = run_asked(p, Cmd::Triage { usb, answers: Vec::new() }, vec![], &[("UP", up)], false, &data, &stands);
            assert!(r == Ok(()) && p.writes.is_empty(), "{r:?}");
            said.pop().unwrap()
        };
        assert!(triage(0x9e2).contains("UP KEY: not where"));
        let mut played = s.flash.clone();
        lay(&mut played, 0x1fd000, &noise(3, 0x40));
        for f in [&s.flash, &played, &on] {
            let up = if std::ptr::eq(f, &on) { vec![] } else { vec![("UP", 0x9e2)] };
            let (r, p, ..) = install(f, false, &up);
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E312")) && p.writes.is_empty(), "{r:?}");
        }
        assert_eq!(install(&s.flash, true, &[]).0, Ok(()), "anyway");
        assert!(!triage(0x816).contains("UP KEY"));
        assert_eq!(install(&on, false, &[]).0, Ok(()));
        assert_eq!(install(&s.flash, false, &theirs).0, Ok(()));
    }

    /// One job on one simulated player: how it ended, and the player after.
    fn job(s: &Shape, cmd: Cmd, brakes_off: bool, data: &Path, stands: &Rc<HashMap<String, String>>) -> (Result<(), String>, Player) {
        run(Player::new(s.kind, "5-1", s.flash.clone()), cmd, brakes_off, data, stands)
    }

    /// The same, the player gone after `cut` erases and programs.
    fn job_cut(s: &Shape, cmd: Cmd, cut: Option<usize>, data: &Path, stands: &Rc<HashMap<String, String>>) -> (Result<(), String>, Player) {
        run(Player { cut, ..Player::new(s.kind, "5-1", s.flash.clone()) }, cmd, false, data, stands)
    }

    fn run(p: Player, cmd: Cmd, brakes_off: bool, data: &Path, stands: &Rc<HashMap<String, String>>) -> (Result<(), String>, Player) {
        let (r, p, _) = run_told(p, cmd, brakes_off, data, stands);
        (r, p)
    }

    /// `run`, and how the job said it ended.
    fn run_told(p: Player, cmd: Cmd, brakes_off: bool, data: &Path, stands: &Rc<HashMap<String, String>>) -> (Result<(), String>, Player, Option<Outcome>) {
        let (r, p, events) = run_by(Real::new(), p, cmd, brakes_off, data, stands);
        (r, p, events.into_iter().filter_map(|e| if let Event::Done(o) = e { Some(o) } else { None }).last())
    }

    /// `run`, and the stock backups the job said fit the player.
    fn run_fit(s: &Shape, cmd: Cmd, data: &Path, stands: &Rc<HashMap<String, String>>) -> (Result<(), String>, Player, Vec<PathBuf>) {
        let (r, p, events) = run_by(Real::new(), Player::new(s.kind, "5-1", s.flash.clone()), cmd, false, data, stands);
        let fit = events.into_iter().filter_map(|e| if let Event::Stocks(v) = e { Some(v) } else { None }).flatten().map(|b| b.path).collect();
        (r, p, fit)
    }

    /// One job by `real`, and all it said.
    fn run_by(mut real: Real, p: Player, cmd: Cmd, brakes_off: bool, data: &Path, stands: &Rc<HashMap<String, String>>) -> (Result<(), String>, Player, Vec<Event>) {
        // (one that asks for a key takes whatever answer is there, another
        // test's too)
        let asks = matches!(cmd, Cmd::Flag(FlagAction::Set(_, flag::How::Gui)) | Cmd::Triage { .. } | Cmd::Flash { ask: Some(_), .. });
        let _jobs = asks.then(super::super::job_lock);
        let p = Rc::new(RefCell::new(p));
        let bench = Bench { players: vec![p.clone()], brakes_off, port: None, data: data.into(), stands: stands.clone() };
        BENCH.with(|b| *b.borrow_mut() = Some(bench));
        let (tx, rx) = std::sync::mpsc::channel();
        let r = real.run(cmd, &Sink(tx));
        BENCH.with(|b| *b.borrow_mut() = None);
        (r, Rc::try_unwrap(p).ok().expect("the session is closed").into_inner(), rx.try_iter().collect())
    }

    /// `f` with the data folder and the made-up tables of a bench.
    fn there<T>(data: &Path, stands: &Rc<HashMap<String, String>>, f: impl FnOnce() -> T) -> T {
        BENCH.with(|b| *b.borrow_mut() = Some(Bench { data: data.into(), stands: stands.clone(), ..Default::default() }));
        let r = f();
        BENCH.with(|b| *b.borrow_mut() = None);
        r
    }

    /// The families whose Rockbox starts at FIRM, a model of each layout:
    /// its name, its package's `boards` and where that goes.
    const FIRM: [(&str, &str, usize); 4] = [("YP3-S (", "yp3,yp3-s,yp3-a", 0xE000), ("YP3-A (", "yp3,yp3-s,yp3-a", 0xE000), ("YP4 (", "yp4", 0x10000), ("M7 (", "m7", 0xC000)];

    /// A package laid out as the released ones (rockbox-yp3-1b111abc55's
    /// images, and the YP4's and M7's of the same day): their size, header,
    /// what follows it, and where "Rockbox" is first and last.
    fn sized(s: &Shape, ids: &str, lo: usize, dir: &Path) -> (PathBuf, usize) {
        let (len, fill, sum, first, last) = match ids {
            "yp4" => (0x230000, 0, 0x6279, 0x3607a, 0x4ff34),
            "m7" => (0x234000, 0, 0x2579, 0x359ea, 0x478f4),
            _ => (0x142000, 0xff, 0x73df, 0x3820a, 0x9cb14),
        };
        let mut fw = noise(500, len);
        fw[..0x430].fill(fill);
        words(&mut fw, 0, &[0x30, 0, 0, 0, 0x804c00, 0x804c01, 0x1000, sum, 0, 0, 0, 0]);
        lay(&mut fw, first, b"Rockbox");
        lay(&mut fw, last, b"Rockbox");
        let target = if s.kind == Kind::Yp3 { "yp3" } else { ids };
        let pins = if s.kind == Kind::Yp3 { vec![(0, 0xD000), (0xD000, 0xD018)] } else { vec![(0, lo)] };
        let mut m = format!("format=2\ntarget={target}\nboards={ids}\nversion=bench\n");
        for (a, b) in pins {
            m += &format!("expect={a:#x} {:#x} {}\n", b - a, hex(&sha256(&s.flash[a..b])));
        }
        let p = dir.join(format!("{}-sized.tar.xz", ids.replace(',', "-")));
        std::fs::write(&p, package_of(&m, &[(&format!("flash/0x{lo:08x}.bin"), &fw)])).unwrap();
        (p, len / 0x1000)
    }

    /// The tables without `s`'s stock build: rockslop knows its boot region,
    /// not its firmware.
    fn unlisted(s: &Shape, stands: &HashMap<String, String>) -> Rc<HashMap<String, String>> {
        let mut t = stands.clone();
        assert!(t.remove(&window_hash(s)).is_some());
        Rc::new(t)
    }

    /// `from` with its first `n` sectors from `lo` as `to` has them, and the
    /// next one erased or not: a write in that order, cut short.
    fn mix(from: &[u8], to: &[u8], lo: usize, n: usize, erased: bool) -> Vec<u8> {
        let mut f = from.to_vec();
        f[lo..lo + n * 0x1000].copy_from_slice(&to[lo..lo + n * 0x1000]);
        if erased {
            f[lo + n * 0x1000..lo + (n + 1) * 0x1000].fill(0xff);
        }
        f
    }

    /// An image and its checksum file, as rockslop keeps one.
    /// A YP4-family image with an install's model flag in it.
    fn flagged(img: &mut [u8], board: Board, how: How) {
        let firm = flag::firm_len(flag::table_of(Kind::Yp4, img)).unwrap();
        lay(img, 0x3F7000, &flag::Flag { board, how, firm }.encode());
    }

    fn keep(p: &Path, img: &[u8]) {
        std::fs::write(p, img).unwrap();
        std::fs::write(backup::sidecar(p), backup::sum_line("x", img)).unwrap();
    }

    fn named_stock(data: &Path) -> Vec<PathBuf> {
        let all = std::fs::read_dir(data.join("backups")).unwrap().map(|e| e.unwrap().path());
        let mut v: Vec<PathBuf> = all.filter(|p| p.to_string_lossy().ends_with("-stock.bin")).collect();
        v.sort();
        v
    }

    /// An install cut short, on each of `FIRM`, with stock rockslop knows and
    /// stock it doesn't: RETURN TO STOCK at once, after an install that went
    /// through, and with the half-written flash here as an older version
    /// kept it, `-stock` and newer.
    fn cut_installs((name, ids, lo): (&str, &str, usize), listed: bool) {
        let (all, stands) = shapes();
        let dir = scratch(&format!("cut-install-{}-{listed}", name.replace(" (", "")));
        let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
        let stands = if listed { Rc::new(stands) } else { unlisted(s, &stands) };
        let (package, n) = sized(s, ids, lo, &dir);
        let hi = if s.kind == Kind::Yp3 { 0x1FC000 } else { 0x3fc000 };
        let on = |f: &[u8]| Shape { flash: f.to_vec(), ..s.clone() };
        // the first "Rockbox" is in the 54th to 57th sector
        for (i, erased) in [(0, false), (0, true), (1, false), (53, false), (n / 2, false), (n / 2, true), (n - 1, true), (n - 1, false)] {
            let at = format!("{name}..), listed {listed}, cut at sector {i} of {n}, erased {erased}");
            let data = dir.join(format!("{i}-{erased}"));
            std::fs::create_dir_all(&data).unwrap();
            // (a stock build rockslop doesn't know needs FLASH ANYWAY)
            let (r, whole) = job(s, flash(s.kind, package.clone(), !listed), false, &data, &stands);
            assert_eq!(r, Ok(()), "{at}");
            let half = mix(&s.flash, &whole.flash, lo, i, erased);
            let k = named_stock(&data).remove(0);
            let board = [Board::ALL.into_iter().find(|b| name.trim_end_matches(" (") == b.name()).unwrap()];
            let back = |f: &[u8], image: &Path, what: &str| {
                let p = Player::new(s.kind, "5-1", f.to_vec());
                let (r, p, o) = run_told(p, Cmd::Restore { kind: s.kind, image: image.into(), force: false, unsummed: false }, false, &data, &stands);
                assert_eq!(r, Ok(()), "{at}: {what}");
                assert!(p.flash[lo..hi] == s.flash[lo..hi], "{at}: {what}: its original firmware");
                assert!(o.is_some_and(|o| o.restored && o.stock), "{at}: {what}: said so");
            };
            // RETURN TO STOCK takes K whatever is known of the player
            let chosen = |what: &str| {
                for boards in [&[][..], &board] {
                    let own = there(&data, &stands, || backup::own(s.kind, boards, None));
                    assert!(matches!(&own, backup::Own::One(b) if b.path == k), "{at}: {what}: {own:?}");
                }
            };
            back(&half, &k, "at once");
            let (r, p) = job(&on(&half), flash(s.kind, package.clone(), true), false, &data, &stands);
            assert_eq!(r, Ok(()), "{at}: FLASH ANYWAY");
            assert!(p.flash[lo..lo + n * 0x1000] == whole.flash[lo..lo + n * 0x1000], "{at}: Rockbox is whole");
            assert_eq!(named_stock(&data), [k.clone()], "{at}: the half-written flash isn't kept as stock");
            chosen("after another install");
            back(&p.flash, &k, "after another install");
            // another model's image, picked: nothing is written, and K offered
            let other = all.iter().find(|x| x.kind == s.kind && x.name.contains("(table row") && !x.name.starts_with(name)).unwrap();
            let foreign = data.join("foreign.img");
            keep(&foreign, &other.flash);
            let (r, p, fit) = run_fit(&on(&half), Cmd::Restore { kind: s.kind, image: foreign, force: false, unsummed: false }, &data, &stands);
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E432: this image is not")) && p.writes.is_empty(), "{at}: another model's: {r:?}");
            assert_eq!(fit, [k.clone()], "{at}");
            let (r, p, fit) = run_fit(&on(&half), Cmd::FindStock(s.kind), &data, &stands);
            assert_eq!((r, p.writes.is_empty(), fit), (Ok(()), true, vec![k.clone()]), "{at}");
            if (i, erased) == (0, false) {
                assert!(half == s.flash, "nothing was written");
                continue;
            }
            // as an older version left it
            let old = k.with_file_name(k.file_name().unwrap().to_string_lossy().replace("-20", "-21"));
            keep(&old, &half);
            chosen("an older version's file");
            back(&half, &k, "K, with an older version's file here");
            back(&whole.flash, &k, "K onto Rockbox, with an older version's file here");
            assert!(there(&data, &stands, || backup::import(s.kind, &old)).is_err(), "{at}: taken from a card as stock");
            // the same flash again finds that file: still not stock
            let _ = job(&on(&half), flash(s.kind, package.clone(), false), false, &data, &stands);
            assert_eq!(named_stock(&data), [k.clone(), old.clone()]);
            assert!(std::fs::read(&old).unwrap() == half && std::fs::read(&k).unwrap() == s.flash, "{at}: no backup changed");
            std::fs::remove_dir_all(&data).unwrap();
        }
    }

    /// (a test each, so they run side by side)
    #[test]
    fn a_cut_install_on_a_yp3s() {
        cut_installs(FIRM[0], true);
        cut_installs(FIRM[0], false);
    }
    #[test]
    fn a_cut_install_on_a_yp3a() {
        cut_installs(FIRM[1], true);
    }
    #[test]
    fn a_cut_install_on_a_yp4() {
        cut_installs(FIRM[2], true);
    }
    #[test]
    fn a_cut_install_on_an_unlisted_yp4() {
        cut_installs(FIRM[2], false);
    }
    #[test]
    fn a_cut_install_on_an_m7() {
        cut_installs(FIRM[3], true);
    }
    #[test]
    fn a_cut_install_on_an_unlisted_m7() {
        cut_installs(FIRM[3], false);
    }

    /// The way back cut short, then an install: what the restore left isn't
    /// kept as stock, though no "Rockbox" may be left in it, and K still
    /// goes on.
    fn cut_restores((name, ids, lo): (&str, &str, usize)) {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch(&format!("cut-restore-{}", name.replace(" (", ""))));
        for listed in [true, false] {
            let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
            let stands = if listed { stands.clone() } else { unlisted(s, &stands) };
            let (package, _) = sized(s, ids, lo, &dir);
            // (the SL6806's erase counts one, and each page)
            let step = if s.kind == Kind::Yp4 { 17 } else { 1 };
            let all = {
                let data = dir.join(format!("{}-{listed}-whole", name.replace(" (", "")));
                let (_, whole) = job(s, flash(s.kind, package.clone(), !listed), false, &data, &stands);
                let k = named_stock(&data).remove(0);
                job(&Shape { flash: whole.flash, ..s.clone() }, Cmd::Restore { kind: s.kind, image: k, force: false, unsummed: false }, false, &data, &stands).1.writes
            };
            assert_eq!(all.last().unwrap().0 as usize, lo, "{name}: the first sector comes last");
            let all = all.len();
            // (cut before the first write, Rockbox is whole)
            let rockbox = job(s, flash(s.kind, package.clone(), !listed), false, &dir.join(format!("rockbox-{listed}")), &stands).1.flash;
            assert!(!there(&dir, &stands, || backup::is_stock(s.kind, &rockbox)), "{name}");
            for cut in [step, 53 * step, all / 2, all - step, all - 8, all - 1] {
                let at = format!("{name}..), listed {listed}, cut after {cut} writes of {all}");
                let data = dir.join(format!("{}-{listed}-{cut}", name.replace(" (", "")));
                std::fs::create_dir_all(&data).unwrap();
                let (_, whole) = job(s, flash(s.kind, package.clone(), !listed), false, &data, &stands);
                let k = named_stock(&data).remove(0);
                let on = |f: &[u8]| Shape { flash: f.to_vec(), ..s.clone() };
                let back = Cmd::Restore { kind: s.kind, image: k.clone(), force: false, unsummed: false };
                let (r, now) = job_cut(&on(&whole.flash), back.clone(), Some(cut), &data, &stands);
                assert!(r.is_err() && now.flash[lo..] != s.flash[lo..], "{at}");
                assert!(!there(&dir, &stands, || backup::is_stock(s.kind, &now.flash)), "{at}: with no other backup here");
                let _ = job(&on(&now.flash), flash(s.kind, package.clone(), true), false, &data, &stands);
                assert_eq!(named_stock(&data), [k.clone()], "{at}");
                let (r, p) = job(&on(&now.flash), back, false, &data, &stands);
                assert_eq!(r, Ok(()), "{at}");
                assert!(p.flash[lo..] == s.flash[lo..], "{at}");
                std::fs::remove_dir_all(&data).unwrap();
            }
        }
    }

    #[test]
    fn a_cut_restore_is_not_stock_on_a_yp3s() {
        cut_restores(FIRM[0]);
    }
    #[test]
    fn a_cut_restore_is_not_stock_on_a_yp4() {
        cut_restores(FIRM[2]);
    }
    #[test]
    fn a_cut_restore_is_not_stock_on_an_m7() {
        cut_restores(FIRM[3]);
    }

    /// A restore an older version left cut short: Rockbox's first sector
    /// went first, so on a YP3 only the unit's own known stock tells. With
    /// stock rockslop doesn't know the user picks, whatever the dates say.
    #[test]
    fn an_older_versions_cut_restore() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("old-cut-restore"));
        for ((name, ids, lo), listed) in FIRM.into_iter().flat_map(|f| [(f, true), (f, false)]) {
            let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
            let stands = if listed { stands.clone() } else { unlisted(s, &stands) };
            let (package, n) = sized(s, ids, lo, &dir);
            // (past the last "Rockbox")
            for (i, stamp) in [(n / 2, "-2100"), (n / 2, "-1999"), (n - 1, "-2100")] {
                let at = format!("{name}..), listed {listed}, {i} of {n}, {stamp}");
                let data = dir.join(format!("{}-{listed}-{i}{stamp}", name.replace(" (", "")));
                std::fs::create_dir_all(&data).unwrap();
                let (_, whole) = job(s, flash(s.kind, package.clone(), !listed), false, &data, &stands);
                let k = named_stock(&data).remove(0);
                let half = mix(&whole.flash, &s.flash, lo, i, false);
                let year = k.file_name().unwrap().to_string_lossy().split('-').nth(2).unwrap()[..4].to_string();
                let old = k.with_file_name(k.file_name().unwrap().to_string_lossy().replace(&format!("-{year}"), stamp));
                keep(&old, &half);
                let own = there(&data, &stands, || backup::own(s.kind, &[], None));
                let on = Shape { flash: whole.flash.clone(), ..s.clone() };
                let (r, p, mut fit) = run_fit(&on, Cmd::FindStock(s.kind), &data, &stands);
                fit.sort();
                assert_eq!((r, p.writes.len()), (Ok(()), 0), "{at}");
                if listed || s.kind == Kind::Yp4 {
                    assert!(matches!(&own, backup::Own::One(b) if b.path == k), "{at}: {own:?}");
                    assert_eq!(fit, [k.clone()], "{at}");
                    let given = data.join("half.img");
                    keep(&given, &half);
                    assert!(there(&data, &stands, || backup::import(s.kind, &given)).is_err(), "{at}: taken as stock");
                } else {
                    let mut both = vec![k.clone(), old.clone()];
                    both.sort();
                    assert!(matches!(&own, backup::Own::Several(v) if v.len() == 2), "{at}: {own:?}");
                    assert_eq!(fit, both, "{at}");
                }
                let (r, p) = job(&on, Cmd::Restore { kind: s.kind, image: k, force: false, unsummed: false }, false, &data, &stands);
                assert_eq!(r, Ok(()), "{at}");
                assert!(p.flash[lo..] == s.flash[lo..], "{at}: the one agreed to");
                std::fs::remove_dir_all(&data).unwrap();
            }
        }
    }

    /// The first sector of the released images (yp3, yp4 and m7, as laid
    /// out), and of stock.
    #[test]
    fn the_half_written_sign() {
        for (kind, fill) in [(Kind::Yp3, 0xff), (Kind::Yp4, 0)] {
            let mut first = vec![fill; 0x1000];
            words(&mut first, 0, &[0x30, 0, 0, 0, 0x804c00, 0x804c01, 0x1000, 0x1234, 0, 0, 0, 0]);
            assert!(backup::marks_unfinished(kind, &first));
            words(&mut first, 4, &[0x9524_43b4]);
            assert!(!backup::marks_unfinished(kind, &first), "a build time");
            words(&mut first, 4, &[u32::MAX]);
            assert!(backup::marks_unfinished(kind, &first));
            assert!(backup::marks_unfinished(kind, &[0xff; 0x1000]));
        }
    }

    /// Another program's commands come between rockslop's on Windows: one
    /// that fails is sent once more, unless it writes flash.
    #[test]
    fn a_disturbed_command_is_sent_again() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("disturbed"));
        let (name, ids, lo) = FIRM.into_iter().find(|f| f.1 != "yp4" && f.1 != "m7").unwrap();
        let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
        let (package, _) = sized(s, ids, lo, &dir);
        let go = |p: Player, at: &str| run(p, flash(s.kind, package.clone(), false), false, &dir.join(at), &stands);
        let new = || Player::new(s.kind, "5-1", s.flash.clone());
        let (r, whole) = go(new(), "calm");
        assert_eq!(r, Ok(()));
        // (odd, so that each kind of command gets its turn)
        for fails_every in [7, 101, 1009] {
            let (r, p) = go(Player { fails_every, ..new() }, &format!("every{fails_every}"));
            assert_eq!(r, Ok(()), "every {fails_every}");
            assert!(p.failed > 1 && p.flash == whole.flash && p.writes == whole.writes, "every {fails_every}: {}", p.failed);
        }
        // not a third time
        let (r, p) = go(Player { fails_every: 101, fails_twice: true, ..new() }, "twice");
        assert!(r.is_err_and(|e| e.starts_with("E224")) && p.failed == 2 && p.writes.is_empty());
        // a sector's write is never sent twice
        let (r, p) = go(Player { fails_write: 3, ..new() }, "write");
        assert!(r.is_err_and(|e| e.contains("E224")) && p.failed == 1 && p.writes.len() == 2, "{}", p.writes.len());
    }

    /// The switches for runs on real players: they stop a write between two
    /// sectors, and leave a restored player in download mode.
    #[cfg(feature = "bench")]
    #[test]
    fn the_switches() {
        use super::super::switches::Switches;
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("switches"));
        for (name, ids, lo) in FIRM {
            let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
            let (package, n) = sized(s, ids, lo, &dir);
            let data = dir.join(name.replace(" (", ""));
            let go = |f: &[u8], cmd: Cmd, bench: Switches| {
                let mut real = Real::new();
                real.bench = bench;
                run_by(real, Player::new(s.kind, "5-1", f.to_vec()), cmd, false, &data, &stands)
            };
            let stop = |n| Switches { stop: Some(n), ..Default::default() };
            let put = || flash(s.kind, package.clone(), false);
            let (r, whole, _) = go(&s.flash, put(), Switches::default());
            assert_eq!(r, Ok(()));
            for i in [0, 1, 9, n] {
                let (r, p, _) = go(&s.flash, put(), stop(i));
                assert!(r.as_ref().is_err_and(|e| e.starts_with("ROCKSLOP_BENCH_STOP")), "{name} {i}: {r:?}");
                assert!(p.flash == mix(&s.flash, &whole.flash, lo, i, false) && p.mode == Mode::Rom, "{name} {i}");
            }
            // one past the end would let it restart: refused, nothing written
            let (r, p, _) = go(&s.flash, put(), stop(n + 1));
            assert!(r.is_err() && p.flash == s.flash && p.mode == Mode::Rom, "{name}: {r:?}");
            let image = named_stock(&data).remove(0);
            let back = Cmd::Restore { kind: s.kind, image, force: false, unsummed: false };
            let (r, p, _) = go(&whole.flash, back.clone(), stop(3));
            assert!(r.is_err() && p.flash[lo..lo + 0x1000] == whole.flash[lo..lo + 0x1000] && p.flash[lo + 0x1000..lo + 0x4000] == s.flash[lo + 0x1000..lo + 0x4000], "{name}: the first sector is left for last");
            let (r, p, events) = go(&whole.flash, back, Switches { stay: true, stop: None });
            assert_eq!(r, Ok(()), "{name}");
            assert!(p.mode == Mode::Rom && p.flash[lo..] == s.flash[lo..], "{name}: it stays");
            assert!(events.iter().any(|e| matches!(e, Event::Done(o) if o.restored && o.stock && !o.replug)), "{name}");
        }
    }

    /// A default build has neither switch.
    #[cfg(not(feature = "bench"))]
    #[test]
    fn no_switches_in_a_release() {
        std::env::set_var("ROCKSLOP_BENCH_STAY", "1");
        std::env::set_var("ROCKSLOP_BENCH_STOP", "1");
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("no-switches"));
        let (name, ids, lo) = FIRM[0];
        let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
        let (r, p) = job(s, flash(s.kind, sized(s, ids, lo, &dir).0, false), false, &dir, &stands);
        assert_eq!((r, p.mode), (Ok(()), Mode::Rockbox));
        let back = Cmd::Restore { kind: s.kind, image: named_stock(&dir).remove(0), force: false, unsummed: false };
        let (r, p) = job(&Shape { flash: p.flash, ..s.clone() }, back, false, &dir, &stands);
        assert_eq!((r, p.mode), (Ok(()), Mode::Stock));
    }

    /// Which backup is offered: never one with another model's boot region;
    /// of several that differ this unit's, else none till the user picks.
    #[test]
    fn whose_backup_it_is() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("whose"));
        std::fs::create_dir_all(dir.join("backups")).unwrap();
        let of = |n: &str| all.iter().find(|x| x.name.starts_with(n)).unwrap().flash.clone();
        let (s, a) = (of("YP3-S ("), of("YP3-A ("));
        // stock rockslop doesn't know: another build, its checksum right
        let build = |f: &[u8], x: u8| {
            let mut f = f.to_vec();
            f[0x20000] ^= x;
            let len = le(&f, 0xD018) as usize;
            let crc = sl6806::crc16(&f[0xE000..0xE000 + len]);
            lay(&mut f, 0xD01C, &crc.to_le_bytes());
            f
        };
        let kept = |name: &str, f: &[u8]| {
            let p = dir.join("backups").join(name);
            keep(&p, f);
            p
        };
        let own = |unit: Option<&backup::Unit>| {
            there(&dir, &stands, || match backup::own(Kind::Yp3, &[Board::Yp3S], unit) {
                backup::Own::None => vec![],
                backup::Own::One(b) => vec![b.path],
                backup::Own::Several(v) => v.into_iter().map(|b| b.path).collect(),
            })
        };
        let unit = |fp: u32, f: &[u8]| backup::Unit { kind: Kind::Yp3, fingerprint: Some(fp), table: backup::table_line(Kind::Yp3, f) };
        kept("yp3-0a0a0a0a-20261209-000000-stock.bin", &build(&a, 1));
        assert!(own(None).is_empty(), "the YP3-A's");
        let k = kept("yp3-11111111-20261201-000000-stock.bin", &s);
        assert_eq!(own(None), [k.clone()], "not the YP3-A's, though it is newer");
        // the same firmware twice is no question
        let k2 = kept("yp3-33333333-20261202-000000-stock.bin", &s);
        assert_eq!(own(None), [k2.clone()]);
        let u = kept("yp3-22222222-20261203-000000-stock.bin", &build(&s, 2));
        assert_eq!(own(None), [u.clone(), k2.clone()], "the user says");
        assert_eq!(own(Some(&unit(0x2222_2222, &s))), [u.clone()]);
        assert_eq!(own(Some(&unit(0x1111_1111, &s))), [k]);
        assert_eq!(own(Some(&unit(0x4444_4444, &s))), [u, k2], "settings change: no match proves nothing");
        assert!(own(Some(&unit(0x2222_2222, &a))).is_empty(), "another partition table");
        // and a restore that has to take another image stops
        let (r, p) = job(&Shape { flash: { let mut f = s.clone(); f[0x1FC010] ^= 1; f }, ..all.iter().find(|x| x.name.starts_with("YP3-S (")).unwrap().clone() },
            Cmd::Restore { kind: Kind::Yp3, image: dir.join("backups/yp3-0a0a0a0a-20261209-000000-stock.bin"), force: false, unsummed: false }, false, &dir, &stands);
        assert!(r.as_ref().is_err_and(|e| e.starts_with("E432")) && p.writes.is_empty(), "{r:?}");
    }

    /// A restore of an image that isn't stock, on purpose, isn't called one.
    #[test]
    fn a_forced_restore_is_not_called_stock() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("forced"));
        let s = all.iter().find(|x| x.name.starts_with("YP3-S (")).unwrap();
        for (what, at, stock) in [("Rockbox in it", Some(0x30000), false), ("stock", None, true)] {
            let mut img = s.flash.clone();
            if let Some(at) = at {
                lay(&mut img, at, b"Rockbox");
            }
            let p = dir.join("x.img");
            std::fs::write(&p, &img).unwrap();
            let (r, p, o) = run_told(Player::new(s.kind, "5-1", s.flash.clone()), Cmd::Restore { kind: s.kind, image: p, force: true, unsummed: false }, false, &dir, &stands);
            assert_eq!(r, Ok(()), "{what}");
            assert!(p.flash[0xE000..0x1FB000] == img[0xE000..0x1FB000], "{what}");
            assert_eq!(o.map(|o| (o.restored, o.stock)), Some((true, stock)), "{what}");
        }
    }

    /// Another player's image, forced: not over a boot loader rockslop
    /// doesn't know, nor where the player's own firmware starts elsewhere.
    /// Its own backup goes back all the same.
    #[test]
    fn a_forced_image_keeps_off_unknown_boot_loaders() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("forced-over"));
        let yp3 = all.iter().find(|s| s.name.starts_with("YP3 (")).unwrap();
        let (dump, own) = (dir.join("yp3.bin"), dir.join("own.bin"));
        std::fs::write(&dump, &yp3.flash).unwrap();
        let go = |now: &[u8], image: &Path, off| run(Player::new(Kind::Yp3, "5-1", now.to_vec()), Cmd::Restore { kind: Kind::Yp3, image: image.into(), force: true, unsummed: true }, off, &dir.join("data"), &stands);
        for (loader, magic, table, firm, passes, off_passes) in [
            (1000, b"HLKJ", 0xD000, (0xE000, 0x1b0000), true, true),
            (1000, b"HLKJ", 0xD000, (0x12000, 0x1a0000), false, false),
            (77, b"HLKJ", 0xD000, (0xE000, 0x1b0000), false, true),
            (77, b"HLKJ", 0xD000, (0x12000, 0x1a0000), false, false),
            (77, b"XXXX", 0x11000, (0x12000, 0x170000), false, false),
        ] {
            let s = sl6801("x", loader, magic, table, table, firm);
            for (off, passes) in [(false, passes), (true, off_passes)] {
                let (r, p) = go(&s.flash, &dump, off);
                let what = format!("loader {loader}, table {table:#x}, FIRM {:#x}, no brakes {off}: {r:?}", firm.0);
                assert_eq!(r.is_ok(), passes, "{what}");
                assert!(passes || p.writes.is_empty() && r.unwrap_err().starts_with("E306"), "{what}");
                assert!(p.flash[..0xE000] == s.flash[..0xE000], "{what}");
            }
            std::fs::write(&own, &s.flash).unwrap();
            let mut now = s.flash.clone();
            now[0x40000..0x48000].fill(0x5a);
            let (r, p) = go(&now, &own, false);
            assert!(r.is_ok() && p.flash == s.flash, "its own: {r:?}");
        }
    }

    /// Two backups in one second are two files.
    #[test]
    fn no_backup_is_written_over() {
        let dir = scratch("twice");
        let two = there(&dir, &Rc::default(), || [1u8, 2].map(|x| backup::save(Kind::Yp3, 7, false, &[x; 16]).unwrap().path));
        assert_ne!(two[0], two[1]);
        assert_eq!(std::fs::read(&two[0]).unwrap(), [1; 16]);
    }

    /// A checksum file as `state` has it, for the image `p`.
    fn sum_of(p: &Path, state: &str) {
        let side = backup::sidecar(p);
        let _ = std::fs::remove_file(&side);
        match state {
            "right" => std::fs::write(side, backup::sum_line("x", &std::fs::read(p).unwrap())),
            "wrong" => std::fs::write(side, backup::sum_line("x", b"what it was before")),
            "malformed" => std::fs::write(side, "3fa9c21e  x\n"),
            "not text" => std::fs::write(side, [0xffu8; 80]),
            "empty" => std::fs::write(side, ""),
            _ => Ok(()),
        }
        .unwrap();
    }

    /// An image with no checksum to check it by, whole or with a sector
    /// zeroed, on the card and on this computer: only firmware rockslop
    /// knows is taken, chosen or given a checksum. The rest go on only with
    /// the user's yes, and not at all if the checksum says they changed.
    #[test]
    fn no_checksum_no_stock() {
        let (all, listed_stands) = shapes();
        let (listed_stands, dir) = (Rc::new(listed_stands), scratch("no-sum"));
        for (name, kind, lo) in [("YP3-S (", Kind::Yp3, 0xE000), ("YP3-A (", Kind::Yp3, 0xE000), ("YP4 (", Kind::Yp4, 0x10000), ("M7 (", Kind::Yp4, 0xC000), ("TS17", Kind::Ts17, 0x14000), ("TS28", Kind::Ts17, 0x14000)] {
            let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
            // the player as an install left it: on a TS17 the rescue stub is in it
            let package = if kind == Kind::Ts17 { packages(kind, &all, &dir).remove(0).1 } else { sized(s, FIRM.iter().find(|f| f.0 == name).unwrap().1, lo, &dir).0 };
            let (r, on) = job(s, flash(kind, package, true), false, &dir.join("first"), &listed_stands);
            assert_eq!(r, Ok(()), "{name}");
            let on = Shape { flash: on.flash, ..s.clone() };
            for listed in [true, false] {
                // (no TS28 stock is in the table)
                if listed && name == "TS28" {
                    continue;
                }
                let stands = if listed || name == "TS28" { listed_stands.clone() } else { unlisted(s, &listed_stands) };
                for damaged in [false, true] {
                    let mut img = s.flash.clone();
                    if damaged {
                        img[lo + 0x5000..lo + 0x6000].fill(0);
                    }
                    for state in ["right", "missing", "empty", "malformed", "not text", "wrong"] {
                        // (rockslop kept no damaged one with a right checksum)
                        if damaged && state == "right" {
                            continue;
                        }
                        let at = format!("{name}..), listed {listed}, damaged {damaged}, checksum {state}");
                        let data = dir.join("data");
                        let _ = std::fs::remove_dir_all(&data);
                        std::fs::create_dir_all(data.join("backups")).unwrap();
                        let good = state == "right" || listed && !damaged;
                        let code = if state == "wrong" { "E423: " } else { "E433: " };
                        let file = format!("{}-0a0a0a0a-20261201-000000-stock.bin", kind.id());
                        // from the card
                        let card = dir.join("card/.rockbox").join(&file);
                        std::fs::create_dir_all(card.parent().unwrap()).unwrap();
                        std::fs::write(&card, &img).unwrap();
                        sum_of(&card, state);
                        let got = there(&data, &stands, || backup::import(kind, &card));
                        assert_eq!(got.is_ok(), good, "{at}: {got:?}");
                        // (a YP4's own table tells too)
                        assert!(got.as_ref().err().is_none_or(|e| e.starts_with(code) || kind == Kind::Yp4 && e.starts_with("E426: ")), "{at}: {got:?}");
                        assert_eq!(named_stock(&data).len(), good as usize, "{at}: none kept, nor given a checksum");
                        // on this computer
                        for old in std::fs::read_dir(data.join("backups")).unwrap() {
                            std::fs::remove_file(old.unwrap().path()).unwrap();
                        }
                        let here = data.join("backups").join(&file);
                        std::fs::write(&here, &img).unwrap();
                        sum_of(&here, state);
                        let own = there(&data, &stands, || backup::own(kind, &[], None));
                        assert_eq!(matches!(own, backup::Own::One(_)), good, "{at}: {own:?}");
                        let (r, p, fit) = run_fit(&on, Cmd::FindStock(kind), &data, &stands);
                        assert_eq!((r.is_ok(), fit.len(), p.writes.len()), (good, good as usize, 0), "{at}: {r:?}");
                        let whole = there(&data, &stands, || backup::is_stock(kind, &img));
                        let asked = there(&data, &stands, || backup::unsummed(kind, &[], None));
                        assert_eq!(asked.is_some(), !good && state != "wrong" && whole, "{at}: {asked:?}");
                        if !good && state != "wrong" && whole {
                            let what = there(&data, &stands, || backup::what(kind, &asked.unwrap()));
                            assert!(what.contains("no readable checksum file"), "{at}: {what}");
                        }
                        // sent all the same, without the yes and with it
                        let back = |unsummed| Cmd::Restore { kind, image: here.clone(), force: false, unsummed };
                        let (r, p, o) = run_told(Player::new(kind, "5-1", on.flash.clone()), back(false), false, &data, &stands);
                        if good {
                            assert_eq!((r, o.map(|o| o.stock)), (Ok(()), Some(true)), "{at}");
                            assert!(p.flash[lo..lo + 0x8000] == s.flash[lo..lo + 0x8000], "{at}");
                            continue;
                        }
                        assert!(r.as_ref().is_err_and(|e| e.starts_with(code)) && p.flash == on.flash && p.writes.is_empty(), "{at}: {r:?}");
                        if !["missing", "wrong"].contains(&state) {
                            continue;
                        }
                        let (r, p, o) = run_told(Player::new(kind, "5-1", on.flash.clone()), back(true), false, &data, &stands);
                        if state == "wrong" {
                            assert!(r.as_ref().is_err_and(|e| e.starts_with(code)) && p.writes.is_empty(), "{at}: {r:?}");
                        } else if whole {
                            assert_eq!((r, o.map(|o| (o.restored, o.stock))), (Ok(()), Some((true, false))), "{at}");
                            assert!(p.flash[lo..lo + 0x8000] == img[lo..lo + 0x8000], "{at}");
                        }
                        assert!(!backup::sidecar(&here).exists() || state == "wrong", "{at}: it was given no checksum");
                    }
                }
            }
        }
    }

    /// The stock copy on the card doesn't read back: it goes with its
    /// checksum file, an older copy stays, and another computer takes the
    /// older one, or none. A backup nothing vouches for isn't copied.
    #[test]
    fn a_bad_copy_on_the_card_goes() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("bad-copy"));
        for name in ["YP3-S (", "YP4 (", "M7 (", "TS17", "TS28"] {
            let s = all.iter().find(|x| x.name.starts_with(name)).unwrap();
            let (kind, data, other) = (s.kind, dir.join("data"), dir.join("other"));
            for d in [&data, &other, &dir.join("card")] {
                let _ = std::fs::remove_dir_all(d);
            }
            std::fs::create_dir_all(data.join("backups")).unwrap();
            std::fs::create_dir_all(other.join("backups")).unwrap();
            let mount = dir.join("card");
            std::fs::create_dir_all(mount.join(".rockbox")).unwrap();
            let card = || crate::device::sdcard::Card { mount: mount.clone(), volume: String::new(), disk: String::new(), fs: "vfat".into() };
            let ev = Sink(std::sync::mpsc::channel().0);
            let b = there(&data, &stands, || backup::save(kind, 0x0a0a_0a0a, true, &s.flash).unwrap());
            let copy = || there(&data, &stands, || super::super::real::stock_to_card(&card(), &b, &ev));
            let take = || there(&other, &stands, || backup::on_card(kind, &mount).iter().find_map(|p| backup::import(kind, p).ok()));
            let spoil = |rel: &str| {
                let mut img = s.flash.clone();
                img[0x15000..0x16000].fill(0);
                std::fs::write(mount.join(rel), img).unwrap();
            };
            let (rel, img) = copy().unwrap().expect("a new copy");
            spoil(&rel);
            super::super::real::stock_read_back(&mount, &rel, &img, &ev);
            assert_eq!(std::fs::read_dir(mount.join(".rockbox")).unwrap().count(), 0, "{name}: the copy and its checksum");
            assert!(take().is_none(), "{name}");
            // what the published version left: the copy without its checksum
            spoil(&rel);
            assert!(take().is_none() && named_stock(&other).is_empty(), "{name}: an older version's bad copy");
            // the next sync puts a good one in its place, and leaves that be
            let (rel, img) = copy().unwrap().expect("a new copy");
            super::super::real::stock_read_back(&mount, &rel, &img, &ev);
            assert!(copy().unwrap().is_none(), "{name}: there already");
            // an older copy stays when a newer one goes bad
            let older = mount.join(".rockbox").join(format!("{}-0a0a0a0a-20251201-000000-stock.bin", kind.id()));
            keep(&older, &s.flash);
            std::fs::remove_file(mount.join(&rel)).unwrap();
            let (rel, img) = copy().unwrap().expect("a new copy");
            spoil(&rel);
            super::super::real::stock_read_back(&mount, &rel, &img, &ev);
            assert!(!mount.join(&rel).exists() && older.exists() && backup::sidecar(&older).exists(), "{name}");
            let got = take().expect("the older one");
            assert!(std::fs::read(&got.path).unwrap() == s.flash, "{name}");
            // the backup here damaged past its firmware (a byte of the last
            // sector), its checksum wrong or gone: the good copy on the
            // card stays as it is, and a card without one gets no new sum
            // for what is known to be damaged
            let (rel, _) = copy().unwrap().expect("a new copy");
            let mut hurt = s.flash.clone();
            *hurt.last_mut().unwrap() ^= 0x55;
            std::fs::write(&b.path, &hurt).unwrap();
            let kept = |at: &str| {
                assert!(std::fs::read(mount.join(&rel)).unwrap() == s.flash, "{name}: {at}");
                assert_eq!(backup::sums(&mount.join(&rel), &s.flash), Some(true), "{name}: {at}");
            };
            assert!(copy().is_err_and(|e| e.starts_with("E423: ")), "{name}");
            kept("wrong");
            sum_of(&b.path, "missing");
            assert!(matches!(copy(), Ok(None) | Err(_)), "{name}");
            kept("missing");
            std::fs::write(&b.path, &s.flash).unwrap();
            std::fs::remove_file(mount.join(&rel)).unwrap();
            std::fs::remove_file(backup::sidecar(&mount.join(&rel))).unwrap();
            // a backup with no checksum: only firmware rockslop knows
            assert_eq!(copy().is_ok(), name != "TS28", "{name}");
            let none = Rc::new(stands.iter().filter(|(k, _)| **k != window_hash(s)).map(|(k, v)| (k.clone(), v.clone())).collect::<HashMap<_, _>>());
            let r = there(&data, &none, || super::super::real::stock_to_card(&card(), &b, &ev));
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E433: ")), "{name}: {r:?}");
        }
    }

    /// The backups on this computer, before a release: which count as stock
    /// (yes or no each, nothing of what they hold).
    /// ROCKSLOP_BACKUPS=folder, --ignored --nocapture.
    #[test]
    #[ignore]
    fn real_backups() {
        let dir = std::env::var("ROCKSLOP_BACKUPS").expect("ROCKSLOP_BACKUPS=folder");
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let Some(kind) = [Kind::Yp3, Kind::Ts17, Kind::Yp4].into_iter().find(|k| name.starts_with(k.id()) && name.ends_with(".bin")) else { continue };
            let yes = |b: bool| if b { "yes" } else { "no" };
            match backup::load_sure(kind, &p) {
                Ok((i, sure)) => {
                    // (and as it would be if rockslop didn't know the build)
                    let at = if kind == Kind::Ts17 { ts17::RESCUE } else { backup::window(kind, &i).map_or(0, |w| w.0) } as usize;
                    println!("{name}: sure {}, stock {}, listed {}, half-written sign {}, \"Rockbox\" {}", yes(sure), yes(backup::is_stock(kind, &i)), yes(backup::known(kind, &i).is_some()), yes(backup::marks_unfinished(kind, &i[at..at + 0x1000])), yes(backup::rockbox_in(kind, &i)));
                }
                Err(_) => println!("{name}: can't be read"),
            }
        }
    }

    fn flash(kind: Kind, package: PathBuf, any_board: bool) -> Cmd {
        Cmd::Flash { kind, package, any_board, model: None, pick: None, ask: None, lang: None }
    }

    /// What was tried on one shape: each job's name, how it ended, and
    /// whether it wrote below `boot_end`, over the unit's own sectors, or
    /// at all.
    struct Tried {
        what: String,
        /// no brakes, or a restore told to write whatever it is
        forced: bool,
        ended: Result<(), String>,
        boot: bool,
        unit: bool,
        wrote: bool,
        /// it holds another layout's or model's firmware now
        foreign: bool,
    }

    /// A layout whose boot region a job wrote over: its own backup, as the
    /// error screens say, puts back every byte.
    fn comes_back(s: &Shape, hurt: Player, dir: &Path, stands: &Rc<HashMap<String, String>>) {
        let own = dir.join("own.img");
        keep(&own, &s.flash);
        let now = Shape { flash: hurt.flash, ..s.clone() };
        // (a Lark table rockslop doesn't know is refused with the brakes on)
        let (r, p) = job(&now, Cmd::Restore { kind: s.kind, image: own, force: false, unsummed: false }, s.kind == Kind::Ts17, &dir.join("data"), stands);
        assert_eq!(r, Ok(()), "{}: its own backup goes back", s.name);
        assert!(p.flash == s.flash, "{}: as it was", s.name);
    }

    fn try_all(s: &Shape, all: &[Shape], dir: &Path, stands: &Rc<HashMap<String, String>>) -> Vec<Tried> {
        std::fs::create_dir_all(dir).unwrap();
        let mut jobs: Vec<(String, Box<dyn Fn() -> Cmd>)> = Vec::new();
        for (ids, p) in packages(s.kind, all, dir) {
            for any in [false, true] {
                let p = p.clone();
                let ids = ids.split(',').next().unwrap_or_default().to_string();
                jobs.push((format!("install {ids}'s{}", if any { ", FLASH ANYWAY" } else { "" }), Box::new(move || flash(s.kind, p.clone(), any))));
            }
        }
        // its own stock, another known model's, and each unknown layout's
        let own = s.name.trim_end_matches(", Rockbox on it");
        let known = |o: &Shape| o.name.contains("(table row") || ["TS17", "TS28"].contains(&o.name.as_str());
        let other = all.iter().find(|o| o.kind == s.kind && known(o) && o.name != own).map(|o| o.name.clone());
        let images = all.iter().filter(|o| {
            let mine = o.kind == s.kind && !o.name.ends_with("Rockbox on it");
            mine && (o.name == own || Some(&o.name) == other.as_ref() || (!known(o) && !known(s)))
        });
        for o in images {
            let p = dir.join(format!("{}.img", o.name.replace([' ', ',', '(', ')'], "_")));
            keep(&p, &o.flash);
            for force in [false, true] {
                let p = p.clone();
                jobs.push((format!("restore [{}]{}", o.name, if force { ", send it" } else { "" }), Box::new(move || Cmd::Restore { kind: s.kind, image: p.clone(), force, unsummed: false })));
            }
        }
        if s.kind == Kind::Yp3 {
            jobs.push(("board-flag set".into(), Box::new(|| Cmd::Flag(FlagAction::Set(Board::Yp3A, flag::How::Cli)))));
            jobs.push(("board-flag clear".into(), Box::new(|| Cmd::Flag(FlagAction::Clear))));
        }
        let unit = s.kind.geometry().unit.0;
        let mut out = Vec::new();
        for (what, cmd) in &jobs {
            for off in [false, true] {
                let (ended, p) = job(s, cmd(), off, &dir.join("data"), stands);
                let boot = p.writes.iter().any(|w| w.0 < s.boot_end);
                assert!(boot || p.flash[..s.boot_end as usize] == s.flash[..s.boot_end as usize]);
                let image = all.iter().find(|o| o.kind == s.kind && o.name != own && what.starts_with(&format!("restore [{}]", o.name)));
                let foreign = image.is_some_and(|o| {
                    let a = o.boot_end.max(s.boot_end) as usize;
                    p.flash[a..a + 0x1000] == o.flash[a..a + 0x1000]
                });
                let (unit, wrote) = (p.writes.iter().any(|w| w.1 > unit), !p.writes.is_empty());
                if boot {
                    comes_back(s, p, dir, stands);
                }
                out.push(Tried {
                    forced: off || what.ends_with("send it"),
                    what: format!("{what}{}", if off { ", no brakes" } else { "" }),
                    ended,
                    boot,
                    unit,
                    wrote,
                    foreign,
                });
            }
        }
        out
    }

    /// A test's own folder, under target/ (hundreds of MB of flash images:
    /// not for /tmp, which is memory), gone when the test ends, failed or
    /// not. A run that was killed leaves its: the next one takes it away.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    fn scratch(name: &str) -> Scratch {
        let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/bench-scratch");
        std::fs::create_dir_all(&all).unwrap();
        #[cfg(target_os = "linux")]
        for old in std::fs::read_dir(&all).unwrap().flatten() {
            let of = old.file_name().to_string_lossy().rsplit('-').next().and_then(|p| p.parse::<u32>().ok());
            if of.is_some_and(|p| !Path::new(&format!("/proc/{p}")).exists()) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        let d = all.join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }

    /// Rockbox issue 71's player, among the `shapes`.
    const MP230S_LOADER: &str = "MP230's loader, unknown stock";

    /// Layouts whose boot region can still be written over, with the brakes
    /// off or on a restore told to write whatever it is; never otherwise.
    /// TODO: the user decides what those switches may go past (TODO.md, "No
    /// brakes"). Shut one, and take it off this list.
    const OPEN: [&str; 2] = [
        "Lark, fw0_sys at 0x18000",
        "Lark, no partition table",
    ];

    /// Every layout rockslop knows and those it doesn't, through every
    /// install, restore and flag job with every switch: nothing writes over
    /// a boot loader, a partition table or a unit's own sectors.
    #[test]
    fn no_job_writes_over_the_boot_region() {
        let (all, stands) = shapes();
        let dir = scratch("layouts");
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|t| {
            for _ in 0..4 {
                t.spawn(|| {
                    let stands = Rc::new(stands.clone());
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(s) = all.get(i) else { break };
                        judge(s, &try_all(s, &all, &dir.join(i.to_string()), &stands));
                    }
                });
            }
        });
    }

    fn judge(s: &Shape, tried: &[Tried]) {
        let name = s.name.trim_end_matches(", Rockbox on it");
        let open = OPEN.contains(&name);
        let known = name.contains("(table row") || ["TS17", "TS28"].contains(&name);
        for t in tried {
            let at = format!("{}: {}: {:?}", s.name, t.what, t.ended);
            assert!(!t.boot || (open && t.forced), "written over the boot region: {at}");
            assert!(!t.unit, "written over the unit's own sectors: {at}");
            // a refusal is one before anything is written
            assert!(t.ended.is_ok() || !t.wrote, "refused, but written: {at}");
            assert!(t.forced || !t.foreign || !t.wrote, "another model's or layout's firmware, unasked: {at}");
            // rockslop asks before it goes near a player it doesn't know
            let own = t.what == format!("restore [{name}]");
            let asked = t.forced || t.what.contains("FLASH ANYWAY") || t.what.starts_with("board-flag");
            assert!(known || own || asked || !t.wrote, "an unknown player, written unasked: {at}");
        }
        assert_eq!(tried.iter().any(|t| t.boot), open, "{}: is it still open?", s.name);
        // the simulation does get as far as writing: each known model but
        // the D30 (it has no build) takes its own package, and one with no
        // Rockbox yet nobody's
        if ["YP3-T24MS", "P20"].iter().any(|b| name.starts_with(b)) {
            assert!(!tried.iter().any(|t| t.what.starts_with("install") && t.wrote && !t.forced), "{}: an install went in", s.name);
        } else if known && !name.starts_with("D30") {
            assert!(tried.iter().any(|t| t.what.starts_with("install") && !t.forced && t.wrote && t.ended.is_ok()), "{}: no install went in", s.name);
        }
        // the layout of rockbox issues 42 and 44: E304, whatever the switches
        if ["table at 0x11000", MP230S_LOADER].contains(&name) {
            for t in tried.iter().filter(|t| t.what.starts_with("install")) {
                assert!(t.ended.as_ref().is_err_and(|e| e.starts_with("E304")), "{}: {:?}", t.what, t.ended);
            }
        }
    }

    /// A TS17 job cut short at each erase and program, an install and the
    /// way back: whatever is left, the rescue stub is whole (it answers the
    /// keys), or the stock firmware is; and the job done again ends right.
    /// Only while the stub's own sector is erased and not yet programmed is
    /// there neither: once in each job, first or last.
    #[test]
    fn a_cut_leaves_a_way_back() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("cut"));
        for name in ["TS17", "TS28"] {
            let stock = all.iter().find(|s| s.name == name).unwrap();
            let data = dir.join(name);
            std::fs::create_dir_all(&data).unwrap();
            let package = packages(Kind::Ts17, &all, &data).remove(0).1;
            let own = data.join("own.img");
            keep(&own, &stock.flash);
            let install = || flash(Kind::Ts17, package.clone(), false);
            let back = || Cmd::Restore { kind: Kind::Ts17, image: own.clone(), force: false, unsummed: false };
            let (r, p) = job(stock, install(), false, &data, &stands);
            assert_eq!(r, Ok(()));
            let rockbox = Shape { flash: p.flash, ..stock.clone() };
            let stub = ts17::RESCUE as usize..ts17::APP as usize;
            let rdm = Rdm::new();
            assert!(ts17::is_frozen(&rdm, &rockbox.flash[stub.clone()]));
            for (what, from, to, cmd) in [("install", stock, &rockbox, &install as &dyn Fn() -> Cmd), ("restore", &rockbox, stock, &back)] {
                let whole = job(from, cmd(), false, &data, &stands).1.writes.len();
                assert!(whole > 4, "{what}: {whole} steps");
                let mut neither = Vec::new();
                for cut in 0..whole {
                    let (r, p) = job_cut(from, cmd(), Some(cut), &data, &stands);
                    assert!(r.is_err(), "{what} cut at {cut} of {whole}");
                    assert_eq!(p.writes.len(), cut);
                    if !ts17::is_frozen(&rdm, &p.flash[stub.clone()]) && p.flash != stock.flash {
                        assert!(p.flash[stub.clone()].iter().all(|&b| b == 0xff), "{what} cut at {cut}: neither the stub nor stock");
                        neither.push(cut);
                    }
                    let (r, p) = job(&Shape { flash: p.flash, ..from.clone() }, cmd(), false, &data, &stands);
                    assert_eq!(r, Ok(()), "{what} again, after a cut at {cut}");
                    assert!(p.flash == to.flash, "{what} again, after a cut at {cut}");
                }
                assert_eq!(neither, [if what == "install" { 1 } else { whole - 1 }], "{name}: {what}");
            }
        }
    }

    /// A first install cut short early can leave a player rockslop can't
    /// name; FLASH ANYWAY goes by the pins of the model picked, so also on
    /// one whose boot loader is its own (the YP3-V). Only where the boot
    /// loader and the table are that model's, and only inside its FIRM.
    #[test]
    fn a_cut_first_install_goes_on() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("cut-first"));
        // what tells Rockbox comes last, as in a real image it comes late
        let mut data = noise(620, 0x5000);
        words(&mut data, 0, &[0x0100_1000, 0]);
        lay(&mut data, 0x4040, b"Rockbox");
        let like = |n: &str| all.iter().find(|s| s.name.starts_with(n)).unwrap();
        let pins = |key: &str, s: &Shape| [(0usize, 0xD000usize), (0xD000, 0xD018)].map(|(a, b)| format!("{key}={a:#x} {:#x} {}\n", b - a, hex(&sha256(&s.flash[a..b])))).concat();
        let m = format!(
            "format=2\ntarget=yp3\nboards=yp3,yp3-v\nversion=bench\nlang_ids=0x1\nlang_slot=0x1e3000,0x10000,0xde3000\n{}{}",
            pins("expect", like("YP3 ")),
            pins("expect.yp3-v", like("YP3-V"))
        );
        let package = dir.join("late.tar.xz");
        std::fs::write(&package, package_of(&m, &[("flash/0x0000e000.bin", &data)])).unwrap();
        for (name, board) in [("YP3 ", Board::Yp3), ("YP3-V", Board::Yp3V)] {
            let stock = like(name);
            let install = |any_board: bool| Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board, model: Some(board), pick: Some((board, flag::How::Gui)), ask: None, lang: None };
            let whole = job(stock, install(false), false, &dir, &stands);
            assert_eq!(whole.0, Ok(()), "{name}");
            let mut anyway = Vec::new();
            for cut in 1..whole.1.writes.len() {
                let (r, p) = job_cut(stock, install(false), Some(cut), &dir, &stands);
                assert!(r.is_err(), "{name}, cut at {cut}");
                let half = Shape { flash: p.flash, ..stock.clone() };
                let (mut r, mut p) = job(&half, install(false), false, &dir, &stands);
                if r.as_ref().is_err_and(|e| e.starts_with("E158")) {
                    assert!(p.writes.is_empty(), "{name}, cut at {cut}");
                    anyway.push(cut);
                    (r, p) = job(&half, install(true), false, &dir, &stands);
                    let inside = |p: &Player, f: &[u8]| {
                        let end = 0xE000 + u32::from_le_bytes(f[0xD018..0xD01C].try_into().unwrap());
                        p.writes.iter().all(|&(a, b)| a >= 0xE000 && b <= end || a >= flag::SECTOR && b <= flag::END)
                    };
                    assert!(inside(&p, &stock.flash), "{name}, cut at {cut}: {:x?}", p.writes);
                    // another boot loader: never. Another table: a new stock
                    // version, as before, inside the FIRM it gives
                    let changed = |at: usize| {
                        let mut other = half.clone();
                        other.flash[at] ^= 0x10;
                        let (r, p) = job(&other, install(true), false, &dir, &stands);
                        (r, inside(&p, &other.flash), p.writes.len())
                    };
                    let (r, _, wrote) = changed(0x100);
                    assert!(r.as_ref().is_err_and(|e| e.starts_with("E301")) && wrote == 0, "{name}: {r:?}");
                    assert!(changed(0xD018).1, "{name}, cut at {cut}");
                    // another model picked, with the YP3-V's boot loader
                    if board == Board::Yp3V {
                        let c = Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board: true, model: Some(Board::Yp3S), pick: Some((Board::Yp3S, flag::How::Gui)), ask: None, lang: None };
                        let (r, p) = job(&half, c, false, &dir, &stands);
                        assert!(r.as_ref().is_err_and(|e| e.starts_with("E301")) && p.writes.is_empty(), "{r:?}");
                    }
                }
                assert_eq!(r, Ok(()), "{name}, cut at {cut}, FLASH ANYWAY after {anyway:?}");
                assert_eq!(flag::on(Kind::Yp3, &p.flash).map(|f| f.board), Some(board), "{name}, cut at {cut}");
                assert!(p.flash[..0x1FB000] == whole.1.flash[..0x1FB000], "{name}, cut at {cut}");
            }
            assert!(!anyway.is_empty(), "{name}: never unknown");
        }
    }

    /// WRONG MODEL? PICK ANOTHER writes no flag of a model that runs
    /// another Rockbox: not the YP3's on a YP3-T28M, nor the other way
    /// round. A player whose flash names none takes any, as before.
    #[test]
    fn no_flag_of_another_build() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("foreign-flag"));
        let set = |s: &str, b: Board, off: bool| {
            let s = all.iter().find(|x| x.name.starts_with(s)).unwrap();
            let (r, p) = job(s, Cmd::Flag(FlagAction::Set(b, flag::How::Gui)), off, &dir, &stands);
            let written = match flag::read(Kind::Yp3, flag::sector_of(Kind::Yp3, &p.flash)) {
                flag::Reading::Flag(f) => Some(f.board),
                _ => None,
            };
            assert_eq!(written.is_some(), !p.writes.is_empty());
            (r, written)
        };
        for (s, b) in [("YP3-T28M", Board::Yp3), ("YP3-T28M", Board::Yp3A), ("YP3-S", Board::Yp3T28m), ("YP3 ", Board::Yp3T28m)] {
            let (r, written) = set(s, b, false);
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E162")), "{s}, {b:?}: {r:?}");
            assert_eq!(written, None, "{s}, {b:?}");
            assert_eq!(set(s, b, true), (Ok(()), Some(b)), "{s}, {b:?}, no brakes");
        }
        // its table is one rockslop doesn't know: its device record tells it
        let mut t28m = all.iter().find(|x| x.name == "unknown build").unwrap().clone();
        lay(&mut t28m.flash, Kind::Yp3.geometry().unit.0 as usize, &store("T90008"));
        let (r, p) = job(&t28m, Cmd::Flag(FlagAction::Set(Board::Yp3, flag::How::Gui)), false, &dir, &stands);
        assert!(r.as_ref().is_err_and(|e| e.starts_with("E162")) && p.writes.is_empty(), "by its record: {r:?}");
        for (s, b) in [("YP3-T28M", Board::Yp3T28m), ("YP3-S", Board::Yp3A), ("YP3 ", Board::Yp3S), ("unknown build", Board::Yp3), ("unknown build", Board::Yp3T28m)] {
            assert_eq!(set(s, b, false), (Ok(()), Some(b)), "{s}, {b:?}");
        }
    }

    /// `run_by`, with someone there: the question about the model answered
    /// in turn, and each key asked for pressed (`keys`: what it puts on the
    /// ladder) or, not among them, said to be missing.
    fn run_asked(p: Player, cmd: Cmd, answers: Vec<ModelInput>, keys: &[(&'static str, u32)], brakes_off: bool, data: &Path, stands: &Rc<HashMap<String, String>>) -> (Result<(), String>, Player, Vec<ModelStep>, Vec<String>) {
        use std::sync::atomic::Ordering::Relaxed;
        let _jobs = super::super::job_lock();
        // (as a Hub does: the last job may have left one)
        KEY_INPUT.store(0, Relaxed);
        let (ladder, keys, idle) = (p.ladder.clone(), keys.to_vec(), p.ladder.load(Relaxed));
        let p = Rc::new(RefCell::new(p));
        BENCH.with(|b| *b.borrow_mut() = Some(Bench { players: vec![p.clone()], brakes_off, port: None, data: data.into(), stands: stands.clone() }));
        let (tx, rx) = std::sync::mpsc::channel();
        let there = std::thread::spawn(move || {
            // (`warned` ends with a triage's report)
            let (mut answers, mut asked, mut warned, mut last) = (answers.into_iter(), Vec::new(), Vec::new(), None);
            let mut report = Vec::new();
            for e in rx {
                match e {
                    Event::Model(Some(step)) => {
                        put_model_input(answers.next().unwrap_or(ModelInput::Leave));
                        asked.push(step);
                    }
                    Event::Log(Lvl::Warn, w) => warned.push(w),
                    Event::Keys(Some(KeyStep::Front)) => {
                        let touch = keys.iter().any(|x| x.0 == "TOUCH");
                        KEY_INPUT.store(if touch { KeyInput::Touch } else { KeyInput::Click } as u8, Relaxed);
                    }
                    Event::Triaged(r) => report.push(r.body),
                    Event::Keys(Some(KeyStep::Wait)) => KEY_INPUT.store(KeyInput::Start as u8, Relaxed),
                    Event::Keys(Some(KeyStep::Other(..))) => KEY_INPUT.store(KeyInput::NoMore as u8, Relaxed),
                    // (it is asked again each second)
                    Event::Keys(Some(KeyStep::Ask(k, _))) if last != Some(k) => {
                        last = Some(k);
                        assert!(k >= crate::device::KEYS_FRONT || !keys.iter().any(|x| x.0 == "TOUCH"), "a touch key asked for");
                        match keys.iter().find(|x| x.0 == KEY_ASK[k]) {
                            Some(x) => {
                                std::thread::sleep(std::time::Duration::from_millis(30));
                                ladder.store(x.1, Relaxed);
                                std::thread::sleep(std::time::Duration::from_millis(60));
                                ladder.store(idle, Relaxed);
                            }
                            None => KEY_INPUT.store(KeyInput::NotOnPlayer as u8, Relaxed),
                        }
                    }
                    _ => {}
                }
            }
            warned.extend(report);
            (asked, warned)
        });
        let r = Real::new().run(cmd, &Sink(tx));
        BENCH.with(|b| *b.borrow_mut() = None);
        {
            let (asked, warned) = there.join().unwrap();
            (r, Rc::try_unwrap(p).ok().expect("the session is closed").into_inner(), asked, warned)
        }
    }

    /// A stock version rockslop hasn't seen, on a boot loader it knows: an
    /// install like any other once its owner says which model it is, inside
    /// the player's own firmware partition and never past it. A touchscreen
    /// player, whose boot loader is the same, stops there. The model is
    /// never called a known build's: that sets the charge current.
    #[test]
    fn a_new_stock_version() {
        use flag::How;
        use ModelInput::{Other, Pick, Touch};
        let (all, stands) = shapes();
        let dir = scratch("new-version");
        let like = |n: &str| all.iter().find(|s| s.name.starts_with(n)).unwrap();
        let loader = |s: &Shape| hex(&sha256(&s.flash[..0xD000]));
        assert!(stands.contains_key(&loader(like("YP3 "))), "a loader the tables know");
        let stands = Rc::new(stands);
        let (package, _) = sized(like("YP3 "), "yp3,yp3-s,yp3-a,yp3-c", 0xE000, &dir);
        // the image's end, where a FIRM must reach
        let need = 0x142000;
        let new = |firm: (u32, u32), record: Option<&str>| {
            let mut s = sl6801("new version", 1000, b"HLKJ", 0xD000, 0xD000, firm);
            if let Some(t) = record {
                lay(&mut s.flash, 0x1FC000, &store(t));
            }
            s
        };
        let gui = |b: Board, any_board: bool| Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board, model: Some(b), pick: Some((b, How::Gui)), ask: Some(How::Gui), lang: None };
        let run = |s: &Shape, cmd: Cmd, answers: Vec<ModelInput>, off: bool| {
            let (r, p, asked, _) = run_asked(Player::new(s.kind, "5-1", s.flash.clone()), cmd, answers, &[], off, &dir, &stands);
            assert!(p.flash[..0xE000] == s.flash[..0xE000] && p.flash[0x1FC000..] == s.flash[0x1FC000..]);
            let f = flag::on(Kind::Yp3, &p.flash).map(|f| (f.board, f.how));
            assert!(f.is_none_or(|f| f.1 != How::Known), "{f:?}");
            (r, p, asked, f)
        };
        let refused = |r: (Result<(), String>, Player, Vec<ModelStep>, Option<(Board, How)>), code: &str| {
            assert!(r.0.as_ref().is_err_and(|e| e.starts_with(code)), "{code}: {:?}", r.0);
            assert!(r.1.writes.is_empty(), "{code}: it wrote");
        };
        let question = ModelStep::Ask { models: super::super::board::BUTTONS.to_vec(), failed: false, new: true };

        // a longer FIRM than any, and one that just holds the image; each
        // model picked goes in the flag
        for len in [0x1c0000, need] {
            for b in [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Yp3C] {
                let s = new((0xE000, len), None);
                let (r, p, asked, f) = run(&s, gui(Board::Yp3, false), vec![Pick(b)], false);
                assert_eq!((r, asked, f), (Ok(()), vec![question.clone()], Some((b, How::Gui))), "{len:x}");
                let end = 0xE000 + need as usize;
                assert!(p.flash[end..0x1FB000] == s.flash[end..0x1FB000], "nothing after the image");
            }
        }
        // one the image doesn't fit: never, whatever the switches
        for (any, off) in [(false, false), (true, false), (true, true)] {
            refused(run(&new((0xE000, need - 0x1000), None), gui(Board::Yp3, any), vec![Pick(Board::Yp3)], off), "E302");
        }
        // no FIRM at all: unknown, and never with the switches either
        let mut none = new((0xE000, 0x1b0000), None);
        lay(&mut none.flash, 0xD010, b"XXXX");
        refused(run(&none, gui(Board::Yp3, false), vec![], false), "E158");
        refused(run(&none, gui(Board::Yp3, true), vec![], false), "E302");
        refused(run(&none, gui(Board::Yp3, true), vec![], true), "E302");
        // a boot loader it doesn't know: as before, and the switch still
        // goes past it
        let other = sl6801("other loader", 3, b"HLKJ", 0xD000, 0xD000, (0xE000, 0x170000));
        refused(run(&other, gui(Board::Yp3, false), vec![], false), "E158");
        refused(run(&other, gui(Board::Yp3, true), vec![], false), "E301");
        assert_eq!(run(&other, gui(Board::Yp3, true), vec![Pick(Board::Yp3)], true).0, Ok(()));

        // a touchscreen, or none of these, or no answer
        let s = new((0xE000, 0x1b0000), None);
        refused(run(&s, gui(Board::Yp3, false), vec![Touch], false), "E164");
        refused(run(&s, gui(Board::Yp3, false), vec![Other], false), "E165");
        refused(run(&s, gui(Board::Yp3, true), vec![Touch], true), "E164");
        refused(run(&s, gui(Board::Yp3, false), vec![], false), "E166");
        // nobody to ask: a model named, or nothing
        let cli = |pick| Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board: false, model: None, pick, ask: None, lang: None };
        refused(run(&s, cli(None), vec![], false), "E166");
        assert_eq!(run(&s, cli(Some((Board::Yp3A, How::Cli))), vec![], false).3, Some((Board::Yp3A, How::Cli)));

        // the device record says which model: nothing to ask
        for (record, b) in [("T90026", Board::Yp3), ("T90209", Board::Yp3C)] {
            let (r, _, asked, f) = run(&new((0xE000, 0x1a0000), Some(record)), gui(b, false), vec![], false);
            assert_eq!((r, asked), (Ok(()), vec![]), "{record}");
            assert_eq!(f.map(|f| f.0), Some(b));
        }
        // the T28M's says T28M or T24M, whatever the length: neither gets this
        for len in [0x1c0000, 0x1c7488] {
            let s = new((0xE000, len), Some("T90008"));
            let id = there(&dir, &stands, || super::super::board::from_image(Kind::Yp3, &s.flash));
            assert_eq!(id.boards, [Board::Yp3T28m, Board::Yp3T24m]);
            assert_eq!(id.label(), "YP3-T28M or YP3-T24M");
            assert_eq!(id.why.contains("the length the YP3-T24M's has"), len == 0x1c7488);
            refused(run(&s, gui(Board::Yp3, false), vec![], false), "E164");
            refused(run(&s, gui(Board::Yp3, true), vec![], true), "E164");
        }
        // a listed T28M's stock is the T28M's
        let listed = there(&dir, &stands, || super::super::board::from_image(Kind::Yp3, &like("YP3-T28M").flash));
        assert_eq!(listed.boards, [Board::Yp3T28m]);
        // a T28M's package: its owner says which of the two; not sure stops
        let (touch, _) = sized(like("YP3 "), "yp3-t28m", 0xE000, &dir);
        let s = new((0xE000, 0x1c0000), Some("T90008"));
        let t28m = || Cmd::Flash { kind: Kind::Yp3, package: touch.clone(), any_board: false, model: None, pick: None, ask: Some(How::Gui), lang: None };
        assert_eq!(run(&s, t28m(), vec![Pick(Board::Yp3T28m)], false).3, Some((Board::Yp3T28m, How::Gui)));
        refused(run(&s, t28m(), vec![Pick(Board::Yp3T24m)], false), "E159");
        refused(run(&s, t28m(), vec![Other], false), "E165");
        // and a T24M's package, on its own length: the T24M, not the T28M
        let (small, _) = sized(like("YP3 "), "yp3-t24m", 0xE000, &dir);
        let t24m = || Cmd::Flash { kind: Kind::Yp3, package: small.clone(), any_board: false, model: None, pick: None, ask: Some(How::Gui), lang: None };
        let s24 = new((0xE000, 0x1c7488), Some("T90008"));
        assert_eq!(run(&s24, t24m(), vec![Pick(Board::Yp3T24m)], false).3, Some((Board::Yp3T24m, How::Gui)));
        refused(run(&s24, t24m(), vec![Pick(Board::Yp3T28m)], false), "E156");
        refused(run(like("YP3-T28M"), t24m(), vec![], false), "E156");
        // a YP3-T24MS, listed or a new version by its record or its signs, never
        // gets the YP3's, a T28M's or a T24M's
        let mut signs = new((0xE000, 0x1c0000), None);
        lay(&mut signs.flash, 0x60000, &[0x30e00u32, 0x31600, 0x31e00, 0x35600, 0x150cb].map(u32::to_le_bytes).concat());
        lay(&mut signs.flash, 0x60100, &key_table(&[0x150, 0x790, 0xd00, 0xf00, 0xff0]));
        lay(&mut signs.flash, 0x60200, &[&[0x02, 0x01, 0x01, 0x00, 0x01, 0x00, 0x02, 0x02][..], &300_000u32.to_le_bytes()].concat());
        for s in [like("YP3-T24MS"), &new((0xE000, 0x1c0000), Some("T90013")), &signs] {
            let id = there(&dir, &stands, || super::super::board::from_image(Kind::Yp3, &s.flash));
            assert_eq!(id.boards, [Board::Yp3T24ms], "{}", id.why);
            refused(run(s, t28m(), vec![], false), "E159");
            refused(run(s, t24m(), vec![], false), "E159");
            for off in [false, true] {
                refused(run(s, gui(Board::Yp3, off), vec![], off), "E159");
            }
        }
        // a device record of another model: not only a new version
        refused(run(&new((0xE000, 0x1b0000), Some("T90123")), gui(Board::Yp3, false), vec![], false), "E158");

        // the flag's place taken: by other data, or by a partition
        let mut s = new((0xE000, 0x1b0000), None);
        lay(&mut s.flash, 0x1FB100, b"something");
        refused(run(&s, gui(Board::Yp3, false), vec![Pick(Board::Yp3)], false), "E167");
        refused(run(&new((0xE000, 0x1ee000), None), gui(Board::Yp3, false), vec![Pick(Board::Yp3)], false), "E167");
    }

    /// A YP3-CPR (rockbox issues 69 and 70): its Right is a touch key, which
    /// nothing shows, so an ordinary install stops. Forced, it goes on as a
    /// YP3-S, its backup first, asks nothing and is reported to nobody; and
    /// its stock goes back. One with its table whose Right is seen is asked
    /// for its model, as any new version.
    #[test]
    fn a_yp3_cpr() {
        use flag::How::Gui;
        let (all, stands) = shapes();
        let dir = scratch("cpr");
        let (package, _) = sized(all.iter().find(|s| s.name.starts_with("YP3 ")).unwrap(), "yp3,yp3-s,yp3-a", 0xE000, &dir);
        let s = sl6801("YP3-CPR", 1000, b"HLKJ", 0xD000, 0xD000, (0xE000, 0x1b0d88));
        let mut stands = stands;
        stands.insert(hex(&sha256(&s.flash[0xD000..0xD01C])), "cd38cdb0f3828ac8990612d50340591b5bd63e72540ef1114721b328e9c4a8a1".into());
        let stands = Rc::new(stands);
        let go = |flash: &[u8], idle: u32, keys: &[(&'static str, u32)], any_board: bool, ask, answers, data: &Path| {
            let p = Player::new(Kind::Yp3, "5-1", flash.to_vec());
            p.ladder.store(idle, std::sync::atomic::Ordering::Relaxed);
            std::fs::create_dir_all(data).unwrap();
            let c = Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board, model: Some(Board::Yp3S), pick: Some((Board::Yp3S, Gui)), ask, lang: None };
            run_asked(p, c, answers, keys, false, data, &stands)
        };
        // not on the player, by its owner's word; or nobody to ask
        for ask in [Some(Gui), None] {
            let (r, p, asked, _) = go(&s.flash, 0xdaf, &[], false, ask, vec![], &dir.join("no"));
            let e = r.unwrap_err();
            assert!(e.starts_with("E309") && e.contains("TRIAGE IT") && e.contains("RETURN TO STOCK"), "{e}");
            assert!(p.writes.is_empty() && asked.is_empty());
        }
        assert!(there(&dir, &stands, || super::super::real::verdict(Kind::Yp3, &s.flash, &super::super::board::from_image(Kind::Yp3, &s.flash), None)).contains("E309"));
        // anyway
        let data = dir.join("anyway");
        let (r, p, asked, warned) = go(&s.flash, 0xdaf, &[], true, Some(Gui), vec![], &data);
        assert_eq!((r, asked), (Ok(()), vec![]));
        assert!(warned.iter().any(|w| w.contains("front keys won't work")), "{warned:?}");
        let f = flag::on(Kind::Yp3, &p.flash).unwrap();
        assert_eq!((f.board, f.how), (Board::Yp3S, Gui), "never a known build's: that sets the charge current");
        assert!(p.flash[..0xE000] == s.flash[..0xE000]);
        let kept = named_stock(&data);
        assert_eq!(kept.len(), 1);
        // the same again with Rockbox on it: its table still tells
        assert!(go(&p.flash, 0xdaf, &[], false, Some(Gui), vec![], &data).0.is_err_and(|e| e.starts_with("E309")));
        let back = Cmd::Restore { kind: Kind::Yp3, image: kept[0].clone(), force: false, unsummed: false };
        let (r, p) = run(Player::new(Kind::Yp3, "5-1", p.flash), back, false, &data, &stands);
        assert!(r == Ok(()) && p.flash == s.flash, "{r:?}");
        // its Right is seen: a YP3-S for all rockslop knows, and its owner says
        let (r, p, asked, _) = go(&s.flash, 0xff0, &[("RIGHT", 0x1c)], false, Some(Gui), vec![ModelInput::Pick(Board::Yp3S)], &dir.join("seen"));
        assert_eq!(r, Ok(()));
        assert!(matches!(asked[..], [ModelStep::Ask { new: true, .. }]), "{asked:?}");
        assert_eq!(flag::on(Kind::Yp3, &p.flash).map(|f| f.board), Some(Board::Yp3S));
    }

    /// The keys of a YP3-S or YP3-A against its pick, as pressed: at our
    /// players' levels, and at those of a YP3-A with a further load on its
    /// ladder (made-up flash; its table is one rockslop hasn't seen).
    #[test]
    fn the_keys_against_the_pick() {
        use flag::How::{Gui, Tested};
        use Board::{Yp3, Yp3A, Yp3S};
        use ModelInput::{Pick, Yes};
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("keys-pick"));
        let (package, _) = sized(all.iter().find(|s| s.name.starts_with("YP3 ")).unwrap(), "yp3,yp3-s,yp3-a", 0xE000, &dir);
        let s = sl6801("new version", 1000, b"HLKJ", 0xD000, 0xD000, (0xE000, 0x1a0000));
        // an install with `b` picked, `had` on the player: the flag after
        // it, and what was asked
        let run = |idle: u32, keys: &[(&'static str, u32)], had: Option<Board>, b: Board, answers: Vec<ModelInput>| {
            let mut flash = s.flash.clone();
            if let Some(board) = had {
                lay(&mut flash, 0x1FB000, &flag::Flag { board, how: Gui, firm: 0x1a0000 }.encode());
            }
            let p = Player::new(Kind::Yp3, "5-1", flash);
            p.ladder.store(idle, std::sync::atomic::Ordering::Relaxed);
            let cmd = Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board: false, model: Some(b), pick: Some((b, Gui)), ask: Some(Gui), lang: None };
            let (r, p, asked, _) = run_asked(p, cmd, answers, keys, false, &dir, &stands);
            assert_eq!(r, Ok(()));
            let f = flag::on(Kind::Yp3, &p.flash).unwrap();
            ((f.board, f.how), asked.into_iter().filter(|a| !matches!(a, ModelStep::Ask { .. })).collect::<Vec<_>>())
        };
        let low = [("RIGHT", 0x000), ("LEFT", 0x382), ("UP", 0x7bb), ("DOWN", 0xa45)];
        let ours_a = [("RIGHT", 0x001), ("LEFT", 0x3a3), ("UP", 0x800), ("DOWN", 0xaa2)];
        // (its Up and Down are never asked for)
        let ours_s = [("RIGHT", 0x446), ("LEFT", 0x01c), ("UP", 0xfff), ("DOWN", 0xfff)];
        for (idle, keys, is, not) in [(0xd87, low, Yp3A, Yp3S), (0xff4, ours_a, Yp3A, Yp3S), (0xff0, ours_s, Yp3S, Yp3A)] {
            assert_eq!(run(idle, &keys, None, is, vec![Pick(is)]), ((is, Gui), vec![]));
            assert_eq!(run(idle, &keys, None, not, vec![Pick(not), Yes]), ((is, Tested), vec![ModelStep::Looks { like: is, pick: Some(not), leave: false }]));
            assert_eq!(run(idle, &keys, None, not, vec![Pick(not), Pick(not)]), ((not, Gui), vec![ModelStep::Looks { like: is, pick: Some(not), leave: false }]));
            // the second install of an owner whose keys were wrong
            let differs = ModelStep::Differs { had: not, pick: is };
            assert_eq!(run(idle, &keys, Some(not), is, vec![Pick(is)]), ((is, Gui), vec![differs.clone()]));
            assert_eq!(run(idle, &keys, Some(not), is, vec![Pick(not)]), ((not, Gui), vec![differs]));
        }
        // Left pressed for Right on a YP3-S, no key, neither's level: the
        // pick stands
        for keys in [&[("RIGHT", 0x01c), ("LEFT", 0x446)][..], &[], &[("RIGHT", 0x752)]] {
            assert_eq!(run(0xff0, keys, None, Yp3S, vec![Pick(Yp3S)]), ((Yp3S, Gui), vec![]), "{keys:?}");
        }
        // PICK ANOTHER alone: the same check
        let other = |b: Board, answers: Vec<ModelInput>| {
            let mut flash = s.flash.clone();
            lay(&mut flash, 0x1FB000, &flag::Flag { board: Yp3, how: Gui, firm: 0x1a0000 }.encode());
            let (r, p, asked, _) = run_asked(Player::new(Kind::Yp3, "5-1", flash), Cmd::Flag(FlagAction::Set(b, Gui)), answers, &ours_s, false, &dir, &stands);
            assert_eq!(r, Ok(()));
            let f = flag::on(Kind::Yp3, &p.flash).unwrap();
            ((f.board, f.how), asked)
        };
        assert_eq!(other(Yp3S, vec![]), ((Yp3S, Gui), vec![]));
        assert_eq!(other(Yp3A, vec![Yes]), ((Yp3S, Tested), vec![ModelStep::Looks { like: Yp3S, pick: Some(Yp3A), leave: false }]));
        assert_eq!(other(Yp3A, vec![Pick(Yp3A)]), ((Yp3A, Gui), vec![ModelStep::Looks { like: Yp3S, pick: Some(Yp3A), leave: false }]));
        // triage: its keys against the flag it has
        for (board, wrong) in [(Yp3A, true), (Yp3S, false)] {
            let mut flash = s.flash.clone();
            lay(&mut flash, 0x1FB000, &flag::Flag { board, how: Gui, firm: 0x1a0000 }.encode());
            let usb = crate::triage::in_download_mode(Kind::Yp3);
            let (r, p, _, warned) = run_asked(Player::new(Kind::Yp3, "5-1", flash.clone()), Cmd::Triage { usb, answers: Vec::new() }, vec![], &ours_s, false, &dir, &stands);
            assert_eq!(r, Ok(()));
            assert!(p.flash == flash);
            assert_eq!(warned.iter().any(|w| w.contains("set to the YP3-A, but the keys are a YP3-S's: rockslop-cli board-flag set yp3-s")), wrong, "{warned:?}");
        }
        // touch keys on the front: not asked for, looked for on their bus
        // (where no chip answers here), and nothing on the player changes
        let mut keys = ours_s.to_vec();
        keys.push(("TOUCH", 0));
        for known in [true, false] {
            let mut flash = s.flash.clone();
            flash[0x100] ^= !known as u8;
            let usb = crate::triage::in_download_mode(Kind::Yp3);
            let (r, p, _, mut said) = run_asked(Player::new(Kind::Yp3, "5-1", flash.clone()), Cmd::Triage { usb, answers: Vec::new() }, vec![], &keys, false, &dir, &stands);
            assert_eq!(r, Ok(()));
            let body = said.pop().unwrap();
            assert!(p.flash == flash && p.writes.is_empty());
            assert!(body.contains("touch keys, by the owner's word: up, down, left, right, centre"), "{body}");
            assert!(!body.contains("as the YP3-S's\n") || !body.contains("KEY LEVELS: at rest 0xff0, as"), "{body}");
            assert_eq!(body.contains("TOUCH KEYS: no answer at I2C 0x2C"), known, "{body}");
            assert_eq!(p.words.contains_key(&0x4008_9004), known, "another loader's board: its pins are left alone");
            // (the ladder's ADC has a clock gate in the same words)
            let was = |a: u32| p.words.get(&a).copied().unwrap_or(0) & !(1 << 20);
            assert_eq!([0x4008_1044, 0x4008_1054, 0x4008_106c, 0x4008_0078, 0x4008_0068, 0x4008_00c0].map(was), [0; 6], "as found");
        }
        // a YP3 is not checked
        assert_eq!(run(0xe80, &[], None, Yp3, vec![Pick(Yp3)]), ((Yp3, Gui), vec![]));
    }

    /// Triage's look at the card detect pads: each board's own is low with a
    /// card in; no pad becomes an output on the way, and every register is
    /// as it was after it. A pad in use stays as it is.
    #[test]
    fn the_card_detect_pads() {
        use crate::device::{sl6801_triage as t, yp3::Yp3};
        let dir = scratch("card-detect");
        let set = |w: &mut HashMap<u32, u32>, at: u32, (b, n): (u32, u32), bits: u32, v: u32| {
            let per = 32 / bits;
            let word = w.entry(0x4008_1000 + 0x40 * b + at + 4 * (n / per)).or_insert(0);
            *word = *word & !(((1 << bits) - 1) << (bits * (n % per))) | v << (bits * (n % per));
        };
        let (s, a) = ((1, 6), (3, 12));
        // (what the pads are when found: function, direction)
        let look = |low: &[(u32, u32)], found: [(u32, u32); 2], keys: bool| {
            let mut p = Player::new(Kind::Yp3, "5-1", vec![0xff; 0x200000]);
            // all else in use, with odd settings that have to come through
            for b in 0..4 {
                for i in 0..4 {
                    p.words.insert(0x4008_1000 + 0x40 * b + 4 * i, 0xffff_ffff);
                    p.words.insert(0x4008_1014 + 0x40 * b + 4 * i, 0x9249_2492 ^ b << i);
                    p.words.insert(0x4008_1024 + 0x40 * b + 4 * i, 0x6db6_db6d ^ i << b);
                }
            }
            for (pad, (mux, out)) in [s, a].into_iter().zip(found) {
                set(&mut p.words, 0, pad, 4, mux);
                set(&mut p.words, 0x14, pad, 2, out);
            }
            p.low = low.to_vec();
            let was = p.words.clone();
            let p = Rc::new(RefCell::new(p));
            BENCH.with(|b| *b.borrow_mut() = Some(Bench { players: vec![p.clone()], brakes_off: false, port: None, data: dir.to_path_buf(), stands: Rc::new(HashMap::new()) }));
            let mut y = Yp3::open().unwrap();
            let r = if keys {
                // the key capture's own pad, the same way
                let q = t::pulls(&mut y).unwrap();
                t::sample(&mut y, std::time::Instant::now(), false, &q).unwrap();
                t::pulls_back(&mut y, &q).unwrap();
                None
            } else {
                t::card_detect(&mut y).unwrap()
            };
            drop(y);
            BENCH.with(|b| *b.borrow_mut() = None);
            let p = p.borrow();
            assert!(p.words == was, "every register as it was");
            assert!(p.driven.is_empty() && p.writes.is_empty(), "driven: {:?}", p.driven);
            r
        };
        for out in 0..4 {
            let off = [(0xf, out); 2];
            assert_eq!(look(&[s], off, false), Some((true, false)), "a YP3-S or YP3-A2 with a card in");
            assert_eq!(look(&[a], off, false), Some((false, true)), "a YP3-A with a card in");
            assert_eq!(look(&[], off, false), Some((false, false)), "no card");
            look(&[], off, true);
        }
        assert_eq!(look(&[s], [(0, 0), (0xf, 0)], false), Some((true, false)), "an input already");
        assert_eq!(look(&[s], [(0, 1), (0xf, 0)], false), None, "an output now");
        assert_eq!(look(&[s], [(3, 0), (0xf, 0)], false), None, "another function");
    }

    /// Other data where the flag goes (rockslop issue 9) is in the backup
    /// folder before a flag alone is written over it; if it can't be kept,
    /// nothing is written.
    #[test]
    fn the_flag_sectors_other_data_is_kept() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("flag-sector"));
        let set = |s: &Shape, data: &Path| job(s, Cmd::Flag(FlagAction::Set(Board::Yp3S, flag::How::Gui)), false, data, &stands);
        let kept = |data: &Path| -> Vec<Vec<u8>> {
            let of = |e: std::fs::DirEntry| e.path().extension().is_some_and(|x| x == "bin").then(|| std::fs::read(e.path()).unwrap());
            std::fs::read_dir(data.join("backups")).map(|d| d.filter_map(|e| of(e.unwrap())).collect()).unwrap_or_default()
        };
        let mut s = all.iter().find(|s| s.name.starts_with("YP3-S")).unwrap().clone();
        // an empty sector: nothing to keep
        let (r, p) = set(&s, &dir.join("empty"));
        assert_eq!((r, p.writes.is_empty(), kept(&dir.join("empty")).len()), (Ok(()), false, 0));
        let other = noise(900, 0x1000);
        lay(&mut s.flash, flag::SECTOR as usize, &other);
        let (r, p) = set(&s, &dir.join("other"));
        assert_eq!((r, p.writes.is_empty()), (Ok(()), false));
        assert_eq!(kept(&dir.join("other")), [other]);
        // no folder to keep it in
        std::fs::write(dir.join("a file"), b"").unwrap();
        let (r, p) = set(&s, &dir.join("a file"));
        assert!(r.as_ref().is_err_and(|e| e.starts_with("E410")), "{r:?}");
        assert!(p.writes.is_empty());
    }

    /// The language slot goes on behind a whole image, on every SL6801 player:
    /// over stock and over Rockbox, and where the install is cut short, its
    /// sectors are touched only once all of ours are there. A package with a
    /// slot and no image writes nothing. Where stock's own partition reaches
    /// into the slot (the YP3-T24MS, F-0350) it stays as it is; and only the
    /// whole backup brings stock back.
    #[test]
    fn the_language_only_behind_our_image() {
        use crate::langslot::tests::lng;
        let (mut all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("slot-last"));
        let long = sl6801("stock reaching into the slot", 1000, b"HLKJ", 0xD000, 0xD000, (0xE000, 0x1d_e1d8));
        all.retain(|s| s.kind == Kind::Yp3 && s.name.contains("(table row"));
        assert!(all.len() > 20, "{}", all.len());
        all.push(long);
        let lang = lng(0, &[(0, "Ja")], 1);
        let slot = 0x1E_3000..0x1F_3000;
        for s in &all {
            let mp230 = s.name.starts_with("YP3-A3");
            let (at, layout, entry) = if mp230 { (0x12000u32, "format=4\nlayout=0x11000\n", 0x80_4c40) } else { (0xE000, "format=2\n", 0x80_4c00) };
            let mut image = noise(502, 0x6000);
            words(&mut image, 0, &[0x30, 0]);
            words(&mut image, 0x10, &[entry, entry + 1]);
            lay(&mut image, 0x40, b"Rockbox");
            let ids = Board::of(Kind::Yp3).map(|b| b.id()).collect::<Vec<_>>().join(",");
            let m = format!("{layout}target=yp3\nboards={}\nversion=bench\nlang_ids=0x1\nlang_slot=0x1e3000,0x10000,0xde3000\n", if mp230 { "yp3-mp230" } else { &ids });
            let (whole, bare) = (dir.join("whole.tar.xz"), dir.join("bare.tar.xz"));
            let seg = format!("flash/0x{at:08x}.bin");
            let card = ("card/.rockbox/langs/deutsch.lng", &lang[..]);
            std::fs::write(&whole, package_of(&m, &[(&seg, &image), card])).unwrap();
            std::fs::write(&bare, package_of(&m, &[card])).unwrap();
            let data = dir.join("data");
            // (a stock version nobody has seen: the user says which model)
            let pick = s.name.starts_with("stock reaching").then_some(Board::Yp3S);
            let install = |p: &Path| Cmd::Flash { kind: Kind::Yp3, package: p.into(), any_board: true, model: pick, pick: pick.map(|b| (b, flag::How::Cli)), ask: None, lang: Some("deutsch".into()) };
            for brakes_off in [false, true] {
                let (r, p) = job(s, install(&bare), brakes_off, &data, &stands);
                assert!(r.is_err() && p.writes.is_empty() && p.flash == s.flash, "{}: {r:?}", s.name);
            }
            let end = at as usize + image.len();
            let ours = |f: &[u8]| f[at as usize..end] == image[..];
            let (r, p) = job(s, install(&whole), false, &data, &stands);
            assert!(ours(&p.flash), "{}: {r:?}", s.name);
            let first = p.writes.iter().position(|w| slot.contains(&w.0));
            if s.name.starts_with("stock reaching") {
                assert!(first.is_none() && p.flash[0x1E_3000..0x1F_3000] == s.flash[0x1E_3000..0x1F_3000]);
                continue;
            }
            let first = first.unwrap_or_else(|| panic!("{}: no language", s.name));
            assert!(p.writes[first..].iter().all(|w| w.0 >= slot.start), "{}: {:x?}", s.name, p.writes);
            // cut around its first write: the slot is stock's, or ours is all there
            for cut in [1, first - 1, first, first + 1, p.writes.len() - 1] {
                let (_, q) = job_cut(s, install(&whole), Some(cut), &data, &stands);
                assert!(ours(&q.flash) || q.flash[0x1E_3000..0x1F_3000] == s.flash[0x1E_3000..0x1F_3000], "{}: cut at {cut}", s.name);
            }
            // back to stock takes the slot with it
            let image = dir.join("stock.bin");
            std::fs::write(&image, &s.flash).unwrap();
            let c = Cmd::Restore { kind: Kind::Yp3, image, force: false, unsummed: true };
            let (r, q) = run(Player::new(Kind::Yp3, "5-1", p.flash), c, false, &data, &stands);
            assert!(r.is_ok() && q.flash == s.flash, "{}: {r:?}", s.name);
        }
    }

    /// An update keeps the player's language, built anew for the release's
    /// own string ids (a slot of another build's shows English), and the
    /// probe tells the GUI which it is.
    #[test]
    fn an_update_keeps_the_language() {
        use crate::langslot::{self, tests::lng};
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("lang"));
        let yp3 = all.iter().find(|s| s.name.starts_with("YP3 ")).unwrap();
        let mut image = noise(500, 0x5000);
        words(&mut image, 0, &[0x0100_1000, 0x1000_1001]);
        lay(&mut image, 0x2000, b"Rockbox built from noise\0\0\0\0\0\0\0\0");
        let release = |ids: u32, langs: &[(&str, &str)], strings: &[(u16, &str)]| {
            let mut m = format!("format=2\ntarget=yp3\nboards=yp3,yp3-s,yp3-a,yp3-v\nversion=bench\nlang_ids={ids:#x}\nlang_slot=0x1e3000,0x10000,0xde3000\n");
            for (a, b) in [(0, 0xD000), (0xD000, 0xD018)] {
                m += &format!("expect={a:#x} {:#x} {}\n", b - a, hex(&sha256(&yp3.flash[a..b])));
            }
            let lngs: Vec<(String, Vec<u8>)> = langs
                .iter()
                .map(|(file, yes)| {
                    let own: Vec<(u16, &str)> = std::iter::once((0, *yes)).chain(strings.iter().copied()).collect();
                    (format!("card/.rockbox/langs/{file}.lng"), lng(0, &own, own.len() as u16))
                })
                .collect();
            let mut files: Vec<(&str, &[u8])> = vec![("flash/0x0000e000.bin", &image)];
            files.extend(lngs.iter().map(|(n, d)| (n.as_str(), &d[..])));
            let p = dir.join(format!("{ids:x}.tar.xz"));
            std::fs::write(&p, package_of(&m, &files)).unwrap();
            p
        };
        let old = release(0x1b99_63b4, &[("deutsch", "Ja"), ("english", "Yes"), ("svenska", "Ja")], &[]);
        let new = release(0x1d6d_db2e, &[("deutsch", "Ja"), ("english", "Yes")], &[(1, "Neu")]);
        let held = |p: &Player| p.flash[0x1E_3000..0x1F_3000].to_vec();
        let made = |package: &Path, name: &str| {
            let pkg = crate::pkg::Package::open(package).unwrap();
            langslot::image(&pkg, name, pkg.lang_slot().unwrap().unwrap()).unwrap()
        };
        let install = |s: &Shape, package: &Path, lang: Option<&str>| {
            let cmd = Cmd::Flash { kind: Kind::Yp3, package: package.into(), any_board: false, model: None, pick: None, ask: None, lang: lang.map(String::from) };
            // (the card step has no card here: the flash is what counts)
            let (r, p) = job(s, cmd, false, &dir, &stands);
            assert_eq!(r, Err("no card on the bench".into()), "never a real player's disk");
            // back in download mode, the next time
            let p = Rc::new(RefCell::new(Player::new(s.kind, "5-1", p.flash)));
            let bench = Bench { players: vec![p.clone()], brakes_off: false, port: None, data: dir.to_path_buf(), stands: stands.clone() };
            BENCH.with(|b| *b.borrow_mut() = Some(bench));
            let (tx, rx) = std::sync::mpsc::channel();
            let probed = Real::new().run(Cmd::Probe(Kind::Yp3), &Sink(tx));
            BENCH.with(|b| *b.borrow_mut() = None);
            probed.unwrap();
            let said = rx.try_iter().filter_map(|e| if let crate::device::Event::Lang(l) = e { Some(l) } else { None }).last().unwrap();
            (r, Rc::try_unwrap(p).ok().unwrap().into_inner(), said)
        };
        let (r, p, said) = install(yp3, &old, Some("deutsch"));
        assert!(held(&p) == made(&old, "deutsch"), "{r:?}");
        assert_eq!(said.as_deref(), Some("deutsch"));
        let was = Shape { flash: p.flash, ..yp3.clone() };
        let (r, p, said) = install(&was, &new, None);
        assert!(held(&p) == made(&new, "deutsch"), "{r:?}");
        assert!(held(&p) != made(&old, "deutsch"));
        assert_eq!(said.as_deref(), Some("deutsch"));
        // a language the new release lacks, and English asked for
        let (_, p, _) = install(yp3, &old, Some("svenska"));
        let (r, p, said) = install(&Shape { flash: p.flash, ..yp3.clone() }, &new, None);
        assert!(held(&p).iter().all(|&b| b == 0xff), "{r:?}");
        assert_eq!(said, None);
        let (r, p, _) = install(&was, &new, Some("english"));
        assert!(held(&p).iter().all(|&b| b == 0xff), "{r:?}");
    }

    /// The same with two real packages, before a release whose string ids
    /// change: every language of the old one, on a player's own stock,
    /// updated as the CLI does it and as the GUI does (rockslop itself in
    /// another language).
    /// `ROCKSLOP_UPDATE=STOCK.bin,OLD.tar.xz,NEW.tar.xz cargo test --release --lib real_packages -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_packages_keep_the_language() {
        use crate::{device::Event, langslot, pkg::Package};
        let var = std::env::var("ROCKSLOP_UPDATE").expect("ROCKSLOP_UPDATE=STOCK.bin,OLD.tar.xz,NEW.tar.xz");
        let [stock, old, new] = var.split(',').map(PathBuf::from).collect::<Vec<_>>().try_into().unwrap();
        let (stands, dir) = (Rc::new(HashMap::new()), scratch("update"));
        let shape = |flash: Vec<u8>| Shape { flash, ..shapes().0.into_iter().find(|s| s.name.starts_with("YP3 ")).unwrap() };
        let install = |flash: Vec<u8>, package: &Path, lang: Option<String>| {
            let cmd = Cmd::Flash { kind: Kind::Yp3, package: package.into(), any_board: false, model: None, pick: None, ask: None, lang };
            let (r, p) = job(&shape(flash), cmd, false, &dir, &stands);
            assert_eq!(r, Err("no card on the bench".into()), "the flash is in, and the card step is all that is left");
            p.flash
        };
        let had = |flash: Vec<u8>| {
            let p = Rc::new(RefCell::new(Player::new(Kind::Yp3, "5-1", flash)));
            let bench = Bench { players: vec![p], brakes_off: false, port: None, data: dir.to_path_buf(), stands: stands.clone() };
            BENCH.with(|b| *b.borrow_mut() = Some(bench));
            let (tx, rx) = std::sync::mpsc::channel();
            let r = Real::new().run(Cmd::Probe(Kind::Yp3), &Sink(tx));
            BENCH.with(|b| *b.borrow_mut() = None);
            r.unwrap();
            rx.try_iter().filter_map(|e| if let Event::Lang(l) = e { Some(l) } else { None }).last().unwrap()
        };
        let (po, pn) = (Package::open(&old).unwrap(), Package::open(&new).unwrap());
        let (so, sn) = (po.lang_slot().unwrap().unwrap(), pn.lang_slot().unwrap().unwrap());
        let slot = |f: &[u8]| f[sn.offset as usize..(sn.offset + sn.size) as usize].to_vec();
        let base = install(std::fs::read(&stock).unwrap(), &old, None);
        let langs = po.languages();
        for l in &langs {
            // the old release with this language, as its install leaves it
            let mut flash = base.clone();
            let was = langslot::image(&po, l, so).unwrap();
            flash[so.offset as usize..][..was.len()].copy_from_slice(&was);
            let want = langslot::image(&pn, l, sn).unwrap();
            let english = l == langslot::ENGLISH;
            let own = had(flash.clone());
            assert_eq!(own.as_ref(), Some(l).filter(|_| !english));
            assert!(slot(&install(flash.clone(), &new, None)) == want, "{l}: the CLI");
            let ui = if l == "deutsch" { "francais" } else { "deutsch" };
            let shown = langslot::choose(&pn.languages(), None, own.as_deref(), Some(ui));
            assert_eq!(shown.as_ref(), Some(if english { "deutsch" } else { l.as_str() }).map(String::from).as_ref());
            let after = slot(&install(flash, &new, langslot::ask(shown, false, own.as_deref())));
            assert!(english || after == want, "{l}: the GUI");
            assert!(english || after[8..12] == sn.ids.to_le_bytes());
        }
        println!("{} languages, {:#x} -> {:#x}, by the CLI and the GUI", langs.len(), so.ids, sn.ids);
    }

    /// Real packages one after the other on a real stock image: the model
    /// flag the first install leaves is there after each, and says STOCK's
    /// model; then back to stock. `ROCKSLOP_MODEL=STOCK.bin,PACKAGE.tar.xz,... cargo test --release
    /// --lib real_packages_keep_the_model -- --ignored --nocapture`
    /// `ROCKSLOP_MODEL_OUT=FILE` keeps the flash at the end, for an emulator.
    #[test]
    #[ignore]
    fn real_packages_keep_the_model() {
        use super::super::backup;
        let var = std::env::var("ROCKSLOP_MODEL").expect("ROCKSLOP_MODEL=STOCK.bin,PACKAGE.tar.xz,...");
        let mut files = var.split(',').map(PathBuf::from);
        let stock = files.next().unwrap();
        let known = backup::check_image(Kind::Yp3, &stock).unwrap().known.expect("a stock image rockslop knows");
        let (stands, dir) = (Rc::new(HashMap::new()), scratch("model"));
        let mut s = Shape { flash: std::fs::read(&stock).unwrap(), ..shapes().0.into_iter().find(|s| s.name.starts_with("YP3 ")).unwrap() };
        println!("{} ({}), flag before: {:?}", known.0.name(), known.1, flag::on(Kind::Yp3, &s.flash).map(|f| f.board.name()));
        for package in files {
            let (r, p) = job(&s, flash(Kind::Yp3, package.clone(), false), false, &dir, &stands);
            // (a package without card files is done with the flash)
            assert!(r.is_ok() || r == Err("no card on the bench".into()), "the flash is in, and the card step is all that is left: {r:?}");
            let f = flag::on(Kind::Yp3, &p.flash).expect("a flag that holds");
            println!("{}: flag {} ({:?}, FIRM {:#x})", package.display(), f.board.name(), f.how, f.firm);
            assert_eq!((f.board, f.how), (known.0, flag::How::Known));
            s.flash = p.flash;
        }
        if let Some(out) = std::env::var_os("ROCKSLOP_MODEL_OUT") {
            std::fs::write(out, &s.flash).unwrap();
        }
        // and the way back, from the backup the first install made itself
        let own = named_stock(&dir).remove(0);
        let (r, p) = job(&s, Cmd::Restore { kind: Kind::Yp3, image: own, force: false, unsummed: false }, false, &dir, &stands);
        assert!(r.is_ok(), "{r:?}");
        assert!(p.flash == std::fs::read(&stock).unwrap(), "every byte is the stock's again");
        println!("back to stock: every byte as it was");
    }

    /// A real TS17 or TS28 package on that player's own stock image: the
    /// install, the same again as an update, and back to stock.
    /// `ROCKSLOP_LARK=STOCK.bin,PACKAGE.tar.xz`
    #[test]
    #[ignore]
    fn a_real_lark_package_there_and_back() {
        let var = std::env::var("ROCKSLOP_LARK").expect("ROCKSLOP_LARK=STOCK.bin,PACKAGE.tar.xz");
        let (stock, package) = var.split_once(',').unwrap();
        let (was, stands, dir) = (std::fs::read(stock).unwrap(), Rc::new(HashMap::new()), scratch("lark"));
        let images = crate::pkg::Package::open(Path::new(package)).unwrap().read_flash().unwrap();
        let mut now = was.clone();
        for step in ["install", "update"] {
            let (r, p) = run(Player::new(Kind::Ts17, "5-1", now), flash(Kind::Ts17, package.into(), false), false, &dir, &stands);
            assert!(r.is_ok() || r == Err("no card on the bench".into()), "{step}: {r:?}");
            let changed: Vec<usize> = (0..was.len() / 0x1000).filter(|i| was[i * 0x1000..][..0x1000] != p.flash[i * 0x1000..][..0x1000]).collect();
            println!("{step}: {} writes, sectors changed from stock: {} ({:#x}..{:#x})", p.writes.len(), changed.len(), changed[0] * 0x1000, (changed[changed.len() - 1] + 1) * 0x1000);
            let end = images.iter().map(|(s, d)| s.offset as usize + d.len()).max().unwrap();
            // rockslop's stub, then the package's image, and nothing else
            assert_eq!((changed[0] * 0x1000, images[0].0.offset), (ts17::SYS as usize, ts17::APP), "{step}");
            assert!(changed.last().unwrap() * 0x1000 < end, "{step}: past the package's image");
            now = p.flash;
        }
        let c = Cmd::Restore { kind: Kind::Ts17, image: stock.into(), force: false, unsummed: true };
        let (r, p) = run(Player::new(Kind::Ts17, "5-1", now), c, false, &dir, &stands);
        assert!(r == Ok(()) && p.flash == was, "{r:?}");
        println!("back to stock, every byte");
    }

    /// The YP3-A2 looks like a YP3-A, and only its flash or its keys tell:
    /// its stock is known whatever was picked; without a package for it
    /// there's no Rockbox yet; with one, the flag says YP3-A2, and its stock
    /// goes back. With its stock gone the keys tell it from a YP3-A.
    #[test]
    fn a_yp3_a2_is_no_yp3_a() {
        use Board::{Yp3A, Yp3A2, Yp3S};
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("a2"));
        let a2 = all.iter().find(|s| s.name.starts_with("YP3-A2")).unwrap();
        let of = |name: &str, ids: &str| {
            let d = dir.join(name);
            std::fs::create_dir_all(&d).unwrap();
            packages_for(Kind::Yp3, &all, &d, ids).remove(0).1
        };
        let (without, with) = (of("without", "yp3,yp3-s,yp3-a"), of("with", "yp3,yp3-s,yp3-a,yp3-a2"));
        let (a2s, as_) = ([("RIGHT", 0x053), ("LEFT", 0x3fa), ("UP", 0xa17), ("DOWN", 0xbeb)], [("RIGHT", 0x001), ("LEFT", 0x3a3), ("UP", 0x800), ("DOWN", 0xaa2)]);
        let go = |flash: &[u8], package: &PathBuf, pick, keys: &[(&'static str, u32)], answers: Vec<ModelInput>, data: &str| {
            let c = Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board: false, model: Some(pick), pick: Some((pick, How::Gui)), ask: Some(How::Gui), lang: None };
            run_asked(Player::new(Kind::Yp3, "5-1", flash.to_vec()), c, answers, keys, false, &dir.join(data), &stands)
        };
        let flag = |p: &Player| flag::on(Kind::Yp3, &p.flash).map(|f| (f.board, f.how));
        for pick in [Yp3A, Yp3S, Board::Yp3, Yp3A2] {
            let (r, p, ..) = go(&a2.flash, &without, pick, &[], vec![], "stock");
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E159") && e.contains("/65")) && p.writes.is_empty(), "{pick:?}: {r:?}");
        }
        let (r, p, asked, _) = go(&a2.flash, &with, Yp3A2, &[], vec![], "stock");
        assert_eq!((r, flag(&p), asked.len()), (Ok(()), Some((Yp3A2, How::Known)), 0));
        // an older rockslop's flag on it, and a pick: still a YP3-A2
        let mut old = p.flash.clone();
        old[0x1FB000..0x1FC000].fill(0xff);
        let firm = flag::firm_len(flag::table_of(Kind::Yp3, &old)).unwrap();
        lay(&mut old, 0x1FB000, &flag::Flag { board: Yp3A, how: How::Gui, firm }.encode());
        assert_eq!(flag::on(Kind::Yp3, &old).map(|f| f.board), Some(Yp3A));
        let (r, q, asked, _) = go(&old, &with, Yp3A, &[], vec![], "old");
        assert!(r == Ok(()) && flag(&q).map(|f| f.0) == Some(Yp3A2) && asked.is_empty(), "{r:?} {:?}", flag(&q));
        let c = Cmd::Restore { kind: Kind::Yp3, image: named_stock(&dir.join("stock")).remove(0), force: false, unsummed: false };
        let (r, back) = run(Player::new(Kind::Yp3, "5-1", p.flash.clone()), c, false, &dir.join("stock"), &stands);
        assert!(r == Ok(()) && back.flash == a2.flash, "{r:?}");
        // a table rockslop doesn't know, with no word on the model
        let mut new = a2.flash.clone();
        words(&mut new, 0xD018, &[0x1c0000]);
        lay(&mut new, 0x20000, b"another build");
        for (keys, is) in [(&a2s, Yp3A2), (&as_, Yp3A)] {
            let test = || vec![ModelInput::Pick(Yp3A), ModelInput::Yes];
            let (r, p, asked, _) = go(&new, &with, Yp3A, keys, test(), "new");
            assert!(r == Ok(()) && flag(&p).map(|f| f.0) == Some(is), "{is:?}: {r:?} {:?}", flag(&p));
            assert!(asked.iter().all(|q| !matches!(q, ModelStep::Ask { models, .. } if models.contains(&Yp3A2))));
            // and no Rockbox yet without a package for it, tested or picked
            for first in [ModelInput::Pick(Yp3A), ModelInput::Test] {
                let (r, p, ..) = go(&new, &without, Yp3A, keys, vec![first, ModelInput::Yes], "new2");
                let no = r.as_ref().is_err_and(|e| e.starts_with("E159")) && p.writes.is_empty();
                assert!(if is == Yp3A2 { no } else { r == Ok(()) && flag(&p).map(|f| f.0) == Some(Yp3A) }, "{is:?} {first:?}: {r:?}");
            }
        }
        // its stock's set-up in another build: known by that, if all of it is
        let pads = [0x30e00u32, 0x31600, 0x31e00, 0x15080, 0x35600, 0x120cb];
        lay(&mut new, 0x60000, &pads.map(u32::to_le_bytes).concat());
        let (r, p, ..) = go(&new, &with, Yp3A, &as_, vec![ModelInput::Pick(Yp3A)], "pads");
        assert!(r.is_err_and(|e| e.starts_with("E158")) && p.writes.is_empty(), "the pin alone: another board");
        lay(&mut new, 0x60100, &key_table(&[0x200, 0x5a0, 0xa50, 0xd00, 0xfe0]));
        lay(&mut new, 0x60200, &[&[0x02, 0x01, 0x01, 0x00, 0x01, 0x00, 0x02, 0x02][..], &200_000u32.to_le_bytes()].concat());
        let (r, p, asked, _) = go(&new, &with, Yp3A, &as_, vec![], "pads");
        assert!(r == Ok(()) && flag(&p).map(|f| f.0) == Some(Yp3A2) && asked.is_empty(), "{r:?} {:?}", flag(&p));
    }

    /// The YP3-M800 and the YP3-B27, one design with two panels: only their
    /// stock tells them apart, by one key limit. The M800 is known by it,
    /// whatever was picked, on a table rockslop has seen or not; gets no
    /// ordinary package, forced or not; has its flag before it starts, again
    /// if it is damaged or gone; and goes back to stock, every byte. A B27
    /// is known by its partition table or its stock, gets only its own
    /// package, and is never flagged as an M800; one told only by what its
    /// stock left is refused as an unknown player until forced.
    #[test]
    fn a_yp3_m800_and_a_yp3_b27() {
        use flag::How::{Cli, Gui, Known};
        use Board::{Yp3, Yp3B27, Yp3M800};
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("m800"));
        let of = |name: &str, ids: &str| {
            let d = dir.join(name);
            std::fs::create_dir_all(&d).unwrap();
            packages_for(Kind::Yp3, &all, &d, ids).remove(0).1
        };
        let (plain, its, b27s) = (of("plain", "yp3,yp3-s,yp3-a,yp3-v,yp3-c,yp3-a2"), of("its", "yp3-m800"), of("b27s", "yp3-b27"));
        let m800 = all.iter().find(|s| s.name.starts_with("YP3-M800")).unwrap().flash.clone();
        // the device record of the one seen, which may be a B27's too
        let (m8, b27, t24ms) = ([0x150u32, 0x490, 0xd00, 0xf00, 0xfe0], [0x150u32, 0x490, 0xd00, 0xf50, 0xfe0], [0x150u32, 0x790, 0xd00, 0xf00, 0xff0]);
        let stock = |keys: &[u32], charge: u32| {
            let mut f = m800.clone();
            words(&mut f, 0xD018, &[0x1c0000]);
            lay(&mut f, 0x1FC000, &store("B27B32"));
            lay(&mut f, 0x60000, &[0x30e00u32, 0x31600, 0x31e00, 0x35600, 0x150cb].map(u32::to_le_bytes).concat());
            lay(&mut f, 0x60100, &key_table(keys));
            lay(&mut f, 0x60200, &[&[0x02, 0x01, 0x01, 0x00, 0x01, 0x00, 0x02, 0x02][..], &charge.to_le_bytes()].concat());
            words(&mut f, 0x19e144, &[0x130c0, 0x13080]);
            if keys == m8 {
                words(&mut f, 0x19fd7c, &[0x32598, 0x3359b, 0x33d9b, 0x3459b, 0x34d9b, 0x32d90]);
            }
            f
        };
        let go = |flash: &[u8], package: &PathBuf, pick: Option<(Board, How)>, any_board, data: &str| {
            let data = dir.join(data);
            std::fs::create_dir_all(&data).unwrap();
            let c = Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board, model: pick.map(|p| p.0), pick, ask: pick.filter(|p| p.1 == Gui).map(|p| p.1), lang: None };
            let (r, p, asked, _) = run_asked(Player::new(Kind::Yp3, "5-1", flash.to_vec()), c, vec![], &[], false, &data, &stands);
            assert!(asked.is_empty(), "{asked:?}");
            assert!(p.flash[..0xE000] == flash[..0xE000] && p.flash[0x1FC000..] == flash[0x1FC000..]);
            assert!(r.is_ok() || p.writes.is_empty(), "{r:?}");
            (r, p.flash)
        };
        let flag = |f: &[u8]| flag::on(Kind::Yp3, f).map(|f| (f.board, f.how, f.firm));
        let picks = [None, Some((Yp3, Gui)), Some((Yp3M800, Gui)), Some((Yp3M800, Cli)), Some((Board::Yp3S, Gui))];
        let new = stock(&m8, 150_000);
        for (name, was, firm, how) in [("known", &m800, flag::firm_len(&m800[0xD000..]).unwrap(), Known), ("new", &new, 0x1c0000, Cli)] {
            for (i, pick) in picks.into_iter().enumerate() {
                for any in [false, true] {
                    let (r, _) = go(was, &plain, pick, any, name);
                    assert!(r.as_ref().is_err_and(|e| e.starts_with("E159") && e.contains("YP3-M800") && e.contains("/72")), "{name} {pick:?}: {r:?}");
                }
                let data = format!("{name}{i}");
                let (r, on) = go(was, &its, pick, false, &data);
                assert_eq!((r, flag(&on)), (Ok(()), Some((Yp3M800, how, firm))), "{name} {pick:?}");
                // an update; the flag damaged, gone, or another model's
                let with = |sector: Vec<u8>| {
                    let mut f = on.clone();
                    f[0x1FB000..0x1FC000].fill(0xff);
                    lay(&mut f, 0x1FB000, &sector);
                    f
                };
                let mut bad = on[0x1FB000..0x1FB024].to_vec();
                bad[0x11] ^= 0x20;
                let mut again = vec![on.clone(), with(bad), with(vec![])];
                if name == "known" {
                    again.push(with(flag::Flag { board: Yp3, how: Gui, firm }.encode()));
                }
                for (k, f) in again.iter().enumerate() {
                    // (over a damaged one on a table rockslop doesn't list:
                    // that sector isn't its own to write)
                    let (r, p) = go(f, &its, pick, false, &data);
                    if (name, k) == ("new", 1) {
                        assert!(r.is_err_and(|e| e.starts_with("E167")));
                        continue;
                    }
                    assert_eq!((r, flag(&p).map(|f| f.0)), (Ok(()), Some(Yp3M800)), "{name} {pick:?} {k}");
                }
                let kept = named_stock(&dir.join(&data));
                assert_eq!(kept.len(), 1);
                let c = Cmd::Restore { kind: Kind::Yp3, image: kept[0].clone(), force: false, unsummed: false };
                let (r, back) = run(Player::new(Kind::Yp3, "5-1", on.clone()), c, false, &dir.join(&data), &stands);
                assert!(r == Ok(()) && &back.flash == was, "{name} {pick:?}: {r:?}");
            }
        }
        // set to the B27 for its colours by its owner: it stays so
        let mut set = go(&m800, &its, None, false, "set").1;
        let firm = flag::firm_len(&m800[0xD000..]).unwrap();
        lay(&mut set, 0x1FB000, &flag::Flag { board: Yp3B27, how: Cli, firm }.encode());
        assert_eq!(flag(&go(&set, &its, Some((Yp3M800, Gui)), false, "set").1), Some((Yp3B27, Cli, firm)));
        // a B27's stock, and what it leaves
        let b = stock(&b27, 150_000);
        for pick in picks {
            for package in [&plain, &its] {
                for any in [false, true] {
                    let (r, _) = go(&b, package, pick, any, "b27");
                    assert!(r.as_ref().is_err_and(|e| e.starts_with("E159") && e.contains("YP3-B27")), "{pick:?}: {r:?}");
                }
            }
            let (r, mut on) = go(&b, &b27s, pick, false, "b27");
            assert_eq!((r, flag(&on).map(|f| f.0)), (Ok(()), Some(Yp3B27)), "{pick:?}");
            on[0x1FB000..0x1FC000].fill(0xff);
            // (Rockbox is over the key table, and has the M800's card pads in
            // a table of its own)
            on[0x60000..0x61000].fill(0);
            words(&mut on, 0xb9074, &[0x32598, 0x3359b, 0x33d9b, 0x3459b, 0x34d9b, 0x32d90]);
            for package in [&its, &b27s] {
                let (r, _) = go(&on, package, pick, false, "b27");
                assert!(r.as_ref().is_err_and(|e| e.starts_with("E158") && e.contains("YP3-B27")), "{pick:?}: {r:?}");
                assert_eq!(flag(&go(&on, package, pick, true, "b27").1).map(|f| f.0), Some(Yp3B27));
            }
            // the table seen on one, somebody else's Rockbox over its stock:
            // no switch and no question, and back to what was on it
            let of_b27 = all.iter().find(|s| s.name.starts_with("YP3-B27")).unwrap();
            let mut other = of_b27.flash.clone();
            lay(&mut other, 0x60000, b"Rockbox somebody else built");
            for package in [&plain, &its] {
                assert!(go(&other, package, pick, true, "theirs").0.is_err_and(|e| e.starts_with("E159") && e.contains("YP3-B27")));
            }
            let (r, on) = go(&other, &b27s, pick, false, "theirs");
            assert_eq!((r, flag(&on)), (Ok(()), Some((Yp3B27, Known, flag::firm_len(&other[0xD000..]).unwrap()))), "{pick:?}");
            assert_eq!(go(&on, &b27s, pick, false, "theirs"), (Ok(()), on.clone()));
            // its own stock, unread by rockslop: still named by its table
            for any in [false, true] {
                let (r, own) = go(&of_b27.flash, &b27s, pick, any, "own");
                assert_eq!((r, flag(&own).map(|f| f.0)), (Ok(()), Some(Yp3B27)), "{pick:?} {any}");
                assert_eq!(go(&on, &b27s, pick, any, "theirs"), (Ok(()), on.clone()));
                assert_eq!(go(&of_b27.flash, &plain, pick, any, "own").1, of_b27.flash);
            }
            // nor does the flag command give it another name, asked or told
            if let Some((b, how)) = pick {
                let (r, p) = run(Player::new(Kind::Yp3, "5-1", on.clone()), Cmd::Flag(FlagAction::Set(b, how)), true, &dir.join("theirs"), &stands);
                assert!(r.as_ref().is_err_and(|e| e.starts_with("E162") && e.contains("YP3-B27")) && p.flash == on, "{pick:?}: {r:?}");
            }
            // nothing left but its flag, on a table rockslop hasn't seen: its
            // own package goes in, no other, forced or not, and it keeps its
            // name whatever was named
            for how in [Known, Gui, Cli] {
                let mut bare = other.clone();
                words(&mut bare, 0xD018, &[0x1c98a8]);
                lay(&mut bare, 0x1FB000, &flag::Flag { board: Yp3B27, how, firm: 0x1c98a8 }.encode());
                for (package, any) in [(&b27s, false), (&b27s, true), (&plain, false), (&plain, true)] {
                    let (r, p) = go(&bare, package, pick, any, "bare");
                    assert!(r.is_ok() == (package == &b27s), "{pick:?} {how:?} {any}: {r:?}");
                    assert_eq!(flag(&p).map(|f| f.0), Some(Yp3B27), "{pick:?} {how:?} {any}");
                }
            }
            let image = dir.join("theirs.img");
            keep(&image, &other);
            let c = Cmd::Restore { kind: Kind::Yp3, image, force: false, unsummed: true };
            let (r, back) = run(Player::new(Kind::Yp3, "5-1", on), c, false, &dir.join("theirs"), &stands);
            assert!(r == Ok(()) && back.flash == other, "{pick:?}: {r:?}");
        }
        // a Rockbox that doesn't know it: what was named, but no M800
        let mut over = b.clone();
        over[0x60000..0x61000].fill(0);
        lay(&mut over, 0x60000, b"Rockbox");
        for (pick, is) in [(None, None), (Some((Yp3M800, Cli)), None), (Some((Board::Yp3S, Cli)), Some(Board::Yp3S))] {
            assert_eq!(flag(&go(&over, &plain, pick, true, "b27").1).map(|f| f.0), is);
        }
        // Rockbox over an M800's key table, no flag: told by what is left;
        // the touch key pads alone say B27, neither says nothing
        let mut left = go(&new, &its, None, false, "left").1;
        left[0x1FB000..0x1FC000].fill(0xff);
        left[0x60000..0x61000].fill(0);
        let id = |f: &[u8]| there(&dir, &stands, || crate::device::board::from_image(Kind::Yp3, f));
        assert_eq!(id(&left).boards, [Yp3M800]);
        assert_eq!(flag(&go(&left, &its, Some((Yp3, Gui)), false, "left").1).map(|f| f.0), Some(Yp3M800));
        left[0x19fd7c] ^= 1;
        assert!(id(&left).boards.is_empty() && id(&left).why.contains("YP3-B27"), "{}", id(&left).why);
        left[0x19e144] ^= 1;
        assert!(id(&left).boards.is_empty() && !id(&left).why.contains("YP3-B27"));
        // its owner's word alone is not enough, nor other limits or charge
        for f in [left, stock(&t24ms, 150_000), stock(&m8, 200_000), stock(&[0x150, 0x490, 0xd00, 0xf40, 0xfe0], 150_000)] {
            for pick in picks {
                let (r, _) = go(&f, &its, pick, false, "unclear");
                assert!(r.as_ref().is_err_and(|e| e.starts_with("E158")), "{pick:?}: {r:?}");
            }
        }
        // a YP3 taken for one: its own flash says no
        let yp3 = all.iter().find(|s| s.name.starts_with("YP3 (")).unwrap();
        for any in [false, true] {
            assert!(go(&yp3.flash, &its, Some((Yp3M800, Gui)), any, "yp3").0.is_err_and(|e| e.starts_with("E156")));
        }
    }

    const YP3_KEYS: [u32; 5] = [0x5c0, 0xc90, 0xd00, 0xf50, 0xff0];

    /// A stock's key table with these limits: the mark before it, two rows
    /// for the first key (as some have), and none after its last.
    fn key_table(limits: &[u32]) -> Vec<u8> {
        let rows = [(limits[0] / 2, 7)].into_iter().chain(limits.iter().zip(7..).map(|(l, k)| (*l, k))).chain([(0xffff_ffff, 0)]);
        let rows = rows.flat_map(|(l, k)| [l, k, 0]).flat_map(u32::to_le_bytes);
        [0x00, 0xb0, 0x71, 0x0b, 0x38, 0x04, 0x00, 0x00].into_iter().chain(rows).collect()
    }

    /// A stock version rockslop hasn't seen, whose set-up is another model's
    /// than the device record says: neither names the player, its owner is
    /// asked. Where they agree, or one is missing, the record does.
    #[test]
    fn a_set_up_against_the_record() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("set-up"));
        let mut new = all.iter().find(|s| s.name.starts_with("YP3 (")).unwrap().flash.clone();
        words(&mut new, 0xD018, &[0x1c0000]);
        lay(&mut new, 0x20000, b"another build");
        lay(&mut new, 0x1FC000, &crate::device::board::store("T90026"));
        let id = |f: &[u8]| there(&dir, &stands, || crate::device::board::from_image(Kind::Yp3, f));
        assert_eq!(id(&new).boards, [Board::Yp3], "{}", id(&new).why);
        let yp3s = [0x150u32, 0x250, 0x5a0, 0x850, 0xb90, 0xfe0];
        let yp3a = [0x50u32, 0x250, 0x410, 0x6a0, 0x860, 0x900, 0xb10, 0xf00];
        // the last ones: the YP3-B27's; the YP3's but for one limit; the
        // YP3-S's with the YP3's charge
        let b27 = [0x150u32, 0x490, 0xd00, 0xf50, 0xfe0];
        let sets: [(u32, &[u32], bool, bool); 7] = [
            (300_000, &[0x50, 0x250, 0x410, 0x6a0, 0x860, 0x900, 0xb10, 0xb30, 0xea0, 0xf00], false, false),
            (150_000, &YP3_KEYS, true, false),
            (200_000, &yp3s, false, false),
            (300_000, &yp3a, false, false),
            (150_000, &b27, false, false),
            (150_000, &[0x5c0, 0xc90, 0xd00, 0xf40, 0xff0], false, true),
            (150_000, &yp3s, false, true),
        ];
        for (charge, keys, agrees, no_ones) in sets {
            let mut f = new.clone();
            lay(&mut f, 0x60000, &[0x30e00u32, 0x31600, 0x31e00, 0x35600, 0x150cb].map(u32::to_le_bytes).concat());
            lay(&mut f, 0x60100, &key_table(keys));
            lay(&mut f, 0x60200, &[&[0x02, 0x01, 0x01, 0x00, 0x01, 0x00, 0x02, 0x02][..], &charge.to_le_bytes()].concat());
            let id = id(&f);
            assert_eq!(id.boards == [Board::Yp3], agrees, "{charge} {keys:x?}: {}", id.why);
            // (the YP3-B27 is what its set-up says, whatever its record)
            if keys == b27 {
                assert_eq!(id.boards, [Board::Yp3B27], "{}", id.why);
                continue;
            }
            assert!(agrees || id.boards.is_empty() && id.why.contains("but set up for the YP3-") != no_ones, "{}", id.why);
            // set up as no model's: another board, whoever it is taken for;
            // refused with nothing asked
            if no_ones {
                let (package, _) = sized(all.iter().find(|s| s.name.starts_with("YP3 (")).unwrap(), "yp3,yp3-s,yp3-a", 0xE000, &dir);
                for model in [None, Some(Board::Yp3)] {
                    let c = Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board: false, model, pick: model.map(|m| (m, How::Gui)), ask: Some(How::Gui), lang: None };
                    let (r, p, asked, _) = run_asked(Player::new(Kind::Yp3, "5-1", f.clone()), c, vec![], &[], false, &dir, &stands);
                    assert!(r.as_ref().is_err_and(|e| e.starts_with("E158")) && p.writes.is_empty() && asked.is_empty(), "{model:?}: {r:?}");
                }
            }
        }
        // no record, on a table of its own: a model's signs make it a new
        // version of its stock; no model's, as rockbox issue 66's, another
        // board
        for (charge, keys, new_one) in [(150_000u32, &YP3_KEYS, true), (300_000, &[0x150, 0x790, 0xd00, 0xf00, 0xff0], false)] {
            let mut f = new.clone();
            f[0x1FC000..].fill(0xff);
            lay(&mut f, 0x60000, &[0x30e00u32, 0x31600, 0x31e00, 0x35600, 0x150cb].map(u32::to_le_bytes).concat());
            lay(&mut f, 0x60100, &key_table(keys));
            lay(&mut f, 0x60200, &[&[0x02, 0x01, 0x01, 0x00, 0x01, 0x00, 0x02, 0x02][..], &charge.to_le_bytes()].concat());
            assert_eq!(there(&dir, &stands, || crate::device::board::new_version(Kind::Yp3, &f)), new_one, "{charge} {keys:x?}");
        }
    }

    /// A device record of a model rockslop doesn't know: the warning,
    /// whatever was picked. With FLASH ANYWAY it installs, and its stock
    /// goes back.
    #[test]
    fn another_board_gets_the_warning() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("another"));
        let package = packages(Kind::Yp3, &all, &dir).remove(0).1;
        let mut s = all.iter().find(|s| s.name.starts_with("YP3-A")).unwrap().clone();
        words(&mut s.flash, 0xD018, &[0x1c0000]);
        lay(&mut s.flash, 0x20000, b"a firmware of its own");
        lay(&mut s.flash, 0x1FC000, &store("T90099"));
        for pick in [Board::Yp3, Board::Yp3S, Board::Yp3A] {
            for ask in [None, Some(How::Gui)] {
                let c = Cmd::Flash { kind: Kind::Yp3, package: package.clone(), any_board: false, model: Some(pick), pick: Some((pick, How::Gui)), ask, lang: None };
                let (r, p, asked, _) = run_asked(Player::new(s.kind, "5-1", s.flash.clone()), c, vec![], &[], false, &dir, &stands);
                assert!(r.as_ref().is_err_and(|e| e.starts_with("E158")) && p.writes.is_empty() && asked.is_empty(), "{pick:?}: {r:?}");
            }
        }
        let (r, p) = job(&s, flash(Kind::Yp3, package, true), false, &dir, &stands);
        assert_eq!(r, Ok(()));
        assert!(p.flash[..0xE000] == s.flash[..0xE000] && p.flash[0x1FC000..] == s.flash[0x1FC000..] && p.flash != s.flash);
        let c = Cmd::Restore { kind: Kind::Yp3, image: named_stock(&dir).remove(0), force: false, unsummed: false };
        let (r, back) = run(Player::new(s.kind, "5-1", p.flash), c, false, &dir, &stands);
        assert!(r == Ok(()) && back.flash == s.flash, "{r:?}");
    }

    /// A real package on a real player's flash, a YP3's or the YP4
    /// family's, as `rockslop-cli flash MODEL PACKAGE` does it: what
    /// changes, and the flag. `ROCKSLOP_DRY=MODEL,FLASH.bin,PACKAGE.tar.xz[,OUT.bin]
    /// cargo test --release --lib a_dry_run -- --ignored --nocapture`;
    /// `ROCKSLOP_FORCE=1`: with `--any-board`; `ROCKSLOP_UP=0x7fe`: with
    /// someone there, whose Up reads that.
    #[test]
    #[ignore]
    fn a_dry_run_on_a_real_flash() {
        let var = std::env::var("ROCKSLOP_DRY").expect("ROCKSLOP_DRY=MODEL,FLASH.bin,PACKAGE.tar.xz[,OUT.bin]");
        let v: Vec<&str> = var.split(',').collect();
        let (board, was) = (Board::from_id(v[0]).unwrap(), std::fs::read(v[1]).unwrap());
        let kind = board.kind();
        let (a, b) = flag::place(kind).expect("a family with a model flag");
        let on = |flash: &[u8]| {
            let there = &flash[a as usize..b as usize];
            println!("{a:#x}: {}, FF after it: {}", hex(&there[..0x24]), there[0x24..].iter().all(|&b| b == 0xff));
            println!("{:?}", flag::on(kind, flash).map(|f| (f.board.id(), f.how, f.firm)));
        };
        // (`yp3` names the family as often as the model: no pick, as the CLI)
        let pick = (board != Board::Yp3).then_some((board, How::Cli));
        let any_board = std::env::var_os("ROCKSLOP_FORCE").is_some();
        let up = std::env::var("ROCKSLOP_UP").ok().map(|u| ("UP", u32::from_str_radix(u.trim_start_matches("0x"), 16).unwrap()));
        let c = Cmd::Flash { kind, package: v[2].into(), any_board, model: Some(board), pick, ask: up.map(|_| How::Cli), lang: None };
        on(&was);
        let p = Player::new(kind, "5-1", was.clone());
        p.ladder.store(0xfe6, std::sync::atomic::Ordering::Relaxed);
        let (r, p, _, warned) = run_asked(p, c, vec![], up.as_slice(), false, &scratch("dry"), &Rc::new(HashMap::new()));
        println!("warned: {warned:?}");
        println!("{r:?}");
        let differ: Vec<usize> = (0..was.len() / 0x1000).filter(|i| was[i * 0x1000..][..0x1000] != p.flash[i * 0x1000..][..0x1000]).collect();
        for run in differ.chunk_by(|a, b| a + 1 == *b) {
            println!("changed: {:#x}..{:#x}", run[0] * 0x1000, (run[run.len() - 1] + 1) * 0x1000);
        }
        println!("changed sectors: {}", differ.len());
        on(&p.flash);
        if let Some(out) = v.get(3) {
            std::fs::write(out, &p.flash).unwrap();
        }
    }

    /// A real package's install cut short at several writes, on a real
    /// flash: the boot loader and table untouched, the install repeated, and
    /// stock put back over the half one.
    /// `ROCKSLOP_CUT=MODEL,FLASH.bin,PACKAGE.tar.xz`
    #[test]
    #[ignore]
    fn a_real_install_cut_short() {
        let var = std::env::var("ROCKSLOP_CUT").expect("ROCKSLOP_CUT=MODEL,FLASH.bin,PACKAGE.tar.xz");
        let v: Vec<&str> = var.split(',').collect();
        let (board, was) = (Board::from_id(v[0]).unwrap(), std::fs::read(v[1]).unwrap());
        let (kind, dir, none) = (board.kind(), scratch("real-cut"), Rc::new(HashMap::new()));
        let stock = dir.join("stock.img");
        keep(&stock, &was);
        // (someone there, for a K177's Up)
        let go = |flash: &[u8], cut: Option<usize>, any_board: bool| {
            let p = Player { cut, ..Player::new(kind, "5-1", flash.to_vec()) };
            p.ladder.store(0xfe6, std::sync::atomic::Ordering::Relaxed);
            let c = Cmd::Flash { kind, package: v[2].into(), any_board, model: Some(board), pick: any_board.then_some((board, How::Cli)), ask: Some(How::Cli), lang: None };
            let (r, p, ..) = run_asked(p, c, vec![], &[("UP", 0x7fe)], false, &dir.join("data"), &none);
            (r, p.flash, p.writes.len())
        };
        let (r, whole, n) = go(&was, None, false);
        assert!(r.is_ok() || r == Err("no card on the bench".into()), "{r:?}");
        let low = crate::device::yp3::lowest(&was) as usize;
        for cut in [0, 1, 2, n / 4, n / 2, n - 2, n - 1] {
            let (r, half, _) = go(&was, Some(cut), false);
            assert!(r.is_err() && half[..low] == was[..low] && half[0x1fc000..] == was[0x1fc000..], "{cut}: {r:?}");
            let (mut r, mut again, _) = go(&half, None, false);
            // (a first install cut short early leaves a player it can't
            // name: FLASH ANYWAY, with the model said)
            let anyway = r.as_ref().is_err_and(|e| e.starts_with("E158"));
            if anyway {
                assert!(again == half, "{cut}: E158 writes nothing");
                (r, again, _) = go(&half, None, true);
                // (its flag says who named it)
                again[0x1fb000..0x1fc000].copy_from_slice(&whole[0x1fb000..0x1fc000]);
            }
            assert!(again == whole, "again, after {cut}: {r:?}");
            let c = Cmd::Restore { kind, image: stock.clone(), force: false, unsummed: true };
            let (r, p) = run(Player::new(kind, "5-1", half), c, false, &dir.join("data"), &none);
            assert!(r == Ok(()) && p.flash == was, "back, after {cut}: {r:?}");
            println!("cut after {cut} of {n} writes: the repeat{} ends as a whole install does, and stock goes back over the half one, every byte", if anyway { " (FLASH ANYWAY)" } else { "" });
        }
    }

    /// A real player's stock put back over what is on it now, as RETURN TO
    /// STOCK does it: every byte outside the unit's own sectors, and the
    /// flag gone. `ROCKSLOP_BACK=NOW.bin,STOCK.bin`, a YP3-family player's.
    #[test]
    #[ignore]
    fn a_real_way_back() {
        let var = std::env::var("ROCKSLOP_BACK").expect("ROCKSLOP_BACK=NOW.bin,STOCK.bin");
        let (now, stock) = var.split_once(',').unwrap();
        let (now, was) = (std::fs::read(now).unwrap(), std::fs::read(stock).unwrap());
        let c = Cmd::Restore { kind: Kind::Yp3, image: stock.into(), force: false, unsummed: true };
        let (r, p) = run(Player::new(Kind::Yp3, "5-1", now), c, false, &scratch("back"), &Rc::new(HashMap::new()));
        assert_eq!(r, Ok(()));
        assert!(p.flash == was, "every byte as it was");
        println!("back to stock, every byte as it was");
    }

    /// The whole route on a real player's stock flash with a real package
    /// that has languages and a voice: the install with a language, the
    /// card, an update in another language, and back to stock.
    /// `ROCKSLOP_ROUTE=MODEL,STOCK.bin,PACKAGE.tar.xz,LANG,LANG2`
    #[test]
    #[ignore]
    fn a_real_route_with_language_and_speech() {
        use crate::langslot;
        let var = std::env::var("ROCKSLOP_ROUTE").expect("ROCKSLOP_ROUTE=MODEL,STOCK.bin,PACKAGE.tar.xz,LANG,LANG2");
        let v: Vec<&str> = var.split(',').collect();
        let (board, stock) = (Board::from_id(v[0]).unwrap(), std::fs::read(v[1]).unwrap());
        let kind = board.kind();
        let mut pkg = crate::pkg::Package::open(Path::new(v[2])).unwrap();
        pkg.verify(|_, _| {}).unwrap();
        let slot = pkg.lang_slot().unwrap().unwrap();
        let images = pkg.read_flash().unwrap();
        let dir = scratch("route");
        let data = dir.join("data");
        let stands = Rc::new(HashMap::new());
        let (flag_at, flag_end) = flag::place(kind).unwrap();
        let mut now = stock.clone();
        for (lang, update) in [(v[3], false), (v[3], true), (v[4], true), ("english", true)] {
            let c = Cmd::Flash { kind, package: v[2].into(), any_board: false, model: Some(board), pick: Some((board, How::Cli)), ask: None, lang: Some(lang.into()) };
            let (r, p) = run(Player::new(kind, "5-1", now.clone()), c, false, &data, &stands);
            // (the simulated player has no USB disk: the card step is below)
            println!("{lang}{}: {} writes, {r:?}", if update { ", over Rockbox" } else { ", over stock" }, p.writes.len());
            // the package's images, the slot, the flag; every other byte is
            // the player's own
            let mut want = now.clone();
            for (seg, d) in &images {
                lay(&mut want, seg.offset as usize, d);
            }
            lay(&mut want, slot.offset as usize, &langslot::image(&pkg, lang, slot).unwrap());
            want[flag_at as usize..flag_end as usize].copy_from_slice(&p.flash[flag_at as usize..flag_end as usize]);
            let sectors = |f: &[u8]| (0..f.len() / 0x1000).filter(|i| f[i * 0x1000..][..0x1000] != p.flash[i * 0x1000..][..0x1000]).collect::<Vec<_>>();
            // (an image's last sector is filled up with FF)
            for i in sectors(&want) {
                let end = images.iter().map(|(s, d)| s.offset as usize + d.len()).find(|e| e / 0x1000 == i && e % 0x1000 != 0);
                let at = i * 0x1000;
                assert!(end.is_some_and(|e| p.flash[at..e] == want[at..e] && p.flash[e..at + 0x1000].iter().all(|b| *b == 0xff)), "sector {at:#x}");
            }
            let on = flag::on(kind, &p.flash).map(|f| f.board);
            assert_eq!(on, Some(board));
            let named = langslot::name_in(&p.flash[slot.offset as usize..][..slot.size as usize]);
            println!("  slot: {named:?}, flag: {on:?}, {} sectors differ from stock", sectors(&stock).len());
            assert_eq!(named.as_deref(), (lang != "english").then_some(lang));
            now = p.flash;
        }
        // the card: the voice, every language, and no setting of ours
        let card = dir.join("card");
        std::fs::create_dir_all(&card).unwrap();
        let fill = || super::super::real::fill_test_card(kind, Path::new(v[2]), &card).unwrap();
        println!("card: {:?}", fill());
        // (the ordinary builds have none)
        let sum = pkg.sum("card/.rockbox/langs/english.voice");
        let voice = std::fs::read(card.join(".rockbox/langs/english.voice")).unwrap_or_default();
        assert!(if sum.is_some() { Some(sha256(&voice)) == sum && voice.len() > 1 << 20 } else { voice.is_empty() });
        assert!(pkg.languages().iter().all(|l| card.join(format!(".rockbox/langs/{l}.lng")).is_file()));
        println!("  voice {} bytes, {} languages, config.cfg: {}", voice.len(), pkg.languages().len(), card.join(".rockbox/config.cfg").exists());
        // a listener's settings come through an update
        let cfg = b"talk menu: off\ntalk dir: spell\nvolume: -20\n";
        std::fs::write(card.join(".rockbox/config.cfg"), cfg).unwrap();
        fill();
        assert!(std::fs::read(card.join(".rockbox/config.cfg")).unwrap() == cfg);
        // and back: every byte
        let c = Cmd::Restore { kind, image: v[1].into(), force: false, unsummed: true };
        let (r, p) = run(Player::new(kind, "5-1", now), c, false, &data, &stands);
        assert_eq!(r, Ok(()));
        assert!(p.flash == stock, "every byte as it was");
        println!("back to stock, every byte as it was");
    }

    /// The player of rockbox issue 67: the D30's boot loader, but a table
    /// of its own, with TONE where the model flag goes on the YP4, M7 and
    /// D30, and FONT where the language does. Forced or not, nothing is
    /// written; on an unknown table that leaves both free a forced install
    /// goes on, and says what a wrong screen set-up can do.
    #[test]
    fn a_table_with_data_in_our_places() {
        use crate::device::SCREEN_RISK;
        let (all, stands) = shapes();
        let stands = Rc::new(stands);
        let dir = scratch("our-places");
        let d30 = all.iter().find(|s| s.name.starts_with("D30")).unwrap();
        let with = |font: u32, tone: u32| {
            let mut s = hlkj("another", Kind::Yp4, 77, b"HLKJ", 0xf000, 0xf000, &[(b"FIRM", 0x10000, 0x1aa030), (b"PICS", 0x1fb000, 0x165b2c), (b"FONT", 0x361000, font), (b"TONE", tone, 0x1571), (b"PSMP", 0x3fc000, 0x4000)]);
            s.flash[..0xf000].copy_from_slice(&d30.flash[..0xf000]);
            s.flash
        };
        let mut data = noise(500, 0x5000);
        words(&mut data, 0, &[0x0100_1000, 0x1000_1001]);
        lay(&mut data, 0x40, b"Rockbox");
        let package = |slot: &str| {
            let p = dir.join(format!("p{}.tar.xz", slot.len()));
            std::fs::write(&p, package_of(&format!("format=2\ntarget=d30\nboards=d30\nversion=bench\n{slot}"), &[("flash/0x00010000.bin", &data)])).unwrap();
            p
        };
        let slot = "lang_ids=0x1\nlang_slot=0x3e0000,0x10000,0xfe0000\n";
        let (plain, langs) = (package(""), package(slot));
        let go = |flash: &[u8], cmd: Cmd| {
            let (r, p, ev) = run_by(Real::new(), Player::new(Kind::Yp4, "5-1", flash.to_vec()), cmd, false, &dir.join("data"), &stands);
            (r, p, ev.into_iter().filter_map(|e| if let Event::Log(Lvl::Warn, w) = e { Some(w) } else { None }).collect::<Vec<_>>())
        };
        let install = |p: &Path, any_board| Cmd::Flash { kind: Kind::Yp4, package: p.into(), any_board, model: Some(Board::D30), pick: Some((Board::D30, How::Cli)), ask: None, lang: None };
        let p20 = with(0x89fe9, 0x3f7000);
        // TONE's part there may as well be blank: it is still TONE's
        let mut blank = p20.clone();
        blank[0x3f7000..0x3f8000].fill(0xff);
        for flash in [&p20, &all.iter().find(|s| s.name.starts_with("P20")).unwrap().flash] {
            assert_eq!(crate::device::sl6806::boards(flash), ["p20"]);
        }
        for (flash, package, what) in [(&with(0x89fe9, 0x3f8000), &langs, "TONE"), (&with(0x89fe9, 0x3f8000), &plain, "TONE"), (&with(0x89fe9, 0x3f9000), &langs, "FONT")] {
            let (r, p, _) = go(flash, install(package, false));
            assert!(r.is_err_and(|e| e.starts_with("E158")) && p.writes.is_empty());
            let (r, p, warned) = go(flash, install(package, true));
            let e = r.unwrap_err();
            assert!(e.starts_with("E305") && e.contains(what) && p.writes.is_empty(), "{what}: {e}");
            assert!(warned.iter().any(|w| w == SCREEN_RISK));
        }
        // a P20, known by its whole boot region or not, never gets a D30's
        // Rockbox: not forced, not without brakes
        for flash in [&p20, &blank, &all.iter().find(|s| s.name.starts_with("P20")).unwrap().flash] {
            for (any_board, off) in [(false, false), (true, false), (true, true)] {
                let (r, p, _) = run_by(Real::new(), Player::new(Kind::Yp4, "5-1", flash.clone()), install(&plain, any_board), off, &dir.join("data"), &stands);
                assert!(p.writes.is_empty() && r.is_err_and(|e| ["E158", "E159", "E305"].iter().any(|n| e.starts_with(n))), "{any_board} {off}");
            }
        }
        // free in both: on, warned, and every byte comes back
        let free = with(0x1000, 0x3f9000);
        let (_, p, warned) = go(&free, install(&plain, true));
        assert!(!p.writes.is_empty() && p.flash[..0x10000] == free[..0x10000] && p.flash[0x3f7000..] == free[0x3f7000..]);
        assert!(warned.iter().any(|w| w == SCREEN_RISK));
        // another model's dump over it: warned as well; and back
        let dump = dir.join("d30.bin");
        std::fs::write(&dump, &d30.flash).unwrap();
        let back = |image: &Path, force| Cmd::Restore { kind: Kind::Yp4, image: image.into(), force, unsummed: true };
        let (r, p, _) = go(&p20, back(&dump, false));
        assert!(r.is_err() && p.writes.is_empty());
        let (r, p, warned) = go(&p20, back(&dump, true));
        assert_eq!(r, Ok(()));
        assert!(warned.iter().any(|w| w.ends_with(SCREEN_RISK)));
        assert!(p.flash[..0x10000] == p20[..0x10000] && p.flash[0x3fc000..] == p20[0x3fc000..]);
        let own = dir.join("own.bin");
        std::fs::write(&own, &p20).unwrap();
        for force in [false, true] {
            let (r, q, warned) = go(&p.flash, back(&own, force));
            assert_eq!(r, Ok(()));
            assert!(q.flash == p20, "every byte as it was");
            assert!(!warned.iter().any(|w| w.ends_with(SCREEN_RISK)), "its own image");
        }
        // a D30 itself has both places free
        let (r, p, _) = go(&d30.flash, install(&plain, false));
        assert!(r.as_ref().is_ok_and(|_| !p.writes.is_empty()), "{r:?}");
    }

    /// Another maker's Actions player (their stock firmwares share one USB
    /// id) under a TS17 install: what stops it, and that nothing is written
    /// before. (The released TS17 packages pin no boot loader: rockslop
    /// looks at it itself.) `ROCKSLOP_PACKAGE=FILE`: with a real package.
    #[test]
    fn a_foreign_actions_player_is_refused() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("foreign-lark"));
        let ours = all.iter().find(|s| s.name == "TS17").unwrap();
        let made = |pins: &str| {
            let mut data = noise(500, 0x5000);
            words(&mut data, 0, &[0x0100_1000, 0x1000_1001]);
            let p = dir.join(format!("ts17-{}.tar.xz", pins.len()));
            std::fs::write(&p, package_of(&format!("format=2\ntarget=ts17\nversion=bench\n{pins}"), &[("flash/0x00015000.bin", &data)])).unwrap();
            p
        };
        let released = std::env::var_os("ROCKSLOP_PACKAGE").map_or_else(|| made(""), PathBuf::from);
        let pinned = made(&format!("expect=0x0 0x1000 {}\n", hex(&sha256(&ours.flash[..0x1000]))));
        // its boot loader another one, below the version block and the table
        let foreign = |s: Shape| {
            let mut s = s;
            let other = noise(4242, 0x1000);
            lay(&mut s.flash, 0, &other);
            s
        };
        let sys = Some((0x14000, 0x1a7000));
        let try_on = |s: &Shape, chip: u16, package: &Path, any: bool| {
            let p = Player { chip, ..Player::new(Kind::Ts17, "5-1", s.flash.clone()) };
            let (r, p) = run(p, flash(Kind::Ts17, package.to_path_buf(), any), false, &dir.join("data"), &stands);
            let code = r.as_ref().err().map(|e| e.chars().take(4).collect::<String>());
            println!("{:<32} chip {chip:#06x} {:<8} {:<13} -> {}, {} writes", s.name, if package == released { "released" } else { "pinned" }, if any { "FLASH ANYWAY" } else { "" }, code.as_deref().unwrap_or("written"), p.writes.len());
            (code, p.writes.len())
        };
        let refused = |code: &str| (Some(code.to_string()), 0);
        let other = foreign(lark("another model", "xlx_TS99", sys, 0x14000));
        for any in [false, true] {
            assert_eq!(try_on(&other, 0x3051, &released, any), refused("E261"), "another chip");
            assert_eq!(try_on(&foreign(lark("another table", "xlx_TS99", Some((0x18000, 0x1a3000)), 0x18000)), ts17::CHIP, &released, any), refused("E265"));
            assert_eq!(try_on(&foreign(lark("no table", "xlx_TS99", None, 0x18000)), ts17::CHIP, &released, any), refused("E264"));
            // the TS17's chip and table: its own flash doesn't name a TS17
            for s in [&other, &lark("another model, the TS17's loader", "xlx_TS99", sys, 0x14000), &foreign(lark("no name", "", sys, 0x14000))] {
                for p in [&released, &pinned] {
                    assert_eq!(try_on(s, ts17::CHIP, p, any), refused("E163"));
                }
            }
        }
        // nor with no brakes
        let p = run(Player::new(Kind::Ts17, "5-1", other.flash.clone()), flash(Kind::Ts17, released.clone(), true), true, &dir.join("data"), &stands);
        assert!(p.0.unwrap_err().starts_with("E163") && p.1.writes.is_empty());
        // named a TS17, with a boot loader no TS17 seen has: asked first
        let named = foreign(lark("another loader, the TS17's name", "xlx_58209_TS17_01", sys, 0x14000));
        assert_eq!(try_on(&named, ts17::CHIP, &released, false), refused("E158"));
        assert_eq!(try_on(&named, ts17::CHIP, &pinned, true), refused("E301"));
        // the real ones go in as ever
        for name in ["TS17", "TS28"] {
            let s = all.iter().find(|s| s.name == name).unwrap();
            let (_, writes) = try_on(s, ts17::CHIP, &released, false);
            assert_eq!(writes > 0, name == "TS17", "a TS17 package");
        }
    }

    /// The MP230's boot loader with stock rockslop doesn't know (rockbox
    /// issue 71): called stock, and kept as stock to go back to; no install
    /// goes on it, forced or not; and triage runs to its end, keys and
    /// registers too, without a write. Its touch keys' pins are left alone:
    /// no loader rockslop knows says it is the family's board.
    #[test]
    fn stock_with_its_table_elsewhere() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("elsewhere"));
        let mut s = all.iter().find(|s| s.name == MP230S_LOADER).unwrap().clone();
        // (as on a real one: where the family's firmware starts there is
        // boot loader, here with no word that could be a build time)
        words(&mut s.flash, 0xE004, &[0]);
        words(&mut s.flash, 0x12004, &[2_403_221_802]);
        lay(&mut s.flash, 0x2cea0, b"\0K177_yp3_1.6.23\0");
        let firmware = |img: &[u8], data: &Path| {
            let c = flash(Kind::Yp3, packages(Kind::Yp3, &all, &dir).remove(0).1, true);
            let (r, p, ev) = run_by(Real::new(), Player::new(Kind::Yp3, "5-1", img.to_vec()), c, false, data, &stands);
            assert!(p.writes.is_empty());
            (r, ev.into_iter().find_map(|e| if let Event::Probe(k, v, _) = e { (k == "FIRMWARE").then_some(v) } else { None }).unwrap())
        };
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let (r, said) = firmware(&s.flash, &data);
        assert_eq!(said, "STOCK, a version rockslop doesn't know (K177_yp3_1.6.23), built 2403221802");
        let e = r.unwrap_err();
        assert!(e.starts_with("E304") && e.contains("TRIAGE IT"), "{e}");
        let kept = named_stock(&data);
        assert_eq!(kept.len(), 1, "one backup, named stock");
        let list = there(&data, &stands, || backup::list(Kind::Yp3).iter().map(|b| backup::what(Kind::Yp3, b)).collect::<Vec<_>>());
        assert!(list.len() == 1 && list[0].ends_with("stock K177_yp3_1.6.23"), "{list:?}");
        let back = Cmd::Restore { kind: Kind::Yp3, image: kept[0].clone(), force: false, unsummed: false };
        let mut half = s.flash.clone();
        lay(&mut half, 0x40000, &noise(9, 0x1000));
        let (r, p) = run(Player::new(Kind::Yp3, "5-1", half), back, false, &data, &stands);
        assert!(r == Ok(()) && p.flash == s.flash, "its own stock goes back: {r:?}");
        // another's image, its boot loader the same and its table not
        let mut theirs = s.flash.clone();
        words(&mut theirs, 0x11018, &[0x170000]);
        let image = dir.join("theirs.img");
        keep(&image, &theirs);
        for (force, off) in [(false, false), (true, false), (true, true)] {
            let (r, p) = job(&s, Cmd::Restore { kind: Kind::Yp3, image: image.clone(), force, unsummed: false }, off, &data, &stands);
            assert!(r.is_err() && p.writes.is_empty(), "{force} {off}: {r:?}");
        }
        // Rockbox by its name alone; nothing else is called changed
        let mut rockbox = s.flash.clone();
        lay(&mut rockbox, 0x30000, b"Rockbox");
        assert_eq!(firmware(&rockbox, &dir.join("rockbox")).1, "ROCKBOX");
        let mut odd = s.flash.clone();
        words(&mut odd, 0x12004, &[0]);
        assert_eq!(firmware(&odd, &dir.join("odd")).1, "UNKNOWN FIRMWARE (K177_yp3_1.6.23)");

        let usb = crate::triage::in_download_mode(Kind::Yp3);
        let keys = [("RIGHT", 0x01c), ("LEFT", 0x446), ("UP", 0x200)];
        let p = Player::new(Kind::Yp3, "5-1", s.flash.clone());
        p.ladder.store(0xff0, std::sync::atomic::Ordering::Relaxed);
        let (r, p, _, mut said) = run_asked(p, Cmd::Triage { usb, answers: Vec::new() }, vec![], &keys, false, &dir, &stands);
        assert_eq!(r, Ok(()));
        assert!(p.flash == s.flash && p.writes.is_empty());
        assert!(!p.words.contains_key(&0x4008_9004), "the touch keys' pins are left alone");
        let body = said.pop().unwrap();
        for has in ["KEY LEVELS: at rest 0xff0", "keys.txt", "registers.txt", "flash.bin", "E304", "build time 2403221802"] {
            assert!(body.contains(has), "{has}: {body}");
        }

        // a key test that stops half-way: the keys before it are in the kit
        let usb = crate::triage::in_download_mode(Kind::Yp3);
        let keys = [("UP", 0x200), ("DOWN", u32::MAX)];
        let (r, p, _, mut said) = run_asked(Player::new(Kind::Yp3, "5-1", s.flash.clone()), Cmd::Triage { usb, answers: Vec::new() }, vec![], &keys, false, &dir, &stands);
        assert_eq!(r, Ok(()));
        assert!(p.flash == s.flash && p.writes.is_empty());
        let body = said.pop().unwrap();
        for has in ["up 0x200", "(the key test stopped there)", "keys.csv", "flash.bin"] {
            assert!(body.contains(has), "{has}: {body}");
        }
    }

    /// Triage of an Actions player rockslop doesn't know: with another chip
    /// nothing is loaded into it or run, whatever goes on around it; with
    /// the TS17's its flash is read and never written; in its own firmware
    /// it is asked what it is, and not restarted.
    #[test]
    fn triage_of_an_unknown_actions_player() {
        let (_, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("triage-lark"));
        let s = lark("another model", "xlx_TS99", Some((0x14000, 0x1a7000)), 0x14000);
        let kit = |p: Player, chip: Option<u16>| {
            let (vid, pid, _) = p.ids();
            let usb = usb::Plugged { at: (1, 1), vid, pid, chip, ..Default::default() };
            let (r, p, ev) = run_by(Real::new(), p, Cmd::Triage { usb, answers: Vec::new() }, false, &dir, &stands);
            assert_eq!(r, Ok(()));
            let report = ev.into_iter().find_map(|e| if let Event::Triaged(r) = e { Some(r) } else { None }).expect("a report");
            (p, report)
        };
        let new = |chip, mode| Player { chip, mode, ..Player::new(Kind::Ts17, "5-1", s.flash.clone()) };

        let (p, r) = kit(new(0x3051, Mode::Rom), Some(0x3051));
        assert_eq!((p.loaded, p.kicks, p.writes.len()), (0, 0, 0), "another chip: nothing loaded, nothing run");
        assert!(r.body.contains("CHIP: 0x3051") && !r.firmware && r.body.contains("usb.txt"), "{}", r.body);

        let (p, r) = kit(new(ts17::CHIP, Mode::Rom), Some(ts17::CHIP));
        assert!(p.writes.is_empty() && p.flash == s.flash, "the flash is only read");
        assert!(r.firmware && r.known.is_none() && r.body.contains("flash.bin"), "{}", r.body);

        let (p, r) = kit(new(0x3051, Mode::Stock), None);
        assert_eq!((p.mode, p.loaded, p.kicks), (Mode::Stock, 0, 0), "left in its own firmware");
        for has in ["STOCK: ACTIONSUSBD", "DISK: ACTIONS / MADE-UP PLAYER / 1.00", "DISK SIZE: 4096 blocks of 512 bytes", "Actions, in its own firmware"] {
            assert!(r.body.contains(has), "{has}: {}", r.body);
        }
        assert!(!r.firmware && !r.body.contains("TS17"), "{}", r.body);
    }

    /// Triage's report as `Real::triage` puts it together from a flash.
    fn report_of(kind: Kind, img: &[u8], data: &Path) -> crate::triage::Report {
        let id = crate::device::board::from_image(kind, img);
        let mut a = crate::triage::Archive::new(&crate::triage::in_download_mode(kind), &[("Does it have a touchscreen?".into(), "NO".into())]);
        a.fact("CPU", "CPUID 0x410FC241");
        a.model(&id);
        for (k, v) in crate::device::prints::of(kind, img) {
            a.fact(k, v);
        }
        a.fact("VERDICT", super::super::real::verdict(kind, img, &id, None));
        a.fact("KEY LEVELS", ["up", "down", "left", "right", "center", "vol+", "vol-", "m", "power", "other 1"].map(|k| format!("{k} ladder at rest pad high")).join(", "));
        a.add("flash.bin", img.to_vec(), "the whole SPI NOR");
        a.save(data).unwrap()
    }

    /// The report alone says what an install would: the check it names is
    /// the one that refuses the player, which part of the boot region is
    /// new is said, nothing in it comes from the unit's own sectors, and
    /// the link has room for it all.
    #[test]
    fn a_report_without_its_kit_can_be_judged() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("report"));
        // the refusals that go by the player, whatever the package (E159
        // goes by the package too)
        const PLAYER: [&str; 8] = ["E158", "E163", "E167", "E264", "E265", "E268", "E269", "E304"];
        let line = |b: &str, k: &str| b.lines().find(|l| l.starts_with(&format!("- {k}: "))).unwrap_or_default().to_string();
        for s in &all {
            let r = there(&dir, &stands, || report_of(s.kind, &s.flash, &dir));
            let verdict = line(&r.body, "VERDICT");
            let said = PLAYER.iter().find(|c| verdict.contains(**c)).copied();
            println!("{:<44} {verdict}", s.name);
            for (_, p) in packages(s.kind, &all, &dir) {
                let (got, _) = job(s, flash(s.kind, p, false), false, &dir.join("data"), &stands);
                let code = got.err().and_then(|e| PLAYER.iter().find(|c| e.starts_with(**c)).copied());
                assert_eq!(said, code, "{}: {verdict}", s.name);
            }
            assert_eq!(said.is_none(), verdict.contains("install: none"), "{verdict}");
            let mut other = s.flash.clone();
            let (a, b) = s.kind.geometry().unit;
            lay(&mut other, a as usize, &noise(99, (b - a) as usize));
            let same = there(&dir, &stands, || report_of(s.kind, &other, &dir));
            let facts = |b: &str| b.lines().filter(|l| l.starts_with("- ") && !l.starts_with("- flash.bin")).map(str::to_string).collect::<Vec<_>>();
            assert_eq!(facts(&r.body), facts(&same.body), "{}: nothing of the unit's own", s.name);
            let url = r.url();
            assert!(url.len() < 6500 && url.contains("VERDICT") && !url.contains("clipboard"), "{}: {}", s.name, url.len());
        }
        let of = |n: &str, k: &str| {
            let s = all.iter().find(|s| s.name.starts_with(n)).unwrap();
            line(&there(&dir, &stands, || report_of(s.kind, &s.flash, &dir)).body, k)
        };
        println!("{}", there(&dir, &stands, || report_of(Kind::Yp3, &all[0].flash, &dir)).body);
        let (loader, build) = (of("YP3 (", "BOOT LOADER"), of("YP3 (", "BUILD"));
        assert!(loader.contains("known: YP3") && loader.contains("YP3-S") && !loader.contains("YP3-V"), "{loader}");
        assert!(build.contains("listed: yp3_2.0.43"), "{build}");
        assert!(of("unknown build", "MODEL").contains("a boot loader and a partition table rockslop doesn't know"));
        assert!(of("known boot loader, FIRM at 0x10000", "MODEL").contains("a partition table rockslop doesn't know, with a boot loader it knows"));
        assert!(of("known boot loader, FIRM at 0x10000", "PARTITIONS").contains("FIRM 0x10000+0x170000, PSMP 0x1fc000+0x4000"));
        assert!(of("table at 0x11000", "TABLE").contains("at 0x11000"));
        assert!(of("YP4 (", "BOOT LOADER").contains("known: YP4") && of("TS28", "RECORD").contains("model text xlx_TS28"));
    }

    /// `ROCKSLOP_REPORT_OF=FILE`: the report a flash dump gives, printed.
    #[test]
    fn a_real_dumps_report() {
        let Some(p) = std::env::var_os("ROCKSLOP_REPORT_OF") else { return };
        let img = std::fs::read(p).unwrap();
        let kind = [Kind::Yp3, Kind::Yp4, Kind::Ts17].into_iter().find(|k| k.geometry().size as usize == img.len() && (*k != Kind::Yp4 || img.starts_with(b"HLKJ"))).expect("a whole flash");
        println!("{}", report_of(kind, &img, &scratch("report-of")).body);
    }

    /// The charger guard, which looks at every player left in download
    /// mode, and the other jobs: nothing is loaded into another chip.
    #[test]
    fn nothing_runs_on_another_actions_chip() {
        let (_, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("other-chip"));
        let s = lark("another model", "xlx_TS99", Some((0x14000, 0x1a7000)), 0x14000);
        for cmd in [Cmd::Probe(Kind::Ts17), Cmd::Boot(Kind::Ts17), Cmd::FindStock(Kind::Ts17)] {
            let what = format!("{cmd:?}");
            let p = Player { chip: 0x3051, ..Player::new(Kind::Ts17, "5-1", s.flash.clone()) };
            let (r, p) = run(p, cmd, false, &dir, &stands);
            assert!(r.as_ref().is_err_and(|e| e.starts_with("E261")), "{what}: {r:?}");
            assert_eq!((p.loaded, p.writes.len()), (0, 0), "{what}");
        }
        for (chip, loads) in [(0x3051, false), (ts17::CHIP, true)] {
            let p = Rc::new(RefCell::new(Player { chip, ..Player::new(Kind::Ts17, "5-1", s.flash.clone()) }));
            BENCH.with(|b| *b.borrow_mut() = Some(Bench { players: vec![p.clone()], brakes_off: false, port: None, data: dir.to_path_buf(), stands: stands.clone() }));
            let (tx, _rx) = std::sync::mpsc::channel();
            Real::new().scan(&Sink(tx));
            BENCH.with(|b| *b.borrow_mut() = None);
            assert_eq!(p.borrow().loaded > 0, loads, "chip {chip:#x}");
            assert!(p.borrow().writes.is_empty());
        }
    }

    /// A YP4 whose download mode keeps going silent (every few commands, in
    /// any of them, the flash left as it may be) takes an install and the
    /// way back all the same, to the byte; one that goes silent for good
    /// ends with an error, nothing outside the window touched.
    #[test]
    fn a_silent_rom_is_reset_and_asked_again() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("silent"));
        for (name, id, firm) in [("YP4 ", "yp4", 0x10000usize), ("M7 ", "m7", 0xc000)] {
            let s = all.iter().find(|s| s.name.starts_with(name)).unwrap();
            let image = dir.join(format!("{id}.img"));
            keep(&image, &s.flash);
            let mut core = noise(610, 0x40000);
            words(&mut core, 0, &[0x0100_1000, 0x1000_1001]);
            lay(&mut core, 0x40, b"Rockbox");
            core[0x20000..0x23000].fill(0xff);
            let m = format!("format=2\ntarget={id}\nboards={id}\nversion=bench\nexpect=0x0 {firm:#x} {}\n", hex(&sha256(&s.flash[..firm])));
            let package = dir.join(format!("{id}.tar.xz"));
            std::fs::write(&package, package_of(&m, &[(&format!("flash/0x{firm:08x}.bin"), &core)])).unwrap();
            let mut want = s.flash.clone();
            want[firm..firm + core.len()].copy_from_slice(&core);
            flagged(&mut want, Board::from_id(id).unwrap(), Known);
            let install = || flash(Kind::Yp4, package.clone(), false);
            let data = dir.join("data");
            let steady = job(s, install(), false, &data, &stands).0;
            // (a sector is 20 commands with INIT: it must fit in between)
            for silent_every in [23, 29, 61, 1000] {
                let at = format!("{name}every {silent_every}");
                let shaky = |f: &[u8]| Player { silent_every, ..Player::new(Kind::Yp4, "5-1", f.to_vec()) };
                let (r, p) = run(shaky(&s.flash), install(), false, &data, &stands);
                assert_eq!(r, steady, "{at}");
                assert!(p.flash == want, "{at}: the install to the byte");
                assert!(p.silences > 0, "{at}");
                let (r, p) = run(shaky(&want), Cmd::Restore { kind: Kind::Yp4, image: image.clone(), force: false, unsummed: false }, false, &data, &stands);
                assert_eq!(r, Ok(()), "{at}: back");
                assert!(p.flash == s.flash, "{at}: stock to the byte");
            }
            // for good, in the middle of the write
            // (the check at the end is a command a sector)
            let dies = job(s, install(), false, &data, &stands).1.heard - (0x3fc000 - firm) / 0x1000 - 100;
            let p = Player { deaf_after: dies, ..Player::new(Kind::Yp4, "5-1", s.flash.clone()) };
            let (r, p) = run(p, install(), false, &data, &stands);
            let e = r.unwrap_err();
            assert!(e.starts_with("E285: ") && e.contains("partly written") && e.contains("(YP4: M; M7: POWER + VOL-; D30: VOL-)"), "{name}: {e}");
            assert!(p.writes.len() > 2 && p.flash != want, "{name}: it was in the middle ({} writes)", p.writes.len());
            assert!(p.heard - dies < 40, "{name}: {} commands after", p.heard - dies);
            assert!(p.writes.iter().all(|&(a, b)| a as usize >= firm && b as usize <= firm + core.len()), "{name}: only the image's sectors");
        }
    }

    /// The odd players an install meets: forced or not, a partition stays
    /// whole and a touchscreen model and the rest never get each other's
    /// Rockbox; a table rockslop lists, with stock it doesn't, is a new
    /// version; and the owner's pick stands, whatever the keys say.
    #[test]
    fn what_no_switch_goes_past() {
        use Board::*;
        use ModelInput::{Leave, Pick, Test, Touch};
        let (all, stands) = shapes();
        let dir = scratch("no-switch");
        let like = |n: &str| all.iter().find(|s| s.name.starts_with(n)).unwrap().clone();
        let (package, _) = sized(&like("YP3 "), "yp3,yp3-s,yp3-a,yp3-c", 0xE000, &dir);
        let (touch, _) = sized(&like("YP3 "), "yp3-t28m", 0xE000, &dir);
        let (_, slotted) = packages(Kind::Yp3, &all, &dir).remove(0);
        let base = Rc::new(stands.clone());
        let new = |firm: (u32, u32), record: Option<&str>| {
            let mut s = sl6801("new version", 1000, b"HLKJ", 0xD000, 0xD000, firm);
            if let Some(t) = record {
                lay(&mut s.flash, 0x1FC000, &store(t));
            }
            s
        };
        let gui = |p: &PathBuf, b: Board, any_board: bool| Cmd::Flash { kind: Kind::Yp3, package: p.clone(), any_board, model: Some(b), pick: Some((b, Gui)), ask: Some(Gui), lang: None };
        let set = |b: Board| Cmd::Flag(FlagAction::Set(b, Gui));
        let ours_a = [("RIGHT", 0x001), ("LEFT", 0x3a3)];
        let run = |s: &Shape, cmd: Cmd, answers: Vec<ModelInput>, off: bool, st: &Rc<HashMap<String, String>>| {
            let (r, p, _, _) = run_asked(Player::new(s.kind, "5-1", s.flash.clone()), cmd, answers, &ours_a, off, &dir, st);
            let f = flag::on(Kind::Yp3, &p.flash).map(|f| (f.board, f.how));
            (r, p, f)
        };
        let refused = |r: (Result<(), String>, Player, Option<(Board, How)>), code: &str| {
            assert!(r.0.as_ref().is_err_and(|e| e.starts_with(code)), "{code}: {:?}", r.0);
            assert!(r.1.writes.is_empty(), "{code}: it wrote");
        };

        // a partition where the language and the flag go
        for (record, any, len) in [(Some("T90123"), true, 0x170000), (Some("T90123"), true, 0x1a0000), (None, false, 0x1a0000), (None, true, 0x1a0000)] {
            let mut w = new((0xE000, len), record);
            words(&mut w.flash, 0xD000, &[2]);
            lay(&mut w.flash, 0xD020, b"PICS");
            words(&mut w.flash, 0xD024, &[0x1C0000, 0x3C000]);
            refused(run(&w, gui(&slotted, Yp3, any), vec![Pick(Yp3)], any, &base), "E167");
        }
        // a touchscreen player and the others' Rockbox, and the reverse
        let (t, s) = (like("YP3-T28M"), like("YP3-S"));
        refused(run(&t, gui(&package, Yp3, false), vec![], true, &base), "E164");
        refused(run(&t, gui(&package, Yp3, true), vec![Pick(Yp3)], false, &unlisted(&t, &stands)), "E164");
        refused(run(&s, gui(&touch, Yp3T28m, true), vec![Pick(Yp3T28m)], true, &unlisted(&s, &stands)), "E168");
        let mut other = sl6801("other loader", 3, b"HLKJ", 0xD000, 0xD000, (0xE000, 0x1c0000));
        lay(&mut other.flash, 0x1FC000, &store("T90008"));
        refused(run(&other, gui(&package, Yp3, true), vec![Pick(Yp3)], true, &base), "E164");
        // a touchscreen model's own package, and no device record: its owner
        // says which of the two
        let blank = new((0xE000, 0x1c0000), None);
        assert_eq!(run(&blank, gui(&touch, Yp3T28m, false), vec![Pick(Yp3T28m)], false, &base).2, Some((Yp3T28m, Gui)));
        refused(run(&blank, gui(&package, Yp3, false), vec![Touch], false, &base), "E164");

        // a listed table, its stock not: asked, and never a known build
        let a = like("YP3-A");
        assert_eq!(run(&a, gui(&package, Yp3A, false), vec![Pick(Yp3A)], false, &unlisted(&a, &stands)).2, Some((Yp3A, Gui)));
        // the flag alone, on another model's boot loader or none it knows
        for loader in [like("YP3-V").flash, other.flash.clone()] {
            let mut v = a.clone();
            v.flash[..0xD000].copy_from_slice(&loader[..0xD000]);
            assert_eq!(run(&v, set(Yp3A), vec![], false, &base).2, Some((Yp3A, Gui)));
        }
        assert_eq!(run(&a, set(Yp3A), vec![], false, &base).2, Some((Yp3A, Known)));

        // the keys say YP3-A and nobody answers: the pick stands
        let n = new((0xE000, 0x1b0000), None);
        assert_eq!(run(&n, gui(&package, Yp3S, false), vec![Pick(Yp3S), Leave], false, &base).2, Some((Yp3S, Gui)));
        refused(run(&n, gui(&package, Yp3S, false), vec![Test, Leave], false, &base), "E166");
        let mut had = n.clone();
        lay(&mut had.flash, 0x1FB000, &flag::Flag { board: Yp3, how: Gui, firm: 0x1b0000 }.encode());
        assert_eq!(run(&had, set(Yp3S), vec![Leave], false, &base).2, Some((Yp3S, Gui)));

        // the YP3-V's boot loader and another count of partitions
        let mut v = n.clone();
        v.flash[..0xD000].copy_from_slice(&like("YP3-V").flash[..0xD000]);
        words(&mut v.flash, 0xD000, &[3]);
        let r = run(&v, gui(&slotted, Yp3, false), vec![Pick(Yp3)], false, &base);
        assert_eq!((r.0, r.2), (Ok(()), Some((Yp3, Gui))));
        // FIRM ends within the sector the image does: the rest isn't its
        let mut short = new((0xE000, 0x4f80), None);
        lay(&mut short.flash, 0x12f80, &[0x42; 0x80]);
        let mut data = noise(500, 0x4f00);
        words(&mut data, 0, &[0x0100_1000, 0x1000_1001]);
        lay(&mut data, 0x40, b"Rockbox");
        let small = dir.join("small.tar.xz");
        let m = format!("format=2\ntarget=yp3\nboards=yp3\nversion=bench\nexpect=0x0 0xd000 {}\n", hex(&sha256(&like("YP3 ").flash[..0xD000])));
        std::fs::write(&small, package_of(&m, &[("flash/0x0000e000.bin", &data)])).unwrap();
        refused(run(&short, gui(&small, Yp3, true), vec![Pick(Yp3)], true, &base), "E302");
    }

    /// The YP4 family's model flag: written with an install, kept by the
    /// next, gone with a restore. It decides where the player's own table
    /// doesn't, and a model picked now goes before it. Nothing is written
    /// over other data, nor on a player rockslop doesn't know.
    #[test]
    fn the_yp4_familys_flag() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("yp4-flag"));
        let data = dir.join("data");
        let core = |id: &str| {
            let mut c = noise(630 + id.len() as u32, 0x20000);
            words(&mut c, 0, &[0x0100_1000, 0x1000_1001]);
            lay(&mut c, 0x40, b"Rockbox");
            c
        };
        let package = |id: &str, firm: usize, flash: &[u8]| {
            let m = format!("format=2\ntarget={id}\nboards={id}\nversion=bench\nexpect=0x0 {firm:#x} {}\n", hex(&sha256(&flash[..firm])));
            let p = dir.join(format!("{id}.tar.xz"));
            std::fs::write(&p, package_of(&m, &[(&format!("flash/0x{firm:08x}.bin"), &core(id))])).unwrap();
            p
        };
        let install = |p: &Path, model: Option<Board>| Cmd::Flash { kind: Kind::Yp4, package: p.into(), any_board: false, model, pick: model.map(|m| (m, How::Gui)), ask: None, lang: None };
        let go = |flash: &[u8], c: Cmd| run(Player::new(Kind::Yp4, "5-1", flash.to_vec()), c, false, &data, &stands);
        let on = |flash: &[u8]| flag::on(Kind::Yp4, flash).map(|f| (f.board, f.how));
        for (name, id, firm) in [("YP4 ", "yp4", 0x10000), ("M7 ", "m7", 0xc000)] {
            let board = Board::from_id(id).unwrap();
            let stock = all.iter().find(|s| s.name.starts_with(name)).unwrap().flash.clone();
            let p = package(id, firm, &stock);
            let mut want = stock.clone();
            want[firm..firm + 0x20000].copy_from_slice(&core(id));
            flagged(&mut want, board, Known);
            let (_, first) = go(&stock, install(&p, None));
            assert!(first.flash == want, "{name}");
            let (_, again) = go(&first.flash, install(&p, None));
            assert!(again.flash == want && again.writes.is_empty(), "{name}: again");
            // other data in its place stays
            let mut other = want.clone();
            other[0x3F7000..0x3F8000].fill(0x33);
            let (_, kept) = go(&other, install(&p, None));
            assert!(kept.flash[0x3F7000..0x3F8000] == other[0x3F7000..0x3F8000], "{name}: other data");
            let image = dir.join(format!("{id}.img"));
            keep(&image, &stock);
            let (r, back) = go(&want, Cmd::Restore { kind: Kind::Yp4, image, force: false, unsummed: false });
            assert_eq!(r, Ok(()));
            assert!(back.flash == stock, "{name}: back");
        }
        // the known one's own word goes before a flag
        let yp4 = all.iter().find(|s| s.name.starts_with("YP4 ")).unwrap();
        let p = package("yp4", 0x10000, &yp4.flash);
        let mut wrong = go(&yp4.flash, install(&p, None)).1.flash;
        flagged(&mut wrong, Board::D30, Gui);
        assert_eq!(on(&go(&wrong, install(&p, None)).1.flash), Some((Board::Yp4, Known)));
        // a table rockslop doesn't know: refused; its flag names the package
        let mut new = yp4.flash.clone();
        new[0x100] ^= 1;
        let d30 = package("d30", 0x10000, &new);
        let (r, q) = go(&new, install(&p, None));
        assert!(r.unwrap_err().starts_with("E158") && q.writes.is_empty());
        flagged(&mut new, Board::Yp4, Gui);
        let (r, q) = go(&new, install(&d30, None));
        assert!(r.unwrap_err().starts_with("E156") && q.writes.is_empty());
        let (_, q) = run(Player::new(Kind::Yp4, "5-1", new.clone()), Cmd::Flash { kind: Kind::Yp4, package: p, any_board: true, model: None, pick: None, ask: None, lang: None }, false, &data, &stands);
        assert_eq!(on(&q.flash), Some((Board::Yp4, Gui)));
    }

    /// Each model of the YP4 family gets its own flag and nothing else in
    /// that sector, over stock's zeros, blank flash or another flag; data
    /// that is there stays.
    #[test]
    fn the_flag_of_the_yp4_family_by_model() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("yp4-no-flag"));
        let data = dir.join("data");
        let mut core = noise(640, 0x20000);
        words(&mut core, 0, &[0x0100_1000, 0x1000_1001]);
        lay(&mut core, 0x40, b"Rockbox");
        for (name, id, firm) in [("YP4 ", "yp4", 0x10000), ("M7 ", "m7", 0xc000), ("D30", "d30", 0x10000)] {
            let board = Board::from_id(id).unwrap();
            let stock = &all.iter().find(|s| s.name.starts_with(name)).unwrap().flash;
            let m = format!("format=2\ntarget={id}\nboards={id}\nversion=bench\nexpect=0x0 {firm:#x} {}\n", hex(&sha256(&stock[..firm])));
            let p = dir.join(format!("{id}.tar.xz"));
            std::fs::write(&p, package_of(&m, &[(&format!("flash/0x{firm:08x}.bin"), &core)])).unwrap();
            // (stock with something else there is no stock rockslop knows:
            // those have an older Rockbox on)
            let mut old = stock.clone();
            old[firm..firm + core.len()].copy_from_slice(&core);
            old[firm + 0x8000..firm + 0x9000].copy_from_slice(&noise(641, 0x1000));
            let (zeros, mut blank, mut data_there, mut flag_there) = (stock.clone(), old.clone(), old.clone(), old);
            assert!(zeros[0x3F7000..0x3F8000].iter().all(|&b| b == 0), "{name}");
            blank[0x3F7000..0x3F8000].fill(0xff);
            data_there[0x3F7000..0x3F8000].fill(0x33);
            flagged(&mut flag_there, board, Gui);
            for (what, cur) in [("zeros", zeros), ("blank", blank), ("data", data_there), ("a flag", flag_there)] {
                for (model, any_board) in [(None, false), (Some(board), false), (Some(board), true)] {
                    let c = Cmd::Flash { kind: Kind::Yp4, package: p.clone(), any_board, model, pick: model.map(|m| (m, How::Gui)), ask: None, lang: None };
                    let (r, q) = run(Player::new(Kind::Yp4, "5-1", cur.clone()), c, false, &data, &stands);
                    let mut want = cur.clone();
                    want[firm..firm + core.len()].copy_from_slice(&core);
                    let there = &q.flash[0x3F7000..0x3F8000];
                    if what == "data" {
                        assert!(there == &cur[0x3F7000..0x3F8000], "{what}");
                    } else {
                        let on = flag::on(Kind::Yp4, &q.flash);
                        assert!(on.is_some_and(|f| f.board == board) && there[0x24..].iter().all(|&b| b == 0xff), "{name}, {what}, {model:?}: {r:?}");
                    }
                    want[0x3F7000..0x3F8000].copy_from_slice(there);
                    assert!(q.flash == want && !q.writes.is_empty(), "{name}, {what}, {model:?}, {any_board}: {r:?}");
                    assert!(q.writes.iter().all(|w| w.1 <= 0x3F7000 || (w.0 >= 0x3F7000 && w.1 <= 0x3F8000)), "{name}, {what}");
                }
            }
        }
    }

    /// The language slot of the YP4 family, past where its images end and
    /// below the model flag: mkpkg.py packs one there, and an install puts
    /// it there, over blank flash and over the one before.
    #[test]
    fn the_yp4_familys_language_slot() {
        use crate::langslot::{self, tests::lng};
        let py = include_str!("../../packaging/mkpkg.py");
        assert!(py.contains("\nSL6806_END = 0x3E0000 ") && py.contains("\nSL6806_SLOT_END = 0x3F0000 "));
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("yp4-slot"));
        let mut core = noise(650, 0x20000);
        words(&mut core, 0, &[0x0100_1000, 0x1000_1001]);
        lay(&mut core, 0x40, b"Rockbox");
        let (en, de) = (lng(0, &[(0, "Yes")], 1), lng(0, &[(0, "Ja")], 1));
        for (name, id, firm) in [("YP4 ", "yp4", 0x10000), ("M7 ", "m7", 0xc000), ("D30", "d30", 0x10000)] {
            let stock = &all.iter().find(|s| s.name.starts_with(name)).unwrap().flash;
            let m = format!("format=2\ntarget={id}\nboards={id}\nversion=bench\nlang_ids=0x1\nlang_slot=0x3e0000,0x10000,0x103e0000\nexpect=0x0 {firm:#x} {}\n", hex(&sha256(&stock[..firm])));
            let p = dir.join(format!("{id}.tar.xz"));
            std::fs::write(&p, package_of(&m, &[(&format!("flash/0x{firm:08x}.bin"), &core), ("card/.rockbox/langs/english.lng", &en), ("card/.rockbox/langs/deutsch.lng", &de)])).unwrap();
            let slot = crate::pkg::Package::open(&p).unwrap().lang_slot().unwrap().unwrap();
            let mut cur = stock.clone();
            for lang in ["english", "deutsch"] {
                let c = Cmd::Flash { kind: Kind::Yp4, package: p.clone(), any_board: false, model: Board::from_id(id), pick: None, ask: None, lang: Some(lang.into()) };
                let (r, q) = run(Player::new(Kind::Yp4, "5-1", cur.clone()), c, false, &dir.join("data"), &stands);
                let img = langslot::image(&crate::pkg::Package::open(&p).unwrap(), lang, slot).unwrap();
                assert!(q.flash[0x3e0000..0x3f0000] == img[..], "{name}, {lang}: {r:?}");
                let mut past = cur.clone();
                flagged(&mut past, Board::from_id(id).unwrap(), Known);
                assert!(q.flash[0x3f0000..] == past[0x3f0000..] && q.flash[firm + core.len()..0x3e0000] == cur[firm + core.len()..0x3e0000], "{name}, {lang}: past it");
                cur = q.flash;
            }
        }
    }

    /// The flag of a player that could be a YP4 or a D30.
    #[test]
    fn a_yp4_or_a_d30() {
        use Board::{Yp4, D30};
        let had = |board| Some(flag::Flag { board, how: Gui, firm: 5 });
        let choose = |boards: &[Board], had, pick: Option<Board>| flag::choose_yp4(boards, &[Yp4, D30], had, pick.map(|b| (b, How::Cli)), &["d30".into()], 5).map(|f| (f.board, f.how));
        assert_eq!(choose(&[D30], None, Some(D30)), Some((D30, How::Cli)));
        assert_eq!(choose(&[D30], had(D30), None), Some((D30, Gui)), "kept");
        assert_eq!(choose(&[D30], had(Yp4), Some(D30)), Some((D30, How::Cli)), "picked now");
        assert_eq!(choose(&[], had(D30), None), Some((D30, Gui)));
        assert_eq!(choose(&[], had(Yp4), None), None, "a package for another");
        assert_eq!(choose(&[], None, Some(D30)), None, "not known");
    }

    /// Lost for good, the message has the picked model's own key, and says
    /// whether anything was written.
    #[test]
    fn a_lost_rom_says_the_models_key() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("lost"));
        for (name, board, key) in [("YP4 ", Board::Yp4, "hold M while"), ("M7 ", Board::M7, "hold POWER + VOL- while"), ("D30", Board::D30, "hold VOL- while")] {
            let s = all.iter().find(|s| s.name.starts_with(name)).unwrap();
            let image = dir.join(format!("{}.img", board.id()));
            keep(&image, &s.flash);
            let mut on = s.flash.clone();
            on[0x20000..0x60000].copy_from_slice(&noise(620, 0x40000));
            let back = || Cmd::Restore { kind: Kind::Yp4, image: image.clone(), force: false, unsummed: false };
            let whole = run(Player::new(Kind::Yp4, "5-1", on.clone()), back(), false, &dir.join("data"), &stands);
            assert_eq!(whole.0, Ok(()), "{name}");
            for (deaf_after, says, wrote) in [(300, "Nothing was written.", false), (whole.1.heard - 1100, "partly written", true)] {
                let mut real = Real::new();
                real.run(Cmd::Pick(board), &Sink(std::sync::mpsc::channel().0)).unwrap();
                let p = Player { deaf_after, ..Player::new(Kind::Yp4, "5-1", on.clone()) };
                let (r, p, _) = run_by(real, p, back(), false, &dir.join("data"), &stands);
                let e = r.unwrap_err();
                assert!(e.starts_with("E285: ") && e.contains(key) && e.contains(says), "{name}: {e}");
                assert_eq!(!p.writes.is_empty(), wrote, "{name}: {says}");
                assert_eq!(p.revived, 15, "{name}");
            }
        }
    }

    /// The other families' ROMs are not the SL6806's: one that goes silent
    /// gets no USB reset and no second try, wherever in the install.
    #[test]
    fn only_the_yp4_family_is_reset() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("no-reset"));
        for s in all.iter().filter(|s| s.kind != Kind::Yp4 && !s.name.contains("Rockbox on it")) {
            let image = dir.join("stock.bin");
            keep(&image, &s.flash);
            let mut on = s.flash.clone();
            on[0x20000..0x28000].copy_from_slice(&noise(630, 0x8000));
            let go = |deaf_after| {
                let p = Player { deaf_after, ..Player::new(s.kind, "5-1", on.clone()) };
                run(p, Cmd::Restore { kind: s.kind, image: image.clone(), force: true, unsummed: true }, true, &dir.join("data"), &stands)
            };
            // (the second reads less: the first one's backup has it)
            assert_eq!(go(usize::MAX).0, Ok(()), "{}", s.name);
            let (r, whole) = go(usize::MAX);
            assert_eq!((r, whole.revived), (Ok(()), 0), "{}", s.name);
            for i in 1..5 {
                let at = whole.heard * i / 5;
                let (r, p) = go(at);
                assert_eq!(r, Err("no answer".into()), "{} at {at}", s.name);
                // (the one that failed, and the session's end)
                assert!(p.heard <= at + 2, "{} at {at}: {} more", s.name, p.heard - at);
                assert_eq!(p.revived, 0, "{} at {at}", s.name);
            }
        }
    }

    /// A real package of the YP3 family on the made-up player of each model
    /// it is for (no stock image needed): every byte of its images lands,
    /// what is past them and below stays, and the way back is exact; any
    /// other model of the family refuses it. `ROCKSLOP_PACKAGE=FILE cargo
    /// test --release --lib a_real_package_on_made_up -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_real_package_on_made_up_players() {
        let file = PathBuf::from(std::env::var("ROCKSLOP_PACKAGE").expect("ROCKSLOP_PACKAGE=FILE"));
        let pkg = crate::pkg::Package::open(&file).unwrap();
        let (images, boards) = (pkg.read_flash().unwrap(), pkg.boards());
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("made-up"));
        let mut on = 0;
        for s in all.iter().filter(|s| s.kind == Kind::Yp3 && s.name.contains("(table row") && !s.name.contains("Rockbox on it")) {
            let data = dir.join(format!("{}", s.name.replace(['(', ')', ' '], "")));
            // (the same images, for the made-up boot loader)
            std::fs::create_dir_all(&data).unwrap();
            let lo = s.boot_end as usize;
            let mut m = format!("expect=0x0 {:#x} {}\n", lo - 0x1000, hex(&sha256(&s.flash[..lo - 0x1000])));
            for k in ["format", "target", "layout", "boards", "version", "lang_ids", "lang_slot"] {
                m += &pkg.get(k).map(|v| format!("{k}={v}\n")).unwrap_or_default();
            }
            let members: Vec<_> = images.iter().map(|(seg, d)| (format!("flash/0x{:08x}.bin", seg.offset), d)).collect();
            let file = data.join("package.tar.xz");
            std::fs::write(&file, package_of(&m, &members.iter().map(|(n, d)| (n.as_str(), &d[..])).collect::<Vec<_>>())).unwrap();
            // (someone there, for a K177's Up)
            let c = Cmd::Flash { kind: Kind::Yp3, package: file.clone(), any_board: false, model: None, pick: None, ask: Some(How::Cli), lang: None };
            let p = Player::new(Kind::Yp3, "5-1", s.flash.clone());
            p.ladder.store(0xfe6, std::sync::atomic::Ordering::Relaxed);
            let (r, p, ..) = run_asked(p, c, vec![], &[("UP", 0x7fe)], false, &data, &stands);
            let its = boards.iter().any(|b| s.name.starts_with(&format!("{} (", Board::from_id(b).unwrap().name())));
            if !its {
                assert!(p.writes.is_empty() && r.as_ref().is_err_and(|e| e.starts_with("E156") || e.starts_with("E159")), "{}: {r:?}", s.name);
                println!("{}: refused, {}", s.name, &r.unwrap_err()[..4]);
                continue;
            }
            on += 1;
            assert!(r.is_ok() || r == Err("no card on the bench".into()), "{}: {r:?}", s.name);
            let mut end = 0;
            for (seg, d) in &images {
                let at = seg.offset as usize;
                assert!(p.flash[at..at + d.len()] == d[..], "{}: the image at {at:#x}", s.name);
                end = end.max(at + d.len());
                println!("{}: image {at:#x}..{:#x} is in", s.name, at + d.len());
            }
            assert!(p.flash[..lo] == s.flash[..lo] && p.flash[0x1fc000..] == s.flash[0x1fc000..], "{}", s.name);
            let other: Vec<_> = p.writes.iter().filter(|w| w.0 as usize >= end).map(|w| format!("{:#x}", w.0)).collect();
            println!("{}: sectors written past it: {}", s.name, other.join(" "));
            // (to start in an emulator)
            if let Ok(to) = std::env::var("ROCKSLOP_KEEP") {
                std::fs::write(Path::new(&to).join(format!("{}.bin", Board::from_id(&boards[0]).unwrap().id())), &p.flash).unwrap();
            }
            // the same package again, over Rockbox: an update
            let own = named_stock(&data).remove(0);
            let now = Shape { flash: p.flash, ..s.clone() };
            let (r, p) = job(&now, flash(Kind::Yp3, file.clone(), false), false, &data, &stands);
            assert!(r.is_ok() || r == Err("no card on the bench".into()), "{}: {r:?}", s.name);
            assert!(p.flash == now.flash, "{}: an update to itself changes nothing", s.name);
            let (r, p) = job(&now, Cmd::Restore { kind: Kind::Yp3, image: own, force: false, unsummed: false }, false, &data, &stands);
            assert_eq!(r, Ok(()), "{}", s.name);
            assert!(p.flash == s.flash, "{}: every byte is the stock's again", s.name);
            println!("{}: updated, and back to stock, every byte", s.name);
        }
        assert!(on > 0, "a model of {boards:?} is on the bench");
    }

    /// The YP4 family: a Rockbox from its FIRM up to 0x240000, codecs and
    /// the sector it saves to itself with it, goes in whole; the way back
    /// writes everything the backup had there.
    #[test]
    fn the_yp4s_way_back_covers_its_codecs() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("codecs"));
        for (name, id) in [("YP4 ", "yp4"), ("M7 ", "m7"), ("D30", "d30")] {
            let s = all.iter().find(|s| s.name.starts_with(name)).unwrap();
            let image = dir.join(format!("{id}.img"));
            keep(&image, &s.flash);
            let firm = s.boot_end.max(0xc000) as usize;
            let mut core = noise(600, 0x240000 - firm);
            words(&mut core, 0, &[0x0100_1000, 0x1000_1001]);
            lay(&mut core, 0x40, b"Rockbox");
            // a player with it on, as flashed, and its own sector written since
            let mut on = s.clone();
            on.flash[firm..0x240000].copy_from_slice(&core);
            on.flash[0x13f000..0x140000].copy_from_slice(&noise(601, 0x1000));
            if id != "d30" {
                let m = format!("format=2\ntarget={id}\nboards={id}\nversion=bench\nexpect=0x0 {firm:#x} {}\n", hex(&sha256(&s.flash[..firm])));
                let p = dir.join(format!("{id}.tar.xz"));
                std::fs::write(&p, package_of(&m, &[(&format!("flash/0x{firm:08x}.bin"), &core)])).unwrap();
                let (r, p) = job(s, flash(Kind::Yp4, p, false), false, &dir.join("data"), &stands);
                assert!(p.flash[firm..0x240000] == core[..], "{name}: {r:?}");
                assert!(p.flash[..firm] == s.flash[..firm] && {
                    let mut rest = s.flash.clone();
                    flagged(&mut rest, Board::from_id(id).unwrap(), Known);
                    p.flash[0x240000..] == rest[0x240000..]
                }, "{name}: past the image");
            }
            let (r, p) = job(&on, Cmd::Restore { kind: Kind::Yp4, image, force: false, unsummed: false }, false, &dir.join("data"), &stands);
            assert!(r.is_ok(), "{name}: {r:?}");
            assert!(p.flash == s.flash, "{name}: the whole flash is stock's again");
        }
    }

    /// The backup, its checksum and their folder are on this computer's disk,
    /// not only in its memory, before the first erase, on every family.
    #[test]
    fn the_backup_is_on_the_disk_before_the_first_erase() {
        let (all, stands) = shapes();
        let (stands, dir) = (Rc::new(stands), scratch("flushed"));
        for kind in [Kind::Yp3, Kind::Ts17, Kind::Yp4] {
            let package = packages(kind, &all, &dir).remove(0).1;
            let mut wrote = false;
            for s in all.iter().filter(|s| s.kind == kind) {
                crate::device::sdcard::FLUSHED.set((0, 0));
                let data = dir.join(format!("data-{}", all.iter().position(|x| std::ptr::eq(x, s)).unwrap()));
                let (_, p) = run(Player::new(kind, "5-1", s.flash.clone()), flash(kind, package.clone(), false), false, &data, &stands);
                if !p.writes.is_empty() {
                    wrote = true;
                    assert!(p.flushed.0 >= 2 && p.flushed.1 >= 1, "{}: {:?}", s.name, p.flushed);
                }
            }
            assert!(wrote, "{kind:?}: nothing was installed");
        }
    }

    /// A download mode of the id the SL6801 and SL6806 share that gives no
    /// serial, or one nobody knows: it is listed, and nothing is sent to it,
    /// neither unasked nor by a job, brakes off or not. Once it gives the
    /// SL6801's, it is a YP3; a YP3 beside it is still looked after.
    #[test]
    fn nothing_is_sent_to_an_unknown_chip() {
        let (all, stands) = shapes();
        let (s, stands, dir) = (all[0].clone(), Rc::new(stands), scratch("unknown-chip"));
        let package = packages(Kind::Yp3, &all, &dir).remove(0).1;
        let image = dir.join("image.bin");
        std::fs::write(&image, &s.flash).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let ev = Sink(tx);
        let on = |players: Vec<Rc<RefCell<Player>>>, brakes_off| {
            BENCH.with(|b| *b.borrow_mut() = Some(Bench { players, port: None, data: dir.join("data"), stands: stands.clone(), brakes_off }))
        };
        for (kind, serial) in [(Kind::Yp3, None), (Kind::Yp4, None), (Kind::Yp4, Some("20220320000002")), (Kind::Yp3, Some("2020111100000"))] {
            let flash_of = if kind == Kind::Yp3 { s.flash.clone() } else { all.iter().find(|x| x.kind == kind).unwrap().flash.clone() };
            let p = Rc::new(RefCell::new(Player { serial: Some(serial), ..Player::new(kind, "5-1", flash_of.clone()) }));
            for brakes_off in [false, true] {
                on(vec![p.clone()], brakes_off);
                let mut real = Real::new();
                assert_eq!(real.scan(&ev).iter().map(|s| (s.kind, s.mode)).collect::<Vec<_>>(), [(Kind::Yp3, crate::device::Mode::Rom)], "{serial:?}");
                let jobs = [
                    Cmd::Probe(Kind::Yp3),
                    Cmd::Boot(Kind::Yp3),
                    Cmd::FindStock(Kind::Yp3),
                    flash(Kind::Yp3, package.clone(), brakes_off),
                    Cmd::Restore { kind: Kind::Yp3, image: image.clone(), force: brakes_off, unsummed: false },
                ];
                for job in jobs {
                    let what = format!("{kind:?} {serial:?} {job:?}");
                    let e = real.run(job, &ev).unwrap_err();
                    assert!(e.starts_with("E286"), "{what}: {e}");
                }
                assert_eq!(p.borrow().heard, 0, "{kind:?} {serial:?}");
                assert!(p.borrow().writes.is_empty() && p.borrow().flash == flash_of);
            }
            let sure = Rc::new(RefCell::new(Player::new(Kind::Yp3, "5-2", s.flash.clone())));
            on(vec![p.clone(), sure.clone()], false);
            Real::new().scan(&ev);
            assert!(p.borrow().heard == 0 && sure.borrow().heard > 0, "{kind:?} {serial:?}: the YP3 beside it");
        }
        let p = Rc::new(RefCell::new(Player { serial: Some(None), ..Player::new(Kind::Yp3, "5-1", s.flash.clone()) }));
        on(vec![p.clone()], false);
        let mut real = Real::new();
        real.scan(&ev);
        assert_eq!(p.borrow().heard, 0);
        p.borrow_mut().serial = None;
        real.scan(&ev);
        assert!(p.borrow().heard > 0, "its serial read at a second look: its charger is looked at then, not a minute later");
        BENCH.with(|b| *b.borrow_mut() = None);
    }

    /// Two players alike, one named by its port (`usb::PORT_VAR`): the
    /// other hears nothing, whatever is done to the first. Not named, both
    /// are refused.
    #[test]
    fn only_the_named_port() {
        let (all, stands) = shapes();
        let (s, stands, dir) = (all[0].clone(), Rc::new(stands), scratch("port"));
        let package = packages(Kind::Yp3, &all, &dir).remove(0).1;
        let (tx, _rx) = std::sync::mpsc::channel();
        let ev = Sink(tx);
        for (mode, other_first) in [(Mode::Rom, true), (Mode::Rom, false), (Mode::Rockbox, true), (Mode::Stock, false)] {
            let new = |port, mode| {
                let mut p = Player::new(Kind::Yp3, port, s.flash.clone());
                p.mode = mode;
                Rc::new(RefCell::new(p))
            };
            let (mine, other) = (new("5-3.1.1", Mode::Rom), new("5-3.1.2", mode));
            let players = if other_first { vec![other.clone(), mine.clone()] } else { vec![mine.clone(), other.clone()] };
            let on_port = |port| BENCH.with(|b| *b.borrow_mut() = Some(Bench { players: players.clone(), port, data: dir.join("data"), stands: stands.clone(), brakes_off: false }));
            on_port(None);
            let e = Real::new().run(flash(Kind::Yp3, package.clone(), false), &ev).unwrap_err();
            assert!(e.starts_with("E219"), "{e}");
            assert_eq!((mine.borrow().heard, other.borrow().heard), (0, 0));
            on_port(Some("5-3.1"));
            assert!(Real::new().scan(&ev).is_empty(), "the hub's own port is neither player's");
            on_port(Some("5-3.1.1"));
            let mut real = Real::new();
            assert_eq!(real.scan(&ev).len(), 1);
            assert!(mine.borrow().heard > 0, "its charger was looked at");
            assert_eq!(real.run(flash(Kind::Yp3, package.clone(), false), &ev), Ok(()));
            assert_eq!(mine.borrow().mode, Mode::Rockbox, "found again after the restart");
            assert!(!mine.borrow().writes.is_empty());
            let o = other.borrow();
            assert!(o.heard == 0 && o.writes.is_empty() && o.flash == s.flash && o.mode == mode, "the other player was touched");
        }
        BENCH.with(|b| *b.borrow_mut() = None);
    }
}

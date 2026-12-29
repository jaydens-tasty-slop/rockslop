//! The touch test's first step: does the touch chip answer in download
//! mode, and what does it say it is? Only on a YP3-T28M, whose pins are
//! known (never a guess on another board: a wrong pin would be driven).
//! The host works the chip's I2C controller a register at a time through
//! rockslop's payload; nothing is written to flash, the PMU or the chip,
//! but for the number of the register to read. (Its sleep register, 0xA5, is
//! never written or read: only a reset wakes it.)
//!
//! From Rockbox's YP3 port (GPL-2.0-or-later, github.com/jaydens-tasty-slop/
//! rockbox): the bus set-up and transfers of fmradio-i2c-yp3.c and
//! i2c-regs-yp3.h, the pins and the reset pulse of gpio-yp3.h and
//! touch-yp3.c, the clock gates of system-sl6801.c.

use super::yp3::Yp3;
use crate::err;
use std::time::Duration;

/// The registers, a player's or a test's.
pub trait Regs {
    fn get(&mut self, a: u32) -> Result<u32, String>;
    fn put(&mut self, a: u32, v: u32) -> Result<(), String>;
    fn wait(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

impl Regs for Yp3 {
    fn get(&mut self, a: u32) -> Result<u32, String> {
        self.read32(a)
    }
    fn put(&mut self, a: u32, v: u32) -> Result<(), String> {
        self.write32(a, v).map(drop)
    }
}

/// I2C controller 0: control, command, data out, data in, status.
const I2C: u32 = 0x4008_9000;
const CMD: u32 = I2C + 4;
const TX: u32 = I2C + 8;
const RX: u32 = I2C + 0xc;
const STATUS: u32 = I2C + 0x10;
const RESET: u32 = 1 << 31;
const GO: u32 = 1 << 31;
const START: u32 = 1;
const READ: u32 = 2;
const LAST: u32 = 4;
const STOP: u32 = 8;
const NACK: u32 = 0x8000;
/// Its clock gate's request and acknowledge words, and its clock.
const GATE: (u32, u32, u32) = (0x4008_0078, 0x4008_0068, 1 << 16);
const CLOCK: u32 = 0x4008_00c0;
/// GPIO bank 1: every pin used is there. The bus: 11 and 13; the reset: 6.
const BANK: u32 = 0x4008_1040;
const RST: u32 = 6;
/// The YP3-T28M's touch chip.
const CHIP: u32 = 0x15;

/// What the chip said.
#[derive(Debug, Default, PartialEq)]
pub struct Id {
    /// it answered before its reset pulse
    pub awake: bool,
    /// registers 0xA8 (the chip's id as the player's stock asks for it),
    /// 0xA7 and 0xA6 (its firmware's version, two bytes)
    pub a8: Option<Vec<u8>>,
    pub a7: Option<Vec<u8>>,
    pub a6: Option<Vec<u8>>,
    /// 16 bytes from register 0: a report
    pub report: Option<Vec<u8>>,
}

/// One command; an error if it doesn't end.
fn cmd(r: &mut impl Regs, c: u32) -> Result<(), String> {
    r.put(CMD, GO | c)?;
    for _ in 0..50 {
        if r.get(CMD)? & (GO | c & (START | STOP)) == 0 {
            return Ok(());
        }
    }
    Err(err!(E902, "the touch chip's bus doesn't answer"))
}

/// A byte out; false if nobody took it (the bus is free again then).
fn out(r: &mut impl Regs, byte: u32, c: u32) -> Result<bool, String> {
    r.put(TX, byte)?;
    cmd(r, c)?;
    if r.get(STATUS)? & NACK == 0 {
        return Ok(true);
    }
    r.put(STATUS, NACK)?;
    cmd(r, STOP)?;
    Ok(false)
}

/// `n` bytes from register `reg` on; None if the chip doesn't answer.
/// Never over its sleep register: reading that alone puts it to sleep until
/// the next reset (seen on the real one).
fn read(r: &mut impl Regs, reg: u32, n: usize) -> Result<Option<Vec<u8>>, String> {
    assert!(!(reg..reg + n as u32).contains(&0xa5));
    if !out(r, CHIP << 1, START)? || !out(r, reg, STOP)? || !out(r, CHIP << 1 | 1, START)? {
        return Ok(None);
    }
    let mut v = Vec::with_capacity(n);
    for i in 1..=n {
        cmd(r, if i == n { READ | LAST | STOP } else { READ })?;
        v.push(r.get(RX)? as u8);
    }
    Ok(Some(v))
}

/// A pad's words: mux, direction and the two pull words, with its field in
/// each for the use here.
fn pad(n: u32, mux: u32, dir: u32, pull: u32) -> [(u32, u32, u32); 4] {
    let two = |at: u32, v: u32| (BANK + at + 4 * (n / 16), 3 << (2 * (n % 16)), v << (2 * (n % 16)));
    [two(0x14, dir), two(0x24, pull), two(0x2c, 0), (BANK + 4 * (n / 8), 0xf << (4 * (n % 8)), mux << (4 * (n % 8)))]
}

/// Set the bus up, ask the chip, pulse its reset, ask again; every pad,
/// clock and gate is put back as it was, whatever happened.
pub fn ask(r: &mut impl Regs) -> Result<Id, String> {
    let gate_on = |r: &mut dyn FnMut(u32) -> Result<u32, String>| -> Result<bool, String> { Ok(r(GATE.0)? & GATE.2 != 0 && r(GATE.1)? & GATE.2 != 0) };
    let was_on = gate_on(&mut |a| r.get(a))?;
    let clock = r.get(CLOCK)?;
    // the direction before the mux, and the other way round after
    let set: Vec<_> = [pad(11, 3, 1, 2), pad(13, 3, 1, 2), pad(RST, 1, 0, 0)].concat();
    let mut was = Vec::new();
    for &(a, mask, _) in &set {
        was.push((a, mask, r.get(a)? & mask));
    }
    let mut ctrl = None;
    let got = (|| {
        if !was_on {
            for a in [GATE.0, GATE.1] {
                let v = r.get(a)?;
                r.put(a, v | GATE.2)?;
            }
            if !(0..50).any(|_| gate_on(&mut |a| r.get(a)).unwrap_or(false)) {
                return Err(err!(E902, "the touch chip's bus has no clock"));
            }
        }
        r.put(CLOCK, clock | 1)?;
        ctrl = Some(r.get(I2C)?);
        // (the reset pin's level first: high, the chip runs)
        r.put(BANK + 0x34, 1 << RST)?;
        for &(a, mask, v) in &set {
            let now = r.get(a)?;
            r.put(a, now & !mask | v)?;
        }
        let c = r.get(I2C)?;
        r.put(I2C, c | RESET)?;
        if !(0..50).any(|_| r.get(I2C).is_ok_and(|c| c & RESET == 0)) {
            return Err(err!(E902, "the touch chip's bus doesn't come out of its reset"));
        }
        r.put(STATUS, 0xc000)?;
        // 24 MHz / 2^9: 47 kHz, as the player's stock has it
        let c = r.get(I2C)?;
        r.put(I2C, c & !0xf | 8)?;
        r.wait(50);
        let awake = read(r, 0xa8, 1)?.is_some();
        r.put(BANK + 0x38, 1 << RST)?;
        r.wait(30);
        r.put(BANK + 0x34, 1 << RST)?;
        r.wait(200);
        Ok(Id { awake, a8: read(r, 0xa8, 1)?, a7: read(r, 0xa7, 1)?, a6: read(r, 0xa6, 2)?, report: read(r, 0, 16)? })
    })();
    // all of it, the first error last
    let mut back = Ok(());
    let mut keep = |e: Result<(), String>| back = std::mem::replace(&mut back, Ok(())).and(e);
    keep(r.put(BANK + 0x34, 1 << RST));
    for &(a, mask, v) in was.iter().rev() {
        keep(r.get(a).and_then(|now| r.put(a, now & !mask | v)));
    }
    if let Some(c) = ctrl {
        keep(r.put(I2C, c & !RESET));
    }
    keep(r.put(CLOCK, clock));
    if !was_on {
        for a in [GATE.1, GATE.0] {
            keep(r.get(a).and_then(|v| r.put(a, v & !GATE.2)));
        }
    }
    got.and_then(|id| back.map(|_| id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// The registers, the controller and a touch chip on its bus.
    #[derive(Default)]
    struct Fake {
        w: HashMap<u32, u32>,
        /// the chip has power
        power: bool,
        /// register pointer; whether the bus is in a read of it
        at: u32,
        fresh: bool,
        reading: bool,
        status: u32,
        rx: u32,
        tx: u32,
        /// the reset pin's levels, and the bytes the chip took
        pulses: Vec<bool>,
        took: Vec<u32>,
        ended: usize,
    }

    impl Fake {
        fn at(&self, a: u32) -> u32 {
            self.w.get(&a).copied().unwrap_or(0)
        }
        fn command(&mut self, c: u32) {
            let up = self.pulses.last().is_none_or(|l| *l);
            // the bus works only with its clock, its pads and a rate
            let pads = self.at(BANK + 4) & 0x00f0_f000 == 0x0030_3000 && self.at(BANK + 0x14) & 0x0cc0_0000 == 0x0440_0000;
            assert!(pads && self.at(CLOCK) & 1 != 0 && self.at(I2C) & 0xf == 8);
            if c & START != 0 {
                assert_eq!(self.tx >> 1, CHIP);
                self.reading = self.tx & 1 != 0;
                self.fresh = !self.reading;
                self.status = if self.power && up { 0 } else { NACK };
            } else if c & READ != 0 {
                assert!(self.reading);
                self.rx = match self.at {
                    0xa8 => 0x11,
                    0xa7 => 0xb6,
                    a => a & 0xff,
                };
                self.at += 1;
            } else if self.status & NACK == 0 {
                assert!(self.fresh, "one byte written: the register's number");
                self.fresh = false;
                self.at = self.tx;
                self.took.push(self.tx);
            }
            self.ended += (c & STOP != 0) as usize;
        }
    }

    impl Regs for Fake {
        fn get(&mut self, a: u32) -> Result<u32, String> {
            if (I2C..I2C + 0x20).contains(&a) {
                assert!(self.at(GATE.0) & self.at(GATE.1) & GATE.2 != 0, "its clock gate is off");
            }
            Ok(match a {
                STATUS => self.status,
                RX => self.rx,
                CMD => 0,
                a => self.at(a),
            })
        }
        fn put(&mut self, a: u32, v: u32) -> Result<(), String> {
            match a {
                CMD => self.command(v),
                TX => self.tx = v,
                STATUS => self.status &= !v,
                I2C => drop(self.w.insert(a, v & !RESET)),
                a if a == BANK + 0x34 => self.pulses.push(true),
                a if a == BANK + 0x38 => self.pulses.push(false),
                a => {
                    let ok = [GATE.0, GATE.1, CLOCK].contains(&a) || (BANK..BANK + 0x34).contains(&a) && a != BANK + 0x10;
                    assert!(ok, "a write to {a:#x}");
                    self.w.insert(a, v);
                }
            }
            Ok(())
        }
        fn wait(&mut self, _: u64) {}
    }

    #[test]
    fn the_chip_is_asked_and_all_is_put_back() {
        for (power, gate) in [(true, false), (true, true), (false, false)] {
            let mut f = Fake { power, ..Default::default() };
            for i in 0..13 {
                f.w.insert(BANK + 4 * i, 0xf0f0_9753 ^ i << 7);
            }
            f.w.insert(CLOCK, 0x30);
            let bit = if gate { GATE.2 } else { 0 };
            f.w.insert(GATE.0, 0x8 | bit);
            f.w.insert(GATE.1, 0x8 | bit);
            f.w.insert(I2C, 6);
            let was = f.w.clone();
            let id = ask(&mut f).unwrap();
            assert!(f.w == was, "every register as it was");
            assert_eq!(f.pulses, [true, false, true, true], "one pulse, and it ends high");
            assert_eq!(id.awake, power);
            if power {
                assert_eq!((id.a8, id.a7, id.a6), (Some(vec![0x11]), Some(vec![0xb6]), Some(vec![0xa6, 0xb6])));
                assert_eq!(id.report, Some((0..16).collect()));
                assert_eq!(f.took, [0xa8, 0xa8, 0xa7, 0xa6, 0], "nothing written but registers' numbers");
            } else {
                assert_eq!(id, Id::default());
                assert_eq!(f.ended, 5, "each try leaves the bus free");
            }
        }
    }

    /// The one question on a real YP3-T28M in download mode, on the port
    /// named, if its partition table says that's what it is.
    /// `ROCKSLOP_USB_PORT=... cargo test --release --lib a_real_touch_chip -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_real_touch_chip() {
        use crate::device::{board, usb, yp3, Kind};
        let port = usb::only_port().expect("ROCKSLOP_USB_PORT, the one player's");
        let _l = crate::device::real::dev_lock(Kind::Yp3).unwrap();
        let mut y = Yp3::open().unwrap();
        let id = board::from_probe(Kind::Yp3, &y.read_sector(yp3::TABLE).unwrap(), &[]);
        assert_eq!(id.boards, [board::Board::Yp3T28m], "{port}: {}", id.why);
        let pmu = |y: &mut Yp3| -> Vec<u32> { [0x03, 0x2c].map(|i| y.pmu_read(i).unwrap()).to_vec() };
        println!("{port}: {}; PMU 03, 2c: {:02x?}", id.why, pmu(&mut y));
        println!("{:02x?}", ask(&mut y));
    }
}

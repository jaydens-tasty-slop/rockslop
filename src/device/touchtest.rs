//! Touch chips in download mode. The touch test's first step: does the
//! YP3-T28M's answer there, and what does it say it is? And for triage, the
//! chip behind the YP3-B27's touch keys. Each only with its own board's
//! pins, as the clean room gave them (never a guess: a wrong pin would be
//! driven).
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
use super::{KeyGot, KeyInput, KEY_TOUCH};
use crate::err;
use std::time::{Duration, Instant};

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
/// The YP3-B27's touch key chip (F-0334), and its register with the keys
/// touched. Nothing else is asked of it, and nothing is set up in it: what
/// its other registers do when read isn't known.
const KEYS: u32 = 0x2c;
const TOUCHED: u32 = 0x31;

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

/// `n` bytes from register `reg` of `chip` on; None if it doesn't answer.
/// Never over its sleep register: reading that alone puts it to sleep until
/// the next reset (seen on the real one).
fn read(r: &mut impl Regs, chip: u32, reg: u32, n: usize) -> Result<Option<Vec<u8>>, String> {
    assert!(!(reg..reg + n as u32).contains(&0xa5));
    if !out(r, chip << 1, START)? || !out(r, reg, STOP)? || !out(r, chip << 1 | 1, START)? {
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

/// Ask the YP3-T28M's chip, pulse its reset, ask again.
pub fn ask(r: &mut impl Regs) -> Result<Id, String> {
    // 24 MHz / 2^9: 47 kHz, as the player's stock has it
    on_bus(r, true, 8, |r| {
        let awake = read(r, CHIP, 0xa8, 1)?.is_some();
        r.put(BANK + 0x38, 1 << RST)?;
        r.wait(30);
        r.put(BANK + 0x34, 1 << RST)?;
        r.wait(200);
        Ok(Id { awake, a8: read(r, CHIP, 0xa8, 1)?, a7: read(r, CHIP, 0xa7, 1)?, a6: read(r, CHIP, 0xa6, 2)?, report: read(r, CHIP, 0, 16)? })
    })
}

/// How one touch key went.
#[derive(Clone, Debug, PartialEq)]
pub struct Touch {
    pub key: &'static str,
    pub got: KeyGot,
    /// each reading that differed from the one before: the two bytes
    pub reads: Vec<[u8; 2]>,
}

/// The touch key chip, as found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keys {
    /// its two bytes with nothing touched; None: no answer
    pub rest: Option<[u8; 2]>,
    pub keys: Vec<Touch>,
}

/// Whether a touch key chip answers as the YP3-B27's, and what it says as
/// the user touches each of `KEY_TOUCH` once (`said`: seconds left for a
/// key, and the user's answer if there is one). Its power is as found: no
/// answer may only mean that it has none in download mode.
pub fn keys(r: &mut impl Regs, secs: u32, mut said: impl FnMut(usize, u32) -> Option<KeyInput>, mut got: impl FnMut(KeyGot)) -> Result<Keys, String> {
    // 24 MHz / 2^8: 94 kHz
    on_bus(r, false, 7, |r| {
        let two = |r: &mut _| -> Result<Option<[u8; 2]>, String> { Ok(read(r, KEYS, TOUCHED, 2)?.map(|v| [v[0], v[1]])) };
        let Some(rest) = two(r)? else { return Ok(Keys::default()) };
        let mut keys = Vec::new();
        for (k, key) in KEY_TOUCH.into_iter().enumerate() {
            let (start, mut last, mut reads, mut on, mut off) = (Instant::now(), rest, Vec::new(), 0, 0);
            let how = loop {
                let gone = start.elapsed().as_secs() as u32;
                match said(k, secs.saturating_sub(gone)) {
                    Some(KeyInput::NotOnPlayer) => break KeyGot::NotOnPlayer,
                    Some(KeyInput::NothingSeen | KeyInput::NoMore) => break KeyGot::NothingSeen,
                    _ if gone >= secs => break if on >= 2 { KeyGot::Seen } else { KeyGot::NothingSeen },
                    _ => {}
                }
                // (one that stops answering says nothing of the key)
                let Some(now) = two(r)? else { continue };
                if now != last {
                    reads.push(now);
                    last = now;
                }
                // the second byte is the keys: two readings, then two without
                if now[1] != rest[1] {
                    (on, off) = (on + 1, 0);
                } else {
                    off += 1;
                    if on >= 2 && off >= 2 {
                        break KeyGot::Seen;
                    }
                }
            };
            got(how);
            keys.push(Touch { key, got: how, reads });
        }
        Ok(Keys { rest: Some(rest), keys })
    })
}

impl Keys {
    /// For the kit: a line, and the readings key by key.
    pub fn say(&self) -> (String, String) {
        let hex = |b: &[u8; 2]| format!("{:02x}{:02x}", b[0], b[1]);
        let Some(rest) = &self.rest else {
            let s = "no answer at I2C 0x2C in download mode (no such chip, or no power there)".to_string();
            return (s.clone(), s + "\n");
        };
        let mut line = vec![format!("a chip answers at I2C 0x2C, at rest {}", hex(rest))];
        let mut all = format!("rest     {}\n", hex(rest));
        for t in &self.keys {
            let how = match t.got {
                KeyGot::Seen => String::new(),
                KeyGot::NotOnPlayer => " not on this player".into(),
                KeyGot::NothingSeen | KeyGot::Touch => " touched, nothing seen".into(),
            };
            let mut keys: Vec<String> = t.reads.iter().filter(|b| b[1] != rest[1]).map(|b| format!("{:02x}", b[1])).collect();
            keys.dedup();
            let name = t.key.to_lowercase();
            line.push(if how.is_empty() { format!("{name} {}", keys.join("/")) } else { format!("{name}:{how}") });
            all += &format!("{name:<8} {}{how}\n", t.reads.iter().map(hex).collect::<Vec<_>>().join(" "));
        }
        (line.join(", "), all)
    }
}

/// Set the bus up at a rate and `work` on it; every pad, clock and gate is
/// put back as it was, whatever happened. `reset`: with the YP3-T28M's reset
/// pin, which is another thing on other boards (the YP3-B27's key light).
fn on_bus<R: Regs, T>(r: &mut R, reset: bool, rate: u32, work: impl FnOnce(&mut R) -> Result<T, String>) -> Result<T, String> {
    let gate_on = |r: &mut dyn FnMut(u32) -> Result<u32, String>| -> Result<bool, String> { Ok(r(GATE.0)? & GATE.2 != 0 && r(GATE.1)? & GATE.2 != 0) };
    let was_on = gate_on(&mut |a| r.get(a))?;
    let clock = r.get(CLOCK)?;
    // the bus's two pads, first as plain inputs with the full pull-up, for a
    // look whether anything holds a line low
    let (mux, dir, b) = (BANK + 4, BANK + 0x14, BANK + 0x2c);
    for n in [11, 13] {
        let (m, d) = (r.get(mux)? >> (4 * (n % 8)) & 0xf, r.get(dir)? >> (2 * n) & 3);
        // (free, analog or off, or the I2C controller's already)
        if !matches!(m, 0 | 3 | 0xf) || m == 0 && d != 0 {
            return Err(err!(E902, "GPIO1.{n} serves something else, so the touch chip's bus is left alone"));
        }
    }
    let lines = 1 << 11 | 1 << 13;
    let look: Vec<_> = [11, 13].into_iter().flat_map(|n| {
        let [d, a, _, m] = pad(n, 0, 0, 2);
        [d, a, (b, 3 << (2 * n), 2 << (2 * n)), m]
    }).collect();
    // then the controller's. Direction code 1 (the YP3-T28M's; its meaning
    // isn't known) only once they are: a plain pad with it might drive its
    // line. The touch keys' read does without it, as most boards' tuner on
    // the same pads
    let mut set: Vec<_> = [11, 13].into_iter().flat_map(|n| {
        let [d, a, b, m] = pad(n, 3, reset as u32, 2);
        [a, b, m, d]
    }).collect();
    if reset {
        set.extend(pad(RST, 1, 0, 0));
    }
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
        for &(a, mask, v) in &look {
            let now = r.get(a)?;
            r.put(a, now & !mask | v)?;
        }
        r.wait(5);
        let low = !r.get(BANK + 0x10)? & lines;
        if low != 0 {
            let which = [(11, "SDA"), (13, "SCL")].into_iter().filter(|(n, _)| low >> n & 1 != 0).map(|(_, s)| s).collect::<Vec<_>>().join(" and ");
            return Err(err!(E902, "the touch chip's bus is held low ({which}), so nothing was asked"));
        }
        // the controller is reset before it gets the pads
        let c = r.get(I2C)?;
        r.put(I2C, c | RESET)?;
        if !(0..50).any(|_| r.get(I2C).is_ok_and(|c| c & RESET == 0)) {
            return Err(err!(E902, "the touch chip's bus doesn't come out of its reset"));
        }
        r.put(STATUS, 0xc000)?;
        let c = r.get(I2C)?;
        r.put(I2C, c & !0xf | rate)?;
        // (the reset pin's level first: high, the chip runs)
        if reset {
            r.put(BANK + 0x34, 1 << RST)?;
        }
        for &(a, mask, v) in &set {
            let now = r.get(a)?;
            r.put(a, now & !mask | v)?;
        }
        r.wait(50);
        work(r)
    })();
    // all of it, the first error last
    let mut back = Ok(());
    let mut keep = |e: Result<(), String>| back = std::mem::replace(&mut back, Ok(())).and(e);
    if reset {
        keep(r.put(BANK + 0x34, 1 << RST));
    }
    // (no direction while a pad's function changes: see above)
    if ctrl.is_some() {
        for &(a, mask, _) in was.iter().filter(|w| w.0 == dir) {
            keep(r.get(a).and_then(|now| r.put(a, now & !mask)));
        }
    }
    for &(a, mask, v) in was.iter().filter(|w| w.0 != dir).chain(was.iter().filter(|w| w.0 == dir)) {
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
    got.and_then(|t| back.map(|_| t))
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
        /// lines of the bus that something holds low
        held: u32,
        /// the YP3-B27's chip instead: its readings, one after the other
        keys: Option<std::collections::VecDeque<u8>>,
    }

    impl Fake {
        fn at(&self, a: u32) -> u32 {
            self.w.get(&a).copied().unwrap_or(0)
        }
        fn command(&mut self, c: u32) {
            let up = self.pulses.last().is_none_or(|l| *l);
            // the bus works only with its clock, its pads and a rate
            let dir = if self.keys.is_some() { 0 } else { 0x0440_0000 };
            let pads = self.at(BANK + 4) & 0x00f0_f000 == 0x0030_3000 && self.at(BANK + 0x14) & 0x0cc0_0000 == dir;
            assert!(pads && self.at(CLOCK) & 1 != 0 && self.at(I2C) & 0xf == if self.keys.is_some() { 7 } else { 8 });
            if c & START != 0 {
                assert_eq!(self.tx >> 1, if self.keys.is_some() { KEYS } else { CHIP });
                self.reading = self.tx & 1 != 0;
                self.fresh = !self.reading;
                self.status = if self.power && up { 0 } else { NACK };
            } else if c & READ != 0 {
                assert!(self.reading);
                self.rx = match self.at {
                    0x32 if self.keys.is_some() => self.keys.as_mut().unwrap().pop_front().unwrap_or(0) as u32,
                    0x31 if self.keys.is_some() => 0x55,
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
                // plain inputs with the full pull-up
                a if a == BANK + 0x10 => {
                    let up = self.at(BANK + 4) & 0x00f0_f000 == 0 && self.at(BANK + 0x24) & self.at(BANK + 0x2c) & 0x0cc0_0000 == 0x0880_0000;
                    assert!(up);
                    !self.held & 0x2800
                }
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
                    // never a plain pad with a direction: it might drive
                    for n in [11, 13] {
                        assert!(self.at(BANK + 4) >> (4 * (n - 8)) & 0xf != 0 || self.at(BANK + 0x14) >> (2 * n) & 3 == 0, "GPIO1.{n} an output");
                    }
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
            // the bus's pads off, with a direction left in one
            f.w.insert(BANK + 4, 0xf0f0_f757);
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

    /// The YP3-B27's touch keys: only their register is read, the key
    /// light's pin (the other board's reset) is left alone, and a chip
    /// without power is no error.
    #[test]
    fn touch_keys_are_read_one_by_one() {
        let base = |keys: Option<&[u8]>| {
            let mut f = Fake { power: keys.is_some(), keys: Some(keys.unwrap_or(&[]).iter().copied().collect()), ..Default::default() };
            for i in 0..13 {
                f.w.insert(BANK + 4 * i, 0xf0f0_9753 ^ i << 7);
            }
            // the bus's pads off, with a direction left in one
            f.w.insert(BANK + 4, 0xf0f0_f757);
            f.w.insert(CLOCK, 0x30);
            f.w.insert(GATE.0, 8);
            f.w.insert(GATE.1, 8);
            f.w.insert(I2C, 6);
            f
        };
        // rest; Up; Down, with a flicker; Left touches two; Right: the user
        // says nothing came; Centre and Menu; Back isn't there
        let play = [0, 0, 4, 4, 4, 0, 0, 1, 0, 1, 1, 0, 0, 2, 6, 6, 0, 0, 8, 8, 0, 0, 0x20, 0x20, 0, 0];
        let mut f = base(Some(&play));
        let was = f.w.clone();
        let mut heard = Vec::new();
        let say = |k: usize, _| match KEY_TOUCH[k] {
            "RIGHT" => Some(KeyInput::NothingSeen),
            "BACK" => Some(KeyInput::NotOnPlayer),
            _ => None,
        };
        let k = keys(&mut f, 20, say, |g| heard.push(g)).unwrap();
        assert!(f.w == was && f.pulses.is_empty(), "every register as it was, and no pulse");
        assert!(f.took.iter().all(|r| *r == TOUCHED), "nothing else asked for or written");
        use KeyGot::*;
        assert_eq!(heard, [Seen, Seen, Seen, NothingSeen, Seen, Seen, NotOnPlayer]);
        let (line, all) = k.say();
        println!("{line}\n{all}");
        assert_eq!(line, "a chip answers at I2C 0x2C, at rest 5500, up 04, down 01, left 02/06, right: touched, nothing seen, centre 08, menu 20, back: not on this player");
        assert!(all.contains("left     5502 5506 5500\n"));
        // a line held low: nothing is sent
        for held in [1 << 11, 1 << 13] {
            let mut f = Fake { held, ..base(Some(&play)) };
            let was = f.w.clone();
            let e = keys(&mut f, 20, |_, _| panic!("asked"), |_| panic!("asked")).unwrap_err();
            assert!(e.contains(if held == 1 << 11 { "low (SDA)" } else { "low (SCL)" }) && f.w == was && f.ended == 0 && f.took.is_empty(), "{e}");
        }
        // a pad in use: not touched
        let mut f = base(Some(&play));
        f.w.insert(BANK + 4, 0xf0f0_c7d7);
        let was = f.w.clone();
        assert!(keys(&mut f, 20, |_, _| None, |_| ()).unwrap_err().contains("GPIO1.11 serves something else") && f.w == was);
        // no power, or no such chip: nobody is asked for a key
        let mut f = base(None);
        let was = f.w.clone();
        let k = keys(&mut f, 20, |_, _| panic!("asked"), |_| panic!("asked")).unwrap();
        assert!(k == Keys::default() && f.w == was);
        assert!(k.say().0.starts_with("no answer at I2C 0x2C"));
    }

    /// What the touch keys' read must leave as it was, on a real player: run
    /// before and after a triage, and compare. It only reads.
    #[test]
    #[ignore]
    fn a_real_players_pads() {
        use crate::device::{usb, Kind};
        usb::only_port().expect("ROCKSLOP_USB_PORT, the one player's");
        let _l = crate::device::real::dev_lock(Kind::Yp3).unwrap();
        let mut y = Yp3::open().unwrap();
        for a in (0..0x34).step_by(4).map(|o| BANK + o).chain([GATE.0, GATE.1, CLOCK]) {
            println!("{a:08x} {:08x}", y.read32(a).unwrap());
        }
        println!("PMU 17 {:02x}", y.pmu_read(0x17).unwrap());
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

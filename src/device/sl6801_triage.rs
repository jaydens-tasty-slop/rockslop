//! Triage on the SL6801 (the YP3 family), from download mode, through
//! rockslop's payload: a snapshot of registers that tell a board's wiring
//! and set-up apart, and a key capture while the user presses each key.
//! Addresses and recipes from the YP3 port (docs/hardware.md, the port's
//! gpio/adc drivers; yp3-a, 2026-12-14). The snapshot only reads; the key
//! capture also switches the key ladder's ADC on (clock gate, ADC block,
//! the GPIO3.0 pad to analog), as Rockbox does at start-up, and probes
//! GPIO3.12 as a plain input with its pull-up and pull-down in turn (as
//! the YP3's Left/Right scan does), putting its mux, dir and pulls back
//! after: registers in the SoC, never flash or the PMU. On a player with the
//! YP3-S's or YP3-A's keys it looks at GPIO1.6 the same way: the card detect.

use super::yp3::Yp3;
use std::fmt::Write;
use std::time::{Duration, Instant};

/// Clock gates: request words from 0x40080070, acknowledge words from
/// 0x40080060, one bit per gate id.
fn gate(id: u32) -> (u32, u32, u32) {
    (0x4008_0070 + 4 * (id / 32), 0x4008_0060 + 4 * (id / 32), 1 << (id % 32))
}
const GATE_ADC: u32 = 0x54;
const GATE_TRIM: u32 = 0x58;
const GATE_LCD: u32 = 0x5c;

/// GPIO bank `b`'s registers: mux (4 bits a pad) at +0x00..0x10, levels
/// at +0x10, pull fields A and B (2 bits a pad) at +0x24 and +0x2c.
fn bank(b: u32) -> u32 {
    0x4008_1000 + 0x40 * b
}

/// GPIO bank `b`'s pad levels.
fn gpio_in(b: u32) -> u32 {
    bank(b) + 0x10
}
const ADC: u32 = 0x4009_6000;
/// ADC channel 1's sample: the key ladder on GPIO3.0, on every SL6801
/// board known.
pub(super) const ADC_KEYS: u32 = ADC + 0x34;

/// Plain register blocks, read word by word: (name, start, end, clock
/// gate if it needs one, words to skip).
const BLOCKS: &[(&str, u32, u32, Option<u32>, &[u32])] = &[
    ("clock and reset", 0x4008_0000, 0x4008_0100, None, &[]),
    ("GPIO banks 0-3 (mux, levels, dir, pulls)", 0x4008_1000, 0x4008_1100, None, &[]),
    ("GPIO pad enables", 0x4008_1400, 0x4008_1420, None, &[]),
    ("trim (efuse)", 0x4009_9000, 0x4009_9040, Some(GATE_TRIM), &[]),
    // +0x30 is the data FIFO: a read would pop it
    ("LCD controller", 0x4009_5000, 0x4009_5048, Some(GATE_LCD), &[0x4009_5030]),
    ("ADC", ADC, ADC + 0x80, Some(GATE_ADC), &[]),
];

fn gate_on(y: &mut Yp3, id: u32) -> Result<bool, String> {
    let (req, ack, bit) = gate(id);
    Ok(y.read32(req)? & bit != 0 && y.read32(ack)? & bit != 0)
}

fn block(y: &mut Yp3, out: &mut String, name: &str, lo: u32, hi: u32, skip: &[u32]) -> Result<(), String> {
    let _ = writeln!(out, "\n# {name}");
    for row in (lo..hi).step_by(16) {
        let _ = write!(out, "0x{row:08x}:");
        for a in (row..(row + 16).min(hi)).step_by(4) {
            if skip.contains(&a) {
                let _ = write!(out, " --------");
            } else {
                let _ = write!(out, " {:08x}", y.read32(a)?);
            }
        }
        out.push('\n');
    }
    Ok(())
}

/// The PMU's registers and the SoC blocks above, as text. A gated block
/// whose clock is off is noted, not read (what an ungated read does is
/// unknown).
pub fn snapshot(y: &mut Yp3, progress: &mut dyn FnMut(f32)) -> Result<String, String> {
    let mut out = String::from("# SL6801 registers in download mode, read by rockslop (read only)\n\n# PMU (indexed, through the bridge)\n");
    // a sweep past 0x47 is untested: stop after a run of failed reads
    let mut failed = 0;
    for i in 0..0x80u32 {
        match y.pmu_read(i) {
            Ok(v) => {
                failed = 0;
                let _ = writeln!(out, "PMU[0x{i:02x}] = 0x{v:02x}");
            }
            Err(e) => {
                failed += 1;
                let _ = writeln!(out, "PMU[0x{i:02x}] = ({e})");
                if failed == 8 {
                    let _ = writeln!(out, "# eight failed reads in a row: the sweep stops here");
                    break;
                }
            }
        }
        progress(i as f32 / 0x80 as f32 * 0.5);
    }
    for (k, &(name, lo, hi, g, skip)) in BLOCKS.iter().enumerate() {
        if let Some(id) = g {
            if !gate_on(y, id)? {
                let _ = writeln!(out, "\n# {name}: clock gate 0x{id:02x} off, not read");
                continue;
            }
        }
        block(y, &mut out, name, lo, hi, skip)?;
        progress(0.5 + (k + 1) as f32 / BLOCKS.len() as f32 * 0.5);
    }
    Ok(out)
}

/// Turn the ADC on for the key ladder: its clock gate, the block as the
/// port's adc driver sets it up (channel 1 only), then GPIO3.0 to analog
/// (mux 0xf, low, dir 0, no pull). False if the gate never acknowledges.
pub fn ladder_on(y: &mut Yp3) -> Result<bool, String> {
    let (req, ack, bit) = gate(GATE_ADC);
    if !gate_on(y, GATE_ADC)? {
        let r = y.read32(req)?;
        y.write32(req, r | bit)?;
        let k = y.read32(ack)?;
        y.write32(ack, k | bit)?;
        let t0 = Instant::now();
        while y.read32(ack)? & bit == 0 {
            if t0.elapsed() > Duration::from_millis(200) {
                return Ok(false);
            }
        }
    }
    std::thread::sleep(Duration::from_micros(50));
    y.write32(ADC, 0x8018_0000)?;
    for off in [0x04, 0x0c, 0x10, 0x18] {
        y.write32(ADC + off, 0)?;
    }
    let c = y.read32(ADC)?;
    y.write32(ADC, c | 1 << 1)?;
    for ch in 0..10 {
        y.write32(ADC + 0x20 + ch * 0x10, if ch == 1 { 0x0fff_0030 } else { 0 })?;
    }
    std::thread::sleep(Duration::from_millis(5));
    y.write32(ADC + 0x04, 0xa800)?;
    // GPIO3.0: mux word bits 3:0, output latch low, dir and both pull
    // fields bits 1:0
    let bank = 0x4008_10c0;
    let set = |y: &mut Yp3, a: u32, mask: u32, v: u32| -> Result<(), String> {
        let w = y.read32(a)?;
        y.write32(a, (w & !mask) | v).map(|_| ())
    };
    set(y, bank, 0xf, 0xf)?;
    y.write32(bank + 0x38, 1)?;
    for off in [0x14, 0x24, 0x2c] {
        set(y, bank + off, 3, 0)?;
    }
    Ok(true)
}

/// The pull probe: the pads probed (if plain, mux 0), and their pull
/// words as found, with the pull-up and pull-down set. A key to ground
/// reads low with the pull-up; one to the supply (the YP3's Left), high
/// with the pull-down. A pad with no pull of its own floats in download
/// mode, and shows neither.
pub struct Pulls {
    /// the pads probed, a mask per bank
    pub mask: [u32; 4],
    /// (address, as found, pull-up, pull-down) for each word that changes
    words: Vec<(u32, u32, u32, u32)>,
    /// (address, as found, for the probe): the mux and dir words that make
    /// the probed pads plain inputs, set once and put back after
    setup: Vec<(u32, u32, u32)>,
}

/// Pull codes as fields A and B (the YP3 port's gpio driver: up A=2 B=2,
/// down A=1 B=3).
const PULL_UP: (u32, u32) = (2, 2);
const PULL_DOWN: (u32, u32) = (1, 3);

/// The pads probed: (bank, pad). Only GPIO3.12, the family's one known
/// key pad (the YP3's Left and Right; the YP3-A's card detect). Not every
/// plain pad: in download mode the panel's bus, its reset, the speaker
/// amp's enable, the USB strap pads and the card's lines are plain pads
/// too, and flipping their pulls clocks noise into a powered panel
/// controller, buzzes the speaker or drops the USB link (yp3,
/// 2026-12-15, from the port's pin table).
const PROBED: &[(u32, u32)] = &[(3, 12)];

/// Make the probed pads plain inputs, as the port's key scan has them
/// (mux 0, dir 0): in download mode GPIO3.12 is at mux 0xf (analog, or
/// off), where it reads nothing. Only a pad at mux 0 or 0xf: one serving
/// another function is left alone. Returns the pads taken, with their pull
/// words; `pulls_back` puts it all back.
pub fn pulls(y: &mut Yp3) -> Result<Pulls, String> {
    pulls_of(y, PROBED)
}

fn pulls_of(y: &mut Yp3, probed: &[(u32, u32)]) -> Result<Pulls, String> {
    let mut mask = [0u32; 4];
    let (mut words, mut setup) = (Vec::new(), Vec::new());
    for b in 0..4u32 {
        for &(_, n) in probed.iter().filter(|&&(pb, _)| pb == b) {
            let mux = bank(b) + 4 * (n / 8);
            let m = y.read32(mux)?;
            let sh = 4 * (n % 8);
            if !matches!((m >> sh) & 0xf, 0 | 0xf) {
                continue;
            }
            mask[b as usize] |= 1 << n;
            let dir = bank(b) + 0x14 + 4 * (n / 16);
            let d = y.read32(dir)?;
            let dsh = 2 * (n % 16);
            // the direction first, and put back last: a pad that becomes
            // plain while it is still set as an output would drive its line
            setup.push((dir, d, d & !(3 << dsh)));
            setup.push((mux, m, m & !(0xf << sh)));
        }
        for half in 0..2u32 {
            let pads = (mask[b as usize] >> (16 * half)) & 0xffff;
            if pads == 0 {
                continue;
            }
            for (off, pick) in [(0x24u32, 0usize), (0x2c, 1)] {
                let addr = bank(b) + off + 4 * half;
                let was = y.read32(addr)?;
                let set = |v: (u32, u32)| {
                    let f = if pick == 0 { v.0 } else { v.1 };
                    (0..16).filter(|p| pads & 1 << p != 0).fold(was, |w, p| w & !(3 << (2 * p)) | f << (2 * p))
                };
                words.push((addr, was, set(PULL_UP), set(PULL_DOWN)));
            }
        }
    }
    let p = Pulls { mask, words, setup };
    if let Err(e) = p.setup.iter().try_for_each(|&(addr, _, probe)| y.write32(addr, probe).map(drop)) {
        let _ = pulls_back(y, &p);
        return Err(e);
    }
    Ok(p)
}

/// The pulls, dir and mux as found (the reverse order of `pulls`).
pub fn pulls_back(y: &mut Yp3, p: &Pulls) -> Result<(), String> {
    for &(addr, was, _, _) in &p.words {
        y.write32(addr, was)?;
    }
    for &(addr, was, _) in p.setup.iter().rev() {
        y.write32(addr, was)?;
    }
    Ok(())
}

/// The card detect pads, pulled up: GPIO1.6 (the YP3-S's and the YP3-A2's)
/// and GPIO3.12 (the YP3-A's); a card in the slot is taken to pull its
/// board's low (F-0326). A real YP3-A with a card in read low on both, so
/// GPIO1.6 tells nothing until it has been seen high. Only on a player whose keys are one of those
/// three's: on other boards GPIO1.6 is the speaker amplifier's enable or the
/// touch controller's reset. The pads are inputs for it, never outputs, and
/// are put back as they were. None: a pad serves another function, or is an
/// output now, and is left alone.
pub fn card_detect(y: &mut Yp3) -> Result<Option<(bool, bool)>, String> {
    for (b, n) in [(1, 6), (3, 12)] {
        let mux = y.read32(bank(b) + 4 * (n / 8))? >> (4 * (n % 8)) & 0xf;
        if mux == 0 && y.read32(bank(b) + 0x14 + 4 * (n / 16))? >> (2 * (n % 16)) & 3 != 0 {
            return Ok(None);
        }
    }
    let p = pulls_of(y, &[(1, 6), (3, 12)])?;
    let read = p.words.iter().try_for_each(|&(addr, _, up, _)| y.write32(addr, up).map(drop)).and_then(|_| {
        std::thread::sleep(Duration::from_millis(5));
        levels(y)
    });
    pulls_back(y, &p)?;
    let l = read?;
    Ok((p.mask[1] != 0 && p.mask[3] != 0).then_some((l[1] & 1 << 6 == 0, l[3] & 1 << 12 == 0)))
}

/// What that says, for the report.
pub fn card_detect_says(low: Option<(bool, bool)>) -> String {
    let Some((s, a)) = low else { return "not read: a pad serves another function, or is an output".into() };
    let l = |low| if low { "low" } else { "high" };
    format!("GPIO1.6 {}, GPIO3.12 {}, both pulled up (the levels alone: they don't tell a model yet)", l(s), l(a))
}

fn levels(y: &mut Yp3) -> Result<[u32; 4], String> {
    let mut pads = [0; 4];
    for (b, p) in pads.iter_mut().enumerate() {
        *p = y.read32(gpio_in(b as u32))?;
    }
    Ok(pads)
}

/// One sample of everything a key can show: the four banks' pad levels
/// with the plain pads pulled up, then pulled down; the ladder, the PMU's
/// level (0x2a: bit 1 the centre key) and its latched key events (0x31).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Sample {
    pub ms: u32,
    pub pads: [u32; 4],
    pub pads_dn: [u32; 4],
    pub ladder: u32,
    pub pmu2a: u32,
    pub pmu31: u32,
}

pub fn sample(y: &mut Yp3, t0: Instant, ladder: bool, p: &Pulls) -> Result<Sample, String> {
    for &(addr, _, up, _) in &p.words {
        y.write32(addr, up)?;
    }
    let pads = levels(y)?;
    for &(addr, _, _, dn) in &p.words {
        y.write32(addr, dn)?;
    }
    let pads_dn = levels(y)?;
    let ladder = if ladder { y.read32(ADC_KEYS)? & 0xfff } else { 0 };
    let (pmu2a, pmu31) = (y.pmu_read(0x2a)?, y.pmu_read(0x31)?);
    Ok(Sample { ms: t0.elapsed().as_millis() as u32, pads, pads_dn, ladder, pmu2a, pmu31 })
}

/// How far the ladder may wander at rest and still count as idle.
const LADDER_JITTER: u32 = 0x40;

/// The keys at rest: the commonest sample of the rest window, and the pad
/// bits that changed during it (a floating pad: left out of what a press
/// is, pulled up and pulled down).
#[derive(Clone, Copy, Default)]
pub struct Idle {
    pub at: Sample,
    pub noisy: [u32; 4],
    pub noisy_dn: [u32; 4],
}

pub fn idle(rest: &[Sample]) -> Idle {
    let same = |a: &Sample, b: &Sample| a.pads == b.pads && a.pads_dn == b.pads_dn && a.ladder.abs_diff(b.ladder) <= LADDER_JITTER;
    let at = rest.iter().max_by_key(|a| rest.iter().filter(|b| same(a, b)).count()).copied().unwrap_or_default();
    let (mut noisy, mut noisy_dn) = ([0; 4], [0; 4]);
    for s in rest {
        for b in 0..4 {
            noisy[b] |= s.pads[b] ^ at.pads[b];
            noisy_dn[b] |= s.pads_dn[b] ^ at.pads_dn[b];
        }
    }
    Idle { at, noisy, noisy_dn }
}

/// The pads that differ from rest, but for the noisy ones.
fn moved(s: &Sample, i: &Idle) -> ([u32; 4], [u32; 4]) {
    let (mut up, mut dn) = ([0; 4], [0; 4]);
    for b in 0..4 {
        up[b] = (s.pads[b] ^ i.at.pads[b]) & !i.noisy[b];
        dn[b] = (s.pads_dn[b] ^ i.at.pads_dn[b]) & !i.noisy_dn[b];
    }
    (up, dn)
}

/// A key held: a pad (not a noisy one) or the ladder away from rest, or
/// the centre key's level (PMU[0x2a] bit 1). The PMU's key events latch,
/// so they don't end a press.
pub fn away(s: &Sample, i: &Idle) -> bool {
    let (up, dn) = moved(s, i);
    up != [0; 4] || dn != [0; 4] || s.ladder.abs_diff(i.at.ladder) > LADDER_JITTER || (s.pmu2a ^ i.at.pmu2a) & 2 != 0
}

/// What one key did while it was asked for: where the ladder went (None:
/// it stayed at rest) and which way the key pad (GPIO3.12, the YP3's Left
/// and Right) moved: low with the pull-up, high with the pull-down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub ladder: Option<u32>,
    pub pad_up: bool,
    pub pad_dn: bool,
}

impl Press {
    /// "0x433", "ladder at rest pad low".
    pub fn read(&self) -> String {
        let ladder = self.ladder.map_or("ladder at rest".into(), |l| format!("0x{l:03x}"));
        format!("{ladder}{}{}", if self.pad_up { " pad low" } else { "" }, if self.pad_dn { " pad high" } else { "" })
    }
}

/// The key's press from the samples of its step: the ladder's median
/// while held, the pad's movement. None if it was never held (two samples
/// away from rest).
pub fn press(samples: &[Sample], i: &Idle) -> Option<Press> {
    let held: Vec<&Sample> = samples.iter().filter(|s| away(s, i)).collect();
    if held.len() < 2 {
        return None;
    }
    let mut ladder: Vec<u32> = held.iter().map(|s| s.ladder).filter(|l| l.abs_diff(i.at.ladder) > LADDER_JITTER).collect();
    ladder.sort_unstable();
    let pad = |dn: bool| held.iter().any(|s| (if dn { moved(s, i).1 } else { moved(s, i).0 })[3] & PAD_KEYS != 0);
    Some(Press { ladder: ladder.get(ladder.len() / 2).copied().filter(|_| ladder.len() * 2 >= held.len()), pad_up: pad(false), pad_dn: pad(true) })
}

/// GPIO3.12, in bank 3's word.
const PAD_KEYS: u32 = 1 << 12;

/// What changed from rest, in words: pads that went high or low (and
/// under which pull), the ladder's value, the centre key's level.
fn change(s: &Sample, i: &Idle) -> String {
    let mut v = Vec::new();
    let (up, dn) = moved(s, i);
    for (x, now, pull) in [(up, &s.pads, "pulled up"), (dn, &s.pads_dn, "pulled down")] {
        for b in 0..4 {
            for n in 0..32 {
                if x[b] & 1 << n != 0 {
                    v.push(format!("GPIO{b}.{n} {} ({pull})", if now[b] & 1 << n != 0 { "high" } else { "low" }));
                }
            }
        }
    }
    if s.ladder.abs_diff(i.at.ladder) > LADDER_JITTER {
        v.push(format!("ladder 0x{:03x}", s.ladder));
    }
    if s.pmu2a != i.at.pmu2a {
        v.push(format!("PMU[0x2a] 0x{:02x}", s.pmu2a));
    }
    v.join(", ")
}

/// One key of the capture: its name ("up", "other 1"), how it went, and
/// the samples while it was asked for.
pub struct Step {
    pub key: String,
    pub got: crate::device::KeyGot,
    pub samples: Vec<Sample>,
}

/// What each key measures, in a line: Right and Left tell the YP3, YP3-S and
/// YP3-A apart. `looks`: the one model they fit, if they do.
pub fn key_levels(i: &Idle, steps: &[Step], ladder: bool, looks: Option<&str>) -> String {
    use crate::device::KeyGot;
    let mut v = vec![if ladder { format!("at rest 0x{:03x}", i.at.ladder) } else { "the ladder's ADC didn't start".into() }];
    for s in steps.iter().filter(|s| !matches!(s.got, KeyGot::NotOnPlayer | KeyGot::Touch)) {
        let read = press(&s.samples, i).filter(|_| s.got == KeyGot::Seen).map_or("not seen".into(), |p| p.read());
        v.push(format!("{} {read}", s.key));
    }
    v.push(looks.map_or("no one model's".into(), |b| format!("as the {b}'s")));
    v.join(", ")
}

/// The capture as CSV; a summary, key by key; the KEYS fact; and, if the
/// user pressed keys not listed, the OTHER KEYS fact for them to name in
/// the issue.
pub fn report(rest: &[Sample], steps: &[Step], ladder: bool, probed: [u32; 4]) -> (String, String, String, Option<String>) {
    use crate::device::KeyGot;
    let mut csv = String::from("ms,step,gpio0_up,gpio1_up,gpio2_up,gpio3_up,gpio0_down,gpio1_down,gpio2_down,gpio3_down,ladder,pmu2a,pmu31\n");
    let all = std::iter::once(("rest", rest)).chain(steps.iter().map(|st| (st.key.as_str(), st.samples.as_slice())));
    for (step, ss) in all {
        for s in ss {
            let (u, d) = (s.pads, s.pads_dn);
            let _ = writeln!(csv, "{},{step},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:03x},{:02x},{:02x}", s.ms, u[0], u[1], u[2], u[3], d[0], d[1], d[2], d[3], s.ladder, s.pmu2a, s.pmu31);
        }
    }
    let i = idle(rest);
    let at = i.at;
    let mut sum = String::from("# Key capture: rockslop asked for each key in turn, then for keys not listed\n");
    let _ = writeln!(
        sum,
        "# pads probed as plain inputs, pulled up, then down (GPIO3.12 only, unless it serves another function): 0x{:08x} 0x{:08x} 0x{:08x} 0x{:08x}; a key on another pad with no pull of its own doesn't show",
        probed[0], probed[1], probed[2], probed[3]
    );
    let _ = writeln!(
        sum,
        "rest: gpio pulled up 0x{:08x} 0x{:08x} 0x{:08x} 0x{:08x}, pulled down 0x{:08x} 0x{:08x} 0x{:08x} 0x{:08x}, ladder {}, PMU[0x2a] 0x{:02x}, PMU[0x31] 0x{:02x}",
        at.pads[0],
        at.pads[1],
        at.pads[2],
        at.pads[3],
        at.pads_dn[0],
        at.pads_dn[1],
        at.pads_dn[2],
        at.pads_dn[3],
        if ladder { format!("0x{:03x}", at.ladder) } else { "off (the ADC didn't start)".into() },
        at.pmu2a,
        at.pmu31
    );
    if i.noisy != [0; 4] || i.noisy_dn != [0; 4] {
        let _ = writeln!(sum, "# pads that changed at rest, left out: pulled up {:08x?}, pulled down {:08x?}", i.noisy, i.noisy_dn);
    }
    let (mut seen, mut none, mut missed, mut touch, mut others) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), 0);
    let mut latched = at.pmu31;
    for st in steps {
        let what = match st.got {
            KeyGot::Seen => {
                // the press: the commonest state of the run away from rest
                let run: Vec<&Sample> = st.samples.iter().filter(|s| away(s, &i)).collect();
                let mid = run.iter().max_by_key(|a| run.iter().filter(|b| change(b, &i) == change(a, &i)).count()).copied();
                let (a, b) = (run.first().map_or(0, |s| s.ms), run.last().map_or(0, |s| s.ms));
                format!("{} ({:.2} s held)", mid.map(|m| change(m, &i)).unwrap_or_default(), (b - a) as f32 / 1000.0)
            }
            KeyGot::NotOnPlayer => "not on this player".into(),
            KeyGot::NothingSeen => "pressed, nothing seen".into(),
            KeyGot::Touch => "a touch key, by the owner's word: no pad shows it".into(),
        };
        let mut line = format!("{:<8} {what}", st.key);
        if let Some(s) = st.samples.iter().rev().find(|s| s.pmu31 != latched) {
            let _ = write!(line, "; PMU[0x31] latched 0x{:02x}", s.pmu31);
            latched = s.pmu31;
        }
        let _ = writeln!(sum, "{line}");
        let other = st.key.starts_with("other");
        match st.got {
            KeyGot::Seen if other => others += 1,
            KeyGot::Seen => seen.push(st.key.as_str()),
            KeyGot::NotOnPlayer => none.push(st.key.as_str()),
            KeyGot::Touch => touch.push(st.key.as_str()),
            KeyGot::NothingSeen if other => others += 1,
            KeyGot::NothingSeen => missed.push(st.key.as_str()),
        }
    }
    let mut fact = Vec::new();
    for (list, what) in [(&seen, "seen"), (&missed, "pressed, nothing seen"), (&none, "not on this player"), (&touch, "touch keys, by the owner's word")] {
        if !list.is_empty() {
            fact.push(format!("{what}: {}", list.join(", ")));
        }
    }
    fact.push(format!("{others} other key{}", if others == 1 { "" } else { "s" }));
    let named = (others > 0).then(|| (1..=others).map(|n| format!("{n} = ?")).collect::<Vec<_>>().join(", ") + " (write in each key's name, in the order you pressed them)");
    (csv, sum, fact.join("; "), named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_detect_in_words() {
        assert_eq!(card_detect_says(Some((false, true))), "GPIO1.6 high, GPIO3.12 low, both pulled up (the levels alone: they don't tell a model yet)");
        assert!(card_detect_says(None).starts_with("not read"));
    }

    #[test]
    fn keys_from_samples() {
        use crate::device::KeyGot;
        // GPIO3.12 idles high pulled up, low pulled down (no key on it);
        // GPIO0.5 floats (noisy at rest)
        let at = |ms| Sample { ms, pads: [0, 0, 0, 1 | 1 << 12], pads_dn: [0, 0, 0, 1], ladder: 0xc96, pmu2a: 0x4c, pmu31: 0 };
        let rest: Vec<Sample> = (0..20u32).map(|k| Sample { ladder: 0xc95 + k % 3, pads: [(k % 2) << 5, 0, 0, 1 | 1 << 12], ..at(k * 50) }).collect();
        let i = idle(&rest);
        assert!(!away(&Sample { pads: [1 << 5, 0, 0, 1 | 1 << 12], ..at(0) }, &i), "a noisy pad isn't a key");
        let step = |key: &str, got, f: &dyn Fn(&mut Sample)| {
            let samples = (0..20u32)
                .map(|k| {
                    let mut s = at(1000 + k * 50);
                    if (5..=10).contains(&k) {
                        f(&mut s);
                    }
                    s
                })
                .collect();
            Step { key: key.into(), got, samples }
        };
        let steps = vec![
            step("up", KeyGot::Seen, &|s| s.ladder = 0x78f),
            // Right: GPIO3.12 to ground (low pulled up); Left: to the
            // supply (high pulled down)
            step("left", KeyGot::Seen, &|s| s.pads_dn[3] |= 1 << 12),
            step("right", KeyGot::Seen, &|s| s.pads[3] &= !(1 << 12)),
            step("centre", KeyGot::Seen, &|s| (s.pmu2a, s.pmu31) = (0x4e, 0x40)),
            step("vol+", KeyGot::NotOnPlayer, &|_| {}),
            step("power", KeyGot::NothingSeen, &|_| {}),
            step("other 1", KeyGot::Seen, &|s| s.ladder = 0x300),
        ];
        assert!(away(&steps[3].samples[7], &i) && !away(&steps[3].samples[15], &i), "the latch doesn't hold a press");
        let (csv, sum, fact, named) = report(&rest, &steps, true, [0, 0, 0, 1 << 12]);
        let l = key_levels(&idle(&rest), &steps, true, Some("YP3"));
        println!("{l}");
        for want in ["at rest 0xc9", "up 0x78f", "pad low", "pad high", "other 1 0x300", "not seen", "as the YP3's"] {
            assert!(l.contains(want), "{want}: {l}");
        }
        for want in ["up       ladder 0x78f", "GPIO3.12 high (pulled down)", "GPIO3.12 low (pulled up)", "PMU[0x2a] 0x4e", "latched 0x40", "not on this player", "pressed, nothing seen", "other 1  ladder 0x300"] {
            assert!(sum.contains(want), "{want}: {sum}");
        }
        assert_eq!(fact, "seen: up, left, right, centre; pressed, nothing seen: power; not on this player: vol+; 1 other key");
        assert!(named.unwrap().starts_with("1 = ?"));
        assert_eq!(csv.lines().count(), 1 + 20 + 7 * 20);
        // the front's are touch keys: said in each part, and no readings
        let touch = ["up", "down"].map(|k| Step { key: k.into(), got: KeyGot::Touch, samples: Vec::new() });
        let steps: Vec<Step> = touch.into_iter().chain([step("vol+", KeyGot::Seen, &|s| s.ladder = 0x300)]).collect();
        let (csv, sum, fact, _) = report(&rest, &steps, true, [0; 4]);
        assert_eq!(fact, "seen: vol+; touch keys, by the owner's word: up, down; 0 other keys");
        assert!(sum.contains("up       a touch key"), "{sum}");
        assert_eq!(csv.lines().count(), 1 + 20 + 20);
        let l = key_levels(&idle(&rest), &steps, true, None);
        assert!(!l.contains("up") && l.contains("vol+ 0x300"), "{l}");
    }

    /// Triage's key readings on a real YP3 in download mode (RAM only, no
    /// key pressed), with pauses of so many seconds before a reading, and
    /// some minutes on end: what a user who reads a question does.
    /// `ROCKSLOP_PAUSES=5,60,300 ROCKSLOP_READ=120 ... a_real_key_test_with_pauses -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_real_key_test_with_pauses() {
        use super::*;
        let nums = |n: &str| -> Vec<u64> { std::env::var(n).expect(n).split(',').map(|x| x.parse().unwrap()).collect() };
        let (pauses, read) = (nums("ROCKSLOP_PAUSES"), nums("ROCKSLOP_READ")[0]);
        crate::log::open("key test with pauses"); // (says what was sent once more)
        let mut y = Yp3::open().unwrap();
        let t0 = Instant::now();
        let ladder = ladder_on(&mut y).unwrap();
        let p = pulls(&mut y).unwrap();
        let mut fails = 0;
        let mut some = |y: &mut Yp3, what: &str, secs: u64| {
            let (from, mut n) = (Instant::now(), 0);
            loop {
                let one = Instant::now();
                match sample(y, t0, ladder, &p) {
                    Ok(_) => n += 1,
                    Err(e) => {
                        fails += 1;
                        println!("{:7.1} s {what}: reading {} failed after {:.1} s: {e}", t0.elapsed().as_secs_f32(), n + 1, one.elapsed().as_secs_f32());
                        let again = (1..=5).find(|_| {
                            std::thread::sleep(Duration::from_millis(300));
                            sample(y, t0, ladder, &p).is_ok()
                        });
                        println!("{:7.1} s   it answers again at try {again:?}", t0.elapsed().as_secs_f32());
                        if again.is_none() {
                            break;
                        }
                    }
                }
                if from.elapsed().as_secs() >= secs {
                    break;
                }
            }
            println!("{:7.1} s {what}: {n} readings", t0.elapsed().as_secs_f32());
        };
        some(&mut y, "on end", read);
        for s in pauses {
            std::thread::sleep(Duration::from_secs(s));
            some(&mut y, &format!("after {s} s of nothing"), 3);
        }
        pulls_back(&mut y, &p).unwrap();
        println!("{fails} failures");
    }
}

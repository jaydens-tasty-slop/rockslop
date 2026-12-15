//! Triage on the SL6801 (the YP3 family), from download mode, through
//! rockslop's payload: a snapshot of registers that tell a board's wiring
//! and set-up apart, and a key capture while the user presses each key.
//! Addresses and recipes from the YP3 port (docs/hardware.md, the port's
//! gpio/adc drivers; yp3-a, 2026-12-14). The snapshot only reads; the key
//! capture also switches the key ladder's ADC on (clock gate, ADC block,
//! the GPIO3.0 pad to analog), as Rockbox does at start-up, and probes
//! GPIO3.12 with its pull-up and pull-down in turn (as the YP3's
//! Left/Right scan does), putting its pulls back after: registers in the
//! SoC, never flash or the PMU.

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
const ADC_KEYS: u32 = ADC + 0x34;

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

/// The probed pads that are plain now, and their pull words.
pub fn pulls(y: &mut Yp3) -> Result<Pulls, String> {
    let mut mask = [0u32; 4];
    let mut words = Vec::new();
    for b in 0..4u32 {
        for &(_, n) in PROBED.iter().filter(|&&(pb, _)| pb == b) {
            let m = y.read32(bank(b) + 4 * (n / 8))?;
            if (m >> (4 * (n % 8))) & 0xf == 0 {
                mask[b as usize] |= 1 << n;
            }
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
    Ok(Pulls { mask, words })
}

/// The pulls as found.
pub fn pulls_back(y: &mut Yp3, p: &Pulls) -> Result<(), String> {
    for &(addr, was, _, _) in &p.words {
        y.write32(addr, was)?;
    }
    Ok(())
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

fn differs(s: &Sample, idle: &Sample) -> bool {
    s.pads != idle.pads || s.pads_dn != idle.pads_dn || s.ladder.abs_diff(idle.ladder) > LADDER_JITTER || s.pmu2a != idle.pmu2a || s.pmu31 != idle.pmu31
}

/// What changed from rest, in words: pads that went high or low, the
/// ladder's value, the PMU's bits.
fn change(s: &Sample, idle: &Sample) -> String {
    let mut v = Vec::new();
    for (now, was, pull) in [(&s.pads, &idle.pads, "pulled up"), (&s.pads_dn, &idle.pads_dn, "pulled down")] {
        for b in 0..4 {
            let x = now[b] ^ was[b];
            for n in 0..32 {
                if x & 1 << n != 0 {
                    v.push(format!("GPIO{b}.{n} {} ({pull})", if now[b] & 1 << n != 0 { "high" } else { "low" }));
                }
            }
        }
    }
    if s.ladder.abs_diff(idle.ladder) > LADDER_JITTER {
        v.push(format!("ladder 0x{:03x}", s.ladder));
    }
    if s.pmu2a != idle.pmu2a {
        v.push(format!("PMU[0x2a] 0x{:02x}", s.pmu2a));
    }
    if s.pmu31 != idle.pmu31 {
        v.push(format!("PMU[0x31] 0x{:02x} (latched)", s.pmu31));
    }
    v.join(", ")
}

/// The capture as CSV, and a summary: the state at rest (the commonest
/// sample of the rest window), then each press, a run of samples away
/// from rest. The PMU's key events latch, so after the centre key's first
/// press they read as changed until the end: only the pads and the ladder
/// end a press.
pub fn report(rest: &[Sample], press: &[Sample], ladder: bool, probed: [u32; 4]) -> (String, String, usize) {
    let mut csv = String::from("ms,phase,gpio0_up,gpio1_up,gpio2_up,gpio3_up,gpio0_down,gpio1_down,gpio2_down,gpio3_down,ladder,pmu2a,pmu31\n");
    for (phase, ss) in [("rest", rest), ("press", press)] {
        for s in ss {
            let (u, d) = (s.pads, s.pads_dn);
            let _ = writeln!(csv, "{},{phase},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:03x},{:02x},{:02x}", s.ms, u[0], u[1], u[2], u[3], d[0], d[1], d[2], d[3], s.ladder, s.pmu2a, s.pmu31);
        }
    }
    let same = |a: &Sample, b: &Sample| a.pads == b.pads && a.pads_dn == b.pads_dn && a.ladder.abs_diff(b.ladder) <= LADDER_JITTER;
    let idle = rest.iter().max_by_key(|a| rest.iter().filter(|b| same(a, b)).count()).copied().unwrap_or_default();
    let mut sum = String::from("# Key capture: the user pressed each key once, one at a time\n");
    let _ = writeln!(
        sum,
        "# pads probed with their pull-up, then pull-down (GPIO3.12 only, if plain): 0x{:08x} 0x{:08x} 0x{:08x} 0x{:08x}; a key on another pad with no pull of its own doesn't show",
        probed[0], probed[1], probed[2], probed[3]
    );
    let _ = writeln!(
        sum,
        "rest: gpio pulled up 0x{:08x} 0x{:08x} 0x{:08x} 0x{:08x}, pulled down 0x{:08x} 0x{:08x} 0x{:08x} 0x{:08x}, ladder {}, PMU[0x2a] 0x{:02x}, PMU[0x31] 0x{:02x}",
        idle.pads[0],
        idle.pads[1],
        idle.pads[2],
        idle.pads[3],
        idle.pads_dn[0],
        idle.pads_dn[1],
        idle.pads_dn[2],
        idle.pads_dn[3],
        if ladder { format!("0x{:03x}", idle.ladder) } else { "off (the ADC didn't start)".into() },
        idle.pmu2a,
        idle.pmu31
    );
    let unsettled = rest.iter().filter(|s| differs(s, &idle)).count();
    if unsettled > 0 {
        let _ = writeln!(sum, "# {unsettled} of {} rest samples differ from it (a key held, or a noisy pad)", rest.len());
    }
    // a press: pads or ladder away from rest; the PMU's latch rides along
    let away = |s: &Sample| s.pads != idle.pads || s.pads_dn != idle.pads_dn || s.ladder.abs_diff(idle.ladder) > LADDER_JITTER || (s.pmu2a ^ idle.pmu2a) & 2 != 0;
    let mut n = 0;
    let mut i = 0;
    let mut latched = idle.pmu31;
    while i < press.len() {
        if press[i].pmu31 != latched {
            let _ = writeln!(sum, "{:6.2} s  PMU[0x31] latched 0x{:02x}", press[i].ms as f32 / 1000.0, press[i].pmu31);
            latched = press[i].pmu31;
        }
        if !away(&press[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < press.len() && away(&press[i]) {
            i += 1;
        }
        n += 1;
        let run = &press[start..i];
        // the run's commonest state names it
        let mid = run.iter().max_by_key(|a| run.iter().filter(|b| same(a, b)).count()).unwrap();
        let (a, b) = (run[0].ms as f32 / 1000.0, run[run.len() - 1].ms as f32 / 1000.0);
        let _ = writeln!(sum, "{a:6.2} s  press {n}, {:.2} s: {}", b - a, change(mid, &Sample { pmu31: mid.pmu31, ..idle }));
    }
    if n == 0 {
        sum.push_str("no press seen\n");
    }
    (csv, sum, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_from_samples() {
        // GPIO3.12 idles high pulled up, low pulled down (no key on it)
        let at = |ms| Sample { ms, pads: [0, 0, 0, 1 | 1 << 12], pads_dn: [0, 0, 0, 1], ladder: 0xc96, pmu2a: 0x4c, pmu31: 0 };
        let rest: Vec<Sample> = (0..20).map(|k| Sample { ladder: 0xc95 + k % 3, ..at(k * 50) }).collect();
        let mut press = Vec::new();
        for k in 0..80u32 {
            let mut s = at(1000 + k * 50);
            match k {
                // Down on the ladder; Right (GPIO3.12 to ground: low
                // pulled up); Left (to the supply: high pulled down); then
                // the centre key (PMU level and latch)
                5..=10 => s.ladder = 0x4a0,
                20..=25 => s.pads[3] &= !(1 << 12),
                35..=40 => s.pads_dn[3] |= 1 << 12,
                55..=58 => (s.pmu2a, s.pmu31) = (0x4e, 0x40),
                59.. => s.pmu31 = 0x40,
                _ => {}
            }
            press.push(s);
        }
        let (csv, sum, n) = report(&rest, &press, true, [0, 0, 0, 1 << 12]);
        assert_eq!(n, 4, "{sum}");
        assert!(sum.contains("ladder 0x4a0") && sum.contains("PMU[0x2a] 0x4e"), "{sum}");
        assert!(sum.contains("GPIO3.12 low (pulled up)") && sum.contains("GPIO3.12 high (pulled down)"), "{sum}");
        assert!(sum.contains("latched 0x40"), "{sum}");
        assert_eq!(csv.lines().count(), 1 + 20 + 80);
    }
}

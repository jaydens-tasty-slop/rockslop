//! Triage on the SL6801 (the YP3 family), from download mode, through
//! rockslop's payload: a snapshot of registers that tell a board's wiring
//! and set-up apart, and a key capture while the user presses each key.
//! Addresses and recipes from the YP3 port (docs/hardware.md, the port's
//! gpio/adc drivers; yp3-a, 2026-12-14). The snapshot only reads; the key
//! capture also switches the key ladder's ADC on (clock gate, ADC block,
//! the GPIO3.0 pad to analog), as Rockbox does at start-up: registers in
//! the SoC, never flash or the PMU.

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

/// GPIO bank `b`'s pad levels.
fn gpio_in(b: u32) -> u32 {
    0x4008_1000 + 0x40 * b + 0x10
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

/// One sample of everything a key can show: the four banks' pad levels,
/// the ladder, the PMU's level (0x2a: bit 1 the centre key) and its
/// latched key events (0x31).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Sample {
    pub ms: u32,
    pub pads: [u32; 4],
    pub ladder: u32,
    pub pmu2a: u32,
    pub pmu31: u32,
}

pub fn sample(y: &mut Yp3, t0: Instant, ladder: bool) -> Result<Sample, String> {
    let mut pads = [0; 4];
    for (b, p) in pads.iter_mut().enumerate() {
        *p = y.read32(gpio_in(b as u32))?;
    }
    let ladder = if ladder { y.read32(ADC_KEYS)? & 0xfff } else { 0 };
    let (pmu2a, pmu31) = (y.pmu_read(0x2a)?, y.pmu_read(0x31)?);
    Ok(Sample { ms: t0.elapsed().as_millis() as u32, pads, ladder, pmu2a, pmu31 })
}

/// How far the ladder may wander at rest and still count as idle.
const LADDER_JITTER: u32 = 0x40;

fn differs(s: &Sample, idle: &Sample) -> bool {
    s.pads != idle.pads || s.ladder.abs_diff(idle.ladder) > LADDER_JITTER || s.pmu2a != idle.pmu2a || s.pmu31 != idle.pmu31
}

/// What changed from rest, in words: pads that went high or low, the
/// ladder's value, the PMU's bits.
fn change(s: &Sample, idle: &Sample) -> String {
    let mut v = Vec::new();
    for b in 0..4 {
        let x = s.pads[b] ^ idle.pads[b];
        for n in 0..32 {
            if x & 1 << n != 0 {
                v.push(format!("GPIO{b}.{n} {}", if s.pads[b] & 1 << n != 0 { "high" } else { "low" }));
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
pub fn report(rest: &[Sample], press: &[Sample], ladder: bool) -> (String, String, usize) {
    let mut csv = String::from("ms,phase,gpio0,gpio1,gpio2,gpio3,ladder,pmu2a,pmu31\n");
    for (phase, ss) in [("rest", rest), ("press", press)] {
        for s in ss {
            let _ = writeln!(csv, "{},{phase},{:08x},{:08x},{:08x},{:08x},{:03x},{:02x},{:02x}", s.ms, s.pads[0], s.pads[1], s.pads[2], s.pads[3], s.ladder, s.pmu2a, s.pmu31);
        }
    }
    let idle = rest.iter().max_by_key(|a| rest.iter().filter(|b| b.pads == a.pads && b.ladder.abs_diff(a.ladder) <= LADDER_JITTER).count()).copied().unwrap_or_default();
    let mut sum = String::from("# Key capture: the user pressed each key once, one at a time\n");
    let _ = writeln!(
        sum,
        "rest: gpio 0x{:08x} 0x{:08x} 0x{:08x} 0x{:08x}, ladder {}, PMU[0x2a] 0x{:02x}, PMU[0x31] 0x{:02x}",
        idle.pads[0],
        idle.pads[1],
        idle.pads[2],
        idle.pads[3],
        if ladder { format!("0x{:03x}", idle.ladder) } else { "off (the ADC didn't start)".into() },
        idle.pmu2a,
        idle.pmu31
    );
    let unsettled = rest.iter().filter(|s| differs(s, &idle)).count();
    if unsettled > 0 {
        let _ = writeln!(sum, "# {unsettled} of {} rest samples differ from it (a key held, or a noisy pad)", rest.len());
    }
    // a press: pads or ladder away from rest; the PMU's latch rides along
    let away = |s: &Sample| s.pads != idle.pads || s.ladder.abs_diff(idle.ladder) > LADDER_JITTER || (s.pmu2a ^ idle.pmu2a) & 2 != 0;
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
        let mid = run.iter().max_by_key(|a| run.iter().filter(|b| b.pads == a.pads && b.ladder.abs_diff(a.ladder) <= LADDER_JITTER).count()).unwrap();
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
        let rest: Vec<Sample> = (0..20).map(|k| Sample { ms: k * 50, pads: [0, 0, 0, 1], ladder: 0xc95 + k % 3, pmu2a: 0x4c, pmu31: 0 }).collect();
        let mut press = Vec::new();
        for k in 0..60u32 {
            let mut s = Sample { ms: 1000 + k * 50, pads: [0, 0, 0, 1], ladder: 0xc96, pmu2a: 0x4c, pmu31: 0 };
            match k {
                // Down on the ladder, then the pad of GPIO3.12, then the
                // centre key (PMU level and latch)
                5..=10 => s.ladder = 0x4a0,
                20..=25 => s.pads[3] |= 1 << 12,
                35..=38 => (s.pmu2a, s.pmu31) = (0x4e, 0x40),
                39.. => s.pmu31 = 0x40,
                _ => {}
            }
            press.push(s);
        }
        let (csv, sum, n) = report(&rest, &press, true);
        assert_eq!(n, 3, "{sum}");
        assert!(sum.contains("ladder 0x4a0") && sum.contains("GPIO3.12 high") && sum.contains("PMU[0x2a] 0x4e"), "{sum}");
        assert!(sum.contains("latched 0x40"), "{sum}");
        assert_eq!(csv.lines().count(), 1 + 20 + 60);
    }
}

//! Switches for runs on real players (cargo feature `bench`, never in a
//! release; only rockslop-cli reads them):
//! - ROCKSLOP_BENCH_STAY=1: a restore, once read back and checked, leaves
//!   the player in download mode.
//! - ROCKSLOP_BENCH_STOP=N: a write stops after N whole sectors, between
//!   two commands, and fails as any write that fails does. With fewer
//!   sectors to write nothing is written.
//! - ROCKSLOP_BENCH_KEYS=RIGHT=0x446,LEFT=0x01c: the key test takes these
//!   for presses of those keys on the ladder, and asks nobody; the keys at
//!   rest are still read from the player.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Switches {
    pub stay: bool,
    pub stop: Option<usize>,
}

/// ROCKSLOP_BENCH_KEYS' ladder reading of `key`.
pub fn fed_key(key: &str) -> Option<u32> {
    fed(&std::env::var("ROCKSLOP_BENCH_KEYS").ok()?, key)
}

fn fed(all: &str, key: &str) -> Option<u32> {
    let v = all.split(',').find_map(|p| p.trim().strip_prefix(key)?.strip_prefix("=0x"))?;
    u32::from_str_radix(v, 16).ok().filter(|v| *v <= 0xfff)
}

impl Switches {
    /// From the environment (`var`); one set to anything else is an error.
    pub fn read(var: impl Fn(&str) -> Option<String>) -> Result<Switches, String> {
        let stay = match var("ROCKSLOP_BENCH_STAY").as_deref() {
            None | Some("") => false,
            Some("1") => true,
            Some(x) => return Err(format!("ROCKSLOP_BENCH_STAY={x}: it takes 1. Nothing was done")),
        };
        let stop = match var("ROCKSLOP_BENCH_STOP").as_deref() {
            None | Some("") => None,
            Some(n) => Some(n.parse().map_err(|_| format!("ROCKSLOP_BENCH_STOP={n}: it takes a number of sectors. Nothing was done"))?),
        };
        Ok(Switches { stay, stop })
    }

    /// What is set, in a line each, for the start of a run.
    pub fn say(&self) -> Vec<String> {
        let stay = self.stay.then(|| "test switch ROCKSLOP_BENCH_STAY: after a restore the player stays in download mode".to_string());
        let stop = self.stop.map(|n| format!("test switch ROCKSLOP_BENCH_STOP: a write stops after {n} sectors"));
        stay.into_iter().chain(stop).collect()
    }

    /// Before the first sector of a write of `n`: a stop that would never
    /// come lets the player restart, so it is refused.
    pub fn stops_in(&self, n: usize) -> Result<(), String> {
        match self.stop {
            Some(s) if s > n => Err(format!("ROCKSLOP_BENCH_STOP={s}: only {n} sectors differ. Nothing was written")),
            _ => Ok(()),
        }
    }

    /// Before the next sector of a write, `done` of them written.
    pub fn stop_at(&self, done: usize) -> Result<(), String> {
        match self.stop {
            Some(n) if n == done => Err(format!("ROCKSLOP_BENCH_STOP: stopped on purpose after {n} sectors: the player's flash is half written")),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_fed() {
        let all = "RIGHT=0x446, LEFT=0x01c";
        assert_eq!((fed(all, "RIGHT"), fed(all, "LEFT"), fed(all, "VOL+"), fed("RIGHT=5", "RIGHT")), (Some(0x446), Some(0x01c), None, None));
    }

    #[test]
    fn the_environment() {
        let read = |stay: &str, stop: &str| {
            let (stay, stop) = (stay.to_string(), stop.to_string());
            Switches::read(move |v| Some(if v.ends_with("STAY") { stay.clone() } else { stop.clone() }))
        };
        assert_eq!(Switches::read(|_| None), Ok(Switches::default()));
        assert_eq!(read("1", "12"), Ok(Switches { stay: true, stop: Some(12) }));
        assert_eq!(read("", "0"), Ok(Switches { stay: false, stop: Some(0) }));
        assert!(read("yes", "").is_err() && read("", "x").is_err() && read("", "-1").is_err());
    }
}

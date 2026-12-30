//! "This version is new to us. Tell us it works?": what rockslop can say
//! about an install on a stock version it doesn't list, for a prefilled
//! GitHub issue (packaging/issue-form/new-version.yml). Only what every
//! player with that version shares: no dump, no Bluetooth address, no
//! fingerprint of the unit, no path. The user sees the text first, and
//! sends it, or doesn't.

use crate::device::backup;
use crate::device::board::Board;
use crate::device::screen::Shows;
use crate::device::yp3;
use std::path::PathBuf;

/// The form's file and its field.
pub const FORM: &str = "new-version.yml";
const FIELD: &str = "rockslop";

/// A stock version rockslop doesn't list, as an install read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewStock {
    /// the unit, to ask once for each: it stays on this computer
    pub unit: u32,
    /// where FIRM is, and its length
    pub firm: (u32, u32),
    /// SHA-256 of the boot loader, and of the partition table's start
    pub loader: String,
    pub table: String,
    /// SHA-256 of what its partitions hold below the settings, if that was
    /// still stock; and the version it names itself by
    pub stock: Option<String>,
    pub version: Option<String>,
}

impl NewStock {
    /// From the whole flash as the install read it. `stock`: whether it is
    /// stock firmware.
    pub fn of(img: &[u8], unit: u32, stock: bool) -> Option<NewStock> {
        let (_, off, len) = yp3::entries(img).into_iter().find(|e| &e.0 == b"FIRM")?;
        let sha = |a: u32, b: u32| crate::pkg::hex(&crate::pkg::sha256(&img[a as usize..b as usize]));
        let firm = img.get(off as usize..off.checked_add(len)? as usize)?;
        Some(NewStock {
            unit,
            firm: (off, len),
            loader: sha(0, yp3::TABLE),
            table: sha(yp3::TABLE, yp3::TABLE + 0x1C),
            stock: stock.then(|| backup::partitions_sum(img)),
            version: version(firm).filter(|_| stock),
        })
    }
}

/// The version stock names itself by: "yp3_2.0.43", with the prefix some
/// have ("K177_", "N177_": all that tells those two apart, F-0353), and the
/// build time after it, if it is there in plain text.
pub(crate) fn version(firm: &[u8]) -> Option<String> {
    let at = firm.windows(5).position(|w| w.starts_with(b"yp3_") && w[4].is_ascii_digit())?;
    let run = |from: usize, ok: &dyn Fn(u8) -> bool, most: usize| firm[from..].iter().take(most).take_while(|b| ok(**b)).count();
    let name = 4 + run(at + 4, &|b| b.is_ascii_digit() || b == b'.', 12);
    let mut end = at + name;
    if firm.get(end) == Some(&b' ') && run(end + 1, &|b| b.is_ascii_digit(), 11) == 10 {
        end += 11;
    }
    let before = firm[..at].strip_suffix(b"_").unwrap_or_default();
    let prefix = before.iter().rev().take(8).take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit()).count();
    let start = if (1..8).contains(&prefix) { at - 1 - prefix } else { at };
    Some(String::from_utf8_lossy(&firm[start..end]).into_owned())
}

/// What the install came to.
#[derive(Clone, Debug)]
pub struct Report {
    pub new: NewStock,
    pub picked: Board,
    /// every model tried, in turn, and what its screen showed
    pub screens: Vec<(Board, Shows)>,
    /// the keys' readings, if they were tested
    pub keys: Vec<String>,
    /// whether all its keys work in Rockbox, by its owner's word
    pub keys_work: Option<bool>,
    pub rockbox: String,
}

impl Report {
    /// The model whose screen was right.
    pub fn worked(&self) -> Option<Board> {
        self.screens.iter().rev().find(|s| s.1 == Shows::Right).map(|s| s.0)
    }

    /// Each model tried and its screen, in a line.
    pub fn tried(&self) -> String {
        self.screens.iter().map(|(b, s)| format!("{}: {}", b.name(), word(*s))).collect::<Vec<_>>().join(", ")
    }

    /// Whether rockslop read a press of any key it asked for. A front whose
    /// touch keys Rockbox can't read shows by this alone: its screen may
    /// well be right (the YP3-CPR's was).
    pub fn key_seen(&self) -> bool {
        self.keys.iter().any(|k| !k.starts_with("at rest") && (k.contains("0x") || k.contains("pad")))
    }

    /// Whether this may go in rockslop's list of known stocks, or why not.
    pub fn for_the_list(&self) -> Result<(), &'static str> {
        match () {
            _ if self.worked().is_none() => Err("no screen was right"),
            _ if self.keys_work != Some(true) => Err("not all keys are said to work"),
            _ if !self.key_seen() => Err("no key press was read"),
            _ if self.new.stock.is_none() => Err("its stock wasn't read"),
            _ => Ok(()),
        }
    }

    pub fn title(&self) -> String {
        let short = format!("stock {:x}", self.new.firm.1);
        match self.worked() {
            Some(b) if self.keys_work == Some(false) => format!("Screen right, keys not: {}, {short}", b.name()),
            Some(b) if !self.keys.is_empty() && !self.key_seen() => format!("Screen right, no key seen: {}, {short}", b.name()),
            Some(b) => format!("Works: {}, {short}", b.name()),
            None => format!("No model fits: {short}"),
        }
    }

    /// The form's text, for the people who read the issue: in English.
    pub fn text(&self) -> String {
        let n = &self.new;
        let mut s = format!("FIRM: 0x{:x}, length 0x{:x}\nboot loader sha256: {}\ntable sha256: {}\n", n.firm.0, n.firm.1, n.loader, n.table);
        s += &format!("stock sha256: {}\n", n.stock.as_deref().unwrap_or("not read (Rockbox was on it already)"));
        if let Some(v) = &n.version {
            s += &format!("stock version: {v}\n");
        }
        s += &format!("model picked: {}\nmodel that worked: {}\n", self.picked.name(), self.worked().map_or("none", |b| b.name()));
        for (b, shows) in &self.screens {
            s += &format!("screen as {}: {}\n", b.name(), word(*shows));
        }
        s += &format!("keys: {}\n", if self.keys.is_empty() { "not tested".into() } else { self.keys.join(", ") });
        s += &format!("all keys work in Rockbox: {}\n", self.keys_work.map_or("not asked", |y| if y { "yes" } else { "no" }));
        s += &format!("for the list of known stocks: {}\n", self.for_the_list().map_or_else(|why| format!("no, {why}"), |_| "yes".into()));
        s + &format!("Rockbox: {}\nrockslop: {}\n", self.rockbox, crate::VERSION)
    }

    pub fn url(&self) -> String {
        crate::issue_form_url(Some(FORM), FIELD, &self.title(), &self.text())
    }
}

fn word(s: Shows) -> &'static str {
    match s {
        Shows::Right => "right",
        Shows::Inverted => "inverted colours",
        Shows::Garbled => "garbled",
        Shows::Dark => "dark",
    }
}

fn asked_file() -> PathBuf {
    backup::data_dir().join("asked-reports")
}

/// Whether the owner of `unit` was asked before (each is asked once).
pub fn asked(unit: u32) -> bool {
    std::fs::read_to_string(asked_file()).is_ok_and(|s| s.lines().any(|l| l == format!("{unit:08x}")))
}

/// They have been now (best effort).
pub fn set_asked(unit: u32) {
    if !asked(unit) {
        let had = std::fs::read_to_string(asked_file()).unwrap_or_default();
        let _ = std::fs::create_dir_all(backup::data_dir()).and_then(|_| std::fs::write(asked_file(), format!("{had}{unit:08x}\n")));
    }
}

fn up_file() -> PathBuf {
    backup::data_dir().join("up-elsewhere")
}

/// What stays the same on an MP230 or K177 whatever is installed on it: its
/// boot loader's header, part of which is the unit's. (Stock rewrites the
/// settings, which the fingerprint is of.)
fn header(head: &[u8]) -> String {
    format!("{:08x}", crc32fast::hash(&head[..head.len().min(0x60)]))
}

/// Whether triage read this player's Up key where no MP230's is.
pub fn up_elsewhere(head: &[u8]) -> bool {
    std::fs::read_to_string(up_file()).is_ok_and(|s| s.lines().any(|l| l == header(head)))
}

/// What triage read last holds (best effort).
pub fn set_up_elsewhere(head: &[u8], elsewhere: bool) {
    if up_elsewhere(head) == elsewhere {
        return;
    }
    let had = std::fs::read_to_string(up_file()).unwrap_or_default();
    let mut lines: Vec<String> = had.lines().filter(|l| *l != header(head)).map(String::from).collect();
    lines.extend(elsewhere.then(|| header(head)));
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let _ = std::fs::create_dir_all(backup::data_dir()).and_then(|_| std::fs::write(up_file(), text));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_in_plain_text() {
        let v = |s: &str| version(format!("..\0{s}\0..").as_bytes());
        assert_eq!(v("yp3_2.0.43 2308151638").as_deref(), Some("yp3_2.0.43 2308151638"));
        assert_eq!(v("yp3_2.0.0").as_deref(), Some("yp3_2.0.0"));
        assert_eq!(v("yp3_2.0.0 24").as_deref(), Some("yp3_2.0.0"));
        assert_eq!(v("yp3_music.bin"), None);
        assert_eq!(v("K177_yp3_1.6.23").as_deref(), Some("K177_yp3_1.6.23"));
        assert_eq!(v("_yp3_1.6.23").as_deref(), Some("yp3_1.6.23"));
        assert_eq!(v("ABCDEFGHIJ_yp3_1.6.23").as_deref(), Some("yp3_1.6.23"));
    }

    /// The text says what every player with the version shares, and nothing
    /// of the unit: its settings, its address, its fingerprint, a path.
    #[test]
    fn the_report_says_nothing_of_the_unit() {
        let mut img = vec![0x5au8; 0x20_0000];
        let mut put = |at: usize, d: &[u8]| img[at..at + d.len()].copy_from_slice(d);
        put(0xD000, &2u32.to_le_bytes());
        put(0xD010, b"FIRM");
        put(0xD014, &0xE000u32.to_le_bytes());
        put(0xD018, &0x1b_0000u32.to_le_bytes());
        put(0x20000, b"yp3_2.0.0 2604221652\0");
        let unit = 0xdead_beef;
        let new = NewStock::of(&img, unit, true).unwrap();
        let r = Report { new: new.clone(), picked: Board::Yp3S, screens: vec![(Board::Yp3S, Shows::Garbled), (Board::Yp3A, Shows::Right)], keys: vec!["RIGHT 0x001".into()], keys_work: Some(true), rockbox: "abc-261226".into() };
        assert_eq!(r.title(), "Works: YP3-A, stock 1b0000");
        let t = r.text();
        assert!(t.contains("model picked: YP3-S\nmodel that worked: YP3-A\nscreen as YP3-S: garbled\nscreen as YP3-A: right\n"), "{t}");
        assert!(t.contains("stock version: yp3_2.0.0 2604221652\n") && t.contains("keys: RIGHT 0x001\n"));
        assert!(!t.to_lowercase().contains("deadbeef") && !t.contains('/') && !t.contains('\\'), "{t}");
        // only a stock whose keys were read, and work, may be listed
        assert!(r.for_the_list().is_ok() && t.contains("for the list of known stocks: yes\n"));
        for (keys, work, title) in [
            (vec!["at rest 0xdaf", "RIGHT not pressed in time"], Some(true), "Screen right, no key seen: YP3-A, stock 1b0000"),
            (vec!["at rest 0xdaf", "RIGHT pressed, but nothing seen"], Some(true), "Screen right, no key seen: YP3-A, stock 1b0000"),
            (vec!["at rest 0xff0", "RIGHT 0x001"], Some(false), "Screen right, keys not: YP3-A, stock 1b0000"),
            (vec!["at rest 0xff0", "RIGHT 0x001"], None, "Works: YP3-A, stock 1b0000"),
            (vec![], Some(true), "Works: YP3-A, stock 1b0000"),
        ] {
            let r = Report { keys: keys.iter().map(|k| k.to_string()).collect(), keys_work: work, ..r.clone() };
            assert_eq!(r.title(), title);
            assert!(r.for_the_list().is_err() && r.text().contains("for the list of known stocks: no, "), "{keys:?}");
        }
        // another unit with the same stock: the same text
        img[0x1FC000..].fill(0x77);
        img[0x1FB000..0x1FB024].fill(0x33);
        assert_eq!(NewStock { unit, ..NewStock::of(&img, 1, true).unwrap() }, new);
        let url = r.url();
        assert!(url.contains("template=new-version.yml&rockslop=FIRM") && url.contains("&title=Works%3A%20YP3-A") && !url.contains("..."), "{url}");
        // Rockbox on it already: nothing of it is called stock
        let had = NewStock::of(&img, 1, false).unwrap();
        assert!(had.stock.is_none() && had.version.is_none());
        assert_eq!(Report { screens: vec![(Board::Yp3, Shows::Garbled)], new: had, ..r }.title(), "No model fits: stock 1b0000");
    }
}

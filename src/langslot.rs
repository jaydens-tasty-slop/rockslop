//! Player languages: one of the package's Rockbox `.lng` files compiled
//! into the flash slot the firmware reads in place (slot format v1, pinned
//! in docs/translations.md in the port's repo). The package names the slot
//! (MANIFEST `lang_slot=OFFSET,SIZE,XIP`) and its build's string ids
//! (`lang_ids=0xHEX`, genlang's `LANG_ID_HASH`). The firmware takes a slot
//! only if it matches its own build in every field and its CRC; otherwise,
//! and with the slot erased, the player shows English.
//!
//! Little-endian:
//!
//! | at | what |
//! |---:|---|
//! | 0 | `RBLS` |
//! | 4 | format, u16: 1 |
//! | 6 | flags, u8: the `.lng`'s (RTL 1, units first 2) |
//! | 8 | ids, u32: the MANIFEST's `lang_ids` |
//! | 12 | count, u16: strings |
//! | 16 | length, u32: header, table and strings |
//! | 20 | crc, u32: zlib's CRC-32 of `[0, length)`, this field 0 |
//! | 24 | base, u32: the slot's XIP address, which the table is resolved for |
//! | 28 | name, 36 bytes: the `.lng` file's stem, NUL-padded, one NUL at least |
//! | 64 | count u32s: each string's XIP address |
//!
//! Then the strings, each NUL-terminated, in id order. Bytes 7 and 14..16
//! are 0.

use crate::err;

pub const MAGIC: &[u8; 4] = b"RBLS";
pub const FORMAT: u16 = 1;
const HEADER: usize = 64;
const NAME: usize = 36;
/// The language that is the slot erased.
pub const ENGLISH: &str = "english";

/// The YP3 family's slot, for the probe, which has no package to ask.
pub const YP3_OFFSET: u32 = 0x1E_3000;

/// The language the GUI shows for the player, of a package's `langs`:
/// `picked` there, else the one it `had`, else rockslop's own (`ui`), else
/// English; None for a package without them.
pub fn choose(langs: &[String], picked: Option<&str>, had: Option<&str>, ui: Option<&str>) -> Option<String> {
    let has = |l: &&str| langs.iter().any(|x| x == l);
    let l = picked.filter(has).or(had.filter(has)).or(ui.filter(has)).unwrap_or(ENGLISH);
    (!langs.is_empty()).then(|| l.to_string())
}

/// What an install is asked for (`Cmd::Flash`'s `lang`), with `shown` in
/// the GUI. The player's own stays by itself, and its card's `lang:`
/// setting with it: only another one is asked for.
pub fn ask(shown: Option<String>, picked: bool, had: Option<&str>) -> Option<String> {
    shown.filter(|l| picked || had != Some(l))
}

/// Where the slot is, and the build it is for: from the MANIFEST.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    /// in flash
    pub offset: u32,
    pub size: u32,
    /// where the firmware sees `offset`
    pub xip: u32,
    pub ids: u32,
}

impl Slot {
    /// From MANIFEST `lang_slot=` and `lang_ids=`: none without either (a
    /// build that shows English only).
    pub fn of(slot: Option<&str>, ids: Option<&str>) -> Option<Result<Slot, String>> {
        if slot.is_none() && ids.is_none() {
            return None;
        }
        let bad = || err!(E170, "MANIFEST lang_slot={} lang_ids={}: not a language slot", slot.unwrap_or("?"), ids.unwrap_or("?"));
        let parse = || {
            let f: Vec<u32> = slot?.split(',').map(|v| crate::pkg::num(v.trim()).and_then(|n| u32::try_from(n).ok())).collect::<Option<_>>()?;
            let ids = u32::from_str_radix(ids?.trim().trim_start_matches("0x"), 16).ok()?;
            match f[..] {
                [offset, size, xip] if size >= HEADER as u32 && offset.checked_add(size).is_some() && xip.checked_add(size).is_some() => {
                    Some(Slot { offset, size, xip, ids })
                }
                _ => None,
            }
        };
        Some(parse().ok_or_else(bad))
    }
}

/// A `.lng` file's core strings, by id.
#[derive(Debug, PartialEq, Eq)]
pub struct Lng {
    pub flags: u8,
    pub strings: Vec<Vec<u8>>,
}

/// Parse a `.lng` (format 6, as genlang writes it). Every id must have a
/// string: genlang puts English in where a language has none.
pub fn parse(name: &str, b: &[u8]) -> Result<Lng, String> {
    if b.len() < 10 || b[0] != 0x1a || b[1] != 6 {
        return Err(err!(E171, "{name}: not a Rockbox language file (format 6)"));
    }
    let be = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]) as usize;
    // the first subheader is the core's
    let (count, size, at) = (be(4), be(6), be(8));
    let truncated = || err!(E172, "{name}: truncated");
    let data = b.get(at..at + size).ok_or_else(truncated)?;
    let mut strings = vec![None; count];
    let mut i = 0;
    while i + 2 < data.len() {
        let id = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        let s = &data[i + 2..];
        let end = s.iter().position(|&c| c == 0).ok_or_else(truncated)?;
        // as Rockbox's loader: an id past the table isn't the core's
        if let Some(slot) = strings.get_mut(id) {
            *slot = Some(s[..end].to_vec());
        }
        i += 2 + end + 1;
    }
    let missing = strings.iter().filter(|s| s.is_none()).count();
    if missing > 0 {
        return Err(err!(E173, "{name}: {missing} of its {count} strings are missing"));
    }
    Ok(Lng { flags: b[3], strings: strings.into_iter().flatten().collect() })
}

/// The slot image for a language: its header, table and strings (the rest
/// of the slot stays erased).
pub fn compile(name: &str, lng: &Lng, slot: Slot) -> Result<Vec<u8>, String> {
    if name.is_empty() || name.len() >= NAME {
        return Err(err!(E174, "language name {name:?}: 1 to {} bytes", NAME - 1));
    }
    let count = lng.strings.len();
    let mut out = vec![0u8; HEADER + 4 * count];
    out[0..4].copy_from_slice(MAGIC);
    out[4..6].copy_from_slice(&FORMAT.to_le_bytes());
    out[6] = lng.flags;
    out[8..12].copy_from_slice(&slot.ids.to_le_bytes());
    out[12..14].copy_from_slice(&(count as u16).to_le_bytes());
    out[24..28].copy_from_slice(&slot.xip.to_le_bytes());
    out[28..28 + name.len()].copy_from_slice(name.as_bytes());
    for (i, s) in lng.strings.iter().enumerate() {
        let addr = slot.xip as u64 + out.len() as u64;
        out[HEADER + 4 * i..HEADER + 4 * i + 4].copy_from_slice(&(addr as u32).to_le_bytes());
        out.extend_from_slice(s);
        out.push(0);
    }
    if out.len() > slot.size as usize {
        return Err(err!(E175, "{name} needs {} bytes; the player's language slot holds {}", out.len(), slot.size));
    }
    let length = out.len() as u32;
    out[16..20].copy_from_slice(&length.to_le_bytes());
    let crc = crc32fast::hash(&out);
    out[20..24].copy_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// The whole slot for `name` from a package's `.lng` files: the compiled
/// language, then erased bytes to the slot's end; English is all erased.
pub fn image(pkg: &crate::pkg::Package, name: &str, slot: Slot) -> Result<Vec<u8>, String> {
    let mut out = if name == ENGLISH {
        Vec::new()
    } else {
        let file = |name: &str| pkg.card_file(&format!(".rockbox/langs/{name}.lng"), 1 << 16);
        let mut lng = file(name)?;
        // The build has as many strings as its English. A file that counts
        // more (chinese-trad's, in releases to d6e563558b-261222: phrases
        // its source had twice) has them all, and no more.
        if let Ok(en) = file(ENGLISH) {
            if let (Some(n), Some(of)) = (en.get(4..6), lng.get_mut(4..6)) {
                if n < &*of {
                    of.copy_from_slice(n);
                }
            }
        }
        compile(name, &parse(name, &lng)?, slot)?
    };
    out.resize(slot.size as usize, 0xff);
    Ok(out)
}

/// The language a slot holds, by its header's name (for keeping it across
/// an update); none when it holds none.
pub fn name_in(slot: &[u8]) -> Option<String> {
    if slot.len() < HEADER || &slot[0..4] != MAGIC || slot[4..6] != FORMAT.to_le_bytes() {
        return None;
    }
    let name = &slot[28..HEADER];
    let name = &name[..name.iter().position(|&c| c == 0)?];
    let name = std::str::from_utf8(name).ok()?;
    let ok = !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
    ok.then(|| name.to_string())
}

/// The string ids of the build a card's Rockbox came with: its
/// `.rockbox/rockbox-info.txt` says `Language IDs: 0x...`.
pub fn ids_in_info(text: &str) -> Option<u32> {
    text.lines().find_map(|l| {
        let v = l.strip_prefix("Language IDs:")?.trim();
        u32::from_str_radix(v.strip_prefix("0x").or_else(|| v.strip_prefix("0X"))?, 16).ok()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A `.lng` as genlang writes it: the header, one subheader, then
    /// (id, string) pairs.
    pub fn lng(flags: u8, strings: &[(u16, &str)], count: u16) -> Vec<u8> {
        let mut data = Vec::new();
        for (id, s) in strings {
            data.extend_from_slice(&id.to_be_bytes());
            data.extend_from_slice(s.as_bytes());
            data.push(0);
        }
        let mut b = vec![0x1a, 6, 0xff, flags];
        b.extend_from_slice(&count.to_be_bytes());
        b.extend_from_slice(&(data.len() as u16).to_be_bytes());
        b.extend_from_slice(&10u16.to_be_bytes());
        b.extend(data);
        b
    }

    const SLOT: Slot = Slot { offset: 0x1E_3000, size: 0x1_0000, xip: 0xDE_3000, ids: 0xC0FF_EE11 };

    /// The GUI's pick, else the player's own, else rockslop's, else
    /// English; none for a package without a language slot.
    #[test]
    fn the_guis_choice() {
        let langs: Vec<String> = ["deutsch", "english", "francais"].map(String::from).into();
        let go = |picked: Option<&str>, had: Option<&str>, ui: Option<&str>| {
            let shown = choose(&langs, picked, had, ui);
            (shown.clone().unwrap(), ask(shown, picked.is_some(), had))
        };
        let asked = |l: &str| (l.to_string(), Some(l.to_string()));
        assert_eq!(go(None, None, Some("deutsch")), asked("deutsch"));
        assert_eq!(go(None, Some("francais"), Some("deutsch")), ("francais".into(), None), "an update keeps it");
        assert_eq!(go(Some("english"), Some("francais"), Some("deutsch")), asked("english"));
        assert_eq!(go(Some("francais"), Some("francais"), None), asked("francais"));
        assert_eq!(go(None, Some("svenska"), Some("deutsch")), asked("deutsch"));
        assert_eq!(go(Some("francais"), None, Some("deutsch")), asked("francais"));
        assert_eq!(go(None, None, Some("svenska")), asked("english"));
        assert_eq!(go(Some("svenska"), None, None), asked("english"));
        assert_eq!(choose(&[], Some("deutsch"), None, Some("deutsch")), None);
    }

    #[test]
    fn crc_is_zlibs() {
        assert_eq!(crc32fast::hash(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn ids_from_the_card() {
        let info = "Target: yp3\nLanguage IDs: 0x1a2B3c4D\nVersion: x\n";
        assert_eq!(ids_in_info(info), Some(0x1A2B_3C4D));
        assert_eq!(ids_in_info("Target: yp3\n"), None);
    }

    #[test]
    fn manifest_slot() {
        assert_eq!(Slot::of(None, None), None);
        assert_eq!(Slot::of(Some("0x1e3000,0x10000,0xde3000"), Some("0xc0ffee11")), Some(Ok(SLOT)));
        for (s, i) in [(Some("0x1E3000,0x10000"), Some("1")), (Some("0x1E3000,0x10000,0x0"), None), (None, Some("1")), (Some("0,16,0"), Some("1"))] {
            assert!(Slot::of(s, i).unwrap().unwrap_err().starts_with("E170"), "{s:?} {i:?}");
        }
    }

    #[test]
    fn a_language_compiles() {
        let l = parse("deutsch", &lng(0, &[(1, "Nein"), (0, "Ja"), (2, "")], 3)).unwrap();
        assert_eq!(l.strings, [b"Ja".to_vec(), b"Nein".to_vec(), vec![]]);
        let img = compile("deutsch", &l, SLOT).unwrap();
        let u32_at = |i: usize| u32::from_le_bytes(img[i..i + 4].try_into().unwrap());
        assert_eq!(&img[..4], b"RBLS");
        assert_eq!((img[4], img[6], u32_at(8), img[12]), (1, 0, 0xC0FF_EE11, 3));
        assert_eq!(u32_at(16) as usize, img.len());
        assert_eq!(u32_at(24), 0xDE_3000);
        assert_eq!(&img[28..64], b"deutsch\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        // each pointer lands on its string
        for (i, want) in ["Ja", "Nein", ""].iter().enumerate() {
            let at = (u32_at(HEADER + 4 * i) - SLOT.xip) as usize;
            assert_eq!(&img[at..at + want.len() + 1], format!("{want}\0").as_bytes());
        }
        let mut zeroed = img.clone();
        zeroed[20..24].fill(0);
        assert_eq!(u32_at(20), crc32fast::hash(&zeroed));
        // and an update reads its name back to keep it
        assert_eq!(name_in(&img).as_deref(), Some("deutsch"));
        assert_eq!(name_in(&[0xff; 64]), None);
        let mut odd = img.clone();
        odd[28..36].copy_from_slice(b"../x\0\0\0\0");
        assert_eq!(name_in(&odd), None);
        // the RTL flag comes along
        let rtl = parse("arabic", &lng(1, &[(0, "a")], 1)).unwrap();
        assert_eq!(compile("arabic", &rtl, SLOT).unwrap()[6], 1);
    }

    #[test]
    fn bad_languages() {
        let e = |r: Result<Lng, String>| r.unwrap_err()[..4].to_string();
        assert_eq!(e(parse("x", b"not a language")), "E171");
        let mut short = lng(0, &[(0, "Ja")], 1);
        short.truncate(short.len() - 1);
        assert_eq!(e(parse("x", &short)), "E172");
        assert_eq!(e(parse("x", &lng(0, &[(0, "Ja")], 2))), "E173");
        // an id past the core's table is skipped, as Rockbox does
        assert_eq!(parse("x", &lng(0, &[(0, "Ja"), (0x8001, "voice")], 1)).unwrap().strings.len(), 1);
        let l = parse("x", &lng(0, &[(0, &"x".repeat(300))], 1)).unwrap();
        assert!(compile("x", &l, Slot { size: 256, ..SLOT }).unwrap_err().starts_with("E175"));
        assert!(compile(&"n".repeat(36), &l, SLOT).unwrap_err().starts_with("E174"));
        assert_eq!(&compile(&"n".repeat(35), &l, SLOT).unwrap()[28..64], format!("{}\0", "n".repeat(35)).as_bytes());
    }
}

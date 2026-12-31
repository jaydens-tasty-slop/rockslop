//! Release packages: a plain `.tar.xz`, so any archive tool can open one.
//!
//! ```text
//! MANIFEST              key=value lines, first in the archive
//! SHA256SUMS            `sha256sum` format, one line per file below
//! flash/0x0000e000.bin  a flash image, written at the offset in its name
//! card/.rockbox/...     the SD card tree, copied to the card root
//! ```
//! MANIFEST keys: `format=N`, `target=yp3|ts17`, `boards=` (the player
//! models it runs on, `yp3,yp3-s,yp3-a`; without it, the target's first
//! board alone: device::board), free-form metadata shown
//! in the UI (`title`, `version`, `built`, ...), and any number of
//! `expect=OFFSET SIZE SHA256` lines: the player's own flash must match
//! these before anything is written (bootloader/partition checks). A model
//! whose boot loader is another's has `expect.<model>=` lines of its own
//! (`expect.yp3-v=...`): a player identified as that one model is held to
//! those instead. A flasher that doesn't read them holds it to the plain
//! ones, and refuses it: no format bump. `layout=0x11000` says where the
//! partition table is on the player it is for, on the YP3 family (0xD000
//! without it): a player with its table elsewhere never gets it.
//!
//! `format` is the package layout's version. This flasher reads
//! `OLDEST_FORMAT..=FORMAT`; a newer package says to update the flasher,
//! an older one to get a newer package. Bump it (here and in
//! packaging/mkpkg.py) when a flasher that ignored the change would do the
//! wrong thing; keys a flasher can safely ignore don't need a bump.
//! Everything is streamed: the flash images come before the card tree, so
//! they can be read without decompressing the rest.
//!
//! Format 2: a TS17 package holds Rockbox alone, at NOR 0x15000, behind
//! the rescue stub (which rockslop carries itself and writes once, where
//! a player has none: device/ts17.rs). Format 1 put the stub in the
//! package, at 0x14000; those TS17 packages are refused. YP3 packages are
//! the same in both.
//!
//! Format 4: a `layout=`. It would go wrong in a rockslop that ignored it;
//! other packages stay at 2. Format 3 (a `voice/` folder, a YP4-family
//! package with its model flag elsewhere) isn't read here: refused.

use crate::err;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

/// The newest package format this flasher reads, and the oldest.
pub const FORMAT: u32 = 4;
pub const OLDEST_FORMAT: u32 = 1;
/// One in between that a later rockslop reads.
const NOT_READ: u32 = 3;
/// The oldest format a TS17 package can be.
const OLDEST_TS17: u32 = 2;

#[derive(Clone, Debug)]
pub struct Seg {
    pub offset: u32,
    pub size: u32,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct FileEnt {
    /// relative to the card root, `/`-separated
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub path: PathBuf,
    pub meta: Vec<(String, String)>,
    pub expect: Vec<Seg>,
    /// a model's own `expect.<model>=` pins, by its id
    pub own: Vec<(String, Seg)>,
    sums: HashMap<String, [u8; 32]>,
    /// filled in by verify()
    pub flash: Vec<Seg>,
    pub files: Vec<FileEnt>,
    pub dirs: Vec<String>,
    pub total: u64,
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn num(s: &str) -> Option<u64> {
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).ok()
    } else {
        s.parse().ok()
    }
}

/// A card path we are willing to write: relative, no `..`, no odd bytes.
pub fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && !p.contains(':')
        && !p.chars().any(|c| c.is_control())
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// Does this look like one of ours, by name?
pub fn looks_like(path: &Path) -> bool {
    let n = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    n.ends_with(".tar.xz") || n.ends_with(".txz")
}

type Arch = tar::Archive<lzma_rust2::XzReader<BufReader<File>>>;

// Errors raised from more than one place.
pub(crate) fn open_err(e: std::io::Error) -> String {
    err!(E101, "open: {e}")
}
fn archive_err(e: std::io::Error) -> String {
    err!(E103, "archive: {e}")
}
fn unsafe_path(name: &str) -> String {
    err!(E130, "unsafe path in archive: {name}")
}
/// Members SHA256SUMS lists that the archive doesn't hold.
fn missing(n: usize) -> String {
    err!(E135, "archive is missing {n} file(s) listed in SHA256SUMS")
}
fn unlisted(name: &str) -> String {
    err!(E132, "{name} is not in SHA256SUMS")
}
/// A member that matched SHA256SUMS when checked, but not when read again.
fn changed(name: &str) -> String {
    err!(E140, "{name}: checksum mismatch")
}

fn not_tar(e: std::io::Error) -> String {
    err!(E102, "not a tar.xz release: {e}")
}
fn no_manifest() -> String {
    err!(E110, "no MANIFEST at the start of the archive: not a Rockbox release for this flasher")
}
fn manifest_text(v: Vec<u8>) -> Result<String, String> {
    String::from_utf8(v).map_err(|_| err!(E111, "MANIFEST is not UTF-8"))
}

fn archive(path: &Path) -> Result<Arch, String> {
    let f = File::open(path).map_err(open_err)?;
    let xz = lzma_rust2::XzReader::new(BufReader::with_capacity(1 << 16, f), true);
    Ok(tar::Archive::new(xz))
}

fn entry_path(e: &tar::Entry<impl Read>) -> Result<String, String> {
    let raw = e.path_bytes();
    let s = std::str::from_utf8(&raw).map_err(|_| err!(E104, "archive has a non-UTF-8 path"))?;
    Ok(s.trim_start_matches("./").trim_end_matches('/').to_string())
}

fn read_all(mut r: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut v = Vec::new();
    r.by_ref().take(limit + 1).read_to_end(&mut v).map_err(archive_err)?;
    if v.len() as u64 > limit {
        return Err(err!(E105, "archive member too large"));
    }
    Ok(v)
}

/// Stream an entry through SHA-256 (and optionally a sink), in chunks.
fn pump(mut r: impl Read, mut out: impl FnMut(&[u8]) -> Result<(), String>) -> Result<([u8; 32], u64), String> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut n = 0u64;
    loop {
        let k = r.read(&mut buf).map_err(archive_err)?;
        if k == 0 {
            break;
        }
        h.update(&buf[..k]);
        out(&buf[..k])?;
        n += k as u64;
    }
    Ok((h.finalize().into(), n))
}

fn flash_offset(name: &str) -> Option<u32> {
    let stem = name.strip_prefix("flash/")?.strip_suffix(".bin")?;
    num(stem).and_then(|v| u32::try_from(v).ok())
}

pub fn boards_of(boards: Option<&str>, target: &str) -> Vec<String> {
    match boards {
        Some(b) => b.split([',', ' ']).filter(|x| !x.is_empty()).map(str::to_string).collect(),
        None => vec![target.to_string()],
    }
}

/// The models a package is for (as `Package::boards`), read from the start
/// of its archive alone: MANIFEST is the first member, so a download can
/// stop there, a few KiB in.
pub fn boards_at_head(r: impl Read) -> Result<Vec<String>, String> {
    let mut a = tar::Archive::new(lzma_rust2::XzReader::new(BufReader::with_capacity(1 << 16, r), true));
    let e = a.entries().map_err(not_tar)?.next().ok_or_else(no_manifest)?.map_err(not_tar)?;
    if entry_path(&e)? != "MANIFEST" {
        return Err(no_manifest());
    }
    let text = manifest_text(read_all(e, 1 << 20)?)?;
    let (meta, _, _) = parse_manifest(&text)?;
    Ok(boards_of(get(&meta, "boards"), get(&meta, "target").unwrap_or("")))
}

fn get<'a>(meta: &'a [(String, String)], key: &str) -> Option<&'a str> {
    meta.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// A model's own pins, by its id (`expect.<model>=` lines).
type Own = Vec<(String, Seg)>;

/// MANIFEST's metadata, `expect` lines and models' own; its format must be
/// one this flasher reads, and it must name a target.
fn parse_manifest(text: &str) -> Result<(Vec<(String, String)>, Vec<Seg>, Own), String> {
    let (mut meta, mut expect, mut own) = (Vec::new(), Vec::new(), Vec::new());
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || err!(E112, "MANIFEST line {}: {line:?}", n + 1);
        let (k, v) = line.split_once('=').ok_or_else(bad)?;
        let (k, v) = (k.trim(), v.trim());
        let model = k.strip_prefix("expect.").filter(|m| !m.is_empty());
        if k == "expect" || model.is_some() {
            let f: Vec<&str> = v.split_whitespace().collect();
            if f.len() != 3 {
                return Err(bad());
            }
            let seg = Seg {
                offset: num(f[0]).ok_or_else(bad)? as u32,
                size: num(f[1]).ok_or_else(bad)? as u32,
                sha256: unhex32(f[2]).ok_or_else(bad)?,
            };
            match model {
                Some(m) => own.push((m.to_string(), seg)),
                None => expect.push(seg),
            }
        } else {
            meta.push((k.to_string(), v.to_string()));
        }
    }
    let format = match get(&meta, "format").map(|f| f.parse::<u32>()) {
        Some(Ok(f)) if (OLDEST_FORMAT..=FORMAT).contains(&f) && f != NOT_READ => f,
        Some(Ok(f)) if f > FORMAT || f == NOT_READ => {
            return Err(err!(E113, "this package (format {f}) needs a newer rockslop than {}: update rockslop", crate::VERSION))
        }
        Some(Ok(f)) => return Err(err!(E116, "this package (format {f}) is too old for rockslop {}: get a newer release", crate::VERSION)),
        _ => return Err(err!(E114, "MANIFEST has no format")),
    };
    match get(&meta, "target") {
        None => return Err(err!(E115, "MANIFEST names no target")),
        Some("ts17" | "ts28") if format < OLDEST_TS17 => {
            return Err(err!(E117, "this TS17 package is in an older format ({format}) that rockslop no longer flashes: get a newer release"))
        }
        _ => {}
    }
    Ok((meta, expect, own))
}

impl Package {
    /// What the player's flash must match before anything is written: the
    /// model's own pins where the player is that one model (`board`) and
    /// the package has them, else the plain ones.
    pub fn expect_for(&self, board: Option<&str>) -> Vec<Seg> {
        let own: Vec<Seg> = self.own.iter().filter(|(m, _)| Some(m.as_str()) == board).map(|(_, s)| s.clone()).collect();
        if own.is_empty() {
            self.expect.clone()
        } else {
            own
        }
    }

    /// The same for a player whose `flash` is read. One known as `board`
    /// may have the boot loader the package pins for another of its models
    /// (a YP3 with the YP3-V's, rockbox issue 61): the package is built for
    /// that loader too, so pins of another model that all match do as well.
    /// Only from a package with a language slot (d6e563558b-261222 on):
    /// older Rockbox may not read the model flag, and would take the player
    /// for the loader's other model.
    pub fn expect_of(&self, board: Option<&str>, flash: &[u8]) -> Vec<Seg> {
        let ours = self.expect_for(board);
        let holds = |pins: &[Seg]| {
            !pins.is_empty()
                && pins.iter().all(|s| flash.get(s.offset as usize..(s.offset + s.size) as usize).is_some_and(|b| sha256(b) == s.sha256))
        };
        if board.is_none() || holds(&ours) || self.get("lang_slot").is_none() {
            return ours;
        }
        let others = || self.own.iter().map(|(m, _)| self.expect_for(Some(m.as_str()))).chain([self.expect.clone()]);
        // (with another partition table: by the boot loader below it alone)
        let loader = |p: &[Seg]| holds(&p.iter().filter(|s| s.offset < crate::device::yp3::TABLE).cloned().collect::<Vec<_>>());
        others().find(|p| holds(p)).or_else(|| others().find(|p| !loader(&ours) && loader(p))).unwrap_or(ours)
    }

    /// Read MANIFEST and SHA256SUMS (the first two members): cheap.
    pub fn open(path: &Path) -> Result<Package, String> {
        let r = Self::open_head(path);
        match &r {
            Ok(p) => crate::log::line(
                "PKG",
                &format!("{}: {} {}", path.display(), p.get("target").unwrap_or("?"), p.get("version").unwrap_or("?")),
            ),
            Err(e) => crate::log::line("PKG", &format!("{}: {e}", path.display())),
        }
        r
    }

    fn open_head(path: &Path) -> Result<Package, String> {
        let total = std::fs::metadata(path).map_err(open_err)?.len();
        let mut a = archive(path)?;
        let mut manifest = None;
        let mut sums_text = None;
        for e in a.entries().map_err(not_tar)? {
            let e = e.map_err(not_tar)?;
            match entry_path(&e)?.as_str() {
                "MANIFEST" => manifest = Some(read_all(e, 1 << 20)?),
                "SHA256SUMS" => sums_text = Some(read_all(e, 16 << 20)?),
                _ => break,
            }
            if manifest.is_some() && sums_text.is_some() {
                break;
            }
        }
        let manifest = manifest.ok_or_else(no_manifest)?;
        let sums_text = sums_text.ok_or_else(|| err!(E120, "no SHA256SUMS after MANIFEST"))?;
        let mut p = Package {
            path: path.to_path_buf(),
            meta: Vec::new(),
            expect: Vec::new(),
            own: Vec::new(),
            sums: HashMap::new(),
            flash: Vec::new(),
            files: Vec::new(),
            dirs: Vec::new(),
            total,
        };
        let text = manifest_text(manifest)?;
        (p.meta, p.expect, p.own) = parse_manifest(&text)?;
        let sums = String::from_utf8(sums_text).map_err(|_| err!(E121, "SHA256SUMS is not UTF-8"))?;
        for line in sums.lines().filter(|l| !l.trim().is_empty()) {
            let (h, name) = line.split_once(' ').ok_or_else(|| err!(E122, "bad SHA256SUMS line"))?;
            let name = name.trim_start_matches([' ', '*']).trim_start_matches("./");
            p.sums.insert(name.to_string(), unhex32(h).ok_or_else(|| err!(E123, "bad SHA256SUMS hash"))?);
        }
        p.check_voice()?;
        Ok(p)
    }

    /// The accessible build speaks from a voice file made for that build:
    /// without it the player is silent.
    fn check_voice(&self) -> Result<(), String> {
        if self.get("flavour") == Some("accessible") && !self.sums.contains_key("card/.rockbox/langs/english.voice") {
            return Err(err!(E137, "this accessible build has no voice file, so the player would be silent"));
        }
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        get(&self.meta, key)
    }

    /// Where the partition table is on the YP3-family players it is for
    /// (MANIFEST `layout=`; 0: it says nothing one can read).
    pub fn layout(&self) -> u32 {
        self.get("layout").map_or(crate::device::yp3::TABLE, |v| num(v).and_then(|v| v.try_into().ok()).unwrap_or(0))
    }

    /// The boards it is for (MANIFEST `boards=yp3,yp3-s,yp3-a`). A package
    /// without the line is for its target's first board only: the yp3
    /// packages from before the YP3-S and YP3-A could run them.
    pub fn boards(&self) -> Vec<String> {
        boards_of(self.get("boards"), self.get("target").unwrap_or(""))
    }

    /// The config.cfg settings to drop when the card had another build of
    /// this player (MANIFEST `reset=wps,sbs,ui viewport`), whose themes it
    /// can't load.
    pub fn reset(&self) -> Vec<String> {
        self.get("reset").map(|v| v.split(',').map(str::trim).filter(|k| !k.is_empty()).map(String::from).collect()).unwrap_or_default()
    }

    /// The build loads its settings again when a USB session ends
    /// (MANIFEST `usb-reload=yes`), so a reset needs no restart.
    pub fn usb_reload(&self) -> bool {
        self.get("usb-reload") == Some("yes")
    }

    pub fn flash_bytes(&self) -> u64 {
        self.flash.iter().map(|s| s.size as u64).sum()
    }

    pub fn card_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Decompress everything once: every member must be listed in
    /// SHA256SUMS and match it, and every listed file must be present.
    /// Fills `flash`, `files` and `dirs`.
    pub fn verify(&mut self, progress: impl FnMut(f32, &str)) -> Result<(), String> {
        let r = self.verify_all(progress);
        let what = match &r {
            Ok(()) => format!("{} flash image(s), {} card files: checksums match", self.flash.len(), self.files.len()),
            Err(e) => e.clone(),
        };
        crate::log::line("PKG", &format!("{}: {what}", self.path.display()));
        r
    }

    fn verify_all(&mut self, mut progress: impl FnMut(f32, &str)) -> Result<(), String> {
        let f = File::open(&self.path).map_err(open_err)?;
        let total = self.total.max(1);
        // progress follows the compressed bytes consumed
        let counted = Counting { inner: BufReader::with_capacity(1 << 16, f), n: std::rc::Rc::new(std::cell::Cell::new(0)) };
        let pos = counted.n.clone();
        let mut a = tar::Archive::new(lzma_rust2::XzReader::new(counted, true));
        let (mut flash, mut files, mut dirs) = (Vec::new(), Vec::new(), Vec::new());
        let mut seen = 0usize;
        for e in a.entries().map_err(archive_err)? {
            let e = e.map_err(archive_err)?;
            let name = entry_path(&e)?;
            let kind = e.header().entry_type();
            if name == "MANIFEST" || name == "SHA256SUMS" || name.is_empty() || name == "flash" || name == "card" {
                continue;
            }
            if kind.is_dir() {
                if let Some(rel) = name.strip_prefix("card/") {
                    if !safe_path(rel) {
                        return Err(unsafe_path(&name));
                    }
                    dirs.push(rel.to_string());
                }
                continue;
            }
            if !kind.is_file() {
                return Err(err!(E131, "{name}: links and special files are not allowed"));
            }
            let want = *self.sums.get(&name).ok_or_else(|| unlisted(&name))?;
            progress(pos.get() as f32 / total as f32, &name);
            let (got, size) = pump(e, |_| Ok(()))?;
            if got != want {
                return Err(err!(E133, "{name}: checksum mismatch, the download is corrupt"));
            }
            seen += 1;
            if let Some(off) = flash_offset(&name) {
                flash.push(Seg { offset: off, size: size as u32, sha256: got });
            } else if let Some(rel) = name.strip_prefix("card/") {
                if !safe_path(rel) {
                    return Err(unsafe_path(&name));
                }
                files.push(FileEnt { path: rel.to_string(), size });
            } else {
                return Err(err!(E134, "unexpected member {name}"));
            }
        }
        if seen != self.sums.len() {
            return Err(missing(self.sums.len() - seen));
        }
        if flash.is_empty() {
            return Err(err!(E136, "release contains no flash image"));
        }
        progress(1.0, "");
        self.flash = flash;
        self.files = files;
        self.dirs = dirs;
        Ok(())
    }

    /// The flash images, checked again as they are read.
    pub fn read_flash(&self) -> Result<Vec<(Seg, Vec<u8>)>, String> {
        let mut a = archive(&self.path)?;
        let mut out = Vec::new();
        for e in a.entries().map_err(archive_err)? {
            let e = e.map_err(archive_err)?;
            let name = entry_path(&e)?;
            if name.starts_with("card") {
                break; // flash members come first
            }
            let Some(off) = flash_offset(&name) else { continue };
            let want = *self.sums.get(&name).ok_or_else(|| unlisted(&name))?;
            let data = read_all(e, 64 << 20)?;
            if sha256(&data) != want {
                return Err(changed(&name));
            }
            out.push((Seg { offset: off, size: data.len() as u32, sha256: want }, data));
        }
        Ok(out)
    }

    /// Stream every card file to `each(rel_path, size, chunk_sink)`; each
    /// file's SHA-256 is checked after its last chunk.
    pub fn for_each_card_file(
        &self,
        mut each: impl FnMut(&str, u64) -> Result<Box<dyn FnMut(&[u8]) -> Result<(), String> + '_>, String>,
        mut done: impl FnMut(&str, [u8; 32]) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut a = archive(&self.path)?;
        for e in a.entries().map_err(archive_err)? {
            let e = e.map_err(archive_err)?;
            let name = entry_path(&e)?;
            let Some(rel) = name.strip_prefix("card/") else { continue };
            if !e.header().entry_type().is_file() {
                continue;
            }
            if !safe_path(rel) {
                return Err(unsafe_path(&name));
            }
            let want = *self.sums.get(&name).ok_or_else(|| unlisted(&name))?;
            let size = e.header().size().map_err(archive_err)?;
            let rel = rel.to_string();
            let mut sink = each(&rel, size)?;
            let (got, _) = pump(e, |b| sink(b))?;
            drop(sink);
            if got != want {
                return Err(changed(&name));
            }
            done(&rel, got)?;
        }
        Ok(())
    }

    pub fn sum(&self, member: &str) -> Option<[u8; 32]> {
        self.sums.get(member).copied()
    }

    /// The player's language slot, if this build has one (MANIFEST
    /// `lang_slot=` and `lang_ids=`).
    pub fn lang_slot(&self) -> Option<Result<crate::langslot::Slot, String>> {
        crate::langslot::Slot::of(self.get("lang_slot"), self.get("lang_ids"))
    }

    /// The player languages it offers: every one its card files carry
    /// (`.rockbox/langs/NAME.lng`), as stock Rockbox does, whatever the
    /// fonts draw; by name, sorted.
    pub fn languages(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .sums
            .keys()
            .filter_map(|m| m.strip_prefix("card/.rockbox/langs/")?.strip_suffix(".lng"))
            .filter(|n| !n.is_empty() && !n.contains('/'))
            .map(String::from)
            .collect();
        v.sort();
        v
    }

    /// One card file (`rel` to the card's root), checked against
    /// SHA256SUMS.
    pub fn card_file(&self, rel: &str, limit: u64) -> Result<Vec<u8>, String> {
        let member = format!("card/{rel}");
        let want = self.sum(&member).ok_or_else(|| err!(E176, "{rel} is not in this package"))?;
        let mut a = archive(&self.path)?;
        for e in a.entries().map_err(archive_err)? {
            let e = e.map_err(archive_err)?;
            if entry_path(&e)? != member {
                continue;
            }
            let data = read_all(e, limit)?;
            if sha256(&data) != want {
                return Err(changed(&member));
            }
            return Ok(data);
        }
        Err(missing(1))
    }
}

struct Counting<R> {
    inner: R,
    n: std::rc::Rc<std::cell::Cell<u64>>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n.set(self.n.get() + k as u64);
        Ok(k)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn paths() {
        assert!(safe_path(".rockbox/codecs/mpa.codec"));
        assert!(!safe_path("../etc/passwd"));
        assert!(!safe_path("/abs"));
        assert!(!safe_path("a//b"));
        assert!(!safe_path("C:/x"));
        assert!(!safe_path("a/./b"));
    }
    #[test]
    fn format_versions() {
        let m = |f: &str| parse_manifest(&format!("format={f}\ntarget=yp3\nversion=x\n"));
        assert!(m(&FORMAT.to_string()).is_ok());
        assert!(m("3").unwrap_err().starts_with("E113"));
        let newer = m(&(FORMAT + 1).to_string()).unwrap_err();
        assert!(newer.starts_with("E113") && newer.contains("update rockslop"), "{newer}");
        if OLDEST_FORMAT > 0 {
            assert!(m(&(OLDEST_FORMAT - 1).to_string()).unwrap_err().starts_with("E116"));
        }
        assert!(m("one").unwrap_err().starts_with("E114"));
        assert!(parse_manifest("target=yp3").unwrap_err().starts_with("E114"));
        assert!(parse_manifest("format=1").unwrap_err().starts_with("E115"));
        // a key this flasher doesn't know is metadata, not an error
        assert!(parse_manifest("format=2\ntarget=ts17\nsomething_new=1").is_ok());
        // format 1 is fine for the YP3; a TS17 one carried its own stub
        assert!(parse_manifest("format=1\ntarget=yp3").is_ok());
        assert!(parse_manifest("format=1\ntarget=ts17").unwrap_err().starts_with("E117"));
        assert!(parse_manifest("format=1\ntarget=ts28").unwrap_err().starts_with("E117"), "the TS28 has the TS17's rules");
        assert!(parse_manifest("format=2\ntarget=ts28").is_ok());
    }

    #[test]
    fn a_models_own_pins() {
        let (a, b) = ("aa".repeat(32), "bb".repeat(32));
        let (_, expect, own) = parse_manifest(&format!("format=2\ntarget=yp3\nexpect=0x0 0xd000 {a}\nexpect=0xd000 0x18 {a}\nexpect.yp3-v=0x0 0xd000 {b}\n")).unwrap();
        let p = Package { path: PathBuf::new(), meta: Vec::new(), expect, own, sums: HashMap::new(), flash: Vec::new(), files: Vec::new(), dirs: Vec::new(), total: 0 };
        // that model: its own, alone; any other, or none told: the plain ones
        let v = p.expect_for(Some("yp3-v"));
        assert_eq!((v.len(), v[0].sha256), (1, [0xbb; 32]));
        assert_eq!(p.expect_for(Some("yp3")).len(), 2);
        assert_eq!(p.expect_for(None)[0].sha256, [0xaa; 32]);
        // a YP3 with the YP3-V's boot loader, by the YP3-V's pins; nobody
        // else's loader, nor an unknown player's
        let (yp3, v, other) = (vec![1u8; 0x20], vec![2u8; 0x20], vec![3u8; 0x20]);
        let pins = |f: &[u8]| format!("0x0 0x10 {}", hex(&sha256(&f[..0x10])));
        let (_, expect, own) = parse_manifest(&format!("format=2\ntarget=yp3\nexpect={}\nexpect.yp3-v={}\n", pins(&yp3), pins(&v))).unwrap();
        let mut p = Package { path: PathBuf::new(), meta: Vec::new(), expect, own, sums: HashMap::new(), flash: Vec::new(), files: Vec::new(), dirs: Vec::new(), total: 0 };
        let (plain, vs) = (p.expect[0].sha256, p.own[0].1.sha256);
        assert_eq!(p.expect_of(Some("yp3"), &yp3)[0].sha256, plain);
        assert_eq!(p.expect_of(Some("yp3"), &v)[0].sha256, plain, "Rockbox from before the model flag");
        p.meta.push(("lang_slot".into(), "0x1e3000,0x10000,0xde3000".into()));
        assert_eq!(p.expect_of(Some("yp3"), &v)[0].sha256, vs);
        assert_eq!(p.expect_of(Some("yp3-v"), &v)[0].sha256, vs);
        assert_eq!(p.expect_of(Some("yp3"), &other)[0].sha256, plain, "refused by its own pins");
        assert_eq!(p.expect_of(None, &v)[0].sha256, plain, "a player rockslop doesn't know");
        assert!(parse_manifest("format=2\ntarget=yp3\nexpect.yp3-v=0x0 0xd000").unwrap_err().starts_with("E112"));
    }

    #[test]
    fn an_accessible_build_brings_its_voice() {
        let path = std::env::temp_dir().join(format!("rockslop-test-voice-{}.tar.xz", std::process::id()));
        let open = |manifest: &str, files: &[(&str, &[u8])]| {
            std::fs::write(&path, package_of(manifest, files)).unwrap();
            Package::open(&path).map(|_| ()).map_err(|e| e[..4].to_string())
        };
        let (plain, speaks) = ("format=2\ntarget=yp3\n", "format=2\ntarget=yp3\nflavour=accessible\n");
        let voice: (&str, &[u8]) = ("card/.rockbox/langs/english.voice", b"voice");
        assert_eq!(open(plain, &[]), Ok(()));
        assert_eq!(open(speaks, &[voice]), Ok(()));
        assert_eq!(open(speaks, &[("card/.rockbox/langs/english.lang", b"x")]), Err("E137".into()));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mkpkg_writes_this_format() {
        let py = include_str!("../packaging/mkpkg.py");
        assert!(py.contains(&format!("\nFORMAT_LAYOUT = {FORMAT} ")), "packaging/mkpkg.py's newest format is not {FORMAT}");
    }

    /// A package's archive: MANIFEST, SHA256SUMS, then `bulk` bytes of
    /// card file (that doesn't compress).
    /// A package: the MANIFEST, SHA256SUMS listing `files`, then `files`.
    pub(crate) fn package_of(manifest: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut t = tar::Builder::new(Vec::new());
        let mut add = |name: &str, data: &[u8]| {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            t.append_data(&mut h, name, data).unwrap();
        };
        add("MANIFEST", manifest.as_bytes());
        let sums: String = files.iter().map(|(n, d)| format!("{}  {n}\n", hex(&sha256(d)))).collect();
        add("SHA256SUMS", sums.as_bytes());
        for (n, d) in files {
            add(n, d);
        }
        let tar = t.into_inner().unwrap();
        let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
        std::io::Write::write_all(&mut w, &tar).unwrap();
        w.finish().unwrap()
    }

    fn package(manifest: &str, bulk: usize) -> Vec<u8> {
        let mut noise = vec![0u8; bulk];
        let mut x = 0x2545f491u32;
        for b in &mut noise {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *b = x as u8;
        }
        package_of(manifest, &[("card/.rockbox/noise", &noise)])
    }

    /// The languages a package offers, and their slot images.
    #[test]
    fn player_languages() {
        use crate::langslot::{self, tests::lng};
        // (the last counts a string more than the build has)
        let (en, de, ar) = (lng(0, &[(0, "Yes")], 1), lng(0, &[(0, "Ja")], 1), lng(1, &[(0, "نعم")], 2));
        let files: [(&str, &[u8]); 3] =
            [("card/.rockbox/langs/english.lng", &en), ("card/.rockbox/langs/deutsch.lng", &de), ("card/.rockbox/langs/arabic.lng", &ar)];
        let open = |manifest: &str| {
            let p = std::env::temp_dir().join(format!("rockslop-langs-{}.tar.xz", std::process::id()));
            std::fs::write(&p, package_of(manifest, &files)).unwrap();
            let pkg = Package::open(&p).unwrap();
            (pkg, p)
        };
        let (pkg, p) = open("format=2\ntarget=yp3\nversion=x\n");
        assert!(pkg.lang_slot().is_none());
        assert_eq!(pkg.languages(), ["arabic", "deutsch", "english"]);
        let (pkg, p2) = open("format=2\ntarget=yp3\nversion=x\nlang_ids=0x12345678\nlang_slot=0x1e3000,0x10000,0xde3000\n");
        assert_eq!(p, p2);
        let slot = pkg.lang_slot().unwrap().unwrap();
        let img = langslot::image(&pkg, "deutsch", slot).unwrap();
        assert_eq!((&img[..4], img.len()), (&b"RBLS"[..], 0x10000));
        assert_eq!(langslot::name_in(&img).as_deref(), Some("deutsch"));
        assert_eq!(langslot::image(&pkg, "arabic", slot).unwrap()[12..14], [1, 0]);
        assert!(langslot::image(&pkg, "english", slot).unwrap().iter().all(|&b| b == 0xff));
        assert!(langslot::image(&pkg, "klingon", slot).unwrap_err().starts_with("E176"));
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn models_from_the_start_alone() {
        let xz = package("format=2\ntarget=yp3\nversion=x\nboards=yp3,yp3-s,yp3-a,yp3-v\n", 4 << 20);
        assert!(xz.len() > 4 << 20);
        // the start of a 4 MiB download says it: its first LZMA2 chunk
        // (64 KiB at most, packed) is all it reads
        assert_eq!(boards_at_head(&xz[..160 << 10]).unwrap(), ["yp3", "yp3-s", "yp3-a", "yp3-v"]);
        // a package from before boards= is for its target's first model
        assert_eq!(boards_at_head(&package("format=2\ntarget=yp3\nversion=x\n", 0)[..]).unwrap(), ["yp3"]);
        assert!(boards_at_head(&b"not a package"[..]).unwrap_err().starts_with("E102"));
        let late = {
            let mut t = tar::Builder::new(Vec::new());
            let mut h = tar::Header::new_gnu();
            h.set_size(1);
            h.set_cksum();
            t.append_data(&mut h, "card/x", &b"x"[..]).unwrap();
            let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
            std::io::Write::write_all(&mut w, &t.into_inner().unwrap()).unwrap();
            w.finish().unwrap()
        };
        assert!(boards_at_head(&late[..]).unwrap_err().starts_with("E110"), "MANIFEST must come first");
    }

    #[test]
    fn offsets() {
        assert_eq!(flash_offset("flash/0x0000e000.bin"), Some(0xe000));
        assert_eq!(flash_offset("flash/0x14000.bin"), Some(0x14000));
        assert_eq!(flash_offset("card/x.bin"), None);
    }
}

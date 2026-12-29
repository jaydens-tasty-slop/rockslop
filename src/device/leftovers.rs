//! What an older package of ours left on the card, which the new one
//! doesn't have: a retired plugin, a font no theme uses any more.
//!
//! One is removed only if all of this holds; anything else stays:
//! - an older package of ours put it there: rockslop's own list on the card
//!   says so (`LIST`), or, on a card from before there was one, it is a file
//!   of a public release (`RELEASED`);
//! - it is unchanged: the same path and the same SHA-256;
//! - it is in `.rockbox`, and the new package has no file of that name
//!   (whatever its case: FAT has one file for both);
//! - nothing that stays uses it: no setting and no theme on the card, in
//!   `.rockbox` or the card's top folder, names it. An owner's theme may
//!   draw with a font of ours. (Plugins and codecs go all the same: they
//!   start only with the build they came with.)

use super::{real, sdcard};
use crate::pkg::{hex, safe_path, sha256, unhex32, Package};
use std::collections::HashSet;
use std::path::Path;

/// The files rockslop put on the card, as SHA256SUMS lists them.
pub const LIST: &str = ".rockbox/rockslop-files.txt";

/// Every card file of the public packages (packaging/released.py): 12 bytes
/// each, sorted.
const RELEASED: &[u8] = include_bytes!("../../assets/rockbox/released.bin");

/// In the list, before the files kept for a switch back to another build.
const OTHER: &str = "# of the other build";

type Sum = [u8; 32];

fn released() -> &'static [[u8; 12]] {
    RELEASED.as_chunks().0
}

fn path_key(rel: &str) -> [u8; 4] {
    sha256(rel.to_ascii_lowercase().as_bytes())[..4].try_into().unwrap()
}

/// A public package has a file of this path (or, once in two million, one
/// whose name's hash starts the same: its content settles it).
fn released_path(rel: &str) -> bool {
    let k = path_key(rel);
    let i = released().partition_point(|r| r[..4] < k[..]);
    released().get(i).is_some_and(|r| r[..4] == k)
}

fn released_file(rel: &str, sum: &Sum) -> bool {
    let mut r = [0; 12];
    r[..4].copy_from_slice(&path_key(rel));
    r[4..].copy_from_slice(&sum[..8]);
    released().binary_search(&r).is_ok()
}

/// A plugin, its overlay or a codec: tied to the core's exact build.
pub fn binary(rel: &str) -> bool {
    [".rock", ".ovl", ".codec"].iter().any(|x| rel.to_ascii_lowercase().ends_with(x))
}

/// What rockslop knows it put on a card.
pub struct Ours {
    /// its list: path (lower case) and sum. None: a card without one
    list: Option<HashSet<(String, Sum)>>,
    /// of those, the ones only the build that isn't on the player uses
    other: HashSet<(String, Sum)>,
    /// a rockslop from before the list has filled this card
    noted: bool,
}

impl Ours {
    /// `noted`: the card has rockslop's note of an earlier package.
    pub fn read(mount: &Path, noted: bool) -> Ours {
        let line = |l: &str| {
            let (h, rel) = l.split_once("  ")?;
            Some((rel.to_ascii_lowercase(), unhex32(h)?))
        };
        let text = std::fs::read(mount.join(LIST)).ok().map(|b| String::from_utf8_lossy(&b).into_owned());
        let other = text.iter().flat_map(|t| t.lines().skip_while(|l| *l != OTHER)).filter_map(line).collect();
        Ours { list: text.map(|t| t.lines().filter_map(line).collect()), other, noted }
    }

    pub fn listed(&self) -> bool {
        self.list.is_some()
    }

    fn path(&self, rel: &str) -> bool {
        let low = rel.to_ascii_lowercase();
        self.list.as_ref().is_some_and(|l| l.iter().any(|(p, _)| *p == low)) || released_path(rel)
    }

    fn file(&self, rel: &str, sum: &Sum) -> bool {
        self.list.as_ref().is_some_and(|l| l.contains(&(rel.to_ascii_lowercase(), *sum))) || released_file(rel, sum)
    }

    /// Whether a file found on the card, just as the package has it, came
    /// from us. (On a card rockslop never filled, the owner put it there.)
    fn found(&self, rel: &str, sum: &Sum) -> bool {
        self.file(rel, sum) || self.list.is_none() && self.noted
    }
}

/// The files in `.rockbox` that go: `/`-separated, from the card's root.
/// `stay`: ours and unchanged too, but something on the card uses them.
#[derive(Default)]
pub struct Leftovers {
    pub go: Vec<String>,
    pub stay: Vec<(String, Sum)>,
    /// the other build's, kept for a switch back to it
    pub other: Vec<(String, Sum)>,
    /// plugins and codecs that aren't the package's nor known as ours
    pub theirs: usize,
}

/// `switch`: the card held another build (the accessible one, or the ordinary
/// one again). That is no update: the other's themes and fonts stay for the
/// way back, however often this one is updated, and only what can't start
/// goes. Back on it, what its new package lacks goes as ever.
pub fn find(mount: &Path, pkg: &Package, ours: &Ours, switch: bool) -> Leftovers {
    let new: HashSet<String> = pkg.files.iter().map(|f| f.path.to_ascii_lowercase()).collect();
    let mut all = Vec::new();
    walk(mount, &mount.join(".rockbox"), &mut all);
    all.retain(|rel| !new.contains(&rel.to_ascii_lowercase()));
    let mut out = Leftovers::default();
    let mut maybe: Vec<(String, Sum)> = Vec::new();
    // settings and themes that stay: what they name does too
    let mut texts: Vec<String> = Vec::new();
    for rel in all {
        // (a big file whose name was never ours isn't read: the database)
        let sum = (safe_path(&rel) && ours.path(&rel)).then(|| sdcard::read_back(&mount.join(&rel)).ok()).flatten();
        // one cut short in the writing has blank first bytes (real::card_file)
        let blank = |d: &[u8]| binary(&rel) && d.iter().take(512).all(|b| *b == 0);
        match sum.map(|d| (sha256(&d), blank(&d))) {
            Some((sum, blank)) if blank || ours.file(&rel, &sum) => {
                if binary(&rel) {
                    out.go.push(rel);
                } else {
                    maybe.push((rel, sum));
                }
            }
            _ => {
                out.theirs += binary(&rel) as usize;
                texts.push(rel);
            }
        }
    }
    (out.other, maybe) = maybe.into_iter().partition(|(rel, sum)| ours.other.contains(&(rel.to_ascii_lowercase(), *sum)) != switch);
    texts.extend(out.other.iter().map(|(rel, _)| rel.clone()));
    let top = std::fs::read_dir(mount).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
    texts.extend(top);
    // a theme of ours that is in use keeps its own font and pictures
    while let Some(t) = texts.pop() {
        let Some(said) = text(mount, &t) else { continue };
        let (used, rest): (Vec<_>, Vec<_>) = maybe.into_iter().partition(|(rel, _)| names(&said, rel));
        maybe = rest;
        texts.extend(used.iter().map(|(rel, _)| rel.clone()));
        out.stay.extend(used);
    }
    out.go.extend(maybe.into_iter().map(|(rel, _)| rel));
    out.go.sort();
    out
}

/// A settings or theme file's text, in lower case.
fn text(mount: &Path, rel: &str) -> Option<Vec<u8>> {
    const KINDS: [&str; 10] = ["cfg", "new", "config", "wps", "sbs", "fms", "rwps", "rsbs", "rfms", "colours"];
    let ext = rel.rsplit_once('.')?.1.to_ascii_lowercase();
    if !KINDS.contains(&ext.as_str()) {
        return None;
    }
    let mut t = std::fs::read(mount.join(rel)).ok()?;
    t.make_ascii_lowercase();
    Some(t)
}

/// Whether a text names the file (with its ending, without its folder).
fn names(text: &[u8], rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    text.windows(name.len()).any(|w| w == name.as_bytes())
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(root, &p, out),
            // (a name that isn't Unicode is no package's)
            Ok(t) if t.is_file() => out.extend(p.strip_prefix(root).ok().and_then(|r| r.to_str()).map(|r| r.replace('\\', "/"))),
            _ => {}
        }
    }
}

/// Remove one, and the folders that leaves empty.
pub fn remove(mount: &Path, rel: &str, pkg: &Package) -> std::io::Result<()> {
    sdcard::remove(&mount.join(rel))?;
    let mut up = rel;
    while let Some((dir, _)) = up.rsplit_once('/') {
        if dir == ".rockbox" || pkg.dirs.iter().any(|d| d.trim_end_matches('/').eq_ignore_ascii_case(dir)) || std::fs::remove_dir(mount.join(dir)).is_err() {
            break;
        }
        if let Some(d) = mount.join(dir).parent() {
            sdcard::sync_dir(d);
        }
        up = dir;
    }
    Ok(())
}

/// The list as a copy starts: the old one's files and the package's, but
/// those of the package already on a card that rockslop hasn't filled. One
/// cut short then still knows what it wrote.
pub fn start(mount: &Path, pkg: &Package, ours: &Ours) -> std::io::Result<()> {
    let mut all: Vec<(String, Sum)> = ours.list.iter().flatten().cloned().collect();
    for f in &pkg.files {
        let Some(sum) = pkg.sum(&format!("card/{}", f.path)) else { continue };
        if ours.found(&f.path, &sum) || !mount.join(&f.path).exists() {
            all.push((f.path.to_ascii_lowercase(), sum));
        }
    }
    write(mount, all, ours.other.iter().cloned().collect())
}

/// The list once the card is right: `wrote`, the package's files written
/// now; those found there that were ours before; and what stays for
/// something that uses it (a later update looks again) or for the other build.
pub fn finish(mount: &Path, pkg: &Package, ours: &Ours, wrote: &HashSet<String>, old: &Leftovers) -> std::io::Result<()> {
    let mut all = old.stay.clone();
    for f in &pkg.files {
        let Some(sum) = pkg.sum(&format!("card/{}", f.path)) else { continue };
        if wrote.contains(&f.path) || ours.found(&f.path, &sum) {
            all.push((f.path.clone(), sum));
        }
    }
    write(mount, all, old.other.clone())
}

fn write(mount: &Path, all: Vec<(String, Sum)>, other: Vec<(String, Sum)>) -> std::io::Result<()> {
    let lines = |mut v: Vec<(String, Sum)>| -> String {
        v.retain(|(p, _)| p.to_ascii_lowercase().starts_with(".rockbox/"));
        v.sort();
        v.dedup();
        v.iter().map(|(p, h)| format!("{}  {p}\n", hex(h))).collect()
    };
    let mut s = lines(all);
    if !other.is_empty() {
        s += &format!("{OTHER}\n{}", lines(other));
    }
    real::make_dirs(&mount.join(".rockbox"))?;
    let mut f = std::fs::File::create(mount.join(LIST))?;
    std::io::Write::write_all(&mut f, s.as_bytes())?;
    sdcard::sync_file(&f)?;
    sdcard::sync_dir(&mount.join(".rockbox"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{real::fill_test_card, Kind};
    use crate::pkg::tests::package_of;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    struct Bench(PathBuf);

    impl Bench {
        fn new(name: &str) -> Bench {
            let d = std::env::temp_dir().join(format!("rockslop-test-left-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(d.join("card")).unwrap();
            Bench(d)
        }
        fn card(&self) -> PathBuf {
            self.0.join("card")
        }
        fn put(&self, rel: &str, data: &[u8]) {
            let p = self.card().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, data).unwrap();
        }
        /// The install or update of a package with these card files.
        fn update(&self, files: &[(&str, &[u8])]) {
            self.build("", files)
        }
        fn build(&self, more: &str, files: &[(&str, &[u8])]) {
            let mut all: Vec<(String, &[u8])> = vec![("flash/0x0000e000.bin".into(), b"core")];
            all.extend(files.iter().map(|(p, d)| (format!("card/{p}"), *d)));
            let all: Vec<(&str, &[u8])> = all.iter().map(|(p, d)| (p.as_str(), *d)).collect();
            let path = self.0.join("p.tar.xz");
            std::fs::write(&path, package_of(&format!("format=2\ntarget=yp3\nboards=yp3\nversion=x\n{more}"), &all)).unwrap();
            fill_test_card(Kind::Yp3, &path, &self.card()).unwrap();
        }
        /// Every file on the card but rockslop's two notes.
        fn files(&self) -> BTreeMap<String, Vec<u8>> {
            let mut v = Vec::new();
            walk(&self.card(), &self.card(), &mut v);
            v.retain(|r| r != LIST && r != ".rockbox/rockslop.txt");
            v.into_iter().map(|r| (r.clone(), std::fs::read(self.card().join(&r)).unwrap())).collect()
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const OLD: [(&str, &[u8]); 13] = [
        (".rockbox/rocks/games/kept.rock", b"kept, old build"),
        (".rockbox/rocks/games/retired.rock", b"retired"),
        (".rockbox/rocks/games/retired.ovl", b"its overlay"),
        (".rockbox/codecs/gone.codec", b"codec"),
        (".rockbox/debug/rockbox.map", b"map"),
        (".rockbox/fonts/unused.fnt", b"font 1"),
        (".rockbox/fonts/owners.fnt", b"font 2"),
        (".rockbox/fonts/chosen.fnt", b"font 3"),
        (".rockbox/fonts/Case.fnt", b"font 4"),
        (".rockbox/wps/Dropped.wps", b"%xl(A,dropped.bmp)"),
        (".rockbox/wps/Dropped/dropped.bmp", b"picture"),
        (".rockbox/notes.txt", b"as shipped"),
        (".rockbox/eqs/Rock.cfg", b"eq: 1"),
    ];
    const NEW: [(&str, &[u8]); 3] = [(".rockbox/rocks/games/kept.rock", b"kept, new build"), (".rockbox/fonts/case.fnt", b"font 4"), (".rockbox/new.txt", b"new")];

    /// What the owner of a card added, edited or uses is there after an
    /// update, byte for byte; what we left and nobody uses is gone.
    #[test]
    fn an_owners_files_survive_an_update() {
        let b = Bench::new("owner");
        b.update(&OLD);
        let theirs: [(&str, &[u8]); 14] = [
            ("Music/a.mp3", b"song"),
            ("Owner/copied.rock", b"retired"), // a copy of ours, outside .rockbox
            ("playlist.m3u8", b"/Music/a.mp3"),
            (".rockbox/rocks/games/mine.rock", b"my plugin"),
            (".rockbox/rocks/games/mine.ovl", b"my overlay"),
            (".rockbox/rocks/games/mine.save", b"score"),
            (".rockbox/codecs/mine.codec", b"my codec"),
            (".rockbox/wps/Mine.wps", b"%Fl(2,OWNERS.fnt)"),
            (".rockbox/wps/Mine/back.bmp", b"my picture"),
            (".rockbox/themes/Mine.cfg", b"wps: /.rockbox/wps/Mine.wps\nfont: /.rockbox/fonts/my.fnt\n"),
            (".rockbox/fonts/my.fnt", b"my font"),
            (".rockbox/config.cfg", b"volume: -20\nfont: /.rockbox/fonts/chosen.fnt\n"),
            (".rockbox/database_0.tcd", b"database"),
            (".rockbox/notes.txt", b"as shipped, and edited"),
        ];
        theirs.iter().for_each(|(p, d)| b.put(p, d));
        b.update(&NEW);
        let now = b.files();
        for (p, d) in theirs {
            assert_eq!(now.get(p).map(Vec::as_slice), Some(d), "{p}");
        }
        // ours, but used: by the owner's theme, by a setting
        assert!(now.contains_key(".rockbox/fonts/owners.fnt") && now.contains_key(".rockbox/fonts/chosen.fnt"));
        let mut want: Vec<&str> = theirs.iter().chain(&NEW).map(|f| f.0).chain([".rockbox/fonts/owners.fnt", ".rockbox/fonts/chosen.fnt"]).collect();
        // (a disk where case matters keeps both; FAT has the one)
        want.push(".rockbox/fonts/Case.fnt");
        want.sort();
        assert_eq!(now.keys().map(String::as_str).filter(|p| *p != ".rockbox/fonts/Case.fnt").collect::<Vec<_>>(), want.iter().copied().filter(|p| *p != ".rockbox/fonts/Case.fnt").collect::<Vec<_>>());
        assert!(now.contains_key(".rockbox/fonts/case.fnt"), "a name that only changed case");
        // folders left empty go, one with something of the owner's stays
        assert!(!b.card().join(".rockbox/debug").exists() && !b.card().join(".rockbox/wps/Dropped").exists());
        // the setting changed: the next update takes the font it held
        b.put(".rockbox/config.cfg", b"volume: -20\n");
        b.update(&NEW);
        assert!(!b.card().join(".rockbox/fonts/chosen.fnt").exists() && b.card().join(".rockbox/fonts/owners.fnt").exists());
    }

    /// A theme of ours that a release dropped goes on working for whoever
    /// has it picked: its screen, and the picture and font that names.
    #[test]
    fn a_dropped_theme_in_use_stays_whole() {
        let b = Bench::new("theme");
        b.update(&OLD);
        b.put(".rockbox/config.cfg", b"wps: /.rockbox/wps/dropped.wps\n");
        b.update(&NEW);
        let now = b.files();
        assert!(now.contains_key(".rockbox/wps/Dropped.wps") && now.contains_key(".rockbox/wps/Dropped/dropped.bmp"));
        assert!(!now.contains_key(".rockbox/fonts/unused.fnt"));
    }

    /// Over to the accessible build, an update of it, and back: only plugins
    /// and codecs go, till the ordinary build's own new package lacks a file.
    #[test]
    fn a_switch_of_builds_keeps_the_themes() {
        let b = Bench::new("switch");
        b.update(&OLD);
        let voice: (&str, &[u8]) = (".rockbox/langs/english.voice", b"voice");
        let speaks = [NEW[0], NEW[1], NEW[2], voice];
        b.build("flavour=accessible\n", &speaks);
        b.build("flavour=accessible\n", &speaks);
        let now = b.files();
        assert!(now.contains_key(".rockbox/wps/Dropped/dropped.bmp") && now.contains_key(".rockbox/fonts/unused.fnt"));
        assert!(!now.contains_key(".rockbox/rocks/games/retired.rock") && !now.contains_key(".rockbox/codecs/gone.codec"));
        b.update(&NEW);
        assert!(!b.files().contains_key(voice.0), "only that build speaks");
        assert!(!b.files().contains_key(".rockbox/fonts/unused.fnt"));
    }

    /// Files the owner had put there before rockslop ever filled the card
    /// aren't ours, though a package brings the same.
    #[test]
    fn a_file_that_was_there_first_is_the_owners() {
        let b = Bench::new("first");
        b.put(".rockbox/fonts/unused.fnt", b"font 1");
        b.put(".rockbox/rocks/other.rock", b"another Rockbox's");
        b.update(&OLD);
        b.update(&NEW);
        let now = b.files();
        assert!(now.contains_key(".rockbox/fonts/unused.fnt") && now.contains_key(".rockbox/rocks/other.rock"));
        assert!(!now.contains_key(".rockbox/fonts/owners.fnt"));
    }

    /// A list that is damaged, or says odd things, removes nothing it
    /// shouldn't.
    #[test]
    fn an_odd_list_reaches_nothing_else() {
        let b = Bench::new("odd");
        b.update(&OLD);
        let song = hex(&sha256(b"song"));
        b.put("Music/a.mp3", b"song");
        b.put(".rockbox/mine.txt", b"song");
        b.put(LIST, format!("{song}  Music/a.mp3\n{song}  .rockbox/../Music/a.mp3\n{song}  /etc/passwd\nxx  .rockbox/mine.txt\n{}", &song[..20]).as_bytes());
        b.update(&NEW);
        let now = b.files();
        assert!(now.contains_key("Music/a.mp3") && now.contains_key(".rockbox/mine.txt"));
        assert!(now.contains_key(".rockbox/fonts/unused.fnt"), "not on the list any more, nor public: it stays");
    }

    #[test]
    fn the_table_of_public_files() {
        assert_eq!(RELEASED.len() % 12, 0);
        assert!(released().is_sorted() && released().len() > 8000);
        assert!(!released_path(".rockbox/rocks/games/mine.rock") && released_path(".rockbox/ROCKS/games/2048.rock"));
        assert!(!released_file(".rockbox/rocks/games/2048.rock", &sha256(b"another")));
    }
}

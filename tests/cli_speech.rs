//! rockslop-cli's output, as a screen reader gets it: the demo's commands
//! run whole (`--demo`: nothing touches USB), and nothing in what they
//! print is redrawn, drawn with symbols, or a page of digits.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// An empty folder of this test's own.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rockslop-speech-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A small package for `target`.
fn package(dir: &Path, target: &str, image: &str) -> PathBuf {
    let files: [(&str, &[u8]); 2] = [(image, &[7; 4096]), ("card/.rockbox/a", b"a")];
    let sums: String = files.iter().map(|(n, d)| format!("{}  {n}\n", hex(&Sha256::digest(d)))).collect();
    let manifest = format!("format=2\ntarget={target}\nversion=test\n");
    let mut t = tar::Builder::new(Vec::new());
    for (n, d) in [("MANIFEST", manifest.as_bytes()), ("SHA256SUMS", sums.as_bytes())].into_iter().chain(files) {
        let mut h = tar::Header::new_gnu();
        h.set_size(d.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, n, d).unwrap();
    }
    let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
    std::io::Write::write_all(&mut w, &t.into_inner().unwrap()).unwrap();
    let p = dir.join(format!("{target}.tar.xz"));
    std::fs::write(&p, w.finish().unwrap()).unwrap();
    p
}

/// `rockslop-cli --demo ARGS` with no terminal: whether it succeeded, and
/// all it printed.
fn demo(dir: &Path, args: &[&str]) -> (bool, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rockslop-cli"));
    for v in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "HOME", "APPDATA", "LOCALAPPDATA", "TMPDIR", "TEMP", "TMP"] {
        c.env(v, dir);
    }
    let o = c.arg("--demo").args(args).stdin(Stdio::null()).output().unwrap();
    let all = format!("{}{}", String::from_utf8(o.stdout).unwrap(), String::from_utf8(o.stderr).unwrap());
    for bad in ["\r", "\x07", "\x1b", "!!!", ">>>", " -> ", "[#", "[ ]", "\u{b7}"] {
        assert!(!all.contains(bad), "{args:?}: {bad:?} in\n{all}");
    }
    for w in all.split_whitespace() {
        assert!(w.len() < 32 || !w.bytes().all(|b| b.is_ascii_hexdigit()), "{args:?}: a hash, {w}");
        assert!(w.len() < 200, "{args:?}: {w}");
    }
    let lines: Vec<&str> = all.lines().filter(|l| !l.is_empty()).collect();
    for w in lines.windows(2) {
        assert_ne!(w[0], w[1], "{args:?}: said twice");
    }
    (o.status.success(), all)
}

#[test]
fn an_install_reads_as_sentences() {
    let d = scratch("install");
    let p = package(&d, "yp3", "flash/0x0000e000.bin");
    let (ok, out) = demo(&d, &["--yes", "--no-backsies", "flash", p.to_str().unwrap()]);
    assert!(ok, "{out}");
    let mut rest = out.as_str();
    for s in ["1 of 3: ", "put a microSD card in", "let go once", "found in download mode", "Writing to the player's flash", "The player sees no microSD card", "done: unplug the player"] {
        let i = rest.find(s).unwrap_or_else(|| panic!("no {s:?}, or out of order, in\n{out}"));
        rest = &rest[i..];
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_yp4_install_says_the_restart_once() {
    let d = scratch("yp4");
    let p = package(&d, "yp4", "flash/0x00010000.bin");
    let (ok, out) = demo(&d, &["--yes", "--no-backsies", "flash", p.to_str().unwrap()]);
    assert!(ok, "{out}");
    assert_eq!(out.replace('\n', " ").matches("its card is next").count(), 1, "{out}");
    assert!(out.contains("above and to the left"), "{out}");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn looking_at_a_player() {
    let d = scratch("look");
    let (ok, out) = demo(&d, &["probe", "yp3"]);
    assert!(ok && out.contains("  BATTERY: ") && out.contains(", ok"), "{out}");
    let (ok, out) = demo(&d, &["--yes", "triage"]);
    assert!(ok && out.contains("Press LEFT: the left side of the round pad."), "{out}");
    // the filled-in link is in its file, not read out
    let link = out.lines().find_map(|l| l.split_once("in this file: ")).expect("a link file").1;
    assert!(std::fs::read_to_string(link).unwrap().contains("&rockslop="));
    std::fs::remove_dir_all(&d).unwrap();
}

/// `flash PLAYER FILE`, as the help says: the file, no release looked for,
/// and only if it is for that player.
#[test]
fn a_file_may_follow_the_player() {
    let d = scratch("file-after");
    let p = package(&d, "yp3", "flash/0x0000e000.bin");
    let p = p.to_str().unwrap();
    for cmd in ["flash", "sync"] {
        let (ok, said) = demo(&d, &[cmd, "yp3", p, "--yes", "--no-backsies"]);
        let (ok2, plain) = demo(&d, &[cmd, p, "--yes", "--no-backsies"]);
        assert!(ok && ok2, "{cmd}: {said}\n{plain}");
        let (ok, said) = demo(&d, &[cmd, "ts17", p, "--yes", "--no-backsies"]);
        assert!(!ok && said.contains("E813: yp3.tar.xz is not for the TS17 (it is for YP3). Nothing was done"), "{cmd}: {said}");
        let (ok, said) = demo(&d, &[cmd, "yp3", "gone.tar.xz", "--yes"]);
        assert!(!ok && !said.contains("E806"), "{cmd}: {said}");
    }
}

#[test]
fn mistakes_are_short() {
    let d = scratch("mistakes");
    let (ok, out) = demo(&d, &["flassh"]);
    assert!(!ok && out.lines().count() <= 5 && out.contains("--help"), "{out}");
    let (ok, out) = demo(&d, &["--help"]);
    assert!(ok && out.contains("rockslop-cli flash PLAYER"), "{out}");
    let (ok, out) = demo(&d, &["flash", "nope.tar.xz"]);
    assert!(!ok && out.starts_with("E101"), "{out}");
    std::fs::remove_dir_all(&d).unwrap();
}

/// A YP3's whole flash with stock firmware rockslop doesn't know, kept as
/// a backup.
fn yp3_backup(dir: &Path, name: &str, byte: u8) -> PathBuf {
    let mut img = vec![byte; 2 << 20];
    img[0xD010..0xD014].copy_from_slice(b"FIRM");
    img[0xD014..0xD018].copy_from_slice(&0xE000u32.to_le_bytes());
    img[0xD018..0xD01C].copy_from_slice(&0x17_0000u32.to_le_bytes());
    let d = dir.join("rockslop/backups");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(name);
    std::fs::write(sum_file(&p), format!("{}  {name}\n", hex(&Sha256::digest(&img)))).unwrap();
    std::fs::write(&p, img).unwrap();
    p
}

/// The checksum file of a backup.
fn sum_file(p: &Path) -> PathBuf {
    PathBuf::from(format!("{}.sha256", p.display()))
}

/// A backup with no checksum that can be read: `restore` doesn't take it
/// by itself nor when it is named, and says why; --effing-send-it does.
/// One whose checksum is wrong is called damaged.
#[cfg(target_os = "linux")]
#[test]
fn restore_wants_a_checksum() {
    let d = scratch("sum");
    let name = "yp3-11111111-20261201-000000-stock.bin";
    let a = yp3_backup(&d, name, 1);
    let img = std::fs::read(&a).unwrap();
    for state in ["missing", "empty", "malformed", "wrong"] {
        match state {
            "missing" => std::fs::remove_file(sum_file(&a)).unwrap(),
            "empty" => std::fs::write(sum_file(&a), "").unwrap(),
            "malformed" => std::fs::write(sum_file(&a), "3fa9c21e").unwrap(),
            _ => std::fs::write(sum_file(&a), format!("{}  {name}\n", hex(&Sha256::digest(b"other")))).unwrap(),
        }
        let code = if state == "wrong" { "E423: " } else { "E433: " };
        for args in [vec!["--yes", "restore", "yp3"], vec!["--yes", "restore", "yp3", a.to_str().unwrap()]] {
            let (ok, out) = demo(&d, &args);
            assert!(!ok && out.contains(code) && !out.contains("done: "), "{state}: {out}");
            assert_eq!(out.contains("--effing-send-it"), state != "wrong", "{state}: {out}");
        }
        let (_, out) = demo(&d, &["backups"]);
        assert!(out.contains(if state == "wrong" { "E423: " } else { "no readable checksum file" }), "{state}: {out}");
    }
    std::fs::remove_file(sum_file(&a)).unwrap();
    let (ok, out) = demo(&d, &["--yes", "--effing-send-it", "restore", "yp3", a.to_str().unwrap()]);
    assert!(!ok || out.contains("done: "), "{out}");
    assert!(!out.contains("E433"), "{out}");
    assert!(std::fs::read(&a).unwrap() == img && !sum_file(&a).exists(), "it is given no checksum");
    std::fs::remove_dir_all(&d).unwrap();
}

/// A raw image may be a first flash: `flash PLAYER IMAGE --effing-send-it`
/// wants the waiver signed, which --yes doesn't do; a restore never asks.
#[cfg(target_os = "linux")]
#[test]
fn a_raw_image_needs_the_waiver() {
    let d = scratch("raw");
    let a = yp3_backup(&d, "yp3-11111111-20261201-000000-stock.bin", 1);
    let a = a.to_str().unwrap();
    let (ok, out) = demo(&d, &["--yes", "--effing-send-it", "flash", "yp3", a]);
    assert!(!ok && out.contains("E805: ") && !out.contains("Writing to the player"), "{out}");
    let (ok, out) = demo(&d, &["--yes", "--no-backsies", "--effing-send-it", "flash", "yp3", a]);
    assert!(ok && !out.contains("E805"), "{out}");
    let (ok, out) = demo(&d, &["--yes", "--effing-send-it", "restore", "yp3", a]);
    assert!(ok && !out.contains("E805"), "{out}");
    std::fs::remove_dir_all(&d).unwrap();
}

/// `restore` with no image: of several backups the player is read first,
/// then it asks, or stops with the list; one alone is taken; and one that
/// is damaged is said, and no reason to give up looking.
#[cfg(target_os = "linux")]
#[test]
fn restore_says_which() {
    let d = scratch("restore");
    let a = yp3_backup(&d, "yp3-11111111-20261201-000000-stock.bin", 1);
    let (ok, out) = demo(&d, &["--yes", "restore", "yp3"]);
    assert!(ok && out.contains(a.to_str().unwrap()) && out.contains("done: stock firmware restored"), "{out}");
    let b = yp3_backup(&d, "yp3-22222222-20261202-000000-stock.bin", 2);
    let (ok, out) = demo(&d, &["--yes", "restore", "yp3"]);
    let (read, list) = (out.find("found in download mode").expect("the player is read first"), out.find("E432: ").expect("then the list"));
    assert!(!ok && read < list && out.contains("rockslop-cli restore yp3 FILE"), "{out}");
    assert!([&a, &b].iter().all(|p| out.contains(p.to_str().unwrap())), "{out}");
    std::fs::remove_file(&a).unwrap();
    std::fs::write(&b, b"cut short").unwrap();
    let (ok, out) = demo(&d, &["--yes", "restore", "yp3"]);
    assert!(!ok && out.contains("not used ") && out.contains("unreadable: E422") && out.contains("E420: "), "{out}");
    std::fs::remove_dir_all(&d).unwrap();
}

/// The switches for runs on real players are in no ordinary build, and one
/// that has them says so when they are set.
#[test]
fn bench_switches() {
    // (the model question's: in the window's program too)
    for exe in [env!("CARGO_BIN_EXE_rockslop-cli"), env!("CARGO_BIN_EXE_rockslop")] {
        let has = |what: &[u8]| std::fs::read(exe).unwrap().windows(what.len()).any(|w| w == what);
        assert_eq!(has(b"ROCKSLOP_FAKE_BOARDS"), cfg!(feature = "bench"), "{exe}");
        assert!(cfg!(feature = "bench") || !has(b"ROCKSLOP_BENCH"), "{exe}");
    }
    let exe = std::fs::read(env!("CARGO_BIN_EXE_rockslop-cli")).unwrap();
    let there = exe.windows(14).any(|w| w == b"ROCKSLOP_BENCH");
    let o = Command::new(env!("CARGO_BIN_EXE_rockslop-cli")).arg("--help").env("ROCKSLOP_BENCH_STAY", "1").env("ROCKSLOP_BENCH_STOP", "7").stdin(Stdio::null()).output().unwrap();
    let said = String::from_utf8(o.stderr).unwrap();
    assert!(o.status.success());
    if cfg!(feature = "bench") {
        assert!(there && said.contains("ROCKSLOP_BENCH_STAY") && said.contains("after 7 sectors"), "{said}");
    } else {
        assert!(!there && said.is_empty(), "{said}");
    }
}

/// A bench's port that is no port stops the run before it looks at USB.
#[test]
fn a_port_that_is_none() {
    for p in ["", "usb5", "5-3.1.1 "] {
        let o = Command::new(env!("CARGO_BIN_EXE_rockslop-cli")).arg("status").env("ROCKSLOP_USB_PORT", p).stdin(Stdio::null()).output().unwrap();
        assert!(!o.status.success() && o.stdout.is_empty());
        assert!(String::from_utf8(o.stderr).unwrap().starts_with("E812: "), "{p:?}");
    }
}

/// An install goes on to its end when nobody reads its output any more
/// (`| head`): it must not stop in the middle of a write.
#[test]
fn a_closed_output_does_not_stop_an_install() {
    let d = scratch("closed");
    let mut c = Command::new(env!("CARGO_BIN_EXE_rockslop-cli"));
    for v in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "HOME", "APPDATA", "LOCALAPPDATA"] {
        c.env(v, &d);
    }
    c.arg("flash").arg(package(&d, "yp3", "flash/0x0000e000.bin")).args(["--demo", "--yes", "--no-backsies"]);
    let mut p = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop((p.stdout.take(), p.stderr.take()));
    let r = p.wait().unwrap();
    std::fs::remove_dir_all(&d).unwrap();
    assert!(r.success(), "{r}");
}

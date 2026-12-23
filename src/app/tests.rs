//! The app driven without a window: its own state and decisions
//! (`App::decide`) and what its buttons call, with a stand-in for the
//! players that only writes down what it is sent.

use super::*;
use rockslop::device::{Backend, Seen, Sink};
use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard};

pub(crate) fn is_key_pressed(_: KeyCode) -> bool {
    false
}
pub(crate) fn is_key_down(_: KeyCode) -> bool {
    false
}

type Sent = Arc<Mutex<Vec<Cmd>>>;

thread_local! {
    static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static SENT: Sent = Sent::default();
}

pub(super) fn get_dropped_files() -> Vec<macroquad::DroppedFile> {
    DROPPED.take().into_iter().map(|p| macroquad::DroppedFile { path: Some(p), bytes: None }).collect()
}

pub(super) fn release_list() -> Result<List, String> {
    Err("no releases in a test".into())
}

/// A YP3-S in download mode, for good: it says what it is, every job on
/// it ends well, and nothing is done.
struct StandIn(Sent);

pub(super) fn real_backend() -> Box<dyn Backend> {
    Box::new(StandIn(SENT.with(Arc::clone)))
}

impl Backend for StandIn {
    fn scan(&mut self, _: &Sink) -> Vec<Seen> {
        vec![Seen { kind: Kind::Yp3, mode: Mode::Rom, access: true, board: None }]
    }
    fn run(&mut self, cmd: Cmd, ev: &Sink) -> Result<(), String> {
        match &cmd {
            Cmd::Probe(kind) => {
                ev.send(Event::Board(Ident { kind: *kind, boards: vec![Board::Yp3S], why: "stand-in".into() }));
                ev.send(Event::Ready);
            }
            c if writes(c) => ev.send(Event::Done(Outcome::default())),
            _ => {}
        }
        self.0.lock().unwrap().push(cmd);
        Ok(())
    }
}

/// Whether a command writes to a player or a card (all that aren't known
/// not to).
fn writes(c: &Cmd) -> bool {
    !matches!(c, Cmd::Watch(_) | Cmd::Pick(_) | Cmd::Kick(_) | Cmd::Boot(_) | Cmd::Probe(_) | Cmd::Survey(_) | Cmd::Triage { .. } | Cmd::FindCard)
}

/// The stock backup there is.
const STOCK: &str = "yp3-3fa9c21e-20261106-231500-stock.bin";

fn stock(name: &str) -> PathBuf {
    let p = backup::dir().join(name);
    std::fs::write(&p, b"stock").unwrap();
    p
}

/// The app, with a data folder of its own. One at a time: the folder's
/// place is the process's.
struct Bench {
    app: App,
    dir: PathBuf,
    _one: MutexGuard<'static, ()>,
}

impl Bench {
    fn new(demo: bool) -> Bench {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/app-tests");
        let data = dir.join("data");
        for v in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "APPDATA", "LOCALAPPDATA", "HOME"] {
            std::env::set_var(v, &data);
        }
        assert!(backup::data_dir().starts_with(&data));
        std::fs::create_dir_all(backup::dir()).unwrap();
        let _ = std::fs::remove_file(backup::data_dir().join("waiver"));
        assert!(!consent::signed());
        // one stock backup, for RETURN TO STOCK
        for old in std::fs::read_dir(backup::dir()).unwrap() {
            std::fs::remove_file(old.unwrap().path()).unwrap();
        }
        stock(STOCK);
        SENT.with(|s| s.lock().unwrap().clear());
        let opts = Opts {
            demo,
            auto: false,
            kind: Kind::Yp3,
            board: None,
            flavour: None,
            package: None,
            mouse: None,
            tips_now: false,
            quiz: None,
            update_check: false,
            newer: None,
            anyway: false,
            pre_release: false,
        };
        let mut app = App::build(Hub::start(real_backend()), opts, Audio::silent(), Late(None), Late(None), Late(None));
        app.go(Screen::Select);
        Bench { app, dir, _one: one }
    }

    /// Frames until `done`.
    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        for _ in 0..4000 {
            if done(&self.app) {
                return;
            }
            self.app.decide(0.05, vec2(-1.0, -1.0), false, false, false);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        panic!("never came: {what} (on {:?})", self.app.screen);
    }

    /// What was sent that writes, up to now, forgotten.
    fn take(&mut self) -> Vec<Cmd> {
        let sent = self.sent();
        SENT.with(|s| s.lock().unwrap().clear());
        sent
    }

    /// What was sent that writes.
    fn sent(&mut self) -> Vec<Cmd> {
        // the worker has it by its next answer
        std::thread::sleep(std::time::Duration::from_millis(100));
        SENT.with(|s| s.lock().unwrap().iter().filter(|c| writes(c)).cloned().collect())
    }

    fn package(&self, name: &str) -> PathBuf {
        let p = self.dir.join(format!("{name}.tar.xz"));
        std::fs::write(&p, package_of(name)).unwrap();
        p
    }

    /// From the select screen to a package of its own, checked, on the
    /// payload screen.
    fn payload(&mut self, package: &Path) {
        self.app.manual = true;
        self.app.install(Board::Yp3S);
        self.until("the payload screen", |a| a.screen == Screen::Payload);
        self.app.picked(package.into());
        self.until("the package, checked", |a| matches!(a.pkg.as_ref().map(|p| &p.state), Some(PkgState::Ok)));
    }

    /// Rockbox installed, on the complete screen.
    fn installed(&mut self) {
        let p = self.package("a");
        self.payload(&p);
        self.app.waived = true;
        self.app.flash_pressed();
        self.until("the end of the install", |a| a.screen == Screen::Complete);
        assert!(matches!(&self.take()[..], [Cmd::Flash { .. }]));
    }

    /// NOT SURE? on the link screen, the quiz's answers, INSTALL ROCKBOX,
    /// and the player linked.
    fn quiz(&mut self, usb: &str) {
        assert_eq!(self.app.screen, Screen::Link);
        self.app.opts.quiz = Some(["NO", "NO", "YES", usb, "install"].map(String::from).to_vec());
        self.app.open_quiz();
        self.until("the quiz's end", |a| a.screen == Screen::Link);
        self.until("a job, or the payload screen", |a| matches!(a.screen, Screen::Payload | Screen::Execute));
    }
}

fn package_of(version: &str) -> Vec<u8> {
    let manifest = format!("format=2\ntarget=yp3\nboards=yp3,yp3-s,yp3-a\nversion={version}\n");
    let image = [7u8; 64];
    let sums = format!("{}  flash/0x0000e000.bin\n", rockslop::pkg::hex(&rockslop::pkg::sha256(&image)));
    let mut t = tar::Builder::new(Vec::new());
    for (name, data) in [("MANIFEST", manifest.as_bytes()), ("SHA256SUMS", sums.as_bytes()), ("flash/0x0000e000.bin", &image)] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, name, data).unwrap();
    }
    let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
    std::io::Write::write_all(&mut w, &t.into_inner().unwrap()).unwrap();
    w.finish().unwrap()
}

/// The waiver signed in the demo, DEMO off, FLASH: it is asked again.
#[test]
fn a_demo_waiver_is_none_for_a_player() {
    let mut b = Bench::new(true);
    let p = b.package("a");
    b.payload(&p);
    b.app.flash_pressed();
    b.app.waiver_did(waiver::Out::Signed);
    b.app.waiver_did(waiver::Out::Done);
    b.app.waiver = None;
    b.until("the demo's end", |a| a.screen == Screen::Complete);
    SENT.with(|s| s.lock().unwrap().clear());
    b.app.go(Screen::Select);
    b.app.set_demo(false);
    b.payload(&p);
    b.app.flash_pressed();
    assert!(b.app.waiver.is_some(), "the waiver opens");
    assert!(b.sent().is_empty(), "nothing goes to the player before it");
}

/// RETURN TO STOCK, then NOT SURE?, the quiz and INSTALL ROCKBOX: an
/// install, not a restore.
#[test]
fn install_after_return_to_stock() {
    let mut b = Bench::new(false);
    b.installed();
    b.app.done_to_stock();
    b.quiz("USB-C");
    assert_eq!((b.sent().len(), b.app.screen), (0, Screen::Payload));
}

/// WRONG MODEL? PICK ANOTHER (YP3-A), then NOT SURE?, the quiz says YP3-S
/// and INSTALL ROCKBOX: no flag for the YP3-A.
#[test]
fn install_after_another_model() {
    let mut b = Bench::new(false);
    b.installed();
    b.app.repicked(Board::Yp3A);
    b.quiz("USB-C");
    assert_eq!((b.sent().len(), b.app.screen), (0, Screen::Payload));
}

/// And without the detour each does what it says, at once.
#[test]
fn the_way_back_and_another_model() {
    let mut b = Bench::new(false);
    b.installed();
    b.app.done_to_stock();
    b.until("the restore", |a| a.screen == Screen::Complete);
    assert!(matches!(&b.take()[..], [Cmd::Restore { kind: Kind::Yp3, image, force: false }] if image.ends_with(STOCK)));
    b.app.repicked(Board::Yp3A);
    b.until("the flag", |a| a.screen == Screen::Complete);
    assert!(matches!(&b.sent()[..], [Cmd::Flag(FlagAction::Set(Board::Yp3A, _))]));
}

/// A file dialog left open answers, and a file is dropped, while `ask`
/// waits for `yes`: what is flashed is the package it was about.
fn another_file_meanwhile(ask: fn(&mut App), yes: fn(&mut App), anyway: bool) {
    let mut b = Bench::new(false);
    let (signed, other, dropped) = (b.package("signed"), b.package("other"), b.package("dropped"));
    b.payload(&signed);
    let (tx, rx) = channel();
    b.app.pick_rx = Some(rx);
    ask(&mut b.app);
    tx.send(Some(other)).unwrap();
    b.until("the file dialog's answer", |a| a.pick_rx.is_none());
    DROPPED.set(vec![dropped]);
    b.until("the dropped file", |_| DROPPED.with_borrow(Vec::is_empty));
    yes(&mut b.app);
    let sent = b.sent();
    assert!(matches!(&sent[..], [Cmd::Flash { package, any_board, .. }] if *package == signed && *any_board == anyway), "{sent:?}");
}

#[test]
fn another_file_behind_the_waiver() {
    another_file_meanwhile(App::flash_pressed, |a| a.waiver_did(waiver::Out::Done), false);
}

#[test]
fn another_file_behind_flash_anyway() {
    let yes = |a: &mut App| {
        a.waived = true;
        a.sure_yes();
    };
    another_file_meanwhile(App::ask_sure, yes, true);
}

/// FLASH ANYWAY, and its waiver closed: a later FLASH is a plain one.
#[test]
fn flash_anyway_is_for_one_go() {
    let mut b = Bench::new(false);
    let p = b.package("a");
    b.payload(&p);
    b.app.ask_sure();
    b.app.sure_yes();
    b.app.waiver_did(waiver::Out::Cancelled);
    b.app.waiver = None;
    b.app.flash_pressed();
    b.app.waiver_did(waiver::Out::Done);
    let sent = b.sent();
    assert!(matches!(&sent[..], [Cmd::Flash { any_board: false, .. }]), "{sent:?}");
}

/// Another stock backup turns up after RETURN TO STOCK's screen was drawn:
/// it isn't the one that goes on the player.
#[test]
fn another_stock_backup_meanwhile() {
    let mut b = Bench::new(false);
    b.installed();
    stock("yp3-0badf00d-20261207-101500-stock.bin");
    b.app.done_to_stock();
    b.until("a job, or the payload screen", |a| matches!(a.screen, Screen::Payload | Screen::Execute));
    let sent = b.sent();
    assert!(sent.is_empty(), "{sent:?}");
}

// ------------------------------------------------------------- the guard

/// Something changes between the word and the write: nothing is sent, the
/// user is told, on the screen that asks, and the next press works.
fn refused(change: fn(&mut Bench)) {
    let mut b = Bench::new(false);
    let p = b.package("a");
    b.payload(&p);
    b.app.flash_pressed();
    change(&mut b);
    b.app.waiver_did(waiver::Out::Done);
    b.app.waiver = None;
    assert_eq!((b.sent().len(), b.app.screen), (0, Screen::Payload));
    assert!(b.app.changed.is_some() && b.app.tip().is_some_and(|t| t.tip == Tip::Changed));
    b.app.flash_pressed();
    b.app.waiver_did(waiver::Out::Done);
    assert_eq!((b.sent().len(), b.app.screen), (1, Screen::Execute));
}

#[test]
fn another_package() {
    refused(|b| {
        let p = b.package("other");
        b.app.load_package(p);
    });
}

/// The same path loaded again: another file may be there now.
#[test]
fn the_package_loaded_again() {
    refused(|b| {
        b.app.time += 1.0;
        let p = b.package("a");
        b.app.load_package(p);
    });
}

#[test]
fn another_model() {
    refused(|b| b.app.board = Some(Ident { kind: Kind::Yp3, boards: vec![Board::Yp3T28m], why: String::new() }));
}

#[test]
fn a_real_player_for_the_demos() {
    refused(|b| b.app.opts.demo = !b.app.opts.demo);
}

/// The word for one job is none for another.
#[test]
fn a_word_is_for_its_job() {
    let mut b = Bench::new(false);
    let p = b.package("a");
    b.payload(&p);
    let card = |m: &str| Offer { mount: m.into(), label: String::new(), size: 0, fs: String::new(), record: None };
    let jobs = |a: &App| {
        vec![
            a.flash_cmd(false).unwrap(),
            a.flash_cmd(true).unwrap(),
            a.sync_cmd().unwrap(),
            a.sync_to_cmd(&card("/a")).unwrap(),
            a.sync_to_cmd(&card("/b")).unwrap(),
            a.restore_cmd("a.bin".into()),
            a.restore_cmd("b.bin".into()),
            a.flag_cmd(Board::Yp3),
            a.flag_cmd(Board::Yp3A),
        ]
    };
    for (i, said) in jobs(&b.app).iter().enumerate() {
        for (k, cmd) in jobs(&b.app).into_iter().enumerate() {
            let sure = b.app.word(said);
            assert_eq!(b.app.is_for(&sure, &cmd), i == k, "{said:?} for {cmd:?}");
            if i != k {
                b.app.write(cmd, sure);
                assert_eq!(b.app.screen, Screen::Payload);
            }
        }
    }
    assert!(b.sent().is_empty());
    // the player's language is no other job
    let sure = b.app.word(&b.app.flash_cmd(false).unwrap());
    let Some(Cmd::Flash { kind, package, any_board, model, pick, ask, .. }) = b.app.flash_cmd(false) else { panic!() };
    assert!(b.app.is_for(&sure, &Cmd::Flash { kind, package, any_board, model, pick, ask, lang: Some("deutsch".into()) }));
}

/// RETURN TO STOCK with no image here: the file given is the one that goes
/// back, at once; and so it is after RETRY of a restore of another.
#[test]
fn the_image_given_goes_back() {
    let mut b = Bench::new(true);
    std::fs::remove_file(backup::dir().join(STOCK)).unwrap();
    let p = b.package("a");
    b.payload(&p);
    b.app.return_to_stock();
    assert_eq!((b.sent().len(), b.app.screen), (0, Screen::Payload));
    b.app.picked("given.bin".into());
    b.until("the restore", |a| a.screen == Screen::Complete);
    assert!(matches!(&b.take()[..], [Cmd::Restore { .. }]));
    // one that rockslop doesn't know failed; there is still none here
    b.app.go(Screen::Payload);
    b.app.restore_anyway("unknown.bin".into());
    b.app.go(Screen::Fail);
    b.app.job = Job { restoring: true, image: b.app.job.image.take(), ..Default::default() };
    b.take();
    b.app.retry();
    b.until("the payload screen", |a| a.screen == Screen::Payload);
    assert!(b.app.to_stock && b.sent().is_empty());
    b.app.picked("given.bin".into());
    b.until("the restore", |a| a.screen == Screen::Complete);
    assert!(matches!(&b.sent()[..], [Cmd::Restore { .. }]));
}

/// RETRY of a failed restore is one press.
#[test]
fn a_restore_again() {
    let mut b = Bench::new(false);
    b.installed();
    b.app.done_to_stock();
    b.until("the restore", |a| a.screen == Screen::Execute);
    b.app.go(Screen::Fail);
    b.take();
    b.app.retry();
    b.until("the restore", |a| a.screen == Screen::Execute);
    assert!(matches!(&b.sent()[..], [Cmd::Restore { image, .. }] if image.ends_with(STOCK)));
}

/// `App::write` is the one place that sends what writes.
#[test]
fn only_write_sends_what_writes() {
    let harmless = ["Cmd::Watch(", "Cmd::Pick(", "Cmd::Kick(", "Cmd::Probe(", "Cmd::Survey(", "Cmd::Triage {", "Cmd::FindCard"];
    for (name, src) in [("app.rs", include_str!("../app.rs")), ("quiz.rs", include_str!("quiz.rs"))] {
        for (i, _) in src.match_indices("hub.send(") {
            let sent = &src[i + "hub.send(".len()..];
            assert!(harmless.iter().any(|h| sent.starts_with(h)), "{name}: {}", sent.lines().next().unwrap());
        }
    }
    assert_eq!(include_str!("guard.rs").matches("hub.send(").count(), 1);
}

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

/// What the player on USB is, and says it is.
type Plugged = Arc<Mutex<(Kind, Vec<Board>)>>;

/// The next restore's image isn't the player's: these are.
type Fit = Arc<Mutex<Vec<Backup>>>;

thread_local! {
    static PLUGGED: Plugged = Arc::new(Mutex::new((Kind::Yp3, vec![Board::Yp3S])));
    static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static SENT: Sent = Sent::default();
    static FIT: Fit = Fit::default();
    /// the player is in its own firmware
    static STOCK_MODE: Arc<std::sync::atomic::AtomicBool> = Arc::default();
}

pub(super) fn get_dropped_files() -> Vec<macroquad::DroppedFile> {
    DROPPED.take().into_iter().map(|p| macroquad::DroppedFile { path: Some(p), bytes: None }).collect()
}

pub(super) fn release_list() -> Result<List, String> {
    Err("no releases in a test".into())
}

/// The player of `plug` in download mode, for good (a YP3-S at first): it
/// says what it is, every job on it ends well, and nothing is done.
struct StandIn(Sent, Plugged, Fit, Arc<std::sync::atomic::AtomicBool>);

pub(super) fn real_backend() -> Box<dyn Backend> {
    Box::new(StandIn(SENT.with(Arc::clone), PLUGGED.with(Arc::clone), FIT.with(Arc::clone), STOCK_MODE.with(Arc::clone)))
}

impl Backend for StandIn {
    fn scan(&mut self, _: &Sink) -> Vec<Seen> {
        let mode = if self.3.load(Ordering::Relaxed) { Mode::Stock } else { Mode::Rom };
        vec![Seen { kind: self.1.lock().unwrap().0, mode, access: true, board: None }]
    }
    fn run(&mut self, cmd: Cmd, ev: &Sink) -> Result<(), String> {
        match &cmd {
            Cmd::Probe(_) => {
                let (kind, boards) = self.1.lock().unwrap().clone();
                ev.send(Event::Board(Ident { kind, boards, why: "stand-in".into() }));
                ev.send(Event::Ready);
            }
            Cmd::Restore { .. } if !self.2.lock().unwrap().is_empty() => {
                ev.send(Event::Stocks(std::mem::take(&mut self.2.lock().unwrap())));
                self.0.lock().unwrap().push(cmd);
                return Err("E432: this image is not this player's".into());
            }
            // (the model as picked, on a player that doesn't say one)
            Cmd::Flag(FlagAction::Set(board, how)) => {
                let fresh = self.1.lock().unwrap().1 != [*board];
                ev.send(Event::Done(Outcome { model: Some(flag::Flag { board: *board, how: *how, firm: 0 }), fresh, ..Default::default() }));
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

/// Another player on USB: a model, or a few it can be, as it says.
fn plug(boards: &[Board]) {
    PLUGGED.with(|p| *p.lock().unwrap() = (boards.first().map_or(Kind::Yp3, |b| b.kind()), boards.to_vec()));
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
        // (what they check is in English)
        let one = crate::i18n::ONE_LANG.lock().unwrap_or_else(|e| e.into_inner());
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/app-tests");
        let data = dir.join("data");
        for v in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "APPDATA", "LOCALAPPDATA", "HOME"] {
            std::env::set_var(v, &data);
        }
        assert!(backup::data_dir().starts_with(&data));
        std::fs::create_dir_all(backup::dir()).unwrap();
        let _ = std::fs::remove_file(backup::data_dir().join("waiver"));
        let _ = std::fs::remove_file(backup::data_dir().join("asked-reports"));
        assert!(!consent::signed());
        // one stock backup, for RETURN TO STOCK
        for old in std::fs::read_dir(backup::dir()).unwrap() {
            std::fs::remove_file(old.unwrap().path()).unwrap();
        }
        stock(STOCK);
        SENT.with(|s| s.lock().unwrap().clear());
        plug(&[Board::Yp3S]);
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
        std::fs::write(&p, package_of(name, PLUGGED.with(|p| p.lock().unwrap().0))).unwrap();
        p
    }

    /// From the select screen to a package of its own, checked, on the
    /// payload screen.
    fn payload(&mut self, package: &Path) {
        self.app.manual = true;
        let first = PLUGGED.with(|p| p.lock().unwrap().1[0]);
        self.app.install(first);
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

fn package_of(version: &str, kind: Kind) -> Vec<u8> {
    let (boards, file) = if kind == Kind::Ts17 { ("ts17,ts28", "flash/0x00014000.bin") } else { ("yp3,yp3-s,yp3-a", "flash/0x0000e000.bin") };
    let manifest = format!("format=2\ntarget={}\nboards={boards}\nversion={version}\n", kind.id());
    let image = [7u8; 64];
    let sums = format!("{}  {file}\n", rockslop::pkg::hex(&rockslop::pkg::sha256(&image)));
    let mut t = tar::Builder::new(Vec::new());
    for (name, data) in [("MANIFEST", manifest.as_bytes()), ("SHA256SUMS", sums.as_bytes()), (file, &image)] {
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
    assert!(matches!(&b.take()[..], [Cmd::Restore { kind: Kind::Yp3, image, force: false, .. }] if image.ends_with(STOCK)));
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
    // the stock screen has it: the button there is for it
    assert!(b.app.screen == Screen::Payload && b.app.to_stock);
    b.app.return_to_stock();
    assert!(matches!(&b.sent()[..], [Cmd::Restore { image, .. }] if image.ends_with("yp3-0badf00d-20261207-101500-stock.bin")));
}

// ------------------------------------------- another player, and once more

const NEXT: fn(&App) -> bool = |a| !matches!(a.screen, Screen::Link);

/// PICK ANOTHER on one player, and another model linked: no flag, and the
/// list to pick from is there again; the same for one with a few models.
#[test]
fn another_player_after_pick_another() {
    let mut b = Bench::new(false);
    plug(&[Board::Yp3]);
    b.installed();
    b.app.repicked(Board::Yp3A);
    plug(&[Board::Yp3S]);
    b.until("a job, or a screen that asks", NEXT);
    let sent = b.sent();
    assert!(sent.is_empty(), "{sent:?}");
    assert!(b.app.screen == Screen::Complete && b.app.repick_open);
    b.app.repicked(Board::Yp3A);
    b.until("the flag", |a| a.screen == Screen::Complete);
    assert!(matches!(&b.sent()[..], [Cmd::Flag(FlagAction::Set(Board::Yp3A, _))]));
}

/// The screen after the first start of a model somebody picked: a wrong one
/// leads to the next models, each written alone, until one is right or
/// there are none.
#[test]
fn the_screen_after_a_pick() {
    use rockslop::device::screen::Shows;
    use screen::ScreenAsk;
    let mut b = Bench::new(false);
    let done = |b: &mut Bench| b.until("the end of the job", |a| a.screen == Screen::Complete);
    // a player that says which model it is: no question
    plug(&[Board::Yp3]);
    b.installed();
    assert_eq!(b.app.screen_ask, ScreenAsk::Off);
    // PICK ANOTHER on one that doesn't
    plug(&[Board::Yp3, Board::Yp3A]);
    b.app.repicked(Board::Yp3S);
    done(&mut b);
    assert_eq!(b.app.screen_ask, ScreenAsk::Asked(Board::Yp3S));
    // the way back into download mode names the picked model's key only
    // until its screen is wrong
    assert!(b.app.tried.is_empty());
    b.app.shows(Shows::Inverted);
    assert!(b.app.repick_open && b.app.screen_ask == ScreenAsk::Off);
    assert_eq!(b.app.next_models.first(), Some(&Board::Yp3));
    b.app.link_board = Board::Yp3S;
    assert!(b.app.link_plan().0.iter().any(|s| s.sub.contains("YP3-A: Right")));
    b.take();
    b.app.repicked(Board::Yp3);
    done(&mut b);
    assert!(matches!(&b.sent()[..], [Cmd::Flag(FlagAction::Set(Board::Yp3, _))]));
    assert_eq!(b.app.screen_ask, ScreenAsk::Asked(Board::Yp3));
    // the YP3 is out, and the YP3-C with it
    b.app.shows(Shows::Garbled);
    assert_eq!(b.app.next_models, [Board::Yp3A]);
    b.app.repicked(Board::Yp3A);
    done(&mut b);
    b.app.shows(Shows::Garbled);
    assert!(b.app.screen_ask == ScreenAsk::Stuck && !b.app.repick_open);
    // right ends it
    b.app.screen_ask = ScreenAsk::Asked(Board::Yp3A);
    b.app.shows(Shows::Right);
    assert!(b.app.screen_ask == ScreenAsk::Off && b.app.tried.is_empty() && !b.app.repick_open);
}

/// The window closes at any time but in the middle of a write to the
/// player or its card.
#[test]
fn the_window_stays_open_during_a_write() {
    let mut b = Bench::new(false);
    assert!(b.app.may_close());
    b.app.hub.busy = true;
    use Phase::*;
    for (p, may) in [(Connect, true), (Backup, true), (Verify, true), (Write, false), (Check, false), (Reboot, true), (Sync, false), (Eject, false), (Done, true)] {
        b.app.job.phase = Some(p);
        let said = b.app.log.len();
        assert_eq!(b.app.may_close(), may, "{p:?}");
        assert_eq!(b.app.log.len() > said, !may, "{p:?}: it says why");
    }
    // the card step waiting for a card, and a job that failed in a write
    b.app.job.phase = Some(Sync);
    b.app.job.need_card = true;
    assert!(b.app.may_close());
    b.app.job = Job { phase: Some(Write), ended: Some(1.0), ..Default::default() };
    assert!(b.app.may_close());
}

/// A stock version rockslop doesn't list: once a model's screen is right,
/// its owner may report it, once.
#[test]
fn a_new_version_is_reported_once() {
    use rockslop::{device::screen::Shows, newstock::NewStock};
    use screen::ScreenAsk;
    let mut b = Bench::new(false);
    plug(&[Board::Yp3S, Board::Yp3A]);
    b.installed();
    let how = flag::How::Gui;
    let model = |board| Some(flag::Flag { board, how, firm: 0x1a4c00 });
    let new = NewStock { unit: 0x1234_5678, firm: (0xE000, 0x1a4c00), ..Default::default() };
    let first = Outcome { model: model(Board::Yp3S), fresh: true, new: Some(new), keys: vec!["RIGHT 0x001".into()], ..Default::default() };
    b.app.ask_screen(&first);
    // the wrong model, then the right one, set alone
    b.app.shows(Shows::Garbled);
    assert!(b.app.repick_open && b.app.news.is_some());
    b.app.repicked(Board::Yp3A);
    b.until("the flag", |a| a.screen == Screen::Complete);
    b.app.shows(Shows::Right);
    assert_eq!(b.app.screen_ask, ScreenAsk::Keys, "the screen alone doesn't make it work");
    b.app.keys_work(false);
    assert_eq!((b.app.screen_ask, b.app.news.as_ref().unwrap().title().as_str()), (ScreenAsk::Report, "Screen right, keys not: YP3-A, stock 1a4c00"));
    b.app.keys_work(true);
    let n = b.app.news.clone().unwrap();
    assert_eq!(n.title(), "Works: YP3-A, stock 1a4c00");
    assert!(n.text().contains("model picked: YP3-S\nmodel that worked: YP3-A\n") && n.text().contains("keys: RIGHT 0x001\n"));
    b.app.report_done();
    assert!(b.app.screen_ask == ScreenAsk::Off && b.app.news.is_none());
    // the same player again: not asked
    b.app.ask_screen(&first);
    b.app.shows(Shows::Right);
    assert_eq!(b.app.screen_ask, ScreenAsk::Off);
    // no model fits: what was tried goes in its triage
    b.app.ask_screen(&first);
    b.app.tried = vec![Board::Yp3A, Board::Yp3];
    b.app.shows(Shows::Garbled);
    assert_eq!(b.app.screen_ask, ScreenAsk::Stuck);
    b.app.open_triage();
    assert_eq!(b.app.hunt.as_ref().unwrap().answers, [("Models tried".to_string(), "YP3-S: garbled".to_string())]);
}

/// A player that says less, or nothing, than at the press can be the same:
/// one press is enough.
#[test]
fn a_player_that_tells_less() {
    for now in [&[Board::Yp3, Board::Yp3S][..], &[Board::Yp3S]] {
        let mut b = Bench::new(false);
        plug(&[Board::Yp3S, Board::Yp3A]);
        b.installed();
        b.app.repicked(Board::Yp3A);
        plug(now);
        b.until("the flag", |a| a.screen == Screen::Complete);
        assert_eq!(b.sent().len(), 1, "{now:?}");
    }
}

/// RETURN TO STOCK on one player, and another model linked.
#[test]
fn another_player_after_return_to_stock() {
    let mut b = Bench::new(false);
    plug(&[Board::Yp3]);
    b.installed();
    b.app.done_to_stock();
    plug(&[Board::Yp3S]);
    b.until("a job, or the payload screen", NEXT);
    let sent = b.sent();
    assert!(sent.is_empty(), "{sent:?}");
    // still in RETURN TO STOCK: its button is the one there
    assert!(b.app.screen == Screen::Payload && b.app.to_stock);
    b.app.return_to_stock();
    assert!(matches!(&b.sent()[..], [Cmd::Restore { .. }]));
}

/// An image and its checksum file, as rockslop keeps one.
fn keep(p: &Path, img: &[u8]) {
    std::fs::write(p, img).unwrap();
    std::fs::write(backup::sidecar(p), backup::sum_line("x", img)).unwrap();
}

/// A whole YP3 flash with stock firmware rockslop doesn't know.
fn yp3(name: &str) -> PathBuf {
    let mut img = vec![0x5au8; Kind::Yp3.geometry().size as usize];
    img[0xD010..0xD014].copy_from_slice(b"FIRM");
    img[0xD014..0xD018].copy_from_slice(&0xE000u32.to_le_bytes());
    img[0xD018..0xD01C].copy_from_slice(&0x17_0000u32.to_le_bytes());
    let p = backup::dir().join(name);
    keep(&p, &img);
    p
}

/// A whole TS17-family flash, saying it is `model`.
fn lark(model: &str, name: &str) -> PathBuf {
    use rockslop::device::rdm::{Rdm, XIP_RUN};
    let mut plain = vec![0x5au8; Kind::Ts17.geometry().size as usize];
    plain[0x1000..0x1004].copy_from_slice(b"ACPT");
    plain[0x1338..0x1358].fill(0);
    plain[0x1338..0x1338 + model.len()].copy_from_slice(model.as_bytes());
    let p = backup::dir().join(name);
    keep(&p, &Rdm::new().encode(&plain, XIP_RUN));
    p
}

/// The same with `at` holding `data` (as the CPU reads it).
fn lark_with(name: &str, at: usize, data: &[u8]) -> PathBuf {
    use rockslop::device::rdm::{Rdm, XIP_RUN};
    let p = lark("xlx_58209_TS17_01", name);
    let mut plain = Rdm::new().decode(&std::fs::read(&p).unwrap(), XIP_RUN);
    plain[at..at + data.len()].copy_from_slice(data);
    keep(&p, &Rdm::new().encode(&plain, XIP_RUN));
    p
}

/// A half-written flash an older version kept as stock (the rescue stub
/// is in it), newer than the stock backup: it is never the one.
#[test]
fn a_half_written_backup_is_not_offered() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let k = lark("xlx_58209_TS17_01", "ts17-11111111-20261201-000000-stock.bin");
    lark_with("ts17-11111111-20261202-000000-stock.bin", 0x14008, b"RBRS");
    b.installed();
    b.app.done_to_stock();
    b.until("the restore", |a| a.screen == Screen::Complete);
    let sent = b.take();
    assert!(matches!(&sent[..], [Cmd::Restore { image, .. }] if *image == k), "{sent:?}");
}

/// Two stock backups that differ, and nothing says which is the player's:
/// none is sent till the user picks one and presses the button, then that.
#[test]
fn the_user_picks_of_several() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let old = lark("xlx_58209_TS17_01", "ts17-11111111-20261201-000000-stock.bin");
    let new = lark_with("ts17-22222222-20261202-000000-stock.bin", 0x20000, b"another build");
    b.installed();
    b.app.done_to_stock();
    b.until("a job, or the payload screen", NEXT);
    assert!(b.sent().is_empty());
    assert_eq!((b.app.screen, b.app.to_stock, b.app.stock.is_none()), (Screen::Payload, true, true));
    assert_eq!(b.app.stocks.iter().map(|s| &s.path).collect::<Vec<_>>(), [&new, &old]);
    let pick = b.app.stocks[1].clone();
    b.app.pick_stock(pick);
    assert!(b.sent().is_empty(), "a pick isn't the word yet");
    // the player says again what it is: the pick stands
    b.app.fit_stock();
    b.app.return_to_stock();
    let sent = b.sent();
    assert!(matches!(&sent[..], [Cmd::Restore { image, .. }] if *image == old), "{sent:?}");
}

/// The restore says the image isn't the player's, and which here are: they
/// are on the panel, none picked, and the next press is for the one picked.
#[test]
fn the_restore_offers_those_that_fit() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let k = lark("xlx_58209_TS17_01", "ts17-11111111-20261201-000000-stock.bin");
    b.installed();
    let one = backup::list(Kind::Ts17);
    FIT.with(|f| *f.lock().unwrap() = one.clone());
    b.app.done_to_stock();
    b.until("the restore", |a| a.screen == Screen::Execute);
    b.until("the list", |a| a.screen != Screen::Execute);
    b.take();
    assert_eq!((b.app.screen, b.app.to_stock, b.app.stock.is_none()), (Screen::Payload, true, true));
    assert_eq!(b.app.stocks.iter().map(|s| &s.path).collect::<Vec<_>>(), [&k]);
    assert!(b.app.stock_note.is_some());
    b.app.return_to_stock();
    assert!(b.sent().is_empty(), "none is picked yet");
    b.app.pick_stock(one[0].clone());
    b.app.return_to_stock();
    assert!(matches!(&b.sent()[..], [Cmd::Restore { image, .. }] if *image == k));
}

/// Every backup in the list can be reached, however few fit.
#[test]
fn every_page_of_the_list() {
    assert_eq!(stock_page(3, 3, 0), (0..3, 0));
    for (len, fit) in [(4, 3), (9, 3), (5, 1), (2, 0), (7, 2)] {
        let (mut at, mut seen) = (0, vec![false; len]);
        for _ in 0..len {
            let (r, more) = stock_page(len, fit, at);
            assert_eq!(more, len - r.len());
            seen[r.clone()].fill(true);
            at = if r.end < len { r.end } else { 0 };
        }
        assert!(seen.iter().all(|s| *s), "{len} in {fit}");
    }
}

/// Why there is no stock backup to offer.
#[test]
fn why_there_is_none() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let none = |b: &mut Bench| {
        b.app.sel = idx(Kind::Ts17);
        b.app.look_for_stock();
        b.app.no_stock.clone()
    };
    assert_eq!(none(&mut b), "no stock backup on this computer");
    lark_with("ts17-11111111-20261202-000000-stock.bin", 0x14008, b"RBRS");
    assert_eq!(none(&mut b), "not whole stock firmware, so not used: ts17-11111111-20261202-000000-stock.bin");
}

/// The only backup here has no checksum that can be read: never sent by
/// RETURN TO STOCK. It is on the UNKNOWN FIRMWARE panel, that says what is
/// missing, and FLASH ANYWAY sends it with the user's yes, RETRY too. One
/// whose checksum is wrong has no such button.
#[test]
fn a_backup_without_a_checksum() {
    for (board, name) in [(Board::Ts17, "ts17-11111111-20261201-000000-stock.bin"), (Board::Yp3S, "yp3-11111111-20261201-000000-stock.bin")] {
        for sum in [None, Some(""), Some("3fa9c21e  x\n"), Some("wrong")] {
            let mut b = Bench::new(false);
            std::fs::remove_file(backup::dir().join(STOCK)).unwrap();
            plug(&[board]);
            let k = if board == Board::Ts17 { lark("xlx_58209_TS17_01", name) } else { yp3(name) };
            let side = backup::sidecar(&k);
            match sum {
                None => std::fs::remove_file(&side).unwrap(),
                Some("wrong") => std::fs::write(&side, backup::sum_line("x", b"what it was before")).unwrap(),
                Some(s) => std::fs::write(&side, s).unwrap(),
            }
            b.installed();
            b.app.done_to_stock();
            if sum == Some("wrong") {
                // it is sent, for the restore to say what is wrong with it
                b.until("the restore", |a| a.screen == Screen::Complete);
                assert!(matches!(&b.take()[..], [Cmd::Restore { image, unsummed: false, .. }] if *image == k));
                assert!(b.app.unsure().is_none());
                continue;
            }
            b.until("a job, or the payload screen", NEXT);
            assert!(b.sent().is_empty(), "{sum:?}");
            assert_eq!((b.app.screen, b.app.to_stock, b.app.stock.is_none()), (Screen::Payload, true, true));
            b.app.return_to_stock();
            assert!(b.sent().is_empty(), "{sum:?}: that button is no yes to it");
            let u = b.app.unsure().expect("on the panel");
            assert_eq!((&u.path, u.no_sum), (&k, true));
            assert!(u.text().contains(".sha256") && !u.text().contains(Doubt::Unlisted.text()), "{}", u.text());
            assert!(b.app.no_stock.contains(".sha256"), "{}", b.app.no_stock);
            b.app.restore_anyway(u.path);
            assert!(matches!(&b.take()[..], [Cmd::Restore { image, force: false, unsummed: true, .. }] if *image == k), "{sum:?}");
            b.app.go(Screen::Fail);
            b.app.retry();
            b.until("a job, or the payload screen", NEXT);
            assert!(matches!(&b.take()[..], [Cmd::Restore { image, unsummed: true, .. }] if *image == k), "{sum:?}: RETRY");
        }
    }
}

/// With a whole backup here too, that one is it, whichever is newer; and a
/// file given with no checksum waits for FLASH ANYWAY, not in the backups.
#[test]
fn a_file_without_a_checksum() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let k = lark("xlx_58209_TS17_01", "ts17-11111111-20261201-000000-stock.bin");
    let bare = lark_with("ts17-11111111-20261202-000000-stock.bin", 0x20000, b"another build");
    std::fs::remove_file(backup::sidecar(&bare)).unwrap();
    let p = b.package("a");
    b.payload(&p);
    b.app.to_stock = true;
    assert_eq!(b.app.stock.as_ref().map(|s| &s.path), Some(&k));
    assert!(b.app.unsure().is_none());
    let given = b.dir.join("given.bin");
    let _ = std::fs::remove_file(backup::sidecar(&given));
    std::fs::copy(&bare, &given).unwrap();
    let here = backup::list(Kind::Ts17).len();
    b.app.picked(given.clone());
    b.until("the check's end", |a| a.stock_rx.is_none());
    assert!(b.app.unsure().is_some_and(|u| u.no_sum && u.path == given));
    assert!(b.sent().is_empty() && backup::list(Kind::Ts17).len() == here && !backup::sidecar(&given).exists());
    // the same with its checksum: only not a firmware rockslop knows
    keep(&given, &std::fs::read(&bare).unwrap());
    b.app.picked(given.clone());
    b.until("the check's end", |a| a.stock_rx.is_none());
    assert!(b.app.unsure().is_some_and(|u| !u.no_sum && u.text() == Doubt::Unlisted.text()));
    b.app.restore_anyway(given.clone());
    assert!(matches!(&b.sent()[..], [Cmd::Restore { image, unsummed: false, .. }] if *image == given));
}

/// What was wrong with a file given in the image's place: said, and gone
/// once RETURN TO STOCK is pressed.
#[test]
fn a_bad_file_is_told_until_the_next_press() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let k = lark("xlx_58209_TS17_01", "ts17-11111111-20261201-000000-stock.bin");
    let p = b.package("a");
    b.payload(&p);
    b.app.to_stock = true;
    let bad = b.dir.join("bad.bin");
    std::fs::write(&bad, b"cut short").unwrap();
    b.app.picked(bad);
    b.until("the check's end", |a| a.stock_rx.is_none());
    assert!(matches!(&b.app.stock_note, Some((Lvl::Err, n)) if n.contains("bad.bin")));
    assert_eq!(b.app.stock.as_ref().map(|s| &s.path), Some(&k), "the image is still there");
    b.app.return_to_stock();
    assert!(b.app.stock_note.is_none());
    assert!(matches!(&b.sent()[..], [Cmd::Restore { image, .. }] if *image == k));
}

/// Two models' whole images here, the newest the other model's. The player
/// that says what it is gets its own at one press, and a press for the one
/// isn't one for the other.
#[test]
fn another_models_image() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let ts17 = lark("xlx_58209_TS17_01", "ts17-11111111-20261201-000000-stock.bin");
    let ts28 = lark("xlx_TS28", "ts17-22222222-20261202-000000-stock.bin");
    let is = |sent: &[Cmd], p: &Path| matches!(sent, [Cmd::Restore { image, .. }] if image == p);
    b.installed();
    b.app.done_to_stock();
    b.until("the restore", |a| a.screen == Screen::Complete);
    assert!(is(&b.take(), &ts17), "its own, though the other is newer");
    // it didn't say at the press: the newest was at hand, and is a TS28's
    b.app.board = None;
    b.app.stock = backup::stocks(Kind::Ts17).into_iter().map(|(b, _)| b).next();
    b.app.done_to_stock();
    b.until("a job, or the payload screen", NEXT);
    let sent = b.sent();
    assert!(sent.is_empty(), "{sent:?}");
    assert_eq!((b.app.screen, b.app.to_stock, b.app.stock.as_ref().map(|s| &s.path)), (Screen::Payload, true, Some(&ts17)));
    b.app.return_to_stock();
    assert!(is(&b.take(), &ts17));
    // and a TS28 after a TS17
    b.until("the restore", |a| a.screen == Screen::Complete);
    b.app.done_to_stock();
    plug(&[Board::Ts28]);
    b.until("a job, or the payload screen", NEXT);
    assert!(b.sent().is_empty());
    assert_eq!(b.app.stock.as_ref().map(|s| &s.path), Some(&ts28));
}

/// The newest backup is stock that rockslop doesn't know, as a unit's own
/// may be: an older one that names the player's model doesn't take its
/// place. One that can't be read does give way.
#[test]
fn an_unknown_stock_backup_stays() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    let known = lark("xlx_58209_TS17_01", "ts17-11111111-20261201-000000-stock.bin");
    let own = lark("", "ts17-22222222-20261202-000000-stock.bin");
    b.installed();
    assert_eq!(b.app.stock.as_ref().map(|s| &s.path), Some(&own));
    b.app.done_to_stock();
    b.until("the restore", |a| a.screen == Screen::Complete);
    let sent = b.take();
    assert!(matches!(&sent[..], [Cmd::Restore { image, .. }] if *image == own), "{sent:?}");
    std::fs::write(&own, b"cut short").unwrap();
    b.app.fit_stock();
    assert_eq!(b.app.stock.as_ref().map(|s| &s.path), Some(&known));
}

/// A restore of X fails, with another backup here: RETRY sends X.
#[test]
fn retry_restores_the_same_image() {
    let mut b = Bench::new(false);
    let p = b.package("a");
    b.payload(&p);
    b.app.restore_anyway("x.bin".into());
    b.app.go(Screen::Fail);
    b.take();
    b.app.retry();
    b.until("a job, or the payload screen", NEXT);
    let sent = b.sent();
    assert!(matches!(&sent[..], [Cmd::Restore { image, .. }] if *image == Path::new("x.bin")), "{sent:?}");
}

/// A model flag fails: RETRY writes that flag.
#[test]
fn retry_writes_the_same_flag() {
    let mut b = Bench::new(false);
    b.installed();
    b.app.repicked(Board::Yp3A);
    b.until("the flag", |a| a.screen == Screen::Execute);
    b.app.go(Screen::Fail);
    b.take();
    b.app.retry();
    b.until("a job, or the payload screen", NEXT);
    let sent = b.sent();
    assert!(matches!(&sent[..], [Cmd::Flag(FlagAction::Set(Board::Yp3A, _))]), "{sent:?}");
}

/// Clippy says it each time, GOT IT or not.
#[test]
fn the_tip_comes_again() {
    let mut b = Bench::new(false);
    let p = b.package("a");
    b.payload(&p);
    for n in 0..2 {
        b.app.flash_pressed();
        b.app.time += 1.0;
        b.app.load_package(p.clone());
        b.app.waiver_did(waiver::Out::Done);
        b.app.waiver = None;
        assert!(b.sent().is_empty());
        for _ in 0..40 {
            let (tip, now) = (b.app.tip(), b.app.time);
            b.app.clippy.update(now, 0.05, tip);
        }
        assert!(b.app.clippy.presence() > 0.5, "refusal {}", n + 1);
        b.app.clippy.got_it(Tip::Changed);
        for _ in 0..80 {
            let now = b.app.time;
            b.app.clippy.update(now, 0.05, None);
        }
        assert_eq!(b.app.clippy.presence(), 0.0);
    }
}

/// --auto, and DEMO switched off: nothing is pressed.
#[test]
fn auto_is_the_demos() {
    let mut b = Bench::new(true);
    b.app.opts.auto = true;
    b.app.set_demo(false);
    b.app.waived = true;
    let p = b.package("a");
    b.app.opts.package = Some(p.clone());
    b.payload(&p);
    for _ in 0..200 {
        b.app.decide(0.05, vec2(-1.0, -1.0), false, false, false);
    }
    let sent = b.sent();
    assert!(sent.is_empty() && b.app.waiver.is_none(), "{sent:?}");
}

/// `--package` with a real player: the file is loaded on the payload screen,
/// once, and nothing is written by itself.
#[test]
fn a_package_named_at_the_start() {
    let mut b = Bench::new(false);
    let p = b.package("a");
    b.app.opts.package = Some(p.clone());
    b.app.manual = true;
    b.app.install(Board::Yp3S);
    b.until("the package, checked", |a| matches!(a.pkg.as_ref().map(|p| &p.state), Some(PkgState::Ok)));
    assert!(b.app.screen == Screen::Payload && b.app.opts.package.is_none());
    assert!(b.sent().is_empty());
}

/// While the releases are asked for, no model is offered as ready.
#[test]
fn nothing_is_ready_before_the_releases_are_known() {
    let mut b = Bench::new(false);
    b.app.manual = false;
    b.app.rels = Rels::Asking;
    b.app.choose(Board::Yp4);
    assert_eq!((b.app.checking(), b.app.screen), (true, Screen::Select));
    b.app.rels = Rels::Failed("offline".into());
    b.app.choose(Board::Yp4);
    assert_eq!((b.app.checking(), b.app.screen), (false, Screen::Link));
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
                assert_ne!(b.app.screen, Screen::Execute);
                b.app.screen = Screen::Payload;
            }
        }
    }
    // and none of them for a player of another model; one that tells less
    // or nothing can still be the same
    let says = |a: &mut App, boards: &[Board]| a.board = Some(Ident { kind: Kind::Yp3, boards: boards.to_vec(), why: String::new() });
    for i in 0..jobs(&b.app).len() {
        let flash = i < 5;
        for (now, same) in [(&[Board::Yp3T28m][..], false), (&[Board::Yp3, Board::Yp3A], false), (&[Board::Yp3S, Board::Yp3A], true), (&[], true)] {
            says(&mut b.app, &[Board::Yp3S]);
            let sure = b.app.word(&jobs(&b.app)[i]);
            says(&mut b.app, now);
            // (a flash and a card go by the model picked, a YP3-S, where the
            // player leaves it open)
            let cmd = jobs(&b.app).swap_remove(i);
            assert_eq!(b.app.is_for(&sure, &cmd), same, "{cmd:?} on {now:?} (goes by the model: {flash})");
        }
    }
    says(&mut b.app, &[Board::Yp3S]);
    assert!(b.sent().is_empty());
    // the player's language is no other job
    let sure = b.app.word(&b.app.flash_cmd(false).unwrap());
    let Some(Cmd::Flash { kind, package, any_board, model, pick, ask, .. }) = b.app.flash_cmd(false) else { panic!() };
    assert!(b.app.is_for(&sure, &Cmd::Flash { kind, package, any_board, model, pick, ask, lang: Some("deutsch".into()) }));
}

/// RETURN TO STOCK with no image here: the file given is the one that goes
/// back, at once; and so it is after a failed restore of another.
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
    // (the demo takes any file for this one)
    let given = |sent: &[Cmd]| matches!(sent, [Cmd::Restore { image, .. }] if *image == Path::new(STOCK));
    assert!(given(&b.take()));
    // one that rockslop doesn't know failed; there is still none here
    b.app.go(Screen::Payload);
    b.app.restore_anyway("unknown.bin".into());
    b.app.go(Screen::Fail);
    b.take();
    b.app.go(Screen::Payload);
    b.app.return_to_stock();
    assert!(b.app.to_stock && b.sent().is_empty());
    b.app.picked("given.bin".into());
    b.until("the restore", |a| a.screen == Screen::Complete);
    assert!(given(&b.sent()));
}

/// The steps into download mode, and the hint beside them, name the
/// model's own key: the T28M and T24M have neither wheel nor centre key.
#[test]
fn download_steps_name_the_models_key() {
    let mut b = Bench::new(false);
    let a = &mut b.app;
    a.go(Screen::Link);
    for (m, key) in [
        (Board::Yp3, "HOLD DOWN"),
        (Board::Yp3S, "HOLD LEFT"),
        (Board::Yp3A, "HOLD RIGHT"),
        (Board::Yp3V, "HOLD VOL+"),
        (Board::Yp3T28m, "HOLD VOL+"),
        (Board::Yp3T24m, "HOLD VOL+"),
        (Board::Yp3C, "HOLD M"),
    ] {
        a.link_board = m;
        let steps = a.link_plan().0;
        assert!(steps.iter().any(|s| s.title == key), "{m:?}");
        assert_eq!(steps.iter().filter(|s| s.title.starts_with("HOLD")).count(), 1, "{m:?}");
        let centre = steps.iter().any(|s| s.sub.contains("centre key"));
        assert_eq!(centre, matches!(m, Board::Yp3 | Board::Yp3C), "{m:?}");
        let body = a.tip().expect("a hint").body;
        assert!(body.contains(&format!("hold {} before", key.trim_start_matches("HOLD "))), "{m:?}: {body}");
    }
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

/// `App::write` is the one place that sends what writes, however the code
/// is laid out; and the model question's answers come from its own buttons
/// and the demo's --auto.
#[test]
fn only_write_sends_what_writes() {
    let harmless = ["send(Cmd::Watch(", "send(Cmd::Pick(", "send(Cmd::Kick(", "send(Cmd::Probe(", "send(Cmd::Survey(", "send(Cmd::Triage{", "send(Cmd::FindCard)"];
    let other = ["poll()", "seen", "busy", "cancel()", "find(", "key_input(", "model_input("];
    let bare = |src: &str| src.split_whitespace().collect::<String>();
    let (app, quiz, guard) = (bare(include_str!("../app.rs")), bare(include_str!("quiz.rs")), bare(include_str!("guard.rs")));
    for (name, src) in [("app.rs", &app), ("quiz.rs", &quiz)] {
        for (i, _) in src.match_indices("self.hub") {
            let (at, uses) = (&src[i..src.len().min(i + 60)], &src[i + "self.hub".len()..]);
            let ok = uses.strip_prefix('.').is_some_and(|u| harmless.iter().chain(&other).any(|h| u.starts_with(h)));
            assert!(ok || uses.starts_with("=Hub::start("), "{name}: {at}");
        }
        assert!(!src.contains("put_model_input"), "{name}");
    }
    assert_eq!((app.matches(".model_input(").count(), quiz.matches(".model_input(").count()), (2, 0));
    assert_eq!((guard.matches("self.hub").count(), guard.matches("self.hub.send(cmd)").count()), (1, 1));
}

/// The YP3-C's test build in the release list: loaded by itself for that
/// model, picked or found on USB, and gone the moment it is another.
#[test]
fn a_test_build_stays_with_its_model() {
    let mut b = Bench::new(false);
    let release = |id: u64, tag: &str, only: Option<&str>| Release {
        id,
        tag: tag.into(),
        date: "2026-12-28".into(),
        prerelease: only.is_some(),
        only: only.map(String::from),
        // (nothing answers there: only which one it asks for counts)
        assets: vec![Asset { name: format!("rockbox-yp3-{tag}.tar.xz"), url: "https://127.0.0.1:1/x".into(), size: 1, sha256: None }],
    };
    let a = &mut b.app;
    a.rels = Rels::Ready(List { releases: vec![release(2, "test", Some("yp3-c")), release(1, "new", None)], stale: None });
    a.manual = false;
    let mut loads = |boards: &[Board]| {
        a.board = Some(Ident { kind: Kind::Yp3, boards: boards.to_vec(), why: String::new() });
        a.screen = Screen::Payload;
        a.retarget();
        a.auto_release();
        let f = a.pkg.as_ref().and_then(|p| p.from.as_ref()).expect("a release");
        assert!(f.latest);
        f.rel.tag.clone()
    };
    for other in [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Yp3V] {
        assert_eq!(loads(&[other]), "new", "{other:?}");
        assert_eq!(loads(&[Board::Yp3C]), "test", "after a {other:?}");
    }
    // one that could be either: not a test build
    a.link_board = Board::Yp3;
    assert_eq!(loads_any(a), "new");
    // offered by name, though no release is for it
    assert!(a.shown(Board::Yp3C) && a.offered(Board::Yp3C) && !a.shown(Board::Yp3V));
}

/// A YP3-A3's owner can't pick it by name (it looks like a YP3-A): whatever
/// was picked, its flash names it, and its own test build comes, from the
/// asset for its flash layout.
#[test]
fn a_yp3_a3_gets_its_own_build() {
    let mut b = Bench::new(false);
    let release = |id: u64, tag: &str, target: &str, only: Option<&str>| Release {
        id,
        tag: tag.into(),
        date: "2026-12-31".into(),
        prerelease: only.is_some(),
        only: only.map(String::from),
        assets: vec![Asset { name: format!("rockbox-{target}-{tag}.tar.xz"), url: "https://127.0.0.1:1/x".into(), size: 1, sha256: None }],
    };
    let a = &mut b.app;
    a.rels = Rels::Ready(List { releases: vec![release(2, "test", "yp3mp230", Some("yp3-mp230")), release(1, "new", "yp3", None)], stale: None });
    a.manual = false;
    assert!(!Board::by_eye(Kind::Yp3).any(|b| b == Board::Mp230));
    for picked in [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Yp3V] {
        a.link_board = picked;
        for (found, asset) in [(picked, "rockbox-yp3-new.tar.xz"), (Board::Mp230, "rockbox-yp3mp230-test.tar.xz")] {
            a.board = Some(Ident { kind: Kind::Yp3, boards: vec![found], why: String::new() });
            a.screen = Screen::Payload;
            a.retarget();
            a.auto_release();
            assert_eq!(a.pkg.as_ref().map(|p| p.name.as_str()), Some(asset), "picked {picked:?}, found {found:?}");
        }
    }
    assert!(a.offered(Board::Mp230));
}

/// A YP3-B27 looks like a YP3-M800, and that is what its owner picks: its
/// flash names it, and its own test build comes, never the M800's.
#[test]
fn a_yp3_b27_gets_its_own_build() {
    let mut b = Bench::new(false);
    let release = |id: u64, tag: &str, only: Option<&str>| Release {
        id,
        tag: tag.into(),
        date: "2026-12-31".into(),
        prerelease: only.is_some(),
        only: only.map(String::from),
        assets: vec![Asset { name: format!("rockbox-yp3-{tag}.tar.xz"), url: "https://127.0.0.1:1/x".into(), size: 1, sha256: None }],
    };
    let a = &mut b.app;
    a.rels = Rels::Ready(List { releases: vec![release(3, "b27", Some("yp3-b27")), release(2, "m800", Some("yp3-m800")), release(1, "new", None)], stale: None });
    a.manual = false;
    for picked in [Board::Yp3M800, Board::Yp3] {
        a.link_board = picked;
        for (found, tag) in [(Board::Yp3B27, "b27"), (Board::Yp3M800, "m800"), (Board::Yp3, "new")] {
            a.board = Some(Ident { kind: Kind::Yp3, boards: vec![found], why: String::new() });
            a.screen = Screen::Payload;
            a.retarget();
            a.auto_release();
            assert_eq!(a.pkg.as_ref().and_then(|p| p.from.as_ref()).map(|f| f.rel.tag.as_str()), Some(tag), "picked {picked:?}, found {found:?}");
        }
    }
    assert!(a.offered(Board::Yp3B27));
}

/// The release loaded when the probe can't tell the YP3 from the YP3-C.
fn loads_any(a: &mut App) -> String {
    a.board = Some(Ident { kind: Kind::Yp3, boards: vec![Board::Yp3, Board::Yp3C], why: String::new() });
    a.retarget();
    a.auto_release();
    a.pkg.as_ref().and_then(|p| p.from.as_ref()).expect("a release").rel.tag.clone()
}

/// Every maker's Actions player looks like a TS17's stock firmware on USB:
/// none is restarted into download mode before the user says it's a TS17.
#[test]
fn an_actions_player_is_not_restarted_unasked() {
    let mut b = Bench::new(false);
    plug(&[Board::Ts17]);
    STOCK_MODE.with(|m| m.store(true, Ordering::Relaxed));
    let kicks = || SENT.with(|s| s.lock().unwrap().iter().filter(|c| matches!(c, Cmd::Kick(_))).count());
    b.app.install(Board::Ts17);
    b.until("the player on the link screen", |a| a.screen == Screen::Link && a.seen().is_some_and(|s| s.mode == Mode::Stock));
    for _ in 0..200 {
        b.app.decide(0.05, vec2(-1.0, -1.0), false, false, false);
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    b.sent();
    assert_eq!(kicks(), 0, "nobody said it's a TS17");
    b.app.link.is_ts17 = true;
    b.until("the restart", |a| a.link.kicked);
    b.sent();
    assert_eq!(kicks(), 1);
}

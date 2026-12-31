//! The flasher's screens: boot, target select, download-mode link, payload,
//! execute, complete / fail. Both player models persist across screens on
//! springs, so every transition is a continuous move, never a cut.

use crate::anim::{approach, clamp01, ease_in_out_cubic, ease_out_back, ease_out_cubic, ease_out_expo, window, Spring, Spring3};
use crate::audio::{Audio, Rise, Sfx};
use crate::clippy::{self, Clippy, Say, Tip};
use crate::gfx::model::{self, Cable, Feature, Kind, Player, Style};
use crate::gfx::scene::World;
use crate::gfx::text::{self, Align, Face};
use crate::gfx::{pal, Gfx, LineBatch, Post};
use crate::credits::{self, Roll};
use crate::i18n::{self, tr, tf};
use crate::nowplaying::NowPlaying;
use crate::picker::Picker;
use crate::ui::{self, Tone, Ui};
use crate::waiver::{self, Waiver};

mod quiz;
mod screen;
use macroquad::prelude::*;
use rockslop::consent;
use rockslop::device::backup::{self, Backup};
use rockslop::device::board::{self, Board, BootKey, Ident, Off};
use rockslop::device::{flag, sdcard::{self, Offer}, sim::Sim, ts17, Cmd, Event, FlagAction, Hub, KeyGot, KeyInput, KeyStep, Lvl, Mode, ModelInput, ModelStep, Outcome, Phase, Sect, KEYS_FRONT, KEY_ASK, KEY_TOUCH};
use rockslop::{langslot, newstock};
use rockslop::pkg::Package;
use rockslop::quiz::Verdict;
use rockslop::releases::{self, Asset, Flavour, List, Release};
use std::collections::{HashMap, HashSet};
use std::f32::consts::{PI, TAU};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

/// The players plugged in.
#[cfg(not(test))]
fn real_backend() -> Box<dyn rockslop::device::Backend> {
    Box::new(rockslop::device::real::Real::new())
}
#[cfg(not(test))]
use releases::list as release_list;
// tests have no window to ask for keys and files, touch no player and
// don't go online
#[cfg(test)]
use tests::{get_dropped_files, is_key_pressed, real_backend, release_list};
#[cfg(test)]
pub(crate) mod tests;
mod guard;
use guard::Sure;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Boot,
    Select,
    Link,
    Payload,
    Execute,
    Complete,
    Credits,
    Fail,
    /// "which one is mine?"
    Quiz,
    /// a player rockslop doesn't know: watch USB for it, and triage it
    Unknown,
}

pub struct Opts {
    pub demo: bool,
    /// click through the flow by itself (demo / screenshots)
    pub auto: bool,
    pub kind: Kind,
    /// the YP3 model whose steps to show first (the demo's `--board`)
    pub board: Option<Board>,
    /// the build picked to start with (the demo's `--flavour accessible`)
    pub flavour: Option<Flavour>,
    pub package: Option<PathBuf>,
    /// a fixed pointer position (screenshots)
    pub mouse: Option<Vec2>,
    /// Clippy speaks up at once (screenshots)
    pub tips_now: bool,
    /// the demo answers the quiz by itself, with these (answer labels, or
    /// "unsure")
    pub quiz: Option<Vec<String>>,
    /// ask GitHub (at most once a day) whether a newer rockslop is out (not
    /// for screenshots)
    pub update_check: bool,
    /// a newer build to show as out, whatever GitHub says (screenshots)
    pub newer: Option<String>,
    /// the demo's auto pilot goes for FLASH ANYWAY on a player rockslop
    /// doesn't know (and stops at the second question)
    pub anyway: bool,
    /// `--pre-release`: every model rockslop knows is offered, released or
    /// not, hidden or not; one with no release installs from a package file
    pub pre_release: bool,
}

struct Actor {
    p: Player,
    pos: Spring3,
    yaw: Spring,
    pitch: Spring,
    scale: Spring,
    reveal: Spring,
    glow: Spring,
    spin: f32,
    spin_rate: f32,
    /// user orbit offset (yaw, pitch) with inertia
    orbit: Vec2,
    orbit_v: Vec2,
    since_drag: f32,
    shake: f32,
}

impl Actor {
    fn new(p: Player, x: f32) -> Actor {
        Actor {
            p,
            pos: Spring3::new(vec3(x, 0.2, -30.0), 30.0, 11.0),
            yaw: Spring::new(0.0, 26.0, 10.0),
            pitch: Spring::new(0.12, 26.0, 10.0),
            scale: Spring::new(1.0, 60.0, 14.0),
            reveal: Spring::new(0.0, 9.0, 6.0),
            glow: Spring::new(0.9, 40.0, 12.0),
            spin: if x <= 0.0 { 0.3 } else { -0.4 },
            spin_rate: 0.35,
            orbit: Vec2::ZERO,
            orbit_v: Vec2::ZERO,
            since_drag: 10.0,
            shake: 0.0,
        }
    }

    fn rot(&self, time: f32) -> Quat {
        let sh = self.shake * (time * 61.0).sin() * 0.08;
        Quat::from_rotation_x(self.pitch.x + self.orbit.y) * Quat::from_rotation_y(self.yaw.x + self.spin + self.orbit.x + sh)
    }

    fn matrix(&self, time: f32) -> Mat4 {
        let jitter = vec3((time * 47.0).sin(), (time * 53.0).cos(), 0.0) * self.shake * 0.12;
        Player::matrix(self.pos.get() + jitter, self.rot(time), self.scale.x)
    }

    /// One frame towards `p`; the user's orbit carries on, then drifts home.
    fn step(&mut self, p: Pose, dt: f32) {
        self.pos.set(p.pos);
        self.pitch.target = p.pitch;
        self.scale.target = p.scale;
        self.reveal.target = p.reveal;
        match p.yaw {
            Some(y) => {
                if self.spin != 0.0 {
                    self.settle_yaw(y);
                }
                self.yaw.target = y;
            }
            None => {
                // free spin: fold the posed yaw into it, so the model
                // carries on turning from wherever it is
                self.spin += self.yaw.x;
                self.yaw.x = 0.0;
                self.yaw.target = 0.0;
            }
        }
        self.spin_rate = approach(self.spin_rate, p.spin, 3.0, dt);
        if p.yaw.is_none() {
            self.spin += self.spin_rate * dt;
        }
        self.glow.target = p.glow;
        // orbit inertia, then drift home
        self.since_drag += dt;
        if self.since_drag > 0.05 {
            self.orbit += self.orbit_v * dt;
            self.orbit_v *= (-3.5 * dt).exp();
        }
        if self.since_drag > 1.8 {
            self.orbit.x = approach(self.orbit.x, (self.orbit.x / TAU).round() * TAU, 1.6, dt);
            self.orbit.y = approach(self.orbit.y, 0.0, 1.6, dt);
        }
        self.orbit.y = self.orbit.y.clamp(-0.9, 0.9);
        self.shake = approach(self.shake, 0.0, 2.2, dt);
        self.pos.step(dt);
        self.yaw.step(dt);
        self.pitch.step(dt);
        self.scale.step(dt);
        self.reveal.step(dt);
        self.glow.step(dt);
    }

    /// Fold the free spin into the yaw spring so it settles on `target`
    /// by the shortest way round.
    fn settle_yaw(&mut self, target: f32) {
        let cur = self.yaw.x + self.spin;
        self.spin = 0.0;
        let mut d = (cur - target) % TAU;
        if d > PI {
            d -= TAU;
        }
        if d < -PI {
            d += TAU;
        }
        self.yaw.x = target + d;
        self.yaw.target = target;
    }
}

/// Where a model is headed: `yaw` None spins it freely at `spin`.
struct Pose {
    pos: Vec3,
    yaw: Option<f32>,
    pitch: f32,
    scale: f32,
    reveal: f32,
    spin: f32,
    glow: f32,
}

/// How a model is drawn: its wires' colours, its shell's liquid fill
/// (colour, and level in model units: -100 for none), and what's lit.
struct Look {
    top: Color,
    bottom: Color,
    accent: Color,
    fill: (Color, f32),
    pulse: f32,
    highlight: Vec<(Feature, f32)>,
}

/// A family's wire colours, top and bottom.
fn wires(kind: Kind) -> (Color, Color) {
    match kind {
        Kind::Yp3 => (pal::CYAN, pal::CYAN),
        Kind::Ts17 => (pal::TEAL, pal::NAVY),
        Kind::Yp4 => (pal::VIOLET, pal::MAGENTA),
    }
}

/// A model: its holographic shell, then `inside` (given the model matrix,
/// drawn in the model's space once it has materialised: the LCD), then its
/// wires, with `more` added (cable, card, glow).
fn draw_model(g: &Gfx, batch: &mut LineBatch, a: &Actor, time: f32, look: Look, inside: impl FnOnce(&Mat4), more: impl FnOnce(&mut LineBatch)) {
    let mtx = a.matrix(time);
    g.set_3d();
    let gl = unsafe { get_internal_gl() };
    gl.quad_gl.push_model_matrix(mtx);
    // holographic shell
    gl_use_material(&g.fill);
    g.fill.set_uniform("CamPos", g.cam.position);
    g.fill.set_uniform("Rim", pal::scale(look.top, 0.8 * a.reveal.x.min(1.0)).to_vec());
    g.fill.set_uniform("FillColor", look.fill.0.to_vec());
    g.fill.set_uniform("FillLevel", look.fill.1);
    g.fill.set_uniform("Time", time);
    g.fill.set_uniform("Alpha", 0.92f32);
    g.fill.set_uniform("Pulse", look.pulse);
    if a.reveal.x > 0.98 {
        let mut fill = a.p.fill.mesh();
        for v in &mut fill.vertices {
            v.color = [6, 8, 22, 255];
        }
        draw_mesh(&fill);
        inside(&mtx);
    }
    // wires
    batch.clear();
    let st = Style {
        top: look.top,
        bottom: look.bottom,
        accent: look.accent,
        intensity: a.glow.x,
        reveal: a.reveal.x,
        time,
        highlight: look.highlight,
        width: 1.6,
    };
    a.p.emit(batch, &st);
    more(batch);
    gl_use_material(&g.line_hidden);
    g.set_line_uniforms(&g.line_hidden, 1.0, 0.16, 0.0, (100.0, 200.0));
    batch.draw();
    gl_use_material(&g.line);
    g.set_line_uniforms(&g.line, 1.0, 1.0, 0.0004, (100.0, 200.0));
    batch.draw();
    gl_use_default_material();
    gl.quad_gl.pop_model_matrix();
}

#[derive(Clone)]
struct ProbeLine {
    key: String,
    val: String,
    ok: Option<bool>,
    t: f32,
}

#[derive(Default)]
struct LinkState {
    probing: bool,
    probed_at: Option<f32>,
    kicked: bool,
    /// the user said it's a TS17 (every maker's Actions player looks like
    /// its stock firmware on USB): rockslop may restart it
    is_ts17: bool,
    lines: Vec<ProbeLine>,
    error: Option<String>,
    seen_at: Option<f32>,
    /// it was plugged in running firmware of its own during this link
    saw_os: bool,
    /// Rockbox's card has been searched for a stock backup
    card_looked: bool,
    /// the model the player's USB id told last (its Rockbox's)
    told: Option<Board>,
}

enum PkgState {
    /// downloading: bytes so far, of
    Fetching(u64, u64),
    Checking(f32, String),
    Ok,
    Bad(String),
}

/// What a search for a stock image turned up.
enum Find {
    Found(Backup),
    /// a picked image that isn't known stock firmware
    Unknown(Unsure),
    Nothing,
}

/// What is known of an image that isn't known stock firmware.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Doubt {
    Rockbox,
    /// half written, or changed since
    NotWhole,
    /// nothing: maybe a newer stock
    Unlisted,
}

/// An image the user may flash anyway, and why it isn't taken as stock.
#[derive(Clone, Debug, PartialEq)]
struct Unsure {
    path: PathBuf,
    doubt: Doubt,
    /// no checksum says whether it is damaged
    no_sum: bool,
}

impl Unsure {
    fn text(&self) -> String {
        let no_sum = i18n::msg(&backup::no_sum(&self.path));
        // (what it is, a checksum missing says nothing of)
        match self.doubt {
            Doubt::Unlisted if self.no_sum => format!("{no_sum}."),
            d if self.no_sum => format!("{} {no_sum}.", d.text()),
            d => d.text().to_string(),
        }
    }
}

impl Doubt {
    fn of(c: &backup::Checked) -> Doubt {
        match (c.rockbox, c.stock) {
            (true, _) => Doubt::Rockbox,
            (false, false) => Doubt::NotWhole,
            (false, true) => Doubt::Unlisted,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Doubt::Rockbox => tr("It has Rockbox in it, so it isn't stock firmware."),
            Doubt::NotWhole => tr("It isn't whole stock firmware: an install or a restore was cut short, or something changed it."),
            Doubt::Unlisted => tr("It isn't a stock firmware rockslop knows: a newer version, or not stock at all."),
        }
    }
}

/// GitHub's releases, as far as they are known.
enum Rels {
    Asking,
    Ready(List),
    Failed(String),
}

/// The release a package came from.
#[derive(Clone)]
struct FromRelease {
    rel: Release,
    asset: Asset,
    latest: bool,
}

/// The version list, while it's open.
struct Versions {
    /// the first row shown (it scrolls)
    first: usize,
    opened: f32,
    /// the releases already downloaded (looked at once, as it opens)
    cached: Option<Vec<u64>>,
}

struct PkgView {
    /// the player it was loaded for: a package never carries over to the other
    kind: Kind,
    /// downloaded from a release (else a file the user gave)
    from: Option<FromRelease>,
    path: PathBuf,
    name: String,
    state: PkgState,
    target: String,
    /// the boards it runs on (MANIFEST boards=)
    boards: Vec<String>,
    version: String,
    flash: u64,
    card: u64,
    files: usize,
    segs: Vec<(u32, u32)>,
    /// the player languages it offers (Rockbox names, English among them);
    /// none when its Rockbox has no language slot
    langs: Vec<String>,
    t: f32,
}

enum PkgMsg {
    Fetched(u64, u64),
    /// downloaded: where it is
    Path(PathBuf),
    Progress(f32, String),
    Done(Result<Package, String>),
}

/// What the battery question holds back.

#[derive(Default)]
struct Job {
    restoring: bool,
    /// the stock backups here that fit the player, for a restore whose
    /// image doesn't
    fit: Vec<Backup>,
    /// the user agreed to an image with no checksum
    unsummed: bool,
    phase: Option<Phase>,
    phase_t: f32,
    progress: f32,
    shown: f32,
    sectors: Vec<Sect>,
    heat: Vec<f32>,
    sector_size: u32,
    hex: Vec<(u32, Vec<u8>)>,
    /// card files as they go by: path, size, when, and whether this is the read-back pass
    files: Vec<(String, u64, f32, bool)>,
    sync: SyncView,
    need_card: bool,
    /// Rockbox is up without a USB disk (USB Mode: Charge Only?)
    need_disk: bool,
    /// more than one player's Rockbox disk: the card step waits
    several: bool,
    /// triage's key capture: what the user does now
    keys: Option<KeyStep>,
    /// the install asks which model the player is (a build that can't say),
    /// and the models it asks among (for the key test's NO, IT'S A ...)
    model: Option<ModelStep>,
    model_choices: Vec<Board>,
    /// the model whose answer the pointer is on, shown on the left
    look: Option<Board>,
    /// when the question's step came, until it is answered (the demo's
    /// --auto answers each once)
    model_t: Option<f32>,
    /// the image a restore puts back
    image: Option<PathBuf>,
    /// a job that only rewrites the model flag: to this model
    flag_only: Option<Board>,
    /// how each key asked for went, in order (then the keys not listed)
    keys_got: Vec<KeyGot>,
    /// the front's touch keys were asked for, in place of its front keys
    touch: bool,
    /// the YP4 family's download mode closed: connect again, holding M
    need_rom: bool,
    /// the YP4 family, flashed: the user restarts it into Rockbox, and
    /// its card goes on over USB
    need_restart: bool,
    /// a card sync to a card in a card reader (Cmd::SyncTo)
    reader: bool,
    outcome: Option<Outcome>,
    error: Option<String>,
    started: f32,
    ended: Option<f32>,
    written: usize,
    /// a flash sector was erased: the flash is no longer as it was
    touched: bool,
    /// the new firmware started booting at this time: the Rockbox sign on
    /// the player's screen lights up
    booted: Option<f32>,
}

impl Job {
    /// waiting on the user (a card, the disk, or the ROM): amber
    fn waiting(&self) -> bool {
        self.need_card || self.need_disk || self.need_rom || self.several || self.need_restart || self.model.is_some()
    }

    /// writing to the player's flash or its card, now
    fn writes(&self) -> bool {
        let writing = matches!(self.phase, Some(Phase::Write | Phase::Check | Phase::Sync | Phase::Eject));
        writing && !self.waiting() && self.ended.is_none()
    }
}

/// The SD sync as the card panel shows it.
#[derive(Default)]
struct SyncView {
    /// when the first file went over
    started: Option<f32>,
    written: usize,
    /// files the card already held as the package has them: left as they are
    same: usize,
    readback: bool,
    /// when the last file event came: the card's contacts flash on it
    last: f32,
    /// how full the card looks (0..1), eased toward the bytes written
    level: f32,
    /// bytes/s, sampled every half second
    rate: Vec<f32>,
    rate_at: f32,
    rate_done: f32,
    /// top-level folders: name, files, when one last landed
    dirs: Vec<(String, usize, f32)>,
}

/// A link failure that means a variant rockslop doesn't know yet, of a
/// chip it does: the identity checks (USB, chip, CPU, flash chip, NOR
/// layout). Triage reads it for a report.
fn triageable(e: &str) -> bool {
    ["E260", "E261", "E262", "E263", "E264", "E265", "E268"].iter().any(|c| e.starts_with(c))
}

/// The link status block's room under its lines for COPY REPORT and
/// RETRY.
const STATUS_BUTTONS: f32 = 52.0;

const FLASH_PHASES: [Phase; 10] = [
    Phase::Connect,
    Phase::Probe,
    Phase::Backup,
    Phase::Verify,
    Phase::Write,
    Phase::Check,
    Phase::Reboot,
    Phase::Sync,
    Phase::Eject,
    Phase::Done,
];
const FLAG_PHASES: [Phase; 6] = [Phase::Connect, Phase::Probe, Phase::Write, Phase::Check, Phase::Reboot, Phase::Done];
const RESTORE_PHASES: [Phase; 8] =
    [Phase::Connect, Phase::Probe, Phase::Verify, Phase::Backup, Phase::Write, Phase::Check, Phase::Reboot, Phase::Done];

/// A phase's share of the progress bar: the firmware is the first half,
/// the card the second.
fn weight(p: Phase) -> f32 {
    match p {
        Phase::Connect => 0.02,
        Phase::Probe => 0.03,
        Phase::Backup => 0.15,
        Phase::Verify => 0.03,
        Phase::Write => 0.22,
        Phase::Check => 0.05,
        Phase::Reboot => 0.04,
        Phase::Sync => 0.44,
        Phase::Eject => 0.02,
        Phase::Done => 0.0,
    }
}

impl Job {
    fn phases(&self) -> &'static [Phase] {
        if self.flag_only.is_some() {
            &FLAG_PHASES
        } else if self.restoring {
            &RESTORE_PHASES
        } else {
            &FLASH_PHASES
        }
    }
    fn overall(&self) -> f32 {
        let ph = self.phases();
        let Some(cur) = self.phase else { return 0.0 };
        if cur == Phase::Done {
            return 1.0;
        }
        let total: f32 = ph.iter().map(|p| weight(*p)).sum();
        let mut done = 0.0;
        for p in ph {
            if *p == cur {
                done += weight(*p) * clamp01(self.progress);
                break;
            }
            done += weight(*p);
        }
        done / total
    }
}

/// What needs the window's GL context: tests drive the app without one,
/// and don't draw.
pub struct Late<T>(Option<T>);

impl<T> std::ops::Deref for Late<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0.as_ref().expect("a window")
    }
}

impl<T> std::ops::DerefMut for Late<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_mut().expect("a window")
    }
}

pub struct App {
    pub g: Late<Gfx>,
    world: World,
    batch: LineBatch,
    actors: [Actor; 3],
    cable: Cable,
    lcd: Late<RenderTarget>,
    /// the light behind the player's screen: what shines through it
    lcd_light: Late<RenderTarget>,
    ui: Ui,
    hub: Hub,
    opts: Opts,
    pub time: f32,
    screen: Screen,
    screen_t: f32,
    sel: usize,
    hover: Option<usize>,
    /// the model the select screen shows (the row under the pointer or
    /// the keyboard's), and since when
    focus: Board,
    focus_at: f32,
    post: Post,
    kick: f32,
    flash: f32,
    flash_col: Color,
    tint: Color,
    drag: Option<(Vec2, Vec2, Option<usize>, bool)>,
    link: LinkState,
    pkg: Option<PkgView>,
    pkg_rx: Option<Receiver<PkgMsg>>,
    /// stops the download in progress
    fetch_stop: Arc<AtomicBool>,
    /// GitHub's releases: asked for at the start, again after a while
    rels: Rels,
    rels_rx: Option<Receiver<Result<List, String>>>,
    rels_at: f32,
    /// the models the newest release's package for a waiting model's
    /// target is for (device::board's `waits`), by the package's name
    listed: HashMap<String, Vec<String>>,
    /// those packages being read, or read
    listed_asked: HashSet<String>,
    listed_tx: Sender<(String, Result<Vec<String>, String>)>,
    listed_rx: Receiver<(String, Result<Vec<String>, String>)>,
    /// USE A FILE: the package is a file the user gives, not a release
    manual: bool,
    /// the version list, while it's open
    versions: Option<Versions>,
    pick_rx: Option<Receiver<Option<PathBuf>>>,
    /// the image RETURN TO STOCK flashes
    stock: Option<Backup>,
    /// a search for one when this computer has none: on Rockbox's card, or
    /// a file the user picked (checked, then taken into the backups)
    stock_rx: Option<Receiver<Result<Find, String>>>,
    /// how the last search came out, when it found nothing
    stock_note: Option<(Lvl, String)>,
    /// several here may be the player's own, and they differ: the user
    /// picks one (none is `stock` till then)
    stocks: Vec<Backup>,
    /// the first of `stocks` on the panel, where not all fit
    stocks_at: usize,
    /// with neither `stock` nor `stocks`: why there is none
    no_stock: String,
    /// `stock` is one the user picked or gave
    stock_picked: bool,
    /// the player probed last
    unit: Option<backup::Unit>,
    /// a picked image that passed the checks but isn't a stock firmware
    /// rockslop knows (and whether it has Rockbox in it): the user may
    /// flash it anyway
    unknown: Option<Unsure>,
    /// with neither `stock` nor `stocks`: a backup here that may be the
    /// player's own, but has no checksum
    unsummed: Option<PathBuf>,
    job: Job,
    log: Vec<(f32, Lvl, String)>,
    plug: Spring,
    sd: Spring,
    usb_hot: f32,
    last_cycle: i32,
    audio: Audio,
    /// kick-drum pulse from the music, held and decayed
    beat: f32,
    /// the language picker, while it's open
    picker: Option<Picker>,
    /// the picker has been opened at some point (until then its button
    /// pulses now and then, so it gets noticed)
    lang_seen: bool,
    roll: Roll,
    np: NowPlaying,
    /// the credits haven't rolled for this job yet (they start by themselves once)
    credits_due: bool,
    /// the bottom row's free span, between the prompt and the sound badge
    bottom_free: (f32, f32),
    /// when a report was last copied to the clipboard
    copied: f32,
    /// a newer rockslop, once the check at start has said so
    newer: Option<rockslop::update::Newer>,
    newer_rx: Option<std::sync::mpsc::Receiver<Option<rockslop::update::Newer>>>,
    /// the newer build's popup: due (once, on the first screen with
    /// nothing running), then up since
    newer_due: bool,
    newer_pop: Option<f32>,
    /// which board the player is, from its last probe
    board: Option<Ident>,
    /// whose download-mode steps the link screen shows (the YP3 family's
    /// boards each have their own key)
    link_board: Board,
    /// a touch player's build, per package target (remembered)
    flavours: HashMap<&'static str, Flavour>,
    /// the player language picked here (`player_lang`), while rockslop runs
    lang_pick: Option<String>,
    /// the one the player has now (the probe's `Event::Lang`)
    lang_had: Option<String>,
    /// RETURN TO STOCK was picked before the player was linked: restore as
    /// soon as it is (instead of showing the package again)
    to_stock: bool,
    /// the user's word for that: for the image it was said with
    stock_word: Option<Sure>,
    /// WRONG MODEL? PICK ANOTHER: the list is open
    repick_open: bool,
    /// the question about the player's screen, the models it was wrong
    /// with, and those to try next (none: not asked, all of them)
    screen_ask: screen::ScreenAsk,
    tried: Vec<Board>,
    /// `Outcome::other`: said until another job
    other: Option<Board>,
    /// the models the player's own firmware is known for
    known: Vec<Board>,
    /// an install on a stock version rockslop doesn't list: what could be
    /// reported about it
    news: Option<newstock::Report>,
    next_models: Vec<Board>,
    /// a job agreed to (another model's flag, RETRY), for when the player
    /// is linked
    linked: Option<(Cmd, Sure)>,
    clippy: Clippy,
    /// when Clippy's encore started (the credits rolled all the way
    /// through), and whether it's the whole show; once it has played he
    /// stays on the credits
    encore: Option<(f32, bool)>,
    encored: bool,
    /// the first flash's waiver, while it's up
    waiver: Option<Waiver>,
    /// the flash it is signed for (and whether that's FLASH ANYWAY)
    waiver_for: Option<(bool, Sure)>,
    /// signed in this session (if saving it failed, it isn't asked again)
    waived: bool,
    /// the YP4 family's battery question, while it's up: when it opened,
    /// and what it holds back
    /// the card-reader path (a player whose Rockbox has no USB disk):
    /// waiting for its card since then, and the card that turned up, when
    reader: Option<(f32, Option<(Offer, f32)>)>,
    /// "which one is mine?": its answers and lineup (kept for the triage)
    quiz: Option<quiz::Quiz>,
    /// the unknown-player path: what's on USB, and the triage
    hunt: Option<quiz::Hunt>,
    /// FLASH ANYWAY on a player rockslop doesn't know: asked again, since
    /// then, about this
    sure: Option<(f32, Sure)>,
    /// a job wasn't sent, at: what it was agreed for had changed
    changed: Option<f32>,
}

/// Muted with the sound badge (or M) last time: rockslop starts muted.
fn mute_file() -> PathBuf {
    backup::data_dir().join("muted")
}

pub fn muted_last_time() -> bool {
    mute_file().exists()
}

/// Seconds on the complete screen before the credits roll by themselves.
const CREDITS_AFTER: f32 = 30.0;
/// A download-mode step: what to do, the part of the player it's about
/// (traced from the row), and a part held meanwhile (lit too).
struct Step {
    title: &'static str,
    sub: String,
    feat: Option<Feature>,
    also: Option<Feature>,
}

/// Firmware of its own, to be left before download mode: Rockbox, or the
/// stock firmware of the YP3 and YP4 families.
fn os_mode(k: Kind, m: Mode) -> bool {
    m == Mode::Rockbox || (k != Kind::Ts17 && m == Mode::Stock)
}

/// 0..1 noise from an integer.
fn noise(i: u32) -> f32 {
    ((i as f32 * 12.9898).sin() * 43758.547).fract().abs()
}

/// A neon tube `st` seconds after it was switched on (at `time`): dark,
/// then sputtering, then steady with the odd stutter. 0..1.
fn neon(st: f32, time: f32) -> f32 {
    if st < 0.7 {
        return 0.0;
    }
    let warm = clamp01((st - 0.7) / 1.8);
    let tick = (time * 24.0) as u32;
    let h = noise(tick);
    if warm < 1.0 {
        if h < 0.12 + 0.88 * warm * warm {
            0.45 + 0.55 * warm
        } else {
            0.03
        }
    } else if (tick / 3) % 61 == 0 && h < 0.6 {
        0.25
    } else {
        1.0
    }
}

fn idx(k: Kind) -> usize {
    match k {
        Kind::Yp3 => 0,
        Kind::Ts17 => 1,
        Kind::Yp4 => 2,
    }
}

fn kind_of(i: usize) -> Kind {
    [Kind::Yp3, Kind::Ts17, Kind::Yp4][i]
}

fn mib(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MiB", b as f64 / (1u64 << 20) as f64)
    } else {
        format!("{:.0} KiB", b as f64 / 1024.0)
    }
}

impl App {
    pub fn new(hub: Hub, opts: Opts, audio: Audio) -> App {
        let lcd = render_target(128, 160);
        lcd.texture.set_filter(FilterMode::Nearest);
        let lcd_light = render_target(128, 160);
        lcd_light.texture.set_filter(FilterMode::Linear);
        App::build(hub, opts, audio, Late(Some(Gfx::new())), Late(Some(lcd)), Late(Some(lcd_light)))
    }

    fn build(hub: Hub, opts: Opts, audio: Audio, g: Late<Gfx>, lcd: Late<RenderTarget>, lcd_light: Late<RenderTarget>) -> App {
        let (listed_tx, listed_rx) = channel();
        let flavours = Board::ALL.iter().map(|b| (b.target(), opts.flavour.unwrap_or_else(|| releases::chosen_flavour(b.target())))).collect();
        // a model that waits for its release isn't one until the list says
        let link_board = opts.board.filter(|b| b.kind() == opts.kind && (!b.waits() || opts.pre_release)).unwrap_or(match opts.kind {
            Kind::Yp4 => Board::Yp4,
            _ => Board::Yp3,
        });
        // the update check runs beside the app: GitHub may be slow
        let newer = opts.newer.clone().map(|tag| rockslop::update::Newer { tag, url: format!("https://github.com/{}/releases/latest", rockslop::update::REPO) });
        let newer_rx = opts.update_check.then(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(rockslop::update::check()));
            rx
        });
        let mut world = World::new();
        world.intensity = 0.0;
        let manual = opts.package.is_some();
        let mut app = App {
            g,
            world,
            batch: LineBatch::new(),
            actors: [Actor::new(Player::new(Kind::Yp3), -6.4), Actor::new(Player::new(Kind::Ts17), 0.0), Actor::new(Player::new(Kind::Yp4), 6.4)],
            cable: Cable::new(),
            lcd,
            lcd_light,
            ui: Ui::new(),
            hub,
            opts,
            time: 0.0,
            screen: Screen::Boot,
            screen_t: 0.0,
            sel: 0,
            hover: None,
            focus: link_board,
            focus_at: 0.0,
            post: Post::default(),
            kick: 0.0,
            flash: 0.0,
            flash_col: WHITE,
            tint: pal::MAGENTA,
            drag: None,
            link: LinkState::default(),
            pkg: None,
            pkg_rx: None,
            fetch_stop: Arc::new(AtomicBool::new(false)),
            rels: Rels::Asking,
            rels_rx: None,
            rels_at: 0.0,
            listed: HashMap::new(),
            listed_asked: HashSet::new(),
            listed_tx,
            listed_rx,
            manual,
            versions: None,
            pick_rx: None,
            stock: None,
            stock_rx: None,
            unknown: None,
            unsummed: None,
            stock_note: None,
            stocks: Vec::new(),
            stocks_at: 0,
            no_stock: String::new(),
            stock_picked: false,
            unit: None,
            job: Job::default(),
            log: Vec::new(),
            plug: Spring::new(0.0, 40.0, 11.0),
            sd: Spring::new(0.0, 60.0, 9.0),
            usb_hot: 0.0,
            last_cycle: -1,
            audio,
            beat: 0.0,
            picker: None,
            lang_seen: i18n::saved().is_some(),
            roll: Roll::new(),
            np: NowPlaying::new(),
            credits_due: false,
            bottom_free: (0.0, 0.0),
            copied: -10.0,
            newer_due: newer.is_some(),
            newer,
            newer_rx,
            newer_pop: None,
            board: None,
            link_board,
            flavours,
            lang_pick: None,
            lang_had: None,
            to_stock: false,
            stock_word: None,
            repick_open: false,
            screen_ask: screen::ScreenAsk::Off,
            tried: Vec::new(),
            other: None,
            known: Vec::new(),
            news: None,
            next_models: Vec::new(),
            linked: None,
            clippy: Clippy::new(),
            encore: None,
            encored: false,
            waiver: None,
            waiver_for: None,
            reader: None,
            waived: false,
            quiz: None,
            hunt: None,
            sure: None,
            changed: None,
        };
        // the releases, by the time a player is picked
        app.ask_releases();
        app
    }

    /// Ease the card's fill and sample the transfer rate during the SD sync.
    fn sync_tick(&mut self, dt: f32) {
        let total = self.pkg.as_ref().map(|p| p.card).unwrap_or(0) as f32;
        let (phase, p, now) = (self.job.phase, self.job.progress, self.time);
        let sv = &mut self.job.sync;
        if sv.started.is_none() {
            return;
        }
        let writing = phase == Some(Phase::Sync) && !sv.readback;
        sv.level = approach(sv.level, if writing { (p / 0.7).min(1.0) } else { 1.0 }, 5.0, dt);
        if phase != Some(Phase::Sync) || now - sv.rate_at < 0.5 {
            return;
        }
        // bytes through this pass: written, or read back and hashed
        let done = total * if sv.readback { clamp01((p - 0.7) / 0.3) } else { (p / 0.7).min(1.0) };
        if done < sv.rate_done {
            sv.rate_done = 0.0;
        }
        if sv.rate_at > 0.0 {
            sv.rate.push((done - sv.rate_done) / (now - sv.rate_at));
            if sv.rate.len() > 48 {
                sv.rate.remove(0);
            }
        }
        sv.rate_at = now;
        sv.rate_done = done;
    }

    /// Where the download-mode walkthrough is in its loop, in seconds.
    /// YP3 and YP4: power off (0..1.6), hold the key (1.6..), plug in (3.0..7.4).
    /// TS17: plug in (1.4..6.2).
    fn link_loop(&self) -> f32 {
        let period = if self.kind() == Kind::Ts17 { 7.0 } else { 8.4 };
        (self.screen_t - 0.5).max(0.0) % period
    }

    fn kind(&self) -> Kind {
        kind_of(self.sel)
    }

    /// --auto clicks through the demo, never a real player's flow (DEMO
    /// can be switched off meanwhile).
    fn auto(&self) -> bool {
        self.opts.demo && self.opts.auto
    }

    fn go(&mut self, s: Screen) {
        if s == self.screen {
            return;
        }
        let from = self.screen;
        self.screen = s;
        self.screen_t = 0.0;
        if from == Screen::Unknown {
            self.hub.send(Cmd::Survey(false));
        }
        self.encore = None;
        self.kick = self.kick.max(0.55);
        // the player went away under the waiver, say
        if let Some(w) = &mut self.waiver {
            w.cancel(self.time);
        }
        if matches!(s, Screen::Select | Screen::Link | Screen::Payload | Screen::Quiz | Screen::Unknown) {
            self.audio.music(false);
        }
        self.audio.sfx(if s == Screen::Fail { Sfx::Error } else { Sfx::Transition });
        match s {
            Screen::Select => {
                self.forget();
                self.repick_open = false;
                self.screen_ask = screen::ScreenAsk::Off;
                self.tried.clear();
                self.news = None;
                self.next_models.clear();
                self.board = None;
                self.unit = None;
                self.stock_note = None;
                self.unknown = None;
                self.hub.send(Cmd::Watch(None));
                self.focus = self.link_board;
                self.focus_at = self.time;
                for a in &mut self.actors {
                    a.spin_rate = 0.35;
                }
            }
            Screen::Link => {
                self.link = LinkState::default();
                self.look_for_stock();
                // the other player's package goes (its download too); a
                // list that's old, or wasn't had, is asked for again
                if self.pkg.as_ref().is_some_and(|p| p.kind != self.kind()) {
                    self.drop_pkg();
                }
                if !matches!(self.rels, Rels::Ready(_)) || self.time - self.rels_at > 600.0 {
                    self.ask_releases();
                }
                self.hub.send(Cmd::Watch(Some(self.kind())));
                if self.link_board.kind() == self.kind() {
                    self.hub.send(Cmd::Pick(self.link_board));
                }
                self.last_cycle = -1;
            }
            Screen::Payload => {
                self.look_for_stock();
                if self.pkg.as_ref().is_some_and(|p| p.kind != self.kind()) {
                    self.drop_pkg();
                }
            }
            Screen::Execute => {
                self.changed = None;
                self.flash = 0.5;
                self.flash_col = pal::MAGENTA;
                self.audio.music(true);
            }
            // back from the credits, or from a flag that wasn't sent
            Screen::Complete if from == Screen::Credits || from == Screen::Link => {}
            Screen::Complete => {
                // a first flash has only just made the stock backup
                self.look_for_stock();
                self.audio.voice();
                self.flash = 0.9;
                self.flash_col = pal::ACID;
                self.world.speed = 22.0;
                self.credits_due = true;
            }
            Screen::Credits => {
                // he's been: he's back
                if self.encored {
                    self.encore = Some((self.time, false));
                }
                self.credits_due = false;
                self.flash = 0.6;
                self.flash_col = pal::MAGENTA;
                self.world.speed = 30.0;
                let (l, _, _) = credits::layout(self.g.size());
                self.roll.reset(l.h - 72.0);
            }
            Screen::Fail => {
                self.audio.tape_stop();
                self.flash = 0.8;
                self.flash_col = pal::RED;
                self.kick = 1.2;
                self.actors[self.sel].shake = 1.0;
            }
            // nothing on the player is touched while it's looked at
            Screen::Unknown => self.hub.send(Cmd::Survey(true)),
            Screen::Boot | Screen::Quiz => {}
        }
    }

    /// The window was asked to close: not in the middle of a write, which
    /// would leave the player or its card half done.
    pub fn may_close(&mut self) -> bool {
        let stay = self.hub.busy && self.job.writes();
        if stay {
            self.say(Lvl::Warn, tr("the window stays open while rockslop writes to the player"));
            self.audio.sfx(Sfx::Error);
        }
        !stay
    }

    fn say(&mut self, l: Lvl, s: impl Into<String>) {
        self.log.push((self.time, l, s.into()));
        if self.log.len() > 400 {
            self.log.drain(..100);
        }
    }

    // ------------------------------------------------------------ update

    pub fn update(&mut self, dt: f32) {
        let m: Vec2 = self.opts.mouse.unwrap_or_else(|| mouse_position().into());
        let b = MouseButton::Left;
        self.decide(dt, m, is_mouse_button_pressed(b), is_mouse_button_released(b), is_mouse_button_down(b));
        self.animate(dt);
    }

    /// What happened since the last frame, and what the app does about it:
    /// all of a frame but the show.
    fn decide(&mut self, dt: f32, mouse: Vec2, pressed: bool, released: bool, down: bool) {
        self.time += dt;
        self.screen_t += dt;
        self.ui.frame(dt, self.time, mouse, pressed, released, down);
        self.events();
        self.package_tick();
        self.releases_tick();
        self.listed_tick();
        self.retarget();
        self.auto_release();
        // a file counts on the payload panel only, and not while the waiver or
        // FLASH ANYWAY? asks about the one that is there: the file dialog can
        // stay open behind them
        let open = matches!(self.screen, Screen::Payload) && self.waiver.is_none() && self.sure.is_none();
        for f in get_dropped_files() {
            if let Some(p) = f.path.filter(|_| open) {
                self.picked(p);
            }
        }
        if let Some(rx) = &self.pick_rx {
            if let Ok(r) = rx.try_recv() {
                self.pick_rx = None;
                if let Some(p) = r.filter(|_| open) {
                    self.picked(p);
                }
            }
        }
        if let Some(rx) = &self.stock_rx {
            if let Ok(r) = rx.try_recv() {
                self.stock_rx = None;
                self.stock_found(r);
            }
        }
        self.logic();
    }

    fn animate(&mut self, dt: f32) {
        let (to, rise) = self.waiver.as_ref().map(|w| w.riser(self.time)).unwrap_or((0.0, Rise::Cut));
        self.audio.riser(to, rise);
        // the select screen shows the model in focus; past it, the player
        // is the board picked (under WHICH ONE?, or that the quiz or the
        // probe named); elsewhere each family shows its first
        for i in 0..3 {
            let k = kind_of(i);
            let b = match self.screen {
                Screen::Select if self.focus.kind() == k => self.focus,
                Screen::Select => self.actors[i].p.board.unwrap_or_else(|| Board::of(k).next().unwrap()),
                Screen::Boot | Screen::Unknown => Board::of(k).next().unwrap(),
                // the install's question about the model: the one pointed at
                Screen::Execute if self.job.look.is_some_and(|b| b.kind() == k) => self.job.look.unwrap_or(self.link_board),
                _ if self.link_board.kind() == k => self.link_board,
                _ => Board::of(k).next().unwrap(),
            };
            if self.actors[i].p.board != Some(b) {
                self.actors[i].p = Player::of(b);
                // on the select screen, the new model builds in
                if self.screen == Screen::Select {
                    self.actors[i].reveal.x = 0.0;
                    self.kick = self.kick.max(0.25);
                }
            }
        }
        self.pose(dt);
        let say = self.tip();
        if self.clippy.update(self.time, dt, say) {
            self.audio.sfx(Sfx::Drop);
        }
        // decaying effects
        self.kick = approach(self.kick, 0.0, 3.0, dt);
        self.flash = approach(self.flash, 0.0, 3.5, dt);
        self.usb_hot = approach(self.usb_hot, 0.0, 2.5, dt);
        let p = self.audio.pulse();
        self.beat = if p > self.beat { p } else { approach(self.beat, p, 7.0, dt) };
        for h in &mut self.job.heat {
            *h = approach(*h, 0.0, 4.0, dt);
        }
        self.job.shown = approach(self.job.shown, self.job.overall(), 6.0, dt);
        self.sync_tick(dt);
        let wt = match self.screen {
            Screen::Boot => pal::MAGENTA,
            Screen::Select | Screen::Link | Screen::Payload | Screen::Quiz | Screen::Unknown => pal::MAGENTA,
            Screen::Execute => {
                if self.job.waiting() {
                    pal::AMBER
                } else {
                    pal::VIOLET
                }
            }
            Screen::Complete => pal::mix(pal::ACID, pal::TEAL, 0.5),
            // the party: the colour wheels round
            Screen::Credits => {
                let h = self.time * 0.15;
                pal::mix(pal::mix(pal::MAGENTA, pal::CYAN, 0.5 + 0.5 * h.sin()), pal::VIOLET, 0.5 + 0.5 * (h * 1.3).cos())
            }
            Screen::Fail => pal::RED,
        };
        // the waiver reddens the room
        let (dread, held) = self.waiver.as_ref().map(|w| (w.presence(self.time), w.tension(self.time))).unwrap_or((0.0, 0.0));
        let wt = pal::mix(wt, pal::RED, 0.85 * dread);
        self.tint = pal::mix(self.tint, wt, 1.0 - (-2.5 * dt).exp());
        self.world.tint = self.tint;
        let base_speed = match self.screen {
            Screen::Execute => 7.0,
            Screen::Complete => 5.0,
            Screen::Credits => 9.0 + self.beat * 6.0,
            Screen::Fail => 0.8,
            _ => 3.0,
        };
        // it stalls under the waiver, and races while HOLD TO SIGN is held
        let base_speed = base_speed + (0.6 + 24.0 * held * held - base_speed) * dread;
        if dread > 0.0 {
            let a = &mut self.actors[self.sel];
            a.shake = a.shake.max(held * held * 0.7);
        }
        self.world.speed = approach(self.world.speed, base_speed, 1.2 + 3.0 * held, dt);
        let wi = if self.screen == Screen::Boot { clamp01((self.screen_t - 1.3) / 1.2) } else { 1.0 };
        self.world.intensity = approach(self.world.intensity, wi, 6.0, dt);
        self.world.update(dt);

        let cursor = if self.ui.cursor_hand || (self.screen == Screen::Select && self.hover.is_some()) {
            miniquad::CursorIcon::Pointer
        } else if self.drag.map(|d| d.3).unwrap_or(false) {
            miniquad::CursorIcon::Move
        } else {
            miniquad::CursorIcon::Default
        };
        miniquad::window::set_mouse_cursor(cursor);
    }

    fn events(&mut self) {
        if let Some(n) = self.newer_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.newer_rx = None;
            if let Some(n) = n {
                self.say(Lvl::Ok, tf("rockslop {0} is out", &[&n.tag]));
                self.newer = Some(n);
                self.newer_due = true;
            }
        }
        // its popup: on the first screen, never over a job or another
        // question
        let calm = self.picker.is_none() && self.waiver.is_none() && self.reader.is_none() && self.sure.is_none();
        if self.newer_due && self.screen == Screen::Select && self.screen_t > 0.8 && !self.hub.busy && calm {
            self.newer_due = false;
            self.newer_pop = Some(self.time);
            self.kick = self.kick.max(0.6);
            self.flash = 0.4;
            self.flash_col = pal::ACID;
            self.audio.sfx(Sfx::Confirm);
        }
        for e in self.hub.poll() {
            match e {
                Event::Presence(_) => {}
                Event::Log(l, s) => self.say(l, i18n::msg(&s)),
                Event::Probe(k, v, ok) => {
                    let line = ProbeLine { key: k, val: v, ok, t: self.time };
                    if let Some(x) = self.link.lines.iter_mut().find(|x| x.key == line.key) {
                        x.val = line.val;
                        x.ok = line.ok;
                    } else if matches!(self.screen, Screen::Link | Screen::Unknown) || self.link.probing {
                        self.link.lines.push(line);
                    } else if line.key != "CELL" {
                        self.say(if ok == Some(false) { Lvl::Err } else { Lvl::Info }, format!("{} {}", line.key, line.val));
                    }
                }
                Event::Phase(p) => {
                    self.job.phase = Some(p);
                    self.job.phase_t = self.time;
                    if p == Phase::Reboot && !self.job.restoring && self.job.booted.is_none() {
                        self.job.booted = Some(self.time);
                    }
                    self.job.progress = 0.0;
                    if self.screen == Screen::Execute {
                        self.kick = self.kick.max(0.35);
                        if p == Phase::Reboot {
                            self.flash = 0.6;
                            self.flash_col = pal::ICE;
                        }
                    }
                }
                Event::Progress(f) => self.job.progress = f,
                Event::Layout { sectors, sector_size } => {
                    self.job.sectors = vec![Sect::Idle; sectors as usize];
                    self.job.heat = vec![0.0; sectors as usize];
                    self.job.sector_size = sector_size;
                }
                Event::Sector(i, s) => {
                    if let Some(x) = self.job.sectors.get_mut(i as usize) {
                        if s == Sect::Good && *x != Sect::Good {
                            self.job.written += 1;
                        }
                        self.job.touched |= s == Sect::Erase;
                        *x = s;
                        self.job.heat[i as usize] = 1.0;
                    }
                }
                Event::Hex(a, d) => {
                    self.job.hex.push((a, d));
                    if self.job.hex.len() > 120 {
                        self.job.hex.drain(..40);
                    }
                }
                Event::File(n, s) => {
                    let sv = &mut self.job.sync;
                    sv.started.get_or_insert(self.time);
                    sv.last = self.time;
                    // the stock backup's copy is listed, but the counts are the package's
                    if !n.ends_with("-stock.bin") {
                        sv.written += 1;
                        let dir = card_dir(&n);
                        match sv.dirs.iter_mut().find(|d| d.0 == dir) {
                            Some(d) => {
                                d.1 += 1;
                                d.2 = self.time;
                            }
                            None => sv.dirs.push((dir, 1, self.time)),
                        }
                    }
                    self.job.files.push((n, s, self.time, false));
                    if self.job.files.len() > 120 {
                        self.job.files.drain(..40);
                    }
                }
                // read and hashed in place of writing it: listed as checked
                Event::Unchanged(n, s) => {
                    let sv = &mut self.job.sync;
                    sv.started.get_or_insert(self.time);
                    sv.last = self.time;
                    sv.same += 1;
                    self.job.files.push((n, s, self.time, true));
                    if self.job.files.len() > 120 {
                        self.job.files.drain(..40);
                    }
                }
                Event::ReadBack(n, s) => {
                    self.job.sync.readback = true;
                    self.job.sync.last = self.time;
                    self.job.files.push((n, s, self.time, true));
                    if self.job.files.len() > 120 {
                        self.job.files.drain(..40);
                    }
                }
                Event::NeedCard(b) => {
                    if b && !self.job.need_card {
                        self.kick = 0.7;
                        self.flash = 0.4;
                        self.flash_col = pal::AMBER;
                    }
                    self.job.need_card = b;
                }
                Event::Unit(u) => self.unit = Some(u),
                Event::Stocks(v) => self.job.fit = v,
                Event::Board(id) => {
                    if let [b] = id.boards[..] {
                        // the steps to show next time: this player's own
                        self.link_board = b;
                    }
                    self.board = Some(id);
                    // and the way back: this model's stock (the restore
                    // would swap another model's itself)
                    self.fit_stock();
                }
                Event::Lang(l) => self.lang_had = l,
                Event::Keys(k) => {
                    // each step's start (a key asked for: a new one): a
                    // kick; the key test's start, a sound and a flash
                    let which = |s: Option<KeyStep>| match s {
                        Some(KeyStep::Front) => Some((4, 0)),
                        Some(KeyStep::Wait) => Some((0, 0)),
                        Some(KeyStep::Rest(_)) => Some((1, 0)),
                        Some(KeyStep::Ask(i, _)) => Some((2, i)),
                        Some(KeyStep::Touch(i, _)) => Some((5, i)),
                        Some(KeyStep::Other(n, _)) => Some((3, n)),
                        None => None,
                    };
                    if k.is_some() && which(k) != which(self.job.keys) {
                        self.kick = self.kick.max(0.5);
                    }
                    if k == Some(KeyStep::Front) && self.job.keys.is_none() {
                        self.audio.sfx(Sfx::Link);
                        self.flash = 0.3;
                        self.flash_col = pal::AMBER;
                    }
                    self.job.keys = k;
                }
                // the GUI's brakes-off checks go on with a warning (it never
                // asks for them: set_past_asks is the CLI's)
                Event::Past(_) => rockslop::device::put_past_input(true),
                Event::Model(m) => {
                    match &m {
                        Some(ModelStep::Ask { models, .. }) => self.job.model_choices = models.clone(),
                        Some(ModelStep::Differs { had, pick }) => self.job.model_choices = vec![*pick, *had],
                        _ => {}
                    }
                    self.job.model_t = m.is_some().then_some(self.time);
                    if m.is_some() && self.job.model.is_none() {
                        self.audio.sfx(Sfx::Link);
                        self.kick = 0.7;
                        self.flash = 0.4;
                        self.flash_col = pal::AMBER;
                    }
                    self.job.model = m;
                }
                Event::KeyGot(g) => {
                    if g == KeyGot::Seen {
                        self.audio.sfx(Sfx::Confirm);
                        self.flash = 0.25;
                        self.flash_col = pal::ACID;
                    } else {
                        self.audio.sfx(Sfx::Click);
                    }
                    self.job.keys_got.push(g);
                }
                Event::Several(b) => {
                    if b && !self.job.several {
                        self.kick = 0.7;
                        self.flash = 0.4;
                        self.flash_col = pal::AMBER;
                    }
                    self.job.several = b;
                }
                Event::NeedDisk(b) => {
                    if b && !self.job.need_disk {
                        self.kick = 0.7;
                        self.flash = 0.4;
                        self.flash_col = pal::AMBER;
                    }
                    self.job.need_disk = b;
                }
                Event::NeedRom(b) => {
                    if b && !self.job.need_rom {
                        self.kick = 0.7;
                        self.flash = 0.4;
                        self.flash_col = pal::AMBER;
                    }
                    self.job.need_rom = b;
                }
                Event::NeedRestart(b) => {
                    if b && !self.job.need_restart {
                        self.kick = 0.7;
                        self.flash = 0.4;
                        self.flash_col = pal::AMBER;
                    }
                    self.job.need_restart = b;
                }
                Event::Ready => {
                    if self.link.probing {
                        self.link.probing = false;
                        self.link.probed_at = Some(self.time);
                        self.audio.sfx(Sfx::Link);
                        self.flash = 0.45;
                        self.flash_col = pal::CYAN;
                        self.kick = 0.6;
                    }
                }
                Event::Done(o) => {
                    self.ask_screen(&o);
                    self.job.outcome = Some(o);
                    self.job.ended = Some(self.time);
                    self.job.need_card = false;
                    self.job.need_disk = false;
                    self.job.need_rom = false;
                    self.job.need_restart = false;
                    self.job.several = false;
                }
                Event::CardOffer(o) => {
                    if let Some(r) = &mut self.reader {
                        r.1 = Some((o, self.time));
                        self.audio.sfx(Sfx::Link);
                        self.kick = 0.6;
                    }
                }
                // the card-reader wait, cancelled
                Event::Failed(e) if e.starts_with("E512") => self.reader = None,
                Event::Failed(e) if self.reader.is_some() && self.screen != Screen::Execute => {
                    self.reader = None;
                    self.say(Lvl::Err, i18n::msg(&e));
                }
                Event::Bus(all) => self.bus(all),
                Event::Triaged(r) => self.triaged(r),
                Event::Failed(e) if self.screen == Screen::Unknown => {
                    let e = i18n::msg(&e);
                    self.say(Lvl::Err, e.clone());
                    self.triage_failed(e);
                }
                // the image isn't the player's, and others here are: the
                // user picks one of those (nothing was written)
                Event::Failed(e) if self.screen == Screen::Execute && self.job.restoring && !self.job.fit.is_empty() => {
                    self.say(Lvl::Err, i18n::msg(&e));
                    self.offer_stocks();
                }
                Event::Failed(e) => {
                    let e = i18n::msg(&e);
                    self.say(Lvl::Err, e.clone());
                    if self.screen == Screen::Execute {
                        self.job.error = Some(e);
                        self.job.ended = Some(self.time);
                        self.job.need_card = false;
                        self.job.need_disk = false;
                        self.job.need_rom = false;
                        self.job.need_restart = false;
                        self.job.several = false;
                    } else {
                        self.link.probing = false;
                        self.link.error = Some(e);
                        self.kick = 0.8;
                    }
                }
            }
        }
    }

    /// A bug report for the clipboard: this build, the player, the package,
    /// the error, and the end of the log (or this run's messages without one).
    fn report(&self, error: &str) -> String {
        let mut s = format!("rockslop {} ({} {})\n", rockslop::VERSION, std::env::consts::OS, std::env::consts::ARCH);
        let mode = self.seen().map(|x| format!("{:?}", x.mode)).unwrap_or_else(|| "not on USB".into());
        s += &format!("player: {} ({mode})\n", self.player_name());
        if let Some(p) = &self.pkg {
            s += &format!("package: {} ({} {})\n", p.name, p.target, p.version);
        }
        s += &format!("error: {error}\n");
        let tail = rockslop::log::tail(150);
        if tail.is_empty() {
            s += "\nmessages:\n";
            for (t, l, m) in &self.log {
                s += &format!("{t:8.1} {l:?} {m}\n");
            }
        } else {
            s += &format!("\nlog ({}):\n", rockslop::log::path().display());
            for l in tail {
                s += &l;
                s.push('\n');
            }
        }
        s
    }

    /// The error on screen, if any: what a bug report is about.
    fn current_error(&self) -> Option<String> {
        match self.screen {
            Screen::Fail => self.job.error.clone(),
            Screen::Link => self.link.error.clone(),
            Screen::Unknown => self.hunt.as_ref().and_then(quiz::Hunt::error),
            Screen::Payload => match &self.pkg {
                Some(PkgView { state: PkgState::Bad(e), .. }) => Some(e.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// REPORT A BUG: a new issue on GitHub, filled in with the report (the
    /// error on screen, if any); the whole report goes on the clipboard
    /// too, for what a link can't carry.
    fn report_bug(&mut self) {
        let err = self.current_error();
        let report = self.report(err.as_deref().unwrap_or("none on screen"));
        miniquad::window::clipboard_set(&report);
        self.copied = self.time;
        let title = match &err {
            Some(e) => format!("{}: {}", self.player_name(), e.lines().next().unwrap_or("").chars().take(90).collect::<String>()),
            None => String::new(),
        };
        credits::open_url(&rockslop::issue_url(&title, &report));
    }

    /// COPY REPORT, which says REPORT COPIED for a moment once pressed.
    fn copy_button(&mut self, r: Rect, error: &str, a: f32) {
        let label = if self.time - self.copied < 2.0 { tr("REPORT COPIED") } else { tr("COPY REPORT") };
        if ui::button(&mut self.ui, &self.g, r, label, Tone::Secondary, a, true) {
            miniquad::window::clipboard_set(&self.report(error));
            self.copied = self.time;
        }
    }

    fn seen(&self) -> Option<rockslop::device::Seen> {
        self.hub.find(self.kind())
    }

    fn toggle_mute(&mut self) {
        let m = self.audio.toggle_mute();
        self.say(Lvl::Info, if m { tr("audio muted") } else { tr("audio on") });
        // kept for next time (best effort)
        let f = mute_file();
        let _ = if m { std::fs::create_dir_all(backup::data_dir()).and_then(|_| std::fs::write(&f, "")) } else { std::fs::remove_file(&f) };
    }

    fn logic(&mut self) {
        let any_key = is_key_pressed(KeyCode::Space) || is_key_pressed(KeyCode::Enter) || is_key_pressed(KeyCode::Escape);
        if is_key_pressed(KeyCode::M) && self.audio.live() {
            self.toggle_mute();
        }
        self.np.update(self.audio.now_playing(), self.time);
        if let Some(p) = &mut self.picker {
            p.keys(self.time);
            if let Some(l) = p.picked.take() {
                self.lang_pick = Some(l);
            }
            if p.gone(self.time) {
                self.picker = None;
            }
            // the picker has the keys and the pointer
            return;
        }
        if let Some(w) = &mut self.waiver {
            w.keys(self.time);
        }
        if let Some((t0, offer)) = &self.reader {
            // the demo's auto pilot takes the card it's offered
            let auto = self.auto() && offer.as_ref().is_some_and(|(_, t)| self.time - t > 2.4);
            if is_key_pressed(KeyCode::Escape) {
                self.reader_answer(None);
            } else if auto && self.time - t0 > 0.0 {
                self.reader_answer(Some(true));
            }
            return;
        }
        if self.sure.is_some() {
            if is_key_pressed(KeyCode::Escape) {
                self.sure = None;
            }
            return;
        }
        if self.newer_pop.is_some() {
            if is_key_pressed(KeyCode::Escape) {
                self.newer_pop = None;
            }
            return;
        }
        if is_key_pressed(KeyCode::L) && self.lang_ok() {
            self.open_picker();
            return;
        }
        match self.screen {
            Screen::Boot => {
                // the title decodes in
                if self.screen_t >= 0.35 && self.screen_t - self.ui.dt < 0.35 {
                    self.audio.sfx(Sfx::Boot);
                }
                if self.screen_t > 2.6 || (self.screen_t > 0.3 && (self.ui.released || any_key)) {
                    self.go(Screen::Select);
                }
            }
            Screen::Select => {
                if self.opts.quiz.is_some() && self.screen_t > 1.6 {
                    self.open_quiz();
                } else if self.auto() && self.screen_t > 1.6 {
                    // --kind and --board: that family, that model
                    self.install(self.link_board);
                    return;
                }
                // Up and Down go through the list, Left and Right a family
                // at a time; Enter picks
                let all: Vec<Board> = [Kind::Yp3, Kind::Ts17, Kind::Yp4].into_iter().flat_map(Board::by_eye).collect();
                let at = all.iter().position(|&b| b == self.focus).unwrap_or(0);
                let first = |k: Kind| all.iter().position(|b| b.kind() == k).unwrap_or(0);
                let to = if is_key_pressed(KeyCode::Down) {
                    Some((at + 1).min(all.len() - 1))
                } else if is_key_pressed(KeyCode::Up) {
                    Some(at.saturating_sub(1))
                } else if is_key_pressed(KeyCode::Right) {
                    Some(first(kind_of((idx(self.focus.kind()) + 1).min(2))))
                } else if is_key_pressed(KeyCode::Left) {
                    Some(first(kind_of(idx(self.focus.kind()).saturating_sub(1))))
                } else {
                    None
                };
                if let Some(k) = to {
                    self.focus_on(all[k]);
                }
                if is_key_pressed(KeyCode::Enter) || is_key_pressed(KeyCode::KpEnter) || is_key_pressed(KeyCode::Space) {
                    self.choose(self.focus);
                }
            }
            Screen::Link => {
                if is_key_pressed(KeyCode::Escape) {
                    self.go(Screen::Select);
                    return;
                }
                let seen = self.seen();
                if seen.is_some_and(|s| os_mode(self.kind(), s.mode)) {
                    self.link.saw_os = true;
                }
                // Rockbox is up: its card may hold the stock backup this
                // computer lacks (a flash leaves one there)
                if seen.is_some_and(|s| s.mode == Mode::Rockbox) && self.stock.is_none() && self.stocks.is_empty() && !self.link.card_looked && self.stock_rx.is_none() {
                    self.link.card_looked = true;
                    self.find_stock(None);
                }
                if seen.is_some() && self.link.seen_at.is_none() {
                    self.link.seen_at = Some(self.time);
                    self.usb_hot = 1.0;
                    self.kick = 0.5;
                } else if seen.is_none() {
                    self.link.seen_at = None;
                    // the next one plugged in may be another player
                    self.link.is_ts17 &= self.link.kicked;
                }
                if let Some(s) = seen {
                    let busy = self.hub.busy;
                    // a model its Rockbox's USB id tells (the M7's, the
                    // TS28's): its steps and keys, as if picked (once: a
                    // pick after that stands)
                    if s.board != self.link.told {
                        self.link.told = s.board;
                        if let Some(b) = s.board.filter(|&b| b != self.link_board && b.kind() == self.kind()) {
                            self.link_board = b;
                            self.hub.send(Cmd::Pick(b));
                        }
                    }
                    if s.mode == Mode::Rom
                        && s.access
                        && !busy
                        && !self.link.probing
                        && self.link.probed_at.is_none()
                        && self.link.error.is_none()
                    {
                        self.link.probing = true;
                        self.link.lines.clear();
                        self.hub.send(Cmd::Probe(self.kind()));
                    }
                    if s.mode == Mode::Stock && self.kind() == Kind::Ts17 && (self.link.is_ts17 || self.auto()) && !self.link.kicked && !busy {
                        self.link.kicked = true;
                        self.hub.send(Cmd::Kick(Kind::Ts17));
                    }
                    // a YP3 running Rockbox restarts in download mode when
                    // asked (else the keys on screen): once it has had time
                    // to show its card, and the look there for a stock
                    // backup is over (asking unmounts the card)
                    if s.mode == Mode::Rockbox
                        && self.kind() == Kind::Yp3
                        && !self.link.kicked
                        && !busy
                        && self.stock_rx.is_none()
                        && self.link.seen_at.is_some_and(|t| self.time - t > 5.0)
                    {
                        self.link.kicked = true;
                        self.hub.send(Cmd::Kick(Kind::Yp3));
                    }
                } else if !self.link.probing && self.kind() != Kind::Yp4 {
                    // (the YP4 family's download mode may close by itself)
                    self.link.probed_at = None;
                }
                if let Some(t) = self.link.probed_at {
                    if self.time - t > 1.6 && self.link.error.is_none() {
                        // another model's flag alone, or RETRY
                        if let Some((cmd, sure)) = self.linked.take() {
                            self.write(cmd, sure);
                            return;
                        }
                        // RETURN TO STOCK: straight on, or (with no stock
                        // image yet, or no word for it) to the payload
                        // panel, which asks
                        if self.to_stock && self.stock.is_some() && self.stock_word.is_some() {
                            self.start_restore();
                            return;
                        }
                        self.go(Screen::Payload);
                    }
                }
            }
            Screen::Payload => {
                // (under the waiver, Escape is the waiver's; over the
                // version list, the list's)
                if is_key_pressed(KeyCode::Escape) && self.versions.is_some() {
                    self.versions = None;
                } else if is_key_pressed(KeyCode::Escape) && self.waiver.is_none() {
                    self.go(Screen::Select);
                    return;
                }
                // --package: the file to install, as if picked here
                if !self.auto() && !self.to_stock && self.pkg.is_none() {
                    if let Some(p) = self.opts.package.take() {
                        self.picked(p);
                    }
                }
                if self.auto() && !self.to_stock {
                    if self.pkg.is_none() && self.screen_t > 1.2 {
                        let p = self.opts.package.clone().unwrap_or_else(|| self.demo_package());
                        self.picked(p);
                    }
                    let fits = self.pkg.as_ref().is_some_and(|p| self.board_fit(p).is_ok());
                    let unknown = self.pkg.as_ref().is_some_and(|p| self.board_fit(p) == Err(None));
                    if self.opts.anyway && unknown && self.screen_t > 6.0 && self.screen_t - self.ui.dt <= 6.0 {
                        self.ask_sure();
                    }
                    if matches!(self.pkg.as_ref().map(|p| &p.state), Some(PkgState::Ok))
                        && fits
                        && self.screen_t > 4.2
                        && self.waiver.is_none()
                    {
                        self.flash_pressed();
                    }
                }
                // lost the link: back to the instructions (the YP4 family's
                // download mode closes by itself: it is asked for again at the flash)
                if self.kind() != Kind::Yp4 && self.seen().map(|s| s.mode) != Some(Mode::Rom) && self.screen_t > 0.5 {
                    self.link.seen_at = None;
                    self.go(Screen::Link);
                }
            }
            Screen::Execute => {
                if self.job.outcome.is_some() && self.job.ended.map(|t| self.time - t > 1.1).unwrap_or(false) {
                    self.go(Screen::Complete);
                }
                if self.job.error.is_some() && self.job.ended.map(|t| self.time - t > 0.5).unwrap_or(false) {
                    self.go(Screen::Fail);
                }
                // the demo's --auto answers the question about the model:
                // its keys tested, the guess taken
                if let (true, None, Some(t0)) = (self.auto(), self.job.keys, self.job.model_t) {
                    let answer = match self.job.model {
                        Some(ModelStep::Ask { failed: false, .. }) if self.time - t0 > 4.0 => Some(ModelInput::Test),
                        Some(ModelStep::Ask { failed: true, .. }) if self.time - t0 > 3.0 => Some(ModelInput::Leave),
                        Some(ModelStep::Looks { .. }) if self.time - t0 > 3.0 => Some(ModelInput::Yes),
                        Some(ModelStep::Differs { pick, .. }) if self.time - t0 > 3.0 => Some(ModelInput::Pick(pick)),
                        _ => None,
                    };
                    if let Some(a) = answer {
                        self.job.model_t = None;
                        self.hub.model_input(a);
                    }
                }
            }
            Screen::Complete => {
                if is_key_pressed(KeyCode::Escape) {
                    self.go(Screen::Select);
                } else if self.auto() && self.screen_open() && self.screen_t > 5.0 {
                    match self.screen_ask {
                        screen::ScreenAsk::Asked(_) => self.shows(rockslop::device::screen::Shows::Right),
                        _ if self.screen_t > 12.0 => self.screen_ask = screen::ScreenAsk::Off,
                        _ => {}
                    }
                } else if self.credits_due && self.screen_t > CREDITS_AFTER && !self.ui.captured && !self.screen_open() && !self.repick_open {
                    self.go(Screen::Credits);
                }
            }
            Screen::Credits => {
                if is_key_pressed(KeyCode::Escape) {
                    self.go(Screen::Complete);
                }
            }
            Screen::Fail => {
                if is_key_pressed(KeyCode::Escape) {
                    self.go(Screen::Select);
                }
            }
            Screen::Quiz => self.quiz_logic(),
            Screen::Unknown => self.hunt_logic(),
        }
        self.pointer();
    }

    /// Orbit drags and model picking.
    fn pointer(&mut self) {
        let m = self.ui.mouse;
        let was = self.hover.take();
        if self.screen == Screen::Select && self.screen_t > 0.4 && !self.ui.captured {
            let i = idx(self.focus.kind());
            if self.bbox(i).is_some_and(|r| r.contains(m)) {
                self.hover = Some(i);
            }
        }
        if self.hover.is_some() && self.hover != was {
            self.audio.sfx(Sfx::Hover);
        }
        if self.ui.pressed && !self.ui.captured {
            let target = if self.screen == Screen::Select { self.hover } else { Some(self.sel) };
            self.drag = Some((m, m, target, false));
        }
        if let Some((start, last, target, moved)) = self.drag {
            let d = m - last;
            let moved = moved || m.distance(start) > 5.0;
            let dt = self.ui.dt;
            // the quiz's named player is its own model, not a family's
            let a = match target {
                _ if self.screen == Screen::Quiz => self.named_actor(),
                Some(i) if self.screen != Screen::Boot => Some(&mut self.actors[i]),
                _ => None,
            };
            if let Some(a) = a {
                if moved {
                    a.orbit.x += d.x * 0.011;
                    a.orbit.y = (a.orbit.y + d.y * 0.008).clamp(-0.9, 0.9);
                    a.orbit_v = d / dt.max(1e-3) * vec2(0.011, 0.008);
                    a.since_drag = 0.0;
                }
            }
            self.drag = Some((start, m, target, moved));
            if self.ui.released {
                self.drag = None;
                if !moved && self.screen == Screen::Select && self.hover.is_some() {
                    self.choose(self.focus);
                }
            }
        }
    }


    /// The player runs firmware of its own that has to be left first (or
    /// did, during this link): Rockbox, or the YP3's stock firmware. (The
    /// TS17's stock firmware is kicked into download mode for you.)
    fn from_os(&self) -> bool {
        self.to_stock || self.link.saw_os || self.seen().is_some_and(|s| os_mode(self.kind(), s.mode))
    }

    /// The YP4 family's download-mode keys, held while the cable goes in:
    /// None for the YP4's M (its own lines name it).
    /// The M7's and D30's download-mode keys (the YP4's M has strings of
    /// its own).
    fn rom_keys(&self) -> Option<&'static str> {
        self.link_board.rom_key().filter(|_| self.link_board != Board::Yp4)
    }

    /// The download-mode steps for this player and where it is: the steps,
    /// the one on now, and how many are done for sure (the walkthrough
    /// loops through the rest).
    fn link_plan(&self) -> (Vec<Step>, usize, usize) {
        let st = |title, sub: &str, feat, also| Step { title, sub: sub.to_string(), feat, also };
        let os = self.from_os();
        let mut steps = Vec::new();
        if os {
            steps.push(st(tr("UNPLUG"), tr("pull the USB cable out"), Some(Feature::Usb), None));
        }
        match self.kind() {
            Kind::Yp3 => {
                // the boot key: the ROM reads one pin, wired to another key
                // on each board; the S and A switch off with a slide switch
                let right = format!("{} \u{b7} YP3-A2: {}", tr("right of the round pad"), tr("LEFT"));
                let (boot, off) = self.link_board.keys();
                let (key, sub, feat) = match boot {
                    // a model whose screen was wrong: which key it has,
                    // nobody knows
                    _ if !self.tried.is_empty() => (tr("HOLD ITS KEY"), "YP3: Down \u{b7} YP3-S: Left \u{b7} YP3-A: Right \u{b7} YP3-C: M", Feature::Down),
                    BootKey::Left => (tr("HOLD LEFT"), tr("left of the round pad"), Feature::Left),
                    BootKey::LeftElseRight => (tr("HOLD ITS KEY"), "YP3-A2: Left / Right", Feature::Left),
                    BootKey::Right => (tr("HOLD RIGHT"), right.as_str(), Feature::Right),
                    // Vol+ on the side, and Power above it
                    BootKey::VolUp => (tr("HOLD VOL+"), tr("keep holding"), Feature::Vol),
                    // on the side, under the volume keys
                    BootKey::M => (tr("HOLD M"), tr("keep holding"), Feature::Menu),
                    // a look-alike with volume keys on the side (the YP3-V,
                    // when the model isn't known) takes Vol+
                    _ => (tr("HOLD DOWN"), tr("bottom of the wheel (volume keys on the side? hold VOL+)"), Feature::Down),
                };
                steps.push(match off {
                    Off::Switch => st(tr("SWITCH OFF"), tr("unplugged: slide the power switch off"), None, None),
                    Off::Power => st(tr("POWER OFF"), tr("hold POWER until the screen goes dark"), Some(Feature::Power), None),
                    Off::Centre => st(tr("POWER OFF"), tr("unplugged: hold the centre key"), Some(Feature::Select), None),
                });
                steps.push(st(key, sub, Some(feat), None));
                steps.push(st(tr("CONNECT USB"), tr("keep holding"), Some(Feature::Usb), Some(feat)));
                steps.push(st(tr("RELEASE"), tr("once linked"), None, None));
            }
            // the M7's ROM can't read its touch keys: it takes two on the
            // edge; the D30's takes one
            Kind::Yp4 if self.link_board == Board::M7 => {
                steps.push(st(tr("SWITCH OFF"), tr("the player must be off"), Some(Feature::Power), None));
                steps.push(st(tr("HOLD POWER + VOL-"), tr("keep holding"), Some(Feature::Power), Some(Feature::Vol)));
                steps.push(st(tr("CONNECT USB"), &tf("keep holding {0} until it links", &[&"POWER + VOL-"]), Some(Feature::Usb), Some(Feature::Vol)));
            }
            Kind::Yp4 if self.link_board == Board::D30 => {
                steps.push(st(tr("SWITCH OFF"), tr("unplugged: the player must be off"), None, None));
                steps.push(st(tr("HOLD VOL-"), tr("keep holding"), Some(Feature::Vol), None));
                steps.push(st(tr("CONNECT USB"), tr("keep holding"), Some(Feature::Usb), Some(Feature::Vol)));
                steps.push(st(tr("RELEASE"), tr("once linked"), None, None));
            }
            Kind::Yp4 if self.link_board == Board::P20 => {
                steps.push(st(tr("SWITCH OFF"), tr("unplugged: the player must be off"), None, None));
                steps.push(st(tr("HOLD ITS KEY"), self.link_board.rom_key().unwrap_or_default(), Some(Feature::Select), Some(Feature::Vol)));
                steps.push(st(tr("CONNECT USB"), tr("keep holding"), Some(Feature::Usb), Some(Feature::Select)));
                steps.push(st(tr("RELEASE"), tr("once linked"), None, None));
            }
            Kind::Yp4 => {
                steps.push(st(tr("SWITCH OFF"), tr("the player must be off"), Some(Feature::Power), None));
                steps.push(st(tr("HOLD M"), tr("keep holding"), Some(Feature::Menu), None));
                steps.push(st(tr("CONNECT USB"), tr("keep holding M until it links"), Some(Feature::Usb), Some(Feature::Menu)));
            }
            // the TS28's rescue key is Vol+ (Power is not proven on it)
            Kind::Ts17 if os && self.model() == Some(Board::Ts28) => {
                steps.push(st(tr("SWITCH OFF"), tr("hold POWER until the screen goes dark"), None, None));
                steps.push(st(tr("HOLD VOL+"), tr("plug in while holding, ~4 s"), None, None));
                steps.push(st(tr("RELEASE"), tr("once linked"), None, None));
            }
            Kind::Ts17 if os => {
                steps.push(st(tr("SWITCH OFF"), tr("hold POWER until the screen goes dark"), Some(Feature::Power), None));
                steps.push(st(tr("HOLD POWER"), tr("plug in while holding, ~4 s"), Some(Feature::Power), Some(Feature::Usb)));
                steps.push(st(tr("RELEASE"), tr("once linked"), None, None));
            }
            Kind::Ts17 => {
                steps.push(st(tr("POWER ON"), tr("hold POWER, on the bottom edge"), Some(Feature::Power), None));
                steps.push(st(tr("CONNECT USB"), tr("stock firmware"), Some(Feature::Usb), None));
                steps.push(st(tr("STAND BY"), tr("it reboots into download mode"), None, None));
            }
        }
        let n = steps.len();
        let first = os as usize;
        // the walkthrough's loop: YP3 and YP4 power off, hold the key
        // (1.6 s), plug in (3.0 s); TS17 power, plug in (1.4 s)
        let cyc = self.link_loop();
        let walk = match self.kind() {
            Kind::Yp3 | Kind::Yp4 => (cyc >= 1.6) as usize + (cyc >= 3.0) as usize,
            Kind::Ts17 => (cyc >= 1.4) as usize,
        };
        let (active, done) = match self.seen().map(|s| s.mode) {
            Some(Mode::Rom) => (n - 1, n - 1),
            Some(m) if os_mode(self.kind(), m) => (0, 0),
            // the TS17 on stock firmware, being kicked
            Some(_) => (n - 1, n - 1),
            None => (first + walk, first),
        };
        (steps, active, done)
    }

    /// What Clippy would say here, and after how long.
    fn tip(&self) -> Option<Say> {
        if self.picker.is_some() {
            return None;
        }
        let say = |tip, after: f32, body: String| Some(Say { tip, after: if self.opts.tips_now { 0.5 } else { after }, body });
        let seen = self.seen();
        let cable = tr("Still nothing? Try another cable: some only charge.");
        match self.screen {
            Screen::Payload | Screen::Fail | Screen::Complete if self.changed.is_some_and(|t| self.time - t < 20.0) => say(Tip::Changed, 0.0, guard::changed().into()),
            // the list, its ID card and WHICH ONE IS MINE? say it all
            Screen::Select => None,
            Screen::Link if self.link.error.is_some() => None,
            Screen::Link => match seen {
                None => {
                    let how = match (self.kind(), self.from_os()) {
                        (Kind::Yp3, _) if self.tried.is_empty() && self.link_board != Board::Yp3 => {
                            let key = match self.link_board.keys().0 {
                                BootKey::Left => tr("LEFT"),
                                BootKey::LeftElseRight => "LEFT / RIGHT",
                                BootKey::Right => tr("RIGHT"),
                                BootKey::M => "M",
                                _ => "VOL+",
                            };
                            &tf("Power the player off first, then hold {0} before the cable goes in, and keep holding.", &[&key])
                        }
                        (Kind::Yp3, _) => tr("Power the player off first, then hold DOWN before the cable goes in, and keep holding."),
                        (Kind::Yp4, _) => match self.rom_keys() {
                            Some(k) => &tf("Power the player off first, then hold {0} before the cable goes in, and keep holding.", &[&k]),
                            None => tr("Power the player off first, then hold M before the cable goes in, and keep holding."),
                        },
                        // (Power is not proven on it)
                        (Kind::Ts17, true) if self.model() == Some(Board::Ts28) => &tf("Power the player off first, then hold {0} before the cable goes in, and keep holding.", &[&"VOL+"]),
                        (Kind::Ts17, true) => tr("Hold POWER while you plug the cable in, and keep holding for about 4 seconds."),
                        (Kind::Ts17, false) => tr("Switch the player on first: hold POWER on its bottom edge."),
                    };
                    say(Tip::Link, 20.0, format!("{how}\n{cable}"))
                }
                Some(s) if !s.access => say(Tip::Access, 4.0, format!("{}\n{}", tr("Your computer won't let rockslop use the player."), permission_hint())),
                Some(s) if os_mode(self.kind(), s.mode) => {
                    say(Tip::Firmware, 10.0, tr("Unplug the cable first: the player only listens in download mode. The steps say how.").into())
                }
                Some(_) => None,
            },
            Screen::Payload if self.to_stock => {
                say(Tip::Stock, 12.0, tr("The .rockbox folder is hidden: turn on hidden files in your file browser to see it.").into())
            }
            Screen::Payload if self.manual && self.pkg.is_none() => say(
                Tip::Package,
                15.0,
                tf("You need the Rockbox package built for the {0}: a .tar.xz file. Click SELECT IMAGE, or drop it on the panel.", &[&self.player_name()]),
            ),
            Screen::Execute if self.job.need_card => {
                say(Tip::Card, 6.0, tr("Push a microSD card all the way into the player's slot. Already in? Restart the player all the same: unplug it, turn it off and on, then plug it back in. rockslop waits for it.").into())
            }
            Screen::Execute if self.job.need_restart => say(
                Tip::Restart,
                4.0,
                tr("Unplug the player, then hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more: it starts Rockbox. Plug it back in, and its card files go on over USB.").into(),
            ),
            Screen::Execute if self.job.need_disk => {
                say(Tip::Disk, 3.0, tr("Rockbox hasn't shown its USB disk yet. If the player only charges, unplug it, hold any key and plug it back in.").into())
            }
            // the rescue stub is on it now: what to do if it won't start
            Screen::Complete if self.kind() == Kind::Ts17 && !self.job.restoring => say(Tip::Rescue, 2.5, tr(ts17::help(self.target())).into()),
            // the card itself failed: another card, not another try
            Screen::Fail if self.job.error.as_deref().is_some_and(sdcard::card_fault) => say(Tip::Fail, 2.0, tr(sdcard::SUSPECT).into()),
            // only the card failed: SYNC THE CARD is the retry there
            Screen::Fail if self.card_only() => say(Tip::Fail, 4.0, tr("SYNC THE CARD usually sorts it out. Still stuck? COPY REPORT puts the details on the clipboard for a bug report.").into()),
            Screen::Fail => say(Tip::Fail, 4.0, tr("RETRY usually sorts it out. Still stuck? COPY REPORT puts the details on the clipboard for a bug report.").into()),
            _ => None,
        }
    }

    /// Screen-space box of a player.
    fn bbox(&self, i: usize) -> Option<Rect> {
        let a = &self.actors[i];
        let mtx = a.matrix(self.time);
        let d = a.p.dims / 2.0;
        let mut lo = vec2(f32::MAX, f32::MAX);
        let mut hi = vec2(f32::MIN, f32::MIN);
        for k in 0..8 {
            let c = vec3(if k & 1 == 0 { -d.x } else { d.x }, if k & 2 == 0 { -d.y } else { d.y }, if k & 4 == 0 { -d.z } else { d.z });
            let p = self.g.project(mtx.transform_point3(c))?;
            lo = lo.min(p);
            hi = hi.max(p);
        }
        Some(Rect::new(lo.x, lo.y, hi.x - lo.x, hi.y - lo.y))
    }

    fn proj(&self, i: usize, local: Vec3) -> Option<Vec2> {
        self.g.project(self.actors[i].matrix(self.time).transform_point3(local))
    }

    fn anchor_px(&self, i: usize, f: Feature) -> Option<Vec2> {
        let a = self.actors[i].p.anchor(f)?;
        self.proj(i, a.pos)
    }

    /// Project a point in the player's frame without its spin or orbit:
    /// where labels that follow the player but don't turn with it go.
    fn rest_px(&self, i: usize, local: Vec3) -> Option<Vec2> {
        let a = &self.actors[i];
        // the resting tilt, not the live one: a box that moved when its
        // feature tipped toward the camera would slide out from under the pointer
        let m = Player::matrix(a.pos.get(), Quat::from_rotation_x(0.12), a.scale.x);
        self.g.project(m.transform_point3(local))
    }


    /// Where the players should be for this screen.
    fn pose(&mut self, dt: f32) {
        let t = self.time;
        let st = self.screen_t;
        let s = self.screen;
        let sel = self.sel;
        let size = self.g.size();
        // keep the models clear of the HUD on narrow windows
        let aspect = (size.x / size.y.max(1.0)).clamp(1.0, 2.2);
        let left = -12.0 * (aspect / 1.6).min(1.2) * 0.47;
        // with Clippy up, the player steps right, clear of his bubble
        let left = left + 1.8 * self.clippy.presence();
        let phase = self.job.phase;
        let need_card = self.job.need_card;
        let hover = self.hover;
        let focus = self.focus.kind();
        // the select screen's stage, between the list and the ID card: its
        // centre and size in world units, a little toward the camera
        let (list, card) = select_layout(size);
        let upp = 2.0 * (25.0 - 1.0) * 0.3f32.tan() / size.y.max(1.0);
        let stage_x = ((list.x + list.w + card.x) / 2.0 - size.x / 2.0) * upp;
        let stage = vec2(card.x - list.x - list.w - 60.0, size.y - 300.0) * upp;
        // the unknown path: the family whose chip turned up
        let family = self.hunt_family();
        for i in 0..3 {
            let a = &mut self.actors[i];
            let chosen = i == sel;
            let (pos, yaw, pitch, scale, reveal, spin): (Vec3, Option<f32>, f32, f32, f32, f32) = match s {
                // the select screen's model in focus builds in where that
                // screen shows it; the other families stay away
                Screen::Boot => {
                    let on = kind_of(i) == focus && st > 1.2;
                    let d = a.p.dims;
                    let fit = (stage.y / d.y).min(stage.x / d.x.hypot(d.z)).min(1.15);
                    (vec3(stage_x, -0.2, if on { 1.0 } else { -30.0 }), None, 0.12, fit, on as u8 as f32, 0.35)
                }
                // the model in focus, big and turning; the other families'
                // fade back
                Screen::Select => {
                    let on = kind_of(i) == focus;
                    let d = a.p.dims;
                    let fit = (stage.y / d.y).min(stage.x / d.x.hypot(d.z)).min(1.15);
                    let h = hover == Some(i);
                    (vec3(stage_x, -0.2, if on { 1.0 } else { -4.0 }), None, 0.12, if on { fit } else { fit * 0.7 }, on as u8 as f32, if h { 0.9 } else { 0.4 })
                }
                // the quiz has a lineup of its own
                Screen::Quiz => (vec3((i as f32 - 1.0) * 15.0, -1.0, -14.0), None, 0.12, 0.8, 0.0, 0.35),
                // the chips rockslop knows, side by side; the one that
                // turned up steps forward
                Screen::Unknown => {
                    let on = family == Some(kind_of(i));
                    let x = left + 0.2 + (i as f32 - 1.0) * 3.6;
                    (vec3(x, 0.6, if on { 1.6 } else { 0.0 }), None, 0.12, if on { 0.62 } else { 0.52 }, 1.0, if on { 0.8 } else { 0.3 })
                }
                _ if !chosen => {
                    let x = (i as f32 - 1.0) * 15.0;
                    (vec3(x, -1.0, -14.0), None, 0.12, 0.8, 0.0, 0.35)
                }
                Screen::Link => {
                    let yaw = if a.p.kind == Kind::Ts17 { 0.42 } else { -0.42 };
                    (vec3(left, 1.2, 3.0), Some(yaw), -0.42, 1.0, 1.0, 0.0)
                }
                Screen::Payload => {
                    let (yaw, pitch) = slot_view(&a.p, 1.15, 0.1);
                    (vec3(left + 0.4, 0.5, 2.6), Some(yaw), pitch, 1.0, 1.0, 0.0)
                }
                Screen::Execute => {
                    if need_card {
                        let (yaw, pitch) = slot_view(&a.p, 1.15, 0.08);
                        (vec3(left + 0.6, 1.2, 2.4), Some(yaw), pitch, 0.92, 1.0, 0.0)
                    } else if matches!(phase, Some(Phase::Sync | Phase::Eject)) {
                        // three-quarters round, so the card slot the files fly out of shows
                        let (yaw, pitch) = slot_view(&a.p, 0.8, 0.06);
                        (vec3(left, 1.4, 1.6), Some(yaw + (t * 0.6).sin() * 0.12), pitch, 0.9, 1.0, 0.0)
                    } else if matches!(phase, Some(Phase::Reboot | Phase::Done)) {
                        (vec3(left, 1.4, 1.6), Some((t * 0.6).sin() * 0.18), 0.06, 0.9, 1.0, 0.0)
                    } else {
                        (vec3(left, 1.4, 0.6), None, 0.12, 0.86, 1.0, 0.28)
                    }
                }
                Screen::Complete => (vec3(left + 0.4, 0.7, 3.8), Some((t * 0.7).sin() * 0.3), 0.04, 1.05, 1.0, 0.0),
                // centre stage between the two panes, turning
                Screen::Credits => (vec3(0.0, -0.4, 0.6), None, 0.1, 0.85, 1.0, 0.55),
                Screen::Fail => (vec3(left + 0.4, 0.3, 2.6), Some(-0.25), 0.18, 1.0, 1.0, 0.0),
            };
            let glow = match s {
                Screen::Select if hover == Some(i) => 1.25,
                Screen::Unknown if family == Some(kind_of(i)) => 1.3,
                Screen::Unknown if family.is_some() => 0.45,
                Screen::Fail => 0.8,
                _ => 0.95,
            };
            a.step(Pose { pos, yaw, pitch, scale, reveal, spin, glow }, dt);
        }
        if s == Screen::Quiz {
            self.quiz_pose(left, dt);
        }
        // cable and SD card choreography
        let plugged = match s {
            Screen::Link => {
                if self.seen().is_some() {
                    1.0
                } else {
                    let plug = if self.kind() == Kind::Ts17 { 1.4..6.2 } else { 3.0..7.4 };
                    if plug.contains(&self.link_loop()) {
                        1.0
                    } else {
                        0.0
                    }
                }
            }
            Screen::Payload | Screen::Execute | Screen::Fail => 1.0,
            Screen::Complete => 1.0,
            _ => 0.0,
        };
        if plugged > self.plug.target && s == Screen::Link {
            self.last_cycle += 1;
        }
        self.plug.target = plugged;
        self.plug.step(dt);
        if self.plug.x > 0.93 && self.plug.v > 1.5 {
            self.usb_hot = 1.0;
        }
        let card = match s {
            // in once to show where it goes, and it stays
            Screen::Payload => (st > 0.8) as u8 as f32,
            Screen::Execute if need_card => {
                let p = st % 3.2;
                if (0.5..2.6).contains(&p) {
                    1.0
                } else {
                    0.0
                }
            }
            Screen::Execute | Screen::Complete => 1.0,
            _ => 0.0,
        };
        self.sd.target = card;
        self.sd.step(dt);
    }

    // ------------------------------------------------------------ actions

    /// A package file the user gave: checked in the background.
    fn load_package(&mut self, path: PathBuf) {
        self.drop_pkg();
        let (tx, rx) = channel();
        let demo = self.opts.demo && !path.exists();
        let kind = self.kind();
        let p = path.clone();
        std::thread::spawn(move || {
            if demo {
                demo_check(&tx, kind);
            } else {
                let _ = tx.send(PkgMsg::Done(check_package(&p, &tx)));
            }
        });
        self.show_pkg(kind, path, None, PkgState::Checking(0.0, String::new()), rx);
    }

    /// Release `rel`'s package for this player: downloaded (unless it was
    /// before), then checked, in the background.
    fn load_release(&mut self, rel: Release, asset: Asset) {
        self.drop_pkg();
        let kind = self.kind();
        let latest = self.best().is_some_and(|(r, _)| r.id == rel.id);
        let stop = Arc::new(AtomicBool::new(false));
        self.fetch_stop = stop.clone();
        let (tx, rx) = channel();
        let demo = self.opts.demo;
        let (r, a) = (rel.clone(), asset.clone());
        if !demo {
            rockslop::log::line("FETCH", &format!("{} ({}, {}) from {}", a.name, r.tag, r.date, a.url));
        }
        std::thread::spawn(move || {
            if demo {
                // the simulator's releases download from nowhere, quickly
                for i in 0..=40u64 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = tx.send(PkgMsg::Fetched(a.size * i / 40, a.size));
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
                demo_check(&tx, kind);
                return;
            }
            let tx2 = tx.clone();
            let got = releases::fetch(&r, &a, &stop, move |n, of| {
                let _ = tx2.send(PkgMsg::Fetched(n, of));
            });
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let res = got.and_then(|path| {
                rockslop::log::line("FETCH", &format!("at {}", path.display()));
                let _ = tx.send(PkgMsg::Path(path.clone()));
                check_package(&path, &tx)
            });
            let _ = tx.send(PkgMsg::Done(res));
        });
        let from = FromRelease { rel, asset, latest };
        let path = PathBuf::from(&from.asset.name);
        let state = PkgState::Fetching(0, from.asset.size);
        self.show_pkg(kind, path, Some(from), state, rx);
    }

    fn show_pkg(&mut self, kind: Kind, path: PathBuf, from: Option<FromRelease>, state: PkgState, rx: Receiver<PkgMsg>) {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.pkg = Some(PkgView {
            kind,
            from,
            path,
            name,
            state,
            target: String::new(),
            boards: Vec::new(),
            version: String::new(),
            flash: 0,
            card: 0,
            files: 0,
            segs: Vec::new(),
            langs: Vec::new(),
            t: self.time,
        });
        self.pkg_rx = Some(rx);
        self.kick = 0.3;
    }

    /// The package target for the player: its model's, as the probe found
    /// it, else as picked on the link screen (a TS28's packages are its own).
    fn target(&self) -> &'static str {
        self.model().map_or(self.kind().id(), Board::target)
    }

    /// The player's name: its model's once the probe or the bus has told it
    /// ("TS28"), else its family's.
    fn player_name(&self) -> &'static str {
        let kind = self.kind();
        match self.board.as_ref().filter(|i| i.kind == kind).map(|i| &i.boards[..]) {
            Some([b]) => b.name(),
            _ => self.seen().and_then(|s| s.board).map_or(kind.name(), Board::name),
        }
    }

    /// The player's model, as far as it is known: from the probe, from the
    /// bus (Rockbox's USB id tells a TS28), or picked on the link screen.
    fn model(&self) -> Option<Board> {
        let kind = self.kind();
        match self.board.as_ref().filter(|i| i.kind == kind).map(|i| &i.boards[..]) {
            Some([b]) => Some(*b),
            _ => self.seen().and_then(|s| s.board).or((self.link_board.kind() == kind).then_some(self.link_board)),
        }
    }

    /// The player's language, for a package whose Rockbox has a language
    /// slot: the one picked here, else the one it has (an update keeps
    /// it), else rockslop's own, if the package has it, else English.
    /// None: the package has no slot.
    fn player_lang(&self) -> Option<String> {
        let ui = (!i18n::pseudo()).then(|| i18n::current().id);
        langslot::choose(&self.pkg.as_ref()?.langs, self.lang_pick.as_deref(), self.lang_had.as_deref(), ui)
    }

    /// The build picked for this target: the ordinary or the accessible one.
    fn flavour(&self) -> Flavour {
        self.flavours.get(self.target()).copied().unwrap_or_default()
    }

    /// The model changed (picked, or found by the probe): a release of the
    /// other model's goes, and this one's latest comes instead.
    fn retarget(&mut self) {
        let t = self.target();
        let Some(f) = self.pkg.as_ref().and_then(|p| p.from.as_ref()) else { return };
        // a test build is one model's only, and that model's own pick
        let test = match &f.rel.only {
            Some(id) => self.model().is_none_or(|b| b.id() != id),
            None => f.latest && self.best().is_some_and(|(r, _)| r.only.is_some()),
        };
        if !self.manual && (test || !releases::is_for(&f.asset.name, t)) {
            self.drop_pkg();
        }
    }

    /// The user picked the target's other build: remembered, and this
    /// release's package of it fetched instead.
    fn pick_flavour(&mut self, f: Flavour) {
        let t = self.target();
        if !self.opts.demo {
            releases::choose_flavour(t, f);
        }
        self.flavours.insert(t, f);
        if let Some(from) = self.pkg.as_ref().and_then(|p| p.from.clone()) {
            match from.rel.asset(t, f).cloned() {
                Some(a) => self.load_release(from.rel, a),
                // this release has no such build: the latest that does
                None => self.drop_pkg(),
            }
        }
    }

    /// Whether the package is for the player's board, as far as the probe
    /// knows (Ok before any probe: the flash checks again after the backup).
    fn board_fit(&self, p: &PkgView) -> Result<(), Option<Board>> {
        self.board.as_ref().map_or(Ok(()), |id| board::fits(&p.boards, id))
    }

    /// Forget the package, and stop its download.
    fn drop_pkg(&mut self) {
        self.fetch_stop.store(true, Ordering::Relaxed);
        self.pkg = None;
        self.pkg_rx = None;
        self.versions = None;
    }

    /// Ask GitHub for the releases (the simulator has its own), unless
    /// that's under way.
    fn ask_releases(&mut self) {
        if self.rels_rx.is_some() {
            return;
        }
        if !matches!(self.rels, Rels::Ready(_)) {
            self.rels = Rels::Asking;
        }
        self.rels_at = self.time;
        let (tx, rx) = channel();
        let demo = self.opts.demo;
        std::thread::spawn(move || {
            let _ = tx.send(if demo { Ok(demo_releases()) } else { release_list() });
        });
        self.rels_rx = Some(rx);
    }

    fn releases_tick(&mut self) {
        let Some(rx) = &self.rels_rx else { return };
        let Ok(r) = rx.try_recv() else { return };
        self.rels_rx = None;
        match r {
            Ok(l) => {
                if let Some(e) = &l.stale {
                    rockslop::log::line("FETCH", &format!("the releases from last time: {e}"));
                    self.say(Lvl::Warn, i18n::msg(e));
                }
                self.rels = Rels::Ready(l);
                self.ask_listed();
            }
            Err(e) => {
                rockslop::log::line("FETCH", &e);
                let e = i18n::msg(&e);
                self.say(Lvl::Warn, e.clone());
                // a list from earlier in this run still stands
                if !matches!(self.rels, Rels::Ready(_)) {
                    self.rels = Rels::Failed(e);
                }
            }
        }
    }

    /// Read which models the newest release is for, where a model waits
    /// for it: the start of its package (the simulator's are for none).
    fn ask_listed(&mut self) {
        let Rels::Ready(l) = &self.rels else { return };
        if self.opts.demo {
            return;
        }
        for b in Board::ALL.into_iter().filter(|b| b.waits()) {
            let Some((r, a)) = l.deciding(b.target()) else { continue };
            if self.listed_asked.insert(a.name.clone()) {
                let (r, a, tx) = (r.clone(), a.clone(), self.listed_tx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send((a.name.clone(), releases::boards(&r, &a)));
                });
            }
        }
    }

    fn listed_tick(&mut self) {
        while let Ok((name, r)) = self.listed_rx.try_recv() {
            match r {
                Ok(b) => {
                    rockslop::log::line("FETCH", &format!("{name} is for {}", b.join(", ")));
                    self.listed.insert(name, b);
                }
                // asked again with the next list
                Err(e) => {
                    rockslop::log::line("FETCH", &format!("{name}: which players it is for: {e}"));
                    self.listed_asked.remove(&name);
                }
            }
        }
    }

    /// The models the newest release's package for `b`'s target is for
    /// (None: not known).
    fn listed_for(&self, b: Board) -> Option<&[String]> {
        let Rels::Ready(l) = &self.rels else { return None };
        l.deciding(b.target()).and_then(|(_, a)| self.listed.get(&a.name)).map(Vec::as_slice)
    }

    /// Whether rockslop offers model `b` (quiz::offered), or any with
    /// --pre-release.
    pub(crate) fn offered(&self, b: Board) -> bool {
        let list = match &self.rels {
            Rels::Ready(l) => Some(l),
            _ => None,
        };
        self.opts.pre_release || rockslop::quiz::offered(b, list, self.listed_for(b))
    }

    /// The releases are still being asked for: what's ready isn't known yet.
    pub(crate) fn checking(&self) -> bool {
        !self.opts.pre_release && !self.manual && matches!(self.rels, Rels::Asking)
    }

    /// Whether model `b` is shown by name, built yet or not: a model that
    /// waits for its release (device::board) isn't until it's out.
    fn shown(&self, b: Board) -> bool {
        self.opts.pre_release || b.listed(self.listed_for(b)) || matches!(&self.rels, Rels::Ready(l) if l.test_build(b, Flavour::Standard).is_some())
    }

    /// The release to flash on this player unless told otherwise.
    fn best(&self) -> Option<(&Release, &Asset)> {
        let Rels::Ready(l) = &self.rels else { return None };
        let b = self.model();
        l.pick(self.target(), b, self.flavour(), b.and_then(|b| self.listed_for(b)))
    }

    /// The latest release for the chosen player, fetched as soon as it is
    /// chosen: it downloads while the player is being plugged in.
    fn auto_release(&mut self) {
        if self.manual || self.to_stock || self.pkg.is_some() || !matches!(self.screen, Screen::Link | Screen::Payload) {
            return;
        }
        let Rels::Ready(l) = &self.rels else { return };
        // picked on this computer before, and no release has it any more:
        // the box to untick would be gone too
        if self.flavour() == Flavour::Accessible && !l.accessible(self.target()) {
            let t = self.target();
            self.flavours.insert(t, Flavour::default());
        }
        if let Some((r, a)) = self.best() {
            let (r, a) = (r.clone(), a.clone());
            self.load_release(r, a);
        }
    }

    fn package_tick(&mut self) {
        let Some(rx) = &self.pkg_rx else { return };
        let kind = self.kind();
        let mut done = false;
        while let Ok(m) = rx.try_recv() {
            let Some(v) = self.pkg.as_mut() else { break };
            match m {
                PkgMsg::Fetched(n, of) => v.state = PkgState::Fetching(n, of),
                PkgMsg::Path(p) => v.path = p,
                PkgMsg::Progress(f, s) => v.state = PkgState::Checking(f, s),
                PkgMsg::Done(Ok(p)) => {
                    v.target = p.get("target").unwrap_or("?").to_uppercase();
                    v.boards = p.boards();
                    v.version = p.get("version").unwrap_or("").to_string();
                    v.flash = p.flash_bytes();
                    v.card = p.card_bytes();
                    v.files = p.files.len();
                    v.segs = p.flash.iter().map(|s| (s.offset, s.size)).collect();
                    // the picker shows for a build with a language slot
                    // (the TS17 has none)
                    let slot = p.lang_slot().filter(|_| kind != Kind::Ts17);
                    if let Some(Ok(_)) = slot {
                        v.langs = p.languages();
                        if !v.langs.iter().any(|l| l == langslot::ENGLISH) {
                            v.langs.push(langslot::ENGLISH.into());
                            v.langs.sort();
                        }
                    }
                    v.state = if p.get("target").and_then(Board::kind_of_target) != Some(kind) {
                        PkgState::Bad(tf("built for {0}, not {1}", &[&v.target, &kind.name()]))
                    } else if let Some(Err(e)) = slot {
                        PkgState::Bad(i18n::msg(&e))
                    } else {
                        PkgState::Ok
                    };
                    done = true;
                }
                PkgMsg::Done(Err(e)) if e.starts_with("demo:") => {
                    v.target = e[5..].to_uppercase();
                    v.boards = Board::of(kind).map(|b| b.id().to_string()).collect();
                    v.version = v.from.as_ref().map_or_else(|| format!("v4.0-{} (8d1c2f7)", kind.id()), |f| f.rel.tag.clone());
                    v.flash = 1_373_184;
                    let card = rockslop::device::sim::demo_card();
                    v.card = card.iter().map(|f| f.1).sum();
                    v.files = card.len();
                    v.segs = match kind {
                        Kind::Yp3 => vec![(0xE000, 0xC2000), (0xE0000, 0x64000)],
                        Kind::Ts17 => vec![(0x14000, 0x13A000)],
                        Kind::Yp4 => vec![(0x10000, 0x180000)],
                    };
                    // the demo's builds have a language slot, as a release's
                    if kind != Kind::Ts17 {
                        v.langs = i18n::LANGS.iter().map(|l| l.id.to_string()).collect();
                    }
                    v.state = PkgState::Ok;
                    done = true;
                }
                PkgMsg::Done(Err(e)) => {
                    v.state = PkgState::Bad(i18n::msg(&e));
                    done = true;
                }
            }
        }
        if done {
            self.pkg_rx = None;
            let ok = matches!(self.pkg.as_ref().map(|p| &p.state), Some(PkgState::Ok));
            self.flash = 0.3;
            self.flash_col = if ok { pal::ACID } else { pal::RED };
            self.kick = if ok { 0.3 } else { 0.8 };
            self.audio.sfx(if ok { Sfx::Drop } else { Sfx::Error });
        }
    }

    /// The simulator's stand-in package: it doesn't exist on disk, and
    /// `load_package` fakes its contents in demo mode.
    fn demo_package(&self) -> PathBuf {
        PathBuf::from(format!("rockbox-{}-demo.tar.xz", self.kind().id()))
    }

    /// Switch to the simulated player (nothing touches USB) or back.
    fn set_demo(&mut self, on: bool) {
        self.opts.demo = on;
        let backend: Box<dyn rockslop::device::Backend> = if on { Box::new(Sim::new(1.0, None)) } else { real_backend() };
        // the old hub's thread ends with its channel
        self.hub = Hub::start(backend);
        // a demo package is no use to a real player, nor the other way round,
        // and the releases are the simulator's or GitHub's
        self.drop_pkg();
        self.rels = Rels::Asking;
        self.rels_rx = None;
        self.ask_releases();
        rockslop::log::line("GUI", if on { "demo: a simulated player from here on" } else { "demo off: real players again" });
    }

    fn pick_file(&mut self) {
        if self.pick_rx.is_some() {
            return;
        }
        if self.opts.demo {
            self.picked(self.demo_package());
            return;
        }
        let dialog = if self.to_stock {
            rfd::FileDialog::new().set_title(tr("STOCK FIRMWARE")).add_filter(format!("{} (.bin)", tr("STOCK FIRMWARE")), &["bin"])
        } else {
            rfd::FileDialog::new()
                .set_title(tr("Rockbox package"))
                .add_filter(format!("{} (.tar.xz)", tr("Rockbox package")), &["xz", "txz"])
        };
        if cfg!(target_os = "macos") {
            // AppKit dialogs must run on the main thread
            if let Some(p) = dialog.pick_file() {
                self.picked(p);
            }
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(dialog.pick_file());
        });
        self.pick_rx = Some(rx);
    }

    /// A file picked or dropped on the payload panel: the package, or in
    /// RETURN TO STOCK the stock image.
    fn picked(&mut self, p: PathBuf) {
        if self.to_stock {
            self.give_stock();
            self.find_stock(Some(p));
        } else {
            self.manual = true;
            self.load_package(p);
        }
    }

    /// RETURN TO STOCK with nothing on this computer: look on Rockbox's
    /// card (`None`), or check a file the user picked. Known stock firmware
    /// is taken into the backups; anything else waits for FLASH ANYWAY.
    fn find_stock(&mut self, file: Option<PathBuf>) {
        let kind = self.kind();
        let doing = if file.is_some() { tr("checking the image") } else { tr("looking on the player's card") };
        self.stock_note = Some((Lvl::Info, doing.to_string()));
        self.unknown = None;
        let (tx, rx) = channel();
        if self.opts.demo {
            // the simulator flashes no image: a picked one is taken as is
            let path = PathBuf::from(format!("{}-3fa9c21e-20261106-231500-stock.bin", kind.id()));
            let b = Backup { path, kind, fingerprint: 0x3fa9_c21e, stamp: "20261106-231500".into(), stock: true };
            let _ = tx.send(Ok(if file.is_some() { Find::Found(b) } else { Find::Nothing }));
        } else {
            std::thread::spawn(move || {
                let r = match file {
                    Some(p) => backup::check_image(kind, &p).and_then(|c| match c.known {
                        Some(_) if c.stock => backup::import(kind, &p).map(Find::Found),
                        _ => Ok(Find::Unknown(Unsure { path: p, doubt: Doubt::of(&c), no_sum: !c.sure })),
                    }),
                    None => backup::from_card(kind).map(|b| b.map_or(Find::Nothing, Find::Found)),
                };
                let _ = tx.send(r);
            });
        }
        self.stock_rx = Some(rx);
    }

    fn stock_found(&mut self, r: Result<Find, String>) {
        match r {
            Ok(Find::Found(b)) => {
                let name = b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.say(Lvl::Ok, tf("stock firmware: {0}", &[&name]));
                self.found_stock(b);
                self.stock_note = None;
                self.audio.sfx(Sfx::Drop);
                if self.screen == Screen::Payload && self.to_stock && self.stock_word.is_some() {
                    self.start_restore();
                }
            }
            Ok(Find::Unknown(u)) => {
                self.stock_note = None;
                self.unknown = Some(u);
                self.audio.sfx(Sfx::Error);
                self.kick = 0.5;
            }
            Ok(Find::Nothing) => self.stock_note = Some((Lvl::Warn, tr("no stock firmware on the player's card").to_string())),
            Err(e) => {
                let e = i18n::msg(&e);
                self.say(Lvl::Err, e.clone());
                self.stock_note = Some((Lvl::Err, e));
                // loud only for a file just picked: the link's look at the card is in the background
                if self.screen == Screen::Payload {
                    self.audio.sfx(Sfx::Error);
                    self.kick = 0.8;
                }
            }
        }
    }

    /// RETURN TO STOCK: at once with an image in hand, else ask for one.
    fn return_to_stock(&mut self) {
        self.want_stock();
        self.unknown = None;
        if self.stock.is_some() {
            self.start_restore();
        }
    }

    fn reset_job(&mut self, restoring: bool) {
        self.job = Job { restoring, started: self.time, ..Default::default() };
    }

    /// FLASH: the first time on this computer (and every time in the
    /// demo) the waiver comes first.
    fn flash_pressed(&mut self) {
        let Some(cmd) = self.flash_cmd(false) else { return };
        let sure = self.word(&cmd);
        self.flash_agreed(false, sure);
    }

    /// `sure`: the user's word for the flash (`any_board`: FLASH ANYWAY).
    fn flash_agreed(&mut self, any_board: bool, sure: Sure) {
        if self.opts.demo || !(self.waived || consent::signed()) {
            // --auto signs it only for the simulated player: never for real
            self.waiver = Some(Waiver::open(self.time, self.player_name(), self.opts.demo, self.auto()));
            self.kick = self.kick.max(0.6);
            self.flash = 0.35;
            self.flash_col = pal::RED;
            self.waiver_for = Some((any_board, sure));
        } else {
            self.start_flash(any_board, sure);
        }
    }

    fn waiver_did(&mut self, e: waiver::Out) {
        match e {
            waiver::Out::Signed => {
                // one signed in the demo is no consent for a real player
                if self.opts.demo {
                    self.say(Lvl::Info, tr("waiver signed (demo: not saved)"));
                    return;
                }
                self.waived = true;
                rockslop::log::line("WAIVER", &format!("signed (version {})", consent::VERSION));
                match consent::sign("rockslop") {
                    Ok(()) => self.say(Lvl::Ok, tr("waiver signed: rockslop won't ask again on this computer")),
                    Err(e) => self.say(Lvl::Warn, tf("could not save the waiver: {0}", &[&e])),
                }
            }
            waiver::Out::Landed => {
                self.audio.sfx(Sfx::Confirm);
                self.kick = 1.3;
                self.flash = 0.8;
                self.flash_col = pal::RED;
                self.world.speed = 40.0;
                self.actors[self.sel].shake = 1.0;
            }
            waiver::Out::Done => {
                if let Some((any_board, sure)) = self.waiver_for.take() {
                    self.start_flash(any_board, sure);
                }
            }
            waiver::Out::Flare => {
                self.kick = 1.1;
                self.flash = 0.7;
                self.flash_col = pal::WHITE;
                self.world.speed = 48.0;
            }
            waiver::Out::Cancelled => self.waiver_for = None,
        }
    }

    fn start_flash(&mut self, any_board: bool, sure: Sure) {
        match self.flash_cmd(any_board) {
            Some(cmd) => self.write(cmd, sure),
            None => self.ask_again(None),
        }
    }

    /// SYNC THE CARD.
    fn start_sync(&mut self) {
        let Some(cmd) = self.sync_cmd() else { return };
        let sure = self.word(&cmd);
        self.write(cmd, sure);
    }

    fn start_restore(&mut self) {
        let Some(b) = self.stock.clone() else { return };
        let cmd = self.restore_cmd(b.path);
        match self.stock_word.take() {
            Some(sure) => self.write(cmd, sure),
            None => self.ask_again(Some(&cmd)),
        }
    }

    /// FLASH ANYWAY, for the image on the screen that isn't stock rockslop
    /// knows.
    fn restore_anyway(&mut self, image: PathBuf) {
        let unsummed = self.unsure().is_some_and(|u| u.no_sum && u.path == image);
        let cmd = self.restore_as(image, unsummed);
        let sure = self.word(&cmd);
        self.write(cmd, sure);
    }

    fn open_reader(&mut self) {
        if self.reader.is_none() {
            self.reader = Some((self.time, None));
            self.credits_due = false;
            self.hub.send(Cmd::FindCard);
        }
    }

    /// The card-reader dialog: cancel (None), not this card, or copy.
    fn reader_answer(&mut self, copy: Option<bool>) {
        match copy {
            // the wait ends with E512, which closes the dialog
            None if self.reader.as_ref().is_some_and(|r| r.1.is_none()) => self.hub.cancel(),
            None => self.reader = None,
            Some(false) => {
                self.reader = Some((self.time, None));
                self.hub.send(Cmd::FindCard);
            }
            Some(true) => {
                let Some((_, Some((o, _)))) = self.reader.take() else { return };
                let Some(cmd) = self.sync_to_cmd(&o) else { return };
                let sure = self.word(&cmd);
                self.write(cmd, sure);
            }
        }
    }

    // ------------------------------------------------------------ draw

    pub fn draw(&mut self) {
        let t = self.time;
        let size = self.g.size();
        // camera: slow sway plus mouse parallax
        let m = (self.ui.mouse / size.max(vec2(1.0, 1.0)) - 0.5).clamp(Vec2::splat(-0.5), Vec2::splat(0.5));
        let boot = if self.screen == Screen::Boot { 1.0 - ease_in_out_cubic(window(self.screen_t, 0.6, 2.0)) } else { 0.0 };
        self.g.cam.position = vec3((t * 0.13).sin() * 0.6 + m.x * 1.4, 1.5 + (t * 0.11).cos() * 0.3 - m.y * 0.8, 25.0 + boot * 8.0);
        self.g.cam.target = vec3(m.x * 0.4, 0.3, 0.0);
        self.draw_lcd();
        self.g.begin(t, self.tint);
        self.world.draw(&self.g, t);
        let order: Vec<usize> = (0..3).filter(|&i| i != self.sel).chain([self.sel]).collect();
        for i in order {
            self.draw_actor(i);
        }
        if self.screen == Screen::Quiz {
            self.draw_picks();
        }
        if self.rockbox_lit() {
            self.lcd_rays();
        }
        self.g.set_2d();
        self.hud();
        // post
        let fail = if self.screen == Screen::Fail { 0.06 + 0.1 * (1.0 - window(self.screen_t, 0.0, 1.5)) } else { 0.0 };
        let held = self.waiver.as_ref().map(|w| w.tension(self.time)).unwrap_or(0.0);
        self.post.glitch = 0.012 + self.kick * 0.9 + fail + held * held * 0.1;
        self.post.aberration = 0.85 + self.kick * 2.5 + self.beat * 0.7 + held * 2.5;
        self.post.flash = self.flash * 0.55;
        self.post.flash_color = self.flash_col;
        self.post.fade = if self.screen == Screen::Boot {
            1.0 - ease_out_cubic(window(self.screen_t, 0.0, 0.5)) * 0.0 - window(self.screen_t, 0.0, 0.45)
        } else {
            0.0
        };
        self.post.fade = self.post.fade.max(0.0);
        self.post.bloom =
            1.0 + self.beat * 0.14 + if self.screen == Screen::Complete { 0.25 * (1.0 - window(self.screen_t, 0.0, 2.0)) } else { 0.0 };
        self.g.finish(t, &self.post);
    }

    fn draw_actor(&mut self, i: usize) {
        let t = self.time;
        let a = &self.actors[i];
        if a.reveal.x < 0.004 {
            return;
        }
        let chosen = i == self.sel && !matches!(self.screen, Screen::Select | Screen::Boot);
        let fail = self.screen == Screen::Fail && chosen;
        let (top, bottom) = wires(a.p.kind);
        let red = if fail { 0.75 } else { 0.0 };
        let dims = a.p.dims;
        let fill_level = if chosen && self.screen == Screen::Execute {
            -dims.y / 2.0 - 0.15 + self.job.shown * (dims.y + 0.3)
        } else if chosen && self.screen == Screen::Complete {
            dims.y
        } else {
            -100.0
        };
        let look = Look {
            top: pal::mix(top, pal::RED, red),
            bottom: pal::mix(bottom, pal::RED, red),
            accent: if fail { pal::AMBER } else { pal::MAGENTA },
            fill: (if fail { pal::RED } else { pal::ACID }, fill_level),
            pulse: if self.hover == Some(i) { 0.6 } else { 0.0 },
            highlight: self.highlights(i),
        };
        let g = &self.g;
        let mut batch = std::mem::take(&mut self.batch);
        let lcd = |mtx: &Mat4| {
            let lcd_power = self.lcd_power();
            if lcd_power > 0.01 {
                gl_use_material(&g.lcd);
                g.lcd.set_uniform("LcdRes", vec2(128.0, 160.0));
                // seen through the back of the shell, it's dim (and mirrored)
                let behind = clamp01(-self.lcd_facing(i, mtx).2 * 3.0);
                g.lcd.set_uniform("Power", if i == self.sel { lcd_power * (1.0 - 0.8 * behind) } else { 0.15 });
                if i == self.sel {
                    draw_mesh(&self.lcd_mesh(i, &self.lcd.texture));
                }
            }
        };
        let extras = |b: &mut LineBatch| {
            if chosen || self.screen == Screen::Link {
                self.extras(i, b);
            }
        };
        draw_model(g, &mut batch, a, t, look, lcd, extras);
        self.batch = batch;
    }

    /// Cable and SD card, in the player's local space.
    fn extras(&self, i: usize, b: &mut LineBatch) {
        if i != self.sel || matches!(self.screen, Screen::Select | Screen::Boot) {
            return;
        }
        let a = &self.actors[i];
        let t = self.time;
        if let Some(usb) = a.p.anchor(Feature::Usb) {
            let k = self.plug.x;
            if k > 0.01 {
                // the tip slides in along the port's axis, from below
                let d = (1.0 - k) * 9.0 - 0.55;
                let base = usb.pos + usb.normal * d;
                let pts_xf = |p: Vec3| base + p;
                let mut tmp = LineBatch::new();
                let flow = if self.screen == Screen::Execute && self.job.ended.is_none() {
                    1.0
                } else if self.seen().is_some() {
                    0.5
                } else {
                    0.0
                };
                let fade = clamp01(k * 3.0);
                self.cable.emit(&mut tmp, pal::scale(pal::ICE, 0.8 * fade), pal::MAGENTA, flow, 1.4, t);
                for v in &mut tmp.verts {
                    let p = pts_xf(vec3(v.position.x, v.position.y, v.position.z));
                    v.position = p;
                    let o = pts_xf(vec3(v.normal.x, v.normal.y, v.normal.z));
                    v.normal = vec4(o.x, o.y, o.z, v.normal.w);
                }
                b.append(&tmp);
                // plug-in spark
                if self.usb_hot > 0.02 {
                    for r in 0..3 {
                        let rr = 0.4 + (1.0 - self.usb_hot) * (1.5 + r as f32 * 0.8);
                        let ring = crate::gfx::model::ring_facing(usb.pos - usb.normal * 0.0, Vec3::Y, rr, 32);
                        b.poly(&ring, pal::scale(pal::MAGENTA, self.usb_hot * 1.8 / (r + 1) as f32), 1.6, true);
                    }
                }
            }
        }
        if let Some(slot) = a.p.anchor(Feature::Sd) {
            let k = ease_out_back(self.sd.x.clamp(0.0, 1.2));
            if self.sd.x > 0.01 || matches!(self.screen, Screen::Payload) {
                let out = (1.0 - k) * 3.2;
                let fade = clamp01(1.0 - (out - 2.6).max(0.0) * 2.0);
                let inward = -slot.normal;
                let c = pal::scale(if self.job.need_card { pal::AMBER } else { pal::ACID }, 0.95 * fade);
                // a microSD, 15 x 11 mm: u runs from the grip end (0) to the
                // contact end (1.5), which is the narrow part and goes in first
                let outline: [(f32, f32); 6] = [(0.0, -0.52), (1.5, -0.52), (1.5, 0.4), (1.0, 0.4), (0.88, 0.52), (0.0, 0.52)];
                // its width runs along the slot (up a side, across the top),
                // its thickness through the player
                let across = Vec3::Z.cross(slot.normal);
                let across = if across.length() < 0.5 { Vec3::Y } else { across.normalize() };
                let thick = across.cross(inward);
                let pt = |u: f32, v: f32, z: f32| slot.pos + inward * (u - 0.14 - out) + across * v + thick * z;
                for z in [-0.04, 0.04] {
                    let pts: Vec<Vec3> = outline.iter().map(|&(u, v)| pt(u, v, z)).collect();
                    b.poly(&pts, c, 1.3, true);
                }
                for &(u, v) in &outline {
                    b.seg(pt(u, v, -0.04), pt(u, v, 0.04), pal::scale(c, 0.7), 1.0);
                }
                for kk in 0..8 {
                    let v = -0.43 + kk as f32 * 0.105;
                    b.seg(pt(1.14, v, 0.045), pt(1.42, v, 0.045), pal::scale(c, 0.6), 1.0);
                }
                // grip ridge at the end that stays out
                b.seg(pt(0.1, -0.5, 0.045), pt(0.1, 0.5, 0.045), pal::scale(c, 0.5), 1.0);
            }
        }
    }

    fn highlights(&self, i: usize) -> Vec<(Feature, f32)> {
        if i != self.sel || self.screen == Screen::Select {
            return Vec::new();
        }
        match self.screen {
            Screen::Link => {
                let (steps, active, _) = self.link_plan();
                let s = &steps[active];
                s.feat.into_iter().chain(s.also).map(|f| (f, 1.0)).collect()
            }
            Screen::Payload => vec![(Feature::Sd, 0.8)],
            Screen::Execute if self.job.need_card => vec![(Feature::Sd, 1.0), (Feature::Reset, 1.0)],
            Screen::Execute if self.job.phase == Some(Phase::Sync) && self.job.sync.started.is_some() => {
                vec![(Feature::Sd, 0.25 + 0.75 * (-(self.time - self.job.sync.last) * 6.0).exp())]
            }
            _ => Vec::new(),
        }
    }

    fn lcd_power(&self) -> f32 {
        let base = match self.screen {
            Screen::Execute => 0.9,
            Screen::Complete | Screen::Credits => 1.0,
            Screen::Fail => 0.7,
            Screen::Link | Screen::Payload => 0.35,
            _ => 0.18,
        };
        base
    }

    /// The player's screen: a quad in its local space, showing `tex`.
    fn lcd_mesh(&self, i: usize, tex: &Texture2D) -> Mesh {
        let p = &self.actors[i].p;
        let c = p.lcd_center + vec3(0.0, 0.0, 0.003);
        let h = p.lcd_size / 2.0;
        let v = |x: f32, y: f32, u: f32, w: f32| Vertex::new(c.x + x, c.y + y, c.z, u, w, WHITE);
        Mesh {
            vertices: vec![v(-h.x, -h.y, 0.0, 0.0), v(h.x, -h.y, 1.0, 0.0), v(h.x, h.y, 1.0, 1.0), v(-h.x, h.y, 0.0, 1.0)],
            indices: vec![0, 1, 2, 0, 2, 3],
            texture: Some(tex.clone()),
        }
    }

    /// Player `i`'s screen in world space: its centre, its normal, and how
    /// squarely it faces the camera (1 head on, 0 edge on, -1 away).
    fn lcd_facing(&self, i: usize, mtx: &Mat4) -> (Vec3, Vec3, f32) {
        let p = &self.actors[i].p;
        let c = mtx.transform_point3(p.lcd_center);
        let n = mtx.transform_vector3(Vec3::Z).normalize_or_zero();
        (c, n, n.dot((self.g.cam.position - c).normalize_or_zero()))
    }

    /// Rockbox is running on the chosen player (booting, its USB screen,
    /// then its menu): light comes through the player's screen.
    fn rockbox_lit(&self) -> bool {
        !self.job.restoring
            && match self.screen {
                Screen::Complete | Screen::Credits => true,
                Screen::Execute => matches!(self.job.phase, Some(Phase::Reboot | Phase::Sync | Phase::Eject | Phase::Done)),
                _ => false,
            }
    }

    /// The neon sign of Rockbox's name on the player's screen, 0..1: dark
    /// while the firmware is written, sputtering on as Rockbox boots.
    fn sign_lit(&self) -> f32 {
        let lit = self.job.booted.map(|b| neon(self.time - b, self.time));
        match self.screen {
            Screen::Execute => lit.unwrap_or(0.0),
            Screen::Complete | Screen::Credits => lit.unwrap_or(1.0),
            _ => 0.0,
        }
    }

    /// God rays: a light inside the player shines out through what is on
    /// its screen. The light sits behind the glass, so the shafts swing as
    /// the player turns, and die as it turns away.
    fn lcd_rays(&self) {
        let i = self.sel;
        let a = &self.actors[i];
        if a.reveal.x < 0.98 {
            return;
        }
        let t = self.time;
        let mtx = a.matrix(t);
        let (c, n, facing) = self.lcd_facing(i, &mtx);
        // a surge as the sign lights
        let since = self.job.booted.map(|b| t - b - 0.7).unwrap_or(-1.0);
        let surge = if since > 0.0 { 1.0 + 1.5 * (-since * 1.2).exp() } else { 1.0 };
        let k = clamp01(facing * 1.8) * surge;
        let Some(from) = self.g.project(c - n * a.p.lcd_size.y * 0.9) else { return };
        let up = mtx.transform_vector3(Vec3::Y) * a.p.lcd_size.y * 0.5;
        let inner = match (self.g.project(c), self.g.project(c + up)) {
            (Some(p), Some(q)) => p.distance(q),
            _ => 0.0,
        };
        let b = self.beat;
        let tint = pal::mix(pal::mix(pal::CYAN, pal::MAGENTA, 0.5 + 0.5 * (t * 0.4).sin()), pal::WHITE, b * 0.4);
        let mesh = self.lcd_mesh(i, &self.lcd_light.texture);
        self.g.god_rays(
            || {
                let gl = unsafe { get_internal_gl() };
                gl.quad_gl.push_model_matrix(mtx);
                draw_mesh(&mesh);
                gl.quad_gl.pop_model_matrix();
            },
            from,
            inner,
            k * (1.4 + 2.0 * b),
            0.8 + 0.12 * b,
            t,
            tint,
        );
    }

    /// Rockbox's name as a neon sign on the player's screen: `w` px wide,
    /// centred, baseline at `y`. Unlit (`lit` 0) its tubes show dark; lit,
    /// they glow and the letters fill with light. As `light`, the light
    /// behind the glass: solid letters, so it pours out of them. A band of
    /// light sweeps across it now and then (and so do the rays).
    fn lcd_logo(&self, y: f32, w: f32, light: bool, lit: f32) {
        if light && lit < 0.01 {
            return;
        }
        let t = self.time;
        let word = "ROCKbox";
        let (_, unit) = text::outline(&self.g, word, 1.0, 0.0);
        let size = w / unit.max(0.01);
        let band = ((t * 0.3) % 1.0) * 260.0 - 60.0;
        let mut x = 64.0 - w / 2.0;
        for (k, ch) in word.char_indices() {
            let ch = &word[k..k + ch.len_utf8()];
            let c = if k < 4 { pal::ICE } else { pal::MAGENTA };
            let (paths, adv) = text::outline(&self.g, ch, size, 0.0);
            let hot = (-(x + adv * 0.5 - band).powi(2) / 300.0).exp() * lit;
            if lit > 0.01 {
                let fill = if light { pal::scale(pal::mix(c, WHITE, 0.3 + 0.7 * hot), lit) } else { pal::alpha(c, (0.14 + 0.3 * hot) * lit) };
                text::draw(&self.g, Face::Display, ch, vec2(x, y), size, fill, Align::Left);
            }
            let on = pal::mix(c, WHITE, 0.25 + 0.75 * hot);
            let edge = if light { pal::scale(on, lit) } else { pal::mix(pal::scale(c, 0.5), on, lit) };
            for path in &paths {
                for j in 0..path.len() {
                    let (p, q) = (path[j], path[(j + 1) % path.len()]);
                    draw_line(x + p.x, y + p.y, x + q.x, y + q.y, if light { 1.8 } else { 1.0 }, edge);
                }
            }
            x += adv;
        }
    }

    /// Render the player's 128x160 screen for this moment, and the light
    /// that shines through it.
    fn draw_lcd(&self) {
        self.lcd_screen(&self.lcd, false);
        if self.rockbox_lit() {
            self.lcd_screen(&self.lcd_light, true);
        }
    }

    /// The player's screen into `rt`; `light`: the light behind it instead
    /// (the same, but Rockbox's name is solid, so it pours out of the
    /// letters).
    fn lcd_screen(&self, rt: &RenderTarget, light: bool) {
        let t = self.time;
        set_camera(&Camera2D {
            zoom: vec2(2.0 / 128.0, -2.0 / 160.0),
            target: vec2(64.0, 80.0),
            render_target: Some(rt.clone()),
            ..Default::default()
        });
        clear_background(BLACK);
        let font = &self.g.lcd_font;
        let txt = |s: &str, x: f32, y: f32, size: u16, c: Color| {
            draw_text_ex(s, x, y, TextParams { font: Some(font), font_size: size, font_scale: 1.0, color: c, ..Default::default() });
        };
        let phase = self.job.phase;
        let execute = self.screen == Screen::Execute;
        let usb = execute && !self.job.restoring && matches!(phase, Some(Phase::Sync | Phase::Eject | Phase::Done));
        let booting = execute && phase == Some(Phase::Reboot);
        if self.screen == Screen::Fail {
            for y in (0..160).step_by(3) {
                let k = ((y as f32 * 12.9898 + (t * 30.0).floor() * 78.233).sin() * 43758.5).fract().abs();
                draw_rectangle(0.0, y as f32, 128.0, 2.0, Color::new(0.4 * k, 0.0, 0.05, 1.0));
            }
            txt("ERR", 40.0, 86.0, 22, pal::RED);
            return;
        }
        // Rockbox's name across the top, from the start of a flash: an
        // unlit neon sign until the new firmware boots, then it sputters on
        let sign = !self.job.restoring && matches!(self.screen, Screen::Execute | Screen::Complete | Screen::Credits);
        let lit = self.sign_lit();
        if sign {
            self.lcd_logo(26.0, 112.0, light, lit);
            if !light || lit > 0.01 {
                draw_line(8.0, 34.0, 120.0, 34.0, 1.0, pal::scale(pal::CYAN, if light { 0.45 * lit } else { 0.15 + 0.3 * lit }));
            }
        }
        let top = if sign { 40.0 } else { 0.0 };
        let menu = self.screen == Screen::Complete && !self.job.restoring;
        if booting {
            // the boot splash's progress bar
            let k = clamp01((t - self.job.phase_t) / 2.0);
            draw_rectangle_lines(23.0, 97.0, 82.0, 5.0, 1.0, pal::scale(pal::CYAN, 0.6));
            draw_rectangle(24.0, 98.0, 80.0 * k, 3.0, pal::ACID);
        } else if self.screen == Screen::Credits {
            // Rockbox's credits plugin: the names scroll up under the sign
            let names = self.roll.names();
            // name i enters at the bottom and climbs to the rule
            let off = self.screen_t * 18.0;
            let first = ((off - 124.0) / 13.0).floor().max(0.0) as usize;
            for k in 0..13 {
                let i = first + k;
                let y = 160.0 + i as f32 * 13.0 - off;
                if !(40.0..175.0).contains(&y) {
                    continue;
                }
                let name = names[i % names.len()];
                let w = text::measure(&self.g, Face::Mono, name, 10.0).x;
                let c = pal::mix(pal::ICE, pal::ACID, ((i * 37) % 11) as f32 / 11.0);
                text::draw(&self.g, Face::Mono, name, vec2((64.0 - w / 2.0).max(2.0), y), 10.0, pal::alpha(c, clamp01((y - 40.0) / 24.0)), Align::Left);
            }
        } else if menu {
            // Rockbox's main menu under the sign (a liberty: the real one
            // has a status bar there), the cursor walking down it
            let items = ["Files", "Database", "Now Playing", "Settings", "Playlists", "Plugins", "System"];
            let sel = ((t * 0.8) as usize) % items.len();
            for (k, s) in items.iter().enumerate() {
                let y = 39.0 + k as f32 * 17.0;
                if k == sel {
                    draw_rectangle_lines(4.0, y, 120.0, 15.0, 1.0, pal::ACID);
                    draw_triangle(vec2(8.0, y + 4.0), vec2(12.0, y + 7.5), vec2(8.0, y + 11.0), pal::ACID);
                    txt(s, 16.0, y + 11.0, 11, WHITE);
                } else {
                    txt(s, 16.0, y + 11.0, 11, pal::scale(pal::ICE, 0.75));
                }
            }
        } else if usb {
            // Rockbox's USB screen while the card syncs, under the sign
            let c = pal::ICE;
            let cx = 64.0;
            let y = |v: f32| v + 18.0;
            draw_line(cx, y(50.0), cx, y(110.0), 3.0, c);
            draw_triangle(vec2(cx, y(42.0)), vec2(cx - 7.0, y(54.0)), vec2(cx + 7.0, y(54.0)), c);
            draw_line(cx, y(92.0), cx - 18.0, y(78.0), 3.0, c);
            draw_line(cx - 18.0, y(78.0), cx - 18.0, y(66.0), 3.0, c);
            draw_circle(cx - 18.0, y(63.0), 4.0, c);
            draw_line(cx, y(100.0), cx + 18.0, y(86.0), 3.0, c);
            draw_rectangle(cx + 14.0, y(70.0), 9.0, 9.0, c);
            draw_line(cx + 18.0, y(86.0), cx + 18.0, y(79.0), 3.0, c);
            draw_circle(cx, y(112.0), 6.0, c);
            if self.job.need_card {
                txt("NO CARD", 36.0, 153.0, 12, pal::AMBER);
            }
        } else if self.screen == Screen::Complete {
            // stock's menu, after a return to stock
            draw_rectangle(0.0, 0.0, 128.0, 12.0, Color::new(0.12, 0.14, 0.2, 1.0));
            draw_rectangle_lines(104.0, 3.0, 18.0, 7.0, 1.0, WHITE);
            draw_rectangle(105.0, 4.0, 14.0, 5.0, pal::ACID);
            let items = ["Music", "Video", "Photo", "Record", "Radio", "Settings"];
            let sel = ((t * 0.8) as usize) % items.len();
            for (k, s) in items.iter().enumerate() {
                let y = 18.0 + k as f32 * 16.0;
                if k == sel {
                    draw_rectangle(0.0, y, 128.0, 15.0, Color::new(0.1, 0.45, 0.9, 1.0));
                }
                txt(s, 8.0, y + 11.0, 11, WHITE);
            }
        } else if execute {
            // ROM mode, hacker cut: hex rain (under the sign)
            for col in 0..9 {
                let x = 3.0 + col as f32 * 14.0;
                let speed = 30.0 + (col * 37 % 23) as f32;
                for row in 0..12 {
                    let y = ((t * speed + row as f32 * 15.0 + col as f32 * 41.0) % 175.0) - 10.0;
                    if y < top + 4.0 {
                        continue;
                    }
                    let h = ((col * 131 + row * 71 + (t * 6.0) as usize) % 256) as u8;
                    let k = row as f32 / 12.0 * clamp01((y - top - 4.0) / 14.0);
                    txt(&format!("{h:02X}"), x, y, 10, pal::alpha(pal::mix(pal::MAGENTA, pal::CYAN, k), 0.4 + 0.6 * k));
                }
            }
            let p = self.job.shown;
            draw_rectangle(8.0, 146.0, 112.0, 6.0, BLACK);
            draw_rectangle_lines(8.0, 146.0, 112.0, 6.0, 1.0, WHITE);
            draw_rectangle(9.0, 147.0, 110.0 * p, 4.0, pal::ACID);
        } else {
            // idle: faint static
            for k in 0..60 {
                let h = ((k as f32 * 12.9898 + (t * 20.0).floor()).sin() * 43758.5).fract().abs();
                let y = (h * 160.0).floor();
                draw_rectangle(0.0, y, 128.0, 1.0, Color::new(0.1, 0.12, 0.2, 0.5));
            }
        }
    }

    // ------------------------------------------------------------ HUD

    fn hud(&mut self) {
        self.ui.begin_hud();
        let s = self.screen;
        // under the picker, nothing sees the pointer
        let input = (self.ui.mouse, self.ui.pressed, self.ui.released);
        if self.picker.is_some() || self.waiver.is_some() || self.reader.is_some() || self.sure.is_some() || self.newer_pop.is_some() {
            self.ui.hide_pointer();
        }
        if s != Screen::Boot {
            self.chrome();
        }
        match s {
            Screen::Boot => self.hud_boot(),
            Screen::Select => self.hud_select(),
            Screen::Link => self.hud_link(),
            Screen::Payload => self.hud_payload(),
            Screen::Execute => self.hud_execute(),
            Screen::Complete => self.hud_complete(),
            Screen::Credits => self.hud_credits(),
            Screen::Fail => self.hud_fail(),
            Screen::Quiz => self.hud_quiz(),
            Screen::Unknown => self.hud_unknown(),
        }
        // top left, under the logo and the website, clear of the log and
        // the panels; Clippy bottom left, over the BACK button. The select
        // screen's list is there: they go beside it
        let sz = self.g.size();
        let (corner, feet) = match s {
            Screen::Select => {
                let (list, _) = select_layout(sz);
                (vec2(list.x + list.w + 24.0, 128.0), vec2(list.x + list.w + 70.0, sz.y - 118.0))
            }
            _ => (vec2(30.0, 138.0), vec2(92.0, sz.y - 118.0)),
        };
        if s != Screen::Boot {
            self.np.draw(&mut self.ui, &self.g, corner, self.beat);
        }
        self.clippy.draw(&mut self.ui, &self.g, feet, self.time);
        (self.ui.mouse, self.ui.pressed, self.ui.released) = input;
        if let Some(w) = &mut self.waiver {
            for e in w.draw(&mut self.ui, &self.g) {
                self.waiver_did(e);
            }
        }
        if self.waiver.as_ref().is_some_and(|w| w.gone(self.time)) {
            self.waiver = None;
        }
        if self.reader.is_some() {
            self.reader_ask();
        }
        if self.sure.is_some() {
            self.sure_ask();
        }
        if self.newer_pop.is_some() {
            self.newer_ask();
        }
        if let Some(p) = &mut self.picker {
            p.draw(&mut self.ui, &self.g);
        }
        for s in self.ui.sfx.drain(..) {
            self.audio.sfx(s);
        }
    }

    /// A newer rockslop: hard to miss, once; NOT NOW leaves the glowing
    /// link top right.
    fn newer_ask(&mut self) {
        let (Some(t0), Some(n)) = (self.newer_pop, self.newer.clone()) else { return };
        let (sz, t, st) = (self.g.size(), self.time, self.time - t0);
        let a = window(st, 0.0, 0.35);
        draw_rectangle(0.0, 0.0, sz.x, sz.y, Color::new(0.0, 0.02, 0.01, 0.75 * a));
        let w = sz.x.min(600.0);
        let tw = w - 52.0;
        let q = tf(
            "This is build {0}. Build {1} is out: newer builds know more players and fix bugs. Get it before you flash.",
            &[&rockslop::VERSION, &n.tag],
        );
        let lines = ui::wrap(&self.g, Face::Mono, &q, 13.0, tw);
        let h = 196.0 + lines.len().min(5) as f32 * 18.0;
        let p = Rect::new((sz.x - w).max(0.0) / 2.0, sz.y / 2.0 - h / 2.0, w, h);
        ui::panel(p, pal::ACID, a);
        ui::header(&self.g, vec2(p.x + 26.0, p.y + 34.0), tw, tr("UPDATE AVAILABLE"), pal::ACID, a, t);
        text::glitch_title(&self.g, tr("A NEWER ROCKSLOP IS OUT"), vec2(p.x + 26.0, p.y + 74.0), 22.0, pal::ACID, Align::Left, 0.1, t, 4.0, tw);
        for (k, l) in lines.iter().take(5).enumerate() {
            text::draw(&self.g, Face::Mono, l, vec2(p.x + 26.0, p.y + 104.0 + k as f32 * 18.0), 13.0, pal::alpha(pal::ICE, a), Align::Left);
        }
        let by = p.y + p.h - 66.0;
        let ba = window(st, 0.4, 0.4);
        let lw = (tw * 0.34).max(ui::button_width(&self.g, tr("NOT NOW"), 40.0)).min(tw * 0.45);
        if ui::button(&mut self.ui, &self.g, Rect::new(p.x + 26.0, by + 4.0, lw, 36.0), tr("NOT NOW"), Tone::Secondary, ba, true) {
            self.newer_pop = None;
        } else if ui::button(&mut self.ui, &self.g, Rect::new(p.x + 40.0 + lw, by, tw - lw - 14.0, 44.0), &format!("{} \u{2197}", tr("GET IT")), Tone::Primary, ba, true) {
            credits::open_url(&n.url);
            self.newer_pop = None;
        }
    }

    /// The battery question: charged, or not yet.
    fn ask_sure(&mut self) {
        let Some(cmd) = self.flash_cmd(true) else { return };
        self.sure = Some((self.time, self.word(&cmd)));
        self.kick = self.kick.max(0.8);
        self.flash = 0.45;
        self.flash_col = pal::RED;
        self.audio.sfx(Sfx::Error);
    }

    /// The second confirmation for FLASH ANYWAY: the warning again, with
    /// the way out first.
    fn sure_ask(&mut self) {
        let Some(t0) = self.sure.as_ref().map(|s| s.0) else { return };
        let (sz, t, st) = (self.g.size(), self.time, self.time - t0);
        let a = window(st, 0.0, 0.35);
        draw_rectangle(0.0, 0.0, sz.x, sz.y, Color::new(0.03, 0.0, 0.01, 0.75 * a));
        let w = sz.x.min(620.0);
        let tw = w - 52.0;
        let q = tr("It probably won't work: Rockbox may not even start on a player rockslop doesn't know. The backup is taken first, and download mode should still bring it back. TRIAGE IT instead, and its own Rockbox can be made.");
        let mut lines = ui::wrap(&self.g, Face::Mono, q, 13.0, tw);
        lines.truncate(6);
        let risk = if self.kind() == Kind::Yp4 { ui::wrap(&self.g, Face::Mono, tr(rockslop::device::SCREEN_RISK), 13.0, tw) } else { Vec::new() };
        let safe = lines.len();
        lines.splice(0..0, risk);
        let risky = lines.len() - safe;
        let h = 196.0 + lines.len() as f32 * 18.0;
        let p = Rect::new((sz.x - w).max(0.0) / 2.0, sz.y / 2.0 - h / 2.0, w, h);
        ui::panel(p, pal::RED, a);
        ui::hazard(Rect::new(p.x + 18.0, p.y + 12.0, p.w - 36.0, 6.0), t * 20.0, a * 0.9);
        ui::header(&self.g, vec2(p.x + 26.0, p.y + 40.0), tw, tr("FLASH ANYWAY?"), pal::RED, a, t);
        text::glitch_title(&self.g, tr("THIS IS A BAD IDEA"), vec2(p.x + 26.0, p.y + 76.0), 22.0, pal::RED, Align::Left, 0.12, t, 4.0, tw);
        for (k, l) in lines.iter().enumerate() {
            let c = if k < risky { pal::RED } else { pal::ICE };
            text::draw(&self.g, Face::Mono, l, vec2(p.x + 26.0, p.y + 104.0 + k as f32 * 18.0), 13.0, pal::alpha(c, a), Align::Left);
        }
        let (bw, by) = ((tw - 14.0) / 2.0, p.y + p.h - 66.0);
        let ba = window(st, 0.4, 0.4);
        if ui::button(&mut self.ui, &self.g, Rect::new(p.x + 26.0, by, bw, 44.0), tr("CANCEL"), Tone::Secondary, ba, true) {
            self.sure = None;
        } else if ui::button(&mut self.ui, &self.g, Rect::new(p.x + 40.0 + bw, by, bw, 44.0), tr("YES, FLASH IT"), Tone::Primary, ba, true) {
            self.sure_yes();
        }
    }

    /// YES, FLASH IT.
    fn sure_yes(&mut self) {
        let Some((_, sure)) = self.sure.take() else { return };
        // the payload screen's flash signs the waiver first; the fail
        // screen's was signed
        if self.screen == Screen::Fail {
            self.start_flash(true, sure);
        } else {
            self.flash_agreed(true, sure);
        }
    }

    /// The card-reader dialog: waiting for the card, then the card that
    /// turned up, to confirm.
    fn reader_ask(&mut self) {
        let Some((t0, offer)) = self.reader.clone() else { return };
        let (sz, t, st) = (self.g.size(), self.time, self.time - t0);
        let a = window(st, 0.0, 0.35);
        draw_rectangle(0.0, 0.0, sz.x, sz.y, Color::new(0.0, 0.01, 0.02, 0.7 * a));
        let p = Rect::new((sz.x - 600.0).max(0.0) / 2.0, sz.y / 2.0 - 130.0, sz.x.min(600.0), 260.0);
        ui::panel(p, pal::CYAN, a);
        ui::header(&self.g, vec2(p.x + 26.0, p.y + 30.0), p.w - 52.0, tr("CARD READER"), pal::CYAN, a, t);
        let mut lines: Vec<(String, f32, Color)> = Vec::new();
        let tw = p.w - 52.0;
        match &offer {
            None => {
                let q = tr("Switch the player off, take its microSD card out and put it in a card reader on this computer.");
                lines.extend(ui::wrap(&self.g, Face::Mono, q, 14.0, tw).into_iter().take(4).map(|l| (l, 14.0, pal::ICE)));
                let dots = ".".repeat(1 + (t * 2.0) as usize % 3);
                lines.push((format!("{}{dots}", tr("waiting for the card")), 13.0, pal::CYAN));
            }
            Some((o, _)) => {
                let what = if o.label.is_empty() { tr("a card").to_string() } else { o.label.clone() };
                lines.push((format!("{what}  \u{b7}  {:.1} GB  \u{b7}  {}", o.size as f64 / 1e9, o.fs), 15.0, pal::ACID));
                lines.push((o.mount.display().to_string(), 12.0, pal::DIM));
                if let Some(r) = &o.record {
                    lines.push((tf("rockslop set this card up before: {0}", &[r]), 12.0, pal::CYAN));
                }
                let q = tf("Copy the {0}'s card files onto this card?", &[&self.player_name()]);
                lines.extend(ui::wrap(&self.g, Face::Mono, &q, 14.0, tw).into_iter().take(2).map(|l| (l, 14.0, pal::ICE)));
            }
        }
        let mut y = p.y + 66.0;
        for (l, size, c) in &lines {
            text::draw_fit(&self.g, Face::Mono, l, vec2(p.x + 26.0, y), *size, pal::alpha(*c, a), Align::Left, tw);
            y += size + 7.0;
        }
        let (bw, by) = ((tw - 14.0) / 2.0, p.y + p.h - 70.0);
        let ba = window(st, 0.2, 0.4);
        match offer {
            None => {
                if ui::button(&mut self.ui, &self.g, Rect::new(p.x + 26.0, by, bw, 44.0), tr("CANCEL"), Tone::Secondary, ba, true) {
                    self.reader_answer(None);
                }
            }
            Some(_) => {
                if ui::button(&mut self.ui, &self.g, Rect::new(p.x + 26.0, by, bw, 44.0), tr("NOT THIS ONE"), Tone::Secondary, ba, true) {
                    self.reader_answer(Some(false));
                } else if ui::button(&mut self.ui, &self.g, Rect::new(p.x + 40.0 + bw, by, bw, 44.0), tr("COPY"), Tone::Primary, ba, true) {
                    self.reader_answer(Some(true));
                }
            }
        }
    }

    /// The language can change here (not mid-flash).
    fn lang_ok(&self) -> bool {
        !matches!(self.screen, Screen::Boot | Screen::Execute) && self.waiver.is_none() && self.reader.is_none() && self.sure.is_none()
    }

    fn open_picker(&mut self) {
        self.picker = Some(Picker::open(self.time));
        self.lang_seen = true;
    }

    fn hud_credits(&mut self) {
        let sz = self.g.size();
        let t = self.time;
        let st = self.screen_t;
        let (lr, rr, wave_y) = credits::layout(sz);
        let beat = self.beat;
        // Clippy surfs in front of the panes and BACK: his clicks first
        if let Some((at, full)) = self.encore {
            if self.clippy.encore_click(&mut self.ui, t - at, full, t, wave_y, sz.x, beat) {
                self.audio.sfx(Sfx::Drop);
                self.kick = self.kick.max(0.7);
            }
        }
        // the title, centre top between the panes
        let cw = rr.x - (lr.x + lr.w) - 24.0;
        let top = lr.y + 44.0;
        text::glitch_reveal(
            &self.g,
            tr("CREDITS"),
            st * 1.5,
            3,
            vec2(sz.x / 2.0, top),
            30.0,
            pal::mix(pal::ICE, pal::WHITE, beat * 0.5),
            Align::Center,
            0.06 + beat * 0.25,
            t,
            7.0,
            cw,
        );
        text::draw_spaced_fit(
            &self.g,
            Face::Mono,
            &text::decode("xX ROCKSLOP FLASHER Xx", st * 1.2 - 0.3, t, 4),
            vec2(sz.x / 2.0, top + 22.0),
            11.0,
            pal::MAGENTA,
            Align::Center,
            3.0,
            cw,
        );
        self.roll.draw_ours(&mut self.ui, &self.g, lr, credits::appear(st, 0.25), beat);
        self.roll.draw_rockbox(&mut self.ui, &self.g, rr, credits::appear(st, 0.45), beat);
        let msg = format!("{}   //   xX ROCKSLOP FLASHER Xx   //   ", tr(credits::FRIENDS));
        credits::scroller(&self.g, wave_y, 36.0, sz.x - 36.0, &msg, t, beat, credits::appear(st, 0.9));
        // the whole roll watched: Clippy's encore (cut short, it comes
        // round again)
        if self.encore.is_none() && (self.roll.rolled() || (self.opts.tips_now && st > 1.0)) {
            self.encore = Some((t, true));
        }
        if let Some((at, full)) = self.encore {
            let (e, prev) = (t - at, t - at - self.ui.dt);
            self.clippy.encore(&self.g, e, full, t, wave_y, sz.x, beat);
            if prev < clippy::ENCORE_DROP && e >= clippy::ENCORE_DROP {
                self.audio.sfx(Sfx::Drop);
                self.kick = self.kick.max(0.4);
            }
            if full && prev < clippy::ENCORE_LAND && e >= clippy::ENCORE_LAND {
                self.audio.sfx(Sfx::Confirm);
                self.kick = 1.0;
                self.flash = 0.9;
                self.flash_col = pal::MAGENTA;
                self.encored = true;
            }
        }
        let ba = credits::appear(st, 0.7);
        let bw = 150.0f32.min(cw);
        if ui::button(&mut self.ui, &self.g, Rect::new(sz.x / 2.0 - bw / 2.0, lr.y + lr.h - 40.0, bw, 40.0), tr("BACK"), Tone::Secondary, ba, true) {
            self.go(Screen::Complete);
        }
    }

    fn chrome(&mut self) {
        let g = &self.g;
        let sz = g.size();
        let t = self.time;
        let a = if self.screen == Screen::Select && self.screen_t < 1.0 { ease_out_cubic(self.screen_t) } else { 1.0 };
        ui::brackets(Rect::new(14.0, 14.0, sz.x - 28.0, sz.y - 28.0), 26.0, 1.5, pal::alpha(pal::scale(pal::CYAN, 0.55), a));
        // logo
        text::draw_spaced(g, Face::Display, "ROCKSLOP", vec2(36.0, 50.0), 17.0, pal::alpha(pal::ICE, a), Align::Left, 3.0);
        let fw = text::draw(g, Face::Mono, "xX FLASHER Xx", vec2(37.0, 66.0), 11.0, pal::alpha(pal::MAGENTA, a), Align::Left);
        // which build, for bug reports: big enough to read through the
        // corner's colour split, and ICE keeps its shape in it
        text::draw_spaced(g, Face::Mono, &format!("BUILD {}", rockslop::VERSION), vec2(37.0, 88.0), 13.0, pal::alpha(pal::ICE, a), Align::Left, 1.0);
        // the website, on every screen (the credits and the now-playing
        // toast start below it)
        let site = rockslop::WEBSITE.trim_start_matches("https://");
        let r = Rect::new(30.0, 100.0, ui::link_width(g, Face::Mono, site), 26.0);
        if ui::link(&mut self.ui, g, r, site, Face::Mono, pal::CYAN, a) {
            credits::open_url(rockslop::WEBSITE);
        }
        // and where bugs go, as plain to see: brighter with an error on
        // screen, which it then reports
        let bug = tr("REPORT A BUG");
        let bw = ui::link_width(g, Face::Semi, bug);
        let steps_x = sz.x / 2.0 - 520.0f32.min(sz.x - 520.0).max(300.0) / 2.0;
        let br = if r.x + r.w + 10.0 + bw < steps_x - 10.0 { Rect::new(r.x + r.w + 10.0, 100.0, bw, 26.0) } else { Rect::new(30.0, 130.0, bw, 26.0) };
        let hot = self.current_error().is_some();
        let bc = if hot { pal::mix(pal::AMBER, pal::WHITE, 0.25 * (0.5 + 0.5 * (t * 4.0).sin())) } else { pal::AMBER };
        let report = ui::link(&mut self.ui, g, br, bug, Face::Semi, bc, a);
        if self.opts.demo {
            // a simulated player: say so on every screen
            let blink = if (t * 2.0) as i32 % 2 == 0 { 1.0 } else { 0.45 };
            draw_circle(37.0 + fw + 12.0, 62.5, 2.5, pal::alpha(pal::AMBER, a * blink));
            text::draw_spaced(g, Face::Mono, "DEMO", vec2(37.0 + fw + 20.0, 66.0), 10.0, pal::alpha(pal::AMBER, a), Align::Left, 2.0);
        }
        if rockslop::device::no_brakes() {
            // --all-gas-no-brakes-brick-my-player: on every screen, in red
            let x = 37.0 + fw + if self.opts.demo { 70.0 } else { 12.0 };
            let blink = if (t * 3.0) as i32 % 2 == 0 { 1.0 } else { 0.5 };
            draw_circle(x, 62.5, 2.5, pal::alpha(pal::RED, a * blink));
            text::draw_spaced(g, Face::Mono, "NO BRAKES", vec2(x + 8.0, 66.0), 10.0, pal::alpha(pal::RED, a), Align::Left, 2.0);
        }
        // steps
        let steps = [("01", tr("TARGET")), ("02", tr("LINK")), ("03", tr("PAYLOAD")), ("04", tr("EXECUTE"))];
        let cur = match self.screen {
            Screen::Select | Screen::Quiz => 0,
            Screen::Link | Screen::Unknown => 1,
            Screen::Payload => 2,
            _ => 3,
        };
        let total_w = 520.0f32.min(sz.x - 520.0).max(300.0);
        let x0 = sz.x / 2.0 - total_w / 2.0;
        let sw = total_w / 4.0;
        for (k, (n, l)) in steps.iter().enumerate() {
            let x = x0 + k as f32 * sw;
            let c = if k == cur {
                pal::CYAN
            } else if k < cur {
                pal::scale(pal::ACID, 0.7)
            } else {
                pal::scale(pal::DIM, 0.6)
            };
            text::draw(g, Face::Mono, n, vec2(x, 50.0), 11.0, pal::alpha(c, a), Align::Left);
            text::draw_spaced_fit(g, Face::Semi, l, vec2(x + 20.0, 50.0), 10.0, pal::alpha(c, a), Align::Left, 2.0, sw - 26.0);
            let lw = if k == cur { sw - 14.0 } else { 18.0 };
            draw_rectangle(x, 58.0, lw * a, if k == cur { 2.0 } else { 1.0 }, pal::alpha(c, a));
            if k == cur {
                let p = (t * 0.7) % 1.0;
                draw_rectangle(x + p * (lw - 10.0), 57.0, 10.0, 4.0, pal::alpha(pal::WHITE, 0.8 * a));
            }
        }
        // clock + bus
        let mm = (t / 60.0) as u32;
        text::draw(
            g,
            Face::Mono,
            &format!("T+{mm:02}:{:05.2}", t % 60.0),
            vec2(sz.x - 36.0, 50.0),
            12.0,
            pal::alpha(pal::ICE, a),
            Align::Right,
        );
        let n = self.hub.seen.len();
        let (bus, bc) = if n == 0 {
            (tr("BUS IDLE").to_string(), pal::DIM)
        } else {
            let s = self.hub.seen[0];
            let actions = s.kind == Kind::Ts17 && s.mode == Mode::Stock;
            let m = match s.mode {
                Mode::Rom => "DFU",
                Mode::Stock => tr("STOCK"),
                Mode::Rockbox => "ROCKBOX",
            };
            (format!("{} {m}", if actions { "ACTIONS" } else { s.board.map_or(s.kind.name(), Board::name) }), if s.access { pal::ACID } else { pal::AMBER })
        };
        let blink = if (t * 2.0) as i32 % 2 == 0 || n == 0 { 1.0 } else { 0.35 };
        let w = text::draw(g, Face::Mono, &bus, vec2(sz.x - 36.0, 66.0), 11.0, pal::alpha(bc, a), Align::Right);
        draw_circle(sz.x - 44.0 - w, 62.5, 3.0, pal::alpha(bc, a * blink));
        // ticker
        let tick: String = (0..64)
            .map(|k| {
                let h = ((k as f32 * 7.31 + (t * 9.0).floor() * 0.37).sin() * 9871.3).fract().abs();
                b"0123456789ABCDEF"[(h * 16.0) as usize % 16] as char
            })
            .collect();
        let tw = text::draw(
            g,
            Face::Mono,
            &tick,
            vec2(sz.x - 36.0, sz.y - 30.0),
            10.0,
            pal::alpha(pal::scale(pal::VIOLET, 0.8), a * 0.8),
            Align::Right,
        );
        let prompt = match self.screen {
            Screen::Select => tr("awaiting target"),
            Screen::Link => tr("scanning usb"),
            Screen::Payload => tr("awaiting payload"),
            Screen::Execute => tr("executing"),
            Screen::Complete => tr("session complete"),
            Screen::Credits => tr("rolling credits"),
            Screen::Fail => tr("session aborted"),
            Screen::Quiz => tr("identifying target"),
            Screen::Unknown => tr("scanning usb"),
            Screen::Boot => "",
        };
        let pt = text::decode(prompt, self.screen_t * 2.0, t, 7);
        let cur_on = (t * 2.0) as i32 % 2 == 0;
        let w = text::draw_fit(g, Face::Mono, &format!("> {pt}"), vec2(36.0, sz.y - 30.0), 13.0, pal::alpha(pal::CYAN, a), Align::Left, sz.x * 0.3);
        if cur_on {
            draw_rectangle(38.0 + w, sz.y - 41.0, 8.0, 13.0, pal::alpha(pal::CYAN, a));
        }
        let badge = self.sound_badge(vec2(sz.x - 36.0 - tw - 26.0, sz.y - 30.0), a);
        self.bottom_free = (36.0 + w + 30.0, badge - 24.0);
        // the language button: top right, left of the clock, clear of the steps
        let clock_w = text::measure(&self.g, Face::Mono, "T+00:00.00", 12.0).x;
        let bus_w = text::measure(&self.g, Face::Mono, &bus, 11.0).x + 14.0;
        let right = sz.x - 36.0 - clock_w.max(bus_w) - 26.0;
        self.lang_button(right, x0 + total_w + 20.0, a);
        // a newer rockslop: under the language button, glowing
        if let Some(n) = &self.newer {
            let label = tr("UPDATE AVAILABLE");
            let lw = ui::link_width(&self.g, Face::Semi, label);
            let r = Rect::new(right - lw, 76.0, lw, 24.0);
            let c = pal::mix(pal::ACID, pal::WHITE, 0.3 * (0.5 + 0.5 * (t * 3.0).sin()));
            if ui::link(&mut self.ui, &self.g, r, label, Face::Semi, c, a) {
                credits::open_url(&n.url);
            }
        }
        if report {
            self.report_bug();
        }
    }

    /// Left of the ticker: EQ bars that jump with the music; click or M
    /// mutes. Dim and inert without an audio device.
    /// Returns its left edge.
    fn sound_badge(&mut self, right: Vec2, a: f32) -> f32 {
        let t = self.time;
        let live = self.audio.live();
        let muted = self.audio.muted();
        let playing = live && !muted && matches!(self.screen, Screen::Execute | Screen::Complete | Screen::Credits);
        let label = if !live {
            tr("NO SND")
        } else if muted {
            tr("MUTED")
        } else {
            tr("SND")
        };
        let lw = text::measure(&self.g, Face::Mono, label, 11.0).x;
        let kw = text::measure(&self.g, Face::Mono, "[M]", 11.0).x;
        let (n, bw, gap, bh) = (7, 3.0, 2.0, 12.0);
        let bars_w = n as f32 * (bw + gap) - gap;
        let w = bars_w + 8.0 + lw + 6.0 + kw;
        let r = Rect::new(right.x - w - 9.0, right.y - 17.0, w + 18.0, 24.0);
        let over = live && self.ui.over(r);
        if self.ui.click(over, Sfx::Click) {
            self.toggle_mute();
        }
        if over {
            self.np.poke(t);
        }
        let g = &self.g;
        let col = if !live {
            pal::scale(pal::ICE, 0.6)
        } else if muted {
            pal::AMBER
        } else if playing {
            pal::MAGENTA
        } else {
            pal::scale(pal::VIOLET, 0.9)
        };
        // the label keeps some green, so the corner's colour split doesn't
        // pull it apart (magenta and violet have none)
        let tc = pal::mix(col, pal::ICE, 0.45);
        let hot = self.ui.hover("snd", over);
        ui::chip(r, col, hot, a);
        let ca = a * (0.85 + 0.15 * hot);
        let x0 = right.x - w;
        for k in 0..n {
            let h = if playing {
                let wob = 0.5 + 0.5 * (t * (5.0 + k as f32 * 1.7) + k as f32 * 2.1).sin();
                let kick = self.beat * (1.0 - (k as f32 - 1.0).abs() / n as f32);
                (0.18 + 0.45 * wob * (0.4 + self.beat) + 0.5 * kick).min(1.0)
            } else {
                0.12 + 0.05 * (t * 1.3 + k as f32).sin().abs()
            };
            let x = x0 + k as f32 * (bw + gap);
            draw_rectangle(x, right.y - h * bh, bw, h * bh, pal::alpha(col, ca));
        }
        if muted {
            ui::line(vec2(x0 - 2.0, right.y + 1.0), vec2(x0 + bars_w + 2.0, right.y - bh - 1.0), 1.5, pal::alpha(pal::AMBER, ca));
        }
        text::draw(g, Face::Mono, label, vec2(x0 + bars_w + 8.0, right.y), 11.0, pal::alpha(tc, ca), Align::Left);
        if live {
            text::draw(g, Face::Mono, "[M]", vec2(x0 + bars_w + 14.0 + lw, right.y), 11.0, pal::alpha(pal::scale(pal::ICE, 0.6), ca), Align::Left);
        }
        r.x
    }

    /// The language button: a globe and the language's own name (just the
    /// globe if the window is too narrow for both), right-aligned at
    /// `right`, never left of `min_x`. Click (or L) for the picker; dimmed
    /// while a job runs.
    fn lang_button(&mut self, right: f32, min_x: f32, a: f32) {
        let t = self.time;
        let ok = self.lang_ok() && self.picker.is_none();
        let name = if i18n::pseudo() { "[Ƥşḗŭḓǿ]" } else { i18n::current().name };
        let (size, sp) = text::fit(&self.g, Face::Semi, name, 11.0, 1.0, 130.0);
        let nw = text::spaced_width(&self.g, Face::Semi, name, size, sp).min(130.0);
        let full = 12.0 + 16.0 + 10.0 + nw + 14.0;
        let w = if right - full >= min_x { full } else { 40.0 };
        let r = Rect::new(right - w, 38.0, w, 30.0);
        let over = ok && self.ui.over(r);
        if self.ui.click(over, Sfx::Click) {
            self.open_picker();
        }
        let h = self.ui.hover("lang-button", over);
        let col = if ok { pal::mix(pal::CYAN, pal::WHITE, 0.4 * h) } else { pal::DIM };
        let g = &self.g;
        let pts = ui::chamfer(r, 8.0);
        ui::fill_convex(&pts, Color::new(0.01, 0.02, 0.05, 0.75 * a));
        if h > 0.01 {
            ui::fill_convex(&pts, pal::alpha(pal::MAGENTA, 0.16 * h * a));
        }
        ui::polyline(&pts, 1.2 + 0.6 * h, pal::alpha(pal::mix(pal::scale(pal::CYAN, 0.6), pal::MAGENTA, h), a * if ok { 1.0 } else { 0.5 }), true);
        // the globe, turning: rim, equator, two meridians
        let c = vec2(r.x + 20.0, r.y + r.h / 2.0);
        let rad = 8.0;
        let ca = pal::alpha(col, a);
        ui::ring(c, rad, 1.3, ca, 24);
        ui::line(c - vec2(rad, 0.0), c + vec2(rad, 0.0), 1.1, ca);
        for ph in [0.0, std::f32::consts::FRAC_PI_2] {
            let k = (t * 0.8 + ph).sin();
            let pts: Vec<Vec2> = (0..=12)
                .map(|i| {
                    let u = i as f32 / 12.0 * std::f32::consts::PI;
                    c + vec2(u.sin() * rad * k, -u.cos() * rad)
                })
                .collect();
            ui::polyline(&pts, 1.0, pal::alpha(col, a * (0.45 + 0.55 * k.abs())), false);
        }
        // until it's been used, a ring rolls off it now and then
        if !self.lang_seen && ok && self.screen == Screen::Select {
            let p = (t * 0.5) % 1.0;
            ui::ring(c, rad + 2.0 + p * 18.0, 1.2, pal::alpha(pal::CYAN, a * (1.0 - p) * 0.8), 32);
        }
        if w > 40.0 {
            text::draw_spaced(g, Face::Semi, name, vec2(r.x + 38.0, r.y + r.h / 2.0 + size * 0.38), size, ca, Align::Left, sp);
        }
        if over {
            ui::brackets(Rect::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 8.0), 6.0, 1.3, pal::alpha(pal::MAGENTA, a));
        }
    }

    fn hud_boot(&mut self) {
        let g = &self.g;
        let sz = g.size();
        let st = self.screen_t;
        let t = self.time;
        let c = sz / 2.0;
        let k = window(st, 0.35, 0.9);
        let out = window(st, 1.9, 0.6);
        if st < 0.35 {
            if (t * 6.0) as i32 % 2 == 0 {
                draw_rectangle(c.x - 6.0, c.y - 10.0, 12.0, 20.0, pal::CYAN);
            }
            return;
        }
        let a = 1.0 - out;
        text::glitch_reveal(
            g,
            "ROCKSLOP",
            k,
            99,
            vec2(c.x, c.y + 10.0 - out * 40.0),
            76.0,
            pal::alpha(pal::ICE, a),
            Align::Center,
            0.15 + out * 0.8,
            t,
            12.0,
            g.size().x - 80.0,
        );
        let sub = text::decode("xX  FLASHER  Xx", window(st, 0.8, 0.6), t, 5);
        text::draw_spaced(g, Face::Mono, &sub, vec2(c.x, c.y + 52.0 - out * 40.0), 18.0, pal::alpha(pal::MAGENTA, a), Align::Center, 6.0);
        let bw = 380.0 * ease_out_expo(window(st, 0.5, 1.2));
        draw_rectangle(c.x - bw / 2.0, c.y + 70.0 - out * 40.0, bw, 2.0, pal::alpha(pal::CYAN, a));
        let lines = [tr("neural uplink"), tr("usb stack"), "smtlink / adfu", tr("flash maps"), tr("glyph cache"), tr("payloads")];
        for (i, l) in lines.iter().enumerate() {
            let lt = window(st, 0.6 + i as f32 * 0.16, 0.25);
            if lt > 0.0 {
                let s = format!("[ OK ] {}", text::decode(l, lt, t, i as u32));
                text::draw(
                    g,
                    Face::Mono,
                    &s,
                    vec2(40.0, sz.y - 150.0 + i as f32 * 18.0),
                    12.0,
                    pal::alpha(pal::scale(pal::ACID, 0.9), a),
                    Align::Left,
                );
            }
        }
        epilepsy(g, sz, ease_out_cubic(window(st, 0.5, 0.6)) * a);
    }

    /// The select screen's model in focus: it builds in, and its checklist
    /// decodes again.
    fn focus_on(&mut self, b: Board) {
        if self.focus != b {
            self.focus = b;
            self.focus_at = self.time;
            self.audio.sfx(Sfx::Hover);
        }
    }

    /// A model picked on the select screen: one that's ready goes to its
    /// install, with its own download-mode steps; one coming soon stays, as
    /// does any while the releases are asked for (its card says so).
    fn choose(&mut self, b: Board) {
        self.focus_on(b);
        if !self.checking() && matches!(self.verdict(rockslop::quiz::leaf_of(b)), Verdict::Install(_)) {
            self.install(b);
        } else {
            self.kick = 0.5;
            self.flash = 0.3;
            self.flash_col = pal::AMBER;
        }
    }

    fn hud_select(&mut self) {
        let sz = self.g.size();
        let t = self.time;
        let st = self.screen_t;
        let ta = window(st, 0.1, 0.8);
        text::glitch_reveal(&self.g, tr("SELECT TARGET"), ta, 3, vec2(sz.x / 2.0, 100.0), 30.0, pal::ICE, Align::Center, 0.08 + self.kick * 0.4, t, 7.0, sz.x - 160.0);
        let (list, card) = select_layout(sz);
        // every model, by family: name, brand, and whether it's ready
        let chips = ["SL6801 \u{b7} 2 MiB NOR \u{b7} SMTLINK ROM", "ACTIONS LARK \u{b7} 4 MiB NOR \u{b7} ADFU", "SL6806 \u{b7} 4 MiB NOR \u{b7} BOOT ROM"];
        let mut y = list.y;
        let mut n = 0;
        let mut chosen = None;
        // closer together where they'd push the box below into the bottom row
        let pitch = ((sz.y - 56.0 - list.y - 3.0 * 32.0 - 148.0) / Board::ALL.into_iter().filter(|b| b.twin().is_none()).count() as f32).clamp(24.0, 38.0);
        for f in 0..3 {
            let kind = kind_of(f);
            let fa = window(st, 0.2 + f as f32 * 0.12, 0.5);
            let fam = tf("{0} FAMILY", &[&kind.name()]);
            let w = text::draw_spaced(&self.g, Face::Semi, &fam, vec2(list.x, y + 14.0), 11.0, pal::alpha(pal::scale(pal::CYAN, 0.85), fa), Align::Left, 2.0);
            text::draw_fit(&self.g, Face::Mono, chips[f], vec2(list.x + list.w, y + 14.0), 10.0, pal::alpha(pal::DIM, fa), Align::Right, list.w - w - 14.0);
            y += 24.0;
            for b in Board::by_eye(kind) {
                let ra = window(st, 0.3 + n as f32 * 0.05, 0.4);
                let r = Rect::new(list.x, y, list.w, pitch - 4.0);
                let over = ra > 0.5 && self.ui.over(r);
                if over && self.focus != b {
                    self.focus_on(b);
                }
                let on = self.focus == b;
                let hot = self.ui.glow(&format!("row{n}"), on);
                let ready = matches!(self.verdict(rockslop::quiz::leaf_of(b)), Verdict::Install(_));
                let checking = self.checking();
                let c = if ready && !checking { pal::ACID } else { pal::AMBER };
                let shape = ui::chamfer(ui::unfold(r, ra), 8.0);
                ui::fill_convex(&shape, Color::new(0.01, 0.015, 0.04, 0.9 * ra));
                ui::fill_convex(&shape, pal::alpha(pal::MAGENTA, 0.16 * hot * ra));
                ui::polyline(&shape, 1.0 + hot * 0.6, pal::alpha(pal::mix(pal::scale(pal::CYAN, 0.45), pal::MAGENTA, hot), ra), true);
                if hot > 0.01 {
                    draw_rectangle(r.x, r.y + 4.0, 3.0, (r.h - 8.0) * hot, pal::alpha(pal::MAGENTA, ra));
                }
                let tc = pal::mix(pal::ICE, pal::WHITE, hot);
                let nw = text::draw_reveal(&self.g, Face::Display, b.name(), ra * 1.4, t, n as u32 + 60, vec2(r.x + 16.0 + hot * 4.0, r.y + r.h / 2.0 + 7.0), 16.0, pal::alpha(tc, ra), Align::Left, 2.0, r.w * 0.5);
                let status = match (checking, ready) {
                    (true, _) => tr("checking the releases").to_uppercase(),
                    (_, true) => tr("READY").to_string(),
                    _ => tr("COMING SOON").to_string(),
                };
                let sw = text::draw_spaced(&self.g, Face::Semi, &status, vec2(r.x + r.w - 14.0, r.y + r.h / 2.0 + 5.0), 10.0, pal::alpha(c, ra), Align::Right, 2.0);
                if let Some(brand) = b.brand() {
                    let bx = r.x + 16.0 + hot * 4.0 + nw + 12.0;
                    text::draw_fit(&self.g, Face::Mono, &format!("\u{b7} {brand}"), vec2(bx, r.y + r.h / 2.0 + 5.0), 11.0, pal::alpha(pal::scale(pal::ICE, 0.65), ra), Align::Left, (r.x + r.w - 26.0 - sw - bx).max(0.0));
                }
                if self.ui.click(over, Sfx::Click) {
                    chosen = Some(b);
                }
                y += pitch;
                n += 1;
            }
            y += 8.0;
        }
        // don't know which? the quiz; not on the list, or it won't work?
        // triage. Below the list, bright but smaller
        let qa = window(st, 0.8, 0.6);
        let qr = Rect::new(list.x, y + 6.0, list.w, 142.0);
        let pulse = 0.75 + 0.25 * (t * 2.2).sin();
        ui::panel(qr, pal::alpha(pal::MAGENTA, pulse), qa);
        let label = tr("FIND OUT");
        let triage = tr("TRIAGE");
        let bw = ui::button_width(&self.g, label, 40.0).max(ui::button_width(&self.g, triage, 40.0)).clamp(120.0, qr.w * 0.4);
        let tw = qr.w - bw - 44.0;
        let ask = tr("DON'T KNOW WHICH ONE YOU HAVE?");
        let lines = ui::wrap(&self.g, Face::Semi, ask, 13.0, tw);
        let mut ly = qr.y + 30.0 - (lines.len().min(2) as f32 - 1.0) * 8.0;
        for l in lines.iter().take(2) {
            text::draw(&self.g, Face::Semi, l, vec2(qr.x + 18.0, ly), 13.0, pal::alpha(pal::WHITE, qa), Align::Left);
            ly += 17.0;
        }
        text::draw_fit(&self.g, Face::Mono, tr("a few questions about how it looks"), vec2(qr.x + 18.0, ly + 4.0), 11.0, pal::alpha(pal::scale(pal::ICE, 0.7), qa), Align::Left, tw);
        if ui::button(&mut self.ui, &self.g, Rect::new(qr.x + qr.w - bw - 16.0, qr.y + 21.0, bw, 40.0), label, Tone::Bright, qa, true) {
            self.open_quiz();
            return;
        }
        let ry = qr.y + 80.0;
        draw_line(qr.x + 18.0, ry - 4.0, qr.x + qr.w - 18.0, ry - 4.0, 1.0, pal::alpha(pal::MAGENTA, 0.35 * qa));
        text::draw_fit(&self.g, Face::Semi, tr("NOT ON THE LIST?"), vec2(qr.x + 18.0, ry + 20.0), 13.0, pal::alpha(pal::WHITE, qa), Align::Left, tw);
        let why = ui::wrap(&self.g, Face::Mono, tr("rockslop reads it for a bug report, and writes nothing"), 11.0, tw);
        for (k, l) in why.iter().take(2).enumerate() {
            text::draw(&self.g, Face::Mono, l, vec2(qr.x + 18.0, ry + 38.0 + k as f32 * 13.0), 11.0, pal::alpha(pal::scale(pal::ICE, 0.7), qa), Align::Left);
        }
        if ui::button(&mut self.ui, &self.g, Rect::new(qr.x + qr.w - bw - 16.0, ry + 6.0, bw, 40.0), triage, Tone::Bright, qa, true) {
            self.open_triage();
            return;
        }
        // the model in focus: what to check it against, and its photos
        let l = rockslop::quiz::leaf_of(self.focus);
        let since = (t - self.focus_at).min(st);
        self.id_card(l, card, &tf("{0} FAMILY", &[&self.focus.kind().name()]), since);
        if matches!(self.verdict(l), Verdict::Install(_)) {
            let fb = Rect::new(card.x + 26.0, card.y + card.h - 82.0, card.w - 52.0, 58.0);
            let known = !self.checking();
            if ui::button(&mut self.ui, &self.g, fb, tr("INSTALL ROCKBOX"), Tone::Primary, window(since, 1.0, 0.5), known) {
                chosen = Some(self.focus);
            }
        }
        if let Some(b) = chosen {
            self.choose(b);
            return;
        }
        let ha = window(st, 1.0, 0.8) * 0.8;
        // on the bottom row, between the prompt and the sound badge
        let (l, r) = self.bottom_free;
        // the demo switch, small at the right of it: a simulated player
        let bw = text::spaced_width(&self.g, Face::Mono, "DEMO", 11.0, 2.0) + 30.0;
        let br = Rect::new(r - bw, sz.y - 47.0, bw, 24.0);
        let over = ha > 0.5 && self.ui.over(br);
        let hot = self.ui.hover("demo", over);
        let on = self.opts.demo;
        let c = if on { pal::MAGENTA } else { pal::scale(pal::CYAN, 0.6) };
        ui::chip(br, c, hot, ha);
        // text with some green in it, so it holds together in the corner's colour split
        let tc = pal::mix(c, pal::ICE, if on { 0.45 } else { 0.3 + 0.5 * hot });
        text::draw_spaced(&self.g, Face::Mono, "DEMO", vec2(br.x + 21.0, sz.y - 30.0), 11.0, pal::alpha(tc, ha), Align::Left, 2.0);
        let blink = if on && (t * 2.0) as i32 % 2 == 0 { 1.0 } else { 0.45 };
        draw_circle(br.x + 12.0, sz.y - 34.0, 2.5, pal::alpha(tc, ha * if on { blink } else { 0.6 + 0.4 * hot }));
        if self.ui.click(over, Sfx::Click) {
            self.set_demo(!on);
        }
        let r = r - bw - 18.0;
        text::draw_spaced_fit(
            &self.g,
            Face::Mono,
            &format!("{}  //  {}", tr("CLICK TO ENGAGE"), tr("DRAG TO SPIN")),
            vec2((l + r) / 2.0, sz.y - 30.0),
            11.0,
            pal::alpha(pal::DIM, ha),
            Align::Center,
            2.0,
            (r - l).max(0.0),
        );
    }

    fn hud_link(&mut self) {
        let sz = self.g.size();
        let t = self.time;
        let st = self.screen_t;
        let kind = self.kind();
        let px = sz.x * 0.54;
        let pw = (sz.x * 0.42).min(560.0);
        let panel = Rect::new(px, 112.0, pw, sz.y - 230.0);
        let ap = window(st, 0.15, 0.5);
        ui::panel(panel, pal::CYAN, ap);
        ui::header(&self.g, vec2(panel.x + 26.0, panel.y + 30.0), panel.w - 52.0, tr("DOWNLOAD MODE"), pal::CYAN, ap, t);
        if self.to_stock {
            // where this link leads: straight to the restore
            let pulse = 0.75 + 0.25 * (t * 4.0).sin();
            text::draw_spaced(&self.g, Face::Semi, tr("RETURN TO STOCK"), vec2(panel.x + panel.w, panel.y - 12.0), 11.0, pal::alpha(pal::AMBER, ap * pulse), Align::Right, 2.0);
            // and the image it will take, or where it may be found
            let again = match &self.linked {
                Some((Cmd::Restore { image, .. }, _)) => Some(image),
                _ => None,
            };
            let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let (lvl, note) = match (again.or(self.stock.as_ref().map(|b| &b.path)), &self.stock_note) {
                (Some(p), _) => (Lvl::Ok, tf("stock firmware: {0}", &[&name(p)])),
                // (picked from once the player is linked)
                _ if !self.stocks.is_empty() => (Lvl::Info, tf("stock firmware: {0}", &[&self.stocks.iter().map(|b| name(&b.path)).collect::<Vec<_>>().join(", ")])),
                (None, Some((l, n))) => (*l, n.clone()),
                (None, None) => (Lvl::Warn, self.no_stock.clone()),
            };
            let y = panel.y + panel.h + 26.0;
            text::draw_fit(&self.g, Face::Mono, &note, vec2(panel.x + panel.w, y), 12.0, pal::alpha(ui::lvl_color(lvl), ap), Align::Right, panel.w);
            if self.stock.is_none() && self.stocks.is_empty() && self.stock_rx.is_none() {
                let hint = tr("Start the player in Rockbox and plug it in, and rockslop looks there itself. Or find the file and select it.");
                for (k, l) in ui::wrap(&self.g, Face::Mono, hint, 11.0, panel.w).iter().take(2).enumerate() {
                    text::draw(&self.g, Face::Mono, l, vec2(panel.x + panel.w, y + 17.0 + k as f32 * 14.0), 11.0, pal::alpha(pal::scale(pal::ICE, 0.65), ap), Align::Right);
                }
            }
        }
        // which model: the YP3's boards have their own boot keys, and the
        // YP4's is told from the D30 by the user
        if kind != Kind::Ts17 {
            let ta = window(st, 0.25, 0.5);
            let shown: Vec<Board> = Board::by_eye(kind).filter(|&b| self.shown(b)).collect();
            let wide = |b: Board| ui::button_width(&self.g, b.name(), 28.0).max(72.0);
            let head = text::spaced_width(&self.g, Face::Semi, tr("WHICH ONE?"), 10.0, 2.0) + 14.0;
            let row = shown.iter().map(|&b| wide(b) + 8.0).sum::<f32>() + 6.0;
            // many models: no label, and the row ends where the panel does
            let mut x = if head + row + 94.0 <= panel.w {
                text::draw_spaced(&self.g, Face::Semi, tr("WHICH ONE?"), vec2(panel.x, panel.y - 22.0), 10.0, pal::alpha(pal::DIM, ta), Align::Left, 2.0);
                panel.x + head
            } else {
                (panel.x + panel.w - row - ui::button_width(&self.g, tr("NOT SURE?"), 28.0)).min(panel.x)
            };
            for b in shown {
                let w = wide(b);
                let tone = if b == self.link_board { Tone::Primary } else { Tone::Secondary };
                if ui::button(&mut self.ui, &self.g, Rect::new(x, panel.y - 40.0, w, 28.0), b.name(), tone, ta, true) {
                    self.link_board = b;
                    self.hub.send(Cmd::Pick(b));
                }
                x += w + 8.0;
            }
            // which one is it? the quiz says
            let label = tr("NOT SURE?");
            let w = ui::button_width(&self.g, label, 28.0).min((panel.x + panel.w - x - 4.0).max(90.0));
            if ui::button(&mut self.ui, &self.g, Rect::new(x + 6.0, panel.y - 40.0, w, 28.0), label, Tone::Bright, ta, true) {
                self.open_quiz();
            }
        }
        // what the picked model is sold as, under the header
        if let Some(s) = sold_as(self.link_board.brand()).filter(|_| self.link_board.kind() == kind) {
            let s = format!("{}  \u{b7}  {s}", self.link_board.name());
            text::draw_fit(&self.g, Face::Mono, &s, vec2(panel.x + panel.w - 26.0, panel.y + 54.0), 11.0, pal::alpha(pal::scale(pal::ICE, 0.75), ap), Align::Right, panel.w - 52.0);
        }
        // steps
        let (steps, active, done_n) = self.link_plan();
        let pitch = if steps.len() > 4 { 54.0 } else { 60.0 };
        let mut y = panel.y + 74.0;
        for (k, s) in steps.iter().enumerate() {
            let a = window(st, 0.35 + k as f32 * 0.15, 0.5);
            let on = k == active;
            let done = k < done_n;
            let c = if on {
                pal::MAGENTA
            } else if done {
                pal::scale(pal::ACID, 0.8)
            } else {
                pal::scale(pal::CYAN, 0.6)
            };
            let row = Rect::new(panel.x + 26.0, y - 8.0, panel.w - 52.0, pitch - 10.0);
            if on {
                ui::fill_convex(&ui::chamfer(row, 8.0), pal::alpha(pal::MAGENTA, 0.08 * a));
                draw_rectangle(row.x, row.y, 3.0, row.h, pal::alpha(pal::MAGENTA, a));
            }
            text::draw(&self.g, Face::Display, &format!("{:02}", k + 1), vec2(row.x + 14.0, y + 22.0), 22.0, pal::alpha(c, a), Align::Left);
            text::draw_reveal(
                &self.g,
                Face::Semi,
                s.title,
                a * 1.5,
                t,
                k as u32 + 40,
                vec2(row.x + 62.0, y + 13.0),
                16.0,
                pal::alpha(if on { pal::WHITE } else { c }, a),
                Align::Left,
                3.0,
                row.w - 100.0,
            );
            text::draw_fit(
                &self.g,
                Face::Mono,
                &s.sub,
                vec2(row.x + 62.0, y + 31.0),
                12.0,
                pal::alpha(pal::scale(pal::ICE, 0.65), a),
                Align::Left,
                row.w - 76.0,
            );
            if on {
                if let Some(f) = s.feat {
                    if let Some(p) = self.anchor_px(self.sel, f) {
                        trace(p, vec2(row.x - 6.0, row.y + row.h / 2.0), pal::MAGENTA, window(st, 0.6, 0.6), t);
                    }
                }
            }
            if done {
                check(vec2(row.x + row.w - 22.0, y + 12.0), pal::ACID, a);
            }
            y += pitch;
        }
        // alternative route
        let menu;
        let alt = match kind {
            Kind::Yp3 if self.link_board != Board::Yp3 => (tr("OR"), tr("unplug it and try again: release only once it links"), None),
            Kind::Yp3 => (tr("OR"), tr("hold DOWN and tap RESET"), Some(Feature::Reset)),
            Kind::Yp4 => (tr("OR"), tr("unplug it and try again: release only once it links"), None),
            Kind::Ts17 if self.from_os() => {
                // the player's debug menu entry is English in every language
                menu = tf("on the player: System > Debug > {0}", &[&"Reboot to USB download mode"]);
                (tr("OR"), menu.as_str(), None)
            }
            Kind::Ts17 => match self.model() {
                Some(Board::Ts28) => (tr("ROCKBOX?"), tr("switch it off, then hold VOL+ ~4 s while connecting"), None),
                Some(_) => (tr("ROCKBOX?"), tr("switch it off, then hold POWER ~4 s while connecting"), Some(Feature::Power)),
                // not seen yet: either
                _ => (tr("ROCKBOX?"), tr("switch it off, then hold POWER (TS28: VOL+) ~4 s while connecting"), Some(Feature::Power)),
            },
        };
        let aa = window(st, 1.0, 0.6);
        text::draw_spaced(&self.g, Face::Semi, alt.0, vec2(panel.x + 40.0, y + 8.0), 10.0, pal::alpha(pal::AMBER, aa), Align::Left, 2.0);
        let w = text::spaced_width(&self.g, Face::Semi, alt.0, 10.0, 2.0);
        text::draw_fit(
            &self.g,
            Face::Mono,
            alt.1,
            vec2(panel.x + 52.0 + w, y + 8.0),
            12.0,
            pal::alpha(pal::scale(pal::AMBER, 0.8), aa),
            Align::Left,
            panel.w - 78.0 - w,
        );
        if Rect::new(panel.x + 26.0, y - 8.0, panel.w - 52.0, 22.0).contains(self.ui.mouse) {
            if let Some(p) = alt.2.and_then(|f| self.anchor_px(self.sel, f)) {
                trace(p, vec2(panel.x + 20.0, y + 4.0), pal::AMBER, 1.0, t);
            }
        }
        // status block: the radar and title, the identity lines, and on
        // a failure COPY REPORT and RETRY under them; it grows up into the
        // space under the steps when it needs to
        let need = 112.0 + 16.0 * self.link.lines.len() as f32 + if self.link.error.is_some() { STATUS_BUTTONS } else { 0.0 };
        let sy = (y + 40.0).max(panel.y + panel.h - 20.0 - need.max(180.0));
        let sb = Rect::new(panel.x + 26.0, sy, panel.w - 52.0, panel.y + panel.h - sy - 20.0);
        self.link_status(sb, ap);
        // back
        if ui::button(
            &mut self.ui,
            &self.g,
            Rect::new(36.0, sz.y - 100.0, 130.0, 38.0),
            tr("BACK"),
            Tone::Secondary,
            window(st, 0.6, 0.4),
            true,
        ) {
            self.go(Screen::Select);
        }
    }

    fn link_status(&mut self, r: Rect, a: f32) {
        let t = self.time;
        let seen = self.seen();
        let ask = seen.is_some_and(|s| s.mode == Mode::Stock && s.access) && self.kind() == Kind::Ts17 && !self.link.is_ts17 && !self.link.kicked && !self.auto();
        let g = &self.g;
        // radar
        let c = vec2(r.x + 46.0, r.y + 52.0);
        let rad = 38.0;
        let col = match seen.map(|s| s.mode) {
            Some(Mode::Rom) if self.link.probed_at.is_some() => pal::ACID,
            Some(Mode::Rom) => pal::CYAN,
            Some(_) => pal::AMBER,
            None => pal::scale(pal::CYAN, 0.8),
        };
        let col = if self.link.error.is_some() { pal::RED } else { col };
        radar(c, rad, col, seen.is_some(), a, t);
        let (title, sub) = if let Some(e) = &self.link.error {
            (tr("LINK FAILED"), e.clone())
        } else {
            match seen {
                None => (tr("SCANNING"), tr("no player on the bus yet").to_string()),
                Some(s) if !s.access => (tr("ACCESS DENIED"), permission_hint().to_string()),
                Some(s) => match (s.mode, self.kind()) {
                    (Mode::Rom, _) if self.link.probed_at.is_some() => (tr("LINK ESTABLISHED"), tr("identity verified").to_string()),
                    (Mode::Rom, _) => (tr("PROBING"), tr("boot ROM online").to_string()),
                    (Mode::Stock, Kind::Ts17) if ask => (tr("ACTIONS CHIP"), tf("In its own firmware. Many makers' players look like this on USB: go on only if yours is a {0}.", &[&self.player_name()])),
                    (Mode::Stock, Kind::Ts17) => (tr("STOCK FIRMWARE"), tr("forcing download mode").to_string()),
                    (Mode::Stock, Kind::Yp3 | Kind::Yp4) => (tr("STOCK FIRMWARE"), tr("follow the steps above").to_string()),
                    // a YP3 is asked to restart in download mode first
                    (Mode::Rockbox, Kind::Yp3) if !self.link.kicked || self.hub.busy => {
                        (tr("ROCKBOX RUNNING"), tr("asking it to restart in download mode").to_string())
                    }
                    (Mode::Rockbox, _) => (tr("ROCKBOX RUNNING"), tr("follow the steps above").to_string()),
                },
            }
        };
        let tx = r.x + 104.0;
        let big = if self.link.probed_at.is_some() { 0.3 * (1.0 - window(t - self.link.probed_at.unwrap_or(t), 0.0, 0.8)) } else { 0.0 };
        text::glitch_title(
            g,
            title,
            vec2(tx, r.y + 34.0),
            18.0,
            pal::alpha(pal::mix(col, pal::WHITE, 0.3), a),
            Align::Left,
            0.04 + big,
            t,
            3.0,
            r.w - 110.0,
        );
        let lines = ui::wrap(g, Face::Mono, &sub, 12.0, r.w - 110.0);
        for (k, l) in lines.iter().take(3).enumerate() {
            text::draw(
                g,
                Face::Mono,
                l,
                vec2(tx, r.y + 54.0 + k as f32 * 15.0),
                12.0,
                pal::alpha(pal::scale(pal::ICE, 0.75), a),
                Align::Left,
            );
        }
        // identity lines, clear of the buttons; the newest when they don't
        // all fit (a probe stops at its first failure: that's the last)
        let mut y = r.y + 112.0;
        let end = r.y + r.h - if self.link.error.is_some() { STATUS_BUTTONS } else { 0.0 };
        let fit = ((end - y) / 16.0).floor().max(-1.0) as isize + 1;
        let skip = self.link.lines.len().saturating_sub(fit.max(0) as usize);
        for (k, l) in self.link.lines.iter().enumerate().skip(skip) {
            let la = clamp01((t - l.t) * 4.0) * a;
            let c = match l.ok {
                Some(true) => pal::ACID,
                Some(false) => pal::RED,
                None => pal::ICE,
            };
            text::draw(g, Face::Mono, &l.key, vec2(r.x + 4.0, y), 12.0, pal::alpha(pal::DIM, la), Align::Left);
            let v = text::decode(&l.val, clamp01((t - l.t) * 3.0), t, k as u32);
            text::draw_fit(g, Face::Mono, &v, vec2(r.x + 84.0, y), 12.0, pal::alpha(c, la), Align::Left, r.w - 110.0);
            match l.ok {
                Some(true) => check(vec2(r.x + r.w - 14.0, y - 4.0), pal::ACID, la),
                Some(false) => cross(vec2(r.x + r.w - 14.0, y - 4.0), pal::RED, la),
                None => {}
            }
            y += 16.0;
        }
        if ask && self.link.error.is_none() {
            let label = tf("IT'S A {0}", &[&self.player_name()]);
            let bw = ui::button_width(&self.g, &label, 38.0).clamp(150.0, r.w);
            if ui::button(&mut self.ui, &self.g, Rect::new(r.x + r.w - bw, r.y + r.h - 44.0, bw, 38.0), &label, Tone::Primary, a, true) {
                self.link.is_ts17 = true;
            }
        }
        if let Some(e) = self.link.error.clone() {
            let cw = (r.w - 160.0).min(190.0);
            let at = Rect::new(r.x + r.w - 160.0 - cw, r.y + r.h - 44.0, cw, 38.0);
            // a chip rockslop knows that failed a check (another flash
            // chip, another layout): a variant to learn, so triage first
            if triageable(&e) {
                if ui::button(&mut self.ui, &self.g, at, tr("TRIAGE IT"), Tone::Primary, a, true) {
                    self.triage_linked();
                }
            } else {
                self.copy_button(at, &e, a);
            }
            if ui::button(&mut self.ui, &self.g, Rect::new(r.x + r.w - 150.0, r.y + r.h - 44.0, 150.0, 38.0), tr("RETRY"), Tone::Primary, a, true) {
                self.link = LinkState::default();
            }
        }
    }

    fn hud_payload(&mut self) {
        let sz = self.g.size();
        let t = self.time;
        let st = self.screen_t;
        let px = sz.x * 0.54;
        let pw = (sz.x * 0.42).min(560.0);
        let panel = Rect::new(px, 112.0, pw, sz.y - 230.0);
        let ap = window(st, 0.1, 0.5);
        ui::panel(panel, pal::MAGENTA, ap);
        let title = if self.to_stock { tr("RETURN TO STOCK") } else { tr("PAYLOAD") };
        // the releases page, on the title's line
        let label = tr("ALL RELEASES");
        let lw = ui::link_width(&self.g, Face::Semi, label).min(panel.w * 0.55);
        let lr = Rect::new(panel.x + panel.w - 26.0 - lw, panel.y + 15.0, lw, 26.0);
        if !self.to_stock && ui::link(&mut self.ui, &self.g, lr, label, Face::Semi, pal::MAGENTA, ap) {
            credits::open_url(&releases::page());
        }
        let hw = if self.to_stock { panel.w - 52.0 } else { panel.w - 52.0 - lw - 14.0 };
        ui::header(&self.g, vec2(panel.x + 26.0, panel.y + 30.0), hw, title, pal::MAGENTA, ap, t);
        // device summary
        let ident: Vec<String> = self
            .link
            .lines
            .iter()
            .filter(|l| matches!(l.key.as_str(), "CPU" | "FLASH" | "NOR" | "CELL"))
            .map(|l| l.val.split(" (").next().unwrap_or("").split("  ").next().unwrap_or("").to_string())
            .collect();
        // which player this is for, big: it decides the package
        let name = self.player_name();
        let nw = text::draw_spaced(&self.g, Face::Display, name, vec2(panel.x + 26.0, panel.y + 74.0), 26.0, pal::alpha(pal::ICE, ap), Align::Left, 6.0);
        text::draw_fit(
            &self.g,
            Face::Mono,
            &ident.join("  \u{b7}  "),
            vec2(panel.x + 26.0 + nw + 18.0, panel.y + 72.0),
            11.0,
            pal::alpha(pal::scale(pal::ACID, 0.85), ap),
            Align::Left,
            panel.w - 70.0 - nw,
        );

        // the YP4 family's flash can be redone from download mode: say so
        let note_h = if self.kind() == Kind::Yp4 { 34.0 } else { 0.0 };
        let inner = Rect::new(panel.x + 26.0, panel.y + 94.0, panel.w - 52.0, panel.h - 190.0 - note_h);
        if note_h > 0.0 {
            let note = match self.rom_keys() {
                Some(k) => tf("Cut short? Nothing is lost: switch it off, hold {0}, connect USB and flash again", &[&k]),
                None => tr("Cut short? Nothing is lost: switch it off, hold M, connect USB and flash again").to_string(),
            };
            for (k, l) in ui::wrap(&self.g, Face::Mono, &note, 11.0, inner.w).iter().take(2).enumerate() {
                text::draw(&self.g, Face::Mono, l, vec2(inner.x, inner.y + inner.h + 18.0 + k as f32 * 14.0), 11.0, pal::alpha(pal::scale(pal::AMBER, 0.8), ap), Align::Left);
            }
        }
        // the version list is on top: nothing under it gets the pointer
        let listing = self.versions.is_some() && !self.to_stock && self.pkg.as_ref().is_some_and(|p| p.from.is_some());
        let input = (self.ui.mouse, self.ui.pressed, self.ui.released);
        if listing {
            self.ui.hide_pointer();
        }
        let mut flash_ok = false;
        let mut pick = false;
        let mut anyway = None;
        let mut unknown_board = false;
        let mut retry_list = false;
        let mut retry_pkg = false;
        let mut flavour_pick = None;
        let mut chip_at = None;
        let lang_now = self.player_lang();
        let mut lang_open = false;
        match &self.pkg {
            _ if self.to_stock => (pick, anyway) = self.stock_panel(inner, st),
            None if self.manual => pick = self.drop_zone(inner, st, None),
            None => (pick, retry_list) = self.release_wait(inner, st),
            Some(p) => {
                let a = clamp01((t - p.t) * 3.0) * ap;
                let mut y = inner.y + 14.0;
                // the key column is as wide as its longest label
                let keys = [tr("IMAGE"), tr("VERSION"), tr("DOWNLOAD"), "SHA-256", tr("TARGET"), tr("BUILD"), tr("FLASH"), tr("CARD"), tr("BACKUP")];
                let kw = key_column(&self.g, &keys, 11.0, 90.0, inner.w * 0.4);
                let key = if p.from.is_some() { tr("VERSION") } else { tr("IMAGE") };
                text::draw_fit(&self.g, Face::Mono, key, vec2(inner.x, y), 11.0, pal::alpha(pal::DIM, a), Align::Left, kw - 8.0);
                match &p.from {
                    // the release, on a plate: it opens the list of the others
                    Some(f) => {
                        let chip = Rect::new(inner.x + kw - 10.0, y - 18.0, inner.w - kw + 10.0, 27.0);
                        chip_at = Some(chip);
                        let over = a > 0.6 && self.ui.over(chip);
                        let hot = self.ui.hover("versions", over).max(listing as u8 as f32);
                        ui::chip(chip, pal::MAGENTA, hot, a);
                        let mut x = chip.x + 10.0;
                        x += text::draw(&self.g, Face::Mono, &f.rel.tag, vec2(x, y), 13.0, pal::alpha(pal::ICE, a), Align::Left) + 12.0;
                        x += text::draw(&self.g, Face::Mono, &f.rel.date, vec2(x, y), 11.0, pal::alpha(pal::DIM, a), Align::Left) + 12.0;
                        let badge = if f.latest && !f.rel.prerelease { Some((tr("LATEST"), pal::ACID)) } else if f.rel.prerelease { Some((tr("PRE"), pal::AMBER)) } else { None };
                        if let Some((b, c)) = badge {
                            text::draw_fit(&self.g, Face::Semi, b, vec2(x, y), 10.0, pal::alpha(c, a), Align::Left, (chip.x + chip.w - 26.0 - x).max(0.0));
                        }
                        let (cx, cy) = (chip.x + chip.w - 14.0, chip.y + chip.h / 2.0);
                        let c = pal::alpha(pal::mix(pal::MAGENTA, pal::WHITE, 0.4 * hot), a);
                        if listing {
                            draw_triangle(vec2(cx - 5.0, cy + 3.0), vec2(cx + 5.0, cy + 3.0), vec2(cx, cy - 3.0), c);
                        } else {
                            draw_triangle(vec2(cx - 5.0, cy - 3.0), vec2(cx + 5.0, cy - 3.0), vec2(cx, cy + 3.0), c);
                        }
                        if self.ui.click(over, Sfx::Click) {
                            self.versions = Some(Versions { first: 0, opened: t, cached: None });
                        }
                    }
                    None => {
                        text::draw_fit(
                            &self.g,
                            Face::Mono,
                            &p.name,
                            vec2(inner.x + kw, y),
                            13.0,
                            pal::alpha(pal::ICE, a),
                            Align::Left,
                            inner.w - kw - 112.0,
                        );
                    }
                }
                y += 26.0;
                let target = self.target();
                // the YP3 family's build that speaks: a box to tick
                if p.from.is_some() && matches!(&self.rels, Rels::Ready(l) if l.accessible(target)) {
                    y += 6.0;
                    let on = self.flavour() == Flavour::Accessible;
                    let x = inner.x + kw - 10.0;
                    let label = tr("ACCESSIBLE BUILD");
                    let b = Rect::new(x + 2.0, y - 14.0, 18.0, 18.0);
                    let lw = text::draw_fit(&self.g, Face::Semi, label, vec2(b.x + 28.0, y), 13.0, pal::alpha(if on { pal::WHITE } else { pal::ICE }, a), Align::Left, inner.x + inner.w - b.x - 28.0);
                    let over = a > 0.6 && Rect::new(b.x, b.y - 4.0, 28.0 + lw, 26.0).contains(self.ui.mouse);
                    let c = pal::alpha(if over { pal::WHITE } else { pal::MAGENTA }, a);
                    draw_rectangle_lines(b.x, b.y, b.w, b.h, 3.0, c);
                    if on {
                        draw_line(b.x + 4.0, b.y + 9.0, b.x + 8.0, b.y + 13.0, 2.5, c);
                        draw_line(b.x + 8.0, b.y + 13.0, b.x + 14.0, b.y + 5.0, 2.5, c);
                    }
                    if self.ui.click(over, Sfx::Click) {
                        flavour_pick = Some(if on { Flavour::Standard } else { Flavour::Accessible });
                    }
                    let what = tr("speaks its menus (in English), black and white screen");
                    let w = ui::wrap(&self.g, Face::Mono, what, 10.0, inner.x + inner.w - b.x - 34.0);
                    for (n, l) in w.iter().take(2).enumerate() {
                        text::draw(&self.g, Face::Mono, l, vec2(b.x + 28.0, b.y + b.h + 12.0 + n as f32 * 12.0), 10.0, pal::alpha(if on { pal::ICE } else { pal::DIM }, a), Align::Left);
                    }
                    y += 18.0 + w.len().min(2) as f32 * 12.0 + 16.0;
                }
                match &p.state {
                    PkgState::Fetching(n, of) => {
                        let f = *n as f32 / (*of).max(1) as f32;
                        text::draw_fit(&self.g, Face::Mono, tr("DOWNLOAD"), vec2(inner.x, y), 11.0, pal::alpha(pal::DIM, a), Align::Left, kw - 8.0);
                        ui::segbar(Rect::new(inner.x + kw, y - 10.0, inner.w - kw - 60.0, 10.0), f, pal::MAGENTA, a);
                        text::draw(
                            &self.g,
                            Face::Mono,
                            &format!("{:3.0}%", f * 100.0),
                            vec2(inner.x + inner.w, y),
                            12.0,
                            pal::alpha(pal::MAGENTA, a),
                            Align::Right,
                        );
                        y += 20.0;
                        let from = format!("{} / {}  \u{b7}  github.com/{}", mib(*n), mib(*of), releases::REPO);
                        text::draw_fit(&self.g, Face::Mono, &from, vec2(inner.x + kw, y), 11.0, pal::alpha(pal::scale(pal::MAGENTA, 0.7), a), Align::Left, inner.w - kw);
                    }
                    PkgState::Checking(f, s) => {
                        text::draw(&self.g, Face::Mono, "SHA-256", vec2(inner.x, y), 11.0, pal::alpha(pal::DIM, a), Align::Left);
                        ui::segbar(Rect::new(inner.x + kw, y - 10.0, inner.w - kw - 60.0, 10.0), *f, pal::CYAN, a);
                        text::draw(
                            &self.g,
                            Face::Mono,
                            &format!("{:3.0}%", f * 100.0),
                            vec2(inner.x + inner.w, y),
                            12.0,
                            pal::alpha(pal::CYAN, a),
                            Align::Right,
                        );
                        y += 20.0;
                        text::draw_fit(
                            &self.g,
                            Face::Mono,
                            s,
                            vec2(inner.x + kw, y),
                            11.0,
                            pal::alpha(pal::scale(pal::CYAN, 0.6), a),
                            Align::Left,
                            inner.w - kw,
                        );
                    }
                    PkgState::Bad(e) => {
                        // a download that failed isn't the package's fault
                        let title = if e.starts_with("E6") { tr("DOWNLOAD FAILED") } else { tr("REJECTED") };
                        text::glitch_title(&self.g, title, vec2(inner.x, y + 8.0), 20.0, pal::RED, Align::Left, 0.15, t, 4.0, inner.w);
                        y += 30.0;
                        let lines = ui::wrap(&self.g, Face::Mono, e, 12.0, inner.w);
                        if p.from.is_some() {
                            let label = tr("RETRY");
                            let w = ui::button_width(&self.g, label, 34.0).clamp(140.0, inner.w);
                            let by = y + lines.len().min(5) as f32 * 16.0 + 6.0;
                            retry_pkg = ui::button(&mut self.ui, &self.g, Rect::new(inner.x, by, w, 34.0), label, Tone::Secondary, a, true);
                        }
                        for (k, l) in lines.iter().take(5).enumerate() {
                            text::draw(
                                &self.g,
                                Face::Mono,
                                l,
                                vec2(inner.x, y + k as f32 * 16.0),
                                12.0,
                                pal::alpha(pal::scale(pal::RED, 0.9), a),
                                Align::Left,
                            );
                        }
                    }
                    PkgState::Ok => {
                        // the player's board (from the probe): is this
                        // package for it? An unknown one may go ahead, warned
                        let fit = self.board.as_ref().map(|id| (board_label(id), self.board_fit(p)));
                        flash_ok = !matches!(fit, Some((_, Err(_))));
                        // with no brakes, another model's package too
                        unknown_board = matches!(fit, Some((_, Err(None)))) || (rockslop::device::no_brakes() && !flash_ok);
                        let model = match &fit {
                            None => (tr("TARGET"), p.target.clone(), Some(true)),
                            Some((l, Ok(()))) => (tr("MODEL"), l.clone(), Some(true)),
                            Some((l, Err(None))) => (tr("MODEL"), l.clone(), Some(false)),
                            Some((l, Err(Some(_)))) => (tr("MODEL"), tf("{0}: not in this release", &[l]), Some(false)),
                        };
                        let rows = [
                            model,
                            (tr("BUILD"), if p.version.is_empty() { "-".to_string() } else { p.version.clone() }, None),
                            (tr("FLASH"), mib(p.flash), None),
                            (tr("CARD"), tf("{0} files  \u{b7}  {1}", &[&p.files, &mib(p.card)]), None),
                            ("SHA-256", tr("every member verified").to_string(), Some(true)),
                            (tr("BACKUP"), tr("stock flash saved first").to_string(), Some(true)),
                        ];
                        for (k, (key, val, ok)) in rows.iter().enumerate() {
                            let ra = clamp01((t - p.t - 0.1 * k as f32) * 4.0) * ap;
                            text::draw_fit(&self.g, Face::Mono, key, vec2(inner.x, y), 11.0, pal::alpha(pal::DIM, ra), Align::Left, kw - 8.0);
                            let v = text::decode(val, ra, t, k as u32 + 70);
                            text::draw_fit(
                                &self.g,
                                Face::Mono,
                                &v,
                                vec2(inner.x + kw, y),
                                13.0,
                                pal::alpha(if *ok == Some(false) { pal::RED } else { pal::ICE }, ra),
                                Align::Left,
                                inner.w - kw - 22.0,
                            );
                            match ok {
                                Some(true) => check(vec2(inner.x + inner.w - 10.0, y - 4.0), pal::ACID, ra),
                                Some(false) => cross(vec2(inner.x + inner.w - 10.0, y - 4.0), pal::RED, ra),
                                None => {}
                            }
                            y += 24.0;
                        }
                        // a build with a language slot: the player's
                        // language, on a plate that opens the picker
                        if let Some(cur) = &lang_now {
                            let ra = clamp01((t - p.t - 0.1 * rows.len() as f32) * 4.0) * ap;
                            y += 4.0;
                            text::draw_fit(&self.g, Face::Mono, tr("LANGUAGE"), vec2(inner.x, y), 11.0, pal::alpha(pal::DIM, ra), Align::Left, kw - 8.0);
                            let chip = Rect::new(inner.x + kw - 10.0, y - 18.0, inner.w - kw + 10.0, 27.0);
                            let over = ra > 0.6 && self.ui.over(chip);
                            let hot = self.ui.hover("player-lang", over);
                            ui::chip(chip, pal::MAGENTA, hot, ra);
                            let name = i18n::LANGS.iter().find(|l| l.id == cur).map_or(cur.as_str(), |l| l.name);
                            let x = chip.x + 10.0;
                            let nw = text::draw_fit(&self.g, Face::Semi, name, vec2(x, y), 13.0, pal::alpha(pal::ICE, ra), Align::Left, chip.w * 0.55);
                            let more = format!("+{}", p.langs.len() - 1);
                            text::draw_fit(&self.g, Face::Mono, &more, vec2(x + nw + 12.0, y), 11.0, pal::alpha(pal::DIM, ra), Align::Left, (chip.x + chip.w - 30.0 - x - nw - 12.0).max(0.0));
                            let (cx, cy) = (chip.x + chip.w - 14.0, chip.y + chip.h / 2.0);
                            let c = pal::alpha(pal::mix(pal::MAGENTA, pal::WHITE, 0.4 * hot), ra);
                            draw_triangle(vec2(cx - 5.0, cy - 3.0), vec2(cx + 5.0, cy - 3.0), vec2(cx, cy + 3.0), c);
                            if self.ui.click(over, Sfx::Click) {
                                lang_open = true;
                            }
                            y += 28.0;
                        }
                    }
                }
                let busy = matches!(p.state, PkgState::Checking(..) | PkgState::Fetching(..));
                if !busy
                    && p.from.is_none()
                    && ui::button(
                        &mut self.ui,
                        &self.g,
                        Rect::new(inner.x + inner.w - 104.0, inner.y - 6.0, 104.0, 28.0),
                        tr("CHANGE"),
                        Tone::Secondary,
                        a,
                        self.pick_rx.is_none(),
                    )
                {
                    pick = true;
                }
                if flash_ok {
                    let lr = Rect::new(inner.x, y + 18.0, inner.w, 46.0);
                    if lr.y + lr.h < inner.y + inner.h + 40.0 {
                        layout_bar(&self.g, lr, self.kind(), &p.segs, clamp01((t - p.t - 0.6) * 2.0) * ap, t);
                    }
                }
                if unknown_board {
                    // where the layout goes: the warning, loud
                    let room = (inner.y + inner.h + 30.0 - y - 8.0).max(60.0);
                    bad_idea(&self.g, Rect::new(inner.x, y + 8.0, inner.w, room), self.kind(), ap, t);
                }
            }
        }
        if pick {
            self.pick_file();
        }
        if let (true, Some(p), Some(cur)) = (lang_open, &self.pkg, &lang_now) {
            self.picker = Some(Picker::player(self.time, &p.langs, cur));
        }
        if retry_list {
            self.ask_releases();
        }
        if let Some(f) = flavour_pick {
            self.pick_flavour(f);
        }
        if retry_pkg {
            if let Some(f) = self.pkg.as_ref().and_then(|p| p.from.clone()) {
                self.load_release(f.rel, f.asset);
            }
        }
        // FLASH (or, for an image rockslop doesn't know, FLASH ANYWAY)
        let fb = Rect::new(panel.x + 26.0, panel.y + panel.h - 82.0, panel.w - 52.0, 58.0);
        let fa = if flash_ok { window(st, 0.2, 0.5) } else { 0.0 };
        if flash_ok && ui::button(&mut self.ui, &self.g, fb, tr("FLASH"), Tone::Primary, fa, true) {
            self.flash_pressed();
        }
        if let Some(path) = anyway {
            if ui::button(&mut self.ui, &self.g, fb, tr("FLASH ANYWAY"), Tone::Primary, ap, true) {
                self.restore_anyway(path);
            }
        } else if unknown_board {
            // the way it should go: triage; flashing it anyway is asked again
            let ba = window(st, 0.2, 0.5);
            let tw = fb.w * 0.6;
            if ui::button(&mut self.ui, &self.g, Rect::new(fb.x, fb.y, tw, fb.h), tr("TRIAGE IT"), Tone::Primary, ba, true) {
                self.triage_linked();
            }
            if ui::button(&mut self.ui, &self.g, Rect::new(fb.x + tw + 14.0, fb.y + 9.0, fb.w - tw - 14.0, fb.h - 18.0), tr("FLASH ANYWAY"), Tone::Secondary, ba, true) {
                self.ask_sure();
            }
        } else if self.to_stock && self.stock.is_some() && self.stock_rx.is_none() {
            // the image on the panel: not sent yet, or it had changed
            if ui::button(&mut self.ui, &self.g, fb, tr("RETURN TO STOCK"), Tone::Primary, ap, true) {
                self.return_to_stock();
            }
        } else if !flash_ok {
            ui::panel(fb, pal::DIM, 0.35 * ap);
            text::draw_spaced_fit(
                &self.g,
                Face::Semi,
                if self.to_stock { tr("RETURN TO STOCK") } else { tr("FLASH") },
                vec2(fb.x + fb.w / 2.0, fb.y + fb.h / 2.0 + 6.0),
                18.0,
                pal::alpha(pal::DIM, ap),
                Align::Center,
                4.0,
                fb.w - 40.0,
            );
        }
        // the card reminder, traced to the slot
        if let Some(p) = self.anchor_px(self.sel, Feature::Sd) {
            let la = window(st, 0.7, 0.8);
            let at = vec2((p.x - 40.0).max(190.0), p.y + 110.0);
            let at = if at.x - 170.0 < 30.0 { vec2(p.x + 60.0, p.y + 110.0) } else { at };
            ui::callout(&self.g, p, at, tr("NEEDS A MICROSD CARD"), pal::ACID, la, t);
        }
        if ui::button(
            &mut self.ui,
            &self.g,
            Rect::new(36.0, sz.y - 100.0, 130.0, 38.0),
            tr("BACK"),
            Tone::Secondary,
            window(st, 0.4, 0.4),
            true,
        ) {
            if self.to_stock {
                // back to the package
                self.forget();
                self.unknown = None;
                self.stock_note = None;
                self.look_for_stock();
            } else {
                self.go(Screen::Select);
            }
        }
        if !self.to_stock {
            // the way round the downloads, for a package file: there, not pushed
            let label = if self.manual { tr("LATEST RELEASE") } else { tr("USE A FILE") };
            let w = ui::button_width(&self.g, label, 42.0).clamp(180.0, panel.w / 2.0 - 10.0);
            let r = Rect::new(panel.x, panel.y + panel.h + 20.0, w, 42.0);
            if ui::button(&mut self.ui, &self.g, r, label, Tone::Bright, window(st, 0.6, 0.4), true) {
                // a file instead, or the latest release (auto_release fetches it)
                self.manual = !self.manual;
                self.drop_pkg();
            }
            let label = tr("RETURN TO STOCK");
            let w = ui::button_width(&self.g, label, 38.0).clamp(160.0, panel.w / 2.0 - 10.0);
            if ui::button(
                &mut self.ui,
                &self.g,
                Rect::new(panel.x + panel.w - w, panel.y + panel.h + 22.0, w, 38.0),
                label,
                Tone::Secondary,
                window(st, 0.6, 0.4),
                true,
            ) {
                self.return_to_stock();
            }
        }
        if listing {
            (self.ui.mouse, self.ui.pressed, self.ui.released) = input;
            if let Some(chip) = chip_at {
                self.version_list(chip, inner, ap);
            }
        }
    }

    /// Where a package file goes: dropped on it, or SELECT IMAGE; `note`
    /// above, when there is something to say first. Returns whether to open
    /// the file dialog.
    fn drop_zone(&mut self, inner: Rect, st: f32, note: Option<(Lvl, String)>) -> bool {
        let t = self.time;
        let a = window(st, 0.3, 0.5);
        let dz = inner;
        dashed(&ui::chamfer(dz, 14.0), pal::alpha(pal::scale(pal::MAGENTA, 0.7), a), t);
        let cx = dz.x + dz.w / 2.0;
        let note = note.map(|(l, s)| (l, ui::wrap(&self.g, Face::Mono, &s, 11.0, dz.w - 40.0).into_iter().take(4).collect::<Vec<_>>()));
        let nh = note.as_ref().map_or(0.0, |(_, l)| l.len() as f32 * 15.0 + 10.0);
        let cy = dz.y + (dz.h + nh) / 2.0;
        if let Some((l, lines)) = &note {
            let mut y = (cy - 96.0 - nh).max(dz.y + 20.0);
            for s in lines {
                text::draw(&self.g, Face::Mono, s, vec2(cx, y), 11.0, pal::alpha(ui::lvl_color(*l), a), Align::Center);
                y += 15.0;
            }
        }
        // a little archive glyph
        let gy = cy - 70.0 + (t * 2.0).sin() * 3.0;
        let box_ = Rect::new(cx - 22.0, gy - 26.0, 44.0, 52.0);
        ui::polyline(&ui::chamfer(box_, 12.0), 1.5, pal::alpha(pal::MAGENTA, a), true);
        for k in 0..4 {
            ui::line(
                vec2(cx - 12.0, gy - 10.0 + k as f32 * 8.0),
                vec2(cx + 12.0, gy - 10.0 + k as f32 * 8.0),
                1.0,
                pal::alpha(pal::scale(pal::MAGENTA, 0.6), a),
            );
        }
        let hint = if self.opts.demo {
            self.demo_package().display().to_string()
        } else {
            format!("rockbox-{}-*.tar.xz", self.target())
        };
        text::draw_fit(
            &self.g,
            Face::Semi,
            &tf("THE {0} PACKAGE", &[&self.player_name()]),
            vec2(cx, cy - 30.0),
            13.0,
            pal::alpha(pal::ICE, a),
            Align::Center,
            dz.w - 40.0,
        );
        text::draw_fit(&self.g, Face::Mono, &hint, vec2(cx, cy - 12.0), 11.0, pal::alpha(pal::scale(pal::ICE, 0.7), a), Align::Center, dz.w - 40.0);
        let pick = ui::button(
            &mut self.ui,
            &self.g,
            Rect::new(cx - 130.0, cy + 4.0, 260.0, 52.0),
            tr("SELECT IMAGE"),
            Tone::Primary,
            a,
            self.pick_rx.is_none(),
        );
        text::draw_fit(&self.g, Face::Mono, tr("or drop it here"), vec2(cx, cy + 82.0), 11.0, pal::alpha(pal::DIM, a), Align::Center, dz.w - 40.0);
        pick
    }

    /// The payload panel before the release's download starts: GitHub
    /// being asked, or why there's nothing to download (then the drop
    /// zone). Returns whether to open the file dialog, and to ask again.
    fn release_wait(&mut self, inner: Rect, st: f32) -> (bool, bool) {
        let target = self.target();
        let a = window(st, 0.3, 0.5);
        match &self.rels {
            Rels::Ready(_) if self.best().is_none() => {
                let note = tf("no {0} release on GitHub yet: use a package file", &[&Board::from_id(target).map_or("?", Board::name)]);
                (self.drop_zone(inner, st, Some((Lvl::Warn, note))), false)
            }
            Rels::Failed(e) => {
                let note = (Lvl::Err, e.clone());
                let pick = self.drop_zone(inner, st, Some(note));
                let label = tr("RETRY");
                let w = ui::button_width(&self.g, label, 28.0).clamp(104.0, inner.w / 2.0);
                let r = Rect::new(inner.x + inner.w - w, inner.y - 6.0, w, 28.0);
                (pick, ui::button(&mut self.ui, &self.g, r, label, Tone::Secondary, a, self.rels_rx.is_none()))
            }
            // asking (or the download is about to start)
            _ => {
                let t = self.time;
                let c = vec2(inner.x + inner.w / 2.0, inner.y + inner.h / 2.0 - 24.0);
                for k in 0..12 {
                    let ang = t * 5.0 - k as f32 * TAU / 16.0;
                    let f = 1.0 - k as f32 / 12.0;
                    draw_circle(c.x + ang.cos() * 20.0, c.y + ang.sin() * 20.0, 1.5 + 1.5 * f, pal::alpha(pal::MAGENTA, a * f));
                }
                text::draw_fit(&self.g, Face::Semi, tr("ASKING GITHUB"), vec2(c.x, c.y + 52.0), 13.0, pal::alpha(pal::ICE, a), Align::Center, inner.w - 40.0);
                let sub = tf("the latest {0} release", &[&Board::from_id(target).map_or("?", Board::name)]);
                text::draw_fit(&self.g, Face::Mono, &sub, vec2(c.x, c.y + 70.0), 11.0, pal::alpha(pal::DIM, a), Align::Center, inner.w - 40.0);
                (false, false)
            }
        }
    }

    /// The releases with a package for this player, dropped down from the
    /// version plate: one clicked is fetched; a click elsewhere closes it.
    fn version_list(&mut self, chip: Rect, inner: Rect, a: f32) {
        let target = self.target();
        let Rels::Ready(l) = &self.rels else {
            self.versions = None;
            return;
        };
        let flavour = self.flavour();
        let rows: Vec<(Release, Asset)> = self.model().and_then(|b| l.test_build(b, flavour)).into_iter().chain(l.for_target(target, flavour)).map(|(r, a)| (r.clone(), a.clone())).collect();
        let latest = l.latest(target, flavour).map(|(r, _)| r.id);
        let cur = self.pkg.as_ref().and_then(|p| p.from.as_ref()).map(|f| f.rel.id);
        let Some(v) = &mut self.versions else { return };
        let cached = v.cached.get_or_insert_with(|| rows.iter().filter(|(r, a)| releases::cached(r, a).is_some()).map(|(r, _)| r.id).collect()).clone();
        let t = self.time;
        let rh = 28.0;
        let top = chip.y + chip.h + 4.0;
        let fit = (((inner.y + inner.h + 40.0 - top - 12.0) / rh).floor() as usize).max(1);
        let shown = rows.len().min(fit);
        let mut first = v.first.min(rows.len() - shown);
        let open = ease_out_cubic(clamp01((t - v.opened) * 7.0));
        let r = Rect::new(chip.x, top, chip.w, (shown as f32 * rh + 12.0) * open);
        let pts = ui::chamfer(r, 8.0);
        ui::fill_convex(&pts, Color::new(0.01, 0.015, 0.04, 0.94 * a));
        ui::polyline(&pts, 1.2, pal::alpha(pal::MAGENTA, 0.8 * a), true);
        let over_list = r.contains(self.ui.mouse);
        if over_list {
            let w = mouse_wheel().1;
            if w != 0.0 {
                first = (first as i32 - w.signum() as i32).clamp(0, (rows.len() - shown) as i32) as usize;
            }
        }
        v.first = first;
        let opened = v.opened;
        let mut chosen = None;
        for (k, (rel, asset)) in rows.iter().enumerate().skip(first).take(shown) {
            let row = Rect::new(r.x + 6.0, r.y + 6.0 + (k - first) as f32 * rh, r.w - 12.0, rh);
            if row.y + row.h > r.y + r.h {
                break;
            }
            let over = self.ui.over(row);
            let hot = self.ui.hover(&format!("release {}", rel.id), over);
            let here = Some(rel.id) == cur;
            if hot > 0.01 || here {
                draw_rectangle(row.x, row.y, row.w, row.h, pal::alpha(pal::MAGENTA, (0.06 + 0.14 * hot) * a));
            }
            if here {
                draw_rectangle(row.x, row.y + 4.0, 3.0, row.h - 8.0, pal::alpha(pal::ACID, a));
            }
            let y = row.y + row.h / 2.0 + 5.0;
            let mut x = row.x + 12.0;
            x += text::draw(&self.g, Face::Mono, &rel.tag, vec2(x, y), 13.0, pal::alpha(pal::mix(pal::ICE, pal::WHITE, hot), a), Align::Left) + 12.0;
            x += text::draw(&self.g, Face::Mono, &rel.date, vec2(x, y), 11.0, pal::alpha(pal::DIM, a), Align::Left) + 12.0;
            let mut right = row.x + row.w - 10.0;
            right -= text::draw(&self.g, Face::Mono, &mib(asset.size), vec2(right, y), 11.0, pal::alpha(pal::DIM, a), Align::Right) + 10.0;
            if cached.contains(&rel.id) {
                check(vec2(right - 6.0, y - 4.0), pal::CYAN, a);
                right -= 22.0;
            }
            let badge = if Some(rel.id) == latest && !rel.prerelease { Some((tr("LATEST"), pal::ACID)) } else if rel.prerelease { Some((tr("PRE"), pal::AMBER)) } else { None };
            if let Some((b, c)) = badge {
                text::draw_fit(&self.g, Face::Semi, b, vec2(x, y), 10.0, pal::alpha(c, a), Align::Left, (right - x).max(0.0));
            }
            if self.ui.click(over, Sfx::Click) {
                chosen = Some((rel.clone(), asset.clone()));
            }
        }
        // more above or below
        let c = pal::alpha(pal::MAGENTA, a);
        let mx = r.x + r.w / 2.0;
        if first > 0 {
            draw_triangle(vec2(mx - 6.0, r.y + 6.0), vec2(mx + 6.0, r.y + 6.0), vec2(mx, r.y + 1.0), c);
        }
        if first + shown < rows.len() {
            let by = r.y + r.h;
            draw_triangle(vec2(mx - 6.0, by - 6.0), vec2(mx + 6.0, by - 6.0), vec2(mx, by - 1.0), c);
        }
        // the list has the pointer while it's open
        self.ui.captured = true;
        if let Some((rel, asset)) = chosen {
            self.versions = None;
            let failed = matches!(self.pkg.as_ref().map(|p| &p.state), Some(PkgState::Bad(_)));
            if Some(rel.id) != cur || failed {
                self.load_release(rel, asset);
            }
        } else if self.ui.released && !over_list && t > opened {
            self.versions = None;
        }
    }

    /// The stock backups that may be the player's own, newest first, by date
    /// and size: a click picks one. Returns whether to open the file dialog.
    fn stock_list(&mut self, inner: Rect, a: f32, on: bool) -> bool {
        text::draw_spaced_fit(&self.g, Face::Semi, tr("WHICH ONE?"), vec2(inner.x, inner.y + 22.0), 18.0, pal::alpha(pal::ICE, a), Align::Left, 3.0, inner.w - 120.0);
        let file = ui::button(&mut self.ui, &self.g, Rect::new(inner.x + inner.w - 104.0, inner.y - 6.0, 104.0, 28.0), tr("CHANGE"), Tone::Secondary, a, on);
        let mut y = inner.y + 40.0;
        let mut picked = None;
        let note = if self.stock_note.is_some() { 24.0 } else { 0.0 };
        let (shown, more) = stock_page(self.stocks.len(), ((inner.h - 34.0 - note) / 54.0) as usize, self.stocks_at);
        for b in &self.stocks[shown.clone()] {
            if ui::button(&mut self.ui, &self.g, Rect::new(inner.x, y, inner.w, 30.0), &stock_line(b), Tone::Secondary, a, on) {
                picked = Some(b.clone());
            }
            let name = b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            text::draw_fit(&self.g, Face::Mono, &name, vec2(inner.x + 4.0, y + 43.0), 11.0, pal::alpha(pal::DIM, a), Align::Left, inner.w - 8.0);
            y += 54.0;
        }
        // the rest, a page at a time and round again
        if more > 0 && ui::button(&mut self.ui, &self.g, Rect::new(inner.x, y, inner.w, 30.0), &tf("{0} MORE", &[&more]), Tone::Bright, a, on) {
            self.stocks_at = if shown.end < self.stocks.len() { shown.end } else { 0 };
        }
        if let Some((lvl, note)) = &self.stock_note {
            for (k, l) in ui::wrap(&self.g, Face::Mono, note, 11.0, inner.w).iter().take(2).enumerate() {
                text::draw(&self.g, Face::Mono, l, vec2(inner.x, inner.y + inner.h + k as f32 * 14.0 - 8.0), 11.0, pal::alpha(ui::lvl_color(*lvl), a), Align::Left);
            }
        }
        if let Some(b) = picked {
            self.pick_stock(b);
        }
        file
    }

    /// The payload panel in RETURN TO STOCK, with no stock backup on this
    /// computer: where the image is, a drop zone to give it, and what the
    /// checks made of one that isn't known stock firmware. Returns whether
    /// to open the file dialog, and the image to flash anyway.
    fn stock_panel(&mut self, inner: Rect, st: f32) -> (bool, Option<PathBuf>) {
        let t = self.time;
        let a = window(st, 0.3, 0.5);
        let busy = self.stock_rx.is_some() || self.pick_rx.is_some();
        if let Some(u) = self.unsure() {
            let mut y = inner.y + 14.0;
            text::glitch_title(&self.g, tr("UNKNOWN FIRMWARE"), vec2(inner.x, y + 8.0), 20.0, pal::AMBER, Align::Left, 0.15, t, 4.0, inner.w - 120.0);
            let pick = ui::button(&mut self.ui, &self.g, Rect::new(inner.x + inner.w - 104.0, inner.y - 6.0, 104.0, 28.0), tr("CHANGE"), Tone::Secondary, a, !busy);
            y += 40.0;
            let name = u.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            text::draw_fit(&self.g, Face::Mono, tr("IMAGE"), vec2(inner.x, y), 11.0, pal::alpha(pal::DIM, a), Align::Left, 90.0);
            text::draw_fit(&self.g, Face::Mono, &name, vec2(inner.x + 96.0, y), 13.0, pal::alpha(pal::ICE, a), Align::Left, inner.w - 96.0);
            y += 30.0;
            let why = u.text();
            let sure = tf("Flash it only if you're sure it came from a {0}.", &[&self.player_name()]);
            for (k, l) in ui::wrap(&self.g, Face::Mono, &format!("{why} {sure}"), 12.0, inner.w).iter().take(8).enumerate() {
                text::draw(&self.g, Face::Mono, l, vec2(inner.x, y + k as f32 * 17.0), 12.0, pal::alpha(pal::AMBER, a), Align::Left);
            }
            return (pick, Some(u.path));
        }
        // one here, waiting for RETURN TO STOCK
        if let Some(b) = self.stock.as_ref().filter(|_| self.stock_rx.is_none()) {
            let name = b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            text::draw_spaced_fit(&self.g, Face::Semi, tr("STOCK FIRMWARE"), vec2(inner.x, inner.y + 22.0), 18.0, pal::alpha(pal::ICE, a), Align::Left, 3.0, inner.w - 120.0);
            let pick = ui::button(&mut self.ui, &self.g, Rect::new(inner.x + inner.w - 104.0, inner.y - 6.0, 104.0, 28.0), tr("CHANGE"), Tone::Secondary, a, !busy);
            text::draw_fit(&self.g, Face::Mono, tr("IMAGE"), vec2(inner.x, inner.y + 54.0), 11.0, pal::alpha(pal::DIM, a), Align::Left, 90.0);
            text::draw_fit(&self.g, Face::Mono, &name, vec2(inner.x + 96.0, inner.y + 54.0), 13.0, pal::alpha(pal::ICE, a), Align::Left, inner.w - 96.0);
            // what was wrong with a file given in its place
            if let Some((lvl, note)) = &self.stock_note {
                for (k, l) in ui::wrap(&self.g, Face::Mono, note, 12.0, inner.w).iter().take(4).enumerate() {
                    text::draw(&self.g, Face::Mono, l, vec2(inner.x, inner.y + 84.0 + k as f32 * 17.0), 12.0, pal::alpha(ui::lvl_color(*lvl), a), Align::Left);
                }
            }
            return (pick, None);
        }
        // several, and nothing says which is the player's own
        if !self.stocks.is_empty() && self.stock_rx.is_none() {
            return (self.stock_list(inner, a, !busy), None);
        }
        // drop zone
        dashed(&ui::chamfer(inner, 14.0), pal::alpha(pal::scale(pal::AMBER, 0.7), a), t);
        let cx = inner.x + inner.w / 2.0;
        let tw = inner.w - 40.0;
        let (lvl, note) = self.stock_note.clone().unwrap_or((Lvl::Warn, self.no_stock.clone()));
        let note = ui::wrap(&self.g, Face::Mono, &note, 11.0, tw);
        let pattern = format!("{}-*-stock.bin", self.kind().id());
        let mut prose = ui::wrap(
            &self.g,
            Face::Mono,
            &tf("When rockslop flashes a player, it puts a copy of the stock firmware on the player's microSD card: .rockbox/{0}", &[&pattern]),
            11.0,
            tw,
        );
        prose.push(String::new());
        prose.extend(ui::wrap(&self.g, Face::Mono, tr("Start the player in Rockbox and plug it in, and rockslop looks there itself. Or find the file and select it."), 11.0, tw));
        // title, note, prose, then the button: centred, and what doesn't
        // fit gives way to the button
        let note = &note[..note.len().min(3)];
        let room = ((inner.h - 150.0 - 30.0 - note.len() as f32 * 15.0) / 15.0).max(0.0) as usize;
        let prose = &prose[..prose.len().min(room)];
        let h = 30.0 + note.len() as f32 * 15.0 + 10.0 + prose.len() as f32 * 15.0 + 12.0 + 90.0;
        let mut y = inner.y + ((inner.h - h) / 2.0).max(20.0);
        text::draw_fit(&self.g, Face::Semi, tr("STOCK FIRMWARE"), vec2(cx, y), 13.0, pal::alpha(pal::ICE, a), Align::Center, tw);
        y += 22.0;
        for l in note {
            text::draw(&self.g, Face::Mono, l, vec2(cx, y), 11.0, pal::alpha(ui::lvl_color(lvl), a), Align::Center);
            y += 15.0;
        }
        y += 10.0;
        for l in prose {
            text::draw(&self.g, Face::Mono, l, vec2(cx, y), 11.0, pal::alpha(pal::scale(pal::ICE, 0.7), a), Align::Center);
            y += 15.0;
        }
        let by = (y + 12.0).min(inner.y + inner.h - 90.0);
        let pick = ui::button(&mut self.ui, &self.g, Rect::new(cx - 130.0, by, 260.0, 52.0), tr("SELECT IMAGE"), Tone::Primary, a, !busy);
        text::draw_fit(&self.g, Face::Mono, tr("or drop it here"), vec2(cx, by + 76.0), 11.0, pal::alpha(pal::DIM, a), Align::Center, tw);
        (pick, None)
    }

    fn hud_execute(&mut self) {
        let sz = self.g.size();
        let t = self.time;
        let st = self.screen_t;
        let job = &self.job;
        let x0 = sz.x * 0.5;
        let w = sz.x - x0 - 40.0;
        // phase strip
        let pa = window(st, 0.1, 0.6);
        ui::phase_bar(
            &self.g,
            Rect::new(x0 - 60.0, 92.0, w + 60.0, 28.0),
            job.phases(),
            job.phase,
            job.progress,
            job.error.is_some(),
            pa,
            t,
        );
        // sector map, or the card while files go onto it
        let mh = (sz.y * 0.33).min(280.0);
        let mr = Rect::new(x0, 152.0, w, mh);
        let ma = window(st, 0.25, 0.5);
        let on_card = job.sync.started.is_some() || (job.phase == Some(Phase::Sync) && job.need_card);
        if on_card {
            self.sd_panel(mr, ma);
        } else {
            ui::panel(mr, pal::CYAN, ma);
            let size_txt = if job.sector_size > 0 {
                format!(
                    "{}  //  {}  //  {} x {}K",
                    tr("FLASH MAP"),
                    mib(job.sectors.len() as u64 * job.sector_size as u64),
                    job.sectors.len(),
                    job.sector_size / 1024
                )
            } else {
                tr("FLASH MAP").to_string()
            };
            ui::header(&self.g, vec2(mr.x + 22.0, mr.y + 26.0), mr.w - 44.0, &size_txt, pal::CYAN, ma, t);
            let grid = Rect::new(mr.x + 22.0, mr.y + 40.0, mr.w - 44.0, mr.h - 72.0);
            let hov = ui::sector_map(grid, &job.sectors, &job.heat, ma, t);
            // legend
            let legend = [Sect::Protected, Sect::Same, Sect::Read, Sect::Erase, Sect::Good, Sect::Bad];
            // the legend shrinks to leave room for the hovered sector's address
            let lsz = {
                let natural: f32 = legend.iter().map(|s| text::measure(&self.g, Face::Mono, sect_label(*s), 10.0).x + 22.0).sum();
                10.0 * ((mr.w - 44.0 - 150.0) / natural).clamp(0.7, 1.0)
            };
            let mut lx = mr.x + 22.0;
            for s in legend {
                draw_rectangle(lx, mr.y + mr.h - 22.0, 8.0, 8.0, pal::alpha(ui::sect_color(s), ma));
                lx += 14.0
                    + text::draw(&self.g, Face::Mono, sect_label(s), vec2(lx + 12.0, mr.y + mr.h - 14.0), lsz, pal::alpha(pal::DIM, ma), Align::Left)
                    + 8.0;
            }
            if let Some(i) = hov {
                let s = job.sectors.get(i).copied().unwrap_or(Sect::Idle);
                text::draw(
                    &self.g,
                    Face::Mono,
                    &format!("0x{:06X}  {}", i as u32 * job.sector_size, sect_label(s)),
                    vec2(mr.x + mr.w - 22.0, mr.y + mr.h - 14.0),
                    11.0,
                    pal::ICE,
                    Align::Right,
                );
            }
        }
        // hex / file stream, and the terminal under it, down to just above
        // the bottom row's chips (SND's top is 47 px up)
        let foot = sz.y - 56.0;
        let hy = mr.y + mr.h + 22.0;
        let hh = ((foot - hy) * 0.5).max(110.0);
        let hr = Rect::new(x0, hy, w, hh);
        let ha = window(st, 0.4, 0.5);
        let syncing = matches!(job.phase, Some(Phase::Sync | Phase::Eject));
        // not while it asks for a card or a restart, which unplugs it, nor
        // once the job has ended
        let busy = syncing && !job.waiting() && job.ended.is_none();
        ui::panel(hr, pal::MAGENTA, ha);
        ui::header(
            &self.g,
            vec2(hr.x + 22.0, hr.y + 26.0),
            hr.w - 44.0,
            if busy { tr("DON'T UNPLUG IT YET") } else if syncing { "SD://" } else { tr("BUS TAP") },
            if busy { pal::AMBER } else { pal::MAGENTA },
            ha,
            t,
        );
        let inner = Rect::new(hr.x + 22.0, hr.y + 36.0, hr.w - 44.0, hr.h - 44.0);
        if syncing {
            let rows = (inner.h / 15.0) as usize;
            let start = job.files.len().saturating_sub(rows);
            for (k, (n, s, ft, rb)) in job.files[start..].iter().enumerate() {
                let y = inner.y + 12.0 + k as f32 * 15.0;
                let fa = clamp01((t - ft) * 6.0) * ha;
                let newest = start + k + 1 == job.files.len();
                let c = if newest {
                    pal::WHITE
                } else if *rb {
                    pal::scale(pal::ACID, 0.85)
                } else {
                    pal::mix(ext_color(n), pal::ICE, 0.35)
                };
                if *rb {
                    check(vec2(inner.x + 5.0, y - 4.0), pal::ACID, fa);
                }
                let nx = if *rb { inner.x + 18.0 } else { inner.x };
                text::draw(&self.g, Face::Mono, &shorten(n, 58), vec2(nx, y), 12.0, pal::alpha(c, fa), Align::Left);
                text::draw(&self.g, Face::Mono, &mib(*s), vec2(inner.x + inner.w, y), 12.0, pal::alpha(pal::DIM, fa), Align::Right);
            }
            self.file_flights(inner, start, ha);
        } else {
            ui::hexdump(&self.g, inner, &job.hex, ha, pal::MAGENTA);
        }
        // terminal
        let ty = hr.y + hr.h + 22.0;
        let tap = Rect::new(x0, ty, w, foot - ty);
        let ta = window(st, 0.55, 0.5);
        ui::panel(tap, pal::VIOLET, ta);
        ui::terminal(&self.g, Rect::new(tap.x + 18.0, tap.y + 8.0, tap.w - 36.0, tap.h - 12.0), &self.log, t, ta);
        // big counter
        let pct = (job.shown * 100.0).floor().min(100.0);
        let cx = sz.x * 0.25;
        let cy = sz.y - 120.0;
        let ca = window(st, 0.2, 0.6);
        let col = if job.error.is_some() {
            pal::RED
        } else if job.waiting() {
            pal::AMBER
        } else {
            pal::ICE
        };
        let plate = Rect::new(cx - 210.0, cy - 74.0, 420.0, 132.0);
        ui::fill_convex(&ui::chamfer(plate, 18.0), Color::new(0.0, 0.0, 0.02, 0.62 * ca));
        ui::brackets(plate, 12.0, 1.2, pal::alpha(pal::scale(col, 0.5), ca));
        // on a fixed advance per digit: it only moves when it gains one
        let num = format!("{pct:.0}");
        let cell = (0..10).map(|d| text::measure(&self.g, Face::Display, &d.to_string(), 78.0).x).fold(0.0, f32::max) + 4.0;
        let nw = text::glitch_tabular(&self.g, &num, vec2(cx - 12.0, cy), 78.0, pal::alpha(col, ca), Align::Center, 0.05 + self.kick * 0.3, t, cell);
        text::draw(&self.g, Face::Display, "%", vec2(cx - 12.0 + nw / 2.0 + 8.0, cy), 30.0, pal::alpha(pal::MAGENTA, ca), Align::Left);
        // phase  //  clock: the clock on a fixed advance (Orbitron's digits
        // are proportional), so the line only moves when the phase changes
        let label = tr(job.phase.map(|p| p.label()).unwrap_or("LINK"));
        let el = job.ended.unwrap_or(t) - job.started;
        let head = format!("{label}  //");
        let clock = format!("{:02}:{:05.2}", (el / 60.0) as u32, el % 60.0);
        let (size, sp) = (12.0, 3.0);
        let cell = text::measure(&self.g, Face::Semi, "0", size).x + sp;
        let gap = text::measure(&self.g, Face::Semi, "  ", size).x + 2.0 * sp;
        let hw = text::spaced_width(&self.g, Face::Semi, &head, size, sp) + gap;
        let full = hw + cell * clock.len() as f32;
        let k = ((plate.w - 40.0) / full).min(1.0);
        let x = cx - full * k / 2.0;
        let sc = pal::alpha(pal::CYAN, ca);
        text::draw_spaced(&self.g, Face::Semi, &head, vec2(x, cy + 30.0), size * k, sc, Align::Left, sp * k);
        text::draw_tabular(&self.g, Face::Semi, &clock, vec2(x + hw * k, cy + 30.0), size * k, sc, cell * k);
        ui::segbar(Rect::new(cx - 160.0, cy + 44.0, 320.0, 6.0), job.shown, if job.waiting() { pal::AMBER } else { pal::ACID }, ca);
        // need card
        if job.need_card {
            let na = ease_out_cubic(clamp01(st.min(9.0)));
            let r = Rect::new(cx - 220.0, 150.0, 440.0, 92.0);
            ui::panel(r, pal::AMBER, na);
            // smaller, not cut, where it's long
            let title = tr("NO SD CARD SEEN");
            let n = title.chars().count().max(1) as f32;
            let fit = ((r.w - 30.0) / (text::measure(&self.g, Face::Display, title, 26.0).x + 5.0 * (n - 1.0))).clamp(0.55, 1.0);
            text::glitch_title(&self.g, title, vec2(r.x + r.w / 2.0, r.y + 44.0), 26.0 * fit, pal::AMBER, Align::Center, 0.1, t, 5.0 * fit, r.w - 30.0);
            text::draw_spaced_fit(
                &self.g,
                Face::Semi,
                tr("PUSH ONE IN, THEN RESTART THE PLAYER"),
                vec2(r.x + r.w / 2.0, r.y + 72.0),
                12.0,
                pal::ICE,
                Align::Center,
                3.0,
                r.w - 30.0,
            );
            if let Some(p) = self.anchor_px(self.sel, Feature::Sd) {
                trace(p, vec2(r.x + 40.0, r.y + r.h), pal::AMBER, 1.0, t);
            }
            if let Some(p) = self.anchor_px(self.sel, Feature::Reset) {
                trace(p, vec2(r.x + r.w - 40.0, r.y + r.h), pal::AMBER, 1.0, t);
            }
        } else if job.need_restart {
            // the flash is in, and only the user can start Rockbox
            let na = ease_out_cubic(clamp01(st.min(9.0)));
            let r = Rect::new(cx - 250.0, 150.0, 500.0, 92.0);
            ui::panel(r, pal::AMBER, na);
            text::glitch_title(&self.g, tr("RESTART IT INTO ROCKBOX"), vec2(r.x + r.w / 2.0, r.y + 44.0), 26.0, pal::AMBER, Align::Center, 0.1, t, 5.0, r.w - 30.0);
            text::draw_spaced_fit(
                &self.g,
                Face::Semi,
                tr("UNPLUG IT, HOLD POWER 10 S, PLUG IT BACK IN"),
                vec2(r.x + r.w / 2.0, r.y + 72.0),
                12.0,
                pal::ICE,
                Align::Center,
                3.0,
                r.w - 30.0,
            );
            if let Some(p) = self.anchor_px(self.sel, Feature::Usb) {
                trace(p, vec2(r.x + 40.0, r.y + r.h), pal::AMBER, 1.0, t);
            }
            if let Some(p) = self.anchor_px(self.sel, Feature::Power) {
                trace(p, vec2(r.x + r.w - 40.0, r.y + r.h), pal::AMBER, 1.0, t);
            }
        } else if job.need_rom {
            // the download mode closed (the YP4 family's does): connect again
            let na = ease_out_cubic(clamp01(st.min(9.0)));
            let r = Rect::new(cx - 250.0, 150.0, 500.0, 92.0);
            ui::panel(r, pal::AMBER, na);
            let (title, sub) = match self.rom_keys() {
                Some(k) => (tf("SWITCH IT OFF, HOLD {0}, CONNECT USB", &[&k]), tf("keep holding {0} until it links", &[&k])),
                None => (tr("SWITCH IT OFF, HOLD M, CONNECT USB").to_string(), tr("keep holding M until it links").to_string()),
            };
            text::glitch_title(&self.g, &title, vec2(r.x + r.w / 2.0, r.y + 44.0), 26.0, pal::AMBER, Align::Center, 0.1, t, 5.0, r.w - 30.0);
            text::draw_spaced_fit(&self.g, Face::Semi, &sub, vec2(r.x + r.w / 2.0, r.y + 72.0), 12.0, pal::ICE, Align::Center, 3.0, r.w - 30.0);
            if let Some(p) = self.anchor_px(self.sel, Feature::Usb) {
                trace(p, vec2(r.x + r.w / 2.0, r.y + r.h), pal::AMBER, 1.0, t);
            }
        } else if job.several {
            // two players' disks: which card is this one's, nothing tells
            let na = ease_out_cubic(clamp01(st.min(9.0)));
            let r = Rect::new(cx - 230.0, 150.0, 460.0, 92.0);
            ui::panel(r, pal::AMBER, na);
            text::glitch_title(&self.g, tr("UNPLUG THE OTHER PLAYERS"), vec2(r.x + r.w / 2.0, r.y + 44.0), 26.0, pal::AMBER, Align::Center, 0.1, t, 5.0, r.w - 30.0);
            text::draw_spaced_fit(
                &self.g,
                Face::Semi,
                tr("ROCKSLOP CAN'T TELL WHICH CARD IS THIS ONE'S"),
                vec2(r.x + r.w / 2.0, r.y + 72.0),
                12.0,
                pal::ICE,
                Align::Center,
                3.0,
                r.w - 30.0,
            );
        } else if job.need_disk {
            // Rockbox is up and charging, but offers no disk: the setting
            // is on the player, so say where
            let na = ease_out_cubic(clamp01(st.min(9.0)));
            let r = Rect::new(cx - 190.0, 150.0, 380.0, 92.0);
            ui::panel(r, pal::AMBER, na);
            text::glitch_title(&self.g, tr("NO USB DISK"), vec2(r.x + r.w / 2.0, r.y + 44.0), 26.0, pal::AMBER, Align::Center, 0.1, t, 5.0, r.w - 30.0);
            text::draw_spaced_fit(
                &self.g,
                Face::Semi,
                tr("SET USB MODE TO MASS STORAGE"),
                vec2(r.x + r.w / 2.0, r.y + 72.0),
                12.0,
                pal::ICE,
                Align::Center,
                3.0,
                r.w - 30.0,
            );
            if let Some(p) = self.anchor_px(self.sel, Feature::Usb) {
                trace(p, vec2(r.x + r.w / 2.0, r.y + r.h), pal::AMBER, 1.0, t);
            }
        }
        if self.job.model.is_some() {
            self.model_panel(Rect::new(x0, 152.0, w, foot - 152.0), window(st, 0.0, 0.4));
        }
    }

    /// The install's question about the model: over the flash map, while
    /// nothing has been written. Pick one, have its keys tested (rockslop
    /// names the keys to press), or leave it to Rockbox's own guess.
    fn model_panel(&mut self, r: Rect, a: f32) {
        let t = self.time;
        // over the flash map: nothing of it shows through
        ui::fill_convex(&ui::chamfer(r, 14.0), Color::new(0.0, 0.0, 0.02, 0.96 * a));
        ui::panel(r, pal::AMBER, a);
        ui::header(&self.g, vec2(r.x + 22.0, r.y + 26.0), r.w - 44.0, tr("WHICH MODEL IS THIS?"), pal::AMBER, a, t);
        let (x, w) = (r.x + 22.0, r.w - 44.0);
        let mut y = r.y + 54.0;
        let say = |me: &Self, y: &mut f32, s: &str, size: f32, col: Color| {
            for l in ui::wrap(&me.g, Face::Mono, s, size, w).iter().take(6) {
                text::draw(&me.g, Face::Mono, l, vec2(x, *y), size, pal::alpha(col, a), Align::Left);
                *y += size + 5.0;
            }
        };
        let step = self.job.model.clone();
        let mut input = None;
        let mut key = None;
        let mut buttons: Vec<(String, Tone, ModelInput)> = Vec::new();
        match (step, self.job.keys) {
            // the key test: what to press, and the ways out
            (_, Some(k)) => {
                let (title, sub) = match k {
                    KeyStep::Rest(s) => (tr("HANDS OFF THE KEYS").to_string(), tf("rockslop reads the keys at rest first · {0} s", &[&s.to_string()])),
                    KeyStep::Ask(i, s) => (
                        tf("PRESS {0}", &[&tr(KEY_ASK[i])]),
                        tf("on the player, once, then let go: rockslop goes on when it sees it · {0} s", &[&s.to_string()]),
                    ),
                    _ => (String::new(), String::new()),
                };
                text::glitch_title(&self.g, &title, vec2(x, y + 16.0), 22.0, pal::ACID, Align::Left, 0.1, t, 5.0, w);
                y += 40.0;
                say(self, &mut y, &sub, 13.0, pal::ICE);
                // the first key asked for may be missing from the player: an answer
                if matches!(k, KeyStep::Ask(..)) {
                    key = Some([(tr("NOT ON THIS PLAYER"), KeyInput::NotOnPlayer), (tr("I PRESSED IT, NOTHING HAPPENED"), KeyInput::NothingSeen)]);
                }
            }
            (Some(ModelStep::Ask { models, failed, new }), None) => {
                let what = if failed {
                    tr("The key test couldn't tell. Choose the model yourself, or try the test again.")
                } else if new {
                    tr("rockslop hasn't seen this player's stock version. Which model is it? Point at one to see it, or have rockslop test its keys.")
                } else {
                    tr("This player's firmware doesn't say which model it is. Rockbox keeps the answer in the player's flash. Choose it yourself, or have rockslop test its keys.")
                };
                say(self, &mut y, what, 13.0, pal::ICE);
                y += 6.0;
                let touch = models.iter().any(|b| b.touch());
                for b in models {
                    buttons.push((tf("IT'S A {0}", &[&b.name()]), Tone::Secondary, ModelInput::Pick(b)));
                }
                if new && !touch {
                    buttons.push((tr("IT HAS A TOUCHSCREEN").to_string(), Tone::Secondary, ModelInput::Touch));
                }
                if new {
                    buttons.push((tr("NONE OF THESE").to_string(), Tone::Secondary, ModelInput::Other));
                }
                // (it doesn't tell the touchscreen players apart)
                if !touch {
                    buttons.push((tr("TEST ITS KEYS").to_string(), Tone::Secondary, ModelInput::Test));
                }
                if !new {
                    buttons.push((tr("LEAVE IT TO ROCKBOX").to_string(), Tone::Secondary, ModelInput::Leave));
                }
            }
            (Some(ModelStep::Looks { like: b, pick, leave }), None) => {
                say(self, &mut y, &tf("The keys look like a {0}. Is it?", &[&b.name()]), 15.0, pal::ACID);
                y += 6.0;
                buttons.push((tf("YES, A {0}", &[&b.name()]), Tone::Primary, ModelInput::Yes));
                // (the one picked first)
                let rest = self.job.model_choices.iter().filter(|o| Some(**o) != pick);
                for o in pick.iter().chain(rest).copied().collect::<Vec<_>>().iter().filter(|o| **o != b) {
                    buttons.push((tf("NO, IT'S A {0}", &[&o.name()]), Tone::Secondary, ModelInput::Pick(*o)));
                }
                if leave {
                    buttons.push((tr("LEAVE IT TO ROCKBOX").to_string(), Tone::Secondary, ModelInput::Leave));
                }
            }
            // a second install, and another model picked than the flag's
            (Some(ModelStep::Differs { had, pick }), None) => {
                say(self, &mut y, &tf("Rockbox on this player is set to the {0}, but you picked the {1}. Which is it?", &[&had.name(), &pick.name()]), 15.0, pal::ACID);
                y += 6.0;
                buttons.push((tf("IT'S A {0}", &[&pick.name()]), Tone::Primary, ModelInput::Pick(pick)));
                buttons.push((tf("IT'S A {0}", &[&had.name()]), Tone::Secondary, ModelInput::Pick(had)));
            }
            (None, None) => {}
        }
        // one under the other, as many as fit: two columns when they don't
        let bh = 34.0;
        let cols = if (r.y + r.h - y - 14.0) < buttons.len() as f32 * (bh + 8.0) { 2 } else { 1 };
        // a model's answer with what to know it by beside it, if there's room
        let marks = cols == 1 && w > 420.0 && buttons.iter().any(|b| matches!(b.2, ModelInput::Pick(_)));
        let bw = if marks { 230.0 } else { (w - 14.0 * (cols as f32 - 1.0)) / cols as f32 };
        self.job.look = None;
        for (n, (label, tone, m)) in buttons.into_iter().enumerate() {
            let (c, row) = (n % cols, n / cols);
            let rect = Rect::new(x + c as f32 * (bw + 14.0), y + row as f32 * (bh + 8.0), bw, bh);
            if let ModelInput::Pick(b) = m {
                if rect.contains(self.ui.mouse) {
                    self.job.look = Some(b);
                }
                if marks {
                    let at = vec2(rect.x + bw + 14.0, rect.y + bh / 2.0 + 4.0);
                    text::draw_fit(&self.g, Face::Mono, tr(rockslop::quiz::mark(b)), at, 12.0, pal::alpha(pal::ICE, a), Align::Left, w - bw - 14.0);
                }
            }
            if ui::button(&mut self.ui, &self.g, rect, &label, tone, a, true) {
                input = Some(m);
            }
        }
        if let Some(bs) = key {
            for (j, (label, k)) in bs.into_iter().enumerate() {
                let rect = Rect::new(x, y + 8.0 + j as f32 * (bh + 8.0), w.min(320.0), bh);
                if ui::button(&mut self.ui, &self.g, rect, label, Tone::Secondary, a, true) {
                    self.hub.key_input(k);
                }
            }
        }
        if let Some(m) = input {
            self.hub.model_input(m);
        }
    }

    /// Files in flight between the list and the player's card slot: each
    /// one written flies from its line in the list into the slot; each one
    /// read back flies out of the slot to its line, to be ticked off.
    fn file_flights(&self, list: Rect, start: usize, a: f32) {
        let Some(slot) = self.anchor_px(self.sel, Feature::Sd) else { return };
        let g = &self.g;
        let t = self.time;
        let files = &self.job.files;
        let fly = 0.7;
        let land = 0.45;
        for (idx, (n, _, ft, rb)) in files.iter().enumerate().rev().take(24) {
            let age = t - ft;
            if age < 0.0 || age > fly + land {
                continue;
            }
            let row = vec2(list.x - 8.0, list.y + 8.0 + idx.saturating_sub(start) as f32 * 15.0);
            let (from, to) = if *rb { (slot, row) } else { (row, slot) };
            let c = if *rb { pal::ACID } else { ext_color(n) };
            if age < fly {
                let ctrl = vec2((from.x + to.x) / 2.0, from.y.min(to.y) - 110.0);
                let at = |u: f32| {
                    let v = 1.0 - u;
                    from * v * v + ctrl * 2.0 * v * u + to * u * u
                };
                let u = ease_in_out_cubic(age / fly);
                for k in 1..5 {
                    let p = at((u - k as f32 * 0.035).max(0.0));
                    draw_circle(p.x, p.y, 2.0 - k as f32 * 0.3, pal::alpha(c, (0.5 - k as f32 * 0.1) * a));
                }
                let p = at(u);
                let label = n.rsplit('.').next().unwrap_or("").to_uppercase();
                // small at the slot, full size at the list
                let sc = if *rb { 0.55 + 0.45 * u } else { 1.0 - 0.45 * u };
                let fade = 1.0 - clamp01((u - 0.88) / 0.12);
                let tw = text::measure(g, Face::Semi, &label, 8.0 * sc).x;
                let pr = Rect::new(p.x - tw / 2.0 - 5.0 * sc, p.y - 7.0 * sc, tw + 10.0 * sc, 14.0 * sc);
                ui::fill_convex(&ui::chamfer(pr, 3.0 * sc), Color::new(0.0, 0.02, 0.04, 0.85 * fade * a));
                ui::polyline(&ui::chamfer(pr, 3.0 * sc), 1.0, pal::alpha(c, fade * a), true);
                text::draw(g, Face::Semi, &label, vec2(p.x, p.y + 3.0 * sc), 8.0 * sc, pal::alpha(pal::mix(c, pal::WHITE, 0.4), fade * a), Align::Center);
            } else {
                // it lands: a ring, and a few sparks
                let s = (age - fly) / land;
                let lc = pal::alpha(pal::mix(if *rb { pal::ACID } else { pal::TEAL }, pal::WHITE, 0.5), (1.0 - s) * a);
                draw_circle_lines(to.x, to.y, 3.0 + s * 14.0, 1.2, lc);
                for d in 0..4 {
                    let ang = d as f32 * 1.57 + (idx % 7) as f32;
                    let p = to + Vec2::from_angle(ang) * (4.0 + s * 20.0);
                    draw_circle(p.x, p.y, 1.3, lc);
                }
            }
        }
    }

    /// The SD sync as the player's card, magnified, filling up: its level
    /// rises with the bytes; then a beam sweeps it while every file is read
    /// back and hashed, and it turns green from the bottom up.
    fn sd_panel(&self, r: Rect, a: f32) {
        let g = &self.g;
        let t = self.time;
        let job = &self.job;
        let sv = &job.sync;
        let (files, bytes) = self.pkg.as_ref().map(|p| (p.files, p.card)).unwrap_or((0, 0));
        let files = files.max(sv.written + sv.same);
        let done = matches!(job.phase, Some(Phase::Eject | Phase::Done));
        let verified = if done {
            1.0
        } else if sv.readback {
            clamp01((job.progress - 0.7) / 0.3)
        } else {
            0.0
        };
        let stage = if job.need_card {
            tr("NO CARD").to_string()
        } else if done {
            tr("EJECT").to_string()
        } else if sv.readback {
            format!("{}  //  SHA-256", tr("READ BACK"))
        } else if sv.started.is_some() {
            tr("WRITE").to_string()
        } else {
            tr("MOUNT").to_string()
        };
        ui::panel(r, pal::TEAL, a);
        ui::header(g, vec2(r.x + 22.0, r.y + 26.0), r.w - 44.0, &format!("{}  //  {stage}", tr("SD CARD")), pal::TEAL, a, t);

        // the card, a microSD seen from its contact side: 11 x 15 mm, the
        // contacts on the narrow end at the top, a step out to full width
        let ch = (r.h - 62.0).min(200.0);
        let cw = ch * 11.0 / 15.0;
        let cr = Rect::new(r.x + 32.0, r.y + 44.0, cw, ch);
        let narrow = cr.x + cw * 0.87;
        let (step0, step1) = (cr.y + ch * 0.33, cr.y + ch * 0.41);
        let outline = [
            vec2(cr.x, cr.y),
            vec2(narrow, cr.y),
            vec2(narrow, step0),
            vec2(cr.x + cw, step1),
            vec2(cr.x + cw, cr.y + ch),
            vec2(cr.x, cr.y + ch),
        ];
        let pulse = (-(t - sv.last) * 7.0).exp();
        let dark = Color::new(0.0, 0.025, 0.035, 0.75 * a);
        ui::fill_convex(&[outline[0], outline[1], outline[2], vec2(cr.x, step0)], dark);
        ui::fill_convex(&[vec2(cr.x, step0), outline[2], outline[3], outline[4], outline[5]], dark);
        let edge = if job.need_card {
            pal::alpha(pal::AMBER, a * (0.35 + 0.65 * (0.5 + 0.5 * (t * 4.0).sin())))
        } else {
            pal::alpha(pal::mix(pal::TEAL, pal::WHITE, 0.15 + 0.4 * pulse), a)
        };
        ui::polyline(&outline, 1.6, edge, true);
        let pins = 8;
        let pw = (narrow - cr.x - 12.0) / pins as f32;
        for k in 0..pins {
            let lit = pulse * (0.55 + 0.45 * (k as f32 * 1.7 + t * 23.0).sin().abs());
            let c = pal::mix(pal::scale(pal::TEAL, 0.4), pal::WHITE, lit);
            draw_rectangle(cr.x + 8.0 + k as f32 * pw, cr.y + 7.0, pw * 0.62, ch * 0.17, pal::alpha(c, a * (0.55 + 0.45 * lit)));
        }
        // grip ridge at the far end
        ui::line(vec2(cr.x + 6.0, cr.y + ch - 7.0), vec2(cr.x + cw - 6.0, cr.y + ch - 7.0), 1.0, pal::alpha(pal::TEAL, 0.4 * a));

        // its contents, as a liquid level with a wavy top; the strip right
        // of the narrow part only fills below the step
        let fi = Rect::new(cr.x + 8.0, cr.y + ch * 0.25, cw - 16.0, ch * 0.75 - 12.0);
        let bottom = fi.y + fi.h;
        let surf = bottom - fi.h * sv.level;
        let amp = if sv.level > 0.002 && sv.level < 0.995 { 1.5 + 3.5 * pulse } else { 0.0 };
        let ceiling = |x: f32| if x > narrow - 7.0 { step1 + 6.0 } else { fi.y };
        let wave = |x: f32| (surf + amp * ((x - fi.x) * 0.09 + t * 3.1).sin()).max(ceiling(x));
        let cols = 30;
        let colw = fi.w / cols as f32;
        let vtop = bottom - (bottom - surf) * verified;
        for k in 0..cols {
            let x = fi.x + k as f32 * colw;
            let top = wave(x + colw).max(wave(x));
            if top < bottom {
                draw_rectangle(x, top, colw + 0.4, bottom - top, pal::alpha(pal::TEAL, 0.2 * a));
                let vt = vtop.max(top);
                if verified > 0.0 && vt < bottom {
                    draw_rectangle(x, vt, colw + 0.4, bottom - vt, pal::alpha(pal::ACID, 0.26 * a));
                }
            }
        }
        let mut y = bottom - 3.0;
        while y > surf + amp + 1.0 {
            let right = if y < step1 + 6.0 { narrow - 7.0 } else { fi.x + fi.w };
            ui::line(vec2(fi.x, y), vec2(right, y), 1.0, Color::new(0.0, 0.0, 0.02, 0.3 * a));
            y -= 4.0;
        }
        if sv.level > 0.002 {
            let pts: Vec<Vec2> = (0..=cols).map(|k| fi.x + k as f32 * colw).map(|x| vec2(x, wave(x))).collect();
            let sc = if verified >= 1.0 { pal::ACID } else { pal::mix(pal::TEAL, pal::WHITE, 0.2 + 0.5 * pulse) };
            ui::polyline(&pts, 1.6, pal::alpha(sc, a), false);
        }
        // bits rising through it
        if bottom - surf > 12.0 {
            for k in 0..16u32 {
                let h = hash32(k * 7919 + 13);
                let x = fi.x + 5.0 + (h % 1000) as f32 / 1000.0 * (narrow - fi.x - 14.0);
                let speed = 12.0 + ((h >> 10) % 30) as f32;
                let y = bottom - 2.0 - (t * speed + ((h >> 4) % 200) as f32) % (bottom - surf - 2.0);
                let fade = clamp01((y - surf) / 16.0);
                let bit = if (h >> 3) & 1 == 0 { "0" } else { "1" };
                text::draw(
                    g,
                    Face::Mono,
                    bit,
                    vec2(x, y),
                    9.0,
                    pal::alpha(pal::mix(pal::TEAL, pal::ACID, verified), 0.5 * fade * a),
                    Align::Center,
                );
            }
        }
        // read back: a beam sweeps the card
        if sv.readback && !done {
            let k = (t * 0.9) % 2.0;
            let y = cr.y + 4.0 + (ch - 8.0) * if k > 1.0 { 2.0 - k } else { k };
            let right = if y < step0 {
                narrow
            } else if y < step1 {
                narrow + (cr.x + cw - narrow) * (y - step0) / (step1 - step0)
            } else {
                cr.x + cw
            };
            ui::line(vec2(cr.x + 3.0, y), vec2(right - 3.0, y), 7.0, pal::alpha(pal::ACID, 0.15 * a));
            ui::line(vec2(cr.x + 3.0, y), vec2(right - 3.0, y), 1.8, pal::alpha(pal::ACID, 0.9 * a));
        }

        // it's the player's card, magnified: lines back to its slot
        if let Some(slot) = self.anchor_px(self.sel, Feature::Sd) {
            let c = pal::alpha(pal::TEAL, (0.18 + 0.3 * pulse) * a);
            for corner in [vec2(cr.x, cr.y), vec2(cr.x, cr.y + ch)] {
                let n = ((corner - slot).length() / 9.0) as usize;
                for k in (0..n).step_by(2) {
                    let (u0, u1) = (k as f32 / n as f32, (k + 1) as f32 / n as f32);
                    ui::line(slot.lerp(corner, u0), slot.lerp(corner, u1), 1.0, c);
                }
            }
            draw_circle_lines(slot.x, slot.y, 6.0 + 3.0 * pulse, 1.0, c);
        }

        // numbers
        let sx = cr.x + cw + 40.0;
        let sw = r.x + r.w - 24.0 - sx;
        let rate = sv.rate.last().copied().unwrap_or(0.0);
        let eta = match sv.started {
            _ if done => "00:00".to_string(),
            Some(t0) if job.progress > 0.02 => {
                let e = (t - t0) * (1.0 - job.progress) / job.progress;
                format!("{:02}:{:02}", (e / 60.0) as u32, e as u32 % 60)
            }
            _ => "--:--".to_string(),
        };
        let shown_files = if sv.readback || done { (verified * files as f32).round() as usize } else { sv.written + sv.same };
        let rows = [
            (if sv.readback || done { tr("CHECKED") } else { tr("FILES") }, format!("{shown_files} / {files}")),
            (tr("DATA"), format!("{} / {}", mib((bytes as f32 * sv.level) as u64), mib(bytes))),
            (tr("RATE"), if sv.rate.is_empty() { "--".to_string() } else { rate_txt(rate) }),
            (tr("ETA"), eta),
        ];
        let kw = key_column(g, &[tr("CHECKED"), tr("FILES"), tr("DATA"), tr("RATE"), tr("ETA")], 10.0, 74.0, sw * 0.4);
        let mut y = r.y + 66.0;
        for (k, (l, v)) in rows.iter().enumerate() {
            text::draw_fit(g, Face::Mono, l, vec2(sx, y), 10.0, pal::alpha(pal::DIM, a), Align::Left, kw - 8.0);
            let c = if k == 0 && (sv.readback || done) { pal::ACID } else { pal::ICE };
            text::draw_spaced_fit(g, Face::Semi, v, vec2(sx + kw, y + 1.0), 14.0, pal::alpha(c, a), Align::Left, 1.5, sw - kw);
            y += 30.0;
        }
        // rate history beside RATE
        if sv.rate.len() > 1 {
            let hr = Rect::new(sx + kw + 126.0, r.y + 66.0 + 2.0 * 30.0 - 16.0, (sw - kw - 126.0).max(40.0), 20.0);
            let top = sv.rate.iter().copied().fold(1.0f32, f32::max);
            let bw = hr.w / 48.0;
            for (k, v) in sv.rate.iter().enumerate() {
                let h = (v / top).max(0.04) * hr.h;
                let x = hr.x + hr.w - (sv.rate.len() - k) as f32 * bw;
                draw_rectangle(x, hr.y + hr.h - h, bw * 0.7, h, pal::alpha(pal::TEAL, (0.35 + 0.65 * k as f32 / sv.rate.len() as f32) * a));
            }
        }
        // folders, each flashing as a file lands in it
        let mut x = sx;
        let mut y = r.y + r.h - 52.0;
        for (d, n, hit) in &sv.dirs {
            let txt = format!("{} {}", d.to_uppercase(), n);
            let w = text::measure(g, Face::Mono, &txt, 10.0).x + 14.0;
            if x + w > r.x + r.w - 22.0 {
                x = sx;
                y += 22.0;
                if y > r.y + r.h - 18.0 {
                    break;
                }
            }
            let fl = (-(t - hit) * 5.0).exp();
            let cr = Rect::new(x, y, w, 17.0);
            ui::fill_convex(&ui::chamfer(cr, 4.0), pal::alpha(pal::TEAL, 0.25 * fl * a));
            ui::polyline(&ui::chamfer(cr, 4.0), 1.0, pal::alpha(pal::mix(pal::scale(pal::TEAL, 0.5), pal::WHITE, fl * 0.6), a), true);
            text::draw(
                g,
                Face::Mono,
                &txt,
                vec2(x + 7.0, y + 12.5),
                10.0,
                pal::alpha(pal::mix(pal::scale(pal::TEAL, 0.9), pal::WHITE, fl), a),
                Align::Left,
            );
            x += w + 6.0;
        }
    }

    fn hud_complete(&mut self) {
        // the list of models is on top: nothing under it gets the pointer (nor
        // the list the click that opens it)
        let listing = self.repick_open || self.screen_open();
        let input = (self.ui.mouse, self.ui.pressed, self.ui.released);
        if listing {
            self.ui.hide_pointer();
        }
        let sz = self.g.size();
        let t = self.time;
        let st = self.screen_t;
        let restored = self.job.restoring;
        let stock = self.job.outcome.as_ref().is_some_and(|o| o.stock);
        // (the key check may have said another than the one picked)
        let flag_only = self.job.flag_only.map(|b| self.job.outcome.as_ref().and_then(|o| o.model).map_or(b, |f| f.board));
        let x0 = sz.x * 0.5;
        let w = (sz.x - x0 - 40.0).min(600.0);
        let ta = window(st, 0.0, 0.6);
        let title = if restored && stock {
            tr("STOCK RESTORED")
        } else if flag_only.is_some() {
            tr("MODEL SET")
        } else {
            tr("ACCESS GRANTED")
        };
        let ts = (w / 14.0).clamp(26.0, 46.0);
        let ty = 190.0;
        text::glitch_reveal(
            &self.g,
            title,
            ta * 1.3,
            21,
            vec2(x0, ty),
            ts,
            pal::ACID,
            Align::Left,
            0.06 + 0.5 * (1.0 - window(st, 0.0, 1.2)),
            t,
            ts * 0.18,
            sz.x - x0 - 40.0,
        );
        let sub = if restored && !stock {
            tr("It isn't a stock firmware rockslop knows: a newer version, or not stock at all.")
        } else if restored {
            tr("the player boots stock firmware again")
        } else if flag_only.is_some() {
            tr("the player starts again as the model you chose")
        } else {
            tr("rockbox is live on the player")
        };
        text::draw_fit(
            &self.g,
            Face::Mono,
            &text::decode(sub, window(st, 0.4, 0.6), t, 4),
            vec2(x0 + 2.0, ty + 32.0),
            14.0,
            pal::CYAN,
            Align::Left,
            sz.x - x0 - 40.0,
        );
        let o = self.job.outcome.clone().unwrap_or_default();
        let el = self.job.ended.unwrap_or(t) - self.job.started;
        let mut rows: Vec<(&str, String)> = Vec::new();
        if let Some(b) = &o.backup {
            rows.push((tr("BACKUP"), b.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
        }
        if let Some(b) = flag_only {
            rows.push((tr("MODEL"), b.name().to_string()));
        } else {
            rows.push((tr("FLASH"), tf("{0} sectors rewritten, checksummed", &[&self.job.written])));
        }
        if !restored && flag_only.is_none() {
            rows.push((
                tr("CARD"),
                if o.card {
                    tf("{0} files  \u{b7}  {1}  \u{b7}  read back OK", &[&o.files, &mib(o.bytes)])
                } else {
                    tr("not updated").to_string()
                },
            ));
            if o.restart {
                rows.push((tr("THEME"), tr("reset: restart the player before changing any setting").to_string()));
            }
            if self.kind() == Kind::Yp3 {
                rows.push((tr("MODEL"), o.model.map_or_else(|| tr("left to Rockbox's own guess").to_string(), |f| f.board.name().to_string())));
            }
        }
        rows.push((tr("TIME"), format!("{:02}:{:05.2}", (el / 60.0) as u32, el % 60.0)));
        // room for four rows, as it always had; a reset theme's and the
        // model's make it taller, and six sit a little closer. The model
        // alone: its two
        let step = if rows.len() > 5 { 24.0 } else { 28.0 };
        let n = if flag_only.is_some() { rows.len() } else { rows.len().max(4) };
        let r = Rect::new(x0, ty + 66.0, w, 74.0 + step * n as f32);
        let pa = window(st, 0.5, 0.5);
        ui::panel(r, pal::ACID, pa);
        ui::header(&self.g, vec2(r.x + 22.0, r.y + 28.0), r.w - 44.0, tr("SESSION"), pal::ACID, pa, t);
        let keys: Vec<&str> = rows.iter().map(|r| r.0).collect();
        let kw = key_column(&self.g, &keys, 11.0, 88.0, r.w * 0.4);
        for (k, (key, val)) in rows.iter().enumerate() {
            let ra = window(st, 0.7 + k as f32 * 0.12, 0.4);
            let y = r.y + 64.0 + k as f32 * step;
            text::draw_fit(&self.g, Face::Mono, key, vec2(r.x + 22.0, y), 11.0, pal::alpha(pal::DIM, ra), Align::Left, kw - 8.0);
            text::draw_fit(
                &self.g,
                Face::Mono,
                &text::decode(val, ra, t, k as u32),
                vec2(r.x + 22.0 + kw, y),
                13.0,
                pal::alpha(pal::ICE, ra),
                Align::Left,
                r.w - 44.0 - kw,
            );
        }
        let ba = window(st, 1.2, 0.5);
        // rockslop can't restart the YP4 family: how instead
        let mut extra = 0.0;
        if self.job.reader {
            text::draw_fit(&self.g, Face::Mono, tr("Put the card back in the player, then switch it on."), vec2(x0, r.y + r.h + 40.0), 12.0, pal::alpha(pal::AMBER, ba), Align::Left, w);
        } else if o.replug {
            let line = tr("Unplug the player, then hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more: it restarts into its firmware.");
            let lines = ui::wrap(&self.g, Face::Mono, line, 12.0, w);
            for (k, l) in lines.iter().take(3).enumerate() {
                text::draw(&self.g, Face::Mono, l, vec2(x0, r.y + r.h + 40.0 + k as f32 * 16.0), 12.0, pal::alpha(pal::AMBER, ba), Align::Left);
            }
            extra = (lines.len().min(3) - 1) as f32 * 16.0;
        } else {
            text::draw_spaced_fit(
                &self.g,
                Face::Semi,
                &if restored {
                    tr("UNPLUG TO FINISH").to_string()
                } else if flag_only.is_some() {
                    // (no card in this one)
                    tr("UNPLUG AND ROCK").to_string()
                } else {
                    format!("{}  //  {}", tr("EJECTED"), tr("UNPLUG AND ROCK"))
                },
                vec2(x0, r.y + r.h + 40.0),
                12.0,
                pal::alpha(pal::MAGENTA, ba),
                Align::Left,
                3.0,
                w,
            );
        }
        // the credits: the big one, rainbow-rimmed, with a fuse burning down
        // to when they roll by themselves
        let cr = Rect::new(x0, r.y + r.h + 62.0 + extra, w.min(450.0), 52.0);
        let rim = pal::mix(pal::mix(pal::MAGENTA, pal::CYAN, 0.5 + 0.5 * (t * 2.3).sin()), pal::AMBER, 0.5 + 0.5 * (t * 1.7).cos());
        let glow = 6.0 + 5.0 * self.beat + 3.0 * (t * 4.0).sin().abs();
        ui::polyline(&ui::chamfer(Rect::new(cr.x - glow, cr.y - glow * 0.6, cr.w + glow * 2.0, cr.h + glow * 1.2), 14.0), 1.4, pal::alpha(rim, ba * 0.8), true);
        if ui::button(&mut self.ui, &self.g, cr, tr("CREDITS"), Tone::Primary, ba, true) {
            self.go(Screen::Credits);
        }
        if self.credits_due {
            let fuse = clamp01(1.0 - (st - 1.0) / (CREDITS_AFTER - 1.0));
            let fy = cr.y + cr.h + 14.0;
            draw_rectangle(cr.x, fy, cr.w * fuse, 2.0, pal::alpha(rim, ba));
            draw_circle(cr.x + cr.w * fuse, fy + 1.0, 2.5 + 1.5 * (t * 20.0).sin().abs(), pal::alpha(pal::WHITE, ba));
        }
        let room = sz.x - x0 - 40.0;
        let again_w = ui::button_width(&self.g, tr("AGAIN"), 40.0).clamp(200.0, room);
        let stock_w = ui::button_width(&self.g, tr("RETURN TO STOCK"), 40.0).clamp(200.0, room);
        let by = cr.y + cr.h + 34.0;
        if ui::button(&mut self.ui, &self.g, Rect::new(x0, by, again_w, 40.0), tr("AGAIN"), Tone::Secondary, ba, true) {
            self.drop_pkg();
            self.go(Screen::Select);
        }
        let side = again_w + 20.0 + stock_w <= room;
        let sr = if side { Rect::new(x0 + again_w + 20.0, by, stock_w, 40.0) } else { Rect::new(x0, by + 54.0, stock_w, 40.0) };
        if !restored
            && ui::button(
                &mut self.ui,
                &self.g,
                sr,
                tr("RETURN TO STOCK"),
                Tone::Secondary,
                ba,
                true,
            )
        {
            self.done_to_stock();
        }
        // the firmware is the same for every model: another one rewrites
        // only the flag
        if !restored && self.kind() == Kind::Yp3 {
            let label = tr("WRONG MODEL? PICK ANOTHER");
            let pw = ui::button_width(&self.g, label, 40.0).clamp(200.0, room);
            let pr = Rect::new(x0, by + if side { 54.0 } else { 108.0 }, pw, 40.0);
            if ui::button(&mut self.ui, &self.g, pr, label, Tone::Secondary, ba, !self.repick_open) {
                self.repick_open = true;
            }
            // (nothing tested says which of the YP3-S and YP3-A it is, and
            // their screens look alike)
            if let Some(o) = self.other.filter(|_| !listing) {
                let line = tf("Do the arrow keys do the wrong thing? Then it's a {0}: pick that one.", &[&o.name()]);
                text::draw_fit(&self.g, Face::Mono, &line, vec2(x0, pr.y + pr.h + 22.0), 12.0, pal::alpha(pal::AMBER, ba), Align::Left, room);
            }
        }
        if listing {
            (self.ui.mouse, self.ui.pressed, self.ui.released) = input;
        }
        if listing && self.screen_open() {
            self.screen_panel(Rect::new(x0, 150.0, w, sz.y - 150.0 - 70.0), window(st, 0.4, 0.4));
        } else if listing {
            self.repick_panel(Rect::new(x0, 150.0, w, sz.y - 150.0 - 70.0), window(st, 0.0, 0.3));
        }
    }

    /// WRONG MODEL? PICK ANOTHER: which model; then the player is asked
    /// for in download mode, and only its model flag is rewritten.
    fn repick_panel(&mut self, r: Rect, a: f32) {
        ui::fill_convex(&ui::chamfer(r, 14.0), Color::new(0.0, 0.0, 0.02, 0.96 * a));
        ui::panel(r, pal::AMBER, a);
        ui::header(&self.g, vec2(r.x + 22.0, r.y + 26.0), r.w - 44.0, tr("WHICH MODEL IS IT?"), pal::AMBER, a, self.time);
        let (x, w) = (r.x + 22.0, r.w - 44.0);
        let mut y = r.y + 54.0;
        let models = if self.next_models.is_empty() { self.flag_models().into_iter().filter(|b| b.twin().is_none()).collect() } else { self.next_models.clone() };
        let say = if self.next_models.is_empty() {
            tr("The firmware is the same for every model: only the model Rockbox is told changes. rockslop needs the player in download mode for that, and rewrites nothing else.")
        } else {
            tr("Rockbox is set to the wrong model. Pick the one your player is: the likeliest is first. Only the model changes, and rockslop needs the player in download mode for that.")
        };
        for l in ui::wrap(&self.g, Face::Mono, say, 13.0, w).iter().take(5) {
            text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, a), Align::Left);
            y += 18.0;
        }
        y += 8.0;
        let mut chosen = None;
        for b in models {
            if ui::button(&mut self.ui, &self.g, Rect::new(x, y, w, 34.0), &tf("IT'S A {0}", &[&b.name()]), Tone::Secondary, a, true) {
                chosen = Some(b);
            }
            y += 42.0;
        }
        // after a wrong screen, the way out is here too
        if !self.next_models.is_empty() {
            if ui::button(&mut self.ui, &self.g, Rect::new(x, y, w, 34.0), tr("RETURN TO STOCK"), Tone::Secondary, a, true) {
                self.repick_open = false;
                self.next_models.clear();
                self.tried.clear();
                self.done_to_stock();
                return;
            }
            y += 42.0;
        }
        if ui::button(&mut self.ui, &self.g, Rect::new(x, y, w, 34.0), tr("CANCEL"), Tone::Secondary, a, true) {
            self.repick_open = false;
        }
        if let Some(b) = chosen {
            self.repicked(b);
        }
    }

    /// IT'S A ...: only the model flag, once the player is linked.
    fn repicked(&mut self, b: Board) {
        self.repick_open = false;
        self.next_models.clear();
        self.once_linked(self.flag_cmd(b));
    }

    /// RETURN TO STOCK on the complete screen: once the player is linked.
    fn done_to_stock(&mut self) {
        self.want_stock();
        self.go(Screen::Link);
    }

    /// RETRY: the same job again: a failed restore restores the same image,
    /// a failed flag is written; a flash is asked for on the payload screen.
    fn retry(&mut self) {
        self.forget();
        self.repick_open = false;
        self.to_stock = self.job.restoring;
        if let Some(b) = self.job.flag_only {
            self.once_linked(self.flag_cmd(b));
        } else if let Some(i) = self.job.image.clone() {
            self.once_linked(self.restore_as(i, self.job.unsummed));
        } else {
            self.go(Screen::Link);
        }
    }

    /// The flash is done and only the card failed: that alone again.
    fn card_only(&self) -> bool {
        !self.job.restoring && self.pkg.is_some() && matches!(self.job.phase, Some(Phase::Sync | Phase::Eject))
    }

    fn hud_fail(&mut self) {
        // the list of models is on top: nothing under it gets the pointer (nor
        // the list the click that opens it)
        let listing = self.repick_open;
        let input = (self.ui.mouse, self.ui.pressed, self.ui.released);
        if listing {
            self.ui.hide_pointer();
        }
        let sz = self.g.size();
        let t = self.time;
        let st = self.screen_t;
        let x0 = sz.x * 0.5;
        let w = (sz.x - x0 - 40.0).min(600.0);
        let ts = (w / 14.0).clamp(26.0, 46.0);
        text::glitch_title(
            &self.g,
            tr("ACCESS DENIED"),
            vec2(x0, 190.0),
            ts,
            pal::RED,
            Align::Left,
            0.2 + 0.6 * (1.0 - window(st, 0.0, 1.5)),
            t,
            ts * 0.18,
            sz.x - x0 - 40.0,
        );
        // what the failed job changed: the flash is checked before the
        // reboot, and the card is only reached after it
        let card_only = self.card_only();
        let suspect = self.job.error.as_deref().is_some_and(sdcard::card_fault);
        let sub = match self.job.phase {
            _ if suspect && card_only && !self.job.reader => {
                tr("the firmware is in flash and checked. Format the card FAT32 (copy off its files first) or put in another one, then SYNC THE CARD")
            }
            _ if suspect => tr("format this card FAT32 (copy off its files first) or try another one"),
            _ if card_only && !self.job.reader => {
                tr("the firmware is in flash and checked; the card was not fully updated. Leave the player plugged in, then SYNC THE CARD")
            }
            Some(Phase::Sync | Phase::Eject) => tr("the firmware is in flash and checked; the card was not fully updated"),
            _ if !self.job.touched => tr("nothing was written"),
            Some(Phase::Write) => tr("the flash was partly rewritten: a backup is safe on disk"),
            _ => tr("the flash was rewritten: a backup is safe on disk"),
        };
        // wrapped, not shrunk: the card-only line says what to do
        let lines = ui::wrap(&self.g, Face::Mono, sub, 14.0, sz.x - x0 - 40.0);
        for (k, l) in lines.iter().enumerate() {
            text::draw(&self.g, Face::Mono, &text::decode(l, window(st, 0.3, 0.6), t, 9), vec2(x0 + 2.0, 222.0 + k as f32 * 19.0), 14.0, pal::AMBER, Align::Left);
        }
        let e = self.job.error.clone().unwrap_or_default();
        let el = ui::wrap(&self.g, Face::Mono, &e, 13.0, w - 44.0);
        // with only the card to do, as tall as the error needs: the card's
        // buttons below may take four rows in a long language
        let eh = if card_only { (88.0 + el.len().min(8) as f32 * 18.0).clamp(140.0, 220.0) } else { 220.0 };
        let r = Rect::new(x0, 256.0 + lines.len().saturating_sub(1) as f32 * 19.0, w, eh);
        let pa = window(st, 0.4, 0.5);
        ui::panel(r, pal::RED, pa);
        ui::header(&self.g, vec2(r.x + 22.0, r.y + 28.0), r.w - 44.0, &fault_title(&e), pal::RED, pa, t);
        for (k, l) in el.iter().take(8).enumerate() {
            text::draw(&self.g, Face::Mono, l, vec2(r.x + 22.0, r.y + 62.0 + k as f32 * 18.0), 13.0, pal::alpha(pal::ICE, pa), Align::Left);
        }
        let ba = window(st, 0.8, 0.5);
        // a player rockslop doesn't know: nothing was written, it is still
        // in download mode, and the user may go ahead
        // or one with a known boot loader and another table (E303), or
        // with front keys Rockbox doesn't read (E309), or an MP230 whose
        // Up key isn't one's (E312)
        let unknown = !self.job.restoring && self.pkg.is_some() && ["E158", "E303", "E309", "E312", "E314"].iter().any(|c| e.starts_with(c));
        // or one no switch installs on, for want of room or of a Rockbox for
        // it: only triage
        let triage = unknown || ["E304", "E163", "E302", "E164", "E165", "E167"].iter().any(|c| e.starts_with(c));
        let mut by = r.y + r.h + 30.0;
        // BACK's x and y, and the next row's y, when the card buttons place it
        let mut back = None;
        if triage {
            // triage first; flashing it anyway is asked again
            let sw = ui::button_width(&self.g, tr("TRIAGE IT"), 48.0).clamp(240.0, w);
            if ui::button(&mut self.ui, &self.g, Rect::new(x0, by, sw, 48.0), tr("TRIAGE IT"), Tone::Primary, ba, true) {
                self.triage_linked();
            }
            let aw = ui::button_width(&self.g, tr("FLASH ANYWAY"), 40.0).clamp(160.0, (w - sw - 16.0).max(160.0));
            if unknown && ui::button(&mut self.ui, &self.g, Rect::new(x0 + sw + 16.0, by + 4.0, aw, 40.0), tr("FLASH ANYWAY"), Tone::Secondary, ba, true) {
                self.ask_sure();
            }
            by += 64.0;
        }
        if card_only {
            let sw = ui::button_width(&self.g, tr("SYNC THE CARD"), 48.0).clamp(240.0, w);
            if ui::button(&mut self.ui, &self.g, Rect::new(x0, by, sw, 48.0), tr("SYNC THE CARD"), Tone::Primary, ba, true) {
                if self.job.reader {
                    self.open_reader();
                } else {
                    self.start_sync();
                }
            }
            // beside it, flowing onto the next row when the row is full:
            // the card in a card reader instead, past Rockbox's USB disk
            // (rockbox issues 27 and 28's card errors came through it); and
            // for a card Rockbox can't read (exFAT), or one to format before
            // another go, how to format one FAT32
            let mut x = x0 + sw + 16.0;
            let reader = (!self.job.reader).then(|| tr("USE A CARD READER").to_string());
            let guide = (e.starts_with("E511") || suspect).then(|| format!("{} \u{2197}", tr("FAT32 GUIDE")));
            for (k, label) in [reader, guide].into_iter().enumerate() {
                let Some(label) = label else { continue };
                let bw = ui::button_width(&self.g, &label, 48.0).max(200.0);
                if x + bw > x0 + w {
                    by += 64.0;
                    x = x0;
                }
                if ui::button(&mut self.ui, &self.g, Rect::new(x, by, bw, 48.0), &label, Tone::Secondary, ba, true) {
                    match k {
                        0 => self.open_reader(),
                        _ => credits::open_url(rockslop::device::sdcard::FAT32_GUIDE),
                    }
                }
                x += bw + 16.0;
            }
            // BACK flows on after them: where long labels take a row each,
            // a row of its own would push the last row off the screen
            back = Some(if x + 140.0 > x0 + w { (x0, by + 64.0, by + 120.0) } else { (x, by + 4.0, by + 64.0) });
        }
        let rh = if card_only || triage { 40.0 } else { 48.0 };
        let tone = if triage { Tone::Secondary } else { Tone::Primary };
        // with only the card to do, SYNC THE CARD is the retry: the whole
        // job again would want download mode for a flash that's done
        let (back_x, back_y, next_y) = back.unwrap_or((x0 + 200.0, by, by + rh + 16.0));
        if !card_only && ui::button(&mut self.ui, &self.g, Rect::new(x0, by, 180.0, rh), tr("RETRY"), tone, ba, true) {
            self.retry();
        }
        if ui::button(&mut self.ui, &self.g, Rect::new(back_x, back_y, 140.0, rh), tr("BACK"), Tone::Secondary, ba, true) {
            self.go(Screen::Select);
        }
        self.copy_button(Rect::new(x0, next_y, 220.0, 38.0), &e, ba);
        let bw = ui::button_width(&self.g, tr("REPORT A BUG"), 38.0).clamp(180.0, (w - 240.0).max(180.0));
        if ui::button(&mut self.ui, &self.g, Rect::new(x0 + 240.0, next_y, bw, 38.0), tr("REPORT A BUG"), Tone::Bright, ba, true) {
            self.report_bug();
        }
        // a flag that failed (one this player can't take, say): another
        if self.job.flag_only.is_some() {
            let label = tr("WRONG MODEL? PICK ANOTHER");
            let pw = ui::button_width(&self.g, label, 38.0).clamp(200.0, w);
            if ui::button(&mut self.ui, &self.g, Rect::new(x0, next_y + 52.0, pw, 38.0), label, Tone::Secondary, ba, !self.repick_open) {
                self.repick_open = true;
            }
        }
        if listing {
            (self.ui.mouse, self.ui.pressed, self.ui.released) = input;
            self.repick_panel(Rect::new(x0, 150.0, w, sz.y - 150.0 - 70.0), window(st, 0.0, 0.3));
        }
    }
}

// ---------------------------------------------------------------- bits

/// Which of `len` rows a panel with room for `fit` shows, from `at` on, and
/// how many it doesn't: those take a row to say so.
fn stock_page(len: usize, fit: usize, at: usize) -> (std::ops::Range<usize>, usize) {
    if len <= fit.max(1) {
        return (0..len, 0);
    }
    let per = fit.saturating_sub(1).max(1);
    let at = if at < len { at } else { 0 };
    let end = (at + per).min(len);
    (at..end, len - (end - at))
}

/// A backup for a list: its date and time (UTC), and its size.
fn stock_line(b: &Backup) -> String {
    let d = |r| b.stamp.get(r).unwrap_or_default();
    let size = std::fs::metadata(&b.path).map_or(0, |m| m.len());
    format!("{}-{}-{} {}:{} UTC  \u{b7}  {}", d(0..4), d(4..6), d(6..8), d(9..11), d(11..13), mib(size))
}

/// A package file opened and every member checked, with progress on `tx`.
fn check_package(p: &Path, tx: &Sender<PkgMsg>) -> Result<Package, String> {
    let mut pkg = Package::open(p)?;
    let tx2 = tx.clone();
    pkg.verify(move |f, s| {
        let _ = tx2.send(PkgMsg::Progress(f, s.to_string()));
    })?;
    Ok(pkg)
}

/// The simulator's package check: a show, then `load_package`'s stand-in.
fn demo_check(tx: &Sender<PkgMsg>, kind: Kind) {
    for i in 0..=30 {
        let _ = tx.send(PkgMsg::Progress(i as f32 / 30.0, format!("card/.rockbox/rocks/{:03}.rock", i * 7)));
        std::thread::sleep(std::time::Duration::from_millis(45));
    }
    let _ = tx.send(PkgMsg::Done(Err(format!("demo:{}", kind.id()))));
}

/// The simulator's releases: a few for each player.
fn demo_releases() -> List {
    let tags = [("d0ca50f732-261121", "2026-11-21", false), ("8d1c2f7a11-261119", "2026-11-19", false), ("5e0dc34b90-261117", "2026-11-17", true), ("c04bf1f2e3-261112", "2026-11-12", false)];
    let releases = tags
        .iter()
        .enumerate()
        .map(|(i, &(tag, date, prerelease))| Release {
            id: 100 - i as u64,
            tag: tag.into(),
            date: date.into(),
            prerelease,
            only: None,
            assets: ["yp3", "yp3access", "ts17", "ts28", "yp4", "m7", "d30"]
                .iter()
                .map(|k| Asset { name: format!("rockbox-{k}-{tag}.tar.xz"), url: String::new(), size: 34_212_864 - i as u64 * 411_000, sha256: None })
                .collect(),
        })
        .collect();
    List { releases, stale: None }
}

fn permission_hint() -> &'static str {
    if cfg!(target_os = "linux") {
        tr("no permission: install the udev rule (see README)")
    } else if cfg!(target_os = "macos") {
        tr("macOS: run rockslop with sudo to take the device")
    } else {
        tr("install the WinUSB driver for it (Zadig)")
    }
}

/// A board, or the boards it may be ("YP3-S / YP3-A"), for the GUI.
fn board_label(id: &Ident) -> String {
    match id.boards.as_slice() {
        [] => tr("UNKNOWN PLAYER").to_string(),
        b => b.iter().map(|b| b.name()).collect::<Vec<_>>().join(" / "),
    }
}

/// The select screen's two columns: the list of models (with the quiz
/// under it) on the left, the model's ID card on the right; the model
/// itself turns between them.
fn select_layout(sz: Vec2) -> (Rect, Rect) {
    let lw = (sz.x * 0.28).clamp(300.0, 380.0);
    let cw = (sz.x * 0.34).clamp(380.0, 470.0);
    (Rect::new(44.0, 136.0, lw, sz.y - 136.0), Rect::new(sz.x - 40.0 - cw, 112.0, cw, sz.y - 200.0))
}

/// "sold as AGPTEK M7": the brand a player is sold under, if it has one.
fn sold_as(brand: Option<&str>) -> Option<String> {
    brand.map(|b| tf("sold as {0}", &[&b]))
}

/// The fault panel's title: FAULT, and the error's number if it has one.

fn fault_title(e: &str) -> String {
    match i18n::code(e) {
        Some(c) => format!("{}  //  {c}", tr("FAULT")),
        None => tr("FAULT").to_string(),
    }
}

/// A key column as wide as its longest label (within `min..max`).
fn key_column(g: &Gfx, keys: &[&str], size: f32, min: f32, max: f32) -> f32 {
    let w = keys.iter().map(|k| text::measure(g, Face::Mono, k, size).x).fold(0.0, f32::max) + 14.0;
    w.clamp(min, max.max(min))
}

fn sect_label(s: Sect) -> &'static str {
    match s {
        Sect::Protected => tr("LOCKED"),
        Sect::Same => tr("SAME"),
        Sect::Read => tr("READ"),
        Sect::Erase => tr("ERASE"),
        Sect::Good => tr("WRITTEN"),
        Sect::Bad => tr("BAD"),
        _ => "",
    }
}

/// The folder a card file counts toward in the sync panel: the top level
/// under .rockbox, or the plugin category under rocks/.
fn card_dir(path: &str) -> String {
    let rel = path.strip_prefix(".rockbox/").unwrap_or(path);
    let mut parts = rel.split('/');
    let first = parts.next().unwrap_or("");
    match (first, parts.next(), parts.next()) {
        ("rocks", Some(cat), Some(_)) => cat.to_string(),
        (d, Some(_), _) => d.to_string(),
        _ => "root".to_string(),
    }
}

/// A colour per kind of card file, for the packets and the file list.
fn ext_color(path: &str) -> Color {
    match path.rsplit('.').next().unwrap_or("") {
        "rock" | "ovl" => pal::MAGENTA,
        "codec" => pal::CYAN,
        "fnt" => pal::AMBER,
        "lng" => pal::VIOLET,
        "bmp" => pal::NAVY,
        _ => pal::TEAL,
    }
}

fn rate_txt(b: f32) -> String {
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MiB/s", b / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KiB/s", b / 1024.0)
    }
}

fn hash32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

fn shorten(s: &str, n: usize) -> String {
    let c = s.chars().count();
    if c <= n {
        s.to_string()
    } else {
        let tail: String = s.chars().skip(c - (n - 1)).collect();
        format!("~{tail}")
    }
}

fn check(p: Vec2, c: Color, a: f32) {
    ui::polyline(&[p + vec2(-5.0, 0.0), p + vec2(-1.5, 3.5), p + vec2(5.0, -4.0)], 2.0, pal::alpha(c, a), false);
}

fn cross(p: Vec2, c: Color, a: f32) {
    ui::line(p + vec2(-4.0, -4.0), p + vec2(4.0, 4.0), 2.0, pal::alpha(c, a));
    ui::line(p + vec2(-4.0, 4.0), p + vec2(4.0, -4.0), 2.0, pal::alpha(c, a));
}

/// A radar sweeping round `c`, with a blip on it once something's there.
fn radar(c: Vec2, rad: f32, col: Color, blip: bool, a: f32, t: f32) {
    ui::ring(c, rad, 1.2, pal::alpha(col, 0.6 * a), 48);
    ui::ring(c, rad * 0.62, 1.0, pal::alpha(col, 0.35 * a), 40);
    ui::ring(c, rad * 0.25, 1.0, pal::alpha(col, 0.35 * a), 24);
    let ang = t * 3.2;
    for k in 0..14 {
        let aa = ang - k as f32 * 0.06;
        ui::line(c, c + Vec2::from_angle(aa) * rad, 1.6, pal::alpha(col, (1.0 - k as f32 / 14.0) * 0.6 * a));
    }
    if blip {
        let p = c + Vec2::from_angle(1.1) * rad * 0.55;
        let pulse = (t * 3.0) % 1.0;
        draw_circle(p.x, p.y, 3.5, pal::alpha(col, a));
        ui::ring(p, 4.0 + pulse * 12.0, 1.2, pal::alpha(col, (1.0 - pulse) * a), 20);
    }
}



/// Yaw and pitch that show the card slot: `turn` round toward its side,
/// or for a slot on top, a little round and the top tipped toward the
/// camera (`pitch` otherwise).
fn slot_view(p: &Player, turn: f32, pitch: f32) -> (f32, f32) {
    match p.anchor(Feature::Sd).map(|a| a.normal) {
        Some(n) if n.y > 0.5 => (turn * 0.3, pitch + 0.45),
        Some(n) if n.x > 0.5 => (-turn, pitch),
        _ => (turn, pitch),
    }
}

/// Yaw and pitch that show an anchor to the camera: a three-quarter view
/// of a side, the back square on, or the bottom (top) tipped up (down). The yaw is the
/// turn nearest `cur`, so the player takes the short way round.
fn aim_at(an: model::Anchor, cur: f32) -> (f32, f32) {
    let n = an.normal;
    let (yaw, pitch) = if n.y < -0.5 {
        (-0.4 * an.pos.x.clamp(-1.0, 1.0), -0.5)
    } else if n.y > 0.5 {
        (-0.4 * an.pos.x.clamp(-1.0, 1.0), 0.55)
    } else {
        let full = (-n.x).atan2(n.z);
        (if n.x.abs() > 0.5 { full * 0.62 } else { full }, 0.12)
    };
    (yaw + ((cur - yaw) / TAU).round() * TAU, pitch)
}

/// The payload screen's warning for a player rockslop doesn't know: loud,
/// in `r` (as much of it as it needs).
fn bad_idea(g: &Gfx, r: Rect, kind: Kind, a: f32, t: f32) {
    let why = tf(
        "rockslop doesn't know this {0}-family player: it may be another model that only looks the same. This firmware may not start on it. The backup is taken first, and download mode should still bring it back.",
        &[&kind.name()],
    );
    let triage = tr("TRIAGE IT reads the player without writing anything, for a bug report: that's how its own Rockbox gets made.");
    let tw = r.w - 28.0;
    let (lines, more) = (ui::wrap(g, Face::Mono, &why, 11.0, tw), ui::wrap(g, Face::Mono, triage, 11.0, tw));
    let wr = Rect::new(r.x, r.y, r.w, (86.0 + (lines.len() + more.len()) as f32 * 14.0 + 8.0).min(r.h));
    let pulse = 0.6 + 0.4 * (t * 5.0).sin().abs();
    ui::panel(wr, pal::RED, a * pulse);
    ui::hazard(Rect::new(wr.x + 10.0, wr.y + 8.0, wr.w - 20.0, 5.0), t * 16.0, a * 0.8);
    text::glitch_title(g, tr("THIS IS A BAD IDEA"), vec2(wr.x + 14.0, wr.y + 36.0), 20.0, pal::RED, Align::Left, 0.1, t, 4.0, tw);
    text::draw_fit(g, Face::Semi, tr("it probably won't work"), vec2(wr.x + 14.0, wr.y + 56.0), 13.0, pal::alpha(pal::AMBER, a), Align::Left, tw);
    let rows = ((wr.h - 74.0) / 14.0).max(1.0) as usize;
    let all = lines.iter().map(|l| (l, pal::ICE)).chain(more.iter().map(|l| (l, pal::ACID)));
    for (k, (l, c)) in all.take(rows).enumerate() {
        // a gap before the triage line
        let gap = if k >= lines.len() { 6.0 } else { 0.0 };
        text::draw(g, Face::Mono, l, vec2(wr.x + 14.0, wr.y + 76.0 + gap + k as f32 * 14.0), 11.0, pal::alpha(c, a), Align::Left);
    }
}

/// The epilepsy warning, under the players' feet on the boot screen. It
/// holds still: no decoding, no glitch, stripes that don't slide.
fn epilepsy(g: &Gfx, sz: Vec2, a: f32) {
    if a <= 0.0 {
        return;
    }
    let (head, joke) = (tr("EPILEPSY WARNING"), tr("It's a flasher. It flashes."));
    let room = sz.x - 440.0;
    let (hs, hsp) = text::fit(g, Face::Semi, head, 15.0, 3.0, room - 64.0);
    let hw = text::spaced_width(g, Face::Semi, head, hs, hsp) + 30.0;
    let (js, jsp) = text::fit(g, Face::Mono, joke, 12.5, 1.0, room - 34.0);
    let jw = text::spaced_width(g, Face::Mono, joke, js, jsp);
    let w = hw.max(jw) + 34.0;
    let r = ui::unfold(Rect::new((sz.x - w) / 2.0, sz.y - 106.0, w, 80.0), a);
    let pts = ui::chamfer(r, 10.0);
    ui::fill_convex(&pts, Color::new(0.012, 0.01, 0.03, 0.86 * a));
    ui::polyline(&pts, 1.2, pal::alpha(pal::scale(pal::AMBER, 0.7), a), true);
    ui::hazard(Rect::new(r.x + 12.0, r.y + 7.0, r.w - 19.0, 6.0), 0.0, a * 0.8);
    // the words come once the box is open
    let a = a * a;
    let x = r.x + (r.w - hw) / 2.0;
    ui::warning(vec2(x + 9.0, r.y + 33.0), 16.0, pal::alpha(pal::AMBER, a));
    text::draw_spaced(g, Face::Semi, head, vec2(x + 30.0, r.y + 39.0), hs, pal::alpha(pal::AMBER, a), Align::Left, hsp);
    // magenta with some green in it, so it holds together in the colour split
    let jc = pal::mix(pal::MAGENTA, pal::ICE, 0.45);
    text::draw_spaced(g, Face::Mono, joke, vec2(r.x + r.w / 2.0, r.y + 64.0), js, pal::alpha(jc, a), Align::Center, jsp);
}


/// A line from a HUD element to a point on the model, with packets
/// running along it towards the model.
fn trace(anchor: Vec2, from: Vec2, c: Color, t: f32, time: f32) {
    if t <= 0.0 {
        return;
    }
    let elbow = vec2(from.x - 30.0, from.y);
    let pts = [from, elbow, anchor];
    let l0 = from.distance(elbow);
    let l1 = elbow.distance(anchor);
    let total = l0 + l1;
    let shown = total * ease_out_cubic(t);
    let at = |d: f32| if d < l0 { from.lerp(elbow, d / l0.max(0.01)) } else { elbow.lerp(anchor, ((d - l0) / l1.max(0.01)).min(1.0)) };
    let end = at(shown);
    ui::line(pts[0], if shown < l0 { end } else { elbow }, 1.4, pal::alpha(c, 0.9));
    if shown > l0 {
        ui::line(elbow, end, 1.4, pal::alpha(c, 0.9));
    }
    for k in 0..3 {
        let d = ((time * 0.8 + k as f32 / 3.0) % 1.0) * shown;
        let p = at(d);
        draw_circle(p.x, p.y, 2.2, pal::mix(c, pal::WHITE, 0.5));
    }
    if t >= 1.0 {
        let ph = (time * 1.3) % 1.0;
        ui::ring(anchor, 5.0, 1.6, c, 18);
        ui::ring(anchor, 7.0 + ph * 16.0, 1.2, pal::alpha(c, 1.0 - ph), 28);
        draw_circle(anchor.x, anchor.y, 2.0, pal::WHITE);
    }
    draw_rectangle(from.x - 3.0, from.y - 3.0, 6.0, 6.0, c);
}

/// The player's whole flash as one bar: locked regions, what the package
/// writes, what stays.
fn layout_bar(g: &Gfx, r: Rect, kind: Kind, segs: &[(u32, u32)], a: f32, time: f32) {
    use rockslop::device::{sl6806, ts17, yp3};
    if a <= 0.0 {
        return;
    }
    let (size, wr) = match kind {
        Kind::Yp3 => (yp3::FLASH_SIZE, yp3::WRITABLE),
        Kind::Ts17 => (ts17::FLASH_SIZE, ts17::WRITABLE),
        Kind::Yp4 => (sl6806::FLASH_SIZE, sl6806::WRITABLE),
    };
    let bar = Rect::new(r.x, r.y + 12.0, r.w, 14.0);
    let x = |off: u32| bar.x + bar.w * off as f32 / size as f32;
    text::draw(g, Face::Mono, tr("LAYOUT"), vec2(r.x, r.y + 2.0), 11.0, pal::alpha(pal::DIM, a), Align::Left);
    let grow = ease_out_cubic(a);
    draw_rectangle(bar.x, bar.y, bar.w * grow, bar.h, pal::alpha(pal::scale(pal::TEAL, 0.22), a));
    // locked: hatched
    for (lo, hi) in [(0, wr.0), (wr.1, size)] {
        let (x0, x1) = (x(lo), x(hi));
        draw_rectangle(x0, bar.y, (x1 - x0) * grow, bar.h, pal::alpha(pal::scale(pal::VIOLET, 0.35), a));
        let mut hx = x0;
        while hx < x1 {
            ui::line(vec2(hx, bar.y + bar.h), vec2((hx + 6.0).min(x1), bar.y), 1.0, pal::alpha(pal::VIOLET, a));
            hx += 5.0;
        }
    }
    for &(off, len) in segs {
        let (x0, x1) = (x(off), x(off + len));
        let pulse = 0.75 + 0.25 * (time * 4.0).sin();
        draw_rectangle(x0, bar.y, ((x1 - x0) * grow).max(2.0), bar.h, pal::alpha(pal::scale(pal::MAGENTA, pulse), a));
    }
    ui::polyline(
        &[vec2(bar.x, bar.y), vec2(bar.x + bar.w, bar.y), vec2(bar.x + bar.w, bar.y + bar.h), vec2(bar.x, bar.y + bar.h)],
        1.0,
        pal::alpha(pal::scale(pal::ICE, 0.5), a),
        true,
    );
    let labels = [(0, "0x000000"), (wr.0, ""), (wr.1, ""), (size, "")];
    for (off, _) in labels.iter().skip(1).take(2) {
        ui::line(vec2(x(*off), bar.y - 3.0), vec2(x(*off), bar.y + bar.h + 3.0), 1.0, pal::alpha(pal::ICE, a));
    }
    let ty = bar.y + bar.h + 13.0;
    text::draw(g, Face::Mono, tr("LOCKED"), vec2(bar.x, ty), 10.0, pal::alpha(pal::VIOLET, a), Align::Left);
    text::draw(
        g,
        Face::Mono,
        &format!("ROCKBOX {:X}..{:X}", wr.0, wr.1),
        vec2(x(wr.0) + 4.0, ty),
        10.0,
        pal::alpha(pal::MAGENTA, a),
        Align::Left,
    );
    text::draw(g, Face::Mono, tr("LOCKED"), vec2(bar.x + bar.w, ty), 10.0, pal::alpha(pal::VIOLET, a), Align::Right);
}

/// Marching-dash outline.
fn dashed(pts: &[Vec2], c: Color, time: f32) {
    let n = pts.len();
    let mut phase = (time * 30.0) % 14.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let len = a.distance(b);
        let dir = (b - a) / len.max(0.001);
        let mut d = -phase;
        while d < len {
            let s = d.max(0.0);
            let e = (d + 8.0).min(len);
            if e > s {
                ui::line(a + dir * s, a + dir * e, 1.4, c);
            }
            d += 14.0;
        }
        phase = (phase + len) % 14.0;
    }
}

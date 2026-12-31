//! Device side: USB presence, jobs (probe, flash, restore) on a worker
//! thread, and the events they report to the UI.

pub mod backup;
#[cfg(test)]
mod bench;
#[cfg(feature = "bench")]
pub mod switches;
pub mod board;
pub mod bot;
pub mod flag;
pub mod keytest;
pub mod leftovers;
pub mod prints;
pub mod rdm;
pub mod real;
pub mod sdcard;
pub mod sim;
pub mod screen;
pub mod sl6801_triage;
pub mod sl6806;
pub mod touchtest;
#[cfg(windows)]
pub mod spt;
pub mod ts17;
pub mod usb;
pub mod yp3;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

/// An error message with its number in front ("E270: battery too low ..."),
/// so a translated error can still be looked up. The first argument is the
/// number (`E` and three digits), the rest is `format!` arguments; the text
/// after the number is the English key in strings.txt, so leave it alone.
/// Each number is written once, where its failure is raised (a failure
/// raised from several places goes through one helper); a test checks.
///
/// 1xx package, 2xx USB link / download mode / identity / battery, 3xx flash
/// write and checksum, 4xx backup and restore, 5xx SD card, 8xx rockslop-cli
/// prompts, 9xx internal.
#[macro_export]
macro_rules! err {
    ($code:ident, $($fmt:tt)+) => {
        format!("{}: {}", stringify!($code), format_args!($($fmt)+))
    };
}

/// The USB vendor id of the families' Rockbox builds (pid.codes).
pub const ROCKBOX_VID: u16 = 0x1209;

/// The supported players, by family (one boot ROM protocol, one flash
/// layout), each named after its first board.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    /// SL6801: YP3, YP3-S, YP3-A, YP3-T28M
    Yp3,
    /// Actions Lark: TS17, TS28
    Ts17,
    /// SL6806: YP4, M7, D30
    Yp4,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Yp3 => "YP3",
            Kind::Ts17 => "TS17",
            Kind::Yp4 => "YP4",
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Kind::Yp3 => "yp3",
            Kind::Ts17 => "ts17",
            Kind::Yp4 => "yp4",
        }
    }
    /// The USB ids its Rockbox shows (ROCKBOX_VID, one per model where
    /// the builds differ), its USB disk's among them.
    pub fn rockbox_pids(self) -> &'static [u16] {
        match self {
            Kind::Yp3 => &[yp3::PID_ROCKBOX],
            Kind::Ts17 => &[ts17::PID_ROCKBOX, ts17::PID_ROCKBOX_TS28],
            Kind::Yp4 => &[sl6806::PID_ROCKBOX_YP4, sl6806::PID_ROCKBOX_M7, sl6806::PID_ROCKBOX_D30],
        }
    }
    pub fn geometry(self) -> Geometry {
        match self {
            Kind::Yp3 => Geometry { size: yp3::FLASH_SIZE, sector: yp3::SECTOR, writable: yp3::WRITABLE, unit: (0x1FC000, 0x200000) },
            Kind::Ts17 => Geometry { size: ts17::FLASH_SIZE, sector: ts17::SECTOR, writable: ts17::WRITABLE, unit: (0x332000, 0x337000) },
            // the YP4's window; each unit's own table decides (sl6806::window)
            Kind::Yp4 => Geometry { size: sl6806::FLASH_SIZE, sector: sl6806::SECTOR, writable: sl6806::WRITABLE, unit: (0x3fc000, 0x400000) },
        }
    }
}

/// A player's flash.
pub struct Geometry {
    pub size: u32,
    pub sector: u32,
    /// what rockslop writes; below it is the boot chain, never touched
    pub writable: (u32, u32),
    /// per-unit sectors that fingerprint a unit
    pub unit: (u32, u32),
}

/// What we can see on the bus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Boot ROM recovery / download mode: ready to flash
    Rom,
    /// stock firmware running
    Stock,
    /// Rockbox running (mass storage or charge-only)
    Rockbox,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Seen {
    pub kind: Kind,
    pub mode: Mode,
    /// false: present but this process may not open it (udev / driver)
    pub access: bool,
    /// the model, where the bus already tells (Rockbox's USB id: the TS17
    /// and TS28 builds differ)
    pub board: Option<board::Board>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Connect,
    Probe,
    Backup,
    Verify,
    Write,
    Check,
    Reboot,
    Sync,
    Eject,
    Done,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Connect => "LINK",
            Phase::Probe => "PROBE",
            Phase::Backup => "BACKUP",
            Phase::Verify => "VERIFY",
            Phase::Write => "WRITE",
            Phase::Check => "CHECKSUM",
            Phase::Reboot => "REBOOT",
            Phase::Sync => "SD SYNC",
            Phase::Eject => "EJECT",
            Phase::Done => "DONE",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sect {
    Idle,
    Protected,
    Read,
    Same,
    Erase,
    Write,
    Good,
    Bad,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lvl {
    Info,
    Ok,
    Warn,
    Err,
    Dim,
}

/// A step of triage's key capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyStep {
    /// do the front keys click (`KeyInput::Click`), or are they touch keys
    /// (`KeyInput::Touch`), which no pad shows?
    Front,
    /// waiting for the user to start it (`KeyInput::Start`), hands off
    Wait,
    /// hands off: the keys at rest, seconds left
    Rest(u32),
    /// press `KEY_ASK[i]`; seconds left before it moves on
    Ask(usize, u32),
    /// touch `KEY_TOUCH[i]` once; seconds left before it moves on
    Touch(usize, u32),
    /// press another key, not listed (the nth, from 0); seconds left
    Other(usize, u32),
}

/// The keys triage asks for, in turn (as the GUI names them).
pub const KEY_ASK: [&str; 8] = ["UP", "DOWN", "LEFT", "RIGHT", "CENTRE", "VOL+", "VOL-", "POWER"];
/// Of those, the front's: the first so many.
pub const KEYS_FRONT: usize = 5;
/// A front of touch keys, asked for if a chip answers for them.
pub const KEY_TOUCH: [&str; 7] = ["UP", "DOWN", "LEFT", "RIGHT", "CENTRE", "MENU", "BACK"];

/// How one key of the capture went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyGot {
    /// pressed and let go, and something changed
    Seen,
    /// the user says the player has no such key
    NotOnPlayer,
    /// the user says they pressed it, or it timed out: nothing changed
    NothingSeen,
    /// a touch key, by the user's word: not asked for
    Touch,
}

/// What the user says to the key capture (the GUI's buttons, the CLI's
/// prompt), through `KEY_INPUT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyInput {
    Start = 1,
    NotOnPlayer = 2,
    NothingSeen = 3,
    NoMore = 4,
    Click = 5,
    Touch = 6,
}

/// The user's last word to the key capture (`Hub::key_input`); the job
/// takes it.
pub static KEY_INPUT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Take the user's last word to the key capture, if any.
pub fn key_input() -> Option<KeyInput> {
    match KEY_INPUT.swap(0, std::sync::atomic::Ordering::Relaxed) {
        1 => Some(KeyInput::Start),
        2 => Some(KeyInput::NotOnPlayer),
        3 => Some(KeyInput::NothingSeen),
        4 => Some(KeyInput::NoMore),
        5 => Some(KeyInput::Click),
        6 => Some(KeyInput::Touch),
        _ => None,
    }
}

/// What the install asks about the model (YP3 family) when the build the
/// player carries can't say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelStep {
    /// which model is it? `models`: what it can be; `failed`: a key test
    /// just ran and didn't tell; `new`: a stock version rockslop hasn't
    /// seen, so it may be none of them (`ModelInput::Touch`, `Other`), and
    /// Rockbox's own guess is no answer
    Ask { models: Vec<board::Board>, failed: bool, new: bool },
    /// the key test, or the check of a model picked (`pick`), says it looks
    /// like this one. `leave`: Rockbox's own guess is an answer too
    Looks { like: board::Board, pick: Option<board::Board>, leave: bool },
    /// a second install: the player's flag says `had`, the user picked
    /// `pick`
    Differs { had: board::Board, pick: board::Board },
}

/// The user's answer to `ModelStep` (`Hub::model_input`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelInput {
    /// test its keys
    Test,
    /// write no flag: Rockbox tells the model itself
    Leave,
    /// the test's guess is right
    Yes,
    /// this model, chosen directly
    Pick(board::Board),
    /// none of these: it has a touchscreen
    Touch,
    /// none of these, or not sure
    Other,
}

pub static MODEL_INPUT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn put_model_input(m: ModelInput) {
    let n = match m {
        ModelInput::Test => 1,
        ModelInput::Leave => 2,
        ModelInput::Yes => 3,
        ModelInput::Touch => 4,
        ModelInput::Other => 5,
        ModelInput::Pick(b) => 16 + board::Board::ALL.iter().position(|x| *x == b).unwrap_or(0) as u8,
    };
    MODEL_INPUT.store(n, std::sync::atomic::Ordering::Relaxed);
}

/// Take the user's answer about the model, if any.
pub fn model_input() -> Option<ModelInput> {
    match MODEL_INPUT.swap(0, std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        1 => Some(ModelInput::Test),
        2 => Some(ModelInput::Leave),
        3 => Some(ModelInput::Yes),
        4 => Some(ModelInput::Touch),
        5 => Some(ModelInput::Other),
        n => board::Board::ALL.get(n as usize - 16).map(|b| ModelInput::Pick(*b)),
    }
}

/// How long a question about the model waits before the flag is left out.
pub const MODEL_WAIT: u32 = 600;

/// The error of a job stopped while it waited on the user (`CANCEL`).
pub fn cancelled() -> String {
    err!(E512, "cancelled")
}

/// The models a YP3-family install asks about: what the build fits, or,
/// for a build rockslop doesn't know, every model; of those, the ones the
/// package is for (`pkg`: its `boards`; the YP3-T28M's builds are its own).
pub fn model_choices(told: &[board::Board], pkg: &[String]) -> Vec<board::Board> {
    let all: Vec<board::Board> = if told.is_empty() { board::Board::of(Kind::Yp3).collect() } else { told.to_vec() };
    all.into_iter().filter(|b| pkg.iter().any(|p| p == b.id())).collect()
}

/// The refusal for a player with a touchscreen, for a package that isn't a
/// touchscreen player's.
pub fn touch() -> String {
    err!(
        E164,
        "this player is a YP3-T28M or a YP3-T24M: they have a touchscreen, and this Rockbox is not for them. The YP3-T24M (2.4 inch screen) has no Rockbox yet: {}/52. Nothing was written",
        crate::ISSUES
    )
}

/// The refusal of a touchscreen model's package on a player with none.
pub fn buttons() -> String {
    err!(E168, "this package is for a player with a touchscreen, and this player has none. Nothing was written")
}

/// The refusal for a stock version rockslop hasn't seen, with no word on
/// which model it is.
pub fn which_first() -> String {
    err!(E166, "this player has a stock version rockslop hasn't seen, and nothing says which model it is. Nothing was written. Say which: rockslop asks in the app, and in a terminal (or name it: rockslop-cli flash yp3-a)")
}

/// What `ask_model`'s `test` runs: the key test, among these models, or
/// the check of a YP3-S or YP3-A picked: Right, then Left if Right isn't
/// that one's.
pub enum KeyTest<'a> {
    Models(&'a [board::Board]),
    Check(board::Board),
    /// no test: a question is open, keep the player from falling asleep
    Awake,
}

/// The install's question about the model (`q`), before anything is
/// written: the user picks a model, has its keys tested (`test` runs that
/// and says what it looks like) and confirms, or leaves it (None: no flag;
/// Rockbox tells the model itself). `start`: the model to go on with where
/// nothing is asked, or nobody answers which of two it is. `told`: what the
/// firmware says it can be. `how`: how a model chosen directly is recorded.
/// `new`: a stock version rockslop hasn't seen: there must be an answer, and
/// "none of these" stops the install.
///
/// A YP3-S or YP3-A chosen directly, where the firmware doesn't say so, is
/// checked by a press of Right, and Left too if that is the other's: then
/// the user is asked. Presses that are neither's, or none, change nothing.
pub fn ask_model(
    ev: &Sink,
    q: flag::Question,
    start: Option<(board::Board, flag::How)>,
    told: &[board::Board],
    models: &[board::Board],
    how: flag::How,
    new: bool,
    test: &mut dyn FnMut(KeyTest) -> Result<Option<board::Board>, String>,
) -> Result<Option<(board::Board, flag::How)>, String> {
    use board::Board::{Yp3A, Yp3A2, Yp3S};
    // (an answer from before, a second click on the last question, is none
    // to this one)
    let put = |ev: &Sink, step| {
        let _ = model_input();
        ev.send(Event::Model(Some(step)));
    };
    let wait = |ev: &Sink, test: &mut dyn FnMut(KeyTest) -> Result<Option<board::Board>, String>| -> Result<ModelInput, String> {
        let t0 = std::time::Instant::now();
        loop {
            if let Some(m) = model_input() {
                return Ok(m);
            }
            if CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(cancelled());
            }
            if t0.elapsed() > Duration::from_secs(MODEL_WAIT as u64) {
                ev.warn("nobody answered the question about the model");
                return Ok(ModelInput::Leave);
            }
            let _ = test(KeyTest::Awake);
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // (a model picked stands, unless its owner says otherwise)
    let looks = |ev: &Sink, b, pick: Option<(board::Board, flag::How)>, test: &mut dyn FnMut(KeyTest) -> Result<Option<board::Board>, String>| -> Result<Option<(board::Board, flag::How)>, String> {
        put(ev, ModelStep::Looks { like: b, pick: pick.map(|p| p.0), leave: pick.is_none() && !new });
        loop {
            match wait(ev, test)? {
                ModelInput::Yes => return Ok(Some((b, flag::How::Tested))),
                ModelInput::Pick(o) if pick.is_some_and(|p| p.0 == o) => return Ok(pick),
                ModelInput::Pick(o) if models.contains(&o) => return Ok(Some((o, how))),
                ModelInput::Leave => match pick {
                    Some((p, _)) => {
                        ev.warn(format!("going on with the {}, as picked", p.name()));
                        return Ok(pick);
                    }
                    None if new => return Err(which_first()),
                    None => return Ok(None),
                },
                _ => {}
            }
        }
    };
    let mut failed = false;
    // the answer, and whether it was chosen directly just now
    let (mut answer, direct) = match q {
        flag::Question::None => (start, start.is_some_and(|(_, h)| h == flag::How::Cli)),
        flag::Question::Picked => (start, true),
        flag::Question::Differs { had, pick } => {
            put(ev, ModelStep::Differs { had, pick });
            loop {
                match wait(ev, test)? {
                    ModelInput::Pick(b) if b == had => break (start, false),
                    ModelInput::Pick(b) if b == pick => break (Some((b, how)), true),
                    ModelInput::Leave => {
                        ev.warn(format!("the player stays set to the {}", had.name()));
                        break (start, false);
                    }
                    _ => {}
                }
            }
        }
        flag::Question::Which => loop {
            // (by eye, a YP3-A2 is a YP3-A: its keys tell)
            put(ev, ModelStep::Ask { models: models.iter().copied().filter(|b| b.twin().is_none()).collect(), failed, new });
            match wait(ev, test)? {
                ModelInput::Leave if new => return Err(which_first()),
                ModelInput::Leave => break (None, false),
                ModelInput::Touch if new => return Err(touch()),
                ModelInput::Other if new => {
                    return Err(err!(E165, "none of the models rockslop has a Rockbox for: Rockbox's screen and keys would be wrong on this player. Nothing was written. TRIAGE IT, so it can get its own"))
                }
                ModelInput::Pick(b) if models.contains(&b) => break (Some((b, how)), true),
                ModelInput::Test => match test(KeyTest::Models(models))? {
                    // no Right and no Left, only Vol+ and Vol-
                    Some(board::Board::Yp3T28m) if new && !models.contains(&board::Board::Yp3T28m) => return Err(touch()),
                    Some(b) if !models.contains(&b) && b.twin().is_some() => return Err(board::no_port(b)),
                    Some(b) if !models.contains(&b) => failed = true,
                    None => failed = true,
                    Some(b) => break (looks(ev, b, None, test)?, false),
                },
                _ => {}
            }
        },
    };
    if let Some((b @ (Yp3S | Yp3A | Yp3A2), _)) = answer.filter(|(b, _)| direct && told != [*b]) {
        match test(KeyTest::Check(b))? {
            Some(l) if l == b => ev.ok(format!("the key check: the keys are the {}'s", b.name())),
            Some(l) if !models.contains(&l) && l.twin().is_some() => return Err(board::no_port(l)),
            Some(l) if models.contains(&l) => {
                ev.warn(format!("the key check: the keys are the {}'s, not the {}'s", l.name(), b.name()));
                answer = looks(ev, l, answer, test)?;
            }
            _ => ev.info(format!("the key check couldn't tell: going on with the {}, as picked", b.name())),
        }
    }
    ev.send(Event::Model(None));
    Ok(answer)
}

/// How long the key capture rests; waits for each key before it moves on
/// (nothing seen); waits for the user to start it, before it's left out.
pub const KEYS_REST: u32 = 3;
pub const KEYS_ASK: u32 = 20;
/// The same, for the CLI at a terminal: a screen reader reads the prompt
/// out first.
pub const KEYS_ASK_SPOKEN: u32 = 60;
static KEYS_SECS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(KEYS_ASK);

/// How long each key is waited for: `KEYS_ASK`, unless the front end said.
pub fn keys_ask() -> u32 {
    KEYS_SECS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_keys_ask(secs: u32) {
    KEYS_SECS.store(secs, std::sync::atomic::Ordering::Relaxed);
}

pub const KEYS_WAIT: u32 = 600;
/// At most this many keys not listed.
pub const KEYS_OTHERS: usize = 16;

#[derive(Clone, Debug)]
pub enum Event {
    Presence(Vec<Seen>),
    Log(Lvl, String),
    /// identity check results: key, value, verdict
    Probe(String, String, Option<bool>),
    Phase(Phase),
    Progress(f32),
    Layout {
        sectors: u32,
        sector_size: u32,
    },
    Sector(u32, Sect),
    Hex(u32, Vec<u8>),
    /// a card file is being written: its path under the card root, and size
    File(String, u64),
    /// a card file the card already holds as the package has it (read and
    /// hashed): left as it is
    Unchanged(String, u64),
    /// a card file read back and hashed (some of them: the UI only samples)
    ReadBack(String, u64),
    NeedCard(bool),
    /// Rockbox is up but shows no USB disk: its USB Mode may be Charge Only
    NeedDisk(bool),
    /// the flash is in, and only the user can start Rockbox (the YP4
    /// family): unplug the player, hold its power key, plug it back in
    NeedRestart(bool),
    /// more than one player's Rockbox disk is plugged in: the card step
    /// waits until only one is
    Several(bool),
    /// a card turned up in a card reader: the user says whether it's the
    /// player's (then `Cmd::SyncTo`)
    CardOffer(sdcard::Offer),
    /// the YP4 family's download mode isn't answering (it may close soon
    /// after it opens): the user connects again, holding M
    NeedRom(bool),
    /// which board the player is, as far as its flash tells (at probe, from
    /// the settings sector; again after the backup, from the whole flash)
    Board(board::Ident),
    /// the stock backups here that fit the player, from its whole flash:
    /// the user picks (the end of `Cmd::FindStock`, or before the E432 of a
    /// restore whose image isn't the player's)
    Stocks(Vec<backup::Backup>),
    /// what else a probe read that a backup of the player has too (before
    /// its `Board`)
    Unit(backup::Unit),
    /// the language the player's slot holds, whatever build it was made for
    /// (at probe; none: English, or no Rockbox with a slot)
    Lang(Option<String>),
    /// every device on the bus, while the unknown-player path is open
    Bus(Vec<usb::Plugged>),
    /// a triage archive is saved
    Triaged(crate::triage::Report),
    /// triage's key capture: what the user does now (None: it's over)
    Keys(Option<KeyStep>),
    /// the install's question about the model (None: answered)
    Model(Option<ModelStep>),
    /// with the brakes off, a check that failed: go on past it?
    /// (`set_past_asks`; answered with `put_past_input`)
    Past(String),
    /// how the key just asked for went
    KeyGot(KeyGot),
    /// a kick (stock -> download mode) or probe finished
    Ready,
    Done(Outcome),
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub backup: Option<PathBuf>,
    pub restored: bool,
    /// what a restore wrote is stock firmware, whole
    pub stock: bool,
    pub files: usize,
    pub bytes: u64,
    pub card: bool,
    /// config.cfg settings dropped for a switch to another build
    pub reset: usize,
    /// and the build won't load them until it restarts: before any setting
    /// changes, which would write the old ones back
    pub restart: bool,
    /// the player stays in download mode, charging: the user switches it
    /// off and unplugs it (the YP4 family: its ROM can't restart it)
    pub replug: bool,
    /// the model flag the job wrote (YP3 family)
    pub model: Option<flag::Flag>,
    /// and it is new on this player, on somebody's word: does its screen
    /// look right?
    pub fresh: bool,
    /// the models its own firmware is known for (none: it doesn't say)
    pub known: Vec<board::Board>,
    /// the player's stock version, where rockslop doesn't list it
    pub new: Option<crate::newstock::NewStock>,
    /// what the keys read, if they were tested
    pub keys: Vec<String>,
    /// a YP3-S or YP3-A whose keys didn't say it is one: the other of the
    /// two, for when its arrows go wrong
    pub other: Option<board::Board>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagAction {
    /// say what the player's flag holds
    Show,
    /// write this model's, recorded as `how`
    Set(board::Board, flag::How),
    /// erase it: Rockbox tells the model itself again
    Clear,
}

#[derive(Clone, Debug)]
pub enum Cmd {
    /// which player the UI is waiting for (sim uses it to stage arrivals)
    Watch(Option<Kind>),
    /// the model the user says the player is: the demo plays it (unless
    /// `--board` says otherwise); a real player tells for itself
    Pick(board::Board),
    /// stock firmware -> download mode, where the player supports it
    Kick(Kind),
    /// leave download mode: reset into whatever the flash holds. Reads
    /// nothing back and writes nothing.
    Boot(Kind),
    /// identify the player in download mode
    Probe(Kind),
    Flash {
        kind: Kind,
        package: PathBuf,
        /// go ahead on a player rockslop doesn't know (the user said so)
        any_board: bool,
        /// the model the user picked: decides between boards the flash
        /// can't tell apart (a YP4 and a D30)
        model: Option<board::Board>,
        /// the model the user chose for the YP3 family, and how it is
        /// recorded in the model flag (None: not chosen; the flash's own
        /// word stands, or no flag is written)
        pick: Option<(board::Board, flag::How)>,
        /// someone answers if the model is in doubt (the install then
        /// stops before it writes anything and asks: `Event::Model`), and a
        /// model chosen directly is recorded as this; None: a pick the
        /// flash allows is taken as it is, and none leaves the flag unwritten
        ask: Option<flag::How>,
        /// the player's language, for a package with a language slot
        /// (`langslot`): none keeps the one the player's slot holds
        lang: Option<String>,
    },
    /// The YP3 family's model flag alone (`rockslop-cli board-flag`)
    Flag(FlagAction),
    Restore {
        kind: Kind,
        image: PathBuf,
        /// write it whatever it is (the CLI's --effing-send-it): no model,
        /// unit or boot-region checks, only the player's own window
        force: bool,
        /// the user agreed to an image with no checksum to check it by
        /// (`backup::load_sure`)
        unsummed: bool,
    },
    /// Which of the stock backups here fit the player, from its whole flash
    /// (`Event::Stocks`); writes nothing
    FindStock(Kind),
    /// Only the card: the player runs Rockbox, its flash already holding
    /// this package's firmware (a flash whose card step failed)
    Sync {
        kind: Kind,
        package: PathBuf,
    },
    /// The unknown-player path is open (or closed): report every device on
    /// the bus (`Event::Bus`), and leave players be meanwhile (no charger
    /// guard, which writes the PMU): nothing is written to a player
    /// rockslop doesn't know
    Survey(bool),
    /// Triage: what can be read from `usb` without writing anything to it,
    /// into an archive for an issue (`Event::Triaged`). `answers`: the
    /// quiz's questions and answers so far
    Triage {
        usb: usb::Plugged,
        answers: Vec<(String, String)>,
    },
    /// Wait for the player's card to turn up in a card reader (a player
    /// whose Rockbox has no USB disk): ends with `Event::CardOffer`
    FindCard,
    /// The package's card files onto the card in a reader, at `mount`
    SyncTo {
        kind: Kind,
        package: PathBuf,
        mount: PathBuf,
    },
}

impl Cmd {
    /// A job the worker runs (the others only say what to watch).
    fn is_job(&self) -> bool {
        !matches!(self, Cmd::Watch(_) | Cmd::Pick(_) | Cmd::Survey(_))
    }
}

/// Set to stop a job that waits on the user (a card reader's card):
/// `Hub::cancel`. The job clears it when it starts.
pub static CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Held by a test that starts a job through a Hub or answers a job's
/// question: a job's start clears the answers (`MODEL_INPUT`, `KEY_INPUT`,
/// `CANCEL`), which every test in the process shares.
#[cfg(test)]
pub(crate) fn job_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Something that can find and drive players: real USB, or the demo.
pub trait Backend: Send {
    /// Who is on the bus; may also run idle housekeeping (charger guard).
    fn scan(&mut self, ev: &Sink) -> Vec<Seen>;
    fn run(&mut self, cmd: Cmd, ev: &Sink) -> Result<(), String>;
}

/// Event sender for jobs, with helpers.
#[derive(Clone)]
pub struct Sink(pub Sender<Event>);

impl Sink {
    pub fn send(&self, e: Event) {
        crate::log::event(&e);
        let _ = self.0.send(e);
    }
    pub fn log(&self, l: Lvl, s: impl Into<String>) {
        self.send(Event::Log(l, s.into()));
    }
    pub fn info(&self, s: impl Into<String>) {
        self.log(Lvl::Info, s)
    }
    pub fn ok(&self, s: impl Into<String>) {
        self.log(Lvl::Ok, s)
    }
    /// A check that failed: its error, or with the brakes off
    /// (`NO_BRAKES_FLAG`) a warning, and on. A front end that asks
    /// (`set_past_asks`) is asked first, and a no stops there.
    pub fn past(&self, e: String) -> Result<(), String> {
        use std::sync::atomic::Ordering::Relaxed;
        if !no_brakes() {
            return Err(e);
        }
        if PAST_ASKS.load(Relaxed) {
            PAST_INPUT.store(0, Relaxed);
            self.send(Event::Past(e.clone()));
            loop {
                match PAST_INPUT.swap(0, Relaxed) {
                    1 => break,
                    2 => return Err(e),
                    _ => {}
                }
                if CANCEL.load(Relaxed) {
                    return Err(cancelled());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.warn(format!("NO BRAKES, going on past: {e}"));
        Ok(())
    }
    pub fn warn(&self, s: impl Into<String>) {
        self.log(Lvl::Warn, s)
    }
    pub fn dim(&self, s: impl Into<String>) {
        self.log(Lvl::Dim, s)
    }
    pub fn phase(&self, p: Phase) {
        self.send(Event::Phase(p))
    }
    pub fn progress(&self, f: f32) {
        self.send(Event::Progress(f.clamp(0.0, 1.0)))
    }
    pub fn probe(&self, k: &str, v: impl Into<String>, ok: Option<bool>) {
        self.send(Event::Probe(k.to_string(), v.into(), ok))
    }
    pub fn sector(&self, i: u32, s: Sect) {
        self.send(Event::Sector(i, s))
    }
}

pub struct Hub {
    rx: Receiver<Event>,
    tx: Sender<Cmd>,
    pub seen: Vec<Seen>,
    pub busy: bool,
}

impl Hub {
    pub fn start(mut backend: Box<dyn Backend>) -> Hub {
        let (etx, erx) = channel();
        let (ctx, crx) = channel::<Cmd>();
        std::thread::spawn(move || {
            let sink = Sink(etx);
            let mut last: Option<Vec<Seen>> = None;
            loop {
                match crx.recv_timeout(Duration::from_millis(250)) {
                    Ok(cmd) => {
                        let job = cmd.is_job();
                        if job {
                            crate::log::line("CMD", &format!("{cmd:?}"));
                        }
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.run(cmd, &sink)));
                        match r {
                            Ok(Ok(())) => {}
                            Ok(Err(e)) => sink.send(Event::Failed(e)),
                            Err(p) => {
                                let msg = p
                                    .downcast_ref::<String>()
                                    .cloned()
                                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                                    .unwrap_or_else(|| "internal error".into());
                                sink.send(Event::Failed(err!(E901, "internal error: {msg}")));
                            }
                        }
                        if job {
                            last = None; // re-announce presence after any job
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        let now = backend.scan(&sink);
                        if last.as_ref() != Some(&now) {
                            sink.send(Event::Presence(now.clone()));
                            last = Some(now);
                        }
                    }
                    Err(_) => return,
                }
            }
        });
        Hub { rx: erx, tx: ctx, seen: Vec::new(), busy: false }
    }

    /// Stop a job that waits on the user (`CANCEL`).
    pub fn cancel(&self) {
        CANCEL.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// The user's word to triage's key capture.
    pub fn key_input(&self, k: KeyInput) {
        KEY_INPUT.store(k as u8, std::sync::atomic::Ordering::Relaxed);
    }

    /// The user's answer to the install's question about the model.
    pub fn model_input(&self, m: ModelInput) {
        put_model_input(m);
    }

    pub fn send(&mut self, c: Cmd) {
        if c.is_job() {
            self.busy = true;
            CANCEL.store(false, std::sync::atomic::Ordering::Relaxed);
            KEY_INPUT.store(0, std::sync::atomic::Ordering::Relaxed);
            MODEL_INPUT.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        let _ = self.tx.send(c);
    }

    /// Drain pending events (presence is folded into `seen`).
    pub fn poll(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(e) = self.rx.try_recv() {
            match &e {
                Event::Presence(s) => self.seen = s.clone(),
                Event::Done(_) | Event::Failed(_) | Event::Ready | Event::CardOffer(_) | Event::Triaged(_) => self.busy = false,
                _ => {}
            }
            out.push(e);
        }
        out
    }

    pub fn find(&self, kind: Kind) -> Option<Seen> {
        self.seen.iter().copied().find(|s| s.kind == kind)
    }
}

/// Hex dump helper for the UI feed: one event per 16 bytes, sampled.
pub fn hex_feed(ev: &Sink, addr: u32, data: &[u8], every: usize) {
    for (i, chunk) in data.chunks(16).enumerate() {
        if i % every.max(1) == 0 {
            ev.send(Event::Hex(addr + (i * 16) as u32, chunk.to_vec()));
        }
    }
}


/// The switch that turns rockslop's checks into warnings, in the GUI and
/// the CLI: whatever the player, the package or the battery, it goes on,
/// saying what it went past (the CLI at a terminal asks first). Not past
/// what is plainly another chip or family (the wrong payload would run, or
/// write blind), the write window (the boot loader, the partition table
/// and the unit's calibration stay out of reach), a package over the
/// model flag's sector, which of two players or cards, or the flash
/// failing.
/// Before another model's firmware goes on a YP4-family player: rockslop
/// can't tell which panel it has.
pub const SCREEN_RISK: &str = "It may have a different screen. Firmware with the wrong screen set-up can damage the screen for good, and going back to stock doesn't undo that.";
pub const NO_BRAKES_FLAG: &str = "--all-gas-no-brakes-brick-my-player";
static NO_BRAKES: AtomicBool = AtomicBool::new(false);
/// The front end asks before each check is gone past (`Event::Past`), and
/// its answer: 0 none yet, 1 go on, 2 stop.
static PAST_ASKS: AtomicBool = AtomicBool::new(false);
static PAST_INPUT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether a check the brakes are off for is asked about first (the CLI
/// at a terminal, without --yes).
pub fn set_past_asks(on: bool) {
    PAST_ASKS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The answer to `Event::Past`: go on past that check, or stop.
pub fn put_past_input(go: bool) {
    PAST_INPUT.store(if go { 1 } else { 2 }, std::sync::atomic::Ordering::Relaxed);
}

/// After an install, the player came back neither running Rockbox nor in
/// download mode within the wait: a release Rockbox that doesn't start
/// switches the player off (never download mode). The firmware is written
/// and checked; what to do next, by family.
pub fn not_back(kind: Kind) -> String {
    match kind {
        Kind::Ts17 => err!(
            E333,
            "the player didn't come back within 45 s: Rockbox may not have started, and switched the player off. Switch it on: if Rockbox starts, SYNC THE CARD (with its USB set to Mass Storage, not Charge Only). If it switches itself off again, hold its download key while plugging in USB (TS17 Down or POWER, TS28 VOL+), then install again, or RETURN TO STOCK"
        ),
        _ => err!(
            E334,
            "the player didn't come back within 45 s: Rockbox may not have started, and switched the player off. Switch it on: if Rockbox starts, SYNC THE CARD (with its USB set to Mass Storage, not Charge Only). If it switches itself off again, hold its download key while plugging in USB (YP3 Down, YP3-S Left, YP3-A Right, YP3-V/T28M/T24M VOL+, YP3-C M), then install again, or RETURN TO STOCK"
        ),
    }
}

pub fn set_no_brakes(on: bool) {
    NO_BRAKES.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Give a player time (a simulated one needs none).
fn pause(d: Duration) {
    #[cfg(test)]
    if bench::on() {
        return;
    }
    std::thread::sleep(d);
}

pub fn no_brakes() -> bool {
    #[cfg(test)]
    if let Some(b) = bench::brakes_off() {
        return b;
    }
    NO_BRAKES.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every error number is written once, as E and three digits, so a
    /// number someone reports names exactly one failure.
    #[test]
    fn error_numbers_are_unique() {
        let srcs = [
            ("device/mod.rs", include_str!("mod.rs")),
            ("device/backup.rs", include_str!("backup.rs")),
            ("device/bot.rs", include_str!("bot.rs")),
            ("device/flag.rs", include_str!("flag.rs")),
            ("device/rdm.rs", include_str!("rdm.rs")),
            ("device/real.rs", include_str!("real.rs")),
            ("device/sdcard.rs", include_str!("sdcard.rs")),
            ("device/sim.rs", include_str!("sim.rs")),
            ("device/sl6806.rs", include_str!("sl6806.rs")),
            ("device/spt.rs", include_str!("spt.rs")),
            ("device/ts17.rs", include_str!("ts17.rs")),
            ("device/usb.rs", include_str!("usb.rs")),
            ("device/yp3.rs", include_str!("yp3.rs")),
            ("langslot.rs", include_str!("../langslot.rs")),
            ("pkg.rs", include_str!("../pkg.rs")),
            ("triage.rs", include_str!("../triage.rs")),
            ("releases.rs", include_str!("../releases.rs")),
            ("bin/rockslop-cli.rs", include_str!("../bin/rockslop-cli.rs")),
        ];
        let mut seen = std::collections::HashMap::new();
        for (file, src) in srcs {
            // (without its test modules, wherever they are)
            let mut parts = src.split("#[cfg(test)]\nmod ");
            let mut code = parts.next().unwrap().to_string();
            for p in parts {
                code += p.split_once("\n}\n").map_or("", |(_, after)| after);
            }
            for (i, pat) in code.match_indices(concat!("err", "!(")) {
                let line = &code[code[..i].rfind('\n').map_or(0, |n| n + 1)..i];
                if line.trim_start().starts_with("//") {
                    continue;
                }
                let n = code[i + pat.len()..].split(',').next().unwrap().trim();
                let b = n.as_bytes();
                let ok = b.len() == 4 && b[0] == b'E' && (b'1'..=b'9').contains(&b[1]) && b[2..].iter().all(u8::is_ascii_digit);
                assert!(ok, "{file}: {n:?} is not an error number like E214");
                if let Some(other) = seen.insert(n.to_string(), file) {
                    panic!("{n} is raised in {other} and again in {file}: share one helper");
                }
            }
        }
        assert!(seen.len() > 80, "only {} error numbers found", seen.len());
        // each has its row in ERRORS.md, once
        for n in seen.keys() {
            let rows = include_str!("../../ERRORS.md").matches(&format!("\n| {n} |")).count();
            assert_eq!(rows, 1, "{n} (raised in {}): rows in ERRORS.md", seen[n]);
        }
    }

    fn failure(backend: Box<dyn Backend>, cmd: Cmd) -> String {
        let _jobs = job_lock();
        let mut hub = Hub::start(backend);
        hub.send(cmd);
        let t0 = std::time::Instant::now();
        while t0.elapsed() < Duration::from_secs(30) {
            for e in hub.poll() {
                match e {
                    Event::Failed(e) => return e,
                    Event::Done(_) => panic!("the job succeeded"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no failure reported");
    }

    #[test]
    fn failures_lead_with_their_number() {
        let line = 7;
        assert_eq!(err!(E999, "x {} {line}", 1), "E999: x 1 7");

        struct Boom;
        impl Backend for Boom {
            fn scan(&mut self, _: &Sink) -> Vec<Seen> {
                Vec::new()
            }
            fn run(&mut self, _: Cmd, _: &Sink) -> Result<(), String> {
                panic!("boom")
            }
        }
        assert_eq!(failure(Box::new(Boom), Cmd::Probe(Kind::Yp3)), "E901: internal error: boom");

        let mut sim = sim::Sim::new(1000.0, None);
        sim.fail = true;
        let e = failure(Box::new(sim), Cmd::Flash { kind: Kind::Yp3, package: "missing.tar.xz".into(), any_board: false, model: None, pick: None, ask: None, lang: None });
        assert_eq!(e, "E315: sector 0x047000: verify failed (crc 3fa2e1c9, want 8d1c2f70)");
    }
}

//! rockslop-cli: the same flasher, minus the theatrics, and the one for a
//! screen reader (the GUI draws its own pixels, which none can read). So
//! its output is read aloud: whole sentences, in order, each line once. No
//! redrawn lines, no meaning in symbols or columns alone, every choice
//! spelled out, and keys described by where they are.
//!
//!   rockslop-cli status                        players on USB
//!   rockslop-cli check PACKAGE                 verify a package offline
//!   rockslop-cli probe PLAYER                  identify a player in download mode
//!   rockslop-cli flash PACKAGE                 back up, flash, checksum, sync card
//!   rockslop-cli flash PLAYER [VERSION]        the same with a release from GitHub:
//!                                              the latest, or VERSION
//!   rockslop-cli releases [PLAYER]             the releases on GitHub
//!   rockslop-cli fetch PLAYER [VERSION]        download one (the latest) and
//!                                              print where it is
//!   rockslop-cli sync PACKAGE                  only the card, for a player whose
//!   rockslop-cli sync PLAYER [VERSION]         flash holds that firmware already
//!                                              (a flash whose card step failed):
//!                                              Rockbox running, no Down+RESET
//!   rockslop-cli reader PACKAGE                the same, the card in a card reader
//!   rockslop-cli reader PLAYER [VERSION]       (past Rockbox's USB disk)
//!   rockslop-cli restore PLAYER [IMAGE]        return to stock (a stock backup
//!                                              here, else on Rockbox's card)
//!   rockslop-cli boot PLAYER                   leave download mode: reset into
//!                                              what the flash holds; writes nothing
//!   rockslop-cli backups [PLAYER]              list firmware backups
//!   rockslop-cli card                          where Rockbox's USB disk is mounted
//!   rockslop-cli quiz                          which player is mine? a few
//!                                              questions about how it looks
//!   rockslop-cli triage                        a player rockslop doesn't know:
//!                                              wait for it on USB, read what
//!                                              can be read (writing nothing),
//!                                              and save it for a bug report.
//!                                              A known chip in its own
//!                                              firmware: it walks you to
//!                                              download mode first, unless
//!                                              --as-is. --new: only a device
//!                                              plugged in after the start
//!
//! PLAYER is yp3, ts17, ts28, yp4, m7 or d30; a model's name (yp3-s,
//! yp3-a) works too. The YP4, M7 and D30 can't report their battery in
//! download mode, and theirs may close soon after it opens: rockslop asks
//! first, then waits for the player (switched off, M held while USB goes
//! in) and starts the moment it answers. The YP3
//! family has a build that speaks its menus: --accessible (and --standard
//! for the ordinary one again). The pick is remembered, and switching is an
//! ordinary flash: settings stay.
//!
//! Options: --yes (don't ask), --wait SECS (how long to wait for the
//! player, default 300), --demo (a simulated player; touches nothing),
//! --no-backsies (sign the first flash's waiver without typing it: --yes
//! doesn't), --effing-send-it (`flash PLAYER IMAGE`: write a whole-flash
//! image whatever it is, after a backup and only into the player's own
//! window; on a package, --any-board), --any-board (flash a player rockslop doesn't know: one that
//! looks like a supported model but whose stock firmware it hasn't seen;
//! or with a known boot loader and another partition table, while the
//! package writes only inside its firmware partition),
//! --all-gas-no-brakes-brick-my-player (no check stops it, but for another
//! chip or family, the write window, a package over the model flag's
//! sector, two players at once, and the flash failing; each failed check is
//! asked about before it goes on, unless --yes; implies --effing-send-it).
//!
//! Players of one family can be different models (the YP3, YP3-S and
//! YP3-A share one download mode): the probe names the model, and a
//! package only goes on the models it lists.
//!
//! The TS17 gets Rockbox's rescue stub ahead of Rockbox on its first flash
//! (rockslop carries it; it's frozen, and a stub already there is never
//! touched): with it, Down held while plugging in USB reaches download
//! mode even when Rockbox won't start.
//!
//! The first flash on a computer shows the waiver (the player can be
//! bricked, the warranty is void, it never goes back to the seller) and
//! needs it signed: NO BACKSIES typed at the prompt, or --no-backsies. The
//! GUI shares the signature.

// A closed output (`| head`) must not stop a job:
// the standard macros panic on it, which could end a flash mid-write.
macro_rules! println {
    ($($t:tt)*) => {{ let _ = { use std::io::Write as _; writeln!(std::io::stdout(), $($t)*) }; }};
}
macro_rules! print {
    ($($t:tt)*) => {{ let _ = { use std::io::Write as _; write!(std::io::stdout(), $($t)*) }; }};
}
macro_rules! eprintln {
    ($($t:tt)*) => {{ let _ = { use std::io::Write as _; writeln!(std::io::stderr(), $($t)*) }; }};
}

use rockslop::consent;
use rockslop::device::board::Board;
use rockslop::releases::Flavour;
use rockslop::device::sdcard::{self, Look};
use rockslop::device::{backup, flag, real::Real, screen, sim::Sim, ts17, Cmd, Event, FlagAction, Hub, ModelInput, ModelStep, keys_ask, KeyGot, KeyInput, KeyStep, Kind, Lvl, Mode, Phase, Seen, KEYS_ASK_SPOKEN, KEYS_REST, KEY_ASK, KEY_TOUCH};
use rockslop::err;
use rockslop::pkg::Package;
use rockslop::quiz::{said, Next, Verdict, What, QUESTIONS};
use rockslop::device::usb::Plugged;
use rockslop::triage::{self, Class, Family};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

struct Opts {
    yes: bool,
    wait: Duration,
    demo: bool,
    no_backsies: bool,
    /// flash a player rockslop doesn't know (a lookalike, say)
    any_board: bool,
    /// --effing-send-it: flash IMAGE whatever it is (only the player's own
    /// window, and a backup first); implies --any-board. Only --yes skips
    /// a question
    send_it: bool,
    /// a touch player's build, if named (else the one picked last time)
    flavour: Option<Flavour>,
    /// triage a known chip in its own firmware without download mode
    as_is: bool,
    /// triage only a device that turns up after the start (not one
    /// plugged in already)
    new: bool,
    /// --player-lang NAME: the player's language (a package with a
    /// language slot); none keeps the one the player has
    player_lang: Option<String>,
    /// the switches for runs on real players (never in a release)
    #[cfg(feature = "bench")]
    bench: rockslop::device::switches::Switches,
}

/// What the commands are, the everyday ones first.
const HELP: &str = "\
rockslop-cli installs Rockbox on cheap MP3 players.

Everyday commands:
  rockslop-cli quiz
      Which player is mine? A few questions about it.
  rockslop-cli flash PLAYER
      Back up the player, install the latest Rockbox, and fill its card.
      Add a version for another release, or name a package file instead.
  rockslop-cli restore PLAYER
      Put the player back to its stock firmware.
      Add an image file to use that instead of the stock backup.
  rockslop-cli status
      The players on USB, and what they are running.
  rockslop-cli probe PLAYER
      Identify a player in download mode. Writes nothing.
  rockslop-cli triage
      Look at a player rockslop doesn't know, for a bug report. Writes nothing.

PLAYER is one of: yp3, yp3-s, yp3-a, yp3-a2, yp3-v, yp3-c, yp3-m800,
yp3-t28m, ts17, ts28, yp4, m7, d30.

If the card was not finished:
  rockslop-cli sync PLAYER
      Only the card, with the player running Rockbox and plugged in.
  rockslop-cli reader PLAYER
      Only the card, in a card reader.
  Both take a version or a package file too.

Other commands:
  rockslop-cli boot PLAYER
      Leave download mode. Writes nothing.
  rockslop-cli backups [PLAYER]
      The firmware backups on this computer.
  rockslop-cli card
      Where Rockbox's USB disk is mounted.
  rockslop-cli releases [PLAYER]
      The releases on GitHub.
  rockslop-cli fetch PLAYER [VERSION]
      Download a release, and print where it is.
  rockslop-cli check PACKAGE
      Verify a package file.
  rockslop-cli languages PACKAGE
      The player languages a package offers.
  rockslop-cli lang-slot PACKAGE LANGUAGE OUT [IDS OFFSET,SIZE,XIP]
      Write a language slot's image to a file.
  rockslop-cli board-flag show
  rockslop-cli board-flag set MODEL
  rockslop-cli board-flag clear
      The model a YP3-family player has written down.

Options:
  --demo                Try any of it on a simulated player. Touches nothing.
  --yes                 Don't ask before going on.
  --wait SECONDS        How long to wait for the player. 300 if not given.
  --player-lang NAME    The language of Rockbox's menus.
  --accessible          The YP3 family's build that speaks its menus (English).
                        Remembered. --standard goes back to the ordinary one.
  --no-backsies         Sign the first flash's waiver without typing it.
  --as-is               triage: don't go through download mode.
  --new                 triage: only a player plugged in after the start.
  --any-board           Flash a player rockslop doesn't know.
  --effing-send-it      Flash an image without checking what it is.
  --all-gas-no-brakes-brick-my-player
                        Failed checks no longer stop it.
  --version             Print the version.
  --help                Print this.
";

fn help() -> ExitCode {
    print!("{HELP}\nWebsite: {}\nReport a bug: {}\n", rockslop::WEBSITE, rockslop::ISSUES);
    ExitCode::SUCCESS
}

/// A command line that makes no sense: short, as it is read out whole.
fn usage() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("rockslop-cli needs a command.");
    } else {
        eprintln!("Not a command rockslop-cli knows, or something is missing: rockslop-cli {}", args.join(" "));
    }
    eprintln!("To find out which player you have: rockslop-cli quiz");
    eprintln!("To install Rockbox: rockslop-cli flash PLAYER, for example rockslop-cli flash yp3");
    eprintln!("For all the commands: rockslop-cli --help");
    ExitCode::from(2)
}

/// A player named on the command line (yp3, ts17, ts28; a model such as
/// yp3-s names its family's): the package target its releases come under.
fn target_arg(s: Option<&String>) -> Option<&'static str> {
    Board::from_id(&s?.to_ascii_lowercase()).map(Board::target)
}

/// The same, for what goes by family (probe, restore, backups).
fn kind_arg(s: Option<&String>) -> Option<Kind> {
    target_arg(s).and_then(Board::kind_of_target)
}

/// The model named, for its own way to download mode: a family's name
/// (yp3, yp4) is no word on which of its models it is.
fn named_model(s: Option<&String>) -> Option<Board> {
    Board::from_id(&s?.to_ascii_lowercase()).filter(|b| b.id() != b.kind().id())
}

/// "TS28" for "ts28", "YP3-T28M" for "yp3t28m": its first model's name.
fn target_name(target: &str) -> &'static str {
    Board::ALL.into_iter().find(|b| b.target() == target).map_or("?", Board::name)
}

fn main() -> ExitCode {
    // the TS17's rescue stub, which it writes once to a player: its bytes
    // must be the frozen ones
    if let Err(e) = ts17::stub() {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    #[cfg(feature = "bench")]
    let bench = match rockslop::device::switches::Switches::read(|v| std::env::var_os(v).map(|x| x.to_string_lossy().into_owned())) {
        Ok(b) => {
            b.say().iter().for_each(|l| eprintln!("{l}"));
            b
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Opts {
        yes: false,
        wait: Duration::from_secs(300),
        demo: false,
        no_backsies: false,
        any_board: false,
        send_it: false,
        flavour: None,
        as_is: false,
        new: false,
        player_lang: None,
        #[cfg(feature = "bench")]
        bench,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--yes" | "-y" => {
                o.yes = true;
                args.remove(i);
            }
            "--demo" => {
                o.demo = true;
                args.remove(i);
            }
            "--no-backsies" => {
                o.no_backsies = true;
                args.remove(i);
            }
            "--as-is" => {
                o.as_is = true;
                args.remove(i);
            }
            "--new" => {
                o.new = true;
                args.remove(i);
            }
            "--any-board" => {
                o.any_board = true;
                args.remove(i);
            }
            "--effing-send-it" => {
                (o.send_it, o.any_board) = (true, true);
                args.remove(i);
            }
            // checks no longer stop it, but each one that fails is asked
            // about (past_asks below), as the confirmations are: only
            // --yes goes on without asking
            rockslop::device::NO_BRAKES_FLAG => {
                o.send_it = true;
                rockslop::device::set_no_brakes(true);
                eprintln!("\x07NO BRAKES: rockslop's checks no longer stop it. Each one that fails is shown, and rockslop");
                eprintln!("asks before going on past it (with --yes it doesn't ask). That may brick the player.");
                eprintln!("Still stopped: another chip or family, writes outside the firmware window, a package");
                eprintln!("over the model flag's sector, two players at once, and the flash failing. The backup");
                eprintln!("still comes first.");
                args.remove(i);
            }
            "--accessible" | "--standard" => {
                o.flavour = Flavour::from_id(&args[i][2..]);
                args.remove(i);
            }
            "--player-lang" if i + 1 < args.len() => {
                o.player_lang = Some(args[i + 1].to_lowercase());
                args.drain(i..i + 2);
            }
            "--wait" if i + 1 < args.len() => {
                let Ok(s) = args[i + 1].parse::<u64>() else { return usage() };
                o.wait = Duration::from_secs(s);
                args.drain(i..i + 2);
            }
            "-h" | "--help" => return help(),
            "-V" | "--version" => {
                println!("rockslop-cli {}", rockslop::VERSION);
                return ExitCode::SUCCESS;
            }
            _ => i += 1,
        }
    }
    // with the brakes off, someone at the terminal confirms each check
    // that is gone past (--yes: nobody is asked)
    rockslop::device::set_past_asks(rockslop::device::no_brakes() && !o.yes && std::io::stdin().is_terminal());
    if std::io::stdin().is_terminal() {
        rockslop::device::set_keys_ask(KEYS_ASK_SPOKEN);
    }
    // a test bench keeps it to one USB port: said, and never guessed at
    if let Some(p) = rockslop::device::usb::only_port().filter(|_| !o.demo) {
        if !cfg!(target_os = "linux") || !rockslop::device::usb::is_port(&p) {
            eprintln!("{}", err!(E812, "ROCKSLOP_USB_PORT={p}: it takes a port as Linux names it (5-3.1.1), on Linux only. Nothing was done"));
            return ExitCode::FAILURE;
        }
        eprintln!("only USB port {p} (ROCKSLOP_USB_PORT)");
    }
    // the log, for the commands that talk to a player or check a package
    if !o.demo && matches!(args.first().map(String::as_str), Some("probe" | "flash" | "sync" | "reader" | "restore" | "boot" | "board-flag" | "check" | "fetch" | "triage")) {
        rockslop::log::open(&format!("rockslop-cli {}", args.join(" ")));
    }
    // a newer rockslop? asked beside the command (at most once a day),
    // said at its end if the answer is in by then
    let newer = (!o.demo).then(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(rockslop::update::check()));
        rx
    });
    let r = match args.first().map(String::as_str) {
        Some("status") => status(&o),
        Some("check") if args.len() == 2 => check(Path::new(&args[1])).map(|_| ()),
        Some("probe") => match kind_arg(args.get(1)) {
            Some(k) => probe(&o, k, named_model(args.get(1))),
            None => return usage(),
        },
        // a player's name, unless there's a file by that name
        // flash PLAYER IMAGE --effing-send-it: a raw image, as the way back
        // writes one, with its checks off
        Some("flash") if o.send_it && args.len() == 3 && kind_arg(args.get(1)).is_some() && is_image(&args[2]) => {
            let model = Board::from_id(&args[1].to_ascii_lowercase());
            // (it may be a first flash: the waiver, as for a package)
            waiver(&o).and_then(|_| restore(&o, kind_arg(args.get(1)).unwrap(), model, Some(PathBuf::from(&args[2]))))
        }
        Some("flash") if args.len() <= 3 && target_arg(args.get(1)).is_some() && !Path::new(&args[1]).exists() => {
            package_for(&o, &args).and_then(|(p, named)| flash(&o, &p, named))
        }
        Some("flash") if args.len() == 2 => flash(&o, Path::new(&args[1]), None),
        Some("sync") if args.len() <= 3 && target_arg(args.get(1)).is_some() && !Path::new(&args[1]).exists() => {
            package_for(&o, &args).and_then(|(p, _)| sync(&o, &p))
        }
        Some("sync") if args.len() == 2 => sync(&o, Path::new(&args[1])),
        Some("reader") if args.len() <= 3 && target_arg(args.get(1)).is_some() && !Path::new(&args[1]).exists() => {
            package_for(&o, &args).and_then(|(p, _)| reader(&o, &p))
        }
        Some("reader") if args.len() == 2 => reader(&o, Path::new(&args[1])),
        Some("releases") if args.len() == 1 => releases(None),
        Some("releases") if args.len() == 2 => match target_arg(args.get(1)) {
            Some(t) => releases(Some(t)),
            None => return usage(),
        },
        Some("fetch") if args.len() <= 3 => match target_arg(args.get(1)) {
            Some(t) => fetch(t, Board::from_id(&args[1].to_ascii_lowercase()), args.get(2).map(String::as_str), o.flavour).map(|p| println!("{}", p.display())),
            None => return usage(),
        },
        Some("boot") => match kind_arg(args.get(1)) {
            Some(k) => boot(&o, k, named_model(args.get(1))),
            None => return usage(),
        },
        Some("board-flag") => match args.get(1).map(String::as_str) {
            Some("show") if args.len() == 2 => board_flag(&o, FlagAction::Show),
            Some("clear") if args.len() == 2 => board_flag(&o, FlagAction::Clear),
            Some("set") if args.len() == 3 => match Board::from_id(&args[2].to_ascii_lowercase()) {
                Some(b) if b.kind() == Kind::Yp3 => board_flag(&o, FlagAction::Set(b, flag::How::Cli)),
                _ => Err(err!(
                    E811,
                    "{} is not a YP3-family model: {}",
                    args[2],
                    Board::of(Kind::Yp3).map(Board::id).collect::<Vec<_>>().join(", ")
                )),
            },
            _ => return usage(),
        },
        Some("restore") => match kind_arg(args.get(1)) {
            Some(k) => restore(&o, k, args.get(1).and_then(|a| Board::from_id(&a.to_ascii_lowercase())), args.get(2).map(PathBuf::from)),
            None => return usage(),
        },
        Some("card") => {
            card();
            Ok(())
        }
        Some("backups") => {
            backups(kind_arg(args.get(1)));
            Ok(())
        }
        Some("quiz") if args.len() == 1 => quiz(&o),
        Some("languages") if args.len() == 2 => languages(Path::new(&args[1])),
        Some("lang-slot") if args.len() == 4 || args.len() == 6 => lang_slot(&args[1..]),
        Some("triage") if args.len() == 1 => triage(&o, Vec::new()),
        _ => return usage(),
    };
    if let Some(Ok(Some(n))) = newer.map(|rx| rx.recv_timeout(Duration::from_millis(300))) {
        eprintln!("A newer rockslop is out ({}): {}", n.tag, n.url);
    }
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // the error's number leads, as in the GUI
            let named = args.get(1).filter(|a| kind_arg(Some(a)).is_some()).map_or("PLAYER", |a| a);
            let said = in_commands(&e, MODEL_SAID.lock().ok().and_then(|m| *m).map_or(named, |b| b.id()));
            if std::io::stderr().is_terminal() {
                said.lines().flat_map(|l| wrap(l, 78)).for_each(|l| eprintln!("{l}"));
            } else {
                eprintln!("{said}");
            }
            if rockslop::device::sdcard::card_fault(&e) {
                eprintln!("{}", rockslop::device::sdcard::SUSPECT);
            }
            if rockslop::log::enabled() {
                rockslop::log::line("FAIL", &e);
                eprintln!("log: {}", rockslop::log::path().display());
            }
            // (E8xx: the answer or the command line, not a bug)
            if !e.starts_with("E8") {
                eprintln!("report a bug (with the log): {}/new", rockslop::ISSUES);
            }
            ExitCode::FAILURE
        }
    }
}

/// The model the user settled on when asked, which may not be the one named
/// on the command line: what an error tells them to run next is for it.
static MODEL_SAID: std::sync::Mutex<Option<Board>> = std::sync::Mutex::new(None);

/// An error that names the GUI's buttons, in this program's commands for
/// `player`.
fn in_commands(e: &str, player: &str) -> String {
    let sync = format!("run: rockslop-cli sync {player}");
    e.replace("press SYNC THE CARD", &sync)
        .replace("SYNC THE CARD", &sync)
        .replace("RETURN TO STOCK", &format!("run: rockslop-cli restore {player}"))
        .replace("FLASH ANYWAY doesn't", "--any-board doesn't")
        .replace(" (FAT32 GUIDE)", " (rockslop's README says how)")
}

/// A question of the quiz as it is asked here: what to feel for, where the
/// question is about something only seen; then each answer by its number.
fn question(q: usize) -> String {
    let qq = &QUESTIONS[q];
    let mut s = format!("{} ({})\n", qq.ask, qq.hint);
    if q == 0 {
        s += "By touch: if you can feel keys on the front, the answer is NO. A smooth front is either\na touchscreen or flat touch keys: if nobody can look at it for you, answer 0.\n";
    }
    for (k, a) in qq.answers.iter().enumerate() {
        let hint = if a.hint.is_empty() { String::new() } else { format!(" ({})", a.hint) };
        s += &format!("  {} for {}{hint}\n", k + 1, a.label);
    }
    s + "  0 for NOT SURE\n"
}

/// The answer typed to a question of the quiz: its number, or its words.
/// Some(None): not sure; None: neither.
fn quiz_answer(q: usize, s: &str) -> Option<Option<usize>> {
    let answers = QUESTIONS[q].answers;
    let s = s.trim();
    if matches!(s, "0" | "?") || s.eq_ignore_ascii_case("not sure") {
        return Some(None);
    }
    let by_number = s.parse::<usize>().ok().filter(|n| (1..=answers.len()).contains(n)).map(|n| n - 1);
    by_number.or_else(|| answers.iter().position(|a| a.label.eq_ignore_ascii_case(s))).map(Some)
}

/// Which player is it? The quiz's questions, answered at the terminal;
/// then what it is, what to check it against, and its page. A player the
/// questions don't find goes on to the triage.
fn quiz(o: &Opts) -> Result<(), String> {
    let mut answers = Vec::new();
    let mut q = 0;
    let found = loop {
        let n = QUESTIONS[q].answers.len();
        println!();
        print!("{}", question(q));
        let pick = loop {
            match quiz_answer(q, &ask(&format!("Your answer, 0 to {n}: "))?) {
                Some(p) => break p,
                None => println!("Type a number from 1 to {n}, or 0 if you're not sure."),
            }
        };
        let next = pick.map_or(Next::Unknown, |k| QUESTIONS[q].answers[k].next);
        answers.push(said(q, pick));
        match next {
            Next::Ask(n) => q = n,
            Next::Is(l) => break Some(l),
            Next::Unknown => break None,
        }
    };
    println!();
    let Some(l) = found else {
        println!("The questions don't tell which player it is. rockslop can look at it on USB: it only reads.");
        confirm(o, "Look for it on USB now")?;
        return triage(o, answers);
    };
    match l.brand {
        Some(b) => println!("It looks like the {} ({b}).", l.name),
        None => println!("It looks like the {}.", l.name),
    }
    println!("Check that yours has:");
    for line in l.looks {
        println!("  {line}");
    }
    println!("Not sure? {} describes the {}, with photos.", l.page(), l.name);
    if let What::Board(b) = l.what {
        println!("Or let rockslop look: rockslop-cli probe {} names the model over USB, and writes nothing.", b.kind().id());
    }
    println!();
    // a release with a build for it (the demo has them all), and for a
    // model that waits for its release, the newest naming it
    let rels = if o.demo { None } else { Some(rockslop::releases::list()) };
    let list = match &rels {
        Some(Ok(l)) => Some(l),
        _ => None,
    };
    let listed = match (l.what, list) {
        (What::Board(b), Some(list)) if b.waits() => match list.deciding(b.target()) {
            Some((r, a)) => match rockslop::releases::boards(r, a) {
                Ok(m) => Some(m),
                Err(e) => {
                    println!("(the newest release couldn't be read: {e})");
                    None
                }
            },
            None => None,
        },
        _ => None,
    };
    match l.verdict(|b| rockslop::quiz::offered(b, list, listed.as_deref())) {
        Verdict::Install(b) => {
            println!("Rockbox runs on the {}: rockslop-cli flash {}", l.name, b.id());
            if let Some(Err(e)) = &rels {
                println!("(the releases couldn't be checked: {e})");
            }
        }
        Verdict::Soon(_) => println!("Sorry: there's no Rockbox for the {} yet. Come back soon.", l.name),
        Verdict::Rejected => println!("Sorry: the {}'s chip can't run Rockbox.", l.name),
        Verdict::Unknown => {
            println!("Nobody knows what's inside the {} yet: rockslop can find out, and it only reads.", l.name);
            confirm(o, "Look for it on USB now")?;
            return triage(o, answers);
        }
    }
    if matches!(l.what, What::Board(_) | What::Rejected) {
        println!("Not it? rockslop-cli triage looks at it on USB.");
    }
    Ok(())
}

/// Triage: wait for a player to turn up on USB (or one of the chips
/// rockslop knows, plugged in already), say what it is, and read what can
/// be read without writing to it, into an archive for a bug report.
fn triage(o: &Opts, answers: Vec<(String, String)>) -> Result<(), String> {
    let mut h = hub(o);
    h.send(Cmd::Survey(true));
    say("Plug the player in, switched on, as you normally would. If it asks how to connect, choose Charge & Transfer (not charge only): rockslop can't see it otherwise. rockslop watches USB for a device that wasn't there before, and writes nothing to it.");
    say("Know how to put it in download mode? Plug it in that way instead: triage reads the most there, and skips the steps to get there.");
    let t0 = Instant::now();
    let (base, mut p) = turned_up(&mut h, o.new, o.wait, Duration::from_secs(10))?;
    if let (Class::Known { family, rom: false }, false) = (Class::of(&p), o.as_is) {
        println!("found    {} ({}, in its own firmware)", p.describe(), Class::of(&p).chip().unwrap_or("?"));
        p = download_mode(&mut h, o, base, p, family, t0)?;
    }
    let class = Class::of(&p);
    println!("found    {}", p.describe());
    println!("what     {}", class.label(&p));
    match class {
        Class::Known { family: Family::Lark, rom: false } => println!("This player has an Actions chip; which one, only its download mode tells. We may not support it yet, but we can learn it."),
        Class::Known { family, rom } => {
            println!("This player uses the same chip as the {}. We don't support it yet, but we can learn it.", family.kind().name());
            if !rom {
                println!("In download mode, triage reads its flash too: the {}'s steps may work on it.", family.kind().name());
            } else if family == triage::Family::Sl6801 {
                println!("Triage then tests its keys: keep your hands off the player until rockslop asks you to press them.");
            }
        }
        Class::Actions => println!("This player has an Actions chip, but not the TS17's. We don't support it yet, but we can learn it."),
        Class::Rockbox(b) => {
            println!("This player runs rockslop's Rockbox already: it's a {}. rockslop-cli flash {} updates it.", b.name(), b.id());
            return Ok(());
        }
        Class::Unknown => println!("rockslop doesn't recognise this USB device. Report it, with photos of the player, and we'll have a look."),
    }
    confirm(o, "Triage it (it only reads)")?;
    h.send(Cmd::Triage { usb: p, answers });
    let r = run(&mut h, true, None);
    // done or not, it's still in download mode: the way out
    if let Some((how, stays)) = triage::way_out(class) {
        say(&format!("{how}{}", if stays { format!(" {}", triage::WAY_OUT[4]) } else { String::new() }));
    }
    r
}

/// The bus at the start and the player to triage: one that turns up within
/// `wait`, or (unless `new`) one of ours plugged in already, taken once
/// nothing has turned up for `settle` (it may be another one, or another
/// session's).
fn turned_up(h: &mut Hub, new: bool, wait: Duration, settle: Duration) -> Result<(Vec<Plugged>, Plugged), String> {
    let t0 = Instant::now();
    let mut base: Option<Vec<Plugged>> = None;
    let mut now = Vec::new();
    let (mut waited, mut hinted) = (false, false);
    loop {
        let mut look = false;
        for e in h.poll() {
            if let Event::Bus(all) = e {
                let b = base.get_or_insert_with(|| all.clone());
                // one that left is forgotten: back on the same port (another
                // player there, or this one in download mode), it's new
                b.retain(|x| all.iter().any(|p| triage::same(x, p)));
                (now, look) = (all, true);
            }
        }
        // the bus is reported only when it changes: one plugged in already
        // is taken from the last report. (Never ask for another here: the
        // hub looks at the bus only while no command comes in.)
        let settled = t0.elapsed() >= settle;
        if let (Some(b), true) = (&mut base, look || (waited && settled)) {
            let found = if new { triage::pick_new(b, &now) } else { triage::pick(b, &now) }.cloned();
            match found {
                Some(p) if triage::was_there(b, &p) && !settled => {
                    if !waited {
                        println!("plugged in already: {} (taken in {} s unless a player turns up; --new waits for one)", p.describe(), settle.as_secs());
                        waited = true;
                    }
                }
                // a player running our Rockbox: nothing to triage in it.
                // Say so, and go on watching (it may be another one, or the
                // one to triage on its way to download mode)
                Some(p) if matches!(Class::of(&p), Class::Rockbox(_)) => {
                    if let Class::Rockbox(m) = Class::of(&p) {
                        println!("runs Rockbox already: {} ({}; rockslop-cli flash {} updates it). Still watching.", p.describe(), m.name(), m.id());
                    }
                    b.retain(|x| !triage::same(x, &p));
                    b.push(p);
                }
                Some(p) => return Ok((base.unwrap_or_default(), p)),
                None => {}
            }
        }
        if !hinted && t0.elapsed() > Duration::from_secs(20) {
            say("Nothing new yet. Is it switched on, and set to Charge & Transfer if it asked? Some players only show up while a key is held as the cable goes in: try again holding M, or the centre key.");
            hinted = true;
        }
        if t0.elapsed() > wait {
            return Err(err!(E809, "nothing new turned up on USB in {} s", wait.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Walk the user to a `family` player's download mode, watching the bus
/// from `base` for it to come back there: the player in download mode.
fn download_mode(h: &mut Hub, o: &Opts, mut base: Vec<Plugged>, mut p: Plugged, family: Family, t0: Instant) -> Result<Plugged, String> {
    let keys = match family {
        Family::Sl6801 => "Down first (the bottom of the round pad, VOL on some), then Left (previous), then Right (next), then the others",
        Family::Sl6806 => "M first, then Power + Vol-, then Vol-, then the others",
        Family::Lark => "the on/off key first, then the others",
    };
    println!("Triage reads the most in download mode.");
    if family == Family::Lark {
        say(&format!("{} {}", triage::ACTIONS_FIRST, triage::WAY_OUT[3]));
        println!("Rather not? Press Ctrl+C now; rockslop-cli triage --as-is does without it.");
    }
    println!("To get there:");
    println!("  1. Unplug the player and switch it off.");
    println!("  2. Hold one key and plug the cable back in. Keep holding about 3 seconds, then let go.");
    say("  3. rockslop says whether it worked, a few seconds later. (In download mode the screen stays dark.) If it didn't, unplug it and try the next key.");
    println!("  Try {keys}.");
    println!("(Can't get there? rockslop-cli triage --as-is saves what USB tells.)");
    let mut gone = false;
    loop {
        for e in h.poll() {
            let Event::Bus(all) = e else { continue };
            if !gone && !all.iter().any(|q| triage::same(q, &p)) {
                gone = true;
                // what was there at the start and still is: anything else
                // is the player back
                base.retain(|b| all.iter().any(|q| triage::same(b, q)));
                println!("download mode: not yet (unplugged: waiting for it to come back)");
            }
            if !gone {
                continue;
            }
            if let Some(q) = triage::pick_family(&base, &all, family) {
                if Class::of(q).readable().is_some() {
                    println!("download mode: YES. Let go of the key.");
                    return Ok(q.clone());
                }
                println!("download mode: not yet (it started normally again: try the next key)");
                (p, gone) = (q.clone(), false);
            }
        }
        if t0.elapsed() > o.wait {
            return Err(err!(E810, "the player didn't come up in download mode in {} s (rockslop-cli triage --as-is saves what USB tells)", o.wait.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn hub(o: &Opts) -> Hub {
    if o.demo {
        Hub::start(Box::new(Sim::new(4.0, None)))
    } else {
        #[cfg_attr(not(feature = "bench"), allow(unused_mut))]
        let mut real = Real::new();
        #[cfg(feature = "bench")]
        (real.bench = o.bench);
        Hub::start(Box::new(real))
    }
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Rom => "download mode",
        Mode::Stock => "stock firmware",
        Mode::Rockbox => "Rockbox",
    }
}

/// `status`'s line for a player. Actions' stock firmware shows one USB id
/// on every maker's player, so it isn't called a TS17.
fn seen_line(s: &Seen) -> String {
    match (s.kind, s.mode) {
        (Kind::Ts17, Mode::Stock) => "Actions, in its own firmware".into(),
        _ => format!("{:5} {}", s.board.map_or(s.kind.name(), Board::name), mode_name(s.mode)),
    }
}

fn status(o: &Opts) -> Result<(), String> {
    let mut h = hub(o);
    let t0 = Instant::now();
    // the worker scans every 250 ms; give it a moment
    while t0.elapsed() < Duration::from_millis(700) {
        h.poll();
        std::thread::sleep(Duration::from_millis(50));
    }
    if h.seen.is_empty() {
        println!("no player connected");
    }
    for s in &h.seen {
        let access = if s.access { "" } else { " (no permission to open it)" };
        println!("{}{access}", seen_line(s));
    }
    Ok(())
}

fn check(path: &Path) -> Result<Package, String> {
    let mut p = Package::open(path)?;
    let mut bar = Bar::new();
    p.verify(|f, _| bar.set("checking", f))?;
    bar.done();
    println!("target   {}", p.get("target").unwrap_or("?"));
    let models: Vec<String> = p.boards().iter().map(|b| Board::from_id(b).map_or(b.clone(), |b| b.name().to_string())).collect();
    println!(
        "models   {}{}",
        models.join(", "),
        if p.get("boards").is_none() { "  (no boards line: the target's first model only)" } else { "" }
    );
    if let Some(v) = p.get("version") {
        println!("version  {v}");
    }
    if let Some(f) = p.get("flavour") {
        println!("flavour  {f}");
    }
    let reset = p.reset();
    if !reset.is_empty() {
        let when = if p.usb_reload() { "loaded when USB lets go" } else { "loaded at the next restart" };
        println!("reset    {} settings, on a switch from another build ({when}): {}", reset.len(), reset.join(", "));
    }
    println!("flash    {} bytes in {} image(s)", p.flash_bytes(), p.flash.len());
    println!("card     {} files, {} bytes", p.files.len(), p.card_bytes());
    println!("sha256   all members match SHA256SUMS");
    if matches!(p.get("target"), Some("ts17" | "ts28")) {
        for (s, data) in p.read_flash()? {
            if s.offset == ts17::APP {
                ts17::check_app(&data)?;
                println!("rockbox  for 0x{:06x}, behind the rescue stub: its vectors pass the stub's check", s.offset);
            }
        }
    }
    Ok(p)
}

/// A line typed at the terminal after `prompt`.
fn ask(prompt: &str) -> Result<String, String> {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let read = std::io::stdin().read_line(&mut s).map_err(|e| e.to_string());
    read.and_then(|n| if n == 0 { Err("the input ended".to_string()) } else { Ok(()) }).map_err(|e| err!(E803, "{e}"))?;
    Ok(s)
}

/// Someone at a terminal to answer, for `what`.
fn terminal(what: &str) -> Result<(), String> {
    if !std::io::stdin().is_terminal() {
        return Err(err!(E802, "{what}: pass --yes to confirm when not on a terminal"));
    }
    Ok(())
}

fn cancelled() -> String {
    err!(E801, "cancelled")
}

fn confirm(o: &Opts, what: &str) -> Result<(), String> {
    if o.yes {
        return Ok(());
    }
    terminal(what)?;
    let brakes = if rockslop::device::no_brakes() { "NO BRAKES: " } else { "" };
    if matches!(ask(&format!("{brakes}{what}? Type y for yes. Just Enter means no: "))?.trim().to_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err(cancelled())
    }
}

/// Words wrapped to lines of at most `width` characters.
fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for w in s.split(' ') {
        if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > width {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    out.push(cur);
    out
}

/// The first flash on this computer (every one in the demo): the waiver,
/// read and signed, by typing NO BACKSIES or with --no-backsies.
fn waiver(o: &Opts) -> Result<(), String> {
    if !o.demo && consent::signed() {
        return Ok(());
    }
    println!();
    println!("  POINT OF NO RETURN: before the first flash");
    println!();
    for l in wrap(consent::VIBES, 74) {
        println!("  {l}");
    }
    println!();
    for (k, (head, body)) in consent::CLAUSES.iter().enumerate() {
        println!("  {} of {}: {head}", k + 1, consent::CLAUSES.len());
        for l in wrap(body, 74) {
            println!("  {l}");
        }
        println!();
    }
    for l in wrap(consent::STATEMENT, 74) {
        println!("  {l}");
    }
    println!();
    let how = if o.no_backsies {
        println!("signed with --no-backsies");
        "rockslop-cli --no-backsies"
    } else if std::io::stdin().is_terminal() {
        let s = ask("Type NO BACKSIES to sign (anything else stops here): ")?;
        if !s.split_whitespace().collect::<Vec<_>>().join(" ").eq_ignore_ascii_case("no backsies") {
            return Err(err!(E804, "the waiver was not signed: nothing was flashed"));
        }
        "rockslop-cli, typed"
    } else {
        return Err(err!(E805, "the first flash needs the waiver signed: run this on a terminal and type NO BACKSIES, or pass --no-backsies"));
    };
    if o.demo {
        println!("(demo: the signature isn't saved)");
        return Ok(());
    }
    rockslop::log::line("WAIVER", &format!("signed (version {}), {how}", consent::VERSION));
    match consent::sign(how) {
        Ok(()) => println!("signed: rockslop won't ask again on this computer"),
        Err(e) => eprintln!("could not save the waiver ({e}): it will be asked for again next time"),
    }
    println!();
    Ok(())
}

/// Wait for `kind` (the `model`, if named) in download mode, explaining
/// how to get it there and asking a TS17 on stock firmware, or a YP3
/// running Rockbox, to go there itself.
fn wait_rom(o: &Opts, h: &mut Hub, kind: Kind, model: Option<Board>) -> Result<(), String> {
    h.send(Cmd::Watch(Some(kind)));
    let t0 = Instant::now();
    let mut said: Option<Option<(Mode, bool)>> = None;
    let mut kicked = false;
    let mut by_hand = false;
    // The bus is judged only from a fresh look: one that came in since the
    // start (or after a second: nothing changed), and again since any
    // asking. The hub doesn't look while it asks, so until its next look
    // a player already back in download mode still shows as it was.
    let mut fresh = false;
    let mut minutes = 0;
    loop {
        for e in h.poll() {
            match e {
                Event::Log(l, s) => log(l, &s),
                Event::Failed(e) => return Err(e),
                Event::Presence(_) => fresh = !h.busy,
                _ => {}
            }
        }
        if !kicked && t0.elapsed() > Duration::from_secs(1) {
            fresh = true;
        }
        if !fresh {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let s = h.find(kind).map(|s| (s.mode, s.access));
        // a model its Rockbox's USB id tells (the M7's)
        let told = h.find(kind).and_then(|s| s.board).or(model);
        // asked, and still running Rockbox: the keys after all
        if kind == Kind::Yp3 && kicked && !by_hand && s.is_some_and(|x| x.0 == Mode::Rockbox) {
            by_hand = true;
            say(&format!("It didn't restart by itself. {}", yp3_by_hand(model)));
        }
        if said != Some(s) {
            said = Some(s);
            match (kind, s) {
                (_, Some((Mode::Rom, true))) => {
                    println!("{} found in download mode. If you are holding a key, let go.", called(kind, model));
                    return Ok(());
                }
                (_, Some((_, false))) => {
                    return Err(err!(E202, "{} is connected but this user may not open it: {}", called(kind, model), permission_hint()))
                }
                (Kind::Yp3, None) => {
                    println!("waiting for the {} in download mode", model.map_or("YP3", Board::name));
                    say(&yp3_by_hand(model));
                }
                (Kind::Yp3, Some((Mode::Rockbox, _))) if !kicked => println!("the {} is running Rockbox: asking it to restart in download mode", model.map_or("YP3", Board::name)),
                (Kind::Yp3, Some((m, _))) => say(&format!("The {} is running {}. {}", model.map_or("YP3", Board::name), mode_name(m), yp3_by_hand(model))),
                (Kind::Ts17, None) => println!("waiting for the {}: connect it over USB, switched on", called(kind, model)),
                (Kind::Ts17, Some((Mode::Stock, _))) => println!("found an Actions player in its own firmware. Many makers' players look like that on USB."),
                (Kind::Ts17, Some((m, _))) => {
                    say(&format!("The {} is running {}. {}", called(kind, told), mode_name(m), lark_by_hand(told)));
                }
                (Kind::Yp4, None) => say(&format!("Waiting for the player. {}", m_usb(model))),
                (Kind::Yp4, Some((m, _))) => say(&format!("The {} is running {}. Unplug it. {}", told.map_or("player", Board::name), mode_name(m), m_usb(told))),
            }
        }
        let asks = match kind {
            Kind::Ts17 => Some(Mode::Stock),
            Kind::Yp3 => Some(Mode::Rockbox),
            Kind::Yp4 => None,
        };
        if asks.is_some() && s.map(|x| x.0) == asks && !kicked && !h.busy {
            kicked = true;
            fresh = false;
            if kind == Kind::Ts17 {
                confirm(o, "Is it a TS17 or TS28? rockslop then restarts it in download mode")?;
                println!("asking it to restart in download mode");
            }
            h.send(Cmd::Kick(kind));
        }
        if t0.elapsed() > o.wait {
            return Err(err!(E201, "timed out waiting for the player"));
        }
        // a minute of silence could be a hang
        if t0.elapsed().as_secs() / 60 > minutes {
            minutes += 1;
            println!("still waiting for the player: {} s left", o.wait.saturating_sub(t0.elapsed()).as_secs());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How a YP3-family player gets to download mode by hand: each board
/// reads its own boot key, and the S and A switch off with a slide
/// switch, the V and T28M with Power; all of them when the model isn't
/// known. Every key by where it is, for someone who can't see it.
fn yp3_by_hand(model: Option<Board>) -> String {
    let tail = "While you hold it, plug in USB, and let go once rockslop says the player is found. The screen stays dark.";
    let held = "Hold the player with the screen facing you and the round pad below it.";
    match model {
        Some(Board::Yp3S) => format!("{held} Unplug it, and slide its power switch, on the bottom edge, to off. Then hold Left, the left side of the round pad. {tail}"),
        Some(Board::Yp3A) => format!("{held} Unplug it, and slide its power switch, on the top edge, to off. Then hold Right, the right side of the round pad. {tail}"),
        // (Right: rockbox issue 73; how it switches off isn't known)
        Some(Board::Mp230) => format!("{held} Unplug it, and switch it off. Then hold Right, the right side of the round pad. {tail}"),
        // (its owner says Left; not tried by anyone else)
        Some(Board::Yp3A2) => format!("{held} Unplug it, and slide its power switch, on the top edge, to off. Then hold Left, the left side of the round pad. If the player isn't found, try again with Right. {tail}"),
        Some(Board::Yp3V) => format!("Unplug it, and switch it off: hold Power, on the right edge. Then hold the volume up key, on the same edge. {tail}"),
        Some(Board::Yp3C) => format!("Hold the player with the screen facing you and its three keys below it. Unplug it, and switch it off: hold the centre key, the round one. Then hold M, the lowest key on the right edge. {tail}"),
        Some(Board::Yp3T28m | Board::Yp3T24m) => format!("Unplug it, and switch it off with Power, on the right edge. Then hold the volume up key, on the same edge. {tail}"),
        Some(Board::Yp3M800 | Board::Yp3B27) => format!("Unplug it, and switch it off with Power, on one of its edges. Then hold the volume up key, also on an edge. {tail}"),
        Some(Board::Yp3T24ms) => format!("Unplug it, and slide its power switch, on the bottom edge, to off. Then hold the volume up key, the upper one on the right edge. {tail}"),
        Some(_) => format!(
            "{held} Unplug it, and switch it off: hold the centre key. Then hold Down, the bottom of the round pad (or the volume up key, if it has volume keys on the side). {tail} Or, plugged in, hold Down and press the reset pinhole on the right edge with a pin."
        ),
        None => format!(
            "{held} Unplug it, switch it off, then hold its download key. Which key depends on the model:\n\
             YP3, with no switch and no keys on its edges: switch it off by holding the centre key, then hold Down, the bottom of the pad.\n\
             YP3-S, with a slide switch on the bottom edge: slide it to off, then hold Left, the left side of the pad.\n\
             YP3-A, with a slide switch on the top edge: slide it to off, then hold Right, the right side of the pad. If it isn't found that way, Left: some that look the same take that.\n\
             YP3-V, with power and volume keys on the right edge: hold Power to switch it off, then hold volume up.\n\
             YP3-C, with a clip on the back and three keys under the screen: hold the centre key to switch it off, then hold M, the lowest key on the right edge.\n\
             YP3-M800, with a flat front whose keys don't click and a slot for a strap in a corner: switch it off with Power, then hold volume up, both on its edges.\n\
             {tail}"
        ),
    }
}

/// The player's name in a question or an answer: the TS17's family by its
/// model, where that is known (the YP3 family's isn't, before its flash is
/// read, whatever was named).
fn called(kind: Kind, model: Option<Board>) -> &'static str {
    match (kind, model) {
        (Kind::Ts17, None) => "TS17 or TS28",
        (Kind::Ts17, Some(b)) => b.name(),
        _ => kind.name(),
    }
}

/// How a TS17 or TS28 running Rockbox gets to download mode by hand: each
/// has its own key (`ts17::HELP`, `HELP_TS28`), both when the model isn't
/// known.
fn lark_by_hand(model: Option<Board>) -> String {
    let ts17 = "Down, the bottom of the ring of keys, or the power key, on the bottom edge";
    let ts28 = "volume up, the upper key on the right edge";
    let key = match model {
        Some(Board::Ts28) => format!("hold {ts28}"),
        Some(_) => format!("hold {ts17}"),
        None => format!("hold its download key. On the TS17: {ts17}. On the TS28: {ts28}"),
    };
    format!("Unplug it and switch it off. Then {key}. Plug in USB, and keep holding until rockslop says it is found. (Or in Rockbox: System > Debug > Reboot to USB download mode.)")
}

/// How a YP4-family player gets to download mode: its own key, or all
/// three when the model isn't known.
fn m_usb(model: Option<Board>) -> String {
    let place = |b: Board| match b {
        Board::Yp4 => "M, the separate key above and to the left of the round pad",
        Board::P20 => "the round key below the screen and both volume keys, all three together",
        Board::M7 => "Power, on the left edge, and volume down, on the right edge, together",
        _ => "volume down, on the right edge",
    };
    let key = match model.filter(|b| b.rom_key().is_some()) {
        Some(b) => format!("hold {}", place(b)),
        None => format!("hold its download key. On the YP4: {}. On the M7: {}. On the D30: {}. On the P20: {}", place(Board::Yp4), place(Board::M7), place(Board::D30), place(Board::P20)),
    };
    format!("Switch the player off, then {key}. While you hold, plug in USB, and keep holding until rockslop says it is found.")
}

/// The YP4 family's download mode may close soon after it opens: the user
/// confirms, then connects it, and the job starts the moment it answers.
/// A flash cut short is recovered the same way.
fn arm_yp4(o: &Opts, h: &mut Hub, model: Option<Board>, what: &str) -> Result<(), String> {
    // the backend's prompts name this model's key
    if let Some(b) = model {
        h.send(Cmd::Pick(b));
    }
    println!("if its battery is nearly flat, charge it on USB first");
    confirm(o, what)?;
    say(&m_usb(model));
    say("If it stops part way, nothing is lost for good: do the same again, and run this again.");
    Ok(())
}

fn permission_hint() -> &'static str {
    if cfg!(target_os = "linux") {
        "install the udev rule from the README, or run as root"
    } else if cfg!(target_os = "macos") {
        "run with sudo"
    } else {
        "install the WinUSB driver for it with Zadig"
    }
}

fn probe(o: &Opts, kind: Kind, model: Option<Board>) -> Result<(), String> {
    let mut h = hub(o);
    wait_rom(o, &mut h, kind, model)?;
    h.send(Cmd::Probe(kind));
    run(&mut h, false, None)
}

/// Leave download mode: reset the player into whatever its flash holds.
/// Nothing is read back and nothing is written.
fn boot(o: &Opts, kind: Kind, model: Option<Board>) -> Result<(), String> {
    let mut h = hub(o);
    wait_rom(o, &mut h, kind, model)?;
    h.send(Cmd::Boot(kind));
    run(&mut h, false, None)
}

/// The YP3 family's model flag, in the player's flash: what Rockbox trusts
/// before it guesses the model. Setting or clearing rewrites that sector
/// only.
fn board_flag(o: &Opts, action: FlagAction) -> Result<(), String> {
    let mut h = hub(o);
    wait_rom(o, &mut h, Kind::Yp3, None)?;
    if action == FlagAction::Show {
        h.send(Cmd::Flag(action));
        return run(&mut h, false, None);
    }
    waiver(o)?;
    // what the player is first, so that the question is an informed one
    h.send(Cmd::Probe(Kind::Yp3));
    run(&mut h, false, None)?;
    let what = match action {
        FlagAction::Set(b, _) => format!("Write the model flag {} to the player's flash (its firmware stays as it is)", b.id()),
        _ => "Erase the model flag in the player's flash: Rockbox tells the model itself again".to_string(),
    };
    confirm(o, &what)?;
    h.send(Cmd::Flag(action));
    run(&mut h, true, None)
}

/// The releases on GitHub with a package for `target` (every player's,
/// with none), newest first.
fn releases(target: Option<&str>) -> Result<(), String> {
    let list = rockslop::releases::list()?;
    if let Some(e) = &list.stale {
        eprintln!("GitHub can't be asked ({e}): the list from last time");
    }
    let targets = target.map_or(vec!["yp3", "yp3t28m", "ts17", "ts28"], |t| vec![t]);
    let mut any = false;
    // the YP3 family's accessible build has lines of its own
    let pairs = targets.into_iter().flat_map(|t| [Flavour::Standard, Flavour::Accessible].map(|f| (t, f)));
    for (t, f) in pairs {
        let latest = list.latest(t, f).map(|(r, _)| r.id);
        for (r, a) in list.for_target(t, f) {
            any = true;
            let mut notes = Vec::new();
            if f == Flavour::Accessible {
                notes.push(f.id());
            }
            if Some(r.id) == latest {
                notes.push("latest");
            }
            if r.prerelease {
                notes.push("prerelease");
            }
            if rockslop::releases::cached(r, a).is_some() {
                notes.push("downloaded");
            }
            println!("{:8} {:24} {}  {:5.1} MiB  {}", target_name(t), r.tag, r.date, a.size as f64 / 1048576.0, notes.join(", "));
        }
    }
    for (b, r, a) in Board::ALL.into_iter().filter(|b| target.is_none_or(|t| t == b.target())).filter_map(|b| list.test_build(b, Flavour::Standard).map(|(r, a)| (b, r, a))) {
        any = true;
        println!("{:8} {:24} {}  {:5.1} MiB  test build: rockslop-cli flash {}", b.name(), r.tag, r.date, a.size as f64 / 1048576.0, b.id());
    }
    if !any {
        println!("no releases yet: {}", rockslop::releases::page());
    }
    Ok(())
}

/// COMMAND PLAYER, COMMAND PLAYER VERSION or COMMAND PLAYER FILE: the
/// package, fetched unless it is a file (which must be for that player), and
/// the model named.
fn package_for(o: &Opts, args: &[String]) -> Result<(PathBuf, Option<Board>), String> {
    let named = Board::from_id(&args[1].to_ascii_lowercase());
    let (Some(b), Some(at)) = (named, args.get(2).filter(|a| Path::new(a).exists() || a.ends_with(".tar.xz"))) else {
        return Ok((fetch(target_arg(args.get(1)).unwrap_or_default(), named, args.get(2).map(String::as_str), o.flavour)?, named));
    };
    let its: Vec<Board> = Package::open(Path::new(at))?.boards().iter().filter_map(|m| Board::from_id(m)).collect();
    // (`yp3` and `yp4` name the family as often as the model)
    if !its.iter().any(|m| *m == b || b.id() == b.kind().id() && m.kind() == b.kind()) {
        let its: Vec<&str> = its.iter().map(|m| m.name()).collect();
        let its = if its.is_empty() { "no player rockslop knows".into() } else { its.join(", ") };
        return Err(not_for(&file_name(Path::new(at)), b, &format!("it is for {its}")));
    }
    // (the family's name on a package for another of its models is no pick)
    Ok((at.into(), named.filter(|b| its.contains(b))))
}

/// The refusal of release `tag` for model `b`, which it isn't for.
/// `other`: another release is.
fn not_in(b: Board, tag: &str, other: bool) -> String {
    if other {
        return not_for(tag, b, &format!("without a version, rockslop picks one that is: rockslop-cli flash {}", b.id()));
    }
    match b.port_issue() {
        Some(_) => rockslop::device::board::no_port(b),
        None => not_for(tag, b, "no release for it is out"),
    }
}

fn not_for(what: &str, b: Board, but: &str) -> String {
    err!(E813, "{what} is not for the {} ({but}). Nothing was done", b.name())
}

/// Release `version` (the latest without one) of `kind`'s package,
/// downloaded unless it is here already.
/// `flavour`: the build, if named (remembered then); else the one picked
/// last time, the ordinary one at first. `model`: the one named, which may
/// have a test build of its own.
fn fetch(target: &str, model: Option<Board>, version: Option<&str>, flavour: Option<Flavour>) -> Result<PathBuf, String> {
    let name = target_name(target);
    if let Some(f) = flavour {
        rockslop::releases::choose_flavour(target, f);
    }
    let flavour = flavour.unwrap_or_else(|| rockslop::releases::chosen_flavour(target));
    let list = rockslop::releases::list()?;
    if let Some(e) = &list.stale {
        eprintln!("GitHub can't be asked ({e}): the list from last time");
    }
    // a model with a test build: is the newest release for it by now?
    let test = model.and_then(|b| list.test_build(b, flavour));
    let listed = test.and(list.deciding(target)).and_then(|(r, a)| rockslop::releases::boards(r, a).ok());
    let found = match version {
        _ if flavour == Flavour::Accessible && !list.accessible(target) => {
            return Err(err!(E808, "no {name} release has an accessible build: --standard installs the ordinary one, which doesn't speak"))
        }
        Some(v) => list.find(target, v, flavour).or_else(|| test.filter(|(r, _)| r.tag == v)).ok_or_else(|| err!(E806, "no release {v} with a {name} package: see rockslop-cli releases"))?,
        None => list.pick(target, model, flavour, listed.as_deref()).ok_or_else(|| err!(E807, "no {name} release yet: {}", rockslop::releases::page()))?,
    };
    let (r, a) = found;
    // a model no package is for yet: said before 35 MB, not after. (The
    // models unread: the package says it once it's here.)
    if let Some(b) = model.filter(|b| b.waits() && r.only.as_deref() != Some(b.id())) {
        if rockslop::releases::boards(r, a).is_ok_and(|l| !b.listed(Some(&l))) {
            return Err(not_in(b, &r.tag, version.is_some() && (test.is_some() || list.deciding(target).and_then(|(r, a)| rockslop::releases::boards(r, a).ok()).is_some_and(|l| b.listed(Some(&l))))));
        }
    }
    if let (Some(_), Some(b)) = (&r.only, model) {
        println!("a test build, for the {} only: no release is for it yet", b.name());
    }
    if flavour == Flavour::Accessible {
        println!("{name} {}, {}, the accessible build: it speaks once its card is filled (the ordinary one: --standard)", r.tag, r.date);
    } else {
        println!("{name} {}, {}", r.tag, r.date);
    }
    rockslop::log::line("FETCH", &format!("{} {} from {}", a.name, r.date, a.url));
    let mut bar = Bar::new();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let p = rockslop::releases::fetch(r, a, &stop, |n, of| bar.set("download", n as f32 / of.max(1) as f32))?;
    bar.done();
    rockslop::log::line("FETCH", &format!("at {}", p.display()));
    Ok(p)
}

fn english_only() -> String {
    err!(E178, "this release's Rockbox is English only: it has no language slot")
}

/// `languages PACKAGE`: the player languages a package offers.
fn languages(path: &Path) -> Result<(), String> {
    let pkg = Package::open(path)?;
    let slot = pkg.lang_slot().transpose()?.ok_or_else(english_only)?;
    println!("slot     0x{:06x}, {} KiB (XIP 0x{:06x}), string ids 0x{:08x}", slot.offset, slot.size / 1024, slot.xip, slot.ids);
    println!("english  (the slot erased)");
    for l in pkg.languages().iter().filter(|l| *l != rockslop::langslot::ENGLISH) {
        println!("{l}");
    }
    Ok(())
}

/// `lang-slot PACKAGE NAME OUT [IDS OFFSET,SIZE,XIP]`: the slot image a
/// flash would write, into a file (for the firmware's tests); IDS and the
/// slot stand in for a package's MANIFEST lines.
fn lang_slot(a: &[String]) -> Result<(), String> {
    let pkg = Package::open(Path::new(&a[0]))?;
    let slot = match a {
        [_, _, _, ids, at] => rockslop::langslot::Slot::of(Some(at), Some(ids)),
        _ => pkg.lang_slot(),
    };
    let slot = slot.transpose()?.ok_or_else(english_only)?;
    let img = rockslop::langslot::image(&pkg, &a[1], slot)?;
    let len = img.iter().rposition(|&b| b != 0xff).map_or(0, |i| i + 1);
    std::fs::write(&a[2], &img).map_err(|e| err!(E180, "{}: {e}", a[2]))?;
    println!("{}: {} bytes used of {}", a[2], len, img.len());
    println!("sha256 of the slot      {}", rockslop::pkg::hex(&rockslop::pkg::sha256(&img)));
    Ok(())
}

/// `--player-lang` names one of the package's languages, and the package
/// has a language slot for it.
fn player_lang(o: &Opts, pkg: &Package) -> Result<(), String> {
    let Some(want) = &o.player_lang else { return Ok(()) };
    let slot = pkg.lang_slot().transpose()?;
    let langs = pkg.languages();
    if slot.is_none() || langs.is_empty() {
        return Err(english_only());
    }
    if want != rockslop::langslot::ENGLISH && !langs.contains(want) {
        return Err(err!(E179, "this release has no language {want:?}; it has: {}", langs.join(" ")));
    }
    Ok(())
}

fn target(pkg: &Package) -> Result<Kind, String> {
    match pkg.get("target") {
        Some(t) if Board::kind_of_target(t).is_some() => Ok(Board::kind_of_target(t).unwrap()),
        t => Err(err!(E151, "package target {t:?} is not a supported player")),
    }
}

fn has_test_build(b: Board) -> bool {
    rockslop::releases::list().is_ok_and(|l| l.test_build(b, Flavour::Standard).is_some())
}

/// `named`: the model named on the command line (`flash yp3-v TAG`), if any.
fn flash(o: &Opts, path: &Path, named: Option<Board>) -> Result<(), String> {
    let pkg = check(path)?;
    let kind = target(&pkg)?;
    player_lang(o, &pkg)?;
    waiver(o)?;
    if !pkg.files.is_empty() {
        println!("put a microSD card in the player before flashing: Rockbox needs it");
    }
    let mut h = hub(o);
    // a YP4 and a D30 look the same in download mode: the package's
    // target is the user's word for which this is. Elsewhere a target is a
    // family's package (yp3: the YP3, S, A and V), so only a model named
    // on the command line is one picked.
    let model = named.or_else(|| Board::from_id(pkg.get("target").unwrap_or("")).filter(|_| kind == Kind::Yp4));
    if kind == Kind::Yp4 {
        let name = model.map_or(kind.name(), Board::name);
        if o.any_board {
            say(&format!("--any-board: if rockslop doesn't know this player, it goes on all the same. {}", rockslop::device::SCREEN_RISK));
        }
        arm_yp4(o, &mut h, model, &format!("Back up and flash the {name} with {}", file_name(path)))?;
    } else {
        // (a TS17's and a TS28's packages differ: the target is the model)
        let its = model.or_else(|| Board::from_id(pkg.get("target").unwrap_or("")).filter(|_| kind == Kind::Ts17));
        wait_rom(o, &mut h, kind, its)?;
        confirm(o, &format!("Back up and flash {} with {}", called(kind, its), file_name(path)))?;
    }
    // `yp3` names the family as often as the model: only another name is a
    // pick for the model flag
    let pick = named.filter(|b| *b != Board::Yp3).map(|b| (b, flag::How::Cli));
    // a build that can't say which model it is is asked for here, and a
    // YP3-S or YP3-A named is checked by its keys, unless there's no one to
    // ask (`--yes`) or no terminal
    let ask = (kind == Kind::Yp3 && !o.yes && std::io::stdin().is_terminal()).then_some(flag::How::Cli);
    h.send(Cmd::Flash { kind, package: path.to_path_buf(), any_board: o.any_board, model, pick, ask, lang: o.player_lang.clone() });
    run(&mut h, true, Some(path)).map_err(|e| {
        if ["E158", "E303", "E309", "E312", "E314"].iter().any(|c| e.starts_with(c)) {
            let risk = if kind == Kind::Yp4 { format!("\n{}", rockslop::device::SCREEN_RISK) } else { String::new() };
            format!("{e}\nto flash it anyway, at your own risk (the backup still comes first): add --any-board{risk}")
        } else if e.starts_with("E304") {
            format!("{e}\nto triage it: rockslop-cli triage")
        } else if let Some(b) = Board::ALL.into_iter().find(|b| e.starts_with("E159") && e.contains(&format!("the {} isn't", b.name())) && has_test_build(*b)) {
            format!("{e}\nthere is a test build for it: rockslop-cli flash {}", b.id())
        } else {
            e
        }
    })?;
    if kind == Kind::Ts17 {
        println!();
        for l in wrap(ts17::help(pkg.get("target").unwrap_or("")), 74) {
            println!("{l}");
        }
    }
    Ok(())
}

/// Only the card, in a card reader, past Rockbox's USB disk: any player's
/// card.
fn reader(o: &Opts, path: &Path) -> Result<(), String> {
    let pkg = check(path)?;
    let kind = target(&pkg)?;
    if pkg.files.is_empty() {
        println!("this package has nothing for the card");
        return Ok(());
    }
    println!("Switch the player off, take its microSD card out, and put it in a card reader on this computer. rockslop waits for it.");
    let mut h = hub(o);
    h.send(Cmd::FindCard);
    let offer = 'wait: loop {
        for e in h.poll() {
            match e {
                Event::Log(l, s) => log(l, &s),
                Event::CardOffer(c) => break 'wait c,
                Event::Failed(e) => return Err(e),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let gb = offer.size as f64 / 1e9;
    println!("card     {} ({gb:.1} GB, {}) at {}", offer.label, offer.fs, offer.mount.display());
    if let Some(r) = &offer.record {
        println!("         rockslop set it up before: {r}");
    }
    confirm(o, &format!("Copy the {}'s card files onto {}", target_called(&pkg, kind), offer.label))?;
    h.send(Cmd::SyncTo { kind, package: path.to_path_buf(), mount: offer.mount });
    run(&mut h, true, Some(path))?;
    println!("put the card back in the player, then switch it on");
    same_version(&pkg);
    Ok(())
}

/// The player a package is for, by its target: a family's name where the
/// package is the whole family's.
fn target_called(pkg: &Package, kind: Kind) -> &'static str {
    match Board::from_id(pkg.get("target").unwrap_or("")) {
        Some(b) if kind != Kind::Yp3 => b.name(),
        _ => kind.name(),
    }
}

/// After a copy of only the card: nothing here saw the player's firmware.
fn same_version(pkg: &Package) {
    let v = pkg.get("version").unwrap_or("?");
    say(&format!("The card now holds Rockbox {v}. The player's own firmware must be the same version (rockslop can't see it from here): on the player, look in System, Rockbox Info. If it differs, plugins and music won't open until you install {v} on the player too."));
}

/// Only the card: Rockbox running, with this package's firmware in flash.
fn sync(o: &Opts, path: &Path) -> Result<(), String> {
    let pkg = check(path)?;
    let kind = target(&pkg)?;
    if pkg.files.is_empty() {
        println!("this package has nothing for the card");
        return Ok(());
    }
    println!("for a {} whose flash holds this firmware already, running Rockbox and plugged in", target_called(&pkg, kind));
    confirm(o, &format!("Update the {}'s card from {}", target_called(&pkg, kind), file_name(path)))?;
    let mut h = hub(o);
    h.send(Cmd::Sync { kind, package: path.to_path_buf() });
    run(&mut h, true, Some(path))?;
    same_version(&pkg);
    Ok(())
}

/// A path's last part: the whole of one is a lot to listen to.
fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// A file that isn't a package: a whole-flash image.
fn is_image(arg: &str) -> bool {
    Path::new(arg).is_file() && !arg.ends_with(".tar.xz")
}

/// The stock backup for the player, of those that fit it (`fit`): the only
/// one, or the one the user picks. `why`: the image given doesn't fit, so
/// even one alone is asked about.
fn pick(o: &Opts, kind: Kind, fit: &[backup::Backup], why: Option<String>) -> Result<PathBuf, String> {
    if let ([one], None) = (fit, &why) {
        println!("image    {}", one.path.display());
        confirm(o, &format!("Restore {} from this image", kind.name()))?;
        return Ok(one.path.clone());
    }
    let one_given = why.is_some();
    let e = why.unwrap_or_else(|| rockslop::device::real::which(None, fit));
    if o.yes || !std::io::stdin().is_terminal() {
        return Err(format!("{e}\nto restore one of them, give its file:\n  rockslop-cli restore {} FILE", kind.id()));
    }
    println!("{}", if one_given { "that image is not this player's, and nothing was written. These stock backups fit it:" } else { "these stock backups fit this player, and they differ:" });
    for (k, b) in fit.iter().enumerate() {
        let size = std::fs::metadata(&b.path).map_or(0, |m| m.len());
        println!("  {}. {} UTC, {} KiB, {} ({})", k + 1, b.stamp, size >> 10, b.path.display(), backup::what(kind, b));
    }
    let n = ask(&format!("Which one is this player's own? Type its number, 1 to {}. Just Enter stops: ", fit.len()))?;
    match n.trim().parse::<usize>().ok().and_then(|n| fit.get(n.wrapping_sub(1))) {
        Some(b) => Ok(b.path.clone()),
        None => Err(cancelled()),
    }
}

/// An image with no checksum to check it by goes on only if someone at the
/// terminal says so to this question (`--yes` doesn't), or as
/// --effing-send-it.
fn agree_unsummed(o: &Opts, kind: Kind, p: &Path) -> Result<(), String> {
    let e = backup::no_sum(p);
    if o.yes || !std::io::stdin().is_terminal() {
        return Err(format!("{e}\nto write it all the same, with no checks on what it is:\n  rockslop-cli flash {} FILE --effing-send-it", kind.id()));
    }
    println!("{e}. If it is damaged, the player may not start again.");
    confirm(o, "Restore it all the same")
}

fn restore(o: &Opts, kind: Kind, model: Option<Board>, image: Option<PathBuf>) -> Result<(), String> {
    let mut unsummed = false;
    // (none: several here could be the player's; which, it tells once read)
    let mut image = match image {
        Some(p) if o.send_it => {
            say(&format!("--effing-send-it: {} goes on as it is. No checks on what it is: model, unit, stock or not, boot loader. The player's flash is backed up first, and only its firmware window is written (never the boot loader, table or settings). If it doesn't start, the way back is its backup, from download mode.", p.display()));
            if kind == Kind::Yp4 {
                say(&format!("If the image is another model's: {}", rockslop::device::SCREEN_RISK));
            }
            Some(p)
        }
        Some(p) => {
            // any image will do (an older Rockbox, say), once it passes the checks
            let c = backup::check_image(kind, &p)?;
            match (c.known, c.stock) {
                (Some((b, v)), true) => println!("firmware {v} (known {} stock)", b.name()),
                (_, true) => println!("firmware not a stock version rockslop knows"),
                (_, false) if c.rockbox => println!("firmware has Rockbox in it: not stock"),
                (_, false) => println!("firmware is not whole stock: half written, or changed since"),
            }
            if !c.sure {
                agree_unsummed(o, kind, &p)?;
                unsummed = true;
            }
            Some(p)
        }
        None => match backup::own(kind, model.as_slice(), None) {
            backup::Own::One(b) => Some(b.path),
            backup::Own::Several(_) => None,
            backup::Own::None => {
                // why each one here isn't taken: another model's, half
                // written, damaged
                for b in backup::list(kind).iter().filter(|b| b.stock) {
                    println!("not used {} ({})", b.path.display(), backup::what(kind, b));
                }
                // a flash leaves a copy on the player's card
                if !o.demo && !matches!(sdcard::look(Some(kind)), Look::Absent) {
                    println!("no stock backup in {}: looking on Rockbox's card", backup::dir().display());
                }
                let card = if o.demo { Ok(None) } else { backup::from_card(kind) };
                match (card, backup::unsummed(kind, model.as_slice(), None)) {
                    (Ok(Some(b)), _) => {
                        println!("found    {} (taken from the card)", b.path.display());
                        Some(b.path)
                    }
                    (_, Some(b)) => {
                        agree_unsummed(o, kind, &b.path)?;
                        unsummed = true;
                        Some(b.path)
                    }
                    (Err(e), None) => return Err(e),
                    (Ok(None), None) => {
                        return Err(err!(
                            E420,
                            "no stock {} backup in {}. rockslop leaves one on the player's card when it flashes: .rockbox/{}-...-stock.bin. Start the player in Rockbox and plug it in to have it found, or pass that file as IMAGE",
                            kind.name(),
                            backup::dir().display(),
                            kind.id()
                        ))
                    }
                }
            }
        },
    };
    let what = |name: &str| match &image {
        Some(p) => {
            println!("image    {}", p.display());
            format!("Restore the {name} from this image")
        }
        None => {
            println!("several stock backups here could be this player's: rockslop reads the player first, to see which fit it");
            format!("Return the {name} to stock")
        }
    };
    let what = what(if kind == Kind::Yp4 { model.map_or(kind.name(), Board::name) } else { called(kind, model) });
    let mut h = hub(o);
    if kind == Kind::Yp4 {
        arm_yp4(o, &mut h, model, &what)?;
    } else {
        wait_rom(o, &mut h, kind, model)?;
        // (which image is asked about once the player is read)
        if image.is_some() {
            confirm(o, &what)?;
        }
    }
    loop {
        let mut fit = Vec::new();
        image = Some(match &image {
            None => {
                h.send(Cmd::FindStock(kind));
                run_for(&mut h, false, None, &mut fit)?;
                pick(o, kind, &fit, None)?
            }
            Some(p) => {
                h.send(Cmd::Restore { kind, image: p.clone(), force: o.send_it, unsummed });
                match run_for(&mut h, true, None, &mut fit) {
                    // the image isn't the player's, and others here are
                    Err(e) if !fit.is_empty() => {
                        unsummed = false;
                        pick(o, kind, &fit, Some(e))?
                    }
                    r => return r,
                }
            }
        });
    }
}

fn backups(kind: Option<Kind>) {
    println!("{}", backup::dir().display());
    let mut any = false;
    for k in [Kind::Yp3, Kind::Ts17, Kind::Yp4] {
        if kind.is_some_and(|x| x != k) {
            continue;
        }
        // (by what each holds, not by its name)
        let stocks: Vec<PathBuf> = backup::stocks(k).into_iter().map(|(b, _)| b.path).collect();
        for b in backup::list(k) {
            any = true;
            let name = b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            println!("  {:5} unit {:08x}  {}  {:5}  {name}  ({})", k.name(), b.fingerprint, b.stamp, if stocks.contains(&b.path) { "stock" } else { "other" }, backup::what(k, &b));
        }
    }
    if !any {
        println!("  (none)");
    }
}

fn card() {
    match sdcard::look(None) {
        Look::Absent => println!("no Rockbox USB disk on this computer"),
        Look::NoMedia => println!("Rockbox's USB disk is there, but holds no microSD card"),
        Look::Unmounted(v) => println!("{v}: not mounted"),
        Look::Several(n) => println!("{n} players running Rockbox are plugged in: unplug all but one"),
        Look::Ready(c) => {
            let free = sdcard::free_space(&c).map(|b| format!(", {} MiB free", b >> 20)).unwrap_or_default();
            println!("{} on {} (disk {}){free}", c.volume, c.mount.display(), c.disk);
        }
    }
}

/// Something the user reads or acts on, in lines of words.
fn say(msg: &str) {
    for l in msg.lines().flat_map(|l| wrap(l, 78)) {
        println!("{l}");
    }
}

/// The user's part, on its own and with the terminal's bell: easily missed
/// among the progress lines.
fn your_turn(msg: &str) {
    println!("{}", if std::io::stdout().is_terminal() { "\x07" } else { "" });
    say(msg);
}

/// A log line as it is printed: no arrows, and no checksum to listen to
/// (rockslop.log has it).
fn plain(l: Lvl, s: &str) -> Option<String> {
    let tag = match l {
        Lvl::Info | Lvl::Ok => "",
        Lvl::Warn => "attention: ",
        Lvl::Err => "error: ",
        Lvl::Dim => return None,
    };
    let s = s.split("  sha256 ").next().unwrap_or(s);
    Some(format!("  {tag}{}", s.replace(" -> ", ": ")))
}

fn log(l: Lvl, s: &str) {
    if let Some(s) = plain(l, s) {
        println!("{s}");
    }
}

/// A warning that only repeats a `your_turn`: the one right after it
/// (`after`), or the YP4 family's restart, which comes right before; and
/// where triage's archive is, which its end says.
fn said_twice(s: &str, after: bool) -> bool {
    let same = ["no USB disk from Rockbox", "more than one player", "the player sees no microSD card", "no media"];
    after && same.iter().any(|p| s.starts_with(p)) || s.ends_with("its card is next") || s.starts_with("triage archive")
}

/// A result of the probe, its verdict in words.
fn finding(k: &str, v: &str, ok: Option<bool>) -> String {
    let k = if k == "CELL" { "BATTERY" } else { k };
    let verdict = match ok {
        Some(true) => ", ok",
        Some(false) => ", FAILED",
        None => "",
    };
    format!("  {k}: {v}{verdict}")
}

/// What a job does now, and the word its progress goes by.
fn stage(p: Phase) -> (&'static str, &'static str) {
    match p {
        Phase::Connect => ("Connecting to the player.", "connecting"),
        Phase::Probe => ("Identifying the player.", "identifying"),
        Phase::Backup => ("Reading the player's flash into a file.", "reading"),
        Phase::Verify => ("Checking.", "checking"),
        Phase::Write => ("Writing to the player's flash. Leave it plugged in.", "writing"),
        Phase::Check => ("Checking what was written.", "checking"),
        Phase::Reboot => ("Restarting the player.", "restarting"),
        Phase::Sync => ("The card: Rockbox's files go on the player's microSD card. Don't unplug anything until rockslop says it is done.", "card"),
        Phase::Eject => ("Ejecting the card.", "ejecting"),
        Phase::Done => ("", ""),
    }
}

/// What tells a YP3-family model by touch.
fn feel(b: Board) -> &'static str {
    match b {
        Board::Yp3 => "no switch and no keys on its edges, only a reset pinhole on the right one",
        Board::Yp3S => "a slide switch on the bottom edge",
        Board::Yp3A | Board::Yp3A2 => "a slide switch on the top edge, and an aluminum case",
        Board::Yp3V => "a round pad on the front, and power and volume keys on the right edge",
        Board::Yp3C => "a clip on the back, three keys in a row under the screen, and M and volume keys on the right edge",
        Board::Yp3M800 | Board::Yp3B27 => "a flat front whose keys don't click, and a slot for a strap in a corner of the case",
        Board::Yp3T28m => "a smooth front, all touchscreen, 2.8 inches or 71 millimeters from corner to corner, and three keys on the right edge",
        Board::Yp3T24m => "the same with a smaller screen, 2.4 inches or 61 millimeters from corner to corner, and a metal case",
        Board::Mp230 => "like the YP3-A; its own firmware's version screen says MP230",
        Board::Yp3T24ms => "a touchscreen, 2.4 inches or 61 millimeters from corner to corner, and a slide switch on the bottom edge",
        _ => "",
    }
}

/// After the first start of a model somebody picked: what its screen should
/// show, and what to do when it doesn't.
fn screen_check(b: Board, known: &[Board]) -> String {
    let set = |s| screen::next(&[b], s, known).first().map_or("", |n| n.id());
    let (inverted, garbled) = (set(screen::Shows::Inverted), set(screen::Shows::Garbled));
    let mut s = format!("Now look at the player's main menu, or ask someone to: is it set to the right model, the {}?\n", b.name());
    s += "  White text on black, with one golden line: yes.\n";
    if inverted == garbled {
        s += &format!("  Black text on white, garbled, or dark even after a key press: no. Try: rockslop-cli board-flag set {garbled}\n");
    } else {
        s += &format!("  Black text on white: no. Try: rockslop-cli board-flag set {inverted}\n  Garbled, or dark even after a key press: no. Try: rockslop-cli board-flag set {garbled}\n");
    }
    s += "  If no model gives a right screen, it is another player. Return it to stock: rockslop-cli restore yp3\n";
    s + "If you can't tell now, switch the player off until you can."
}

/// The install's question about the model, its answers in words.
fn which_model(models: &[Board], failed: bool, new: bool) -> String {
    let mut s = String::from(if failed {
        "The key test couldn't tell which model this is. Which is it?\n"
    } else if new {
        "Which model is this player? rockslop hasn't seen its stock version. Rockbox needs to be told, and keeps the answer in the player's flash.\n"
    } else {
        "Which model is this player? Its firmware doesn't say. Rockbox needs to be told, and keeps the answer in the player's flash.\n"
    });
    for (n, b) in models.iter().enumerate() {
        s += &format!("  {} for the {}: {}\n", n + 1, b.name(), feel(*b));
    }
    let touch = models.iter().any(|b| b.touch());
    if !touch {
        s += "  t to test its keys: rockslop names two to four to press\n";
    }
    s += match (new, touch) {
        (true, false) => "  s if its screen is a touchscreen\n  n for none of these, or not sure: nothing is written\n",
        (true, true) => "  n if you're not sure: nothing is written\n",
        _ => "  l to leave it to Rockbox's own guess\n",
    };
    s + "Type one of these, then press Enter."
}

/// Where each of `KEY_ASK` is.
fn key_place(i: usize) -> &'static str {
    match KEY_ASK[i] {
        "UP" => "the top of the round pad",
        "DOWN" => "the bottom of the round pad",
        "LEFT" => "the left side of the round pad",
        "RIGHT" => "the right side of the round pad",
        "CENTRE" => "the middle of the round pad. A short tap: don't hold it",
        "VOL+" => "volume up, on an edge",
        "VOL-" => "volume down, on an edge",
        _ => "on an edge. A short tap: don't hold it",
    }
}

/// Print a job's events until it finishes. A job that fails at the card
/// says how to finish just the card, with `package`.
fn run(h: &mut Hub, job: bool, package: Option<&Path>) -> Result<(), String> {
    run_for(h, job, package, &mut Vec::new())
}

/// `run`, and the stock backups that fit the player into `fit`, if the job
/// says which do (`Event::Stocks`).
fn run_for(h: &mut Hub, job: bool, package: Option<&Path>, fit: &mut Vec<backup::Backup>) -> Result<(), String> {
    let mut bar = Bar::new();
    // triage's key capture: the user's answers, a line at a time (read
    // from the terminal once it starts), and the step they answer
    let mut lines: Option<std::sync::mpsc::Receiver<String>> = None;
    let mut keys: Option<KeyStep> = None;
    // the install's question about the model, and its models
    let mut model: Option<ModelStep> = None;
    let mut choices: Vec<Board> = Vec::new();
    // with the brakes off: a failed check waits for its yes or no
    let mut past = false;
    let mut phase = None;
    // the last event was a "your turn"; and how to answer the key test
    // was said
    let (mut said, mut told_keys) = (false, false);
    loop {
        for e in h.poll() {
            let after = std::mem::take(&mut said);
            match e {
                Event::Phase(p) => {
                    bar.done();
                    if p != Phase::Done {
                        println!("{}", stage(p).0);
                    }
                    phase = Some(p);
                }
                Event::Progress(f) => bar.set(phase.map_or("", |p| stage(p).1), f),
                Event::Log(l, s) => {
                    // the warning that comes with a "your turn" says it again
                    if !(l == Lvl::Warn && said_twice(&s, after)) {
                        log(l, &s);
                    }
                }
                Event::Probe(k, v, ok) => {
                    println!("{}", finding(&k, &v, ok));
                }
                Event::NeedCard(true) => {
                    said = true;
                    your_turn("The player sees no microSD card. Push one all the way in. Then restart the player: unplug it, turn it off and on, and plug it back in. rockslop waits for it.");
                }
                Event::Several(true) => {
                    said = true;
                    your_turn("More than one player running Rockbox is plugged in, and nothing tells which card is this one's. Unplug all but the one being installed. The card step then goes on.");
                }
                Event::NeedRestart(true) => {
                    your_turn("Restart the player into Rockbox. Unplug it, then hold its power key 10 seconds or more (on the YP4, the centre of the round pad). Then plug it back in: its card is next.");
                }
                Event::NeedDisk(true) => {
                    said = true;
                    your_turn("Rockbox shows no USB disk. It may be set to charge only. Unplug the player, hold any key, and plug it back in. To change it for good, on the player: Settings, General Settings, System, USB, USB Mode, Mass Storage.");
                }
                Event::Stocks(v) => *fit = v,
                Event::Ready if !job => return Ok(()),
                // the install's question about the model: the user's part
                Event::Model(m) => {
                    bar.done();
                    match &m {
                        Some(ModelStep::Ask { models, failed, new }) => {
                            choices = models.clone();
                            your_turn(&which_model(models, *failed, *new));
                        }
                        Some(ModelStep::Looks { like: b, pick: Some(p), .. }) => {
                            choices = vec![*p];
                            your_turn(&format!(
                                "The keys look like the {}: {}. You picked the {}: {}. Press Enter if it's the {}, or type 1, then press Enter, to stay with the {}.",
                                b.name(),
                                feel(*b),
                                p.name(),
                                feel(*p),
                                b.name(),
                                p.name()
                            ));
                        }
                        Some(ModelStep::Looks { like: b, leave, .. }) => {
                            your_turn(&format!(
                                "The keys look like the {}: {}. Is that right? Press Enter for yes, or type the number of another model{}, then press Enter.",
                                b.name(),
                                feel(*b),
                                if *leave { ", or l to leave it to Rockbox's own guess" } else { "" }
                            ));
                        }
                        Some(ModelStep::Differs { had, pick }) => {
                            choices = vec![*pick, *had];
                            your_turn(&format!(
                                "Rockbox on this player is set to the {}, but you picked the {}. Which is it?\n  1 for the {}: {}\n  2 for the {}: {}\nType 1 or 2, then press Enter.",
                                had.name(),
                                pick.name(),
                                pick.name(),
                                feel(*pick),
                                had.name(),
                                feel(*had)
                            ));
                        }
                        None => {}
                    }
                    if m.is_some() && lines.is_none() {
                        lines = Some(read_lines());
                    }
                    model = m;
                }
                // no brakes: the check that would have stopped it, and the
                // user's word before it goes on
                Event::Past(e) => {
                    bar.done();
                    your_turn(&format!("NO BRAKES: this would have stopped here. {e}"));
                    say("Go on past it anyway? That may brick the player. Type y, then Enter, to go on. Just Enter stops here.");
                    if lines.is_none() {
                        lines = Some(read_lines());
                    }
                    past = true;
                }
                // the key capture: the user's part, loud
                Event::Keys(k) => {
                    match k {
                        Some(KeyStep::Front) => {
                            if std::io::stdin().is_terminal() {
                                your_turn("Key test. Do the keys on the front click when you press them? If they do, press Enter. If they are touch keys, which only need a finger on them, type t, then Enter. To leave the key test out, type s, then Enter.");
                                lines = Some(read_lines());
                            } else {
                                h.key_input(KeyInput::Click);
                            }
                        }
                        Some(KeyStep::Wait) => {
                            if std::io::stdin().is_terminal() {
                                your_turn("Take your hands off the player, then press Enter to start. rockslop then names each key to press, one at a time. To leave the key test out, type s, then Enter.");
                            } else {
                                println!("Key test: starting, as there is no terminal to answer from. rockslop names each key, and waits {} s for it.", keys_ask());
                                h.key_input(KeyInput::Start);
                            }
                        }
                        Some(KeyStep::Rest(s)) if s == KEYS_REST => {
                            told_keys = false;
                            println!("Keep your hands off the keys for {KEYS_REST} seconds: rockslop reads them at rest first.");
                        }
                        Some(KeyStep::Ask(i, s)) if s == keys_ask() => {
                            // how to answer, once
                            if !std::mem::replace(&mut told_keys, true) {
                                say(&format!("rockslop names each key, and waits {} seconds for it. Press it once, then let go, with the screen facing you. If you pressed it and rockslop doesn't go on, press Enter here. If the player has no such key, type n, then Enter.", keys_ask()));
                            }
                            your_turn(&format!("Press {}: {}.", KEY_ASK[i], key_place(i)));
                        }
                        Some(KeyStep::Touch(i, s)) if s == keys_ask() => {
                            if !std::mem::replace(&mut told_keys, true) {
                                say(&format!("rockslop names each touch key on the front, and waits {} seconds for it. Touch it once, then let go. If you touched it and rockslop doesn't go on, press Enter here. If the player has no such key, type n, then Enter.", keys_ask()));
                            }
                            your_turn(&match KEY_TOUCH[i] {
                                "UP" | "DOWN" | "LEFT" | "RIGHT" | "CENTRE" => format!("Touch {}: {}.", KEY_TOUCH[i], key_place(i)),
                                k => format!("Touch {k}."),
                            });
                        }
                        Some(KeyStep::Other(n, s)) if s == keys_ask() => {
                            your_turn(if n == 0 {
                                "Has it any other key? Press it once, then let go, and note which it was: the issue asks. If there are no more, press Enter here. If you pressed one and rockslop doesn't go on, type p, then Enter."
                            } else {
                                "And another? Press it, or Enter here if there are no more."
                            });
                        }
                        None => println!("key test done"),
                        _ => {}
                    }
                    keys = k;
                }
                Event::KeyGot(g) => println!(
                    "    {}",
                    match g {
                        KeyGot::Seen => "seen",
                        KeyGot::NotOnPlayer => "not on this player",
                        KeyGot::NothingSeen => "nothing seen",
                        KeyGot::Touch => "a touch key",
                    }
                ),
                Event::Triaged(r) => {
                    bar.done();
                    println!("archive  {}", r.path.display());
                    // the filled-in link is a page long to listen to: in a
                    // file, with a short one here
                    let link = r.path.with_extension("link.txt");
                    let filled = std::fs::write(&link, format!("{}\n", r.url())).is_ok();
                    match &r.known {
                        // not a new player
                        Some(m) => say(&format!("This is a {m}: a player rockslop knows (rockslop-cli releases shows whether Rockbox is out for it). Something not working? Report a bug at the address below, and attach the archive there.")),
                        None => say("Open a new-player issue at the address below, and attach the archive there, with photos of the front, the back and every edge if you can."),
                    }
                    // (what USB tells has nothing private in it)
                    if r.firmware {
                        say(&format!("{} If you'd rather not post that publicly, email it to {} instead, with the issue's number in the subject.", triage::KIT_PRIVATE, triage::KIT_EMAIL));
                    }
                    println!("{}/new{}", rockslop::ISSUES, if r.known.is_some() { "" } else { "?template=new-player.yml" });
                    if filled {
                        println!("The same address with the form filled in is long, so it is in this file: {}", link.display());
                    }
                    return Ok(());
                }
                Event::Done(out) => {
                    bar.done();
                    if let Some(b) = out.backup {
                        println!("backup   {}", b.display());
                    }
                    if out.card {
                        println!("card     {} files, {} bytes, read back OK", out.files, out.bytes);
                    }
                    if out.replug {
                        println!("Unplug the player, then hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more: it restarts into its firmware.");
                    }
                    println!("{}", if out.stock { "done: stock firmware restored" } else { "done: unplug the player" });
                    if let Some(b) = out.model.map(|f| f.board).filter(|b| out.fresh && screen::asks(*b)) {
                        println!("{}", screen_check(b, &out.known));
                    }
                    if let Some(o) = out.other {
                        println!("If the arrow keys do the wrong thing, it's a {}: rockslop-cli board-flag set {}", o.name(), o.id());
                    }
                    if let (Some(new), Some(f)) = (out.new, out.model) {
                        // (for whoever opens it: once it's right)
                        let rockbox = package.and_then(|p| Package::open(p).ok()).and_then(|p| p.get("version").map(str::to_string)).unwrap_or_default();
                        let r = rockslop::newstock::Report { new, picked: f.board, screens: Vec::new(), keys: out.keys, keys_work: None, rockbox };
                        println!("rockslop hasn't seen this stock version before. If its screen is right and all its keys work in Rockbox, you can tell us on GitHub, where everyone can read it. This is all that is sent:\n{}To send it, open:\n{}", r.text(), r.url());
                    }
                    return Ok(());
                }
                Event::Failed(e) => {
                    bar.done();
                    return Err(match package {
                        Some(p) if matches!(phase, Some(Phase::Sync | Phase::Eject)) => format!(
                            "{e}\nthe firmware is in flash and checked: only the card is left. Once Rockbox shows its USB disk:\n  rockslop-cli sync {}\nor with the card in a card reader:\n  rockslop-cli reader {}",
                            p.display(),
                            p.display()
                        ),
                        _ => e,
                    });
                }
                _ => {}
            }
        }
        // the user's answer, by the step it answers
        while let Some(l) = lines.as_ref().and_then(|rx| rx.try_recv().ok()) {
            // a check the brakes are off for: only a yes goes on
            if past {
                rockslop::device::put_past_input(matches!(l.trim(), "y" | "Y" | "yes"));
                past = false;
                continue;
            }
            // the question about the model (no key being asked for)
            if keys.is_none() && model.is_some() {
                let named = l.parse::<usize>().ok().and_then(|n| choices.get(n.wrapping_sub(1)).copied());
                let input = match (&model, l.as_str()) {
                    (Some(ModelStep::Ask { .. }), "t") => Some(ModelInput::Test),
                    (Some(ModelStep::Looks { .. }), "" | "y" | "yes") => Some(ModelInput::Yes),
                    (Some(ModelStep::Ask { new: true, .. }), "s") => Some(ModelInput::Touch),
                    (Some(ModelStep::Ask { new: true, .. }), "n") => Some(ModelInput::Other),
                    (Some(ModelStep::Ask { new: true, .. } | ModelStep::Differs { .. } | ModelStep::Looks { leave: false, .. }), "l") => None,
                    (_, "l") => Some(ModelInput::Leave),
                    _ => named.map(ModelInput::Pick),
                };
                let said = match (&input, &model) {
                    (Some(ModelInput::Pick(b)), _) => Some(*b),
                    (Some(ModelInput::Yes), Some(ModelStep::Looks { like, .. })) => Some(*like),
                    _ => None,
                };
                if let (Some(b), Ok(mut m)) = (said, MODEL_SAID.lock()) {
                    *m = Some(b);
                }
                match input {
                    Some(i) => h.model_input(i),
                    None => println!("Not one of the choices. Type one of those above, then press Enter."),
                }
                continue;
            }
            let input = match (keys, l.as_str()) {
                (Some(KeyStep::Front), "t") => Some(KeyInput::Touch),
                (Some(KeyStep::Front), "s") => Some(KeyInput::NoMore),
                (Some(KeyStep::Front), _) => Some(KeyInput::Click),
                (Some(KeyStep::Wait), "s") => Some(KeyInput::NoMore),
                (Some(KeyStep::Wait), _) => Some(KeyInput::Start),
                (Some(KeyStep::Ask(..) | KeyStep::Touch(..)), "n") => Some(KeyInput::NotOnPlayer),
                (Some(KeyStep::Ask(..) | KeyStep::Touch(..)), _) => Some(KeyInput::NothingSeen),
                (Some(KeyStep::Other(..)), "p") => Some(KeyInput::NothingSeen),
                (Some(KeyStep::Other(..)), _) => Some(KeyInput::NoMore),
                _ => None,
            };
            if let Some(i) = input {
                h.key_input(i);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The terminal's lines, trimmed and lower-cased, as they are typed.
fn read_lines() -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut l = String::new();
        while std::io::stdin().read_line(&mut l).map(|n| n > 0).unwrap_or(false) {
            if tx.send(l.trim().to_lowercase()).is_err() {
                return;
            }
            l.clear();
        }
    });
    rx
}

/// A long step's progress: a line every so often, never redrawn (a screen
/// reader reads every redraw out), and none for a step that is soon over.
struct Bar {
    /// when the last line was, or the step began
    since: Option<Instant>,
    last: f32,
}

/// At least this long between two progress lines, and this much further.
const BAR_EVERY: Duration = Duration::from_secs(10);
const BAR_STEP: f32 = 0.05;

impl Bar {
    fn new() -> Bar {
        Bar { since: None, last: 0.0 }
    }
    fn set(&mut self, what: &str, f: f32) {
        if let Some(l) = self.line(what, f, Instant::now()) {
            println!("{l}");
        }
    }
    fn line(&mut self, what: &str, f: f32, now: Instant) -> Option<String> {
        let since = *self.since.get_or_insert(now);
        let f = f.clamp(0.0, 1.0);
        // back at the start: another step
        self.last = self.last.min(f);
        if now.duration_since(since) < BAR_EVERY || f - self.last < BAR_STEP {
            return None;
        }
        (self.since, self.last) = (Some(now), f);
        Some(format!("  {what}: {:.0}%", f * 100.0))
    }
    fn done(&mut self) {
        *self = Bar::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus that never changes, reported when it's asked for, as Real does.
    struct Still(Vec<Plugged>, bool);

    impl rockslop::device::Backend for Still {
        fn scan(&mut self, ev: &rockslop::device::Sink) -> Vec<Seen> {
            if std::mem::take(&mut self.1) {
                ev.send(Event::Bus(self.0.clone()));
            }
            Vec::new()
        }
        fn run(&mut self, cmd: Cmd, _: &rockslop::device::Sink) -> Result<(), String> {
            self.1 = matches!(cmd, Cmd::Survey(true));
            Ok(())
        }
    }

    /// A player plugged in before triage started is taken once nothing else
    /// has turned up for a while; `--new` goes on waiting.
    #[test]
    fn triage_takes_the_player_already_there() {
        let mouse = Plugged { at: (1, 2), vid: 0x046d, pid: 0xc52b, ..Default::default() };
        let player = Plugged { at: (1, 3), vid: ts17::VID, pid: ts17::PID_STOCK, ..Default::default() };
        let go = |new| {
            let mut h = Hub::start(Box::new(Still(vec![mouse.clone(), player.clone()], false)));
            h.send(Cmd::Survey(true));
            turned_up(&mut h, new, Duration::from_secs(4), Duration::from_secs(1))
        };
        let (base, p) = go(false).expect("taken");
        assert!(triage::same(&p, &player) && base.len() == 2);
        assert!(go(true).unwrap_err().starts_with("E809"));
    }

    #[test]
    fn an_actions_player_is_not_called_a_ts17() {
        let seen = |mode| seen_line(&Seen { kind: Kind::Ts17, mode, access: true, board: None });
        assert_eq!(seen(Mode::Stock), "Actions, in its own firmware");
        assert_eq!(seen(Mode::Rom), "TS17  download mode");
    }

    /// Nothing a screen reader reads as noise, or skips.
    fn spoken(s: &str) {
        for bad in ["!!!", ">>>", "->", "\u{b7}", "[y/N]", "[ ]", "\r", "###"] {
            assert!(!s.contains(bad), "{bad:?} in {s:?}");
        }
    }

    #[test]
    fn progress_is_said_now_and_then() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        // a step that is soon over says nothing
        let mut b = Bar::new();
        assert!((0..=100).all(|i| b.line("reading", i as f32 / 100.0, at(i as f32 * 0.05)).is_none()));
        // ten minutes, an event every tenth of a second: a line every 30 s
        // or so, going up
        b.done();
        let lines: Vec<String> = (0..=6000).filter_map(|i| b.line("card", i as f32 / 6000.0, at(i as f32 / 10.0))).collect();
        assert!((15..=20).contains(&lines.len()), "{lines:?}");
        assert_eq!(lines[0], "  card: 5%");
        lines.iter().for_each(|l| spoken(l));
        // a second pass from 0 is said again
        b.done();
        assert!(b.line("checking", 0.0, at(700.0)).is_none());
        assert_eq!(b.line("checking", 0.5, at(711.0)).as_deref(), Some("  checking: 50%"));
    }

    #[test]
    fn quiz_answers_by_number_or_word() {
        for (q, qq) in QUESTIONS.iter().enumerate() {
            let text = question(q);
            spoken(&text);
            assert!(text.contains("  0 for NOT SURE"));
            for (k, a) in qq.answers.iter().enumerate() {
                assert!(text.contains(&format!("  {} for {}", k + 1, a.label)), "{text}");
                assert_eq!(quiz_answer(q, &format!(" {}\n", k + 1)), Some(Some(k)));
                // (a label that is a number, "3", is the answer 3 if there is one)
                assert_eq!(quiz_answer(q, &a.label.to_lowercase()), Some(Some(k)));
            }
            assert_eq!(quiz_answer(q, "0"), Some(None));
            assert_eq!(quiz_answer(q, "?"), Some(None));
            assert_eq!(quiz_answer(q, ""), None);
            assert_eq!(quiz_answer(q, "9"), None);
        }
    }

    /// Every model's way to download mode says where its key is, and that
    /// rockslop says when to let go.
    #[test]
    fn keys_are_described_by_touch() {
        for b in Board::ALL {
            let how = match b.kind() {
                Kind::Yp3 => yp3_by_hand(Some(b)),
                Kind::Yp4 => m_usb(Some(b)),
                Kind::Ts17 => lark_by_hand(Some(b)),
            };
            assert!((how.contains("edge") || how.contains("round pad") || how.contains("round key")) && how.contains("rockslop says"), "{b:?}: {how}");
            spoken(&how);
        }
        // the words here name the key and the switch-off of the one table
        use rockslop::device::board::{BootKey, Off};
        for b in Board::of(Kind::Yp3) {
            let (how, (key, off)) = (yp3_by_hand(Some(b)), b.keys());
            let key = match key {
                BootKey::Down => "hold Down",
                BootKey::Left | BootKey::LeftElseRight => "hold Left",
                BootKey::Right => "hold Right",
                BootKey::VolUp => "hold the volume up key",
                _ => "hold M",
            };
            let off = match off {
                // (its switch is a guess: the words don't promise one)
                _ if b == Board::Mp230 => "switch it off",
                Off::Centre => "hold the centre key",
                Off::Switch => "slide its power switch",
                // (no photo shows which edge)
                Off::Power if [Board::Yp3M800, Board::Yp3B27].contains(&b) => "Power, on one of its edges",
                Off::Power => "Power, on the right edge",
            };
            assert!(how.contains(key) && how.contains(off), "{b:?}: {how}");
        }
        assert!(yp3_by_hand(Some(Board::Yp3T28m)).contains("volume up"));
        // and so does the README's table: each model has a row, with its key
        let readme = include_str!("../../README.md");
        let table = readme.split("\n## Download mode\n").nth(1).unwrap().split("\nThe GUI shows").next().unwrap();
        // (but the YP3-B27, which is never offered: nobody has said its key)
        for b in Board::ALL.into_iter().filter(|b| *b != Board::Yp3B27) {
            let of = |l: &&str| l.split('|').nth(1).is_some_and(|c| c.split(',').any(|n| n.trim() == b.name()));
            let row = table.lines().find(of).unwrap_or_else(|| panic!("{b:?}: no row"));
            let key = match b.keys().0 {
                BootKey::Down => "**Down**",
                BootKey::Left => "**Left**",
                BootKey::LeftElseRight => "**Left**; if it isn't found, **Right**",
                BootKey::Right => "**Right**",
                BootKey::VolUp => "**Vol+**",
                BootKey::M => "**M**",
                BootKey::PowerVolDown => "**Power + Vol-**",
                BootKey::VolDown => "**Vol-**",
                BootKey::FrontBothVol => "and the round key on the front together",
            };
            assert!(row.contains(key), "{b:?}: {row}");
        }
        // each of the TS17's family by its own name and key only
        let (ts17, ts28, either) = (lark_by_hand(Some(Board::Ts17)), lark_by_hand(Some(Board::Ts28)), lark_by_hand(None));
        assert!(ts17.contains("hold Down") && !ts17.contains("volume up"));
        assert!(ts28.contains("hold volume up") && !ts28.contains("Down") && !ts28.contains("power key"));
        assert!(either.contains("On the TS17: Down") && either.contains("On the TS28: volume up"));
        assert_eq!((called(Kind::Ts17, Some(Board::Ts28)), called(Kind::Ts17, None), called(Kind::Yp3, Some(Board::Yp3S))), ("TS28", "TS17 or TS28", "YP3"));
        for b in Board::of(Kind::Yp3) {
            assert!(!feel(b).is_empty(), "{b:?}");
        }
        for m in Board::by_eye(Kind::Yp3).filter(|b| !b.touch()) {
            assert!(yp3_by_hand(None).contains(&format!("{}, with", m.name())));
        }
        (0..KEY_ASK.len()).for_each(|i| spoken(key_place(i)));
    }

    #[test]
    fn the_model_question_names_every_answer() {
        let q = which_model(&[Board::Yp3S, Board::Yp3A], false, false);
        spoken(&q);
        for a in ["1 for the YP3-S", "2 for the YP3-A", "t to test its keys", "l to leave it", "press Enter"] {
            assert!(q.contains(a), "{q}");
        }
        assert!(screen_check(Board::Yp3S, &[]).contains("white: no. Try: rockslop-cli board-flag set yp3\n  Garbled, or dark even after a key press: no. Try: rockslop-cli board-flag set yp3-a\n"));
        assert!(screen_check(Board::Yp3, &[]).contains("garbled, or dark even after a key press: no. Try: rockslop-cli board-flag set yp3-s\n"));
        assert!(screen_check(Board::Yp3, &[Board::Yp3A]).contains("garbled, or dark even after a key press: no. Try: rockslop-cli board-flag set yp3-a\n"));
        assert!(which_model(&[Board::Yp3], true, false).starts_with("The key test couldn't tell"));
    }

    #[test]
    fn log_lines_and_errors_in_words() {
        assert_eq!(plain(Lvl::Ok, "flash checksum OK  sha256 0011aabb..ccdd2233").unwrap(), "  flash checksum OK");
        assert_eq!(plain(Lvl::Ok, "backup -> /b/x.bin").unwrap(), "  backup: /b/x.bin");
        assert_eq!(plain(Lvl::Ok, "119 files read back: sha256 OK").unwrap(), "  119 files read back: sha256 OK");
        assert_eq!(plain(Lvl::Warn, "low").unwrap(), "  attention: low");
        assert_eq!(plain(Lvl::Dim, "x"), None);
        assert_eq!(finding("CELL", "3.94 V", Some(true)), "  BATTERY: 3.94 V, ok");
        assert_eq!(finding("CHIP", "?", Some(false)), "  CHIP: ?, FAILED");
        assert_eq!(finding("FLAG", "none", None), "  FLAG: none");
        // a repeat right after the request itself, only
        assert!(said_twice("no USB disk from Rockbox yet: if", true) && !said_twice("no USB disk from Rockbox yet: if", false));
        assert!(!said_twice("the card at /x is set up for the TS17", true));
        // no button is named that isn't here
        for k in [Kind::Yp3, Kind::Ts17] {
            let e = in_commands(&rockslop::device::not_back(k), k.id());
            assert!(e.contains(&format!("rockslop-cli sync {}", k.id())) && e.contains(&format!("rockslop-cli restore {}", k.id())), "{e}");
            assert!(!e.contains("SYNC THE CARD") && !e.contains("RETURN TO STOCK"), "{e}");
        }
        assert!(!in_commands(&sdcard::not_fat("exfat"), "yp3").contains("press run"));
    }

    /// Every command the usage of old listed is in the help.
    #[test]
    fn help_has_every_command() {
        let src = include_str!("rockslop-cli.rs");
        let body = &src[src.find("match args.first()").unwrap()..src.find("_ => return usage(),\n    };").unwrap()];
        for c in body.split("Some(\"").skip(1).filter_map(|c| c.split('"').next()).filter(|c| !matches!(*c, "show" | "set" | "clear")) {
            assert!(HELP.contains(&format!("rockslop-cli {c}")), "{c}");
        }
        spoken(HELP);
        assert!(HELP.lines().all(|l| l.len() < 80));
    }
}

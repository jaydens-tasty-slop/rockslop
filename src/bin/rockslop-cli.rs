//! rockslop-cli: the same flasher, minus the theatrics.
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
//! in) and starts the moment it answers. Touch
//! players have two builds in a release: --enhanced (ours: gestures,
//! themes; the default) or --vanilla (Rockbox's own). The pick is
//! remembered, and switching is an ordinary flash: settings stay. The YP3
//! family has a build that speaks its menus: --accessible (and --standard
//! for the ordinary one again), remembered too.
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

use rockslop::consent;
use rockslop::device::board::Board;
use rockslop::releases::Flavour;
use rockslop::device::sdcard::{self, Look};
use rockslop::device::{backup, flag, real::Real, sim::Sim, ts17, Cmd, Event, FlagAction, Hub, ModelInput, ModelStep, KeyGot, KeyInput, KeyStep, Kind, Lvl, Mode, Phase, KEYS_ASK, KEYS_REST, KEY_ASK};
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
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: rockslop-cli status | check PACKAGE | probe PLAYER | flash PACKAGE |\n       \
         flash PLAYER [VERSION] | releases [PLAYER] | fetch PLAYER [VERSION] |\n       \
         sync PACKAGE | sync PLAYER [VERSION] | reader PACKAGE | reader PLAYER [VERSION] |\n       \
         restore PLAYER [IMAGE] | boot PLAYER |\n       \
         board-flag show | board-flag set MODEL | board-flag clear | backups [PLAYER] | card | quiz | triage |\n       \
         languages PACKAGE | lang-slot PACKAGE LANGUAGE OUT [IDS OFFSET,SIZE,XIP]\n\
         options: --yes  --wait SECS  --player-lang NAME  --demo  --no-backsies  --any-board  --effing-send-it  --vanilla|--enhanced  --as-is  --new  --version\n         \
                  --all-gas-no-brakes-brick-my-player\n\
         {}  ·  bugs: {}",
        rockslop::WEBSITE,
        rockslop::ISSUES
    );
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
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Opts { yes: false, wait: Duration::from_secs(300), demo: false, no_backsies: false, any_board: false, send_it: false, flavour: None, as_is: false, new: false, player_lang: None };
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
                eprintln!("\x07!!! NO BRAKES: rockslop's checks no longer stop it. Each one that fails is shown, and it");
                eprintln!("!!! asks before going on past it (with --yes it doesn't ask); that may brick the player.");
                eprintln!("!!! Still stopped: another chip or family, writes outside the firmware window, a package");
                eprintln!("!!! over the model flag's sector, two players at once, and the flash failing. The backup");
                eprintln!("!!! still comes first.");
                args.remove(i);
            }
            "--vanilla" | "--enhanced" | "--accessible" | "--standard" => {
                // (the YP3 family's ordinary build has no name of its own)
                o.flavour = Some(Flavour::from_id(&args[i][2..]).unwrap_or_default());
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
            "-h" | "--help" => return usage(),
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
            Some(k) => probe(&o, k),
            None => return usage(),
        },
        // a player's name, unless there's a file by that name
        // flash PLAYER IMAGE --effing-send-it: a raw image, as the way back
        // writes one, with its checks off
        Some("flash") if o.send_it && args.len() == 3 && kind_arg(args.get(1)).is_some() && is_image(&args[2]) => {
            let model = Board::from_id(&args[1].to_ascii_lowercase());
            restore(&o, kind_arg(args.get(1)).unwrap(), model, Some(PathBuf::from(&args[2])))
        }
        Some("flash") if args.len() <= 3 && target_arg(args.get(1)).is_some() && !Path::new(&args[1]).exists() => {
            let target = target_arg(args.get(1)).unwrap();
            let named = Board::from_id(&args[1].to_ascii_lowercase());
            fetch(target, args.get(2).map(String::as_str), o.flavour).and_then(|p| flash(&o, &p, named))
        }
        Some("flash") if args.len() == 2 => flash(&o, Path::new(&args[1]), None),
        Some("sync") if args.len() <= 3 && target_arg(args.get(1)).is_some() && !Path::new(&args[1]).exists() => {
            let target = target_arg(args.get(1)).unwrap();
            fetch(target, args.get(2).map(String::as_str), o.flavour).and_then(|p| sync(&o, &p))
        }
        Some("sync") if args.len() == 2 => sync(&o, Path::new(&args[1])),
        Some("reader") if args.len() <= 3 && target_arg(args.get(1)).is_some() && !Path::new(&args[1]).exists() => {
            let target = target_arg(args.get(1)).unwrap();
            fetch(target, args.get(2).map(String::as_str), o.flavour).and_then(|p| reader(&o, &p))
        }
        Some("reader") if args.len() == 2 => reader(&o, Path::new(&args[1])),
        Some("releases") if args.len() == 1 => releases(None),
        Some("releases") if args.len() == 2 => match target_arg(args.get(1)) {
            Some(t) => releases(Some(t)),
            None => return usage(),
        },
        Some("fetch") if args.len() <= 3 => match target_arg(args.get(1)) {
            Some(t) => fetch(t, args.get(2).map(String::as_str), o.flavour).map(|p| println!("{}", p.display())),
            None => return usage(),
        },
        Some("boot") => match kind_arg(args.get(1)) {
            Some(k) => boot(&o, k),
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
            eprintln!("{e}");
            if rockslop::device::sdcard::card_fault(&e) {
                eprintln!("{}", rockslop::device::sdcard::SUSPECT);
            }
            if rockslop::log::enabled() {
                rockslop::log::line("FAIL", &e);
                eprintln!("log: {}", rockslop::log::path().display());
            }
            eprintln!("report a bug (with the log): {}/new", rockslop::ISSUES);
            ExitCode::FAILURE
        }
    }
}

/// Which player is it? The quiz's questions, answered at the terminal;
/// then what it is, what to check it against, and its page. A player the
/// questions don't find goes on to the triage.
fn quiz(o: &Opts) -> Result<(), String> {
    let mut answers = Vec::new();
    let mut q = 0;
    let found = loop {
        let qq = &QUESTIONS[q];
        println!();
        println!("{}  ({})", qq.ask, qq.hint);
        for (k, a) in qq.answers.iter().enumerate() {
            let hint = if a.hint.is_empty() { String::new() } else { format!("  ({})", a.hint) };
            println!("  {}) {}{hint}", k + 1, a.label);
        }
        println!("  ?) NOT SURE");
        let s = ask("> ")?;
        let s = s.trim();
        let pick = s.parse::<usize>().ok().filter(|n| (1..=qq.answers.len()).contains(n)).map(|n| n - 1);
        let pick = pick.or_else(|| qq.answers.iter().position(|a| a.label.eq_ignore_ascii_case(s)));
        let next = match pick {
            Some(k) => qq.answers[k].next,
            None if s == "?" || s.eq_ignore_ascii_case("not sure") => Next::Unknown,
            None => {
                println!("  (1 to {}, or ?)", qq.answers.len());
                continue;
            }
        };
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
    println!("Check yours:");
    for line in l.looks {
        println!("  [ ] {line}");
    }
    println!("Not sure? {} shows photos of the {} to compare with yours.", l.page(), l.name);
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
    println!("Plug the player in, switched on, as you normally would. If it asks how to connect, choose Charge & Transfer (not charge only): rockslop can't see it otherwise. rockslop watches USB for a device that wasn't there before, and writes nothing to it.");
    println!("Know how to put it in download mode? Plug it in that way instead: triage reads the most there, and skips the steps to get there.");
    let t0 = Instant::now();
    let (mut base, mut found, mut hinted) = (None, None, false);
    // a player plugged in already is taken only after a while with nothing
    // new (it may be another one, or another session's)
    let mut waited = false;
    while found.is_none() {
        for e in h.poll() {
            if let Event::Bus(all) = e {
                let b = base.get_or_insert_with(|| all.clone());
                // one that left is forgotten: back on the same port (another
                // player there, or this one in download mode), it's new
                b.retain(|x| all.iter().any(|p| triage::same(x, p)));
                found = if o.new { triage::pick_new(b, &all) } else { triage::pick(b, &all) }.cloned();
                if let Some(p) = found.as_ref().filter(|p| triage::was_there(b, p) && t0.elapsed() < Duration::from_secs(10)) {
                    if !waited {
                        println!("plugged in already: {} (taken in 10 s unless a player turns up; --new waits for one)", p.describe());
                        waited = true;
                    }
                    found = None;
                }
                // a player running our Rockbox: nothing to triage in it.
                // Say so, and go on watching (it may be another one, or the
                // one to triage on its way to download mode)
                if let Some(p) = found.as_ref().filter(|p| matches!(Class::of(p), Class::Rockbox(_))) {
                    if let Class::Rockbox(b) = Class::of(p) {
                        println!("runs Rockbox already: {} ({}; rockslop-cli flash {} updates it). Still watching.", p.describe(), b.name(), b.id());
                    }
                    b.retain(|x| !triage::same(x, p));
                    b.push(p.clone());
                    found = None;
                }
            }
        }
        // the bus doesn't change while nothing does: ask again
        if waited && found.is_none() && t0.elapsed() >= Duration::from_secs(10) {
            h.send(Cmd::Survey(true));
        }
        if !hinted && t0.elapsed() > Duration::from_secs(20) {
            println!("Nothing new yet. Is it switched on, and set to Charge & Transfer if it asked? Some players only show up while a key is held as the cable goes in: try again holding M, or the centre key.");
            hinted = true;
        }
        if t0.elapsed() > o.wait {
            return Err(err!(E809, "nothing new turned up on USB in {} s", o.wait.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut p = found.unwrap();
    if let (Class::Known { family, rom: false }, false) = (Class::of(&p), o.as_is) {
        println!("found    {}  ({}, in its own firmware)", p.describe(), family.chip());
        p = download_mode(&mut h, o, base.unwrap_or_default(), p, family, t0)?;
    }
    let class = Class::of(&p);
    println!("found    {}", p.describe());
    println!("what     {}", class.label(&p));
    match class {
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
        println!("{how}{}", if stays { format!(" {}", triage::WAY_OUT[4]) } else { String::new() });
    }
    r
}

/// Walk the user to a `family` player's download mode, watching the bus
/// from `base` for it to come back there: the player in download mode.
fn download_mode(h: &mut Hub, o: &Opts, mut base: Vec<Plugged>, mut p: Plugged, family: Family, t0: Instant) -> Result<Plugged, String> {
    let keys = match family {
        Family::Sl6801 => "Down first (VOL on a wheel), then Left (previous), then Right (next), then the others",
        Family::Sl6806 => "M first, then Power + Vol-, then Vol-, then the others",
        Family::Lark => "the on/off key first, then the others",
    };
    println!("Triage reads the most in download mode. To get there:");
    println!("  1. Unplug the player and switch it off.");
    println!("  2. Hold one key and plug the cable back in. Keep holding about 3 seconds, then let go.");
    println!("  3. In download mode the screen stays dark, and this says so. If the screen lights up, unplug it and try the next key.");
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
        Hub::start(Box::new(Real::new()))
    }
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Rom => "download mode",
        Mode::Stock => "stock firmware",
        Mode::Rockbox => "Rockbox",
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
        println!("{:5} {}{}", s.board.map_or(s.kind.name(), Board::name), mode_name(s.mode), if s.access { "" } else { " (no permission to open it)" });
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

fn confirm(o: &Opts, what: &str) -> Result<(), String> {
    if o.yes {
        return Ok(());
    }
    terminal(what)?;
    let brakes = if rockslop::device::no_brakes() { "NO BRAKES: " } else { "" };
    if matches!(ask(&format!("{brakes}{what}? [y/N] "))?.trim(), "y" | "Y" | "yes") {
        Ok(())
    } else {
        Err(err!(E801, "cancelled"))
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
        println!("  {:02}  {head}", k + 1);
        for l in wrap(body, 68) {
            println!("      {l}");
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
            println!("so by hand: {}", yp3_by_hand(model));
        }
        if said != Some(s) {
            said = Some(s);
            match (kind, s) {
                (_, Some((Mode::Rom, true))) => {
                    println!("{} found in download mode", kind.name());
                    return Ok(());
                }
                (_, Some((_, false))) => {
                    return Err(err!(E202, "{} is connected but this user may not open it: {}", kind.name(), permission_hint()))
                }
                (Kind::Yp3, None) => println!("waiting for the {}: {}", model.map_or("YP3", Board::name), yp3_by_hand(model)),
                (Kind::Yp3, Some((Mode::Rockbox, _))) if !kicked => println!("the {} is running Rockbox: asking it to restart in download mode", model.map_or("YP3", Board::name)),
                (Kind::Yp3, Some((m, _))) => println!("the {} is running {}: {}", model.map_or("YP3", Board::name), mode_name(m), yp3_by_hand(model)),
                (Kind::Ts17, None) => println!("waiting for the TS17: connect it over USB, switched on"),
                (Kind::Ts17, Some((Mode::Stock, _))) => println!("stock firmware: asking it to reboot into download mode"),
                (Kind::Ts17, Some((m, _))) => {
                    println!(
                        "the TS17 is running {}: unplug it and switch it off. Then hold Down (or POWER), plug in USB and keep\n  holding about 3 s: the screen stays dark. (Or in Rockbox: System > Debug > Reboot to USB download mode.)",
                        mode_name(m)
                    )
                }
                (Kind::Yp4, None) => println!("{}", m_usb(None)),
                (Kind::Yp4, Some((m, _))) => println!("the {} is running {}: unplug it. {}", told.map_or("player", Board::name), mode_name(m), m_usb(told)),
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
            h.send(Cmd::Kick(kind));
        }
        if t0.elapsed() > o.wait {
            return Err(err!(E201, "timed out waiting for the player"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How a YP3-family player gets to download mode by hand: each board
/// reads its own boot key, and the S and A switch off with a slide
/// switch, the V with Power; all of them when the model isn't known.
fn yp3_by_hand(model: Option<Board>) -> String {
    let tail = "while connecting USB; release once it is found";
    match model {
        Some(Board::Yp3S) => format!("unplug it and slide its power switch off, then hold Left\n  (left of the round pad) {tail}"),
        Some(Board::Yp3A) => format!("unplug it and slide its power switch off, then hold Right\n  (right of the round pad) {tail}"),
        Some(Board::Yp3V) => format!("unplug it and power it off (hold Power, on the side), then hold Vol+\n  {tail}"),
        Some(_) => format!(
            "unplug it and power it off (hold the centre key), then hold Down\n  (bottom of the wheel; Vol+ on a look-alike with volume keys on the side)\n  {tail}. (Or hold Down and tap RESET.)"
        ),
        None => format!(
            "unplug it and switch it off, then hold its boot key\n  {tail}.\n  \
             YP3:   power off holding the centre key; hold Down (bottom of the wheel),\n         \
             or hold Down and tap RESET\n  \
             YP3-S: slide the power switch off; hold Left (left of the round pad)\n  \
             YP3-A: slide the power switch off; hold Right (right of the round pad)\n  \
             YP3-V: power off holding Power (on the side); hold Vol+"
        ),
    }
}

/// The YP4 family's way into download mode.
/// How a YP4-family player gets to download mode: its own key, or all
/// three when the model isn't known.
fn m_usb(model: Option<Board>) -> String {
    let key = match model.and_then(Board::rom_key) {
        Some(k) => k.to_string(),
        None => "its key (YP4: M, M7: POWER + VOL-, D30: VOL-)".to_string(),
    };
    format!("switch the player off, then hold {key} while connecting USB, and keep holding until it is found")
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
    println!("if it stops part way, nothing is lost for good: {}, and run this again", m_usb(model));
    println!("{}", m_usb(model));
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

fn probe(o: &Opts, kind: Kind) -> Result<(), String> {
    let mut h = hub(o);
    wait_rom(o, &mut h, kind, None)?;
    h.send(Cmd::Probe(kind));
    run(&mut h, false, None)
}

/// Leave download mode: reset the player into whatever its flash holds.
/// Nothing is read back and nothing is written.
fn boot(o: &Opts, kind: Kind) -> Result<(), String> {
    let mut h = hub(o);
    wait_rom(o, &mut h, kind, None)?;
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
    // a touch player's two builds, and the YP3's accessible one: a line each
    let pairs = targets.into_iter().flat_map(|t| [Flavour::Enhanced, Flavour::Vanilla, Flavour::Accessible].map(|f| (t, f)));
    for (t, f) in pairs {
        let latest = list.latest(t, f).map(|(r, _)| r.id);
        for (r, a) in list.for_target(t, f) {
            let two = r.flavours(t);
            if f == Flavour::Vanilla && !two {
                continue;
            }
            any = true;
            let mut notes = Vec::new();
            if two || f == Flavour::Accessible {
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
    if !any {
        println!("no releases yet: {}", rockslop::releases::page());
    }
    Ok(())
}

/// Release `version` (the latest without one) of `kind`'s package,
/// downloaded unless it is here already.
/// `flavour`: a touch player's build, if named (remembered then); else the
/// one picked last time, enhanced at first.
fn fetch(target: &str, version: Option<&str>, flavour: Option<Flavour>) -> Result<PathBuf, String> {
    let name = target_name(target);
    if let Some(f) = flavour {
        rockslop::releases::choose_flavour(target, f);
    }
    let flavour = flavour.unwrap_or_else(|| rockslop::releases::chosen_flavour(target));
    let list = rockslop::releases::list()?;
    if let Some(e) = &list.stale {
        eprintln!("GitHub can't be asked ({e}): the list from last time");
    }
    let found = match version {
        _ if flavour == Flavour::Accessible && !list.accessible(target) => {
            return Err(err!(E808, "no {name} release has an accessible build: --standard installs the ordinary one, which doesn't speak"))
        }
        Some(v) => list.find(target, v, flavour).ok_or_else(|| err!(E806, "no release {v} with a {name} package: see rockslop-cli releases"))?,
        None => list.latest(target, flavour).ok_or_else(|| err!(E807, "no {name} release yet: {}", rockslop::releases::page()))?,
    };
    let (r, a) = found;
    if r.flavours(target) {
        let other = if flavour == Flavour::Enhanced { "--vanilla" } else { "--enhanced" };
        println!("{name} {}, {}, the {} build (the other: {other})", r.tag, r.date, flavour.id());
    } else if flavour == Flavour::Accessible {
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
        arm_yp4(o, &mut h, model, &format!("Back up and flash the {name} with {}", path.display()))?;
    } else {
        wait_rom(o, &mut h, kind, model)?;
        confirm(o, &format!("Back up and flash {} with {}", kind.name(), path.display()))?;
    }
    // `yp3` names the family as often as the model: only another name is a
    // pick for the model flag
    let pick = named.filter(|b| kind == Kind::Yp3 && *b != Board::Yp3).map(|b| (b, flag::How::Cli));
    // a build that can't say which model it is: asked here, unless a
    // model was named, there's no one to ask (`--yes`) or no terminal
    let ask = (kind == Kind::Yp3 && pick.is_none() && !o.yes && std::io::stdin().is_terminal()).then_some(flag::How::Cli);
    h.send(Cmd::Flash { kind, package: path.to_path_buf(), any_board: o.any_board, model, pick, ask, lang: o.player_lang.clone() });
    run(&mut h, true, Some(path)).map_err(|e| {
        if e.starts_with("E158") || e.starts_with("E303") {
            format!("{e}\nto flash it anyway, at your own risk (the backup still comes first): add --any-board")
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
    println!("switch the player off, take its microSD card out, and put it in a card reader on this computer");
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
    confirm(o, &format!("Copy the {}'s card files onto {}", kind.name(), offer.label))?;
    h.send(Cmd::SyncTo { kind, package: path.to_path_buf(), mount: offer.mount });
    run(&mut h, true, Some(path))?;
    println!("put the card back in the player, then switch it on");
    Ok(())
}

/// Only the card: Rockbox running, with this package's firmware in flash.
fn sync(o: &Opts, path: &Path) -> Result<(), String> {
    let pkg = check(path)?;
    let kind = target(&pkg)?;
    if pkg.files.is_empty() {
        println!("this package has nothing for the card");
        return Ok(());
    }
    println!("for a {} whose flash holds this firmware already, running Rockbox and plugged in", kind.name());
    confirm(o, &format!("Update the {}'s card from {}", kind.name(), path.display()))?;
    let mut h = hub(o);
    h.send(Cmd::Sync { kind, package: path.to_path_buf() });
    run(&mut h, true, Some(path))
}

/// A file that isn't a package: a whole-flash image.
fn is_image(arg: &str) -> bool {
    Path::new(arg).is_file() && !arg.ends_with(".tar.xz")
}

fn restore(o: &Opts, kind: Kind, model: Option<Board>, image: Option<PathBuf>) -> Result<(), String> {
    let image = match image {
        Some(p) if o.send_it => {
            println!("!!! --effing-send-it: {} goes on as it is.", p.display());
            println!("!!! No checks on what it is: model, unit, stock or not, boot loader. The player's flash is");
            println!("!!! backed up first, and only its firmware window is written (never the boot loader, table");
            println!("!!! or settings). If it doesn't start, the way back is its backup, from download mode.");
            p
        }
        Some(p) => {
            // any image will do (an older Rockbox, say), once it passes the checks
            let c = backup::check_image(kind, &p)?;
            match (c.known, c.stock) {
                (Some((b, v)), true) => println!("firmware {v} (known {} stock)", b.name()),
                (_, true) => println!("firmware not a stock version rockslop knows"),
                (_, false) => println!("firmware has Rockbox in it: not stock"),
            }
            p
        }
        None => match backup::stock_for(kind, None) {
            Some(b) => b.path,
            None => {
                // a flash leaves a copy on the player's card
                if !o.demo && !matches!(sdcard::look(Some(kind)), Look::Absent) {
                    println!("no stock backup in {}: looking on Rockbox's card", backup::dir().display());
                }
                match if o.demo { None } else { backup::from_card(kind)? } {
                    Some(b) => {
                        println!("found    {} (taken from the card)", b.path.display());
                        b.path
                    }
                    None => {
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
    println!("image    {}", image.display());
    let mut h = hub(o);
    if kind == Kind::Yp4 {
        let name = model.map_or(kind.name(), Board::name);
        arm_yp4(o, &mut h, model, &format!("Restore the {name} from this image"))?;
    } else {
        wait_rom(o, &mut h, kind, model)?;
        confirm(o, &format!("Restore {} from this image", kind.name()))?;
    }
    h.send(Cmd::Restore { kind, image, force: o.send_it });
    run(&mut h, true, None)
}

fn backups(kind: Option<Kind>) {
    println!("{}", backup::dir().display());
    let mut any = false;
    for k in [Kind::Yp3, Kind::Ts17, Kind::Yp4] {
        if kind.is_some_and(|x| x != k) {
            continue;
        }
        for b in backup::list(k) {
            any = true;
            let name = b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            println!("  {:5} unit {:08x}  {}  {:5}  {name}  ({})", k.name(), b.fingerprint, b.stamp, if b.stock { "stock" } else { "other" }, backup::what(k, &b));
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

fn log(l: Lvl, s: &str) {
    let tag = match l {
        Lvl::Info => "  ",
        Lvl::Ok => "  ",
        Lvl::Warn => "! ",
        Lvl::Err => "x ",
        Lvl::Dim => return,
    };
    println!("{tag}{s}");
}

/// Print a job's events until it finishes. A job that fails at the card
/// says how to finish just the card, with `package`.
fn run(h: &mut Hub, job: bool, package: Option<&Path>) -> Result<(), String> {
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
    loop {
        for e in h.poll() {
            match e {
                Event::Phase(p) => {
                    bar.done();
                    if p != Phase::Done {
                        println!("[{}]", p.label().to_lowercase());
                    }
                    phase = Some(p);
                }
                Event::Progress(f) => bar.set(phase.map(|p| p.label()).unwrap_or(""), f),
                Event::Log(l, s) => {
                    bar.done();
                    log(l, &s);
                }
                Event::Probe(k, v, ok) => {
                    bar.done();
                    let mark = match ok {
                        Some(true) => "ok",
                        Some(false) => "FAIL",
                        None => "",
                    };
                    println!("  {k:<10} {v:<44} {mark}");
                }
                Event::NeedCard(true) => {
                    bar.done();
                    println!("! the player sees no microSD card: push one all the way in, then restart the player (unplug it, turn it off and on, plug it back in)");
                }
                // easily missed among the progress lines: a banner, and the
                // terminal's bell
                Event::Several(true) => {
                    bar.done();
                    let bell = if std::io::stdout().is_terminal() { "\x07" } else { "" };
                    println!("{bell}");
                    println!("!!! MORE THAN ONE PLAYER running Rockbox is plugged in: nothing tells which card");
                    println!("!!! is this one's. Unplug all but the one being installed; the card step then goes on.");
                    println!();
                }
                // the user's part: loud
                Event::NeedRestart(true) => {
                    bar.done();
                    let bell = if std::io::stdout().is_terminal() { "\x07" } else { "" };
                    println!("{bell}");
                    println!("!!! RESTART IT INTO ROCKBOX: unplug the player, then hold its power key (on the YP4,");
                    println!("!!! the centre of the d-pad) 10 seconds or more. Plug it back in: its card is next.");
                    println!();
                }
                Event::NeedDisk(true) => {
                    bar.done();
                    let bell = if std::io::stdout().is_terminal() { "\x07" } else { "" };
                    println!("{bell}");
                    println!("!!! NO USB DISK from Rockbox: is it set to charge only? On the player:");
                    println!("!!! Settings > General Settings > System > USB > USB Mode: Mass Storage");
                    println!("!!! (or unplug it, hold any key, and plug it back in)");
                    println!();
                }
                Event::Ready if !job => return Ok(()),
                // the install's question about the model: the user's part
                Event::Model(m) => {
                    bar.done();
                    let bell = if std::io::stdout().is_terminal() { "\x07" } else { "" };
                    match &m {
                        Some(ModelStep::Ask { models, failed }) => {
                            choices = models.clone();
                            println!();
                            if *failed {
                                println!("!!! The key test couldn't tell which model this is.");
                            } else {
                                println!("!!! WHICH MODEL IS THIS PLAYER? Its firmware doesn't say: Rockbox needs to be told, and keeps the answer in the player's flash.");
                            }
                            for (n, b) in models.iter().enumerate() {
                                println!("      {}  {}", n + 1, b.name());
                            }
                            println!("{bell}>>> its number, or  t + Enter: test its keys (rockslop names two to press)  ·  l + Enter: leave it to Rockbox's own guess");
                        }
                        Some(ModelStep::Looks(b)) => {
                            println!("{bell}>>> The keys look like a {}.   Enter: yes · a number from the list: another model · l + Enter: leave it", b.name());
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
                    let bell = if std::io::stdout().is_terminal() { "\x07" } else { "" };
                    println!("{bell}");
                    println!("!!! NO BRAKES: this would have stopped here:");
                    for l in wrap(&e, 74) {
                        println!("!!!   {l}");
                    }
                    println!(">>> go on past it anyway? that may brick the player.   y + Enter: go on · Enter: stop here");
                    if lines.is_none() {
                        lines = Some(read_lines());
                    }
                    past = true;
                }
                // the key capture: the user's part, loud
                Event::Keys(k) => {
                    let bell = if std::io::stdout().is_terminal() { "\x07" } else { "" };
                    match k {
                        Some(KeyStep::Wait) => {
                            bar.done();
                            println!();
                            if std::io::stdin().is_terminal() {
                                println!("{bell}!!! KEY TEST: hands off the player. Press Enter to start: rockslop then names each key to press, one at a time. (s + Enter: leave the key test out)");
                                let rx = read_lines();
                                lines = Some(rx);
                            } else {
                                println!("!!! KEY TEST: starting (no terminal to answer from): rockslop names each key, and waits {KEYS_ASK} s for it");
                                h.key_input(KeyInput::Start);
                            }
                        }
                        Some(KeyStep::Rest(s)) if s == KEYS_REST => println!("!!! HANDS OFF THE KEYS: rockslop reads them at rest first ({KEYS_REST} s)"),
                        Some(KeyStep::Ask(i, s)) if s == KEYS_ASK => {
                            let tap = if matches!(KEY_ASK[i], "CENTRE" | "POWER") { " (a tap: don't hold it)" } else { "" };
                            println!("{bell}>>> press {} on the player, once, then let go{tap}.   Enter: I pressed it, nothing happened · n + Enter: not on this player", KEY_ASK[i]);
                        }
                        Some(KeyStep::Other(n, s)) if s == KEYS_ASK => {
                            println!("{bell}>>> another key not listed ({}): press it once, then let go, and note which it was (the issue asks).   Enter: no more keys · p + Enter: I pressed it, nothing happened", n + 1);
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
                    }
                ),
                Event::Triaged(r) => {
                    bar.done();
                    println!("archive  {}", r.path.display());
                    match &r.known {
                        // not a new player
                        Some(m) => println!("This is a {m}: a player rockslop knows (rockslop-cli releases shows whether Rockbox is out for it). Something not working? Open this link to report a bug, and attach the file there."),
                        None => println!("Open this link: it fills in a new-player issue. Attach the file there, with photos of the front, the back and every edge."),
                    }
                    println!("{} If you'd rather not post that publicly, email it to {} instead, with the issue's number in the subject.", triage::KIT_PRIVATE, triage::KIT_EMAIL);
                    println!("  {}", r.url());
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
                    println!("{}", if out.restored { "done: stock firmware restored" } else { "done: unplug the player" });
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
                    (Some(ModelStep::Looks(_)), "") => Some(ModelInput::Yes),
                    (_, "l") => Some(ModelInput::Leave),
                    _ => named.map(ModelInput::Pick),
                };
                if let Some(i) = input {
                    h.model_input(i);
                }
                continue;
            }
            let input = match (keys, l.as_str()) {
                (Some(KeyStep::Wait), "s") => Some(KeyInput::NoMore),
                (Some(KeyStep::Wait), _) => Some(KeyInput::Start),
                (Some(KeyStep::Ask(..)), "n") => Some(KeyInput::NotOnPlayer),
                (Some(KeyStep::Ask(..)), _) => Some(KeyInput::NothingSeen),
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

/// A one-line progress bar on a terminal; occasional lines otherwise.
struct Bar {
    tty: bool,
    shown: bool,
    last: f32,
}

impl Bar {
    fn new() -> Bar {
        Bar { tty: std::io::stdout().is_terminal(), shown: false, last: -1.0 }
    }
    fn set(&mut self, what: &str, f: f32) {
        let f = f.clamp(0.0, 1.0);
        if self.tty {
            let n = (f * 30.0) as usize;
            print!("\r  {:<9} [{}{}] {:3.0}%", what.to_lowercase(), "#".repeat(n), ".".repeat(30 - n), f * 100.0);
            let _ = std::io::stdout().flush();
            self.shown = true;
        } else if f - self.last >= 0.25 || (f >= 1.0 && self.last < 1.0) {
            println!("  {} {:3.0}%", what.to_lowercase(), f * 100.0);
            self.last = f;
        }
    }
    fn done(&mut self) {
        if self.shown {
            println!();
            self.shown = false;
        }
        self.last = -1.0;
    }
}

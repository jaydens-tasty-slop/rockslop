//! xX ROCKSLOP FLASHER Xx: installs Rockbox on the YP3 and TS17.
//!
//!   rockslop                      flash a real player
//!   rockslop --demo               a fake player, nothing touches USB
//!   rockslop --demo --auto        ... clicking through by itself
//!       [--rockbox]               ... the player turning up in Rockbox first
//!   rockslop --mute               start with the sound off (M toggles; muting
//!                                 in the app lasts until it is unmuted there)
//!   rockslop --lang deutsch       language: a Rockbox language name, `auto`
//!                                 (the system's) or `pseudo`; the default is
//!                                 the last one picked, else `auto`
//!   rockslop --render-scale 0.5   render at half the screen's resolution
//!                                 (by default it starts at full, at most 2x,
//!                                 and steps down if frames are slow)
//!   rockslop --shot out.png --at 12 [--demo --auto --kind ts17]
//!                                 render one frame at t=12 s and exit
//!                                 (--at 4,8,12: out-4.png, out-8.png, ...)
//!       [--mouse X,Y]             ... with the pointer parked at X,Y
//!       [--tips-now]              ... with Clippy's tips (and his credits
//!                                 encore) up at once

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod anim;
mod app;
mod audio;
mod clippy;
mod credits;
mod gfx;
mod i18n;
mod nowplaying;
mod picker;
mod ui;
mod waiver;

use app::{App, Opts};
use audio::Audio;
use macroquad::prelude::*;
use rockslop::device::{
    real::Real,
    sim::{self, Sim},
    Hub, Kind,
};
use std::sync::atomic::{AtomicBool, Ordering};

fn window_conf() -> macroquad::conf::Conf {
    macroquad::conf::Conf {
        miniquad_conf: Conf {
            // all of this window a screen reader can read
            window_title: "ROCKSLOP (screen reader? use rockslop-cli)".to_string(),
            window_width: 1280,
            window_height: 800,
            high_dpi: true,
            sample_count: 1,
            ..Default::default()
        },
        draw_call_vertex_capacity: 60_000,
        draw_call_index_capacity: 90_000,
        ..Default::default()
    }
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

/// The window is open: a panic from here on is a crash, not a window that
/// failed to open.
static WINDOW: AtomicBool = AtomicBool::new(false);

/// Windows runs the release build without a console, where a panic (most
/// often a graphics driver without OpenGL 2.1, as in a virtual machine)
/// would vanish without a word: log it, and say so in a message box there.
fn report_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        let what = info.to_string();
        rockslop::log::line("PANIC", &what);
        let why = if WINDOW.load(Ordering::Relaxed) {
            i18n::tf("rockslop crashed. The log: {0}", &[&rockslop::log::path().display()])
        } else {
            i18n::tr("rockslop could not open its window. It needs OpenGL 2.1 or newer, which a virtual machine, Remote Desktop or a missing graphics driver may not offer; rockslop-cli does the same job in a terminal.").to_string()
        };
        let why = format!("{why}\n{}", i18n::tf("Please report it: {0}", &[&rockslop::ISSUES]));
        eprintln!("{why}");
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
            let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
            let (text, title) = (wide(&format!("{why}\n\n{what}")), wide("ROCKSLOP"));
            unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
        }
    }));
}

fn main() {
    // the TS17's rescue stub, which it writes once to a player: its bytes
    // must be the frozen ones
    if let Err(e) = rockslop::device::ts17::stub() {
        eprintln!("{e}");
        std::process::exit(1);
    }
    let args: Vec<String> = std::env::args().collect();
    // the language and the log before the window, which may fail to open
    // language: --lang, else the last choice, else the system's; the picker
    // opens at startup unless --lang said
    let want = arg(&args, "--lang").or_else(i18n::saved).unwrap_or_else(|| i18n::AUTO.into());
    let id = if want == i18n::AUTO { i18n::system().unwrap_or("english") } else { &want };
    if !i18n::set(id) {
        let ids: Vec<&str> = i18n::LANGS.iter().map(|l| l.id).collect();
        eprintln!("unknown language {id:?}; one of: {}, {}, {}", i18n::AUTO, ids.join(", "), i18n::PSEUDO);
        std::process::exit(2);
    }
    // the log of what the flasher did to a real player (not the simulator's)
    if !args.iter().any(|a| a == "--demo") && arg(&args, "--shot").is_none() {
        rockslop::log::open(&format!("rockslop {}", args[1..].join(" ")));
    }
    report_panics();
    macroquad::Window::from_config(window_conf(), run(args));
}

async fn run(args: Vec<String>) {
    WINDOW.store(true, Ordering::Relaxed);
    let has = |n: &str| args.iter().any(|a| a == n);
    let shot = arg(&args, "--shot");
    let mut shot_ts: Vec<f32> = arg(&args, "--at").map(|s| s.split(',').filter_map(|t| t.parse().ok()).collect()).unwrap_or_default();
    if shot_ts.is_empty() {
        shot_ts.push(3.0);
    }
    shot_ts.sort_by(f32::total_cmp);
    let many = shot_ts.len() > 1;
    let speed: f32 = arg(&args, "--speed").and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let fps: f32 = arg(&args, "--fps").and_then(|s| s.parse().ok()).unwrap_or(60.0);
    let render_scale: Option<f32> = arg(&args, "--render-scale").and_then(|s| s.parse().ok()).map(|f: f32| f.clamp(0.25, 1.0));
    let demo = has("--demo");
    let kind = match arg(&args, "--kind").as_deref() {
        Some("ts17") => Kind::Ts17,
        Some("yp4") => Kind::Yp4,
        _ => Kind::Yp3,
    };
    let clock: Option<sim::Clock> = shot.as_ref().map(|_| Default::default());
    let hub = if demo {
        let mut sim = Sim::new(speed, clock.clone());
        sim.fail = has("--fail");
        sim.fail_card = has("--fail-card");
        sim.dark = has("--dark");
        sim.rockbox = has("--rockbox");
        // --board yp3-s (a model); shared (a build two models run); unknown (a device record rockslop doesn't
        // know), lookalike (none, and stock firmware it doesn't know)
        sim.board = arg(&args, "--board").map(|b| match b.as_str() {
            // a build the YP3 and the YP3-A share (rockslop issue 17)
            "shared" => vec![rockslop::device::board::Board::Yp3, rockslop::device::board::Board::Yp3A],
            b => rockslop::device::board::Board::from_id(b).into_iter().collect(),
        });
        // --really yp3-a: the model a key test finds on a build that can't say
        sim.really = arg(&args, "--really").and_then(|b| rockslop::device::board::Board::from_id(&b));
        sim.odd_record = arg(&args, "--board").as_deref() == Some("unknown");
        sim.card_fs = arg(&args, "--card-fs");
        // --found VID:PID[:SERIAL]: the device that turns up on the
        // unknown-player path (else a different one each time)
        if let Some(p) = arg(&args, "--found").and_then(|f| {
            let mut it = f.split(':');
            let (vid, pid) = (u16::from_str_radix(it.next()?, 16).ok()?, u16::from_str_radix(it.next()?, 16).ok()?);
            let serial = it.next().map(str::to_string);
            // an Actions download mode answers with the Lark's chip id
            let chip = ((vid, pid) == (0x10d6, 0x10d6)).then_some(rockslop::device::ts17::CHIP);
            Some(rockslop::device::usb::Plugged { at: (1, 9), vid, pid, serial, chip, ..Default::default() })
        }) {
            sim.found = vec![p];
        }
        Hub::start(Box::new(sim))
    } else {
        Hub::start(Box::new(Real::new()))
    };
    let mouse = arg(&args, "--mouse").and_then(|s| {
        let (x, y) = s.split_once(',')?;
        Some(vec2(x.parse().ok()?, y.parse().ok()?))
    });
    // every check a warning (the CLI's too): see device::NO_BRAKES_FLAG
    if has(rockslop::device::NO_BRAKES_FLAG) {
        rockslop::device::set_no_brakes(true);
    }
    let opts = Opts {
        demo,
        auto: has("--auto"),
        kind,
        board: arg(&args, "--board").and_then(|b| rockslop::device::board::Board::from_id(&b)),
        flavour: arg(&args, "--flavour").and_then(|f| rockslop::releases::Flavour::from_id(&f)),
        package: arg(&args, "--package").map(Into::into),
        mouse,
        tips_now: has("--tips-now"),
        // --quiz no,no,yes,micro-usb[,install]: the demo answers the quiz by
        // itself (and goes on to the player it names)
        quiz: arg(&args, "--quiz").map(|q| q.split(',').map(str::to_string).collect()),
        anyway: has("--anyway"),
        pre_release: has("--pre-release"),
        update_check: shot.is_none(),
        newer: arg(&args, "--newer"),
    };
    let audio = if shot.is_some() { Audio::silent() } else { Audio::new() };
    if has("--mute") || (shot.is_none() && app::muted_last_time()) {
        audio.toggle_mute();
    }
    let mut app = App::new(hub, opts, audio);
    // screenshots render at the screen's resolution, however slowly
    if let Some(f) = render_scale.or(shot.as_ref().map(|_| 1.0)) {
        app.g.fix_scale(f);
    }
    // At most about 75 frames a second. A 120 Hz screen (ProMotion; macOS
    // paces frames by the display, not vsync) would otherwise draw twice the
    // frames of a 60 Hz one for nothing; there vsync's 16.7 ms is the longer
    // wait, so this changes nothing.
    const MIN_FRAME: std::time::Duration = std::time::Duration::from_micros(13_333);
    let mut frame_start = std::time::Instant::now();
    prevent_quit();
    loop {
        let dt = if shot.is_some() { 1.0 / fps } else { get_frame_time().min(0.05) };
        if shot.is_none() {
            app.g.pace(get_frame_time());
        }
        app.update(dt);
        // (the window's close button, or the Mac's Quit)
        if is_quit_requested() && app.may_close() {
            miniquad::window::order_quit();
        }
        if let Some(c) = &clock {
            c.store((app.time as f64 * 1e6) as u64, std::sync::atomic::Ordering::Relaxed);
        }
        app.draw();
        if let Some(path) = &shot {
            if app.time >= shot_ts[0] {
                let t = shot_ts.remove(0);
                let out = if many { path.replace(".png", &format!("-{t}.png")) } else { path.clone() };
                get_screen_data().export_png(&out);
                if shot_ts.is_empty() {
                    return;
                }
            }
        }
        if shot.is_none() {
            if let Some(rest) = MIN_FRAME.checked_sub(frame_start.elapsed()) {
                std::thread::sleep(rest);
            }
        }
        next_frame().await;
        frame_start = std::time::Instant::now();
    }
}

//! "Which one is mine?" and the unknown-player path, as screens: the quiz
//! (rockslop::quiz's tree, asked over a lineup of the players' models), and
//! the USB watch for a player rockslop doesn't know, with its triage.

use super::*;
use rockslop::device::usb::Plugged;
use rockslop::quiz::{reach, said, Leaf, Next, Part, Verdict, What, LEAVES, QUESTIONS};
use rockslop::triage::{self, Class, Family, Report};

/// Where the quiz is: a question, or the player it named.
#[derive(Clone, Copy)]
enum At {
    Ask(usize),
    Is(&'static Leaf),
}

/// A player in the lineup: its model, where it stood, and when it was
/// ruled out.
struct Pick {
    leaf: &'static Leaf,
    a: Actor,
    home: Vec3,
    out: Option<f32>,
}

pub(super) struct Quiz {
    /// the answers so far: question, and answer (None: NOT SURE)
    path: Vec<(usize, Option<usize>)>,
    at: At,
    /// when it opened, and when `at` last changed
    opened: f32,
    since: f32,
    picks: Vec<Pick>,
    /// where it was opened (BACK from the first question goes there)
    from: Screen,
}

impl Quiz {
    fn new(from: Screen, time: f32) -> Quiz {
        let picks = LEAVES
            .iter()
            .map(|&leaf| {
                Pick { leaf, a: Actor::new(leaf_model(leaf), 0.0), home: Vec3::ZERO, out: None }
            })
            .collect();
        Quiz { path: Vec::new(), at: At::Ask(0), opened: time, since: time, picks, from }
    }

    /// The players still in.
    fn live(&self) -> Vec<&'static str> {
        match self.at {
            At::Ask(q) => reach(q).iter().map(|l| l.id).collect(),
            At::Is(l) => vec![l.id],
        }
    }

    /// `at` changed: the players it rules out glitch and go, the ones back
    /// in (after BACK) come back.
    fn moved(&mut self, at: At, time: f32) {
        self.at = at;
        self.since = time;
        let live = self.live();
        for p in &mut self.picks {
            if live.contains(&p.leaf.id) {
                p.out = None;
            } else if p.out.is_none() {
                p.out = Some(time);
                p.a.shake = 1.0;
            }
        }
    }

    /// The answers, in English, for the triage's archive.
    fn answers(&self) -> Vec<(String, String)> {
        self.path.iter().map(|&(q, a)| said(q, a)).collect()
    }
}

/// The parts of a player a question lights up; the first one it has is
/// turned to the camera.
fn features(part: Part) -> &'static [Feature] {
    match part {
        Part::Screen => &[Feature::Screen],
        Part::Camera => &[Feature::Camera],
        Part::Usb => &[Feature::Usb],
        Part::Keys => &[Feature::Select, Feature::Up, Feature::Down, Feature::Left, Feature::Right, Feature::Menu, Feature::Back],
        Part::Edge => &[Feature::Vol, Feature::Power],
        Part::Slide => &[Feature::Slide],
        Part::Menu => &[Feature::Menu, Feature::Back],
        // (nothing on the models lights for it)
        Part::Clip | Part::Strap => &[],
    }
}

/// A lineup player's model: its own (a board's, or the S5's, US212D's and
/// look-alike's), else the board it looks most like.
fn leaf_model(l: &Leaf) -> Player {
    Player::other(l.id).unwrap_or_else(|| Player::of(l.model))
}

/// A player's name on screen: a board's own, else a translated one ("YP3-A
/// look-alike").
fn leaf_name(l: &Leaf) -> &'static str {
    match l.what {
        What::Board(b) => b.name(),
        _ => tr(l.name),
    }
}

/// The screen, lit: its outline, and an outline pulsing out from it.
fn screen_glow(p: &Player, b: &mut LineBatch, t: f32) {
    let (c, h) = (p.lcd_center + vec3(0.0, 0.0, 0.02), p.lcd_size / 2.0);
    let ph = (t * 0.9) % 1.0;
    for (grow, k) in [(0.0, 0.9 + 0.6 * (t * 7.0).sin().max(0.0)), (ph * 0.7, 1.0 - ph)] {
        let (w, hh) = (h.x + 0.08 + grow, h.y + 0.08 + grow);
        let pts = [c + vec3(-w, -hh, 0.0), c + vec3(w, -hh, 0.0), c + vec3(w, hh, 0.0), c + vec3(-w, hh, 0.0)];
        b.poly(&pts, pal::scale(pal::MAGENTA, 1.4 * k), 1.6, true);
    }
}

/// What a device on the unknown path is, for the screen: a title, and its
/// colour.
fn class_title(c: Class) -> (&'static str, Color) {
    match c {
        Class::Known { family: Family::Lark, rom: false } => (tr("ACTIONS CHIP"), pal::AMBER),
        Class::Known { .. } => (tr("KNOWN CHIP"), pal::ACID),
        Class::Actions => (tr("ACTIONS CHIP"), pal::AMBER),
        Class::Rockbox(_) => ("ROCKBOX", pal::CYAN),
        Class::Unknown => (tr("UNKNOWN DEVICE"), pal::AMBER),
    }
}

/// The triage, as far as it got.
enum Triage {
    Idle,
    Running,
    Done(Report),
    Failed(String),
}

pub(super) struct Hunt {
    /// the bus as it was when the watch started (None until it reports)
    base: Option<Vec<Plugged>>,
    /// the device the screen is about, and since when
    found: Option<(Plugged, f32)>,
    triage: Triage,
    /// the quiz's answers, for the archive
    pub(super) answers: Vec<(String, String)>,
    /// a chip rockslop knows turned up in its own firmware: the screen
    /// walks the user to its download mode, and watches for it
    coach: Option<Family>,
    /// how often it came back in its own firmware since (a key that
    /// wasn't it)
    tries: u32,
}

/// The keys to try first for a family's download mode (each board's own,
/// as the site lists them).
fn download_keys(f: Family) -> &'static str {
    match f {
        Family::Sl6801 => tr("Try Down first (VOL on a wheel), then Left (previous), then Right (next), then VOL+ if it has volume keys on the side, then the others."),
        Family::Sl6806 => tr("Try M first, then Power + Vol-, then Vol-, then the others."),
        Family::Lark => tr("Try the on/off key first, then the others."),
    }
}

impl Hunt {
    pub(super) fn error(&self) -> Option<String> {
        match &self.triage {
            Triage::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }
}

/// How long the watch waits before it says nothing new turned up.
const NOTHING_AFTER: f32 = 20.0;
/// How long DOWNLOAD MODE: YES shows before triage starts by itself.
const COACHED_START: f32 = 2.0;

impl App {
    pub(super) fn open_quiz(&mut self) {
        let from = if self.screen == Screen::Link { Screen::Link } else { Screen::Select };
        self.quiz = Some(Quiz::new(from, self.time));
        self.go(Screen::Quiz);
    }

    /// An answer to the question on screen (None: NOT SURE).
    fn answer(&mut self, k: Option<usize>) {
        let Some(q) = &mut self.quiz else { return };
        let At::Ask(n) = q.at else { return };
        q.path.push((n, k));
        let next = k.map_or(Next::Unknown, |k| QUESTIONS[n].answers[k].next);
        match next {
            Next::Ask(m) => q.moved(At::Ask(m), self.time),
            Next::Is(l) => {
                q.moved(At::Is(l), self.time);
                self.flash = 0.5;
                self.flash_col = if l.what == What::Rejected { pal::RED } else { pal::CYAN };
                self.audio.sfx(Sfx::Link);
            }
            // a player the tree doesn't know: find it on USB
            Next::Unknown => return self.open_hunt(None),
        }
        self.kick = self.kick.max(0.55);
        self.audio.sfx(Sfx::Transition);
    }

    /// BACK: the last answer undone, or out of the quiz.
    fn quiz_back(&mut self) {
        let Some(q) = &mut self.quiz else { return };
        match q.path.pop() {
            Some((n, _)) => q.moved(At::Ask(n), self.time),
            None => {
                let from = q.from;
                self.go(from);
            }
        }
    }

    /// INSTALL: the family's flow, with this model's download-mode steps.
    pub(super) fn install(&mut self, b: Board) {
        self.sel = idx(b.kind());
        self.link_board = b;
        // the quiz also opens on the way to RETURN TO STOCK or to a new
        // model flag: INSTALL is neither
        self.forget();
        self.go(Screen::Link);
    }

    pub(super) fn quiz_logic(&mut self) {
        if is_key_pressed(KeyCode::Escape) {
            return self.quiz_back();
        }
        // the demo's script answers by itself, one answer a beat (and
        // "install" at the end goes on to the player's flow)
        let (Some(q), Some(script)) = (&self.quiz, &self.opts.quiz) else { return };
        let Some(want) = script.get(q.path.len()).filter(|_| self.time - q.since >= 1.8) else { return };
        match q.at {
            At::Ask(n) => {
                let k = QUESTIONS[n].answers.iter().position(|a| a.label.eq_ignore_ascii_case(want));
                if k.is_some() || want == "unsure" {
                    self.answer(k);
                }
            }
            At::Is(l) => {
                if let (What::Board(b), "install") = (l.what, want.as_str()) {
                    self.install(b);
                }
            }
        }
    }

    /// The lineup: the players still in, in rows, each turned to show the
    /// part asked about; the ones ruled out sink and dissolve; the one
    /// named stands where the link screen's player does.
    pub(super) fn quiz_pose(&mut self, left: f32, dt: f32) {
        let (sz, t) = (self.g.size(), self.time);
        let Some(q) = &mut self.quiz else { return };
        let live = q.live();
        let n = live.len().max(1);
        // the lineup's box on screen, in world units at z = 0 (the
        // camera sees 0.6 rad from 25 away)
        let upp = 2.0 * 25.0 * 0.3f32.tan() / sz.y.max(1.0);
        let (top, bottom) = (150.0, sz.y - 300.0);
        let (w, h) = ((sz.x - 120.0) * upp, (bottom - top).max(100.0) * upp);
        let cy = 0.35 - ((top + bottom) / 2.0 - sz.y / 2.0) * upp;
        let rows = if n > 7 { 2 } else { 1 };
        let cols = n.div_ceil(rows);
        let (cw, rh) = (w / cols as f32, h / rows as f32);
        let part = match q.at {
            At::Ask(k) => Some(QUESTIONS[k].part),
            At::Is(_) => None,
        };
        let (opened, named) = (q.opened, matches!(q.at, At::Is(_)));
        let mut k = 0;
        for (i, p) in q.picks.iter_mut().enumerate() {
            let a = &mut p.a;
            let dims = a.p.dims;
            let pose = if let Some(out) = p.out {
                // ruled out: a glitch, then it sinks back and dissolves
                let f = clamp01((t - out) / 0.9);
                let reveal = if t - out > 0.3 { 0.0 } else { 1.0 };
                Pose { pos: p.home + vec3(0.0, -1.5 * f, -6.0 * f), yaw: None, pitch: 0.12, scale: a.scale.target, reveal, spin: 2.5, glow: 0.5 }
            } else if named {
                Pose { pos: vec3(left, 0.3, 1.5), yaw: None, pitch: 0.1, scale: (8.5 / dims.y.max(0.1)).min(1.05), reveal: 1.0, spin: 0.45, glow: 1.1 }
            } else {
                let (r, c) = (k / cols, k % cols);
                let in_row = if r + 1 == rows { n - r * cols } else { cols };
                k += 1;
                let x = (c as f32 - (in_row as f32 - 1.0) / 2.0) * cw;
                let y = cy + ((rows as f32 - 1.0) / 2.0 - r as f32) * rh + 0.25;
                p.home = vec3(x, y, 0.0);
                let scale = (rh * 0.74 / dims.y).min(cw * 0.62 / dims.x).min(0.8);
                // turned to show the part asked about, when it has it
                let aim = part.and_then(|pt| features(pt).iter().find_map(|&f| a.p.anchor(f))).map(|an| aim_at(an, a.yaw.x + a.spin));
                let bob = (t * 1.3 + i as f32 * 0.9).sin() * 0.06;
                // in one after another, as the quiz opens
                let reveal = if t - opened > 0.25 + i as f32 * 0.07 { 1.0 } else { 0.0 };
                // one without it faces front, dimmed
                let glow = if aim.is_none() && part.is_some() { 0.5 } else { 1.0 };
                let (yaw, pitch) = aim.unwrap_or((0.0, 0.12));
                Pose { pos: p.home + vec3(0.0, bob, 0.0), yaw: Some(yaw), pitch, scale, reveal, spin: 0.35, glow }
            };
            a.step(pose, dt);
        }
    }

    /// The named player's model, for the user to spin.
    pub(super) fn named_actor(&mut self) -> Option<&mut Actor> {
        let q = self.quiz.as_mut()?;
        let At::Is(l) = q.at else { return None };
        q.picks.iter_mut().find(|p| std::ptr::eq(p.leaf, l)).map(|p| &mut p.a)
    }

    pub(super) fn draw_picks(&mut self) {
        let Some(q) = &self.quiz else { return };
        let t = self.time;
        let part = match q.at {
            At::Ask(k) => Some(QUESTIONS[k].part),
            At::Is(_) => None,
        };
        // at the end, a player that can't run Rockbox is red, one nobody
        // knows the inside of amber
        let end = match q.at {
            At::Is(l) if l.what == What::Rejected => (pal::RED, 0.8),
            At::Is(l) if l.what == What::Unknown => (pal::AMBER, 0.6),
            _ => (pal::RED, 0.0),
        };
        let mut batch = std::mem::take(&mut self.batch);
        for p in &q.picks {
            if p.a.reveal.x < 0.004 {
                continue;
            }
            let (c, k) = match p.out {
                Some(o) => (pal::RED, clamp01((t - o) * 5.0)),
                None => end,
            };
            let (top, bottom) = wires(p.a.p.kind);
            let look = Look {
                top: pal::mix(top, c, k),
                bottom: pal::mix(bottom, c, k),
                accent: if k > 0.0 { pal::AMBER } else { pal::MAGENTA },
                fill: (pal::ACID, -100.0),
                pulse: 0.0,
                highlight: part.map(|pt| features(pt).iter().map(|&f| (f, 1.0)).collect()).unwrap_or_default(),
            };
            let screen = part == Some(Part::Screen) && p.out.is_none();
            draw_model(&self.g, &mut batch, &p.a, t, look, |_| {}, |b| {
                if screen {
                    screen_glow(&p.a.p, b, t);
                }
            });
        }
        self.batch = batch;
    }

    /// Where a lineup player's point goes on screen, its spin left out
    /// (labels follow it without turning).
    fn pick_px(&self, p: &Pick, local: Vec3) -> Option<Vec2> {
        let m = Player::matrix(p.a.pos.get(), Quat::from_rotation_x(0.12), p.a.scale.x);
        self.g.project(m.transform_point3(local))
    }

    pub(super) fn hud_quiz(&mut self) {
        let Some(q) = &self.quiz else { return };
        match q.at {
            At::Ask(n) => self.hud_question(n),
            At::Is(l) => self.hud_named(l),
        }
        let sz = self.g.size();
        if ui::button(&mut self.ui, &self.g, Rect::new(36.0, sz.y - 100.0, 130.0, 38.0), tr("BACK"), Tone::Secondary, window(self.screen_t, 0.4, 0.4), true) {
            self.quiz_back();
        }
    }

    fn hud_question(&mut self, n: usize) {
        let Some(qz) = &self.quiz else { return };
        let (sz, t, st) = (self.g.size(), self.time, self.screen_t);
        let since = t - qz.since;
        let q = &QUESTIONS[n];
        text::glitch_reveal(&self.g, tr("WHICH ONE IS MINE?"), window(st, 0.1, 0.8), 5, vec2(sz.x / 2.0, 100.0), 30.0, pal::ICE, Align::Center, 0.08 + self.kick * 0.4, t, 7.0, sz.x - 160.0);
        let pw = (sz.x - 400.0).clamp(560.0, 860.0).min(sz.x - 60.0);
        // room under the answers for their hints, when they have any
        let ph = if q.answers.iter().any(|a| !a.hint.is_empty()) { 204.0 } else { 180.0 };
        let qp = Rect::new((sz.x - pw) / 2.0, sz.y - 68.0 - ph, pw, ph);
        // a scan line sweeps the lineup at each question
        let sw = since / 0.8;
        if sw < 1.0 {
            let y = 150.0 + (qp.y - 170.0) * ease_out_cubic(sw);
            ui::line(vec2(60.0, y), vec2(sz.x - 60.0, y), 2.0, pal::alpha(pal::MAGENTA, 0.8 * (1.0 - sw)));
            ui::line(vec2(60.0, y - 3.0), vec2(sz.x - 60.0, y - 3.0), 1.0, pal::alpha(pal::ICE, 0.4 * (1.0 - sw)));
        }
        // each player's name under it; the ones just ruled out, struck through
        for (i, p) in qz.picks.iter().enumerate() {
            let gone = p.out.map_or(0.0, |o| clamp01((t - o) / 0.9));
            let a = clamp01((p.a.reveal.x - 0.5) * 2.0).max(1.0 - gone) * if p.out.is_some() { 1.0 - gone } else { 1.0 };
            if a <= 0.01 {
                continue;
            }
            let Some(at) = self.pick_px(p, vec3(0.0, -p.a.p.dims.y / 2.0 - 0.9, 0.0)) else { continue };
            let name = leaf_name(p.leaf);
            let c = if p.out.is_some() { pal::RED } else { pal::ICE };
            let w = text::draw_reveal(&self.g, Face::Semi, name, a * 1.4, t, i as u32 + 300, at, 11.0, pal::alpha(c, a), Align::Center, 2.0, 150.0);
            if p.out.is_some() {
                ui::line(at + vec2(-w / 2.0 - 4.0, -4.0), at + vec2(w / 2.0 + 4.0, -4.0), 1.5, pal::alpha(pal::RED, a));
            }
            // its brand, if it has one: a proper noun, as on the box
            if let Some(b) = p.leaf.brand {
                text::draw_fit(&self.g, Face::Mono, b, at + vec2(0.0, 14.0), 10.0, pal::alpha(pal::scale(c, 0.65), a), Align::Center, 130.0);
            }
            // the part asked about, traced from the question
            if p.out.is_none() && since > 0.3 {
                if let Some(px) = features(q.part).iter().find_map(|&f| p.a.p.anchor(f).and_then(|an| self.g.project(p.a.matrix(t).transform_point3(an.pos)))) {
                    trace(px, vec2(px.x + 24.0, qp.y - 8.0), pal::alpha(pal::MAGENTA, 0.55), window(since, 0.4, 0.6), t);
                }
            }
        }
        // the question
        let ap = window(st, 0.15, 0.5);
        ui::panel(qp, pal::MAGENTA, ap);
        let live = qz.live().len();
        let head = tf("QUESTION {0}", &[&(qz.path.len() + 1)]);
        ui::header(&self.g, vec2(qp.x + 26.0, qp.y + 30.0), qp.w * 0.6, &head, pal::MAGENTA, ap, t);
        let left = tf("{0} PLAYERS LEFT", &[&live]);
        text::draw_spaced(&self.g, Face::Semi, &left, vec2(qp.x + qp.w - 26.0, qp.y + 30.0), 10.0, pal::alpha(pal::ACID, ap), Align::Right, 2.0);
        let qa = window(since, 0.05, 0.5) * ap;
        let tw = qp.w - 52.0;
        let (size, _) = text::fit(&self.g, Face::Semi, tr(q.ask), 20.0, 0.0, tw);
        text::draw_reveal(&self.g, Face::Semi, tr(q.ask), qa * 1.5, t, n as u32 + 200, vec2(qp.x + 26.0, qp.y + 64.0), size.max(15.0), pal::alpha(pal::WHITE, qa), Align::Left, 0.0, tw);
        text::draw_fit(&self.g, Face::Mono, tr(q.hint), vec2(qp.x + 26.0, qp.y + 86.0), 12.0, pal::alpha(pal::scale(pal::ICE, 0.7), qa), Align::Left, tw);
        // the answers, big; NOT SURE last
        let unsure = tr("NOT SURE");
        let uw = ui::button_width(&self.g, unsure, 40.0).clamp(130.0, tw * 0.3);
        let gap = 14.0;
        let m = q.answers.len() as f32;
        let bw = (tw - uw - gap * m) / m;
        let by = qp.y + 108.0;
        let mut picked = None;
        for (k, an) in q.answers.iter().enumerate() {
            let r = Rect::new(qp.x + 26.0 + k as f32 * (bw + gap), by, bw, 50.0);
            let ba = window(since, 0.2 + k as f32 * 0.08, 0.4) * ap;
            if ui::button(&mut self.ui, &self.g, r, tr(an.label), Tone::Primary, ba, true) {
                picked = Some(Some(k));
            }
            if !an.hint.is_empty() {
                text::draw_fit(&self.g, Face::Mono, tr(an.hint), vec2(r.x + r.w / 2.0, r.y + r.h + 22.0), 11.0, pal::alpha(pal::scale(pal::ICE, 0.7), ba), Align::Center, r.w + gap - 4.0);
            }
        }
        let r = Rect::new(qp.x + qp.w - 26.0 - uw, by + 5.0, uw, 40.0);
        if ui::button(&mut self.ui, &self.g, r, unsure, Tone::Secondary, window(since, 0.5, 0.4) * ap, true) {
            picked = Some(None);
        }
        if let Some(k) = picked {
            self.answer(k);
        }
    }

    /// What the quiz (and the select screen) says of a player today: the
    /// release list unknown (still asking, or offline), a model rockslop
    /// offers is taken as released, and the payload screen says; a model
    /// that waits for its release isn't, until the list says.
    pub(super) fn verdict(&self, l: &Leaf) -> Verdict {
        l.verdict(|b| self.offered(b))
    }

    /// The quiz's end: the player it named, big, with what rockslop can do
    /// for it and what to check it against.
    fn hud_named(&mut self, l: &'static Leaf) {
        let Some(qz) = &self.quiz else { return };
        let (sz, t) = (self.g.size(), self.time);
        let since = t - qz.since;
        // a player that isn't a board: stamped across its model
        if let Some(r) = qz.picks.iter().find(|p| p.leaf.id == l.id).and_then(|p| self.pick_px(p, Vec3::ZERO)) {
            let stamp = match l.what {
                What::Rejected => Some((tr("WRONG CHIP"), pal::RED)),
                What::Unknown => Some((tr("CHIP UNKNOWN"), pal::AMBER)),
                What::Board(_) => None,
            };
            if let Some((s, c)) = stamp {
                let a = window(since, 0.6, 0.4);
                let w = text::spaced_width(&self.g, Face::Display, s, 24.0, 4.0) + 40.0;
                let br = ui::unfold(Rect::new(r.x - w / 2.0, r.y - 26.0, w, 52.0), a);
                ui::fill_convex(&ui::chamfer(br, 10.0), pal::alpha(c, 0.18 * a));
                ui::polyline(&ui::chamfer(br, 10.0), 2.0, pal::alpha(c, a), true);
                text::glitch_title(&self.g, s, vec2(r.x, r.y + 10.0), 24.0, pal::alpha(c, a), Align::Center, 0.2, t, 4.0, w);
            }
        }
        let px = sz.x * 0.54;
        let pw = (sz.x * 0.42).min(560.0);
        let panel = Rect::new(px, 112.0, pw, sz.y - 230.0);
        let verdict = self.verdict(l);
        self.id_card(l, panel, tr("IDENTIFIED"), since);
        // what to do now
        let (x, tw) = (panel.x + 26.0, panel.w - 52.0);
        let fb = Rect::new(x, panel.y + panel.h - 82.0, tw, 58.0);
        let ba = window(since, 1.2, 0.5) * window(since, 0.2, 0.5);
        let not_it = tr("THAT'S NOT IT");
        let go = match verdict {
            Verdict::Install(b) => Some((tr("INSTALL ROCKBOX"), Some(b))),
            Verdict::Unknown => Some((tr("FIND OUT"), None)),
            Verdict::Soon(_) | Verdict::Rejected => None,
        };
        let nw = if go.is_some() { (tw * 0.38).max(ui::button_width(&self.g, not_it, 40.0).min(tw * 0.45)) } else { tw };
        if let Some((label, b)) = go {
            let known = b.is_none() || !self.checking();
            if ui::button(&mut self.ui, &self.g, Rect::new(fb.x, fb.y, fb.w - nw - 14.0, fb.h), label, Tone::Primary, ba, known) {
                match b {
                    Some(b) => self.install(b),
                    None => self.open_hunt(None),
                }
                return;
            }
        }
        // the checklist doesn't match: then it's a player the tree doesn't know
        if ui::button(&mut self.ui, &self.g, Rect::new(fb.x + fb.w - nw, fb.y + 9.0, nw, fb.h - 18.0), not_it, Tone::Secondary, ba, true) {
            self.open_hunt(None);
        }
    }

    /// A player's ID card in `panel`, `since` it came up: its name and
    /// brand, what rockslop can do for it, what to check it against (the
    /// lines decoding in one by one), and its photos. The panel's foot
    /// (82 px) is left for the caller's buttons.
    pub(super) fn id_card(&mut self, l: &Leaf, panel: Rect, head: &str, since: f32) {
        let t = self.time;
        let name = leaf_name(l);
        let verdict = self.verdict(l);
        let checking = self.checking();
        let (col, says) = match verdict {
            Verdict::Install(_) | Verdict::Soon(_) if checking => (pal::AMBER, tr("checking the releases").to_string()),
            Verdict::Install(_) => (pal::ACID, tf("Rockbox runs on the {0}: rockslop can install it.", &[&name])),
            Verdict::Soon(_) => (pal::AMBER, tf("Sorry: there's no Rockbox for the {0} yet. Come back soon.", &[&name])),
            Verdict::Rejected => (pal::RED, tf("Sorry: the {0}'s chip can't run Rockbox.", &[&name])),
            Verdict::Unknown => (pal::AMBER, tf("Nobody knows what's inside the {0} yet: rockslop can find out.", &[&name])),
        };
        let note = match (&verdict, &self.rels) {
            (Verdict::Install(_), Rels::Failed(_)) => Some(tr("rockslop couldn't check the releases (offline?): there may be no build for it yet.")),
            _ => None,
        };
        let ap = window(since, 0.2, 0.5);
        ui::panel(panel, col, ap);
        ui::header(&self.g, vec2(panel.x + 26.0, panel.y + 30.0), panel.w - 52.0, head, col, ap, t);
        let (x, tw) = (panel.x + 26.0, panel.w - 52.0);
        text::glitch_reveal(&self.g, name, window(since, 0.3, 0.6), 9, vec2(x, panel.y + 78.0), 32.0, pal::ICE, Align::Left, 0.1, t, 6.0, tw);
        let mut y = panel.y + 108.0;
        let va = window(since, 0.5, 0.5) * ap;
        if let Some(s) = sold_as(l.brand) {
            text::draw_fit(&self.g, Face::Mono, &s, vec2(x, y - 2.0), 13.0, pal::alpha(pal::ICE, va), Align::Left, tw);
            y += 22.0;
        }
        for l in ui::wrap(&self.g, Face::Mono, &says, 13.0, tw).iter().take(3) {
            text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(col, va), Align::Left);
            y += 18.0;
        }
        if let Some(n) = note {
            for l in ui::wrap(&self.g, Face::Mono, n, 11.0, tw).iter().take(2) {
                text::draw(&self.g, Face::Mono, l, vec2(x, y), 11.0, pal::alpha(pal::AMBER, va), Align::Left);
                y += 15.0;
            }
        }
        // what to check it against, decoding in a line at a time
        y += 14.0;
        text::draw_spaced(&self.g, Face::Semi, tr("CHECK YOURS"), vec2(x, y), 10.0, pal::alpha(pal::DIM, va), Align::Left, 2.0);
        y += 22.0;
        for (k, line) in l.looks.iter().enumerate() {
            let lt = since - 0.7 - k as f32 * 0.14;
            let la = clamp01(lt / 0.25) * ap;
            let bx = Rect::new(x, y - 11.0, 12.0, 12.0);
            ui::polyline(&[vec2(bx.x, bx.y), vec2(bx.x + bx.w, bx.y), vec2(bx.x + bx.w, bx.y + bx.h), vec2(bx.x, bx.y + bx.h)], 1.2, pal::alpha(col, la), true);
            // a flash across the box as its line lands
            let hit = clamp01(1.0 - (lt - 0.1).abs() * 6.0);
            if hit > 0.0 {
                draw_rectangle(bx.x, bx.y, bx.w, bx.h, pal::alpha(col, 0.7 * hit));
            }
            for (j, w) in ui::wrap(&self.g, Face::Mono, tr(line), 13.0, tw - 24.0).iter().take(2).enumerate() {
                text::draw_reveal(&self.g, Face::Mono, w, clamp01(lt / 0.5) * 1.5, t, (k * 2 + j) as u32 + 500, vec2(x + 24.0, y + j as f32 * 17.0), 13.0, pal::alpha(pal::ICE, la), Align::Left, 0.0, tw - 24.0);
                if j > 0 {
                    y += 17.0;
                }
            }
            y += 22.0;
        }
        // its photos: the plain way to be sure
        y += 6.0;
        let see = format!("{} \u{2197}", tr("SEE PICTURES"));
        let sa = window(since, 1.0, 0.5) * ap;
        let why = tf("Not sure? {0} shows photos of the {1} to compare with yours.", &[&see, &name]);
        for l in ui::wrap(&self.g, Face::Mono, &why, 12.0, tw).iter().take(3) {
            text::draw(&self.g, Face::Mono, l, vec2(x, y), 12.0, pal::alpha(pal::scale(pal::ICE, 0.85), sa), Align::Left);
            y += 16.0;
        }
        let sw = ui::button_width(&self.g, &see, 48.0).max(tw * 0.62).min(tw);
        if ui::button(&mut self.ui, &self.g, Rect::new(x, y + 4.0, sw, 48.0), &see, Tone::Bright, sa, true) {
            credits::open_url(&l.page());
        }
    }

    // ------------------------------------------------------------ unknown

    /// TRIAGE on the first screen: straight to the unknown path, no quiz.
    pub(super) fn open_triage(&mut self) {
        self.quiz = None;
        self.open_hunt(None);
    }

    /// The unknown path: watch USB for the player (or triage `found`, the
    /// player that is linked already).
    fn open_hunt(&mut self, found: Option<Plugged>) {
        let mut answers = self.quiz.as_ref().map(Quiz::answers).unwrap_or_default();
        // models tried on it, whose screens were wrong
        if let Some(n) = self.news.take().filter(|n| n.worked().is_none()) {
            answers.push(("Models tried".into(), n.tried()));
        }
        self.hunt = Some(Hunt { base: None, found: found.map(|p| (p, self.time)), triage: Triage::Idle, answers, coach: None, tries: 0 });
        self.reset_job(false);
        self.link.lines.clear();
        self.go(Screen::Unknown);
    }

    /// TRIAGE IT for the player on the payload or fail screen: in download
    /// mode, of a family rockslop knows, with firmware it doesn't.
    pub(super) fn triage_linked(&mut self) {
        self.open_hunt(Some(triage::in_download_mode(self.kind())));
        self.start_triage();
    }

    fn start_triage(&mut self) {
        let Some(h) = &mut self.hunt else { return };
        let Some((usb, _)) = &h.found else { return };
        let (usb, answers) = (usb.clone(), h.answers.clone());
        h.triage = Triage::Running;
        self.reset_job(false);
        self.link.lines.clear();
        self.hub.send(Cmd::Triage { usb, answers });
        self.kick = self.kick.max(0.5);
    }

    /// How to leave download mode, for the device triage read, in amber
    /// from `y` (not past `bottom`); where it ended.
    fn way_out(&self, class: Option<Class>, x: f32, mut y: f32, w: f32, bottom: f32, a: f32) -> f32 {
        let Some((how, stays)) = class.and_then(triage::way_out) else { return y };
        let s = if stays { format!("{} {}", tr(how), tr(triage::WAY_OUT[4])) } else { tr(how).to_string() };
        for l in ui::wrap(&self.g, Face::Mono, &s, 11.5, w).iter().take(7) {
            if y > bottom {
                break;
            }
            text::draw(&self.g, Face::Mono, l, vec2(x, y), 11.5, pal::alpha(pal::AMBER, a), Align::Left);
            y += 15.0;
        }
        y
    }

    /// The family whose chip turned up on the unknown path.
    pub(super) fn hunt_family(&self) -> Option<Kind> {
        let h = self.hunt.as_ref().filter(|_| self.screen == Screen::Unknown)?;
        // (an Actions player in its own firmware may have any of their chips)
        let class = Class::of(&h.found.as_ref()?.0);
        class.family().filter(|f| class.chip() == Some(f.chip())).map(|f| f.kind())
    }

    /// The bus, while the unknown path watches it: a device that turned up
    /// is the one; one that went before its triage, forgotten.
    pub(super) fn bus(&mut self, all: Vec<Plugged>) {
        let Some(h) = &mut self.hunt else { return };
        let base = h.base.get_or_insert_with(|| all.clone());
        // one that left is forgotten: back on the same port (another player
        // there, or this one in download mode), it's new
        base.retain(|b| all.iter().any(|p| triage::same(b, p)));
        let idle = matches!(h.triage, Triage::Idle);
        if idle && h.found.as_ref().is_some_and(|(f, _)| !all.iter().any(|p| (p.vid, p.pid) == (f.vid, f.pid))) {
            h.found = None;
            if h.coach.is_some() {
                // what was there at the start and still is: anything else
                // is the player back (in download mode, maybe at once)
                base.retain(|b| all.iter().any(|p| triage::same(b, p)));
            } else {
                *base = all.clone();
            }
        }
        if h.found.is_none() {
            let p = match h.coach {
                Some(f) => triage::pick_family(base, &all, f),
                None => triage::pick(base, &all),
            };
            if let Some(p) = p {
                let class = Class::of(p);
                if let Class::Known { family, rom: false } = class {
                    // its own firmware: walk the user to download mode
                    if h.coach == Some(family) {
                        h.tries += 1;
                    }
                    h.coach = Some(family);
                }
                h.found = Some((p.clone(), self.time));
                if h.coach.is_some() && class.readable().is_some() {
                    // there: let go of the key, triage starts
                    self.audio.sfx(Sfx::Confirm);
                    self.flash = 0.6;
                    self.flash_col = pal::ACID;
                    self.kick = 0.8;
                } else {
                    self.audio.sfx(Sfx::Link);
                    self.flash = 0.45;
                    self.flash_col = pal::CYAN;
                    self.kick = 0.6;
                }
                self.usb_hot = 1.0;
            }
        }
    }

    pub(super) fn triaged(&mut self, r: Report) {
        let Some(h) = &mut self.hunt else { return };
        // the issue, filled in, for the archive to be attached to (not
        // from the demo: its archive is made up). A model rockslop knows
        // isn't a new player, and may have no bug: the button offers one.
        if !self.opts.demo && r.known.is_none() {
            credits::open_url(&r.url());
        }
        h.triage = Triage::Done(r);
        self.audio.sfx(Sfx::Confirm);
        self.flash = 0.6;
        self.flash_col = pal::ACID;
    }

    pub(super) fn triage_failed(&mut self, e: String) {
        if let Some(h) = &mut self.hunt {
            h.triage = Triage::Failed(e);
            self.kick = 0.8;
        }
    }

    pub(super) fn hunt_logic(&mut self) {
        if is_key_pressed(KeyCode::Escape) && !self.hub.busy {
            self.go(Screen::Select);
            return;
        }
        let Some(h) = &self.hunt else { return };
        // download mode, after the walk there: triage starts by itself,
        // once the user has seen it
        if let (Triage::Idle, Some(_), Some((p, at))) = (&h.triage, h.coach, &h.found) {
            if Class::of(p).readable().is_some() && self.time - at > COACHED_START {
                return self.start_triage();
            }
        }
        // the demo's auto pilot triages what turned up, after a look (not
        // a player in its own firmware: it walks to download mode first)
        let auto = self.opts.demo && self.opts.auto && matches!(h.triage, Triage::Idle) && h.coach.is_none();
        if let (true, Some((p, at))) = (auto, &h.found) {
            if self.time - at > 2.5 && !matches!(Class::of(p), Class::Rockbox(_)) {
                self.start_triage();
            }
        }
    }

    pub(super) fn hud_unknown(&mut self) {
        let Some(h) = &self.hunt else { return };
        let (sz, t, st) = (self.g.size(), self.time, self.screen_t);
        let found = h.found.clone();
        let class = found.as_ref().map(|(p, _)| Class::of(p));
        // walking the user to download mode: the radar is its light
        let coach = h.coach.filter(|_| matches!(h.triage, Triage::Idle));
        let there = class.is_some_and(|c| c.readable().is_some());
        // the chips rockslop knows, under the players on the left
        let ka = window(st, 0.4, 0.6);
        let chips = ["SL6801", "ACTIONS LARK", "SL6806"];
        for (i, chip) in chips.iter().enumerate() {
            let a = &self.actors[i];
            let Some(p) = self.rest_px(i, vec3(0.0, -a.p.dims.y / 2.0 - 0.9, 0.0)) else { continue };
            let on = self.hunt_family() == Some(kind_of(i));
            let c = if on { pal::ACID } else { pal::scale(pal::CYAN, 0.7) };
            text::draw_spaced(&self.g, Face::Semi, kind_of(i).name(), p, 12.0, pal::alpha(pal::ICE, ka), Align::Center, 2.0);
            text::draw(&self.g, Face::Mono, chip, p + vec2(0.0, 16.0), 10.0, pal::alpha(c, ka), Align::Center);
            if on {
                let tag = tr("SAME CHIP");
                let w = text::spaced_width(&self.g, Face::Semi, tag, 11.0, 2.0) + 24.0;
                let tp = p + vec2(0.0, 40.0);
                let r = Rect::new(tp.x - w / 2.0, tp.y - 16.0, w, 24.0);
                ui::chip(r, pal::ACID, 0.5 + 0.5 * (t * 4.0).sin().abs(), ka);
                text::draw_spaced(&self.g, Face::Semi, tag, vec2(tp.x, tp.y + 1.0), 11.0, pal::alpha(pal::ACID, ka), Align::Center, 2.0);
            }
        }
        if let Some(p) = self.rest_px(1, vec3(0.0, self.actors[1].p.dims.y / 2.0 + 1.2, 0.0)) {
            text::draw_spaced_fit(&self.g, Face::Semi, tr("THE CHIPS ROCKSLOP KNOWS"), p, 11.0, pal::alpha(pal::DIM, ka), Align::Center, 2.5, sz.x * 0.5 - 60.0);
        }
        let px = sz.x * 0.54;
        let pw = (sz.x * 0.42).min(560.0);
        let panel = Rect::new(px, 112.0, pw, sz.y - 230.0);
        let ap = window(st, 0.15, 0.5);
        ui::panel(panel, pal::CYAN, ap);
        ui::header(&self.g, vec2(panel.x + 26.0, panel.y + 30.0), panel.w - 52.0, tr("UNKNOWN PLAYER"), pal::CYAN, ap, t);
        let (x, tw) = (panel.x + 26.0, panel.w - 52.0);
        let mut y = panel.y + 62.0;
        // what to do: plug it in as usual (nothing is written to it)
        if found.is_none() && coach.is_none() {
            let how = tr("Plug the player in, switched on, as you normally would. If it asks how to connect, choose Charge & Transfer (not charge only): rockslop can't see it otherwise. rockslop watches USB for a device that wasn't there before, and only looks: nothing is written to it.");
            for l in ui::wrap(&self.g, Face::Mono, how, 13.0, tw).iter().take(5) {
                text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, ap), Align::Left);
                y += 18.0;
            }
            y += 6.0;
            let skip = tr("Know how to put it in download mode? Plug it in that way instead: triage reads the most there, and skips the steps to get there.");
            for l in ui::wrap(&self.g, Face::Mono, skip, 13.0, tw).iter().take(3) {
                text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::AMBER, ap), Align::Left);
                y += 18.0;
            }
            y += 8.0;
        }
        // the radar, and what's on it
        let waited = st > NOTHING_AFTER;
        let (title, col) = match class {
            _ if coach.is_some() && there => (tr("DOWNLOAD MODE: YES"), pal::ACID),
            _ if coach.is_some() => (tr("DOWNLOAD MODE: NOT YET"), pal::AMBER),
            Some(c) => class_title(c),
            None if waited => (tr("NOTHING NEW"), pal::AMBER),
            None => (tr("SCANNING"), pal::scale(pal::CYAN, 0.8)),
        };
        let col = match &h.triage {
            Triage::Failed(_) => pal::RED,
            _ => col,
        };
        radar(vec2(x + 46.0, y + 50.0), 38.0, col, found.is_some(), ap, t);
        let tx = x + 104.0;
        text::glitch_title(&self.g, title, vec2(tx, y + 32.0), 18.0, pal::alpha(pal::mix(col, pal::WHITE, 0.3), ap), Align::Left, 0.04, t, 3.0, tw - 104.0);
        let sub = match (&found, class) {
            _ if coach.is_some() => match found {
                Some(_) if there => tr("let go of the key: triage starts"),
                Some(_) if h.tries > 0 => tr("it started normally again: try the next key"),
                Some(_) => tr("the player is running its own firmware"),
                None => tr("unplugged: waiting for it to come back"),
            }
            .to_string(),
            (Some((p, _)), Some(c)) => {
                let what = match c {
                    Class::Known { rom, .. } => format!("{}  \u{b7}  {}", c.chip().unwrap_or(""), if rom { tr("DOWNLOAD MODE") } else { tr("STOCK FIRMWARE") }),
                    _ => p.names(" \u{b7} "),
                };
                format!("{}  {}", p.id(), what)
            }
            _ if waited => tr("Is it switched on, and set to Charge & Transfer if it asked? Some players only show up while a key is held as the cable goes in: try again holding M, or the centre key.").to_string(),
            _ => tr("waiting for a new USB device").to_string(),
        };
        for (k, l) in ui::wrap(&self.g, Face::Mono, &sub, 12.0, tw - 104.0).iter().take(4).enumerate() {
            text::draw(&self.g, Face::Mono, l, vec2(tx, y + 52.0 + k as f32 * 15.0), 12.0, pal::alpha(pal::scale(pal::ICE, 0.75), ap), Align::Left);
        }
        y += 124.0;
        let fb = Rect::new(x, panel.y + panel.h - 82.0, tw, 58.0);
        let ba = window(st, 0.5, 0.4);
        let mut act = None;
        let mut key_act = None;
        match (&h.triage, class) {
            // the walk to download mode: the steps, and a way on without it
            (Triage::Idle, _) if coach.is_some() => {
                if !there {
                    let f = coach.unwrap();
                    // (how it gets out again, before it goes there)
                    let way_out = if f == Family::Lark { format!("{} {}", tr(triage::ACTIONS_FIRST), tr(triage::WAY_OUT[3])) } else { String::new() };
                    let steps = [
                        way_out.as_str(),
                        tr("Triage reads the most in download mode. To get there:"),
                        tr("1. Unplug the player and switch it off."),
                        tr("2. Hold one key and plug the cable back in. Keep holding about 3 seconds, then let go."),
                        tr("3. In download mode the screen stays dark, and rockslop shows it here. If the screen lights up, unplug it and try the next key."),
                        download_keys(f),
                    ];
                    for (k, s) in steps.iter().enumerate() {
                        if s.is_empty() {
                            continue;
                        }
                        let c = if k == steps.len() - 1 { pal::ACID } else if k == 0 { pal::AMBER } else { pal::ICE };
                        for l in ui::wrap(&self.g, Face::Mono, s, 13.0, tw) {
                            if y > fb.y - 12.0 {
                                break;
                            }
                            text::draw(&self.g, Face::Mono, &l, vec2(x, y), 13.0, pal::alpha(c, ap), Align::Left);
                            y += 18.0;
                        }
                        y += 6.0;
                    }
                    // in its own firmware still: triage what USB tells
                    if found.is_some() {
                        let label = tr("TRIAGE IT AS IT IS");
                        let bw = ui::button_width(&self.g, label, 40.0).clamp(200.0, tw);
                        if ui::button(&mut self.ui, &self.g, Rect::new(fb.x, fb.y + 9.0, bw, fb.h - 18.0), label, Tone::Secondary, ba, true) {
                            act = Some(None);
                        }
                    }
                }
            }
            (Triage::Idle, Some(c)) => {
                let family = c.family().map(|f| f.kind().name());
                let says = match c {
                    Class::Known { rom, family: f } => {
                        let mut s = tf("This player uses the same chip as the {0}. We don't support it yet, but we can learn it.", &[&family.unwrap_or("")]);
                        if !rom {
                            s += "\n";
                            s += &tf("In download mode, triage reads its flash too: the {0}'s steps may work on it.", &[&family.unwrap_or("")]);
                        } else if f == Family::Sl6801 {
                            s += "\n";
                            s += tr("Triage then tests its keys: keep your hands off the player until rockslop asks you to press them.");
                        }
                        s
                    }
                    Class::Actions => tr("This player has an Actions chip, but not the TS17's. We don't support it yet, but we can learn it.").into(),
                    Class::Rockbox(b) => tf("This player runs rockslop's Rockbox already: it's a {0}.", &[&b.name()]),
                    Class::Unknown => tr("rockslop doesn't recognise this USB device. Report it, with photos of the player, and we'll have a look.").into(),
                };
                let lines: Vec<String> = says.split('\n').flat_map(|p| ui::wrap(&self.g, Face::Mono, p, 13.0, tw)).collect();
                for l in lines.iter().take(7) {
                    text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, ap), Align::Left);
                    y += 18.0;
                }
                let (label, what) = match c {
                    Class::Rockbox(b) => (tr("CONTINUE"), Some(b)),
                    Class::Unknown => (tr("REPORT IT"), None),
                    _ => (tr("TRIAGE IT"), None),
                };
                if what.is_none() {
                    let note = tr("Triage reads what it can, writes nothing, and saves a file to attach to a bug report.");
                    let ls = ui::wrap(&self.g, Face::Mono, note, 11.0, tw);
                    for (k, l) in ls.iter().take(3).enumerate() {
                        text::draw(&self.g, Face::Mono, l, vec2(x, fb.y - 14.0 - (ls.len().min(3) - 1 - k) as f32 * 14.0), 11.0, pal::alpha(pal::scale(pal::ACID, 0.8), ap), Align::Left);
                    }
                }
                if ui::button(&mut self.ui, &self.g, fb, label, Tone::Primary, ba, true) {
                    act = Some(what);
                }
            }
            (Triage::Idle, None) => {}
            (Triage::Running, _) => {
                let phases = [Phase::Connect, Phase::Probe, Phase::Backup, Phase::Done];
                ui::phase_bar(&self.g, Rect::new(x, y, tw, 40.0), &phases, self.job.phase, self.job.progress, false, ap, t);
                y += 58.0;
                // the key capture: the user's part, big
                if let Some(k) = self.job.keys {
                    let secs = |s: u32| s.to_string();
                    let (title, sub, col) = match k {
                        KeyStep::Front => (tr("KEY TEST").to_string(), tr("Do the keys on the front click when you press them? Touch keys only need a finger on them, and don't move.").to_string(), pal::AMBER),
                        KeyStep::Wait => (tr("KEY TEST").to_string(), tr("Hands off the player. Press START, then press each key rockslop names, once, and let go.").to_string(), pal::AMBER),
                        KeyStep::Rest(s) => (tr("HANDS OFF THE KEYS").to_string(), tf("rockslop reads the keys at rest first · {0} s", &[&secs(s)]), pal::AMBER),
                        // the centre and power keys: a long hold resets some players
                        KeyStep::Ask(i, s) if KEY_ASK[i] == "CENTRE" || KEY_ASK[i] == "POWER" => {
                            (tf("PRESS {0}", &[&tr(KEY_ASK[i])]), tf("on the player: tap it once, don't hold it. rockslop goes on when it sees it · {0} s", &[&secs(s)]), pal::ACID)
                        }
                        KeyStep::Ask(i, s) => (tf("PRESS {0}", &[&tr(KEY_ASK[i])]), tf("on the player, once, then let go: rockslop goes on when it sees it · {0} s", &[&secs(s)]), pal::ACID),
                        KeyStep::Touch(i, s) => (tf("TOUCH {0}", &[&tr(KEY_TOUCH[i])]), tf("on the player, once, then let go: rockslop goes on when it sees it · {0} s", &[&secs(s)]), pal::ACID),
                        KeyStep::Other(_, s) => (
                            tr("ANOTHER KEY NOT LISTED").to_string(),
                            tf("press a key rockslop hasn't named, once, then let go, and note which it was: the issue asks for them in order · {0} s", &[&secs(s)]),
                            pal::ACID,
                        ),
                    };
                    // a long title (another language's) gets smaller, not cut
                    let n = title.chars().count().max(1) as f32;
                    let fit = (tw / (text::measure(&self.g, Face::Display, &title, 22.0).x + 5.0 * (n - 1.0))).clamp(0.55, 1.0);
                    text::glitch_title(&self.g, &title, vec2(x, y + 16.0), 22.0 * fit, col, Align::Left, 0.1, t, 5.0 * fit, tw);
                    y += 40.0;
                    for l in ui::wrap(&self.g, Face::Mono, &sub, 13.0, tw).iter().take(4) {
                        text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, ap), Align::Left);
                        y += 18.0;
                    }
                    // the keys so far: seen, not on it, nothing seen, now
                    if !matches!(k, KeyStep::Front | KeyStep::Wait | KeyStep::Rest(_)) {
                        y += 8.0;
                        let mut cx = x;
                        // (the front's touch keys, once asked for, in place of
                        // the front keys)
                        self.job.touch |= matches!(k, KeyStep::Touch(..));
                        let front = if self.job.touch { &KEY_TOUCH[..] } else { &KEY_ASK[..KEYS_FRONT] };
                        let names: Vec<&str> = front.iter().chain(&KEY_ASK[KEYS_FRONT..]).copied().collect();
                        let now = match k {
                            KeyStep::Touch(i, _) => Some(i),
                            KeyStep::Ask(i, _) => Some(i + names.len() - KEY_ASK.len()),
                            _ => None,
                        };
                        let mut chips: Vec<(String, Color)> = names
                            .iter()
                            .enumerate()
                            .map(|(i, name)| {
                                let c = match self.job.keys_got.get(i) {
                                    Some(KeyGot::Seen) => pal::ACID,
                                    Some(KeyGot::NothingSeen) => pal::AMBER,
                                    Some(KeyGot::NotOnPlayer | KeyGot::Touch) => pal::scale(pal::DIM, 0.7),
                                    None if now == Some(i) => pal::WHITE,
                                    None => pal::DIM,
                                };
                                (tr(name).to_string(), c)
                            })
                            .collect();
                        let others = self.job.keys_got.len().saturating_sub(names.len());
                        if others > 0 {
                            chips.push((tf("+{0} OTHER", &[&others.to_string()]), pal::ACID));
                        }
                        for (label, c) in chips {
                            let w = text::measure(&self.g, Face::Mono, &label, 12.0).x;
                            if cx + w > x + tw {
                                cx = x;
                                y += 17.0;
                            }
                            text::draw(&self.g, Face::Mono, &label, vec2(cx, y), 12.0, pal::alpha(c, ap), Align::Left);
                            cx += w + 14.0;
                        }
                    }
                    // the user's answers
                    let buttons: Vec<(&str, KeyInput, Tone)> = match k {
                        KeyStep::Front => vec![(tr("NO, THEY'RE TOUCH KEYS"), KeyInput::Touch, Tone::Secondary), (tr("YES, THEY CLICK"), KeyInput::Click, Tone::Secondary)],
                        KeyStep::Wait => vec![(tr("START"), KeyInput::Start, Tone::Primary)],
                        KeyStep::Rest(_) => vec![],
                        KeyStep::Ask(..) | KeyStep::Touch(..) => vec![(tr("NOT ON THIS PLAYER"), KeyInput::NotOnPlayer, Tone::Secondary), (tr("I PRESSED IT, NOTHING HAPPENED"), KeyInput::NothingSeen, Tone::Secondary)],
                        KeyStep::Other(..) => vec![(tr("I PRESSED IT, NOTHING HAPPENED"), KeyInput::NothingSeen, Tone::Secondary), (tr("NO MORE KEYS"), KeyInput::NoMore, Tone::Primary)],
                    };
                    // one under the other, the last in the footer's row
                    let bh = fb.h - 18.0;
                    let n = buttons.len();
                    for (j, (label, input, tone)) in buttons.into_iter().enumerate() {
                        let by = fb.y + 9.0 - (n - 1 - j) as f32 * (bh + 10.0);
                        let bw = ui::button_width(&self.g, label, 40.0).clamp(220.0, tw);
                        if ui::button(&mut self.ui, &self.g, Rect::new(fb.x, by, bw, bh), label, tone, ba, true) {
                            key_act = Some(input);
                        }
                    }
                } else {
                    for l in self.link.lines.iter().take(5) {
                        text::draw(&self.g, Face::Mono, &l.key, vec2(x, y), 12.0, pal::alpha(pal::DIM, ap), Align::Left);
                        text::draw_fit(&self.g, Face::Mono, &l.val, vec2(x + 84.0, y), 12.0, pal::alpha(pal::ICE, ap), Align::Left, tw - 84.0);
                        y += 16.0;
                    }
                    if !self.job.sectors.is_empty() {
                        let mr = Rect::new(x, y + 8.0, tw, (fb.y + fb.h - y - 8.0).max(30.0));
                        ui::sector_map(mr, &self.job.sectors, &self.job.heat, ap, t);
                    }
                }
            }
            (Triage::Done(r), _) => {
                text::glitch_title(&self.g, tr("TRIAGE SAVED"), vec2(x, y + 14.0), 20.0, pal::ACID, Align::Left, 0.08, t, 4.0, tw);
                y += 40.0;
                let file = r.path.display().to_string();
                for l in ui::wrap(&self.g, Face::Mono, &file, 11.0, tw).iter().take(3) {
                    text::draw(&self.g, Face::Mono, l, vec2(x, y), 11.0, pal::alpha(pal::ACID, ap), Align::Left);
                    y += 15.0;
                }
                let label = if t - self.copied < 2.0 { tr("PATH COPIED") } else { tr("COPY PATH") };
                let cw = ui::button_width(&self.g, label, 34.0).clamp(150.0, tw);
                if ui::button(&mut self.ui, &self.g, Rect::new(x, y + 2.0, cw, 34.0), label, Tone::Secondary, ba, true) {
                    miniquad::window::clipboard_set(&file);
                    self.copied = t;
                }
                // a chip rockslop installs on: its family's flow, where the
                // warning and the second question still come
                let family = self.hunt_family().and_then(|k| Board::ALL.into_iter().find(|b| b.kind() == k));
                if let Some(b) = family {
                    let aw = ui::button_width(&self.g, tr("FLASH ANYWAY"), 34.0).min(tw - cw - 14.0);
                    if ui::button(&mut self.ui, &self.g, Rect::new(x + tw - aw, y + 2.0, aw, 34.0), tr("FLASH ANYWAY"), Tone::Secondary, ba, true) {
                        act = Some(Some(b));
                    }
                }
                y += 56.0;
                let what = match &r.known {
                    Some(m) => tf(
                        "rockslop knows this player: it's a {0}, and the list shows whether Rockbox is ready for it. Something not working? REPORT A BUG starts a bug report: attach this file to it.",
                        &[m],
                    ),
                    None if self.opts.demo => tr("Attach this file to a new issue, with photos of the front, the back and every edge: OPEN THE ISSUE starts one.").into(),
                    None => tr("Attach this file to the new issue, with photos of the front, the back and every edge. rockslop opened the issue in your browser.").into(),
                };
                for l in ui::wrap(&self.g, Face::Mono, &what, 13.0, tw).iter().take(5) {
                    text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, ap), Align::Left);
                    y += 18.0;
                }
                let bottom = fb.y - 10.0;
                // it's still in download mode: the way out
                y = self.way_out(class, x, y + 6.0, tw, bottom, ap);
                // its flash is the player's own: the owner may rather not
                // post it
                if r.firmware {
                    y += 8.0;
                    let private = tf(
                        "The file holds a copy of your player's firmware and its settings, including its Bluetooth address. Rather not post that publicly? Email it to {0} instead, with the issue's number in the subject.",
                        &[&triage::KIT_EMAIL],
                    );
                    for l in ui::wrap(&self.g, Face::Mono, &private, 11.5, tw).iter().take(5) {
                        if y > bottom {
                            break;
                        }
                        text::draw(&self.g, Face::Mono, l, vec2(x, y), 11.5, pal::alpha(pal::scale(pal::ICE, 0.75), ap), Align::Left);
                        y += 15.0;
                    }
                }
                let open = if r.known.is_some() { tr("REPORT A BUG") } else { tr("OPEN THE ISSUE") };
                if ui::button(&mut self.ui, &self.g, fb, &format!("{open} \u{2197}"), Tone::Primary, ba, true) {
                    credits::open_url(&r.url());
                }
            }
            (Triage::Failed(e), _) => {
                text::glitch_title(&self.g, tr("TRIAGE FAILED"), vec2(x, y + 14.0), 20.0, pal::RED, Align::Left, 0.15, t, 4.0, tw);
                y += 40.0;
                for l in ui::wrap(&self.g, Face::Mono, e, 12.0, tw).iter().take(6) {
                    text::draw(&self.g, Face::Mono, l, vec2(x, y), 12.0, pal::alpha(pal::scale(pal::RED, 0.9), ap), Align::Left);
                    y += 16.0;
                }
                self.way_out(class, x, y + 8.0, tw, fb.y - 10.0, ap);
                let e = e.clone();
                let bw = (tw - 14.0) / 2.0;
                self.copy_button(Rect::new(fb.x, fb.y + 9.0, bw, fb.h - 18.0), &e, ba);
                if ui::button(&mut self.ui, &self.g, Rect::new(fb.x + bw + 14.0, fb.y, bw, fb.h), tr("RETRY"), Tone::Primary, ba, true) {
                    act = Some(None);
                }
            }
        }
        if let Some(k) = key_act {
            self.hub.key_input(k);
        }
        match act {
            Some(Some(b)) => self.install(b),
            Some(None) => self.start_triage(),
            None => {}
        }
        if ui::button(&mut self.ui, &self.g, Rect::new(36.0, sz.y - 100.0, 130.0, 38.0), tr("BACK"), Tone::Secondary, window(st, 0.4, 0.4), !self.hub.busy) {
            self.go(Screen::Select);
        }
    }
}

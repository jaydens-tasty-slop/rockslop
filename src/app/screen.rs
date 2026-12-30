//! "Does its screen look like this?", on the complete screen after the
//! first start of a YP3-family model somebody picked: a picture of each
//! case, and on a wrong one the list of models with the likeliest first.

use super::*;
use rockslop::device::screen::{self, Shows};

/// Where the question is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScreenAsk {
    Off,
    /// asked, about the model just written
    Asked(Board),
    /// every model tried, and none of them right
    Stuck,
    /// its screen is right, on a stock version rockslop doesn't list: do
    /// all its keys work?
    Keys,
    /// a model is right, on a stock version rockslop doesn't list: would
    /// the user report it?
    Report,
}

impl App {
    /// A job wrote a model somebody picked: its screen is asked about.
    pub(super) fn ask_screen(&mut self, o: &rockslop::device::Outcome) {
        self.other = o.other;
        self.known = o.known.clone();
        if let (Some(new), Some(f)) = (&o.new, o.model) {
            let rockbox = self.pkg.as_ref().map(|p| p.version.clone()).unwrap_or_default();
            self.news = Some(newstock::Report { new: new.clone(), picked: f.board, screens: Vec::new(), keys: Vec::new(), keys_work: None, rockbox });
        }
        if let Some(n) = &mut self.news {
            n.keys.extend(o.keys.iter().cloned());
        }
        if let Some(b) = o.model.map(|f| f.board).filter(|b| o.fresh && screen::asks(*b)) {
            self.screen_ask = ScreenAsk::Asked(b);
        }
    }

    /// The question is on (over the complete screen).
    pub(super) fn screen_open(&self) -> bool {
        self.screen_ask != ScreenAsk::Off
    }

    /// The answer.
    pub(super) fn shows(&mut self, s: Shows) {
        let ScreenAsk::Asked(b) = self.screen_ask else { return };
        rockslop::log::line("SCREEN", &format!("set to {}: {s:?}", b.id()));
        self.screen_ask = ScreenAsk::Off;
        if let Some(n) = &mut self.news {
            n.screens.push((b, s));
        }
        if s == Shows::Right {
            self.tried.clear();
            if self.news.as_ref().is_some_and(|n| !newstock::asked(n.new.unit)) {
                self.screen_ask = ScreenAsk::Keys;
            }
            return;
        }
        self.tried.push(b);
        self.next_models = screen::next(&self.tried, s, &self.known).into_iter().filter(|b| self.flag_models().contains(b)).collect();
        if self.next_models.is_empty() {
            self.screen_ask = ScreenAsk::Stuck;
        } else {
            self.repick_open = true;
        }
    }

    /// Whether all its keys work; then the report, whichever it is.
    pub(super) fn keys_work(&mut self, all: bool) {
        rockslop::log::line("KEYS", if all { "all work in Rockbox" } else { "not all work in Rockbox" });
        if let Some(n) = &mut self.news {
            n.keys_work = Some(all);
        }
        self.screen_ask = ScreenAsk::Report;
    }

    fn keys_panel(&mut self, r: Rect, a: f32) {
        ui::header(&self.g, vec2(r.x + 22.0, r.y + 26.0), r.w - 44.0, tr("DO ALL ITS KEYS WORK?"), pal::AMBER, a, self.time);
        let (x, w) = (r.x + 22.0, r.w - 44.0);
        let mut y = r.y + 54.0;
        let say = tr("Try every key in Rockbox's menus: up, down, left, right, the centre key, volume, and any touch keys on the front.");
        for l in ui::wrap(&self.g, Face::Mono, say, 13.0, w).iter().take(6) {
            text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, a), Align::Left);
            y += 18.0;
        }
        y += 8.0;
        for (k, label) in [tr("YES, ALL OF THEM"), tr("NO, NOT ALL"), tr("NOT NOW")].into_iter().enumerate() {
            if ui::button(&mut self.ui, &self.g, Rect::new(x, y, w, 40.0), label, Tone::Secondary, a, true) {
                match k {
                    2 => self.screen_ask = ScreenAsk::Off,
                    _ => self.keys_work(k == 0),
                }
            }
            y += 50.0;
        }
    }

    /// "This version is new to us. Tell us it works?": the whole text of the
    /// report, and only then the browser.
    fn report_panel(&mut self, r: Rect, a: f32) {
        let Some(n) = self.news.clone() else {
            self.screen_ask = ScreenAsk::Off;
            return;
        };
        ui::header(&self.g, vec2(r.x + 22.0, r.y + 26.0), r.w - 44.0, tr("THIS VERSION IS NEW TO US"), pal::AMBER, a, self.time);
        let (x, w) = (r.x + 22.0, r.w - 44.0);
        let mut y = r.y + 54.0;
        let say = if n.title().starts_with("Works") { tr("Tell us it works? This is all that is sent, on GitHub, where everyone can read it. You need an account there, and can change the text before you send it.") } else { tr("Tell us what works and what doesn't? This is all that is sent, on GitHub, where everyone can read it. You need an account there, and can change the text before you send it.") };
        for l in ui::wrap(&self.g, Face::Mono, say, 13.0, w).iter().take(5) {
            text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, a), Align::Left);
            y += 18.0;
        }
        y += 6.0;
        let bottom = r.y + r.h - 64.0;
        for l in std::iter::once(n.title().as_str()).chain(n.text().lines()) {
            for l in ui::wrap(&self.g, Face::Mono, l, 11.0, w - 12.0) {
                if y < bottom {
                    text::draw(&self.g, Face::Mono, &l, vec2(x + 12.0, y), 11.0, pal::alpha(pal::scale(pal::CYAN, 0.85), a), Align::Left);
                }
                y += 15.0;
            }
        }
        let bw = (w - 2.0 * 12.0) / 3.0;
        let copied = if self.time - self.copied < 2.0 { tr("REPORT COPIED") } else { tr("COPY REPORT") };
        let labels = [(tr("OPEN THE FORM"), Tone::Primary), (copied, Tone::Secondary), (tr("NOT NOW"), Tone::Secondary)];
        let mut pressed = None;
        for (k, (label, tone)) in labels.into_iter().enumerate() {
            if ui::button(&mut self.ui, &self.g, Rect::new(x + k as f32 * (bw + 12.0), r.y + r.h - 54.0, bw, 36.0), label, tone, a, true) {
                pressed = Some(k);
            }
        }
        match pressed {
            Some(1) => {
                miniquad::window::clipboard_set(&format!("{}\n\n{}", n.title(), n.text()));
                self.copied = self.time;
            }
            Some(k) => {
                if k == 0 {
                    credits::open_url(&n.url());
                }
                self.report_done();
            }
            None => {}
        }
    }

    /// Sent, or not wanted: this player's owner isn't asked again.
    pub(super) fn report_done(&mut self) {
        if let Some(n) = self.news.take() {
            newstock::set_asked(n.new.unit);
        }
        self.screen_ask = ScreenAsk::Off;
    }

    pub(super) fn screen_panel(&mut self, r: Rect, a: f32) {
        ui::fill_convex(&ui::chamfer(r, 14.0), Color::new(0.0, 0.0, 0.02, 0.97 * a));
        ui::panel(r, pal::AMBER, a);
        match self.screen_ask {
            ScreenAsk::Keys => return self.keys_panel(r, a),
            ScreenAsk::Report => return self.report_panel(r, a),
            _ => {}
        }
        let stuck = self.screen_ask == ScreenAsk::Stuck;
        let head = if stuck { tr("NO MODEL FITS") } else { tr("WHAT DOES ITS SCREEN SHOW?") };
        ui::header(&self.g, vec2(r.x + 22.0, r.y + 26.0), r.w - 44.0, head, pal::AMBER, a, self.time);
        let (x, w) = (r.x + 22.0, r.w - 44.0);
        let mut y = r.y + 54.0;
        let say = if stuck {
            tr("None of the models rockslop knows gives this player a right screen: it is another player. Triage it, so it can get its own Rockbox, and return it to stock.")
        } else {
            tr("Unplug the player and look at its main menu. Dark? Press a key. If you can't look now, switch it off until you can.")
        };
        for l in ui::wrap(&self.g, Face::Mono, say, 13.0, w).iter().take(6) {
            text::draw(&self.g, Face::Mono, l, vec2(x, y), 13.0, pal::alpha(pal::ICE, a), Align::Left);
            y += 18.0;
        }
        y += 8.0;
        if stuck {
            let mut pressed = None;
            for (k, label) in [tr("TRIAGE IT"), tr("RETURN TO STOCK"), tr("BACK")].into_iter().enumerate() {
                let tone = if k == 0 { Tone::Primary } else { Tone::Secondary };
                if ui::button(&mut self.ui, &self.g, Rect::new(x, y, w, 40.0), label, tone, a, true) {
                    pressed = Some(k);
                }
                y += 50.0;
            }
            if let Some(k) = pressed {
                self.screen_ask = ScreenAsk::Off;
                self.tried.clear();
                match k {
                    0 => self.open_triage(),
                    1 => self.done_to_stock(),
                    _ => {}
                }
            }
            return;
        }
        // four pictures, two by two (the answers need the width), each with
        // its answer under it
        let gap = 14.0;
        let cw = (w - gap) / 2.0;
        // (74 under each picture, 44 for the last button)
        let ph = ((r.y + r.h - y - 44.0) / 2.0 - 74.0).clamp(60.0, 170.0);
        let (pw, step) = (ph / 1.25, ph + 74.0);
        let top = y;
        let cases = [
            (Shows::Right, tr("WHITE TEXT"), tr("on black, one line golden")),
            (Shows::Inverted, tr("BLACK TEXT"), tr("on white, one line dark")),
            (Shows::Garbled, tr("GARBLED"), tr("noise, or slanted lines")),
            (Shows::Dark, tr("IT STAYS DARK"), tr("even after a key press")),
        ];
        let mut answer = None;
        for (k, (s, label, sub)) in cases.into_iter().enumerate() {
            let (cx, y) = (x + (k % 2) as f32 * (cw + gap), top + (k / 2) as f32 * step);
            menu(&self.g, Rect::new(cx + (cw - pw) / 2.0, y, pw, ph), s, a);
            if ui::button(&mut self.ui, &self.g, Rect::new(cx, y + ph + 8.0, cw, 34.0), label, Tone::Secondary, a, true) {
                answer = Some(s);
            }
            text::draw_fit(&self.g, Face::Mono, sub, vec2(cx + cw / 2.0, y + ph + 56.0), 11.0, pal::alpha(pal::ICE, a), Align::Center, cw);
        }
        let label = tr("NOT NOW");
        if ui::button(&mut self.ui, &self.g, Rect::new(x, top + 2.0 * step - 2.0, ui::button_width(&self.g, label, 30.0).max(120.0), 30.0), label, Tone::Secondary, a, true) {
            self.screen_ask = ScreenAsk::Off;
        }
        if let Some(s) = answer {
            self.shows(s);
        }
    }
}

/// Rockbox's main menu in its default colours, as `s` has it.
fn menu(g: &Gfx, r: Rect, s: Shows, a: f32) {
    let (paper, ink, bar, on) = match s {
        Shows::Inverted => (Color::new(0.42, 0.46, 0.48, a), Color::new(0.0, 0.0, 0.0, a), Color::new(0.02, 0.02, 0.05, a), Color::new(0.6, 0.64, 0.68, a)),
        _ => (Color::new(0.0, 0.0, 0.02, a), Color::new(0.95, 0.95, 0.95, a), Color::new(0.85, 0.68, 0.25, a), Color::new(0.1, 0.08, 0.0, a)),
    };
    draw_rectangle(r.x, r.y, r.w, r.h, paper);
    let row = r.h / 11.0;
    if s == Shows::Dark {
        // (nothing on it)
    } else if s == Shows::Garbled {
        // lines torn sideways a little more each row, in stray colours
        let n = 40;
        for k in 0..n {
            let y = r.y + r.h * k as f32 / n as f32;
            let slant = (k as f32 * 0.045 + if k % 7 < 3 { 0.0 } else { 0.5 }).fract();
            for j in 0..5 {
                let u = (slant + j as f32 * 0.21).fract();
                let len = (0.05 + 0.03 * ((k * 5 + j * 3) % 4) as f32).min(1.0 - u);
                let c = [ink, bar, Color::new(0.3, 0.8, 0.5, a), Color::new(0.8, 0.3, 0.6, a)][(k / 3 + j) % 4];
                draw_rectangle(r.x + u * r.w, y, len * r.w, r.h / n as f32 * 0.8, c);
            }
        }
    } else {
        // (as on the player: its menu, in English)
        for (k, name) in ["Rockbox", "Files", "Database", "Resume Playback", "Settings", "Recording", "FM Radio", "Playlists", "Plugins", "System"].into_iter().enumerate() {
            let y = r.y + row * (k as f32 + 0.5);
            if k == 1 {
                draw_rectangle(r.x, y, r.w, row, bar);
            }
            text::draw_fit(g, Face::Mono, name, vec2(r.x + row * 0.5, y + row * 0.76), row * 0.78, if k == 1 { on } else { ink }, Align::Left, r.w - row);
        }
    }
    draw_rectangle_lines(r.x, r.y, r.w, r.h, 1.5, pal::alpha(pal::DIM, a));
}

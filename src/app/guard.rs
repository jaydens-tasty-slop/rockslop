//! Everything the app sends that writes to a player or a card goes through
//! `App::write`, with the user's word for it: what they were asked about
//! when they pressed the button. If what would be sent isn't that any more,
//! nothing is sent, and they are asked again.

use super::*;
use backup::Own;

/// What a job writes, and to what.
#[derive(Clone, Debug, PartialEq)]
struct What(String);

/// The user's word for one job. Good once, and for that job alone, on a
/// player that can be the one it was given for.
#[derive(Debug, PartialEq)]
pub(super) struct Sure {
    what: What,
    /// the models the player named itself then (none: it didn't say)
    models: Vec<Board>,
}

impl App {
    /// What `cmd` would write as things are: the action, the demo's player
    /// or a real one, the model it goes by, the package (and which load of
    /// it) or the image, and FLASH ANYWAY. Not the player's language: that
    /// is no other job.
    fn what(&self, cmd: &Cmd) -> What {
        let model = self.model();
        let load = self.pkg.as_ref().map(|p| p.t);
        let job = match cmd {
            Cmd::Flash { kind, package, any_board, model, pick, .. } => format!("{:?}", ("flash", kind, model, pick, package, load, any_board)),
            Cmd::Sync { kind, package } => format!("{:?}", ("card", kind, model, package, load)),
            Cmd::SyncTo { kind, package, mount } => format!("{:?}", ("card in a reader", kind, model, package, load, mount)),
            // (a flag's or an image's player: `Sure::models`)
            c => format!("{c:?}"),
        };
        What(format!("demo {}: {job}", self.opts.demo))
    }

    /// The models the player linked last named itself: not the one picked
    /// here, nor a guess.
    pub(super) fn named(&self) -> &[Board] {
        self.board.as_ref().filter(|i| i.kind == self.kind()).map_or(&[], Ident::told)
    }

    /// The user's word for `cmd`: only where the button for it was just
    /// pressed.
    pub(super) fn word(&self, cmd: &Cmd) -> Sure {
        Sure { what: self.what(cmd), models: self.named().to_vec() }
    }

    /// Whether `sure` is for `cmd`, as things are now. The player's models
    /// may be fewer or more than they were (the table, then the whole
    /// flash), not all others.
    pub(super) fn is_for(&self, sure: &Sure, cmd: &Cmd) -> bool {
        let (then, now) = (&sure.models, self.named());
        sure.what == self.what(cmd) && (then.is_empty() || now.is_empty() || then.iter().any(|b| now.contains(b)))
    }

    /// Send a job that writes, if it is the one `sure` was given for.
    pub(super) fn write(&mut self, cmd: Cmd, sure: Sure) {
        if !self.is_for(&sure, &cmd) {
            rockslop::log::line("GUARD", &format!("not sent: {:?} on {:?}; agreed to: {:?} on {:?}", self.what(&cmd), self.named(), sure.what, sure.models));
            return self.ask_again(Some(&cmd));
        }
        self.reset_job(matches!(cmd, Cmd::Restore { .. }));
        self.screen_ask = super::screen::ScreenAsk::Off;
        self.other = None;
        if !matches!(cmd, Cmd::Flag(_)) {
            self.tried.clear();
            self.news = None;
            self.next_models.clear();
        }
        match &cmd {
            Cmd::Restore { image, unsummed, .. } => (self.job.image, self.job.unsummed) = (Some(image.clone()), *unsummed),
            Cmd::Flag(FlagAction::Set(b, _)) => self.job.flag_only = Some(*b),
            Cmd::SyncTo { .. } => self.job.reader = true,
            _ => {}
        }
        self.hub.send(cmd);
        self.go(Screen::Execute);
    }

    /// `cmd` isn't what was agreed to: say so, on the screen that asks for
    /// it (the stock panel; the list of models; the package).
    pub(super) fn ask_again(&mut self, cmd: Option<&Cmd>) {
        self.forget();
        self.waiver_for = None;
        self.unknown = None;
        self.to_stock = matches!(cmd, Some(Cmd::Restore { .. }));
        if matches!(cmd, Some(Cmd::Flag(_))) {
            self.go(if self.job.error.is_some() { Screen::Fail } else { Screen::Complete });
            self.repick_open = true;
        } else if self.screen == Screen::Link {
            self.go(Screen::Payload);
        }
        self.changed = Some(self.time);
        self.clippy.anew(Tip::Changed);
        self.say(Lvl::Warn, changed());
        self.audio.sfx(Sfx::Error);
        self.kick = 0.8;
        self.flash = 0.4;
        self.flash_col = pal::AMBER;
    }

    /// No job waits for the player any more.
    pub(super) fn forget(&mut self) {
        self.to_stock = false;
        self.stock_word = None;
        self.linked = None;
    }

    /// `cmd`, agreed to now, as soon as the player is linked.
    pub(super) fn once_linked(&mut self, cmd: Cmd) {
        let sure = self.word(&cmd);
        self.linked = Some((cmd, sure));
        self.go(Screen::Link);
    }

    // ------------------------------------------------ the jobs, as things are

    pub(super) fn flash_cmd(&self, any_board: bool) -> Option<Cmd> {
        let package = self.pkg.as_ref()?.path.clone();
        let model = self.model();
        let pick = model.filter(|b| b.kind() == Kind::Yp3).map(|b| (b, flag::How::Gui));
        let ask = (self.kind() == Kind::Yp3).then_some(flag::How::Gui);
        let lang = langslot::ask(self.player_lang(), self.lang_pick.is_some(), self.lang_had.as_deref());
        Some(Cmd::Flash { kind: self.kind(), package, any_board, model, pick, ask, lang })
    }

    /// Only the card, after a flash whose card step failed: the firmware
    /// is in already, and Rockbox is running, so no Down+RESET.
    pub(super) fn sync_cmd(&self) -> Option<Cmd> {
        Some(Cmd::Sync { kind: self.kind(), package: self.pkg.as_ref()?.path.clone() })
    }

    pub(super) fn sync_to_cmd(&self, card: &Offer) -> Option<Cmd> {
        Some(Cmd::SyncTo { kind: self.kind(), package: self.pkg.as_ref()?.path.clone(), mount: card.mount.clone() })
    }

    pub(super) fn restore_cmd(&self, image: PathBuf) -> Cmd {
        self.restore_as(image, false)
    }

    /// `unsummed`: the user was told it has no checksum, and agreed.
    pub(super) fn restore_as(&self, image: PathBuf, unsummed: bool) -> Cmd {
        Cmd::Restore { kind: self.kind(), image, force: false, unsummed }
    }

    /// Only the model flag, to `b`: the player in download mode already.
    pub(super) fn flag_cmd(&self, b: Board) -> Cmd {
        Cmd::Flag(FlagAction::Set(b, flag::How::Gui))
    }

    // ------------------------------------------------ the way back to stock

    /// RETURN TO STOCK was pressed: for the image at hand; with none yet,
    /// for the one that is found or given.
    pub(super) fn want_stock(&mut self) {
        self.to_stock = true;
        // (what was wrong with a file given before)
        self.stock_note = None;
        let image = self.stock.as_ref().map(|b| b.path.clone()).unwrap_or_default();
        self.stock_word = Some(self.word(&self.restore_cmd(image)));
    }

    /// The user gives a file for RETURN TO STOCK: their word is for that.
    pub(super) fn give_stock(&mut self) {
        self.stock_word = Some(self.word(&self.restore_cmd(PathBuf::new())));
    }

    /// An image for RETURN TO STOCK was found: a word that had none yet is
    /// for this one, on the player it was given for.
    pub(super) fn found_stock(&mut self, b: Backup) {
        let (any, this) = (self.what(&self.restore_cmd(PathBuf::new())), self.what(&self.restore_cmd(b.path.clone())));
        if let Some(w) = self.stock_word.as_mut().filter(|w| w.what == any) {
            w.what = this;
        }
        self.stock = Some(b);
        self.stock_picked = true;
        self.stocks.clear();
    }

    /// The stock image here for this player: the one that can be its own, by
    /// what it said of itself; or the list of them, for the user to pick
    /// from, if they differ and nothing says which is its own. One that
    /// can't be read only where there is no other: the restore says what's
    /// wrong with it.
    pub(super) fn look_for_stock(&mut self) {
        let own = backup::own(self.kind(), self.named(), self.unit.as_ref());
        self.stock_picked = false;
        self.stocks_at = 0;
        self.unsummed = match own {
            Own::None => backup::unsummed(self.kind(), self.named(), self.unit.as_ref()).map(|b| b.path),
            _ => None,
        };
        self.no_stock = match own {
            Own::None => self.why_no_stock(),
            _ => String::new(),
        };
        (self.stock, self.stocks) = match own {
            Own::One(b) => (Some(b), Vec::new()),
            Own::Several(v) => (None, v),
            Own::None if self.unsummed.is_some() => (None, Vec::new()),
            Own::None => (backup::unread(self.kind()), Vec::new()),
        };
    }

    /// The image on the panel that only FLASH ANYWAY writes: one the user
    /// gave, or a backup here with no checksum where there is no other.
    pub(super) fn unsure(&self) -> Option<Unsure> {
        let here = || self.unsummed.clone().filter(|_| self.stock.is_none() && self.stocks.is_empty() && self.stock_rx.is_none());
        self.unknown.clone().or_else(|| here().map(|path| Unsure { path, doubt: Doubt::Unlisted, no_sum: true }))
    }

    /// Why no backup here is offered: there is none, or it has no checksum,
    /// or it isn't whole stock, or it is another model's.
    fn why_no_stock(&self) -> String {
        if let Some(p) = &self.unsummed {
            return i18n::msg(&backup::no_sum(p));
        }
        // (one of another model's, with no checksum either, is no such file)
        let summed = |b: &&Backup| !backup::load_sure(b.kind, &b.path).is_ok_and(|(i, sure)| !sure && backup::is_stock_now(b.kind, &i, b.fingerprint));
        let named = |b: &Backup| b.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        match backup::left_out(self.kind()).iter().find(summed) {
            Some(b) => tf("not whole stock firmware, so not used: {0}", &[&named(b)]),
            None if backup::list(self.kind()).iter().any(|b| b.stock) => tr("no stock backup on this computer is this player's").to_string(),
            None => tr("no stock backup on this computer").to_string(),
        }
    }

    /// The image agreed to isn't the player's, but these of the job's are:
    /// they are on the panel, to pick one and press the button again.
    pub(super) fn offer_stocks(&mut self) {
        let fit = std::mem::take(&mut self.job.fit);
        self.forget();
        self.unknown = None;
        self.to_stock = true;
        self.go(Screen::Payload);
        (self.stock, self.stocks, self.stocks_at, self.stock_picked) = (None, fit, 0, false);
        self.stock_note = Some((Lvl::Warn, tr("That image isn't this player's, so rockslop wrote nothing. These here can be its own.").to_string()));
        self.audio.sfx(Sfx::Error);
        self.kick = 0.8;
    }

    /// The player said what it is: the image here gives way to its own,
    /// but for one the user picked that can be its own. No word given for
    /// the one is for the other.
    pub(super) fn fit_stock(&mut self) {
        let can = |b: &Backup| {
            let img = backup::load_sure(b.kind, &b.path);
            img.is_ok_and(|(i, sure)| sure && backup::can_be_own(b.kind, &i, self.named(), self.unit.as_ref()))
        };
        if !(self.stock_picked && self.stock.as_ref().is_some_and(can)) {
            self.look_for_stock();
        }
    }

    /// One of `stocks`, clicked: it is on the panel, and its RETURN TO
    /// STOCK button is the word for it.
    pub(super) fn pick_stock(&mut self, b: Backup) {
        self.stock_word = None;
        self.stock_note = None;
        self.stock = Some(b);
        self.stock_picked = true;
        self.stocks.clear();
    }

    // ------------------------------------------------ another model

    /// The models to pick from for the flag alone: those the package
    /// installed is for, but none whose flag this player can't take.
    pub(super) fn flag_models(&self) -> Vec<Board> {
        let all: Vec<String> = Board::of(Kind::Yp3).map(|b| b.id().to_string()).collect();
        let of = |ids: &[String]| -> Vec<Board> {
            let v = rockslop::device::model_choices(&[], ids);
            v.into_iter().filter(|b| flag::foreign(self.named(), *b).is_none()).collect()
        };
        let own = self.pkg.as_ref().map(|p| of(&p.boards)).unwrap_or_default();
        if own.is_empty() { of(&all) } else { own }
    }
}

/// Why nothing was sent, for the log and Clippy.
pub(super) fn changed() -> &'static str {
    tr("Something changed since you said yes, so rockslop wrote nothing. Check the screen, then press the button again.")
}

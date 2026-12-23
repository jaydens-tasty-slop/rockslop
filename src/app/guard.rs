//! Everything the app sends that writes to a player or a card goes through
//! `App::write`, with the user's word for it: what they were asked about
//! when they pressed the button. If what would be sent isn't that any more,
//! nothing is sent, and they are asked again.

use super::*;

/// What a job writes, and to what.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct What(String);

/// The user's word for one job. Good once, and for that job alone.
#[derive(Debug, PartialEq)]
pub(super) struct Sure(What);

impl App {
    /// What `cmd` would write as things are: the action, the player (the
    /// demo's, or a real one), its model, the package (and which load of it)
    /// or the image, and FLASH ANYWAY. Not the player's language: that is no
    /// other job.
    fn what(&self, cmd: &Cmd) -> What {
        let model = self.model();
        let load = self.pkg.as_ref().map(|p| p.t);
        let job = match cmd {
            Cmd::Flash { kind, package, any_board, model, pick, .. } => format!("{:?}", ("flash", kind, model, pick, package, load, any_board)),
            Cmd::Sync { kind, package } => format!("{:?}", ("card", kind, model, package, load)),
            Cmd::SyncTo { kind, package, mount } => format!("{:?}", ("card in a reader", kind, model, package, load, mount)),
            c => format!("{c:?}"),
        };
        What(format!("demo {}: {job}", self.opts.demo))
    }

    /// The user's word for `cmd`: only where the button for it was just
    /// pressed.
    pub(super) fn word(&self, cmd: &Cmd) -> Sure {
        Sure(self.what(cmd))
    }

    /// Whether `sure` is for `cmd`, as things are now.
    pub(super) fn is_for(&self, sure: &Sure, cmd: &Cmd) -> bool {
        sure.0 == self.what(cmd)
    }

    /// Send a job that writes, if it is the one `sure` was given for.
    pub(super) fn write(&mut self, cmd: Cmd, sure: Sure) {
        if !self.is_for(&sure, &cmd) {
            rockslop::log::line("GUARD", &format!("not sent: {:?}; agreed to: {:?}", self.what(&cmd), sure.0));
            return self.ask_again();
        }
        self.reset_job(matches!(cmd, Cmd::Restore { .. }));
        match &cmd {
            Cmd::Restore { image, .. } => self.job.image = Some(image.clone()),
            Cmd::Flag(FlagAction::Set(b, _)) => self.job.flag_only = Some(*b),
            Cmd::SyncTo { .. } => self.job.reader = true,
            _ => {}
        }
        self.hub.send(cmd);
        self.go(Screen::Execute);
    }

    /// What was agreed to isn't what would be written: say so, on the screen
    /// that asks.
    pub(super) fn ask_again(&mut self) {
        self.forget();
        self.waiver_for = None;
        self.changed = Some(self.time);
        self.say(Lvl::Warn, changed());
        if self.screen == Screen::Link {
            self.go(Screen::Payload);
        }
        self.audio.sfx(Sfx::Error);
        self.kick = 0.8;
        self.flash = 0.4;
        self.flash_col = pal::AMBER;
    }

    /// No job waits for the player any more.
    pub(super) fn forget(&mut self) {
        self.to_stock = false;
        self.stock_word = None;
        self.repick = None;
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
        Cmd::Restore { kind: self.kind(), image, force: false }
    }

    /// Only the model flag, to `b`: the player in download mode already.
    pub(super) fn flag_cmd(&self, b: Board) -> Cmd {
        Cmd::Flag(FlagAction::Set(b, flag::How::Gui))
    }

    // ------------------------------------------------ the way back to stock

    /// RETURN TO STOCK's job: with no image yet, any that is found (no path
    /// is empty).
    fn stock_cmd(&self) -> Cmd {
        self.restore_cmd(self.stock.as_ref().map(|b| b.path.clone()).unwrap_or_default())
    }

    /// RETURN TO STOCK was pressed.
    pub(super) fn want_stock(&mut self) {
        self.to_stock = true;
        self.stock_word = Some(self.word(&self.stock_cmd()));
    }

    /// The image for RETURN TO STOCK found, or this model's own in another's
    /// place: a word already given is for it.
    pub(super) fn restock(&mut self, b: Option<Backup>) {
        let given = self.stock_word.as_ref().is_some_and(|w| self.is_for(w, &self.stock_cmd()));
        self.stock = b;
        if given {
            self.stock_word = Some(self.word(&self.stock_cmd()));
        }
    }
}

/// Why nothing was sent, for the log and Clippy.
pub(super) fn changed() -> &'static str {
    tr("Something changed since you said yes, so rockslop wrote nothing. Check the screen, then press the button again.")
}

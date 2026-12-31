//! Demo backend: a convincing fake player, for `--demo` and screenshots.
//! Nothing here touches USB.

use super::board;
use super::flag;
use super::*;
use crate::pkg::Package;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::sleep;
use std::time::Instant;

/// The app's clock in microseconds, for screenshots: the fake device then
/// runs on frame time instead of wall time, so a shot at t is repeatable.
pub type Clock = Arc<AtomicU64>;

/// The FIRM length the simulated YP3's partition table holds.
const SIM_FIRM: u32 = 0x192B18;

pub struct Sim {
    watch: Option<(Kind, f64)>,
    state: Option<(Kind, Mode)>,
    kicked: Option<f64>,
    speed: f32,
    rng: u64,
    clock: Option<Clock>,
    base: Instant,
    /// fail partway through writing (demo of the failure path)
    pub fail: bool,
    /// fail partway through the card, the flash done (as rockbox#23)
    pub fail_card: bool,
    /// after an install, the player doesn't come back: its Rockbox didn't
    /// start and switched it off (the demo's `--dark`)
    pub dark: bool,
    /// the player first turns up running Rockbox, is unplugged, and comes
    /// back in download mode
    pub rockbox: bool,
    /// which model it plays (`--board`): None, the one the user picked
    /// (else the family's first); an empty list, a player rockslop
    /// doesn't know
    pub board: Option<Vec<board::Board>>,
    /// the model the user picked (`Cmd::Pick`)
    picked: Option<board::Board>,
    /// the model a key test finds (`--really`), else the YP3-A
    pub really: Option<board::Board>,
    /// the model flag in its flash
    flag: Option<flag::Flag>,
    /// the language its language slot holds (None: erased, English)
    lang: Option<String>,
    /// with an unknown board: a device record rockslop doesn't know (the
    /// probe says so), else none (only the backup can tell)
    pub odd_record: bool,
    /// the last install met a stock version rockslop doesn't list
    new: bool,
    /// the first card is of this filesystem (the demo's `--card-fs exfat`);
    /// the next one, after SYNC THE CARD, is FAT32
    pub card_fs: Option<String>,
    /// the TS17 has the rescue stub (since its first flash here)
    rescue: bool,
    /// the card holds a package already (since the first sync here): most
    /// files are left as they are next time
    synced: bool,
    /// the devices that turn up on the unknown-player path, one each time
    /// it opens (`--found` names one)
    pub found: Vec<usb::Plugged>,
    /// the unknown-player path is open: since when, and the bus as last
    /// reported; and how often it has opened
    survey: Option<(f64, Vec<usb::Plugged>)>,
    surveys: usize,
}

impl Sim {
    pub fn new(speed: f32, clock: Option<Clock>) -> Sim {
        Sim {
            watch: None,
            state: None,
            kicked: None,
            speed: speed.max(0.05),
            rng: 0x1234_5678_9abc_def1,
            clock,
            base: Instant::now(),
            fail: false,
            fail_card: false,
            dark: false,
            rockbox: false,
            board: None,
            picked: None,
            flag: None,
            lang: None,
            really: None,
            odd_record: false,
            new: false,
            card_fs: None,
            rescue: false,
            synced: false,
            found: strangers(),
            survey: None,
            surveys: 0,
        }
    }

    /// Seconds, scaled by speed.
    fn now(&self) -> f64 {
        let t = match &self.clock {
            Some(c) => c.load(Ordering::Relaxed) as f64 / 1e6,
            None => self.base.elapsed().as_secs_f64(),
        };
        t * self.speed as f64
    }

    fn rand(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 16) as u32
    }

    fn nap(&self, ms: u64) {
        if self.clock.is_some() {
            let until = self.now() + ms as f64 / 1000.0;
            while self.now() < until {
                sleep(Duration::from_micros(500));
            }
        } else {
            sleep(Duration::from_micros((ms as f32 * 1000.0 / self.speed) as u64));
        }
    }

    /// Bytes that look like firmware: thumb-ish code, tables and strings.
    fn firmware(&mut self, addr: u32, n: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(n);
        let region = (addr >> 14) % 7;
        while v.len() < n {
            let r = self.rand();
            match (region, r % 23) {
                (6, _) => v.push(0xff),
                (_, 0) => v.extend_from_slice(b"Rockbox\0"),
                (_, 1) => v.extend_from_slice(b"yp3_2.0.43\0"),
                (_, 2) => v.extend_from_slice(b"SMTLINK\0"),
                (5, _) => v.extend_from_slice(&[0, 0, (r >> 8) as u8, 0]),
                _ => v.extend_from_slice(&[(r >> 3) as u8, 0xb5 ^ (r as u8 & 0x0f), (r >> 11) as u8, 0x46 + (r % 3) as u8]),
            }
        }
        v.truncate(n);
        v
    }

    fn flag_text(&self) -> String {
        let mut table = vec![0xffu8; 0x1000];
        table[0x10..0x14].copy_from_slice(b"FIRM");
        table[0x18..0x1c].copy_from_slice(&SIM_FIRM.to_le_bytes());
        flag::describe(&self.flag.map_or_else(|| vec![0xff; 0x1000], |f| f.encode()), &table)
    }

    /// The model flag alone, as `rockslop-cli board-flag` runs it.
    fn flag_only(&mut self, action: FlagAction, ev: &Sink) -> Result<(), String> {
        ev.phase(Phase::Connect);
        self.nap(350);
        self.probe(Kind::Yp3, ev);
        if action == FlagAction::Show {
            ev.send(Event::Ready);
            return Ok(());
        }
        // what its partition table names, as the real one reads it
        let known = self.boards(Kind::Yp3).unwrap_or(vec![board::Board::Yp3]);
        if let FlagAction::Set(b, how) = action {
            if let Some(e) = flag::foreign(self.ident(Kind::Yp3, false).told(), b) {
                ev.past(e)?;
            }
            if let Some(w) = flag::against(&known, b, how) {
                ev.warn(w);
            }
        }
        ev.phase(Phase::Write);
        self.nap(300);
        let had = self.flag.take();
        self.flag = match action {
            FlagAction::Set(board, how) => {
                let named = self.named(Kind::Yp3).unwrap_or(vec![board::Board::Yp3]);
                Some(flag::vouch(flag::Flag { board, how: if known == [board] { flag::How::Known } else { how }, firm: SIM_FIRM }, &named))
            }
            _ => None,
        };
        ev.ok(match (self.flag, had) {
            (Some(f), _) => format!("model flag: {} ({})", f.board.id(), f.how.text()),
            (None, Some(_)) => "model flag cleared: Rockbox tells the model itself".into(),
            (None, None) => "no model flag on it: nothing to clear".into(),
        });
        self.state = Some((Kind::Yp3, Mode::Rockbox));
        ev.phase(Phase::Done);
        ev.send(Event::Done(Outcome { model: self.flag, fresh: self.flag.is_some_and(|f| f.how != flag::How::Known), other: self.flag.filter(|f| f.how != flag::How::Known).and_then(|f| super::keytest::other(f.board, self.really)), ..Default::default() }));
        Ok(())
    }

    fn probe(&mut self, kind: Kind, ev: &Sink) {
        ev.phase(Phase::Probe);
        let lines: Vec<(&str, String, Option<bool>)> = match kind {
            Kind::Yp3 => vec![
                ("USB", "301a:2800 SMTLINK DEVICE 2.00".into(), Some(true)),
                ("CHIP", "SL6801 (serial 20201111000001)".into(), Some(true)),
                ("PAYLOAD", "svc @0x806000 ONLINE".into(), Some(true)),
                ("CPU", "CORTEX-M4 r0p1 (0x410FC241)".into(), Some(true)),
                ("FLASH", "P25Q16H 2 MiB (85 60 15)".into(), Some(true)),
                ("FLAG", self.flag_text(), None),
                ("CELL", "3.94 V  CHARGER OFF".into(), Some(true)),
            ],
            Kind::Ts17 => vec![
                ("USB", "10d6:10d6 ADFU".into(), Some(true)),
                ("CHIP", "ACTIONS LARK 0x2351".into(), Some(true)),
                ("HOOK", "gadget bus @0x01018000 ONLINE".into(), Some(true)),
                ("CPU", "CORTEX-M4F r0p1 (0x410FC241)".into(), Some(true)),
                ("NOR", "4 MiB, fw0_sys @ 0x14000".into(), Some(true)),
                ("CELL", "3.88 V  CHARGER GUARDED".into(), Some(true)),
            ],
            Kind::Yp4 => vec![
                ("USB", "301a:2800 SMTLINK (serial 20220320000001)".into(), Some(true)),
                ("CHIP", "SL6806".into(), Some(true)),
                ("NOR", "4 MiB, FIRM @ 0x10000, PSMP @ 0x3FC000".into(), Some(true)),
                ("CELL", "not readable in download mode".into(), None),
            ],
        };
        for (k, v, ok) in lines {
            self.nap(260);
            ev.probe(k, v, ok);
        }
        self.nap(260);
        let id = self.ident(kind, false);
        ev.probe("MODEL", format!("{} ({})", id.label(), id.why), Some(id.known()));
        ev.send(Event::Board(id));
        ev.send(Event::Lang(self.lang.clone()));
    }

    /// The models it plays: `--board`'s, else the one the user picked.
    fn boards(&self, kind: Kind) -> Option<Vec<board::Board>> {
        board::faked(kind).or_else(|| self.named(kind))
    }

    /// What its stock build names, before ROCKSLOP_FAKE_BOARDS: only
    /// this vouches for a flag's model.
    fn named(&self, kind: Kind) -> Option<Vec<board::Board>> {
        self.board.clone().or_else(|| self.picked.filter(|b| b.kind() == kind).map(|b| vec![b]))
    }

    /// The model Rockbox's USB id tells (one id per build; the D30 has
    /// no build yet).
    fn bus_board(&self, kind: Kind) -> Option<board::Board> {
        match (kind, self.boards(kind).as_deref()) {
            (Kind::Ts17, Some([board::Board::Ts28])) => Some(board::Board::Ts28),
            (Kind::Ts17, _) => Some(board::Board::Ts17),
            (Kind::Yp4, Some([board::Board::M7])) => Some(board::Board::M7),
            (Kind::Yp4, Some([board::Board::D30])) => None,
            (Kind::Yp4, _) => Some(board::Board::Yp4),
            _ => None,
        }
    }

    /// What the probe (a hint, from the table or the device record) or the
    /// backup (the stock firmware) says it is.
    fn ident(&self, kind: Kind, dumped: bool) -> board::Ident {
        if kind == Kind::Yp4 {
            let boards = self.boards(kind).unwrap_or(vec![board::Board::Yp4]);
            let why = match boards.as_slice() {
                [board::Board::M7] => "partition table at 0xb000",
                [board::Board::Yp4] => "partition table at 0xf000, FONT at 0x286000",
                [board::Board::D30] => "partition table at 0xf000, FONT at 0x2c0000",
                _ => "partition table at 0xf000",
            };
            return board::Ident { kind, boards, why: why.into() };
        }
        if kind == Kind::Ts17 {
            // the model text names it
            let model = match self.boards(kind).as_deref() {
                Some([board::Board::Ts28]) => Some("xlx_TS28"),
                Some([]) => Some("xlx_TS99"),
                _ => Some("xlx_58209_TS17_01"),
            };
            return board::lark(model);
        }
        let boards = self.boards(kind).unwrap_or(vec![board::Board::Yp3]);
        // at the probe, a stock build rockslop knows names its board by its
        // table; an unknown one leaves the device record to hint
        if let ([b], false, false) = (&boards[..], dumped, self.odd_record) {
            return board::Ident { kind, boards: vec![*b], why: format!("the {}'s partition table", b.name()) };
        }
        let why = match (kind, boards.as_slice()) {
            (_, [board::Board::Yp3]) => "device record T90026",
            (_, [board::Board::Yp3T28m]) => "device record T90008",
            (_, []) if self.odd_record && !dumped => "device record T90099",
            (_, []) if self.odd_record => "unknown stock firmware, device record T90099",
            _ if !dumped => board::NO_RECORD,
            (_, []) => "unknown stock firmware, no device record",
            _ => "stock yp3_2.0.43",
        };
        // with no record, the probe can only say "YP3-S or YP3-A"
        let boards =
            if !dumped && kind == Kind::Yp3 && !self.odd_record && !matches!(boards[..], [board::Board::Yp3] | [board::Board::Yp3T28m]) {
                vec![board::Board::Yp3S, board::Board::Yp3A]
            } else {
                boards
            };
        board::Ident { kind, boards, why: why.into() }
    }
}

/// What turns up on the demo's unknown-player path, a different one each
/// time: a chip rockslop knows in download mode (an SL6801, then an
/// SL6806), an Actions chip that isn't the TS17's, and a device nobody knows.
fn strangers() -> Vec<usb::Plugged> {
    let name = |s: &str| Some(s.to_string());
    let rom = |kind| usb::Plugged { at: (1, 9), ..crate::triage::in_download_mode(kind) };
    vec![
        rom(Kind::Yp3),
        rom(Kind::Yp4),
        usb::Plugged { at: (1, 9), vid: 0x10d6, pid: 0x10d6, chip: Some(0x2361), ..Default::default() },
        usb::Plugged { at: (1, 9), vid: 0x1f3a, pid: 0xefe8, maker: name("Generic"), product: name("MP3 Player"), serial: name("0123456789AB"), ..Default::default() },
    ]
}

/// A player that turned up in its own firmware, `el` s into the watch,
/// as the user walks it to download mode: unplugged, back in its own
/// firmware (the wrong key), unplugged, then in download mode.
fn key_hunt(p: usb::Plugged, el: f64) -> Option<usb::Plugged> {
    let crate::triage::Class::Known { family, rom: false } = crate::triage::Class::of(&p) else { return Some(p) };
    match el {
        e if e < 8.0 => Some(p),
        e if e < 10.0 => None,
        e if e < 14.0 => Some(p),
        e if e < 16.0 => None,
        _ => Some(usb::Plugged { at: p.at, ..crate::triage::in_download_mode(family.kind()) }),
    }
}

impl Backend for Sim {
    fn scan(&mut self, ev: &Sink) -> Vec<Seen> {
        if let Some((since, last)) = &self.survey {
            // a receiver and a radio, then (after a while) the found device
            let names = |s: &str| Some(s.to_string());
            let mut bus = vec![
                usb::Plugged { at: (1, 2), vid: 0x046d, pid: 0xc52b, maker: names("Logitech"), product: names("USB Receiver"), ..Default::default() },
                usb::Plugged { at: (1, 4), vid: 0x8087, pid: 0x0026, ..Default::default() },
            ];
            if self.now() - since > 3.0 && !self.found.is_empty() {
                let p = self.found[(self.surveys - 1) % self.found.len()].clone();
                bus.extend(key_hunt(p, self.now() - since));
            }
            if &bus != last {
                ev.send(Event::Bus(bus.clone()));
                self.survey = Some((*since, bus));
            }
        }
        let Some((kind, since)) = self.watch else {
            return Vec::new();
        };
        let el = (self.now() - since) as f32;
        if self.rockbox {
            let arrive = 2.5;
            if el < arrive || (arrive + 6.0..arrive + 12.0).contains(&el) {
                return Vec::new();
            }
            if el < arrive + 6.0 {
                return vec![Seen { kind, mode: Mode::Rockbox, access: true, board: self.bus_board(kind) }];
            }
            self.rockbox = false;
            self.state = Some((kind, Mode::Rom));
        }
        if let Some((k, m)) = self.state {
            if let Some(t) = self.kicked {
                if self.now() - t > 1.2 {
                    self.state = Some((k, Mode::Rom));
                    self.kicked = None;
                } else {
                    return Vec::new(); // re-enumerating
                }
            }
            let mode = self.state.map(|s| s.1).unwrap_or(m);
            return vec![Seen { kind: k, mode, access: true, board: if mode == Mode::Rockbox { self.bus_board(k) } else { None } }];
        }
        let arrive = match kind {
            Kind::Yp3 => 5.5,
            Kind::Ts17 => 3.5,
            Kind::Yp4 => 4.5,
        };
        if el > arrive {
            let mode = if kind == Kind::Ts17 { Mode::Stock } else { Mode::Rom };
            self.state = Some((kind, mode));
            return vec![Seen { kind, mode, access: true, board: if mode == Mode::Rockbox { self.bus_board(kind) } else { None } }];
        }
        Vec::new()
    }

    fn run(&mut self, cmd: Cmd, ev: &Sink) -> Result<(), String> {
        match cmd {
            Cmd::Watch(k) => {
                match k {
                    Some(k) if self.watch.map(|w| w.0) != Some(k) => {
                        self.watch = Some((k, self.now()));
                        self.state = None;
                    }
                    None => {
                        self.watch = None;
                        self.state = None;
                    }
                    _ => {}
                }
                Ok(())
            }
            Cmd::Pick(b) => {
                self.picked = Some(b);
                Ok(())
            }
            Cmd::Kick(Kind::Yp3) => {
                ev.info("asking Rockbox to restart in download mode");
                self.nap(300);
                self.rockbox = false;
                self.kicked = Some(self.now());
                self.state = Some((Kind::Yp3, Mode::Rockbox));
                self.nap(1500);
                ev.ok("Rockbox restarted in download mode");
                ev.send(Event::Ready);
                Ok(())
            }
            Cmd::Kick(kind) => {
                ev.info("stock firmware detected: ACTIONSUSBD");
                self.nap(300);
                ev.warn("injecting vendor command 0xCB -> ADFU");
                self.kicked = Some(self.now());
                self.state = Some((kind, Mode::Stock));
                self.nap(400);
                ev.send(Event::Ready);
                Ok(())
            }
            Cmd::Probe(kind) => {
                ev.phase(Phase::Connect);
                ev.info(format!("opening {} download mode", kind.name()));
                self.nap(350);
                self.probe(kind, ev);
                ev.send(Event::Ready);
                Ok(())
            }
            Cmd::Boot(kind) => {
                ev.phase(Phase::Reboot);
                ev.warn("rebooting into what its flash holds");
                self.nap(400);
                let m = if kind == Kind::Yp3 { Mode::Rockbox } else { Mode::Stock };
                self.state = Some((kind, m));
                ev.ok(if m == Mode::Rockbox { "Rockbox is up" } else { "its stock firmware is up" });
                ev.send(Event::Done(Outcome::default()));
                Ok(())
            }
            Cmd::Flash { kind, package, any_board, model, pick, ask, lang } => self.flash(kind, Some(package), any_board, model, pick, ask, lang, ev),
            Cmd::Flag(action) => self.flag_only(action, ev),
            Cmd::FindStock(kind) => {
                ev.phase(Phase::Connect);
                self.probe(kind, ev);
                ev.send(Event::Stocks(match backup::own(kind, &[], None) {
                    backup::Own::None => Vec::new(),
                    backup::Own::One(b) => vec![b],
                    backup::Own::Several(v) => v,
                }));
                ev.send(Event::Ready);
                Ok(())
            }
            Cmd::Restore { kind, .. } => self.flash(kind, None, false, None, None, None, None, ev),
            Cmd::Sync { kind, package } => self.sync_only(kind, package, ev),
            Cmd::FindCard => {
                ev.info("waiting for the player's card in a card reader");
                self.nap(3000);
                let mount = PathBuf::from("/run/media/user/YP4CARD");
                ev.ok(format!("a card turned up: YP4CARD at {}", mount.display()));
                ev.send(Event::CardOffer(super::sdcard::Offer { mount, label: "YP4CARD".into(), size: 31_914_983_424, fs: "vfat".into(), record: None }));
                Ok(())
            }
            Cmd::Survey(on) => {
                self.survey = on.then(|| (self.now(), Vec::new()));
                self.surveys += on as usize;
                Ok(())
            }
            Cmd::Triage { usb, answers } => self.triage(usb, &answers, ev),
            Cmd::SyncTo { kind, package, .. } => {
                let pkg = Package::open(&package).ok();
                ev.phase(Phase::Sync);
                self.card_check(ev)?;
                let (files, bytes) = self.sync(kind, pkg.as_ref(), 1024 * 4096, ev);
                ev.phase(Phase::Done);
                ev.send(Event::Done(Outcome { files, bytes, card: true, ..Default::default() }));
                Ok(())
            }
        }
    }
}

impl Sim {
    #[allow(clippy::too_many_arguments)]
    fn flash(&mut self, kind: Kind, package: Option<PathBuf>, any_board: bool, model: Option<board::Board>, pick: Option<(board::Board, flag::How)>, ask: Option<flag::How>, lang: Option<String>, ev: &Sink) -> Result<(), String> {
        let restoring = package.is_none();
        let pkg = package.as_ref().and_then(|p| Package::open(p).ok());
        let (sectors, sector_size) = match kind {
            Kind::Yp3 => (512u32, 4096u32),
            Kind::Ts17 | Kind::Yp4 => (1024, 4096),
        };
        let (lo, hi) = match kind {
            Kind::Yp3 => (0xE000 / 4096, 0x1FC000 / 4096),
            Kind::Ts17 => (0x14000 / 4096, 0x1BB000 / 4096),
            Kind::Yp4 => (0x10000 / 4096, 0x3FC000 / 4096),
        };
        let before = self.flag.map(|f| f.board);
        ev.phase(Phase::Connect);
        if kind == Kind::Yp4 {
            // its download mode closed while the user chose: they connect again
            self.nap(600);
            ev.send(Event::NeedRom(true));
            let key = board::Board::rom_key_of(self.picked);
            ev.warn(format!("switch the player off, then hold {key} while connecting USB, and keep holding until it links"));
            self.nap(4200);
            ev.send(Event::NeedRom(false));
            ev.ok("download mode is back");
        }
        ev.info("reattaching to download mode");
        self.nap(300);
        ev.send(Event::Layout { sectors, sector_size });
        for i in 0..sectors {
            if i < lo || i >= hi {
                ev.sector(i, Sect::Protected);
            }
        }
        let mut told = Vec::new();
        let mut pick = pick;
        if !restoring {
            ev.phase(Phase::Backup);
            ev.info(format!("dumping {} KiB of stock flash", sectors * sector_size / 1024));
            for i in 0..sectors {
                ev.sector(i, Sect::Read);
                let data = self.firmware(i * sector_size, 4096);
                if i % 2 == 0 {
                    hex_feed(ev, i * sector_size, &data[..256], 4);
                }
                if i % 8 == 7 {
                    self.nap(40);
                }
                ev.sector(i, if i < lo || i >= hi { Sect::Protected } else { Sect::Same });
                ev.progress(i as f32 / sectors as f32);
            }
            ev.ok("backup -> ~/.local/share/rockslop/backups/yp3-3fa9c21e-20261106-stock.bin");
            let mut id = self.ident(kind, true);
            told = id.boards.clone();
            if let Some(m) = model.filter(|m| id.boards.len() > 1 && id.boards.contains(m)) {
                id = board::Ident { boards: vec![m], why: format!("{}, picked as the {}", id.why, m.name()), ..id };
            }
            ev.probe("MODEL", format!("{} ({})", id.label(), id.why), Some(id.known()));
            ev.send(Event::Board(id.clone()));
            // a stock version rockslop hasn't seen: its owner is asked below
            let new = kind == Kind::Yp3 && !id.known() && !self.odd_record;
            self.new = new;
            if new && ask.is_none() && pick.is_none() {
                return Err(which_first());
            }
            if !id.known() && !new {
                if !any_board {
                    ev.past(board::unknown(&id))?;
                }
                ev.warn(format!("{}: flashing anyway, as asked", id.label()));
            }
            ev.phase(Phase::Verify);
            ev.info("re-reading CRC32 of every sector");
            for i in 0..=20 {
                ev.progress(i as f32 / 20.0);
                self.nap(60);
            }
            ev.ok("backup verified: 512/512 sectors match");
            ev.probe("BOOTLOADER", "sha256 7c1e..9a04 KNOWN", Some(true));
            // (the real one asks before any of this: nothing is written yet)
            let had = self.flag.filter(|_| kind == Kind::Yp3);
            let (started, asking) = flag::start(&told, had, pick);
            pick = started;
            let asking = if ask.is_some() && kind == Kind::Yp3 { asking } else { flag::Question::None };
            if let Some(f) = had.filter(|f| pick == Some((f.board, f.how))) {
                ev.info(format!("its model flag says {} ({})", f.board.id(), f.how.text()));
            }
            if let Some(w) = pick.filter(|_| kind == Kind::Yp3 && asking == flag::Question::None).and_then(|(m, _)| flag::against(&told, m, ask.unwrap_or(flag::How::Cli))) {
                ev.warn(w);
            }
            if let Some(how) = ask.filter(|_| kind == Kind::Yp3) {
                let truth = self.really.unwrap_or(board::Board::Yp3A);
                // the demo package is for every model of the family
                let boards = pkg.as_ref().map_or_else(|| board::Board::of(kind).map(|b| b.id().to_string()).collect(), Package::boards);
                pick = ask_model(ev, asking, pick, &told, &if new { board::buttons(&boards) } else { model_choices(&told, &boards) }, how, new, &mut |t| {
                    if matches!(t, KeyTest::Awake) {
                        return Ok(None);
                    }
                    for s in (1..=3).rev() {
                        ev.send(Event::Keys(Some(KeyStep::Rest(s))));
                        self.nap(700);
                    }
                    let keys: &[&str] = if matches!(t, KeyTest::Check(b) if b == truth) { &["RIGHT"] } else { &["RIGHT", "LEFT"] };
                    let mut seen = true;
                    for k in keys {
                        ev.send(Event::Keys(Some(KeyStep::Ask(KEY_ASK.iter().position(|n| n == k).unwrap_or(0), keys_ask()))));
                        self.nap(1500);
                        seen &= key_input().is_none();
                    }
                    ev.send(Event::Keys(None));
                    // (the check knows only these two)
                    let tells = matches!(t, KeyTest::Models(_)) || matches!(truth, board::Board::Yp3S | board::Board::Yp3A);
                    Ok(Some(truth).filter(|_| seen && tells))
                })?;
            }
            if kind == Kind::Ts17 {
                ev.log(if self.rescue { Lvl::Ok } else { Lvl::Info }, if self.rescue { "rescue stub in place: left alone" } else { "new install: the rescue stub goes in first" });
            }
            // the demo's builds have a language slot (a package file's
            // MANIFEST says): the one asked for, else the one it holds
            let slot = kind != Kind::Ts17 && pkg.as_ref().is_none_or(|p| p.lang_slot().is_some());
            if slot {
                let name = lang.clone().or(self.lang.clone()).unwrap_or_else(|| crate::langslot::ENGLISH.into());
                ev.ok(format!("player language: {name}"));
                self.lang = Some(name).filter(|n| n != crate::langslot::ENGLISH);
            }
        }
        ev.phase(Phase::Write);
        let n_write = if kind == Kind::Yp3 { 168 } else { 210 };
        ev.info(format!("{n_write} sectors differ; writing"));
        for k in 0..n_write {
            let i = lo + k;
            ev.sector(i, Sect::Erase);
            self.nap(45);
            if self.fail && k == 57 {
                ev.sector(i, Sect::Bad);
                return Err(yp3::sector_failed(i * sector_size, "verify failed (crc 3fa2e1c9, want 8d1c2f70)"));
            }
            ev.sector(i, Sect::Write);
            let data = self.firmware(i * sector_size, 64);
            ev.send(Event::Hex(i * sector_size, data[..16].to_vec()));
            self.nap(60);
            ev.sector(i, Sect::Good);
            ev.progress(k as f32 / n_write as f32);
            if k % 24 == 0 {
                ev.dim(format!("sector 0x{:06x} erase/program/verify ok", i * sector_size));
            }
        }
        ev.phase(Phase::Check);
        ev.info("full flash CRC scan");
        for i in 0..sectors {
            if i % 16 == 0 {
                self.nap(30);
                ev.progress(i as f32 / sectors as f32);
            }
        }
        ev.ok("flash checksum OK");
        if restoring {
            // the way back puts stock's own bytes over the language slot
            self.lang = None;
        }
        if kind == Kind::Yp3 && restoring {
            // the way back clears the flag
            self.flag = None;
        } else if kind == Kind::Yp3 {
            // an install writes it, last, or clears one it had with nothing
            // to say
            let had = self.flag.take();
            let named = self.named(kind).unwrap_or(vec![board::Board::Yp3]);
            self.flag = flag::choose(&told, pick, SIM_FIRM).map(|f| flag::vouch(f, &named));
            match (self.flag, had) {
                (Some(f), _) => ev.ok(format!("model flag: {} ({})", f.board.id(), f.how.text())),
                (None, Some(_)) => ev.ok("model flag cleared: Rockbox tells the model itself"),
                (None, None) => ev.info("no model flag written: Rockbox tells the model itself"),
            }
        }
        if kind == Kind::Yp4 && restoring {
            ev.warn("unplug the player, then hold its power key (the YP4's: the d-pad's centre) 10 s: it restarts into its firmware");
            self.state = None;
            self.watch = None;
            ev.phase(Phase::Done);
            ev.send(Event::Done(Outcome { restored: true, stock: true, replug: true, ..Default::default() }));
            return Ok(());
        }
        let fresh = self.flag.is_some_and(|f| f.how != flag::How::Known && before != Some(f.board));
        let mut out = Outcome { restored: restoring, stock: restoring, model: self.flag.filter(|_| !restoring), fresh: !restoring && fresh, new: None, ..Default::default() };
        if self.new && !restoring {
            out.new = Some(crate::newstock::NewStock { unit: 0x3fa9c21e, firm: (0xE000, 0x1a4c00), loader: "7c1e".repeat(16), table: "9a04".repeat(16), stock: Some("5d02".repeat(16)), version: Some("yp3_2.0.43 2609011200".into()) });
        }
        if kind == Kind::Yp4 {
            // rockslop can't restart it: the user does, then its card
            out.backup = Some(PathBuf::from("~/.local/share/rockslop/backups/yp4-5d02e7a1-20261218-stock.bin"));
            ev.phase(Phase::Sync);
            ev.warn("unplug the player, then hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more: it starts Rockbox. Then plug it back in: its card is next");
            ev.send(Event::NeedRestart(true));
            self.state = None;
            self.watch = None;
            self.nap(5000);
            ev.send(Event::NeedRestart(false));
        } else {
            ev.phase(Phase::Reboot);
            ev.warn(if restoring { "rebooting into stock firmware" } else { "rebooting into Rockbox" });
            self.state = None;
            self.watch = None;
            self.nap(1500);
        }
        if kind == Kind::Ts17 {
            // stock's own fw0_sys back in place takes the stub with it
            self.rescue = !restoring;
        }
        if !restoring && std::mem::take(&mut self.dark) {
            self.nap(2000);
            ev.warn("nothing came back within 45 s: if the player's screen stays dark, switch it on");
            ev.phase(Phase::Sync);
            return Err(super::not_back(kind));
        }
        if !restoring {
            ev.phase(Phase::Sync);
            ev.info("waiting for Rockbox USB mass storage");
            self.nap(900);
            ev.send(Event::NeedCard(true));
            ev.warn("no media: insert a microSD card");
            self.nap(2600);
            ev.send(Event::NeedCard(false));
            self.card_check(ev)?;
            if lang.is_some() && kind != Kind::Ts17 {
                ev.ok("cleared the player's own language setting: it follows the language picked here");
            }
            if self.fail_card {
                ev.ok("card online: /run/media/demo/SD_CARD");
                self.nap(1200);
                return Err("E523: card sync: Input/output error (os error 5)".into());
            }
            (out.files, out.bytes) = self.sync(kind, pkg.as_ref(), (sectors * sector_size) as u64, ev);
            out.card = true;
            // the demo card had another build: a package that names settings
            // to reset does
            if pkg.as_ref().is_some_and(|p| !p.reset().is_empty()) {
                out.reset = 32;
                out.restart = !pkg.as_ref().is_some_and(|p| p.usb_reload());
                let what = pkg.as_ref().and_then(|p| p.get("flavour")).map_or(String::new(), |f| format!(" for the {f} build"));
                ev.ok(format!("reset 32 theme settings{what}: settings, playlists and the rest stay"));
                if out.restart {
                    ev.warn("restart the player before changing any setting: that loads the reset theme");
                } else {
                    ev.ok("the player loads the reset theme when USB lets go");
                }
            }
            out.backup = out.backup.or_else(|| Some(PathBuf::from("~/.local/share/rockslop/backups/yp3-3fa9c21e-20261106-stock.bin")));
        }
        ev.phase(Phase::Done);
        ev.send(Event::Done(out));
        Ok(())
    }

    /// A triage of the demo's device: made-up facts and a made-up dump,
    /// saved in a scratch folder, not with the backups.
    fn triage(&mut self, usb: usb::Plugged, answers: &[(String, String)], ev: &Sink) -> Result<(), String> {
        let mut a = crate::triage::Archive::new(&usb, answers);
        ev.phase(Phase::Connect);
        ev.info(format!("triage: {} ({})", usb.id(), a.class().label(&usb)));
        self.nap(400);
        match a.class().readable() {
            Some(kind) => {
                ev.phase(Phase::Probe);
                let facts: &[(&str, &str)] = match kind {
                    Kind::Yp3 => &[("USB", "SMTLINK DEVICE 2.00"), ("SERIAL", "20201111000001"), ("CPU", "CPUID 0x410FC241"), ("FLASH", "JEDEC 85 60 15")],
                    Kind::Ts17 => &[("CHIP", "0x2351"), ("CPU", "CPUID 0x410FC241")],
                    Kind::Yp4 => &[("SERIAL", "20220320000001")],
                };
                for (k, v) in facts {
                    self.nap(260);
                    ev.probe(k, *v, None);
                    a.fact(k, *v);
                }
                let g = kind.geometry();
                let n = g.size / g.sector;
                ev.send(Event::Layout { sectors: n, sector_size: g.sector });
                ev.phase(Phase::Backup);
                ev.info(format!("dumping {} KiB", g.size / 1024));
                let mut img = Vec::with_capacity(g.size as usize);
                for i in 0..n {
                    ev.sector(i, Sect::Read);
                    let data = self.firmware(i * g.sector, g.sector as usize);
                    if i % 2 == 0 {
                        hex_feed(ev, i * g.sector, &data[..256], 4);
                    }
                    img.extend(data);
                    if i % 8 == 7 {
                        self.nap(40);
                    }
                    let (lo, hi) = g.writable;
                    ev.sector(i, if (lo..hi).contains(&(i * g.sector)) { Sect::Same } else { Sect::Protected });
                    ev.progress((i + 1) as f32 / n as f32);
                }
                // --board names the model the flash says (a known one makes
                // the issue a bug report); without it, one rockslop doesn't know
                let boards = self.board.clone().unwrap_or_default().into_iter().filter(|b| b.kind() == kind).collect::<Vec<_>>();
                let why = if boards.is_empty() { "unknown stock firmware, no device record" } else { "the demo's stock firmware" };
                let id = board::Ident { kind, boards, why: why.into() };
                ev.probe("MODEL", format!("{} ({})", id.label(), id.why), None);
                a.model(&id);
                a.add("flash.bin", img, "the whole SPI NOR, as a backup reads it");
                if kind == Kind::Yp3 {
                    let (lo, hi) = yp3::BOOT_ROM;
                    ev.info(format!("reading the boot ROM, {} KiB", (hi - lo) / 1024));
                    for k in 0..=20 {
                        ev.progress(k as f32 / 20.0);
                        self.nap(60);
                    }
                    a.add("bootrom.bin", self.firmware(lo, (hi - lo) as usize), "the SL6801's boot ROM");
                    // the key capture, played: the user's START (or 3 s),
                    // rest, each key (the YP3's five seen, the rest not on
                    // it, unless the user answers first), one other key
                    let mut front = KeyInput::Click;
                    for step in [KeyStep::Front, KeyStep::Wait] {
                        ev.send(Event::Keys(Some(step)));
                        for _ in 0..30 {
                            if let Some(k) = key_input() {
                                front = if step == KeyStep::Front { k } else { front };
                                break;
                            }
                            self.nap(100);
                        }
                    }
                    for s in (1..=KEYS_REST).rev() {
                        ev.send(Event::Keys(Some(KeyStep::Rest(s))));
                        self.nap(1000);
                    }
                    let wait = |step: KeyStep, def: KeyGot| -> KeyGot {
                        ev.send(Event::Keys(Some(step)));
                        for _ in 0..15 {
                            match key_input() {
                                Some(KeyInput::NotOnPlayer) => return KeyGot::NotOnPlayer,
                                Some(KeyInput::NothingSeen | KeyInput::NoMore) => return KeyGot::NothingSeen,
                                _ => self.nap(100),
                            }
                        }
                        def
                    };
                    let touch = front == KeyInput::Touch;
                    for k in (0..KEY_TOUCH.len()).filter(|_| touch) {
                        let got = wait(KeyStep::Touch(k, keys_ask()), KeyGot::Seen);
                        ev.send(Event::KeyGot(got));
                    }
                    if touch {
                        a.fact("TOUCH KEYS", "a chip answers at I2C 0x2C, at rest 0000, up 04, down 01, left 02, right 10, centre 08, menu 20, back 40");
                    }
                    for k in 0..KEY_ASK.len() {
                        if touch && k < KEYS_FRONT {
                            continue;
                        }
                        let got = wait(KeyStep::Ask(k, keys_ask()), if k < 5 { KeyGot::Seen } else { KeyGot::NotOnPlayer });
                        ev.send(Event::KeyGot(got));
                    }
                    let got = wait(KeyStep::Other(0, keys_ask()), KeyGot::Seen);
                    ev.send(Event::KeyGot(got));
                    wait(KeyStep::Other(1, keys_ask()), KeyGot::Seen);
                    ev.send(Event::Keys(None));
                    let fact = if touch {
                        "not on this player: vol+, vol-, power; touch keys, by the owner's word: up, down, left, right, centre; 1 other key"
                    } else {
                        "seen: up, down, left, right, centre; not on this player: vol+, vol-, power; 1 other key"
                    };
                    ev.probe("KEYS", fact, None);
                    a.fact("KEYS", fact);
                    a.fact("OTHER KEYS", "1 = ? (write in each key's name, in the order you pressed them)");
                    a.todo(crate::triage::LATER_SL6801);
                } else {
                    a.todo(crate::triage::NO_BOOT_ROM);
                    a.todo(crate::triage::LATER);
                }
            }
            None => {
                ev.warn("not in download mode for a chip rockslop reads: the archive holds what USB tells");
                a.todo(crate::triage::NO_FLASH);
            }
        }
        let mut r = a.save(&std::env::temp_dir().join("rockslop-demo"))?;
        r.title = format!("[demo] {}", r.title);
        ev.ok(format!("triage archive -> {}", r.path.display()));
        ev.phase(Phase::Done);
        ev.send(Event::Triaged(r));
        Ok(())
    }

    /// The card part of a flash: (files, bytes).
    fn sync(&mut self, kind: Kind, pkg: Option<&Package>, stock_size: u64, ev: &Sink) -> (usize, u64) {
        ev.ok(format!("card online: /run/media/user/{}CARD", kind.name()));
        let names: Vec<(String, u64)> = match &pkg {
            Some(p) if !p.files.is_empty() => p.files.iter().map(|f| (f.path.clone(), f.size)).collect(),
            _ => demo_card(),
        };
        // as the real sync: write what the card lacks, reading the rest
        // in place of writing it (0..0.7), then read the written files
        // back (0.7..1). Writes go at ~250 KB/s, reads at ~1 MB/s. After
        // a first sync here, all but every ninth file is there already.
        let total: u64 = names.iter().map(|x| x.1).sum::<u64>().max(1);
        let synced = self.synced;
        let kept = |k: usize| synced && k % 9 != 0;
        let (mut done, mut same, mut same_bytes) = (0, 0, 0);
        for (k, (n, sz)) in names.iter().enumerate() {
            if kept(k) {
                ev.send(Event::Unchanged(n.clone(), *sz));
                self.nap(2 + *sz / 1000);
                same += 1;
                same_bytes += sz;
            } else {
                ev.send(Event::File(n.clone(), *sz));
                self.nap(4 + *sz / 250);
            }
            done += sz;
            ev.progress(done as f32 / total as f32 * 0.7);
        }
        ev.ok(format!("{} files written", names.len() - same));
        if same > 0 {
            ev.ok(format!("{same} files already on the card match the package: left as they are"));
        }
        // the way back, kept on the card
        let stock = format!(".rockbox/{}-3fa9c21e-20261106-231500-stock.bin", kind.id());
        let size = stock_size;
        ev.send(Event::File(stock.clone(), size));
        self.nap(1200);
        if same < names.len() {
            ev.info("reading the written files back from the card");
        }
        done = same_bytes;
        for (k, (n, sz)) in names.iter().enumerate().filter(|(k, _)| !kept(*k)) {
            done += sz;
            if k % 4 == 0 {
                ev.send(Event::ReadBack(n.clone(), *sz));
                self.nap(2 + *sz / 250);
            }
            ev.progress(0.7 + 0.3 * done as f32 / total as f32);
        }
        if same < names.len() {
            ev.ok(format!("{} files read back: sha256 OK", names.len() - same));
        }
        self.synced = true;
        ev.send(Event::ReadBack(stock.clone(), size));
        self.nap(400);
        ev.ok(format!("stock firmware copied to the card: {stock}"));
        ev.phase(Phase::Eject);
        ev.info("syncing and ejecting card");
        self.nap(800);
        (names.len(), total)
    }

    /// A card Rockbox can't read (the demo's `--card-fs`): refused, once.
    fn card_check(&mut self, ev: &Sink) -> Result<(), String> {
        match self.card_fs.take() {
            Some(fs) if super::sdcard::is_fat(&fs) == Some(false) => {
                ev.ok("card online: /run/media/user/3A21-0F4C");
                Err(super::sdcard::not_fat(&fs))
            }
            _ => Ok(()),
        }
    }

    /// Only the card (after a flash whose card step failed): Rockbox at
    /// first offers no disk, as when its USB Mode is Charge Only.
    fn sync_only(&mut self, kind: Kind, package: PathBuf, ev: &Sink) -> Result<(), String> {
        let pkg = Package::open(&package).ok();
        ev.phase(Phase::Sync);
        ev.info("waiting for Rockbox's USB disk");
        self.nap(1500);
        ev.send(Event::NeedDisk(true));
        ev.warn("no USB disk from Rockbox yet: if it is set to charge only, unplug the player, hold any key and plug it back in (or set Settings > General Settings > System > USB > USB Mode to Mass Storage)");
        self.nap(4000);
        ev.send(Event::NeedDisk(false));
        self.card_check(ev)?;
        let size = match kind {
            Kind::Yp3 => 512 * 4096,
            Kind::Ts17 | Kind::Yp4 => 1024 * 4096,
        };
        let (files, bytes) = self.sync(kind, pkg.as_ref(), size, ev);
        ev.phase(Phase::Done);
        ev.send(Event::Done(Outcome { files, bytes, card: true, ..Default::default() }));
        Ok(())
    }
}

/// The card tree the simulator pretends to sync: a plausible Rockbox
/// install, about 3.5 MB in some 120 files.
pub fn demo_card() -> Vec<(String, u64)> {
    let dirs: [(&str, &[&str], usize, u64); 8] = [
        ("codecs", &["mpa", "aac", "vorbis", "flac", "wav", "opus", "wma", "mpc"], 1, 120_000),
        (
            "rocks/games",
            &["pong", "rockblox", "snake", "chopper", "brickmania", "clix", "jewels", "minesweeper", "solitaire", "sokoban"],
            1,
            38_000,
        ),
        ("rocks/apps", &["rockpaint", "calculator", "stopwatch", "text_viewer", "properties", "calendar", "metronome"], 1, 26_000),
        ("rocks/demos", &["starfield", "fire", "plasma", "mosaique", "rockbox_logo", "cube", "oscilloscope"], 1, 14_000),
        ("fonts", &["08-Rockfont", "12-Nimbus", "14-Rockbox-Mix", "16-Jackash", "18-Adobe-Helvetica", "20-Terminus"], 4, 24_000),
        ("langs", &["english", "deutsch", "francais", "espanol", "nederlands", "svenska", "japanese", "polski"], 3, 31_000),
        ("themes", &["cabbiev2", "rockslop", "boxed", "nonhinged"], 6, 9_000),
        ("icons", &["tango_small", "tango_icons", "viewers"], 5, 16_000),
    ];
    let mut out = Vec::new();
    let mut seed = 0x2545_f491u64;
    for (dir, names, copies, size) in dirs {
        for k in 0..copies {
            for n in names {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let ext = match dir {
                    "codecs" => "codec",
                    "fonts" => "fnt",
                    "langs" => "lng",
                    "themes" => "cfg",
                    "icons" => "bmp",
                    _ => "rock",
                };
                let name = if k == 0 { format!(".rockbox/{dir}/{n}.{ext}") } else { format!(".rockbox/{dir}/{n}-{k}.{ext}") };
                out.push((name, size / 2 + (seed >> 33) % size));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An install whose player doesn't come back fails at the card, the
    /// flash done (so SYNC THE CARD is the way on), with its family's
    /// message; the next try goes through.
    #[test]
    fn an_install_that_never_comes_back_fails_at_the_card() {
        for (kind, code) in [(Kind::Yp3, "E334"), (Kind::Ts17, "E333")] {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut sim = Sim::new(40.0, None);
            sim.dark = true;
            let flash = || Cmd::Flash { kind, package: PathBuf::from("demo.tar.xz"), any_board: false, model: None, pick: None, ask: None, lang: None };
            let e = sim.run(flash(), &Sink(tx.clone())).unwrap_err();
            assert!(e.starts_with(code), "{e}");
            assert!(e.contains("SYNC THE CARD") && e.contains("RETURN TO STOCK"), "{e}");
            let events: Vec<Event> = rx.try_iter().collect();
            let last = events.iter().rev().find_map(|e| if let Event::Phase(p) = e { Some(*p) } else { None });
            assert_eq!(last, Some(Phase::Sync));
            assert!(events.iter().any(|e| matches!(e, Event::Phase(Phase::Write))));
            assert!(!events.iter().any(|e| matches!(e, Event::Done(_))));
            assert!(sim.run(Cmd::Sync { kind, package: PathBuf::from("demo.tar.xz") }, &Sink(tx)).is_ok());
        }
    }

    /// `boot` only resets: it ends Done, goes through Reboot, and never
    /// backs up, writes or touches a sector.
    #[test]
    fn boot_resets_and_writes_nothing() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut sim = Sim::new(4.0, None);
        sim.run(Cmd::Boot(Kind::Yp3), &Sink(tx)).unwrap();
        let events: Vec<Event> = rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(e, Event::Phase(Phase::Reboot))));
        assert!(matches!(events.last(), Some(Event::Done(o)) if !o.restored && o.backup.is_none()));
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Phase(Phase::Backup | Phase::Write | Phase::Check) | Event::Sector(..)
        )));
    }

    /// An install writes the model flag after the images; the way back
    /// clears it; `board-flag` rewrites it alone.
    #[test]
    fn the_model_flag_follows_the_install() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let ev = Sink(tx);
        let mut sim = Sim::new(400.0, None);
        sim.board = Some(vec![board::Board::Yp3, board::Board::Yp3A]);
        let flash = |pick| Cmd::Flash { kind: Kind::Yp3, package: PathBuf::from("demo.tar.xz"), any_board: false, model: None, pick, ask: None, lang: None };
        // a build two boards run, no pick: nothing is written
        sim.run(flash(None), &ev).unwrap();
        assert_eq!(sim.flag, None);
        let pick = Some((board::Board::Yp3A, flag::How::Gui));
        sim.run(flash(pick), &ev).unwrap();
        assert_eq!(sim.flag, Some(flag::Flag { board: board::Board::Yp3A, how: flag::How::Gui, firm: SIM_FIRM }));
        // the CLI's: another model, then none; only the flag changes
        sim.run(Cmd::Flag(FlagAction::Set(board::Board::Yp3, flag::How::Cli)), &ev).unwrap();
        assert_eq!(sim.flag.map(|f| (f.board, f.how)), Some((board::Board::Yp3, flag::How::Cli)));
        sim.run(Cmd::Flag(FlagAction::Show), &ev).unwrap();
        assert!(sim.flag.is_some());
        sim.run(Cmd::Flag(FlagAction::Clear), &ev).unwrap();
        assert_eq!(sim.flag, None);
        sim.run(flash(pick), &ev).unwrap();
        // a reinstall keeps its own, whatever the app had selected; a model
        // named on the command line replaces it
        sim.run(flash(Some((board::Board::Yp3, flag::How::Gui))), &ev).unwrap();
        assert_eq!(sim.flag.map(|f| (f.board, f.how)), Some((board::Board::Yp3A, flag::How::Gui)));
        sim.run(flash(Some((board::Board::Yp3S, flag::How::Cli))), &ev).unwrap();
        assert_eq!(sim.flag.map(|f| (f.board, f.how)), Some((board::Board::Yp3S, flag::How::Cli)));
        sim.run(Cmd::Restore { kind: Kind::Yp3, image: PathBuf::new(), force: false, unsummed: false }, &ev).unwrap();
        assert_eq!(sim.flag, None);
        // a build known for one model: that one, as known, and set as known
        // too; once the build is known as shared, that flag goes
        sim.board = Some(vec![board::Board::Yp3A]);
        sim.run(flash(None), &ev).unwrap();
        assert_eq!(sim.flag.map(|f| f.how), Some(flag::How::Known));
        sim.run(Cmd::Flag(FlagAction::Set(board::Board::Yp3A, flag::How::Cli)), &ev).unwrap();
        assert_eq!(sim.flag.map(|f| (f.board, f.how)), Some((board::Board::Yp3A, flag::How::Known)));
        sim.board = Some(vec![board::Board::Yp3, board::Board::Yp3A]);
        sim.run(flash(None), &ev).unwrap();
        assert_eq!(sim.flag, None);
    }

    /// A build that can't say which model: the install asks before it
    /// writes, and the flag records the answer: tested and confirmed,
    /// chosen, or none.
    #[test]
    fn the_install_asks_which_model() {
        use board::Board::*;
        let _jobs = crate::device::job_lock();
        // answers by what is asked; the sim finds `really` by its keys
        let run = |really: board::Board, answers: Vec<ModelInput>| {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut sim = Sim::new(400.0, None);
            sim.board = Some(vec![Yp3, Yp3A]);
            sim.really = Some(really);
            let job = std::thread::spawn(move || {
                let cmd = Cmd::Flash { kind: Kind::Yp3, package: PathBuf::from("demo.tar.xz"), any_board: false, model: None, pick: None, ask: Some(flag::How::Gui), lang: None };
                sim.run(cmd, &Sink(tx)).unwrap();
                sim.flag
            });
            let mut answers = answers.into_iter();
            let mut asked = Vec::new();
            for e in rx {
                if let Event::Model(Some(step)) = e {
                    if let Some(a) = answers.next() {
                        put_model_input(a);
                    }
                    asked.push(step);
                }
            }
            (job.join().unwrap(), asked)
        };
        let models = vec![Yp3, Yp3A];
        let ask = |failed| ModelStep::Ask { models: models.clone(), failed, new: false };
        let want = |board, how| Some(flag::Flag { board, how, firm: SIM_FIRM });
        // the key test names it, and the owner agrees
        let (f, asked) = run(Yp3A, vec![ModelInput::Test, ModelInput::Yes]);
        assert_eq!((f, asked), (want(Yp3A, flag::How::Tested), vec![ask(false), ModelStep::Looks { like: Yp3A, pick: None, leave: true }]));
        // ... or chooses another
        let (f, _) = run(Yp3A, vec![ModelInput::Test, ModelInput::Pick(Yp3)]);
        assert_eq!(f, want(Yp3, flag::How::Gui));
        // chosen with no test
        let (f, asked) = run(Yp3A, vec![ModelInput::Pick(Yp3)]);
        assert_eq!((f, asked), (want(Yp3, flag::How::Gui), vec![ask(false)]));
        // left to Rockbox
        let (f, _) = run(Yp3A, vec![ModelInput::Leave]);
        assert_eq!(f, None);
        // a test that can't tell (a model this build doesn't fit): asked again
        let (f, asked) = run(Yp3S, vec![ModelInput::Test, ModelInput::Pick(Yp3A)]);
        assert_eq!((f, asked), (want(Yp3A, flag::How::Gui), vec![ask(false), ask(true)]));
        // a YP3-S or YP3-A picked is checked by Right: right, wrong (and
        // the owner agrees, or doesn't), and a player that is neither
        let run_as = |really, boards: Vec<board::Board>, had: Option<flag::Flag>, pick: Option<(board::Board, flag::How)>, answers: Vec<ModelInput>| {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut sim = Sim::new(400.0, None);
            (sim.board, sim.really, sim.flag) = (Some(boards), Some(really), had);
            let job = std::thread::spawn(move || {
                let cmd = Cmd::Flash { kind: Kind::Yp3, package: PathBuf::from("demo.tar.xz"), any_board: false, model: None, pick, ask: Some(flag::How::Gui), lang: None };
                sim.run(cmd, &Sink(tx)).unwrap();
                sim.flag
            });
            let (mut answers, mut asked, mut keys) = (answers.into_iter(), Vec::new(), Vec::new());
            for e in rx {
                match e {
                    Event::Model(Some(step)) => {
                        if let Some(a) = answers.next() {
                            put_model_input(a);
                        }
                        asked.push(step);
                    }
                    Event::Keys(Some(KeyStep::Ask(k, _))) => keys.push(KEY_ASK[k]),
                    _ => {}
                }
            }
            (job.join().unwrap(), asked, keys)
        };
        let sa = || vec![Yp3S, Yp3A];
        let which = ModelStep::Ask { models: sa(), failed: false, new: false };
        let r = run_as(Yp3A, sa(), None, None, vec![ModelInput::Pick(Yp3A)]);
        assert_eq!(r, (want(Yp3A, flag::How::Gui), vec![which.clone()], vec!["RIGHT"]));
        let r = run_as(Yp3A, sa(), None, None, vec![ModelInput::Pick(Yp3S), ModelInput::Yes]);
        assert_eq!(r, (want(Yp3A, flag::How::Tested), vec![which.clone(), ModelStep::Looks { like: Yp3A, pick: Some(Yp3S), leave: false }], vec!["RIGHT", "LEFT"]));
        let r = run_as(Yp3A, sa(), None, None, vec![ModelInput::Pick(Yp3S), ModelInput::Pick(Yp3S)]);
        assert_eq!(r.0, want(Yp3S, flag::How::Gui));
        let r = run_as(Yp3, sa(), None, None, vec![ModelInput::Pick(Yp3S)]);
        assert_eq!((r.0, r.1), (want(Yp3S, flag::How::Gui), vec![which]), "couldn't tell: the pick stands");
        // a second install: the flag's model, another picked, both named;
        // the new one is checked, the old one stands as it was
        let had = |b| want(b, flag::How::Gui);
        let gui = |b| Some((b, flag::How::Gui));
        let differs = ModelStep::Differs { had: Yp3S, pick: Yp3A };
        let r = run_as(Yp3A, sa(), had(Yp3S), gui(Yp3A), vec![ModelInput::Pick(Yp3A)]);
        assert_eq!(r, (want(Yp3A, flag::How::Gui), vec![differs.clone()], vec!["RIGHT"]));
        let r = run_as(Yp3A, sa(), had(Yp3S), gui(Yp3A), vec![ModelInput::Pick(Yp3S)]);
        assert_eq!(r, (want(Yp3S, flag::How::Gui), vec![differs], vec![]));
        // a stock version rockslop hasn't seen: every model without a
        // touchscreen; the key test sees one with it
        let new = ModelStep::Ask { models: board::BUTTONS.to_vec(), failed: false, new: true };
        let r = run_as(Yp3C, vec![], None, gui(Yp3), vec![ModelInput::Test, ModelInput::Yes]);
        assert_eq!((r.0, r.1), (want(Yp3C, flag::How::Tested), vec![new.clone(), ModelStep::Looks { like: Yp3C, pick: None, leave: false }]));
        let r = run_as(Yp3A, vec![], None, gui(Yp3A), vec![ModelInput::Pick(Yp3A)]);
        assert_eq!((r.0, r.1), (want(Yp3A, flag::How::Gui), vec![new]));
        // the same pick: nothing to ask
        let r = run_as(Yp3A, sa(), had(Yp3A), gui(Yp3A), vec![]);
        assert_eq!(r, (want(Yp3A, flag::How::Gui), vec![], vec![]));
    }
}

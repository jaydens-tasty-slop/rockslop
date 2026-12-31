# TODO

## Players: one model each, and picking the right one (user, 2026-12-11)
- Models that look nothing alike can't share a 3D model (the YP4 family
  borrows the YP3's body today). Each board gets its own 3D model, drawn
  from photos of it.
- Players can't be told apart from what they look like. Then either:
  - detect them in stock's USB mode and reboot them into download mode
    from there (as the TS17 kick does), so rockslop tells the model
    itself; or
  - a short quiz with pictures, a minimal and obvious decision tree
    ("Does it have a touchscreen?" -> "Volume keys on the side?" -> ...),
    that ends at one model and its download-mode steps.
- Build the quiz even with detection working: it stays the backup for
  getting a player into recovery mode (a dead or Rockbox-bricked one has
  no stock USB to detect).
- The quiz is rockslop, so it's EXTRA: high-effort visuals (the 3D models
  turning to show the part each question asks about, lit up), not a plain
  form.

## Known chip, unknown firmware: steer to triage (user, 2026-12-13)
- If the chip family is one rockslop knows (SL6801 YP3, SL6806 YP4,
  Actions Lark) but not the unit's firmware, still offer "this is a bad
  idea, flash anyway?": big warnings that it probably won't work. Today
  that's the unknown-model stop plus a plain click-through.
- The main path there is triage instead: gather everything that platform
  can tell us and pack it into an archive for an issue (the plan's
  "Triage Mode" in ../week-of-rockbox.md: chip, ROM dump, register and
  button states, LCD family, RAM-only tests, a quiz on the buttons,
  photos, a prefilled issue link; GUI and CLI).

## Triage mode (user, 2026-12-13)
Aim: from one archive the user uploads, tell a supported variant (then
just say "this is a YP3-S: install") or build a new one remotely.
- Passive, from download mode, nothing written: chip and boot ROM ids,
  the flash chip's id, the whole flash and the boot ROM. A RAM-only helper
  payload reads PMU registers (no PMU writes), GPIO inputs with pulls on
  and off, every ADC channel, and the LCD controller's id over the known
  pinouts.
- Active, with the user: "press each button in turn" while the payload
  samples (the button map and ladder thresholds); "do you see a red
  screen? upside down?" from a known LCD init (panel, orientation,
  RGB/BGR); backlight on/off; a tone (only if the quiz says it has a
  speaker, else headphones) for the amp pin.
- Quiz with pictures: touchscreen, keys and where, power slide or key,
  speaker; photos the website needs.
- One archive with all of it (firmware and ROM dumps included), and a
  prefilled issue link on jaydens-tasty-slop/rockbox; the user attaches
  the archive. GUI and CLI.
- Order: SL6801 first (rockslop already runs a payload there), then Lark
  (ADFU running RAM code: ask ts17), SL6806 (does its ROM run RAM code?
  ask yp4). Each port writes its payload; rockslop runs it, streams the
  results, drives the active tests and packs the archive.
- Done (v0, passive): USB ids, strings and serial, the quiz's answers,
  the whole flash in download mode, the SL6801's boot ROM; a stored .zip
  with `triage.json` in the backups folder, and a prefilled issue link.
  GUI (unknown-player path, TRIAGE IT on the bad-idea warning) and
  `rockslop-cli triage`.
- Next: the boot ROM on the Lark and SL6806 (no read path reaches it
  yet), and the helper payloads and active tests above: their hook is
  `helpers()` in device/real.rs.
- Key test, two more steps (yp3-a's blind read of the YP3-S and YP3-A
  kits, 2026-12-15; the kits were enough to start a port):
  - A chord: hold two keys together (Up+Left). On the YP3-S it reads as
    Left alone (ladder 0x02a), which forced another Home chord, found
    only after the keymaps were done.
  - The rest reading again with the card out: the YP3's ladder idle
    moves with the card (0xe7x in, 0xfdx out).
  Leave the panel (controller, colour order, offsets) and the TE line to
  the stock RE: no panel reads from triage until a read-back path is
  proven. Speaker and whether the slide switch cuts the battery are
  questions for the quiz, not the key test.
- The pasted report judges an install without the kit (src/device/prints.rs).
  Still missing there: the SL6806's and the Lark's key levels (no key test
  yet), their panel records, the SL6806's version name (only its build time)
  and the Lark's version.

## Bug: the card sync can take another player's card (Ts17, 2026-12-18)
`rockslop-cli flash PACKAGE --yes` (f3ecad7, on the bench laptop) flashed
a TS17 while an M7 running Rockbox sat in USB storage. Waiting for "Rockbox's
USB disk", it took the M7's (the only Rockbox disk there yet), removed 7
"stale" plugins and codecs from it and wrote 1269 TS17 files onto it.
Fixed (local, ships with the next release; its two new strings need
translating then):
- Linux: a Rockbox disk counts only on the flashed family's Rockbox USB id
  (`Kind::rockbox_pids`, read up sysfs).
- Everywhere: the family's Rockbox disk on the computer just before the
  flash restarts the player is another player's (as the YP4's by-hand
  restart already had it); two at once is E505's "unplug the others".
- Everywhere: a card whose `.rockbox` (rockslop.txt `target=`,
  rockbox-info.txt `Target:`) names another family's model is left alone
  (E507 if no other turns up).
Left: macOS and Windows don't read a disk's USB id yet, so there another
family's lone disk turning up after the restart is caught only by its
card's marker; two YP3s, one in USB storage, still need the user to
unplug one (no port match yet). A real run with two families' players in
USB storage at once, when there's a rig slot.

## YP3 family: the model goes in flash (user, 2026-12-18)
Why: rockslop issue 17. A YP3-A on a stock build that some YP3s carry too
(FIRM 0x178418) read as a YP3 from its partition table, in rockslop and
in Rockbox, and Rockbox ran it as one: a garbled screen. The package is
the same for every YP3-family model, so today the model the user picks
changes nothing on the player; Rockbox guesses at every start.
- **The flag.** Every YP3-family install writes the model to flash,
  after the images verify: the record planned on 2026-12-16 (sector
  0x1FB000: magic, version, how the model was decided, stock's FIRM
  length, the model's id, CRC32). RETURN TO STOCK clears it (the restore
  writes the whole window back). Packages may not overlap it.
- **Rockbox trusts the flag first.** Its own start-up detection (its
  list of stock tables, then the key ladder and the YP3-A panel's TE
  pulses) is the fallback when there is no valid flag. This flips the
  12/16 plan, which put the stock list first: issue 17 shows the list
  can be wrong. Rockbox side: yp3-a.
- **Sure: no questions.** Firmware known for exactly one model that
  matches the pick (or no pick: `rockslop-cli flash yp3`): write it, as
  how 1 (a known build). Only that is ever recorded as how 1.
- **Unsure** (unknown firmware, or a build several models share), with
  no flag of its own: before anything is written, the question: choose
  the model, TEST ITS KEYS (triage's key capture: Right then Left, or
  Vol+ and Vol- on a player with no Right; "the keys look like a YP3-A.
  Is it?"), or LEAVE IT TO ROCKBOX (no flag). Presses, not the idle level
  alone: the YP3's idle moves with the card. It offers only the models
  the build and the package are for.
- **A reinstall keeps the flag.** The unit's own current flag stands, no
  question, unless it is how 1 for a model the build no longer names
  alone (then the question, and with no answer the flag is erased: a
  stale how 1 would set the charge current).
- **A choice may override detection** (user, 12-18): Rockbox charges at a
  model's own current only for how 1, at 150 mA for how 2-4, so a wrong
  choice is safe. The GUI never offers a model the build disagrees with;
  the CLI's `flash yp3-a` wins over the build and the flag (a warning
  says what Rockbox is told, and `board-flag set` to change it).
- **Try another model fast.** The firmware is the same, so another model
  rewrites only the flag sector: WRONG MODEL? PICK ANOTHER on the done
  screen, and `rockslop-cli board-flag show | set MODEL | clear` (set
  records how 1 when the table names that model alone; clear never
  erases a sector holding other data, as rockslop issue 9's YP3 does).
- **Gaps:** the YP3-V's keys are on ADC channel 0, which triage doesn't
  read yet (its boot loader names it anyway); the T28M's key levels were
  measured in Rockbox, not yet in download mode; the YP3's Left/Right on
  the key pad (GPIO3.12, one each way) is inferred, not measured.
- Done on branch board-flag (2026-12-18), in the sim and tests only.
  Before the release: a YP3 and a YP3-A through the key test by hand;
  yp3-a's end-to-end check (rockslop writes, `arb yp3 board-flag show`
  reads, Rockbox boots on it); the T28M's keys in download mode.
- Replaces the "ITS FLASH SAYS YP3" question (branch next, 59d96c4),
  which the user found confusing, and the 12/16 plan's key test on every
  unknown build.

## Next (2026-12-14)
- YP4 family: rockslop's own RAM payload (yp4's svc from auto-rockbox
  targets/yp4/payload, frozen from a pinned arb commit and pinned by
  sha256): restart the player at the end (OP_BOOT, as `arb yp4 boot`),
  show the battery (PMU 0x47/0x30/0x2e, yp4's power.py), and stop the
  charger at 4180 mV (PMU[0x17] bit 2). INIT before anything staged.
  Bench run with yp4 after Tue 12/15 19:01; no OP_BOOT into Rockbox with
  the YP4's panel on until yp4 says the PMU set-up is in.
- TS17, TS28 running Rockbox: ask it over USB to restart in download mode, as the
  YP3's (the same request to 1209:0002 and 1209:0003; comes back as 10d6:10d6).
  Only builds since 12/22 (TS17) and 12/24 (TS28) answer: keep the key steps as the
  fallback. Unmount its card first. ts28 will try it before the TS28's 1.0.

## Before every release
In simulation, with the public packages, `ROCKSLOP_USB_PORT=5-1` (the made-up
player's port; nothing real may be on it):
- The strict suite, `CI=1 cargo test --release`: also every text in every
  language.
- `a_real_package_on_made_up_players` (each YP3-family model: install, update,
  back to stock), `real_packages_keep_the_model` on our own stock backups,
  `a_real_lark_package_there_and_back`.
- A restore with the player's own boot loader but another partition table is
  refused, forced or not (`stock_with_its_table_elsewhere`).
- `packaging/released.py`'s table holds every card file of the public packages.
- What becomes public: no names, home paths, device records, Bluetooth
  addresses or stock bytes.

## New stock builds from users (2026-12-22)
- YP3-A3: the MP230 (rockbox issues 42 and 73) and the K177 (issue 71), one
  board (F-0353). Partition table at 0x11000, FIRM at 0x12000: takes only a
  package with `layout=0x11000`, made by `mkpkg.py yp3mp230 --bin flash.bin`.
  Known by its boot loader's payload, header words and whole table line: two
  tables, by stock's FIRM length (0x16f050, 0x179970). Another stock says
  E304: ask for a triage kit and add its row to `BOOTS`. The model flag's id
  goes by the same length (`yp3-mp230`, `yp3-k177`). Not in the quiz (its
  flash tells, its looks don't). Run on the simulated player alone, no real
  one. Open: how it is switched off, and a photo for its picture (the YP3-A's
  now). `port_issue` goes with its first ordinary release.
- The K177's Up key: no real one has been read yet, so its first install asks
  for a press. Once a kit shows it in 0x6a0..0x82f, that question can go.
- Rockbox issue 44's player says K177 too, with stock's FIRM length 0x178568
  and Up at 0x9e2, in the YP3-A3's Down band: E304, until its kit is here.
- YP3-T24M (rockbox issue 52, the Jolike M4): device record T90008, the
  T28M's, so rockslop says "looks like the YP3-T28M" (E158). Its kit has
  Rockbox on it: no stock hash until the owner's first backup.
  No proven way to tell the two apart (F-0307); its table's FIRM length,
  0x1c7488, is only a tiebreak. Not to be taken as a T28M:
  another panel list, charge 200, not 300 (F-0304, F-0306). A board of its
  own here once it has a build.
- rockbox issue 5's unit (table sha256 4dad6e02, FIRM 0x1b16f0): board not
  known; waits for its owner's flash image.
- Rockbox issue 57 (Sounce) may be issue 61's player (a YP3 with the YP3-V's
  boot loader, listed): the same stock version and keys. No kit yet.
- `rockslop-cli releases yp3-c` lists only the normal releases (7e61c5ca10 as
  "latest"), not the model's own test build; `fetch` and `flash` pick it.
- YP3-C (rockbox issue 60): known, refused (E159) until a package lists
  `yp3-c` in its `boards=`. When yp3-a's build has it: `port_issue` goes, and
  the site needs its page (SEE PICTURES links there). Hands: the
  owner's first install; the kit gave no other unit.
- `rockslop-cli flash` and `fetch` for a model no release lists yet download
  the family's newest package without a word; `flash` refuses it (E159) only
  after reading the player. Say it before the download, as the quiz does. The
  demo doesn't refuse at all: it installs that package on a YP3-C.
- "It looks like the YP3-S or YP3-A: no device record" was wrong for issue
  61, on the payload screen too: say no more than the flash shows. Goes with
  the rows above.
- Triage asks for "power" where the side key may be M (issue 60's owner
  pressed M for it): name M in the question.
- Triage on Windows: the serial now comes from Windows where libusb can't
  open the player (issue 61). To run once with a player on Windows. A
  TS17's download mode without WinUSB still says NOT YET there (no chip id).
- At ship: translate E137, E254, ACCESSIBLE BUILD and its line under
  it, and check the wording of the errors as strings.txt keys. Hands: a TS17 on stock on Windows, with
  and without WinUSB for 10D6 10D6 (rockslop issue 18).

## No brakes: what it may still go past (2026-12-22; the user decides)
`device/bench.rs` runs every layout through the install code in simulation;
its `OPEN` list is what can still lose a boot region, with
`--all-gas-no-brakes-brick-my-player` or a restore with `--effing-send-it`.
- Make absolute, as E304 is (each is an area rockslop can't vouch for):
  - E264, E265 (TS17 family: no table, or fw0_sys elsewhere). The worst:
    the recovery stage may reach into what is written, and nothing then
    answers the keys (L-F-0012, 0016, 0017).
  - E302 with FIRM not at 0xE000, and a YP3-family boot header that isn't
    "HLKJ" with its table at 0xD000. The same for a restore. Download mode
    is in the ROM: the unit's own backup brings it back (tested).
- Make absolute, the firmware alone: a YP4 or D30 package on an M7 (E156;
  FIRM starts at 0xC000, so it can't start); on the TS17 family another
  model's stock image (it takes the rescue stub away).
- Low battery (E270): keep. (A TS17 restore now writes the stub's sector
  last, so one cut short still answers the keys; simulated at each step.
  Hands, 2027-01-02: restore a TS17 to stock, pull the cable halfway,
  hold Down with USB in: download mode, and the restore again ends well.)
- Keep: E156, E158, E159, E301, E303 on the known layout, E263. The boot
  loader stays, and the backup goes back over download mode.

## Restore: the image written may not be the one agreed to (2026-12-23)
- Done 2026-12-24: half-written flashes and other models' images aren't
  offered; of several backups that differ the user picks one; and a restore
  writes the image agreed to or nothing (E432 names those that fit).
- An image that fits is written though the unit's own backup is here too:
  it can be another stock build of the same model. The fingerprint could
  tell: on a YP3 it is a CRC of settings that change as it runs, so a match
  proves it and no match proves nothing.
- The unit's own backup, of a build rockslop doesn't know and without its
  checksum, beside another unit's good one with the same table and another
  build: the other one is taken with no word about the own one.
- A damaged card copy that an older version took from the card got a valid
  checksum here: nothing in the file tells (the YP4 family's table does).
- The TS17 family's probe reads no fingerprint: two of its stock backups
  that differ always ask, though one may be the unit's own.
- `backup::altered` has no partition table to go by on the TS17 family: a
  stock there altered with no rescue stub in it counts as stock.
- A YP4-family pick from the list carries over to another player of the same
  model plugged in next (its probe names the model, and the table is the
  same); the restore's own checks let it through.
- A backup named `-other` that is really stock isn't offered: only those
  named `-stock` are looked at.
- Two units with the same settings sector have the same fingerprint: the
  backup of one counts as the other's own.
- `backup::from_card` takes the newest stock image on the card; two there
  that differ aren't asked about.
- An install cut within its first 18% or so stops the next one at E158. That
  is safe, but the text could say what happened and what to do.
- There is no TS28 stock in `KNOWN`: a good TS28 backup always reads "not
  recognised", and one without its `.sha256` needs the user's yes.
- The saved release list can show a release that was withdrawn, offline.

## Accessibility (2026-12-22)
- The accessible build (`rockbox-yp3access-<tag>`, flavour=accessible) is
  offered once a release has it. Still to do: an install of yp3-a's test
  package on a player, and a switch back to the ordinary build.
- Screen-reader users are sent to rockslop-cli. Nobody has listened to it
  with NVDA, VoiceOver or Orca yet.
- The GUI: reachable with AccessKit, but a project of about 1,000 to 1,500
  lines: hooks in the vendored miniquad (Windows and macOS attach before the
  window shows), keyboard focus for every button, a description of each
  screen, and spoken progress. Not started.

## From players (2026-12-27)
- Both key tests from Windows ended with E224 (errors 31 and 121). A command
  that writes no flash is sent once more now, and the player is asked
  something each second while a question is open; the cause isn't known yet.
- The card copy can take 12 minutes for 113 MB on a slow card: say so, with
  what is left, so nobody unplugs it.
- The YP3-T24M is shown with the YP3-T28M's picture: it needs its own.
- YP3-T24MS (rockbox issue 66) and P20 (rockbox issue 67), named since 12/29,
  no Rockbox yet: the P20's edges in its model are the D30's, a guess;
  the YP3-T24MS's thickness. With their first packages: the P20's own TONE
  place (`sl6806::TONE_P20`) and its flag, always written; the YP3-T24MS may
  use the language slot inside its own FIRM.
- YP3-M800 (rockbox issue 72) and YP3-B27 (issue 68): one design, two panels,
  told apart by stock's key table alone (f00, f50). Rockbox's own image holds
  one of the two runs of words `left_behind` looks for, so only what lies past
  0x150000 counts: look again if an image ever grows past that. `port_issue`
  goes for the M800 once a normal release lists it. Its photos show only the
  front and back: which key on the right edge is Power, and where the card and
  the jack are, is a guess in its picture until its owner sends the sides.
  The B27 is known by the partition table of the one player read (issue
  68's, with somebody else's Rockbox on it) or by its stock's set-up. One
  with another table and no stock left is refused as unknown (E158): FLASH
  ANYWAY with a package that knows it writes its flag. No unit with stock on
  it has been read, so its stock isn't listed in `KNOWN`.
- Touch keys have been seen on one real player, a YP3-M800, in download mode:
  all seven, Menu and Back too (its triage kit). On a real YP3-S, which has
  none, triage says "no answer" and puts the bus back (12/29).
- Triage leaves the key ladder's ADC clock on (gate bit 20) and GPIO3.0
  analog: put them back too.
- The key test and the screen question have only run in simulation, or with
  key readings fed in: a real press of a right and a wrong pick is due.

## From the review of 2026-12-28 (for the release after this one)
- A Windows set to ignore a device's serial (a registry setting) shows the
  YP3 without one: E286. Then only another way of reading it would help
  (the hub's descriptor request).
- YP3-A2 (rockbox issue 65): its download key is from its owner's word
  (Left), and nobody has installed on one yet. `port_issue` goes once a
  normal release lists it.
- The signs of a board in its stock (`board::set_up`: charge setting, key
  bands, panel reset; F-0327, F-0328) are in triage's report, and stop a
  device record they contradict. They name no player by themselves: one stock
  build can sit on two boards.
- Triage's CARD DETECT line (GPIO1.6, GPIO3.12): a real YP3-A with its card in
  reads low on both (12/29), where only GPIO3.12 was expected. Not yet known:
  whether its GPIO1.6 is held low, or the reading can't show a high. A YP3-S
  has to tell; until then the line proves nothing about a board.
- An owner's own version of a theme of ours, under our name, is written over
  by an update (it always was; the README says so).
- `packaging/released.py`: run it over all public packages before the next
  release of rockslop, so cards from before the list are cleaned up too.

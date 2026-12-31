# rockslop

**[rockslop.jayd.ml](https://rockslop.jayd.ml)** ·
**[report a bug](https://github.com/jaydens-tasty-slop/rockbox/issues)**

A completely normal [Rockbox](https://www.rockbox.org) flasher. It installs
Rockbox on three families of cheap MP3 players, and puts them back to
stock:

- **YP3**: SmartLink SL6801, 2 MiB SPI NOR, 128x160 LCD, firmware `yp3_*`.
  It comes as several models that look the same on USB: the YP3 (click
  wheel, reset button), the YP3-S and the YP3-A (round pad, power slide
  switch). rockslop tells them apart by their boot loader and partition
  table, which nothing writes (so also with Rockbox on them), and by their
  stock firmware, each matched exactly, shows the model, and only flashes
  a release onto the models it lists. A player whose boot region or
  firmware rockslop has never seen is an unknown one, whatever it looks
  like: a big warning, triage first, and you can still go ahead
  (FLASH ANYWAY; `--any-board` in the CLI). On a player like the YP4, M7
  or D30 that can damage the screen for good, as it may be another one, and
  going back to stock doesn't undo that. rockslop stops by itself where the
  player's own firmware has data in the places it would use. A new stock version on a boot
  loader rockslop knows is an ordinary install: rockslop asks which model
  it is, and writes only inside the player's own firmware partition. One
  that rockslop knows to be another board's, or whose device record gives a
  model it doesn't know, is an unknown player too.
- **TS17**: Actions "Lark" (chip 0x2351), 4 MiB SPI NOR. The **TS28**
  (touchscreen, same chip and layout) is the same family with its own
  build: rockslop tells them apart by the model name in the flash
  (`xlx_..._TS17_...` / `xlx_TS28`), and by Rockbox's USB id once it runs
  Rockbox, and takes the matching release (`rockbox-ts28-*`).
- **YP4**: SmartLink SL6806, 4 MiB SPI NOR. The **M7** and the **D30**
  (touchscreen) are the same family, each with its own build. Their
  download mode has the YP3's USB id; rockslop tells them apart by its
  serial. rockslop knows each one's stock firmware (YP4 1.3.3, M7 1.3.7,
  D30 1.3.0), and tells them apart by their partition tables too, which
  it never writes, so also with Rockbox on them. The **P20** has the D30's
  boot loader and names with another screen: only its table tells, and it
  has no Rockbox yet, so rockslop installs nothing on it. A table it doesn't know
  (a YP4 or D30 from another stock version, say) leaves the model you
  pick to decide. rockslop drives their flash with the boot ROM's own
  commands, and writes only from each unit's firmware partition (FIRM)
  up to its settings (PSMP), as its own partition table gives them. The
  ROM can't read the battery, so rockslop asks you whether it's charged
  first, and refuses if it isn't. rockslop can't restart them: after the
  flash you unplug the player and hold its power key, and once you plug
  it back in, Rockbox shows its card over USB and the card files go on.
  If that doesn't work, a card reader does the same: see
  [With a card reader](#with-a-card-reader).

The YP3 family has an **accessible** build in releases that carry one
(`rockbox-yp3access-<tag>`): it speaks its menus, in English, on a black
and white screen. Tick ACCESSIBLE BUILD on the payload panel, or pass
`--accessible` to the CLI (`--standard` goes back). The choice is
remembered. The voice is on the card, so the player is silent until the
card is filled.

Switching between the two is an ordinary flash: the firmware is rewritten,
and on the card only what an older package left is removed (see
[What a flash does](#what-a-flash-does)), so settings, themes and playlists
stay. One exception: a build that can't load the
other's themes names their settings in its package (`reset=`), and a
switch to it drops them from `config.cfg` (and Rockbox's pending
`config.cfg.new`). A build that loads its settings again when USB lets go
(`usb-reload=yes`) shows the new look at once; with an older one, restart
the player before changing any setting, as the build running during the
sync has the old ones in memory. rockslop notes the installed build in
`.rockbox/rockslop.txt` on the card, so an upgrade of the same build keeps
everything.

`rockslop` is the graphical flasher and `rockslop-cli` is the command-line
one. Both are single native binaries for Linux and Windows (x86-64 and
arm64) and macOS (universal).

Builds are on the [releases page](../../releases). Every push to `master`
publishes one, named after its commit's time (UTC) and hash, e.g.
`20261028_141519-1a2b3c4`; the app shows it under the logo and
`rockslop-cli --version` prints it. Linux binaries need `chmod +x` after
downloading.

## With a screen reader

Use `rockslop-cli`, the command-line one. The graphical `rockslop` draws
its whole window itself, so a screen reader finds a window title with
nothing under it, and most of its buttons need a mouse. `rockslop-cli`
does the same installs as plain text: nothing is redrawn, every question
says what to type, and keys are described by where they are on the player.
Adding `--demo` to a command tries it on a simulated player.

The YP3, YP3-S, YP3-A and YP3-V speak only with their accessible build:
add `--accessible` to the `flash` command below. If no release has it yet,
rockslop says so and installs nothing.
Some other players' Rockbox has no spoken menus yet: the player's page on
[the website](https://rockslop.jayd.ml/players/) says, under "Voice and
spoken menus". Check before you install.

**1. Get it.** Download the file for your computer from the
[latest release](https://github.com/jaydens-tasty-slop/rockslop/releases/latest)
into your Downloads folder, then open a terminal and type the lines given.

- **Windows**: `rockslop-cli.exe` (on ARM, `rockslop-cli-arm64.exe`). In
  PowerShell:

  ```
  cd ~\Downloads
  Unblock-File .\rockslop-cli.exe
  .\rockslop-cli.exe quiz
  ```

  The YP3 family needs no driver. The TS17 and TS28 do: see *Platform setup*.
- **macOS**: `rockslop-cli-macos`. In Terminal:

  ```
  cd ~/Downloads
  chmod +x rockslop-cli-macos
  xattr -dr com.apple.quarantine rockslop-cli-macos
  ./rockslop-cli-macos quiz
  ```

  If a later command says it has no permission to open the player, put
  `sudo` and a space in front of it.
- **Linux**: `rockslop-cli-linux-x86_64` (or `rockslop-cli-linux-arm64`).
  The two `sudo` lines let you use the player without being root:

  ```
  cd ~/Downloads
  chmod +x rockslop-cli-linux-x86_64
  sudo curl -o /etc/udev/rules.d/70-rockslop.rules https://raw.githubusercontent.com/jaydens-tasty-slop/rockslop/master/packaging/udev/70-rockslop.rules
  sudo udevadm control --reload
  ./rockslop-cli-linux-x86_64 quiz
  ```

**2. Find out which player it is.** The last line above asks a few
questions, most of them answered by touch, and ends with the command that
installs Rockbox on that player, such as `rockslop-cli flash yp3-s`. In
that command and those below, type the program's name as you did above
(`.\rockslop-cli.exe flash yp3-s`).

**3. Install.** Put a microSD card in the player, formatted FAT32 (see
*Format a card FAT32*), and run that `flash` command. It:

1. downloads the latest Rockbox for the player;
2. the first time on a computer, reads out a waiver: type `NO BACKSIES`
   and press Enter to go on;
3. says which key to hold while you plug the player in, and says when the
   player is found (it waits five minutes; `--wait 900` makes that
   fifteen). The YP4, M7 and D30 are asked about first;
4. asks whether to back up and flash: type `y` and press Enter;
5. may ask which model it is: type its number, or `t` to have two of its
   keys tested;
6. backs up, writes, restarts the player and fills the card, which can
   take several minutes, and says "done: unplug the player".

An error starts with a number, which [ERRORS.md](ERRORS.md) explains. If
only the card is left to do, it says so, with the command for it.

**4. To go back to stock**: `rockslop-cli restore` and the player's name.
`rockslop-cli --help` lists the other commands.

## Before the first flash

The first time **FLASH** is pressed on a computer, rockslop asks you to
sign a waiver before it writes anything. It starts by saying how this
software was made: rockslop and the Rockbox ports are 100% vibe-coded, no
human has ever looked at the code, and testing on real players is all the
checking it has had. Then come three points:

- **This can brick your player.** Rockbox on these players is unofficial
  and experimental, and a flash that goes wrong can leave a player dead
  for good.
- **Your warranty is void.** Treat the player as yours to fix from then on.
- **Don't take it back.** Never return a flashed player, claim on it, or
  complain to the seller or the maker. If flashed players come back, the
  next batch gets locked down, and that's the end of Rockbox on them for
  everyone.

You tick each point, then hold **HOLD TO SIGN**. There are no backsies.
The signature is kept in rockslop's data folder (`waiver`, beside
`backups/`). `rockslop-cli flash` asks too: you type `NO BACKSIES`, or
pass `--no-backsies`; an image with `--effing-send-it` too. `--yes`
doesn't sign the waiver. The demo shows the
waiver on every flash and never saves the signature. Returning to stock
never asks.

## Format a card FAT32

Rockbox reads FAT32 cards (FAT16 too), not exFAT. Cards of 64 GB and up
(SDXC) come from the factory formatted exFAT, and rockslop stops before
writing anything to one (E511). Put in a FAT32 card, or format this one:

1. **Copy the card's files to the computer first.** Formatting erases them.
2. Format it FAT32: one partition, on an MBR (DOS) partition table,
   partition type 0x0C (FAT32 LBA).
   - **Linux:** find the card with `lsblk` (say `/dev/sdX`) and unmount it.
     Then `sudo sfdisk --part-type /dev/sdX 1 c` and
     `sudo mkfs.vfat -F 32 -n ROCKBOX /dev/sdX1`. Check the device name
     twice: these erase whatever they're given.
   - **macOS:** Disk Utility, View > Show All Devices. Select the card
     itself (not the volume under it), then Erase with Format
     "MS-DOS (FAT)" and Scheme "Master Boot Record". This works for any size.
   - **Windows:** for cards up to 32 GB, use File Explorer's Format with FAT32.
     For larger cards, Windows won't make FAT32. Use [Rufus](https://rufus.ie)
     (free) instead: Device: the card; Boot selection: Non bootable;
     Partition scheme: MBR; File system: Large FAT32; START.
3. Copy the files back, put the card in the player, and press
   **SYNC THE CARD** (or flash again).

Rockbox mounts FAT whatever the partition type says. 0x0C is what other
devices expect.

## What a flash does

The firmware comes from the
[Rockbox releases](https://github.com/jaydens-tasty-slop/rockbox/releases).
Once a player is picked, rockslop downloads the latest release for it
while the player is plugged in. It keeps the last three per player in its
cache folder, so a reflash, or one offline, doesn't download again. Click
the version to pick an older one. **USE A FILE** takes a package file
instead, as does a file dropped on the window.

1. **Link.** Put the player in download mode (below). The flasher finds it,
   kicks a TS17 from stock into its boot ROM, and probes the CPU, the flash
   chip and the battery. If the battery is below 3.3 V it refuses.
2. **Backup.** The whole flash is read and saved before anything is
   written (see *Backups*). This step is never skipped.
3. **Verify.** The package's checksums are checked. Then the player's boot
   sectors are compared against the package's expectations, and a player
   that doesn't match is refused.
4. **Write.** Only sectors that differ are erased and programmed. Every
   sector is checksummed on the device afterwards.
5. **Reboot** into Rockbox. When its USB disk appears, **Sync** copies the
   card files onto the microSD card, reads each one back against its
   SHA-256, and ejects the disk. A file the card already holds as the
   package has it is only read and compared, not written again, and one
   that differs is written from its first difference on, so a reflash
   copies just what changed. If there is no card, the flasher waits
   and asks for one. If Rockbox shows no disk at all, its USB Mode is
   probably Charge Only, and the flasher says where to change that. A copy
   of the stock backup goes onto the card too, as
   `.rockbox/{player}-{unit}-{time}-stock.bin` (see *Backups*).

   If only this step fails, the firmware is in already: **SYNC THE CARD**
   on the failure screen (or `rockslop-cli sync`) does the card again with
   the player running Rockbox, with no Down+RESET.

**Return to stock** writes a backup back the same way. It is always on
offer: it takes this computer's stock backup, else the one on the card of
a player plugged in running Rockbox, else asks for the file.

**TS17 rescue stub.** A new Rockbox install on a TS17 writes a 4 KiB
rescue stub at `0x14000` first and verifies it, then writes Rockbox behind
it at `0x15000`. Later flashes never touch it, even a stub that isn't
rockslop's (that is logged). Returning to stock removes it; the next
Rockbox install counts as new again. If the player won't start: hold the
D-pad's Down button (or the power button), plug in USB, and keep holding
about 3 seconds. The screen stays dark; rockslop will find it. Holding the
power button about 7 seconds restarts the player.

### What an update removes from the card

Files an older package of ours put there and the new one doesn't have, if
nobody changed them and nothing on the card uses them: retired plugins,
fonts no theme needs any more. Everything else stays: your music, settings,
playlists and saved games, and also plugins, themes and fonts you added or
edited, wherever they are. A font or picture of ours stays too while a
setting or a theme in `.rockbox`, or a `.cfg` in the card's top folder, names
it.

rockslop knows its own files by a list it keeps on the card
(`.rockbox/rockslop-files.txt`), with a checksum for each. A card from before
there was a list is compared with the files of the public releases.

Switching between the ordinary and the accessible build is no update: only
the other build's plugins, codecs and voice go, and its themes stay for the
way back.

A plugin that you added to `.rockbox/rocks` stays, but Rockbox only starts one
made for the very build it runs: for any other it says "Incompatible version".
That goes for plugins a test or development build of ours left there too, as
rockslop doesn't know those files. And a file of ours that you changed is
written over when the new package has it as well: save your own version of a
theme under a name of its own.

### With a card reader

For every player, when its disk doesn't show up over USB, or if you prefer
it. The firmware goes into the player over USB either way; only the card's
files take this route.

1. Flash the player as usual. If the card step fails, the firmware is in
   already.
2. Switch the player off (the YP4, M7 and D30: unplug USB and hold the power
   key 10 seconds or more, let Rockbox start, then switch it off) and take the
   card out.
3. Press **USE A CARD READER**, or run `rockslop-cli reader PLAYER`
   (`rockslop-cli reader yp4`), and only then put the card in the reader:
   rockslop takes the card that turns up after it began to wait, and asks
   before it writes to it.
4. When it says so, put the card back and switch the player on.

The card must be FAT32, and its files must be from the same version as the
firmware: `rockslop-cli reader yp4 VERSION` takes another one than the newest.
A language you picked is in the player's flash, not on the card. The voice is
on the card: a YP4, M7 or D30 speaks its menus once the card is filled.

## Download mode

| player | how |
|---|---|
| YP3 | unplug it and power it off (hold the centre key; it won't power off on USB). Then hold **Down** (bottom of the wheel) while connecting USB, and let go once it is found. Or hold Down and tap **RESET**. |
| YP3-V, YP3-M800, YP3-T28M, YP3-T24M | unplug it and power it off (hold **Power**, on the side). Then hold **Vol+** while connecting USB, and let go once it is found. |
| YP3-T24MS | unplug it and slide the ON/OFF switch off. Then hold **Vol+** while connecting USB, and let go once it is found. (No Rockbox for it yet.) |
| YP3-A3 (its own firmware says MP230) | unplug it and switch it off. Then hold **Right** on the round pad while connecting USB, and let go once it is found. (No Rockbox for it yet.) |
| YP3-C | unplug it and power it off (hold the centre key). Then hold **M** (the lowest key on the side) while connecting USB, and let go once it is found. |
| YP3-S | unplug it and slide the power switch off. Then hold **Left** on the round pad while connecting USB, and let go once it is found. |
| YP3-A | the same, holding **Right**. |
| YP3-A2 | looks just like a YP3-A. The same, holding **Left**; if it isn't found, **Right**. |
| TS28 | as the TS17 from stock. With Rockbox on it: switch it off, then hold **Vol+** (the upper key on the right side) or **Power** while connecting. |
| YP4, M7, D30, P20 | switch it off, then hold its key while connecting USB, and keep holding until it is found (about 2 s): the YP4 **M**, the M7 **Power + Vol-**, the D30 **Vol-**, the P20 (no Rockbox for it yet) **Vol+**, **Vol-** and the round key on the front together. Its download mode may close if left alone, so rockslop asks for it again when you press FLASH, and starts the moment it answers. A flash cut short loses nothing for good: the download mode is in the chip's ROM, so connect it again holding its key and flash again. rockslop can't restart it: when rockslop is done, unplug it, then hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more, and it restarts into its firmware. |
| TS17 | connect it, switched on. Stock firmware is kicked into download mode automatically. If Rockbox is already running, or the player won't start, unplug it and switch it off, then hold **Down** on the D-pad (or **Power**) while connecting and keep holding about 3 s: the screen stays dark. Or, in Rockbox, pick System > Debug (Keep Out!) > *Reboot to USB download mode*. |

The GUI shows these steps on screen. The CLI prints them.

Leaving download mode (after triage, say; an install restarts the player
by itself, but for the YP4 family). The screen stays dark there, and the
player doesn't switch itself off, so don't leave it like that:

| player | how |
|---|---|
| YP3 | hold the centre key 10 seconds or more: it restarts into its firmware. Or unplug USB and press the reset pinhole without holding any key: it stays off until you hold the centre key. (Plugged in, a reset can land it back in download mode: unplug first.) Unplugging alone doesn't end download mode. |
| YP3-S, YP3-A, YP3-A2 | hold the centre key 10 seconds or more: it restarts into its firmware. Or slide the switch off, unplug USB, then slide it on. Unplugging alone doesn't end download mode. |
| YP3-T28M | unplug USB, then press the reset pinhole without holding any key: it stays off. Hold **Power** to switch it on. |
| YP4, M7, D30 | unplug USB, then hold its power key 10 seconds or more (the YP4: the centre of the d-pad; the M7 and D30: **Power**): it restarts into its firmware. (Unplugging alone left the YP4 in download mode.) |
| TS17, TS28 | unplug USB, then press the reset pinhole, or hold the power key about 10 seconds: it restarts into its firmware. |

A player that isn't listed, or doesn't work: press **TRIAGE** on the first
screen and plug it in (if it asks how to connect, choose **Charge &
Transfer**: in charge-only mode it doesn't show on USB). If it's a chip rockslop knows, in its own firmware,
the screen walks you to download mode key by key, and says DOWNLOAD MODE:
YES once it's there (the screen stays dark); triage then starts by itself,
reads the player without writing anything, and saves an archive: for a
new-player request, or a bug report when its flash says it's a model
rockslop knows. On a YP3-family chip it also tests the keys: press START, then each
key it names (NOT ON THIS PLAYER if there's none), then any others, noting
which they were for the issue.

## Using it

```
rockslop                         # the GUI
rockslop --demo                  # a simulated player; nothing touches USB
rockslop --mute                  # no sound (M toggles it; muting in the app is remembered)
rockslop --lang deutsch          # interface language (below)
rockslop --render-scale 0.5      # render at half the screen's resolution
rockslop --pre-release           # offer every player, released or not: testers install
                                 # one with no release from a package file

rockslop-cli status              # players on USB, and their mode
rockslop-cli check  rockbox-yp3-4.0.tar.xz
rockslop-cli probe  yp3|ts17|ts28
rockslop-cli flash  rockbox-yp3-4.0.tar.xz
rockslop-cli flash  yp3|ts17|ts28 [VERSION]  # the latest release (or VERSION), downloaded first
rockslop-cli flash  PACKAGE|PLAYER --player-lang deutsch  # Rockbox's menus in that language (below);
                                 # an install without it keeps the language the player has
rockslop-cli languages PACKAGE   # the player languages a package offers
rockslop-cli lang-slot PACKAGE NAME OUT [IDS OFFSET,SIZE,XIP]  # the language slot an install would write, as a file
rockslop-cli releases [yp3|ts17|ts28]        # the releases on GitHub
rockslop-cli fetch  yp3|ts17|ts28 [VERSION]  # download one; prints where it went
rockslop-cli sync   PACKAGE | yp3|ts17|ts28 [VERSION]  # only the card, when the flash is done (no Down+RESET)
rockslop-cli restore yp3|ts17|ts28 [IMAGE]   # default: a stock backup here, or on Rockbox's card
rockslop-cli boot   yp3|ts17|ts28        # leave download mode: start what the flash holds (writes nothing)
rockslop-cli board-flag show | set MODEL | clear  # a YP3-family player's model flag (sector 0x1FB000): Rockbox
                                 # trusts it before guessing the model; an install writes it, return to stock clears it
rockslop-cli flash PLAYER IMAGE --effing-send-it  # write any whole-flash image: no checks on what it is
rockslop-cli backups [yp3|ts17|ts28]
rockslop-cli card                # where Rockbox's USB disk is mounted
rockslop-cli quiz                # which player is mine? a few questions about how it looks
rockslop-cli triage [--as-is] [--new]  # a player rockslop doesn't know: read it (writing nothing) for a bug report;
                                 # a known chip in its own firmware: walks you to download mode first (--as-is: don't);
                                 # one plugged in already is taken after 10 s (--new: only one plugged in after the start)
    --yes  (don't ask)  --wait SECS  (default 300)  --demo
    --no-backsies  (sign the first flash's waiver without typing it)
```

**The model flag.** The YP4, M7 and D30 get one as well (sector `0x3F7000`),
so Rockbox never lights another model's panel; there the package names the
model, and nothing is asked. One YP3 Rockbox package runs on every model of
that family, so an install writes the model into the player's flash (last, after the images
check out) for Rockbox to trust before it guesses. A stock build only one
model carries needs no question. A build several models run, or one rockslop
doesn't know, asks which model it is: choose it directly, or **TEST ITS KEYS**
(press the keys rockslop names; it says what they look like, and you confirm),
or leave it to Rockbox's own guess. A reinstall keeps the model the player
was given, without asking again. The done screen's **WRONG MODEL? PICK
ANOTHER** rewrites only that sector, as `rockslop-cli board-flag set` does;
**RETURN TO STOCK** clears it. On the CLI, `flash yp3-a` names the model and
asks nothing (it wins over the stock build's word and the player's own flag,
with a warning when the build is known as another model); `flash yp3 --yes`
on a build that can't say writes no flag. `board-flag clear` erases only a
flag rockslop wrote, never other data in that sector.

On a test bench with several players alike, `ROCKSLOP_USB_PORT=5-3.1.1`
(Linux; the port's name in `/sys/bus/usb/devices`) keeps rockslop to one
port: a player or a Rockbox disk on any other is as if unplugged, card
readers too. While the player's own disk isn't there it waits, and never
takes another's. It holds that port's lock (auto-rockbox's) for the whole
job, and shares the family's with tools on other ports.

To try the question on a player rockslop knows, `ROCKSLOP_FAKE_BOARDS`
(only in a build with `--features bench`, never in a release) fakes what a YP3-family build names: `ROCKSLOP_FAKE_BOARDS=yp3-s,yp3-a`
makes it one those models share, and an empty value one rockslop doesn't
know. The probe's MODEL line says it's faked; the demo takes it too. It
changes what is asked and offered, never what the flag vouches for: a
flag is recorded as a known build only when the flash itself names that
model alone, and RETURN TO STOCK's checks ignore it.

**The player's language.** A Rockbox release with a language slot (a
package whose MANIFEST has `lang_ids=` and `lang_slot=`) shows its menus in
any of the languages it carries. rockslop builds the chosen language from
the package's own `.lng` files into a 64 KiB slot in the player's flash as
part of the install (YP3 family: 0x1E3000); English leaves the slot empty.
The payload panel's **LANGUAGE** picks it. Without a pick an update keeps
the language the player has, built anew for the release's own string ids
(`lang_ids`); a player with none gets rockslop's own language if the
release has it, else English. On the CLI, `--player-lang NAME` picks it, and
an install without it keeps the one in the player's slot. Changing only the
language is the same install again: only the slot's sectors differ, so only
they are written. A language picked in rockslop also drops the player's own
`lang:` setting from its card, so it follows the slot. On the player,
Settings > Language switches between English and that language. Every
language is offered: a script the theme's font lacks shows as boxes until a
font that has it goes on the card. Older releases are English only, and no
picker shows for them.

**DEMO** at the bottom of the first screen switches the GUI to the
simulated player and back, as `--demo` does.

### Languages

The interface is translated into every language Rockbox ships. It starts
in the system's language, or English (UK) when Rockbox has no match. The
button with the globe at the top right (or **L**) picks another, and the
choice is remembered. `--lang` takes a Rockbox language name (`deutsch`,
`japanese`, `arabic`, ...), `auto`, or `pseudo` (stretched placeholder
text, for checking layout).

The translations are machine-made. Corrections are welcome in
`assets/lang/`, one file per language.

### Graphics

The GUI renders at the screen's own resolution (at most twice its point
size on high-DPI screens) and lowers it by itself if frames come slower
than about 48 per second, as on integrated graphics; it prints a line
when it does. `--render-scale` fixes it instead: 1 is full resolution,
0.5 is half. It draws at most about 75 frames a second, so a 120 Hz
screen doesn't double the work.

### Errors

Every error starts with a number, such as `E270: battery too low`. The
number is the same in every language. [ERRORS.md](ERRORS.md) lists them
all, with what to do about each. **COPY REPORT** on the error screen puts
the error and the end of the log on the clipboard, for a bug report.

Both binaries log what they do (commands, probe results, messages,
failures) to `rockslop.log` in the same data directory as the backups
(below). It moves to `rockslop.log.1` once it passes 1 MiB.

### Tips

Where people tend to get stuck (telling the players apart, download mode,
the package, the card, an error), Clippy turns up after a while with a
tip. **GOT IT** puts that tip away for the session.

### Downloads

The release list comes from GitHub's API, with no account: GitHub allows
60 requests an hour per address, and rockslop makes one when it starts
(and again on the link screen if that was over ten minutes ago); file
downloads don't count. Downloads go in `rockslop/firmware/` under the platform's
cache directory (`~/.cache`, `~/Library/Caches`, `%LOCALAPPDATA%`), and
each is checked against GitHub's SHA-256 before the package's own checks.
When GitHub can't be reached, the list from last time stands, and
packages already downloaded still flash. `ROCKSLOP_RELEASES=URL` reads
another releases list (a fork's `.../releases` API URL).

### Updates

At most once a day, rockslop asks GitHub for its own latest release
(the answer is kept in `rockslop/update.json` in the same cache
directory, and a failed ask waits a day too). If it's newer than the
running build, a popup says so on the first screen; **GET IT** opens the
release's page, and **NOT NOW** leaves **UPDATE AVAILABLE** glowing top
right. `rockslop-cli` prints a line at the end of a command instead.
Builds without a version (`dev`) don't ask.

Releases are steered on GitHub, by editing them. A pre-release stays in
the version list (marked PRE) but is never picked by itself. A release
whose title or notes say `rockslop: hide` isn't listed at all (a broken
build, say); taking the line out brings it back. rockslop sees the change
the next time it asks for the list.

A pre-release can be a test build for one model: `rockslop: only yp3-c` on
a line of its notes (an HTML comment will do). It is picked by itself on
that model, marked PRE, until the newest release is for it too, and no
other model sees it. Put `rockslop: hide` on another line, which keeps it
from a rockslop too old to know `only`, and build its package with
`--boards yp3-c`, so that any other player refuses the file itself.

A model with a new port (the YP3-V, the YP3-C, the YP3-A2, the YP3-M800, the YP3-T28M) is offered once the
newest release that isn't a pre-release is for it: its package's MANIFEST
names it in `boards=`. rockslop reads that from the start of the package
(a few KiB). So a pre-release can carry a new model for testers
(`--pre-release`), and publishing the release offers it to everyone.
The YP3-T28M's build is its own asset, `rockbox-yp3t28m-<tag>`.

### Backups

Backups go in `rockslop/backups/` under the platform's data directory:

| platform | location |
|---|---|
| Linux | `~/.local/share` |
| macOS | `~/Library/Application Support` |
| Windows | `%APPDATA%` |

Each file is named `{player}-{unit}-{UTC time}-{stock|other}.bin` and has a
`.sha256` beside it. `{unit}` is a CRC of the unit's own calibration
sectors, so a backup is matched to the player it came from. A backup with
whole stock firmware in it is marked `stock`; one of a player whose install
or restore was cut short is kept as `other`. (Older versions could mark
that `stock` too: rockslop goes by what a file holds, not by its name.)
Return to stock uses the backup of that unit. If several could be its own
and they differ, it asks which. It never writes another image than the one
you agreed to.

A backup is only taken for good if it matches its `.sha256`, or if its
firmware is a stock version rockslop knows. One that doesn't match is
refused (E423). One with no `.sha256` that can be read may be damaged: it is
never used by itself nor copied anywhere, on this computer or from a card.
rockslop says so (E433), and restores it only if you agree to that: FLASH
ANYWAY, or a question in `rockslop-cli` that `--yes` doesn't answer.

Whatever the image, its boot loader and partition
table must be the player's own: the same model, and the stock version it
came with. Of those, any stock firmware goes back on, and a backup with
Rockbox in it only onto its own unit. So another model's backup, or a
card swapped in from another player, is refused (E427), or rockslop
takes one here that fits and says so.

A flash also copies the stock backup and its `.sha256` onto the player's
card, into `.rockbox/` (a hidden folder). On a computer without a stock
backup, rockslop takes it from there when the player is plugged in
running Rockbox, during the link or a flash. Or pick the file on the
payload panel: it must be a whole-flash image of the player with its
partition table, and its firmware is checked against the stock versions
rockslop knows (`KNOWN` in `src/device/backup.rs`), and it must fit the
player as above. To write an image anyway, whatever it is, use
`rockslop-cli flash PLAYER IMAGE --effing-send-it`: rockslop backs the
player up first and writes only its firmware window, never the boot
loader, partition table or settings. It still asks first (`--yes`
doesn't).

`--all-gas-no-brakes-brick-my-player` (on `rockslop` or `rockslop-cli`)
turns rockslop's checks into warnings: an unknown or another model, a
boot loader or partition table the package wasn't built for, another
flash chip, a low battery, an exFAT card. It says what it went past and
goes on, and that may brick the player; **NO BRAKES** shows in red on
every screen. `rockslop-cli` shows each check that fails and asks before
going on past it, and still asks before it writes (`--yes` skips both
and goes on; off a terminal it needs `--yes`). It never goes past
another chip or family, another flash layout, writes outside the firmware window (the boot
loader, the partition table and the unit's calibration), a package over
the model flag's sector, two players plugged in at once, or the flash
itself failing. The backup still comes first.

## Platform setup

- **Linux**: install the udev rule so you don't need root:
  `sudo cp packaging/udev/70-rockslop.rules /etc/udev/rules.d/ && sudo udevadm control --reload`,
  then reconnect the player. The SD card is mounted and ejected through
  udisks (`udisksctl`).
- **Windows**: the YP3 needs no driver: rockslop sends its commands
  through Windows' own USB disk driver, as a normal user. (One that already
  has WinUSB from Zadig works too.) The TS17's download mode still needs
  the WinUSB driver. It doesn't stay open long enough to install one, so
  do that first, with the player unplugged:
  1. Run [Zadig](https://zadig.akeo.ie/) as administrator and turn on
     Options > Advanced Mode.
  2. Pick Device > Create New Device. Name it `TS17 download mode`, enter
     `10D6` and `10D6` as the USB ID, and leave the third box empty.
  3. Choose WinUSB as the driver and install it.
  4. Start rockslop and connect the player.
- **macOS** 11 or newer, Intel or Apple Silicon (`Rockslop.app` and
  `rockslop-cli-macos` are universal). The YP3's boot ROM presents as mass
  storage, so macOS claims it. The CLI may need `sudo` to detach it. Both
  are signed ad hoc, not notarized by Apple (that needs a paid developer
  account): the first time, open the app, then pick **Open Anyway** in
  System Settings > Privacy & Security. Or run
  `xattr -dr com.apple.quarantine Rockslop.app rockslop-cli-macos`.

The YP3 is tested on Windows 11. The TS17 on Windows, and macOS, compile
but are **untested on hardware**.

The Windows `.exe` files aren't code-signed, so some antivirus products
(Windows Defender among them) may flag them on heuristics: an unsigned,
new file with a lot of compressed data inside. That is a false positive;
the source is all here.

The Linux arm64 binaries need glibc 2.34 or newer. On Windows on ARM,
`rockslop-arm64.exe` needs OpenGL: if its window doesn't open, install
Microsoft's OpenGL compatibility pack from the Microsoft Store.

## Packages

A package is a plain `.tar.xz`:

```
MANIFEST              format=2 (4: with a layout=), target=yp3|ts17|ts28|yp4|m7|d30, version, built, title,
                      boards=yp3,yp3-s,yp3-a  (the models it runs on),
                      flavour=accessible  (the YP3 family's build that speaks),
                      reset=wps,sbs,...  (config.cfg settings dropped on a
                                          switch from another build),
                      usb-reload=yes  (the build loads its settings again
                                       when USB lets go: no restart),
                      expect=OFFSET SIZE SHA256  (flash that must already match)
SHA256SUMS            sha256sum format, one line per file below
flash/0x0000e000.bin  an image, written at the offset in its name
card/.rockbox/...     copied to the root of the SD card
```

`format` is the layout version: rockslop refuses a package in a format it
doesn't read, and says whether rockslop or the package needs updating. A
package is only flashed onto the player its `target` names, and only onto
the models its `boards` line lists (`--boards` in mkpkg.py; a package
without the line runs on the target's first model alone, so the YP3
packages from before the YP3-S and YP3-A stay off them). YP3 packages
may still be format 1. A TS17 or TS28 package must be format 2: one image,
`flash/0x00015000.bin`, which is Rockbox without the rescue stub. The stub
comes from rockslop itself, never from a package. A YP4, M7 or D30
package holds one flat image at its board's FIRM (`flash/0x00010000.bin`;
the M7's at `0x0000c000`) that ends before `0x3f9000`.

`packaging/mkpkg.py` builds them. It uses only the Python standard library
and gives reproducible output under `SOURCE_DATE_EPOCH`:

```
packaging/mkpkg.py yp3 --elf rockbox.elf \
    --codecs codecs.flash --card CARD --version 4.0-yp3 -o rockbox-yp3-4.0.tar.xz
packaging/mkpkg.py ts17 --bin rockbox.bin --card CARD --version 4.0-ts17 -o rockbox-ts17-4.0.tar.xz
packaging/mkpkg.py ts28 --bin rockbox.bin --card CARD --version 4.0-ts28 -o rockbox-ts28-4.0.tar.xz
packaging/mkpkg.py yp4 --bin rockbox.bin --card CARD --version 4.0-yp4 -o rockbox-yp4-4.0.tar.xz   # or m7, d30
packaging/mkpkg.py --help
```

For the TS17, `--bin` is the Rockbox build's `rockbox.bin`, stub included.
mkpkg.py refuses it unless its first 4 KiB is the pinned stub (sha256
`aa13ea64…44f0f`) and the vectors behind it pass the stub's own check. It
then drops the stub.

The card tree never holds the firmware itself (`.rockbox/rockbox.yp3`,
`.rockbox/rockbox.ts17`): the firmware is in flash, and a copy on the card
makes Rockbox offer to reboot into it, which fails. mkpkg.py leaves it
out, and the flasher deletes one it finds on the card.

The flasher won't write outside each player's writable window:

| player | writable window |
|---|---|
| YP3 | `0xE000..0x1FC000` (not the bootloader, partition table or calibration) |
| TS17 | `0x15000..0x1BB000`. The rescue stub at `0x14000..0x15000` is written only by rockslop, on a new install; a restore writes from `0x14000` |
| YP4, M7, D30 | from the unit's FIRM partition (`0x10000`; the M7's `0xc000`) up to its PSMP (settings, `0x3fc000` on the YP4), as its own partition table gives them; packages end before `0x3f9000` |

## Building

```
make              # debug build (GUI + CLI)
make release
make demo         # run the GUI against the simulator
make test
make linux        # portable binaries in dist/, built in a podman container
make linux-arm64  # the same for arm64 (cross-compiled, container)
make windows      # .exe files in dist/ (MinGW, container)
make windows-arm64  # the same for arm64 (llvm-mingw, container)
make macos        # universal .app + CLI (osxcross, container; put a
                  # MacOSX*.sdk.tar.xz in packaging/containers/sdk/ first,
                  # made with osxcross's tools/gen_sdk_package_*.sh)
make flatpak      # dist/rockslop.flatpak (needs flatpak-builder)
make payloads     # rebuild the on-device payloads (prebuilt ones are committed)
```

On a Linux host the build needs a Rust toolchain plus the ALSA headers
(`libasound2-dev` or `alsa-lib`). libusb is vendored and linked in
statically.

`rust-toolchain.toml` names the one Rust version for the tests, the
containers and CI. rustup follows it by itself; a distribution's own Rust
doesn't, so test in the container before a release.

CI (`.github/workflows/build.yml`) runs the tests and the same container
builds for Linux, Windows and the flatpak, and publishes the release. It
can't build for macOS (Apple's SDK can't go there): run `make macos` and
`gh release upload TAG dist/Rockslop-macos.zip dist/rockslop-cli-macos`.
The checklist for a release, hardware smoke included, is
[docs/releasing.md](docs/releasing.md).

## Layout

```
src/device/    USB, both boot-ROM protocols, backups, SD sync, simulator (lib)
src/pkg.rs     package reader and verifier (lib)
src/releases.rs  the Rockbox releases on GitHub: list and download (lib)
src/bin/       rockslop-cli
src/gfx/       drawing
src/app.rs     the GUI's screens; src/ui.rs widgets; src/audio.rs sound
src/clippy.rs  Clippy and his tips
src/i18n.rs    translations (assets/lang/); src/picker.rs language picker
src/credits.rs credits (from CREDITS.md and Rockbox's own list)
payloads/      code that runs on the players (see CREDITS.md)
packaging/     mkpkg.py, udev rule, containers, flatpak, macOS bundle
assets/        fonts, sound, translations, Rockbox's credits list
docs/          the making-of sketch
vendor/        miniquad 0.4.11 with drag-and-drop, high-DPI and MSAA fixes (PATCHES.md)
```

Upstream code and assets are listed in [CREDITS.md](CREDITS.md).

## Making of

![The first sketch, on paper: CHOOSE YOUR PLAYER, the YP3 and the TC17
with their buttons and ports labelled, and notes: "CYBERSPACE" FULL 3D
BACKGROUND, WIREFRAMES ROTATE SLOWLY, YOU CAN GRAB THEM & ORBIT, HINT BOXES
TRACE TO FEATURE ON PLAYER](docs/making-of.jpg)

The plan.

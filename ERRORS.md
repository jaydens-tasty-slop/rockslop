# Error numbers

Every error starts with a number (`E270: battery too low ...`). The number does not change between languages or versions.
1xx package, 2xx USB link, download mode, identity checks, battery, 3xx flash write and checksum, 4xx backup and restore, 5xx SD card, 6xx firmware download, 8xx command-line prompts, 9xx bugs. "CLI" marks errors only `rockslop-cli` gives.

`--all-gas-no-brakes-brick-my-player` (GUI and CLI) turns the checks marked "no brakes" into warnings: rockslop says what it went past and goes on, which may brick the player. Never past another chip or family (E150, E163, E260, E261, E262, E267, E286), another flash layout (E304), writes outside the firmware window (E153), two players at once (E219, E505), or the flash itself failing.

To report one, press **REPORT A BUG** (on every screen, and on the error screen): it opens a new issue on [GitHub](https://github.com/jaydens-tasty-slop/rockbox/issues) filled in with the error and the end of the log, and puts the whole report on the clipboard too (**COPY REPORT** does only that). The log is `rockslop.log` in the data directory, beside `backups/` (see the README); `rockslop-cli` prints its path when a command fails.

| Code | Meaning | What to do |
|------|---------|------------|
| E101 | The package file could not be opened. | Check the path. |
| E102 | Not a `.tar.xz` release. | Use the `.tar.xz` from the release page. |
| E103 | The archive could not be read. It is corrupt or cut short. | Download it again. |
| E104 | A file name in the archive is not UTF-8. | Not one of ours. Use an official release. |
| E105 | A file in the archive is far too large. | Not one of ours. Use an official release. |
| E110 | No MANIFEST at the start. Not a release for this flasher. | Use a Rockbox release made for rockslop. |
| E111 | MANIFEST is not UTF-8. | The package is broken. Build it again. |
| E112 | A MANIFEST line makes no sense (line number follows). | The package is broken. Build it again. |
| E113 | The package is in a newer format than this rockslop reads. | Update rockslop. |
| E114 | MANIFEST has no format. | The package is broken. Build it again. |
| E115 | MANIFEST names no player. | The package is broken. Build it again. |
| E116 | The package is in an older format than this rockslop reads. | Get a newer release of the package. |
| E117 | A TS17 package in format 1, from before the rescue stub. rockslop no longer flashes these. | Get a newer release of the package. |
| E120 | No SHA256SUMS after MANIFEST. | The package is broken. Build it again. |
| E121 | SHA256SUMS is not UTF-8. | The package is broken. Build it again. |
| E122 | A SHA256SUMS line makes no sense. | The package is broken. Build it again. |
| E123 | A SHA256SUMS hash is malformed. | The package is broken. Build it again. |
| E130 | A path in the archive points outside the card. Refused. | Do not use this package. |
| E131 | The archive contains a link or special file. Refused. | Do not use this package. |
| E132 | A file in the archive is not listed in SHA256SUMS. | The package is broken. Build it again. |
| E133 | A file fails its checksum. The download is corrupt. | Download it again. |
| E134 | The archive holds a file outside `flash/` and `card/`. | The package is broken. Build it again. |
| E135 | Files listed in SHA256SUMS are missing. | Download it again. |
| E136 | The package has no flash image. | The package is broken. Build it again. |
| E137 | The accessible build's package has no voice file: the player would be silent. | The package is broken. Build it again. |
| E140 | A file passed its checksum, then failed it on a second read. The file changed, or the disk misread. | Leave the package alone while flashing. Copy it elsewhere and retry. |
| E150 | The package is for the other player. | Use the package for your player. |
| E151 | CLI: the package names a player rockslop does not know. | Use a yp3 or ts17 package. |
| E152 | No firmware image at the front of the package (it must come before the card files). | Build it again with the release script. |
| E153 | The package would write outside the safe window: over the bootloader, the TS17 rescue stub or the player's own settings. Refused; nothing was written. | Do not use this package. |
| E154 | TS17: the package's image is an ELF file, not the `objcopy -O binary` image. | Build it again with mkpkg.py. |
| E155 | TS17: the rescue stub would refuse to start this image: its stack pointer or reset vector is out of range. Refused; nothing was written. | Do not use this package. |
| E156 | The package does not list this player's model (`boards=` in its MANIFEST, or its `target`). A YP3 package from before the YP3-S and YP3-A, or a TS17 package on a TS28, say. Refused after the backup; nothing was written. | Get a release that lists the model. No brakes: a warning. |
| E157 | TS17: the package has no Rockbox image for `0x15000`. | Build it again with mkpkg.py. |
| E158 | rockslop doesn't know this player: it answers like a YP3 or a TS17, but neither its stock firmware nor its device record or model text is one rockslop has seen. (A YP3-family player with a boot loader rockslop knows and only a new stock version is not refused, unless that stock is set up for no model rockslop knows: rockslop asks which model it is.) It may be another model that only looks the same. Nothing was written. | Report it (REPORT A BUG). To flash it anyway: FLASH ANYWAY on the error screen, or `--any-board` in the CLI. The backup is kept. No brakes: a warning. A YP3-B27 whose partition table rockslop hasn't seen, with Rockbox on it, is named in the message; so is a player picked as a YP3-M800 whose flash doesn't say it is one. |
| E159 | A model rockslop knows, with no Rockbox build yet (the YP3-V): no package is for it. Refused after the backup; nothing was written. | Nothing to do yet: its port is followed in the Rockbox issue the message names (the YP3-V: rockbox#16). |
| E160 | YP3 family: the package would write over the sector that holds the model flag (0x1FB000). Refused after the backup; nothing was written. | Do not use this package: report it (REPORT A BUG). |
| E161 | YP3 family, WRONG MODEL? PICK ANOTHER or `rockslop-cli board-flag set`: the player's partition table has no FIRM entry, so there is no firmware length to tie the flag to. Nothing was written. | Report it (REPORT A BUG). |
| E163 | The player has the TS17's chip, but its flash doesn't name a TS17 or TS28: another maker's player. Their Rockbox can't run on it. Nothing was written. | Triage it, so it can be learned. No switch goes past this. |
| E164 | YP3 family: the player has a touchscreen (its device record, its keys or its owner says so) and the package is for models without one. Its boot loader is the same as theirs, so only this check stops it, and no switch goes past it. The YP3-T24M has no Rockbox yet. Nothing was written. | Pick the YP3-T28M if that's what it is; else triage it. No switch goes past this. |
| E165 | YP3 family, a stock version rockslop hasn't seen: its owner says it is none of the models offered. Nothing was written. | Triage it, so it can get its own. No switch goes past this. |
| E166 | YP3 family, a stock version rockslop hasn't seen, and nobody said which model it is. Nothing was written. | Answer the question, or name the model in the CLI (`flash yp3-a`, say). |
| E167 | YP3 family, a stock version or partition table rockslop hasn't seen: the sector for the model flag (0x1FB000) isn't free: it holds other data, or lies in a partition. Nothing was written. | Triage it. No switch goes past this. |
| E168 | YP3 family: the package is for a touchscreen model (YP3-T28M, YP3-T24M) and the player has no touchscreen. Nothing was written. | Take the package for the player's own model. No switch goes past this. |
| E162 | YP3 family, WRONG MODEL? PICK ANOTHER or `rockslop-cli board-flag set`: the player's flash (its partition table or device record) names a model that runs another Rockbox than the one picked (a YP3-T28M, and a YP3's flag). Nothing was written. | Pick the player's own model. No brakes: a warning. |
| E170 | The package's MANIFEST describes a language slot that makes no sense (`lang_slot`, `lang_ids`). | The package is broken. Build it again. |
| E171 | A language file in the package isn't one this rockslop can read. | Get a newer rockslop, or report it (REPORT A BUG). |
| E172 | A language file in the package is cut short. | Download the package again. If it stays, report it. |
| E173 | A language file in the package lacks strings the player's Rockbox needs. | Report it (REPORT A BUG). Pick another language meanwhile. |
| E174 | A language's name in the package is empty or too long. | Report it (REPORT A BUG). |
| E175 | The language is too big for the place the player has for it. | Pick another language, and report it (REPORT A BUG). |
| E176 | A file that the package should have isn't in it. | Download it again. If it stays, report it. |
| E177 | The package puts the language past the end of the player's flash. Refused. | Do not use this package: report it (REPORT A BUG). |
| E178 | A language was asked for, but this release's Rockbox is English only. | Leave the language out, or get a newer release. |
| E179 | CLI: the release doesn't have the language asked for. | Use one of the names the message lists. |
| E180 | CLI: the language's image could not be written to a file. | Check the folder and the disk's free space. |
| E201 | CLI: the player did not appear in download mode in time. | Follow the steps again, or raise `--wait`. |
| E202 | CLI: the player is there, but this user may not open it. | Linux: install the udev rule. macOS: use sudo. Windows (TS17): install WinUSB with Zadig (README, Platform setup, Windows). |
| E205 | Another tool has the player open. | Close the other tool. |
| E206 | Test benches (`ROCKSLOP_USB_PORT`): the port's lock file could not be made in `/tmp`. Nothing was done. | Check that `/tmp` is writable. |
| E210 | The player is not on the bus. | Reconnect it in download mode. |
| E211 | The player is not in the expected USB mode. | Reconnect it in download mode. |
| E212 | No permission to open the player (on Windows: it has no WinUSB driver). | Linux: install the udev rule. macOS: use sudo. Windows (TS17): install WinUSB with Zadig (README, Platform setup, Windows). |
| E213 | Another program is using the player. | Close it. Retry. |
| E214 | The player dropped off USB. | Check the cable. Reconnect in download mode. Retry. |
| E215 | The player stopped answering. | Unplug, enter download mode again, retry. |
| E216 | Some other USB error (message follows). | Reconnect and retry. Report it if it repeats. |
| E217 | A USB write was cut short. | Check the cable. Retry. |
| E218 | The player sent an empty reply. | Reconnect in download mode. Retry. |
| E219 | Two or more players of one family are plugged in (two YP3-family players, say: in download mode or running Rockbox). They look the same on USB (the same id, and in download mode the same serial on every unit), so nothing tells which one a flash would reach, or whose card it would fill. Nothing was written. | Unplug all but the one to install, then try again. |
| E220 | The boot ROM sent a garbled status. | Reconnect in download mode. Retry. |
| E221 | The boot ROM rejected a command. | Reconnect in download mode. Retry. |
| E222 | Windows: the player's download mode has no disk to send commands through. | Reconnect it in download mode. If it repeats, install WinUSB with Zadig. |
| E223 | Windows refused to open the player's disk (another program has it, or a policy blocks removable disks). | Close other tools. If it repeats, install WinUSB with Zadig. |
| E224 | Windows: a command through Windows' disk driver failed (Windows error follows). Error 31 came with Disk Management and Rufus open: their commands to the disk come between rockslop's. The message says when another program had the disk open. | Close programs that look at disks (Disk Management, Rufus, disk or backup tools). Reconnect in download mode. Retry. |
| E230 | YP3: the flasher's helper did not load into the player's RAM. | Reconnect and retry. |
| E231 | YP3: the helper sent a garbled reply. | Reconnect and retry. |
| E232 | YP3: the helper reported an error (operation and status follow). | Reconnect and retry. Report it if it repeats. |
| E240 | TS17: the device is not an Actions download-mode ROM. | Reconnect it in download mode. |
| E241 | TS17: the USB hook did not load into RAM. | Reconnect and retry. |
| E242 | TS17: the flasher's helper did not load into RAM. | Reconnect and retry. |
| E243 | TS17: the helper's crash guard is not active. Refused. | Reconnect and retry. |
| E244 | TS17: the helper did not finish. | Unplug, enter download mode again, retry. |
| E245 | TS17: the helper crashed. | Unplug, enter download mode again, retry. Report it if it repeats. |
| E250 | TS17: the stock firmware gave an unexpected identity. Left alone. | Enter download mode by hand: hold POWER about 4 s while connecting. |
| E251 | The player did not come back in download mode. | Enter download mode by hand. |
| E252 | Older versions: the YP3 could not be switched to download mode by software. (Now one running Rockbox is asked to restart in it.) | Unplug it. YP3: power off (hold the centre key), then hold Down. YP3-S: slide the power switch off, then hold Left. YP3-A: slide the power switch off, then hold Right. Keep holding while connecting USB. |
| E253 | The YP4, M7 and D30 cannot be switched to download mode by software. | Switch it off, then hold its key (YP4: M; M7: Power + Vol-; D30: Vol-) while connecting USB, and keep holding until it links. |
| E254 | Windows: no driver for the TS17's download mode is installed. The player was left in its stock firmware: download mode closes too soon to install one then. | Install WinUSB for `10D6 10D6` with Zadig before connecting the player (README, Platform setup, Windows). Then reconnect it. |
| E260 | YP3: the USB device is not a SmartLink boot ROM. Nothing was written. | Check it is a YP3 in download mode. |
| E261 | TS17: wrong chip ID. Nothing was written. | Check it is a TS17. |
| E262 | Wrong CPU ID. Nothing was written. | Check it is the player you picked. |
| E263 | YP3: unknown flash chip. Nothing was written. | Unsupported hardware. Report it. No brakes: a warning (the payload still checks every sector it writes). |
| E264 | TS17: no partition table in flash. Nothing was written. | Unexpected flash layout. Report it. No brakes: a warning. |
| E265 | TS17: the partition table does not put the firmware partition (`fw0_sys`) where the flasher writes. Nothing was written. | Unexpected flash layout. Report it. No brakes: a warning. |
| E266 | (Older rockslop.) TS17: the flash's model name was not a TS17's. rockslop now knows the TS28, and gives other models E158. | Update rockslop. |
| E267 | A YP4, M7 or D30 (SL6806) was picked as a YP3: it has the YP3's USB id. Nothing was written. | Pick the YP4 family. |
| E268 | YP4 family: no boot header and partition table rockslop knows. Nothing was written. | Unexpected flash layout. Report it. |
| E269 | The flash's partition table is not one rockslop knows, so it can't tell where Rockbox goes. Nothing was written. | Report it. |
| E270 | Battery too low to flash. | Charge it, then retry. No brakes: a warning. |
| E280 | SL6806: the player in download mode is not an SL6806 (its USB serial says otherwise). Nothing was sent. | Check it is a YP4, M7 or D30 in download mode. |
| E281 | SL6806: rockslop refused to write outside the player's Rockbox area (from its FIRM partition up to PSMP, its settings). An internal check: nothing was written there. | Report it. |
| E282 | SL6806: a sector did not verify after writing. | Connect it again holding its key (YP4: M; M7: Power + Vol-; D30: Vol-) and flash again: the download mode is in the chip's ROM, so the player always comes back. |
| E283 | YP4 family: the player is not in download mode (or it closed before rockslop asked). | Switch it off, then hold its key (YP4: M; M7: Power + Vol-; D30: Vol-) while connecting USB, and keep holding until it links. |
| E284 | YP4 family: download mode did not come back within 5 minutes after rockslop asked for it. Nothing was written. | Switch it off, hold its key (YP4: M; M7: Power + Vol-; D30: Vol-) while connecting USB, then RETRY. |
| E285 | YP4 family: download mode stopped answering in the middle of a job, and resetting USB and trying again didn't bring it back. The message says whether anything was written. | Unplug the player and hold its power key (the YP4's: the centre of the pad) 10 seconds or more; if it starts, switch it off. Hold its key (YP4: M; M7: Power + Vol-; D30: Vol-) while connecting USB, then run the same install or restore again: the download mode is in the chip's ROM, so a partly written player still gets there. |
| E286 | The player in download mode didn't give the YP3 family's USB serial, or gave none that could be read. The YP4, M7 and D30 have the same USB id, and what rockslop sends a YP3 would damage their flash. Nothing was sent. | Unplug it, hold its download key and plug it in again; then try another USB port or cable, or restart the computer. If it keeps coming back, report it with the log. |
| E301 | The player's boot loader is not the one the package was built for. Nothing was written. | Use a package for this player. Report it if it should match (TRIAGE IT). No brakes: a warning. |
| E302 | YP3 family: the package would write past the player's own firmware partition (FIRM, as its partition table gives it), or rockslop can't read where that ends. Nothing was written. | Report it (TRIAGE IT). No switch goes past this. |
| E303 | The player's boot loader is one rockslop knows, but its partition table is not the one the package was built for, and the player isn't just a new stock version of a YP3-family model. Nothing was written. | TRIAGE IT, so it can be supported. To flash it anyway: FLASH ANYWAY (or `--any-board`), which goes ahead only if every write lies inside the player's own firmware partition (else E302). The backup comes first. |
| E305 | YP4 family: the player's own partition table isn't one of the models the package is for: its TONE is elsewhere, as on the P20, or a partition lies where rockslop would put the model flag (0x3F7000) or the player's language (0x3E0000). Another model can have another screen and charge its battery differently. Refused after the backup; nothing was written. | TRIAGE IT, and leave it on its stock firmware. No switch goes past this. |
| E306 | YP3 family, `restore --effing-send-it` with another player's image: the player's boot loader isn't one rockslop knows (no brakes: a warning), or its own firmware doesn't start at 0xE000 (no switch goes past that). Nothing was written. | Restore the player's own backup, which is always taken; else TRIAGE IT. |
| E307 | YP3 family: the package is for players with their partition table elsewhere: a YP3-A3's on another model, or another model's on a YP3-A3. Refused, with no brakes too; nothing was written. | Take the package for the player's own model. |
| E304 | A YP3-like player with another flash layout: its boot loader is longer and its partition table is elsewhere (0x11000 on the ones seen, stock MP230 and K177 builds), so an install would overwrite part of the boot loader, and the player would not start again. The YP3-A3 (stock MP230 or K177, one version of each known to rockslop) can take a package made for them; any other is refused. Also a restore of an image with the other layout. Refused, with no brakes too; nothing was written. | TRIAGE IT (it reads the whole flash, the registers and the keys, and writes nothing), attach its file to the report, and leave the player on its stock firmware. |
| E309 | YP3 family: a YP3-CPR, by its partition table (firmware length 0x1b0d88): a YP3-S's screen, but touch keys on the front, which Rockbox can't read yet, so its menus can't be used. A player with this table whose Right key rockslop sees goes on like any new stock version. Nothing was written. | TRIAGE IT, and attach its file to a report. If Rockbox is on it already, RETURN TO STOCK. FLASH ANYWAY (`--any-board`) installs it as a YP3-S. |
| E310 | YP3: a write to a protected sector was refused. | Should not happen. Report it. |
| E311 | TS17: a write to a protected sector was refused. | Should not happen. Report it. |
| E312 | YP3-A3 (stock MP230 or K177): the player's Up key reads at another level than theirs (0x6a0 to 0x82f), so it may be another player inside, and Up may act as Down. Read by triage, or by the press asked for before a K177's first install; remembered by its boot loader's header until Up reads in place. Nothing was written. | Send the triage file, and wait for an answer. FLASH ANYWAY (`--any-board`) installs all the same; RETURN TO STOCK puts its own firmware back. |
| E314 | YP3-A3 with stock K177, before its first install: rockslop asks for one press of Up, and saw none, or there was nobody to ask (`--yes`, no terminal). Nothing was written. | Install again and press Up once when asked. FLASH ANYWAY (`--any-board`) installs without the check. |
| E315 | YP3: writing a sector failed (status follows). | Retry. Download mode still works and the backup is on disk. |
| E316 | TS17: erasing a sector failed. | Retry. Download mode still works and the backup is on disk. |
| E317 | TS17: programming a sector failed. | Retry. Download mode still works and the backup is on disk. |
| E318 | TS17: a written sector read back wrong. | Retry. Download mode still works and the backup is on disk. |
| E320 | YP3: the player could not checksum its flash. | Reconnect and retry. |
| E321 | A sector's checksum is wrong after writing. | Retry. If it repeats, return to stock and report it. |
| E330 | YP3: the player refused to reset. | Unplug and press RESET. |
| E331 | The new firmware did not start; the player is back in download mode. From `rockslop-cli boot`: the firmware already in its flash did not start. | Retry, or return to stock. |
| E332 | YP3 family, after the write: the player was powered off for download mode (the YP3-S's and YP3-A's chord, or a flat cell), and its power chip didn't take the start-up setting rockslop gives it before restarting. The firmware is written. | Unplug the player, switch it off and on, and plug it in again: Rockbox starts, and SYNC THE CARD (or `rockslop-cli sync`) fills the card. |
| E333 | TS17 family, after an install: the player came back neither running Rockbox nor in download mode within 45 s. A release Rockbox that doesn't start switches the player off (never download mode). The firmware is written and checked. | Switch it on: if Rockbox starts, SYNC THE CARD (USB set to Mass Storage). If it switches off again: download mode (TS17 Down or POWER, TS28 VOL+, held while plugging in USB), then install again or return to stock. |
| E334 | YP3 family, after an install: as E333. | As E333, with the YP3 family's download keys (YP3 Down, YP3-S Left, YP3-A Right, YP3-V/T28M/T24M VOL+). |
| E401 | YP3: a sector read differently twice during the backup. Nothing was written. | Reconnect and retry. |
| E402 | TS17: two reads of the flash disagree during the backup. Nothing was written. | Reconnect and retry. |
| E403 | YP4 family: a sector read during the backup did not match the ROM's own CRC of it. Nothing was written. | Reconnect (hold its key: YP4: M; M7: Power + Vol-; D30: Vol-) and retry. |
| E410 | The backup folder could not be created. | Check disk space and permissions. |
| E411 | The backup could not be written. | Check disk space and permissions. |
| E412 | The backup read back wrong from disk. Nothing was written to the player. | Check the disk. |
| E413 | The backup could not be moved into place. | Check disk space and permissions. |
| E414 | The backup's checksum file could not be written. | Check disk space and permissions. |
| E420 | CLI: no stock backup on file for this player, and none on a Rockbox card that is plugged in. | Start the player in Rockbox and plug it in, so its card is searched, or give the image path (the card keeps one as `.rockbox/{player}-…-stock.bin`). |
| E421 | The image file could not be read. | Check the path. |
| E422 | The image is not the size of a full flash image. | Use a full backup of this player. |
| E423 | The image does not match its `.sha256` file. It is damaged. | Use another backup. |
| E424 | The image has no partition table where this player keeps one: it is not a flash backup of this player. | Use a backup of this player. |
| E425 | The firmware part of the image is blank. | Use another backup. |
| E426 | The image on the player's card has Rockbox in it, or is half written (an install or a restore was cut short), so it was not taken as the stock backup. | Pick the stock backup yourself. |
| E427 | The image is not this player's, and this computer has no backup that is. A restore writes back only an image with the player's own boot loader and partition table (the same model, and the stock version it came with), and of those only stock firmware, or this unit's own backup. Another model's image (a YP3-S's for a YP3-A), another stock version, or another unit's backup with Rockbox in it is refused. Nothing was written. The message names the player's model and lists the stock backups on this computer with theirs (`rockslop-cli backups` does too). | Use this player's own backup: rockslop takes one before the first install, and the card of a player that ran Rockbox keeps a copy in `.rockbox/`. If you really mean to write that image, `rockslop-cli flash PLAYER IMAGE --effing-send-it` does, after a backup. No brakes: as `--effing-send-it`. |
| E428 | YP4 family: the image has no partition table rockslop knows. Nothing was written. | Use a backup of this player. |
| E429 | YP4 family: the image's partition table differs from the player's: it is another model's backup. Nothing was written. | Use a backup of this player. No brakes: as `--effing-send-it`. |
| E430 | The triage archive could not be saved: the disk is full, or the backups folder isn't writable. Nothing was written to the player. | Free some space, or check the folder's permissions (README, *Backups*). |
| E431 | `--effing-send-it`: the player's own flash has no partition table rockslop knows, so there is no window to write into. Nothing was written. | Restore a backup of this player the normal way, or report it (triage). |
| E432 | The image is not this player's, but stock backups on this computer are; or several here could be its own, hold different firmware, and nothing says which is. The message lists them. Nothing was written. | Pick the player's own, from the list in the app or in a terminal. The date in the name is when it was taken (UTC), if the computer's clock was right: the original is from before the first install. Without a terminal, or with `--yes`: `rockslop-cli restore PLAYER FILE`. |
| E433 | The image has no `.sha256` file beside it, or one that can't be read, and its firmware isn't a stock version rockslop knows: nothing says whether it is damaged. Nothing was written. | Use another backup, or put its `.sha256` back beside it. If the image is on the player's card, copy it to this computer first: in download mode the card isn't there. If you are sure of the image: FLASH ANYWAY, or `rockslop-cli flash PLAYER IMAGE --effing-send-it`. |
| E501 | Waiting for the card was cancelled. | The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. |
| E502 | The card could not be mounted (five tries). | Mount it yourself. The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. If it fails again: copy the card's files off, format it FAT32, try again; then another card (it may be fake, sold as bigger than it is, or worn out). |
| E503 | Rockbox never showed its USB disk (ten minutes). Its USB Mode is probably Charge Only. | On the player, set Settings > General Settings > System > USB > USB Mode to Mass Storage, or unplug it, hold any key and plug it back in. Then SYNC THE CARD (`rockslop-cli sync`): the firmware is in already, so no Down+RESET. |
| E504 | Rockbox's USB disk showed, but with no microSD card in it (ten minutes). | Push a card all the way in, then restart the player: unplug it, turn it off and on, plug it back in (a card already in that the player doesn't see wants the same). Then SYNC THE CARD (`rockslop-cli sync`). |
| E505 | The firmware is in, but more than one player running Rockbox stayed plugged in through the card step (ten minutes), and nothing tells which card is this one's. Nothing was written to any card. | Unplug the others, then SYNC THE CARD (`rockslop-cli sync`). |
| E506 | A YP4, M7 or D30, flashed: the card step waited ten minutes, and the player never came back running Rockbox (rockslop can't restart it). | Unplug the player, hold its power key (on the YP4, the centre of the d-pad) 10 seconds or more, plug it back in, then SYNC THE CARD (`rockslop-cli sync`). If Rockbox is running already, set its USB Mode to Mass Storage. Or USE A CARD READER (`rockslop-cli reader`). |
| E507 | The card step waited ten minutes, and the only card that turned up was set up for a player from another family (its `.rockbox` names it): another player's card, so nothing was written to it. | Unplug the other player. If that card really is this player's, delete its `.rockbox` folder (the music stays), then SYNC THE CARD (`rockslop-cli sync`). |
| E510 | Not enough free space on the card. Each file takes whole clusters, so the package takes more than its bytes (about 160 MiB on 32 KiB clusters). | Free some space, or copy the card's files off and format it FAT32. The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. |
| E511 | The card is formatted exFAT (or another filesystem Rockbox can't read). Nothing was written to it. | Put in a FAT32 card, or copy this card's files to the computer and format it FAT32 (README, "Format a card FAT32"), then press SYNC THE CARD. No brakes: a warning. |
| E512 | Cancelled while rockslop waited on you: for a card in a card reader, or for the answer to which model a YP3-family player is (nothing was written yet). | Nothing to do. |
| E513 | The card in the card reader went away before the copy began. Nothing was written to it. | Put it back, then try again. |
| E514 | No card turned up in a card reader within 15 minutes. | Put the player's card in a card reader, then try again. |
| E520 | A folder could not be created on the card. | Check the card is not full or locked. The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. If it fails again: copy the card's files off, format it FAT32, try again; then another card (it may be fake, sold as bigger than it is, or worn out). |
| E521 | A file could not be created on the card. | Check the card is not full or locked. The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. If it fails again: copy the card's files off, format it FAT32, try again; then another card (it may be fake, sold as bigger than it is, or worn out). |
| E522 | Writing to the card failed. "Input/output error": the player's USB disk stopped answering in the middle of a write (it reset, or went away). | The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. If it repeats: another USB port or cable, then another card. If it fails again: copy the card's files off, format it FAT32, try again; then another card (it may be fake, sold as bigger than it is, or worn out). |
| E523 | Flushing a file to the card failed. "Input/output error": as E522. | The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. If it repeats: another USB port or cable, then another card. If it fails again: copy the card's files off, format it FAT32, try again; then another card (it may be fake, sold as bigger than it is, or worn out). |
| E524 | The card filled up during the sync (another program wrote to it, or the space check was short). Not a card fault. | Free some space, or copy the card's files off and format it FAT32. The firmware is in: leave the player plugged in and running Rockbox, then SYNC THE CARD (`rockslop-cli sync`). Files already right are skipped. |
| E530 | macOS: remounting the card failed (diskutil's message follows). | Close anything using the card. Flash again. |
| E531 | macOS: the card vanished after remounting. | Flash again. |
| E532 | macOS: the card did not remount. | Flash again. |
| E533 | Windows: the card's volume could not be opened. | Close anything using the card. Flash again. |
| E534 | Windows: another program has the card open. | Close it. Flash again. |
| E540 | A file could not be read back from the card. | If the card held other files: copy them off, format it FAT32, try again. If it fails again, the card may be fake (sold as bigger than it is) or worn out: try another card. |
| E541 | Files read back from the card are not what was written (it says how many). | If the card held other files (music): copy them off, format it FAT32, try again. That fixed a SanDisk card full of music. If it fails again, the card is probably fake (sold as bigger than it is) or worn out: try another card, or test this one in a card reader (f3, H2testw). |
| E542 | The card, or the player it is in, was unplugged before its files were all copied. The firmware is in. | Plug it back in, running Rockbox, and run the card copy again (SYNC THE CARD, or `rockslop-cli sync`): it puts right what was cut short and checks every file. If the card then can't be written, copy its files off and format it FAT32. |
| E601 | GitHub could not be reached: no network, a proxy or firewall in the way, or GitHub is down. The reason follows. | Check the connection, then RETRY. Or download the package from the releases page and use **USE A FILE**. |
| E602 | GitHub answered, but not with the list or the file. `403` or `429` means this address has used up its 60 requests an hour. | Wait an hour, or use **USE A FILE** with a package downloaded in a browser. |
| E603 | GitHub's list of releases could not be read. | Try again later. Report it if it stays. |
| E604 | A release's package has a file name rockslop won't save. | Report it: the release is broken. |
| E605 | The download could not be saved: the disk is full, or the cache folder isn't writable. | Free some space. The folder is in README, *Downloads*. |
| E606 | The download stopped partway. | RETRY: it starts again from the beginning. |
| E607 | The download came out a different size from the one GitHub lists. | RETRY. |
| E608 | The download doesn't match GitHub's SHA-256 for it: corrupted on the way. | RETRY. If it keeps happening, something between you and GitHub is changing the file. |
| E801 | CLI: you said no. | Nothing to do. |
| E802 | CLI: not on a terminal, so nobody could confirm. | Pass `--yes`. |
| E803 | CLI: the answer could not be read. | Pass `--yes`. |
| E804 | CLI: the first flash's waiver was not signed (anything but NO BACKSIES was typed). | Read it, then type `NO BACKSIES`, or don't flash. |
| E805 | CLI: the first flash's waiver needs signing, and nobody is at a terminal to type it. | Run it on a terminal, or pass `--no-backsies` to sign. |
| E806 | CLI: no release with that version has a package for the player. | `rockslop-cli releases` lists them. |
| E807 | CLI: no release for the player on GitHub yet. | Use a package file: `rockslop-cli flash FILE`. |
| E808 | CLI: `--accessible` (now, or remembered from last time), and no release has that build for this player. | `--standard` installs the ordinary build, which doesn't speak. |
| E809 | CLI triage: no new USB device turned up in time. | Plug the player in, switched on; some only show up while a key is held as the cable goes in. `--wait` gives it longer. |
| E810 | CLI triage: a known chip turned up in its own firmware, and didn't come back in download mode in time. | Switch it off, hold one key and plug the cable in; try each key in turn (the steps it prints). `--wait` gives it longer; `--as-is` triages it in its own firmware (USB only). |
| E811 | CLI: `board-flag set` was given something that is not a YP3-family model. | Use one of the ids it lists: yp3, yp3-s, yp3-a, yp3-t28m, yp3-v. |
| E812 | CLI: `ROCKSLOP_USB_PORT` (test benches) is set to something that is no port, or not on Linux. Nothing was done. | Give it a port as Linux names it (`5-3.1.1`, a folder in `/sys/bus/usb/devices`), or unset it. |
| E813 | CLI: a package file was named after a player it is not for (`flash yp3-s FILE`). Nothing was done. | Check the player's name and the file; `rockslop-cli check FILE` says which models it is for. |
| E901 | The flasher crashed. A bug. | Report it with the message. |
| E902 | TS17: an internal command list is too long. A bug. | Report it. |
| E903 | rockslop's own copy of the TS17 rescue stub fails its checksum. rockslop won't start. | Download rockslop again. |

# Releasing

Every push to `master` cuts a release (CI builds it and publishes it), so
nothing is pushed without the owner's go. Batch changes into releases.

## Before the push

1. **Translations.** Every new or changed key in `assets/lang/strings.txt`
   is translated into all 46 languages, in one pass just before the
   release. `CI=1 cargo test` passes: without a translation it fails, and
   CI runs it.
2. **Notes.** Draft them (the download table and platform setup as in the
   last release, then NEW and FIXED). Name what is untested. Write
   handles bare (no at sign) and issues as plain text ("rockbox issue 27",
   never the short repo-and-number form GitHub links): nothing in the notes
   or the commit messages may notify anyone. Check
   `git log --format=%B origin/master..master` for the same.
   A Rockbox release that changes `lang_ids`: run bench.rs's
   `real_packages_keep_the_language` with the last public package and the
   new one (its comment has the command).
   One that adds or changes many card files: real.rs's
   `real_packages_fill_a_card`, likewise.
3. **Hardware smoke**, with the release binary: `make linux` at the commit
   to push gives `dist/rockslop-cli-linux-x86_64`, the same container
   build CI publishes, with the same version (commit time and hash).
   Copy it to the test machine; don't build there. Each player must be the
   only one of its family on USB (or E219 refuses), and the run holds the
   bench's locks like any other tool.
   - **YP3 family**: `rockslop-cli flash yp3` on a player running Rockbox.
     Expected: the restart request puts it in download mode (no keys),
     probe, backup with CRC32 verified, write with the player's CRC32
     matching, reboot, card sync and read-back, exit 0.
   - **TS17**: `rockslop-cli flash ts17` on a TS17. Expected: the same path.
     The backup's unit id matches that unit's earlier backups.
   - **Models waiting for a release** (`Board::waits`): `rockslop-cli quiz`,
     answered to one of them, says "Sorry: there's no Rockbox for ..." while
     the newest release that isn't a pre-release doesn't list it, and
     "Rockbox runs on ..." once it does. Run it with `XDG_CACHE_HOME` set
     to an empty directory too, so the package's start comes from GitHub.
   - Keep the output and the `rockslop.log` lines. A step that couldn't
     run (no unit, no slot) is named in the notes as untested.

## After the push

1. CI builds Linux, Windows and the flatpak and publishes the release
   (tag `YYYYMMDD_HHMMSS-hash`).
2. `make macos` at the same commit, then
   `gh release upload TAG dist/Rockslop-macos.zip dist/rockslop-cli-macos`.
3. `gh release edit TAG --notes-file NOTES.md`.
4. Download the assets. Each matches GitHub's sha256 digest, and each
   binary carries the tag (`strings FILE | grep TAG`).

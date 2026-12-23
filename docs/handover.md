# Where the work stands

Notes for whoever goes on with the branch `claude/happy-rubin-ozw880` (pull request #1), so that nothing has to be found out twice. What is new for people is in [CHANGELOG.md](../CHANGELOG.md) under "Unreleased", how the code is laid out and its rules in [CONTRIBUTING.md](../CONTRIBUTING.md). Delete this file when the branch is merged and the list at the end is empty.

State of 23 December 2026: everything planned is built, translated into Bangla (3159 of 3159 texts) and pushed. `cargo clippy --locked --all-targets` has no warnings, 436 tests pass, `packaging/check.sh` passes. These were run by hand on Linux with GTK 4.14 and libadwaita 1.5; no CI has run.

## What to try on a real computer

None of this could be tried where the work was done: a virtual machine without a graphics card, loudspeakers or sticks.

```bash
git fetch origin && git switch claude/happy-rubin-ozw880 && git pull --ff-only
cargo build --release --locked
OBSIDRA_NEW_INSTANCE=1 OBSIDRA_CONFIG_DIR=/tmp/obsidra-try ./target/release/obsidra
```

Without `OBSIDRA_NEW_INSTANCE` an installed Obsidra that is running opens the window instead of the new one. The second variable leaves your settings alone. Files are real: what is deleted there is deleted.

- [ ] A film opens at once with its small picture, plays smoothly in 1080p and 4K, and its window closes at once. The same with <kbd>Space</kbd>.
- [ ] From film to film with <kbd>Alt</kbd> + <kbd>→</kbd>, twenty times: no stutter, and the memory does not keep growing.
- [ ] A song in the compact player; sound through PipeWire and through Bluetooth.
- [ ] A very small window (<kbd>W</kbd>), full screen, and a screen scaled to 125 or 150 %.
- [ ] Copying to a real stick, pulling it out in between, and a network share that is switched off while it is open.
- [ ] A folder with thousands of your own photos: scrolling, zoom, small pictures.
- [ ] zip, 7z and rar files of your own, with and without a password.
- [ ] The Bangla texts, technical words above all.

## Decisions, and why

- **Films play through libmpv, loaded while the app runs** (`viewer/media/mpv.rs`). GStreamer stays for systems without it and for the AppImage, whose older libraries don't mix with mpv's. `OBSIDRA_PLAYER=gstreamer` forces it.
- **Nothing on the interface thread asks mpv and waits.** mpv answers nothing while it opens the loudspeakers (0.3 s here), and lets go of its last picture 0.2 s after a film is closed. So `ask` runs on another thread, and `dispose` leaves the end to the thread "film over".
- **Whatever `engine::open` realizes, `engine::close` has to unrealize.** GTK's stream holds on to itself in between; that kept every film in memory.
- **Nothing is drawn before mpv has had a picture** (`begun`): what it draws until then is black and would replace the small picture.
- **Quick look is a card as large as its contents, films and songs have small windows.** Asked for by the owner: nothing opens in a full window by itself.
- **Fonts are shown in the script they are made for** (`font::words` in the core): one other script beside Latin letters counts as made for it, several mean a font for all the world.
- **Editors are offered only for what they can edit** (`icons::is_for_editors`).

## Measured

Release builds of 0.2.0 and of this branch in turns, four cores, no graphics card, median of three to five:

| | 0.2.0 | Now |
|---|---|---|
| Start with a small folder, until it is over again | 384 ms | 368 ms |
| Open 100,000 files in a running window | 140 ms | 123 ms |
| Scroll them, middle and slowest frame | 2.1, 17.4 ms | 2.1, 17.3 ms |
| Memory with them | 278 MB | 277 MB |
| 20,000 files: zoom 8 times, select all twice, processor time | 837 ms | 507 ms |
| Pack 320 MB in 14,367 files as zip, tar.gz, tar.zst | 2.45, 3.17, 1.05 s | 0.95, 0.85, 1.00 s |
| Unpack them | 0.19, 0.67, 0.54 s | 0.20, 0.70, 0.54 s |
| Photo of 24 megapixels until it is drawn | 476 ms | 138 ms |
| Film of 1080p until its window is drawn | 192 ms | 197 ms |

On a laptop with integrated graphics, with an early build (`d1f0ba8`, debug): a 4K film of 60 pictures a second ran at 60.0 with 44 % of a processor core through mpv, and at 20.9 with 452 % through GStreamer.

How to repeat it: a release build with the script driver in it, and the verbs described at the top of `crates/obsidra/src/script.rs`.

```bash
cargo build --release --locked --config 'profile.release.debug-assertions=true' --target-dir /tmp/obsidra-measure
OBSIDRA_NEW_INSTANCE=1 OBSIDRA_CONFIG_DIR=/tmp/obsidra-try \
  OBSIDRA_SCRIPT="wait 1200; stall; viewtime /path/film.mp4; stall; on view; film 3000; act view.close; wait 700; stall; quit" \
  /tmp/obsidra-measure/release/obsidra /path
cargo run --release -p obsidra-core --example archive_bench -- /some/folder
```

`stall` prints the longest time the interface could do nothing, `film` the pictures a second, the decoder and the work for each. Change nothing else on the computer meanwhile: on a busy one unpacking looked three times slower than it is.

## Traps

- Tests of the helper and of deleting fail as root or when `HOME` names a missing folder. Run them as an ordinary user.
- `GSK_RENDERER=ngl` without a graphics card makes windows stall for seconds. That is the renderer, not the app.
- Small pictures are cached in `~/.cache/thumbnails`: after a change to how they are drawn, old ones stay until the file changes.
- Commit before a merge, and don't touch the tree while the tests are being built.

## Known limits

- **Films:** the AppImage plays them through GStreamer.
- **Archives:** files of a zip with a password are packed on one core; 7z with a password always hides the names; links in rar 5 are left out; the alphabet of old names is guessed for zip only.
- **Pictures:** WebP and TIFF are written through ImageMagick or ffmpeg; words on a picture are always in the lower right corner; `.clr`, `.indd` and some kinds of OpenEXR are not read; APNG stands still; the colour picker is exact up to 64 megapixels.
- **Fonts:** installing one has no undo in the app.
- **Developers:** names in programs are shown as the compiler wrote them, Parquet files show their columns and not their rows, and structures stop at 512 MB for JSON and 48 MB for the others.
- **Network:** a share that does not answer can hold up other shares, though not the window.

## Ideas that were left

Bytes in quick look, exports of the system journal, `.p12` files, and a page for the history of a Git repository.

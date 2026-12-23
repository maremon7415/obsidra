# Working on Obsidra

A file manager for Linux in Rust, GTK 4 and libadwaita. Fast, complete, and good to look at.

## Rules

- **Never block the interface thread.** Disk, archives, D-Bus and network run in `gio::spawn_blocking`
  or async; results come back through `glib::spawn_future_local`. A dead network share must not freeze the window.
- **Never lose data.** Write to a temporary name and rename; never overwrite without asking; paths are
  `Path`/`OsStr`, never assumed UTF-8. File changes go through `transfers::start(window, Request)`.
- **Runs on any distro:** GTK 4.14 and libadwaita 1.5 (Ubuntu 24.04) are the floor; features `v4_14` / `v1_5`.
  CSS there has no `var()`, `:root` or `color-mix()`. Wayland and X11. Every outside program
  (`git`, `pdftoppm`, `ffmpegthumbnailer`, a terminal) is optional: hide or explain the feature when it is missing.
- **Look:** colours, radii and motion come from `style/base.css`; no hard-coded colours elsewhere.
  Light and dark both matter. Motion respects `gtk-enable-animations`. Every icon-only button has a tooltip and an accessible name.
- **Idle means idle:** a window nobody touches uses no processor time. Endless animations run only while they are on screen (map and unmap), timers
  only while something waits for them.
- **Icons:** all ours, drawn in `crates/obsidra/icons/drawings.txt`. To add one: write its name and a few lines of path there
  (the rules of the family are at the top of that file), run `python3 crates/obsidra/icons/build.py`, which writes the SVG and
  lists it in `resources.gresource.xml`, look at it at 16 px, and commit all three. Two commands never share a picture. A test fails
  when a `*-symbolic` name in the source has no drawing, or a drawing no use. File kinds are drawn in `src/icons.rs`; show a file with
  `icons::image(icons::named(name), px)`, never with `gio::content_type_get_icon`. Icons of other programs come from
  `icons::outside`. In a debug build the script verb `audit` lists what lacks a tooltip or comes from another set, and
  `icons docs/icons.png` draws the sheet again.
- **Words:** plain, sentence case, verbs on buttons ("Move to trash"). Errors say what happened and what to do.
- Commands go in the module's `ACTIONS` table, so menus, palette and shortcuts all get them.
- Little code: standard library and GTK first. Comments only for the why. `shortcut:` marks a known limit.
- Logic has a test. `cargo test -p obsidra-core` stays green, `cargo clippy` clean.

## Layout

- `crates/obsidra-core`: no GTK. Listing, sorting, operations, trash, archives, search, tags.
- `crates/obsidra`: the app. `window` (shell), `pane` (listing), `transfers` (operations), `tools` (archives, usage, duplicates),
  `model` (lazy list model), `settings`, `actions`.

## Languages

The English text in the source is the key: `t!("Moved {name}", name)`, `tn!("{n} item", "{n} items", n = count)` where a number decides,
`tc!("short month", "May")` where one word means two things, and `mark!("Undo")` in a table of constants, with `tr(text)` where it is shown.
Give translators whole sentences: never glue words together, and never compare a shown text to decide something.
Names of settings, actions, files and D-Bus stay as they are.

- After changing a text run `scripts/texts.py`. It writes `crates/obsidra/po/obsidra.pot`, brings every `po/*.po` up to date, says what is
  missing (`-v` lists it), lists the languages that are ready (nine texts of ten) in `resources.gresource.xml`, and translates the files in `data/`.
  A test fails until this is done.
- To translate, fill in the `msgstr` lines of `po/CODE.po` with any editor for `.po` files, and keep the names in braces. A text marked
  `fuzzy` was guessed from an older one: check it and take the mark away. For a new language add a line to `LANGUAGES` in
  `obsidra-core/src/lang.rs` and a file with the same head as the others.
- A debug build speaks English, so that scripts find their buttons. `OBSIDRA_LANG=bn` asks for another language, and the script verb `rtl`
  shows the layout for Arabic.

## Seeing it without a display

Debug builds run a script (`src/script.rs`) and can draw themselves to a PNG:

```bash
gtk4-broadwayd :7 &
OBSIDRA_NEW_INSTANCE=1 OBSIDRA_CONFIG_DIR=/tmp/cfg GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 \
  OBSIDRA_SCRIPT="dark; wait 1500; select 1 2; shot /tmp/a.png; quit" cargo run -- /some/folder
```

Set `OBSIDRA_TRASH_DIR` to a scratch folder as well: it is then the only trash the app knows, so nothing real is touched.

A debug build lists no files for "Search everywhere" until `OBSIDRA_INDEX_HOME` names a folder that plays your home folder; more folders after a colon play local drives. `OBSIDRA_POWER_SAVER=1` pretends that the battery saver is on.

## Before you send a change

1. For anything larger than a fix, open an issue first, so that nobody works for nothing.
2. Run `cargo clippy --locked --all-targets`, `cargo test --locked` and `packaging/check.sh`.
3. After changing `Cargo.lock` run `scripts/licenses.py`, which writes `THIRD-PARTY-LICENSES.txt`.
4. Say in the pull request what changes for the people who use Obsidra, with a picture when it can be seen.

Your contribution is published under the [MIT licence](LICENSE).

## Packages

`packaging/build.sh` makes all of them in Docker. What gets installed is said once, in `packaging/install.sh`; `packaging/check.sh` fails when a package, the man page or
the completions leave something out. `packaging/smoke.sh` installs a package in a clean container, uses the app and takes pictures: look at them. How the AppImage works is
told in `packaging/appimage/AppRun` and `make.sh`. A program is started from it with the system's environment (`own.c`), and `bundle::me()` is how Obsidra starts itself.

<h1><img src="data/icons/hicolor/scalable/apps/io.github.maremon7415.Obsidra.svg" width="48" align="center" alt=""> Obsidra</h1>

A fast, good-looking file manager for every Linux distro. Written in Rust with GTK 4.

![Obsidra showing a folder as a grid](docs/grid-dark.png)

| | |
|---|---|
| ![Details view, light](docs/details-light.png) | ![Disk usage](docs/usage-dark.png) |

## What it does

- **Browse:** details, grid, compact, columns and photos views, everything below a folder in one list, groups, twenty columns to choose from and sort by, folder sizes, tabs that can be kept as workspaces, split view, breadcrumbs you can type in, a home page, pinned folders, drives, network servers, colour tags, git status.
- **Open files right here:** PDF and comics (contents, search, two pages side by side, dark paper), Word, Excel, PowerPoint, LibreOffice and e-books, Markdown, an editor for text, code and tables that hides the secrets in `.env` files, pictures with zoom, turning and a slide show, sound and video. Each in a window of its own, without another program. Office documents are for reading.
- **Look:** quick look on <kbd>Space</kbd> and a preview pane for pictures, code, text, Markdown, PDF, comics, sound, video, fonts, folders and archives. Light and dark, seven accents.
- **Change:** copy, move, link and trash with a queue, pause, resume after a crash, conflict questions, "Try again", a speed limit, a check of every copy, undo, redo and a history to go back in. Bulk rename with a live preview, sorting into folders, dates, music details. Properties, earlier versions from snapshots and git, permissions, access lists and checksums. Compare two files or two folders and bring them in step.
- **As administrator:** a folder can be opened with a password, in the same window. Only a small helper runs as root, never the app.
- **Archives:** zip, 7z, rar and tar open like folders, and files can be added, renamed and removed in them. Create zip, 7z, tar.gz, tar.xz and tar.zst, with a password for zip and 7z, in parts if needed. Disc images mount with a click.
- **Cloud and network:** Google Drive, OneDrive, Dropbox and others through rclone, servers nearby, SFTP, Windows shares, FTP and WebDAV. Share files by a link and a QR code that any phone in the same network can open, or a folder with Windows computers through Samba.
- **Convert and send:** pictures, sound, video, documents and archives into other formats; to phones and computers nearby through LocalSend, KDE Connect, Bluetooth or e-mail, and from them.
- **Terminal** in the window that follows the folder, a folder tree, a shelf to collect files on, your own menu commands and those of KDE and other file managers.
- **Find:** search as you type in one folder or everywhere at once, by name or inside text files, PDFs and office documents, with whole words, regular expressions and filters such as `type:image size:>10mb modified:<7d`. Searches can be saved in the sidebar. The list that makes this instant stays on your computer.
- **Clean up:** a disk usage map, a duplicate finder, and a list of empty folders, broken links, large and forgotten files.
- **On the desktop:** its window for opening and saving files in other apps too (Preferences, General: off until you switch it on), and pinned places and recent files in the search of KDE and GNOME.
- **Command palette** on <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd>, and every shortcut can be changed.

## Speed

Measured on a Ryzen laptop with integrated graphics and an NVMe drive:

| | |
|---|---|
| Open a folder of 100,000 files | 0.12 s |
| Work per frame while scrolling it | 2.4 ms typical, 6.7 ms worst |
| Copy 10,000 small files (btrfs) | 0.36 s (`cp -r`: 0.55 to 0.73 s) |

## Install

Needs GTK 4.14 and libadwaita 1.5: Ubuntu 24.04, Debian 13, current Fedora, Arch and newer. Works on Wayland and X11.

Arch, from a checkout:

```bash
cd packaging && makepkg -si
```

Debian, Ubuntu and Fedora packages, built in Docker into `dist/`:

```bash
docker build -t obsidra-build packaging
docker run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp -v "$PWD:/src" obsidra-build packaging/build.sh
```

Any other distro, with Rust and the GTK 4 and libadwaita development files:

```bash
cargo build --release --locked && sudo packaging/install.sh /usr/local
```

Optional helpers: `gvfs` (network, phones), `rclone` (cloud drives), `samba` (sharing folders), `avahi` (servers nearby), `poppler` (PDF pages with something our own reader can't draw), `djvulibre` and `ghostscript` (DjVu and PostScript), `qpdf` (saving some pages of a PDF), `ffmpegthumbnailer` (video thumbnails), GStreamer plugins (sound and video), `git`, `bsdtar` (iso and other rare archives).

## Working on it

See [CONTRIBUTING.md](CONTRIBUTING.md). MIT licensed. The feature set was inspired by [rustyfiles](https://github.com/gelenmedya/rustyfiles); the code is its own.

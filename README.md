<h1><img src="data/icons/hicolor/scalable/apps/io.github.maremon7415.Obsidra.svg" width="48" align="center" alt=""> Obsidra</h1>

A fast, good-looking file manager for every Linux distro. Written in Rust with GTK 4.

![Obsidra showing a folder as a grid](docs/grid-dark.png)

| | |
|---|---|
| ![Details with the preview pane, light](docs/details-light.png) | ![Marks in a PDF](docs/pdf-dark.png) |
| ![A picture being cropped](docs/picture-light.png) | ![All icons are its own](docs/icons.png) |

## What it does

- **Browse:** details, grid, compact, columns and photos views, everything below a folder in one list, groups, more than twenty columns to choose from and sort by, folder sizes, tabs that can be kept as workspaces, split view, breadcrumbs you can type in, a home page, pinned folders, drives, network servers, colour tags, stars and comments (the same as in Dolphin), git status.
- **Open files right here:** PDF and comics (contents, search, two pages side by side, dark paper), Word, Excel, PowerPoint, LibreOffice and e-books, Markdown and Jupyter notebooks, letters (.eml, .mbox), calendars, contacts, SQLite databases with millions of rows, 3D models that turn under the pointer (STL, OBJ, PLY, 3MF, glTF), what is in a package (.deb, .rpm, Arch, Alpine, Android, AppImage) or a torrent, an editor for text, code and tables that hides the secrets in `.env` files, pictures with zoom, turning and a slide show, sound and video. Each in a window of its own, without another program, and on paper with <kbd>Ctrl</kbd>+<kbd>P</kbd>. Everything but text, tables, pictures and PDF is for reading. Files without an extension are known by what is in them.
- **Look:** quick look on <kbd>Space</kbd> and a preview pane for pictures, code, text, Markdown, PDF, comics, sound, video, fonts, folders and archives. Light and dark, seven accents. On a touchpad two fingers sideways go back and forward, and pinching sizes the icons.
- **Change:** copy, move, link and trash with a queue, pause, resume after a crash, conflict questions, "Try again", a speed limit, a check of every copy, undo, redo and a history to go back in. Bulk rename with a live preview, sorting into folders, dates, music details. Properties, earlier versions from snapshots and git, permissions, access lists and checksums. Compare two files or two folders and bring them in step.
- **As administrator:** a folder can be opened with a password, in the same window. Only a small helper runs as root, never the app.
- **Archives:** zip, 7z, rar and tar open like folders, and files can be added, renamed and removed in them. Create zip, 7z, tar.gz, tar.xz and tar.zst, with a password for zip and 7z, in parts if needed. Disc images mount with a click.
- **Cloud and network:** Google Drive, OneDrive, Dropbox and others through rclone, servers nearby, SFTP, Windows shares, FTP and WebDAV. Share files by a link and a QR code that any phone in the same network can open, or a folder with Windows computers through Samba.
- **Convert and send:** pictures, sound, video, documents and archives into other formats; to phones and computers nearby through LocalSend, KDE Connect, Bluetooth or e-mail, and from them.
- **Terminal** in the window that follows the folder, a folder tree, a shelf to collect files on, your own menu commands and those of KDE and other file managers.
- **Find:** search as you type in one folder or everywhere at once, by name or inside text files, PDFs and office documents, with whole words, regular expressions and filters such as `type:image size:>10mb modified:<7d stars:4`. Searches can be saved in the sidebar. The list that makes this instant stays on your computer.
- **Clean up:** a disk usage map, a duplicate finder, and a list of empty folders, broken links, large and forgotten files.
- **On the desktop:** its window for opening and saving files in other apps too (Preferences, General: off until you switch it on), and pinned places and recent files in the search of KDE and GNOME.
- **Command palette** on <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd>, and every shortcut can be changed.

## Speed

Measured on a Ryzen laptop with integrated graphics and an NVMe drive:

| | |
|---|---|
| Start until a folder is on the screen | 0.25 s (Dolphin: 0.33 s) |
| The same with 100,000 files in it | 0.26 s, 84 MB (Dolphin: 0.34 s, 178 MB) |
| Open a folder of 100,000 files in a running window | 0.12 s |
| Work per frame while scrolling it | 2.4 ms typical, 6.7 ms worst |
| Copy 10,000 small files (btrfs) | 0.36 s (`cp -r`: 0.55 to 0.73 s) |

## Install

The AppImage runs on any distro of the last six years or so, Alpine included: make it executable and start it. It brings its own libraries; Preferences, General puts it into the applications menu. Working as administrator needs one of the packages.

The packages need GTK 4.14 and libadwaita 1.5: Ubuntu 24.04, Debian 13, current Fedora, openSUSE Tumbleweed, Arch and newer. Works on Wayland and X11.

Arch, from a checkout:

```bash
cd packaging && makepkg -si
```

Packages for Debian, Ubuntu, Fedora and openSUSE, a `tar.gz` and an AppImage, built in Docker into `dist/`:

```bash
packaging/build.sh
```

Any other distro, with Rust and the GTK 4 and libadwaita development files:

```bash
cargo build --release --locked && sudo packaging/install.sh /usr/local
```

Optional helpers, which the packages recommend or suggest under the names of each distro: `gvfs` with its SMB and MTP parts (network, phones), VTE for GTK 4 (terminal panel), GStreamer plugins (sound and video), `ffmpegthumbnailer` (video thumbnails), `bubblewrap` (a sandbox around everything that reads foreign files), `polkit` (administrator), `rclone` and `fuse3` (cloud drives), `avahi` (servers nearby), `sqlite` (looking into databases), `samba` (folder shares), `poppler` (PDF pages with something our own reader can't draw), `djvulibre` and `ghostscript` (DjVu and PostScript), `git`, `bsdtar` (iso and other rare archives), ImageMagick, ffmpeg and LibreOffice (converting).

"Share by link" answers on TCP port 8490, receiving from nearby devices on port 53317 (TCP and UDP). Obsidra never changes a firewall; `man obsidra` says how to let them through.

## Working on it

See [CONTRIBUTING.md](CONTRIBUTING.md). MIT licensed. The feature set was inspired by [rustyfiles](https://github.com/gelenmedya/rustyfiles); the code is its own.

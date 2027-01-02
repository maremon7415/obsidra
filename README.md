<h1><img src="data/icons/hicolor/scalable/apps/io.github.maremon7415.Obsidra.svg" width="48" align="center" alt=""> Obsidra</h1>

A fast, good-looking file manager for every Linux distro. Written in Rust with GTK 4.

[![Release](https://img.shields.io/github/v/release/maremon7415/obsidra?color=2f9e85)](https://github.com/maremon7415/obsidra/releases/latest)
[![Licence: MIT](https://img.shields.io/badge/licence-MIT-2f9e85)](LICENSE)

[Install](#install) · [User guide](docs/guide.md) · [Changelog](CHANGELOG.md) · [Report a problem](https://github.com/maremon7415/obsidra/issues/new/choose)

![Obsidra showing a folder as a grid](docs/grid-dark.png)

| | | |
|---|---|---|
| ![Details with the preview pane, light](docs/details-light.png) | ![Marks in a PDF](docs/pdf-dark.png) | ![A picture being cropped](docs/picture-light.png) |
| ![Quick look at a picture](docs/look-dark.png) | ![A film in its own small window](docs/film.png) | ![The structure of a JSON file beside its text](docs/structure-light.png) |

## Install

All files are on the [release page](https://github.com/maremon7415/obsidra/releases/latest), for 64-bit Intel and AMD computers. Obsidra works on Wayland and X11.

| System | File | Install with |
|---|---|---|
| Any distro | [AppImage](https://github.com/maremon7415/obsidra/releases/download/v0.5.0/Obsidra-0.5.0-x86_64.AppImage) | `chmod +x Obsidra-0.5.0-x86_64.AppImage`, then start it |
| Debian 13, Ubuntu 24.04 and newer | [.deb](https://github.com/maremon7415/obsidra/releases/download/v0.5.0/obsidra_0.5.0_amd64.deb) | `sudo apt install ./obsidra_0.5.0_amd64.deb` |
| Fedora | [.rpm](https://github.com/maremon7415/obsidra/releases/download/v0.5.0/obsidra-0.5.0.x86_64.rpm) | `sudo dnf install ./obsidra-0.5.0.x86_64.rpm` |
| openSUSE Tumbleweed | [.rpm](https://github.com/maremon7415/obsidra/releases/download/v0.5.0/obsidra-0.5.0.x86_64.rpm) | `sudo zypper install --allow-unsigned-rpm ./obsidra-0.5.0.x86_64.rpm` |
| Arch | [.pkg.tar.zst](https://github.com/maremon7415/obsidra/releases/download/v0.5.0/obsidra-0.5.0-1-x86_64.pkg.tar.zst) | `sudo pacman -U obsidra-0.5.0-1-x86_64.pkg.tar.zst` |
| Others with GTK 4.14 and libadwaita 1.5 | [.tar.gz](https://github.com/maremon7415/obsidra/releases/download/v0.5.0/obsidra-0.5.0-x86_64.tar.gz) | `sudo tar -xzf obsidra-0.5.0-x86_64.tar.gz --strip-components=1 -C /usr/local` |

The AppImage brings its own libraries and runs on distros of the last six years or so, Alpine included. Preferences, General puts it into the applications menu. Working as administrator needs one of the packages.

To check a download, put [SHA256SUMS](https://github.com/maremon7415/obsidra/releases/download/v0.5.0/SHA256SUMS) next to it and run `sha256sum -c --ignore-missing SHA256SUMS`.

### From source

With Rust and the development files of GTK 4 and libadwaita:

```bash
git clone https://github.com/maremon7415/obsidra
cd obsidra
cargo build --release --locked
sudo packaging/install.sh /usr/local
```

On Arch, `cd packaging && makepkg -si` makes a package. `packaging/build.sh` builds all the others in Docker, into `dist/`.

### Optional helpers

Obsidra works without them. The packages recommend or suggest them, under the names of each distro: `gvfs` with its SMB and MTP parts (network, phones), VTE for GTK 4 (terminal panel), `mpv` or its library `libmpv` (sound and video; GStreamer plugins do instead), `ffmpeg` (pictures and parts of films, converting sound and video), `ffmpegthumbnailer` (video thumbnails), `bubblewrap` (a sandbox around everything that reads foreign files), `polkit` (administrator), `rclone` and `fuse3` (cloud drives), `avahi` (servers nearby), `sqlite` (looking into databases), `samba` (folder shares), `poppler` (PDF pages with something our own reader can't draw), `djvulibre` and `ghostscript` (DjVu and PostScript), `git`, `bsdtar` (iso and other rare archives), 7-Zip (Windows images, squashfs, installers and disks of virtual machines), ImageMagick and LibreOffice (converting).

## What it does

- **Browse:** details, grid, compact, columns and photos views, everything below a folder in one list, groups, more than twenty columns to choose from and sort by, folder sizes, tabs that can be kept as workspaces, split view, breadcrumbs you can type in, a home page, pinned folders, drives, network servers, colour tags, stars and comments (the same as in Dolphin), git status.
- **Open files right here:** PDF and comics (contents, search, two pages side by side, dark paper), Word, Excel, PowerPoint, LibreOffice and e-books, Markdown and Jupyter notebooks, letters (.eml, .mbox), calendars, contacts, SQLite databases with millions of rows, 3D models that turn under the pointer (STL, OBJ, PLY, 3MF, glTF), what is in a package (.deb, .rpm, Arch, Alpine, Android, AppImage) or a torrent, an editor for text, code and tables that hides the secrets in `.env` files, pictures with zoom, turning and a slide show, sound and video. Also what other programs made: Photoshop, GIMP, Krita, Illustrator, Affinity, Procreate and Sketch files, photos straight from the camera, OpenEXR and more (of some, the preview that is saved in them). Each in a window of its own, without another program, and on paper with <kbd>Ctrl</kbd>+<kbd>P</kbd>. Everything but text, tables, pictures and PDF is for reading. Files without an extension are known by what is in them.
- **Films and songs:** in small windows, decoded on the graphics card. One picture back or on, chapters, subtitles that can be moved in time, small pictures above the line, a very small window that stays beside the work, and parts saved without loss, as sound or as a GIF.
- **For designers:** pick colours under a magnifier, palettes as swatches, the colours, light and layers of a picture, two pictures beside each other, many pictures resized, converted and signed at once, and fonts with your own words, all their styles and characters.
- **For developers:** the branch, changes and web links of Git, any file as its bytes with what they mean, logs in colour with a filter that follows what is written, the structure of JSON, YAML, TOML and XML with paths to copy, and what is in programs, libraries, certificates, keys and Parquet files.
- **Look:** quick look on <kbd>Space</kbd>, a small card with a preview or the facts of every file, and a preview pane that also adds up folders and selections by kind. Light and dark, seven accents. On a touchpad two fingers sideways go back and forward, and pinching sizes the icons.
- **Change:** copy, move, link and trash with a queue, pause, resume after a crash, conflict questions, "Try again", a speed limit, a check of every copy, undo, redo and a history to go back in. Bulk rename with a live preview, sorting into folders by kind, date or rules of your own, dates, music details. Properties, earlier versions from snapshots and git, permissions, access lists and checksums. Compare two files or two folders and bring them in step.
- **As administrator:** a folder can be opened with a password, in the same window. Only a small helper runs as root, never the app.
- **Archives:** zip, 7z, rar, tar and more than twenty other kinds open like folders, and so do apps, e-books and documents. In zip, 7z and tar files can be added, renamed and removed. Create zip, 7z, tar.gz, tar.xz and tar.zst on every core, with a password for zip and 7z, in parts or one for each item if needed. A damaged archive gives out what is still good. Disc images mount with a click.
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

Archives, measured on a server with four cores and 320 MB of source code in 14,000 files:

| | Pack | Unpack |
|---|---|---|
| zip | 0.95 s (`zip`: 5.8 s, `7z`: 7.2 s) | 0.20 s (`unzip`: 1.8 s) |
| tar.gz | 0.85 s (`tar`: 6.2 s) | 0.70 s (`tar`: 1.5 s) |

## Privacy

No account, no telemetry, no advertising. Obsidra goes online only for what you ask it to: servers, cloud drives and sharing. The search index, tags and settings stay on your computer. See [SECURITY.md](SECURITY.md) for how it handles administrator rights and foreign files.

## Help and contributing

- [User guide](docs/guide.md): every shortcut, search filters, sharing, and what to do when something does not work
- [Report a problem or suggest a feature](https://github.com/maremon7415/obsidra/issues/new/choose)
- [CONTRIBUTING.md](CONTRIBUTING.md): how the code is laid out, its rules, and how to translate Obsidra
- [Notes for developers](docs/development.md): why some things are as they are, how to measure, and known limits

## Licence

[MIT](LICENSE). The licences of the libraries it is built with are in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt). The feature set was inspired by [rustyfiles](https://github.com/gelenmedya/rustyfiles); the code is its own.

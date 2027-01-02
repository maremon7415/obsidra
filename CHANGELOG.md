# Changelog

## 0.5.0 (2027-01-02)

### New

- **Names for tabs:** "Name this tab" in the menu of a tab. The name stays while you walk through folders, and after a restart.
- **Commands in the address bar:** type `code .` or `git status` after <kbd>Ctrl</kbd>+<kbd>L</kbd>; when there is no such place, the program runs in the terminal panel, in the open folder.

### Better

- The preview of a large packed tar stops when you move on, large CSV files are shown as text, and "Everything below" rests between reloads. Thanks to @Asmodeus1354.

## 0.4.0 (2027-01-01)

### New

- **Rules of your own for tidying a folder:** "Sort into folders" has "My rules". Write what goes where in the words of the search, see what would move, and undo it if you change your mind.
- **Decode films without the graphics card:** a switch in Preferences, for systems where a film has sound but stays black.
- **Sort by two columns:** <kbd>Shift</kbd>+click a second column title.
- "This week" begins on the day your locale says. Thanks to @Saksham576.

### Fixed

- VS Code from recent RPMs is found by "Open in editor" again. Thanks to @tom-berthoud.

## 0.3.1 (2026-12-31)

### New

- **An accent colour of your own:** a new dot after the swatches in Preferences opens the colour chooser, and the whole app takes the colour. Thanks to @qwerty2824qq-lab.

### Fixed

- The accent dots in Preferences and the folder colour dots could not be seen.

## 0.3.0 (2026-12-24)

Faster everywhere, films on the graphics card, and tools for people who write code, take photos, design or cut films.

### New

- **Films play through mpv's library** where it is installed: decoded on the graphics card and drawn in the size of the window. GStreamer still plays where it is missing.
- **Small windows for films and songs:** a film fills its own window and its controls come when the pointer moves; a song has a compact player with the other files of its folder. A very small window (<kbd>W</kbd>) stays beside the work.
- **Tools for films:** one picture back or on, chapters, small pictures above the line, a picture saved or copied, a part saved without loss, as sound or as a GIF, subtitle files dropped on the film and moved in time, and going on where a film was left.
- **Quick look is a small card** as large as its contents, for every file: what has no preview shows its facts, and a folder its size. <kbd>I</kbd> shows the details.
- **The preview pane adds up** what a folder or a selection holds, by kind and size.
- **Pictures of other programs:** Photoshop, GIMP, Krita, OpenRaster, Procreate, Sketch, Affinity, Illustrator, camera files, OpenEXR, Radiance, DDS, TGA, QOI and icons, with their colour profiles and small pictures in the folder.
- **For designers:** pick colours under a magnifier as HEX, RGB, HSL or OKLCH, the colours a picture is made of, a histogram, layers, two pictures beside each other with one zoom, and palettes of GIMP, Krita, Adobe and LibreOffice as swatches.
- **Many pictures at once:** size, format, names, a folder of their own, words in the corner, and what they say about the person taken out.
- **Fonts open in a window of their own:** your own words in eight sizes, every style and the sliders of variable fonts, all characters to copy, designer and licence, and a button that installs them. Quick look and small pictures show a font in the script it is made for, such as Bangla or Arabic.
- **For code and servers:** every file as its bytes, with what they mean as numbers and times; logs with levels in colour, a filter and following; the structure of JSON, YAML, TOML, XML and property lists beside the text; what is in programs, libraries, certificates, keys, compiled modules and Parquet files.
- **Git:** the branch and what is not pushed in the status bar, a file against the last commit, links to the file or line on the website, who wrote a line, and files that Git is to ignore.
- **Shorter ways for developers:** “Copy as” for paths and contents, “Open in editor”, new files of common types, and scripts that run in the terminal panel.
- **More archives:** lz4, lzip, lzma, brotli and .Z without another program; xar, lha, Windows images, squashfs, disk images and installers through bsdtar and 7-Zip. Apps, e-books and documents can be looked into.
- **More for archives:** one archive for each item, names that are left out, originals and archives to the trash afterwards, a question for each name that is taken, the good part of a damaged archive, names of old zips in their own alphabet, and what an archive is like in its properties.

### Better

- Zip, tar.gz and tar.bz2 are packed and tar.xz is unpacked on every core, and films and photos are not packed a second time.
- Photos come at once with the small picture the camera made, large pictures and the next ones are ready sooner, and only the part on the screen goes to the graphics card.
- Large folders: selecting, zooming, sorting and files that change do a fraction of the work, and only what changed is read again.
- Tabs out of sight wait until they are shown, so a session with many tabs starts sooner and in less memory.
- A network share that does not answer no longer holds up the window.
- Large folders are deleted by several threads, and the bar of a copy to a stick no longer runs ahead of the stick.
- After a transfer the app rests, instead of waking the processor 60 times a second.
- The home page has the whole window, and the buttons of the dialogs for archives and other formats stay in sight.
- “Open in editor” is offered only for what an editor can edit.

### Fixed

- A film was black for a moment when it opened. Its small picture is there at once now.
- The window stood still while a film opened its sound, and again when it was closed. Now it never waits for the player.
- Without a graphics card, films that were left for the next one stayed in memory.
- Fonts of web pages (WOFF and WOFF2) were not shown.
- A bold font was shown as the regular one in quick look when that is installed too.
- Tables without row numbers in SQLite databases could be shown in another order than that of their key.
- A film in the preview pane pushed the list of files aside.
- Extracting with “Move the archive to the trash afterwards” keeps the archive when a file was skipped or 7-Zip was stopped halfway.
- Zip and 7z refuse two names that would become the same in them, instead of keeping only one of the files.

### Safer

- A foreign Git repository could run a program of its own when its folder was opened, through a filter with “=” in its name.
- A link in a hostile archive could point out of the folder it was extracted to.
- A file that calls itself a film but is a list of web addresses no longer makes the player go online. Playlists of web radio don’t play for the same reason.
- Small files made to fill the memory (pictures, palettes, programs, tables) are refused.

## 0.2.0 (2026-12-23)

The first public release.

### New

- **Files open in Obsidra itself:** documents, sheets, slides, books, PDFs, pictures, sound, video, text and code, and also letters, calendars, contacts, SQLite databases, notebooks, 3D models, packages and torrents.
- **Editing:** crop, straighten, draw on and brighten pictures; move, mark, fill in and join the pages of a PDF.
- **Printing** of documents, sheets, pictures and text.
- **Search everywhere** from an index that stays on your computer, also inside documents.
- **Sharing:** cloud drives, servers nearby, folder shares, and a link with a QR code for any phone in the network.
- **Order:** stars, comments and colour tags, clean up, sorting into folders, dates, music details, workspaces and earlier versions.
- **Copying:** a queue with a speed limit and a check of every copy.
- Touchpad gestures, icons of its own, and Bangla as a second language.
- An AppImage, and packages for Debian, Ubuntu, Fedora, openSUSE and Arch.

### Better

- Starts sooner, and needs less memory in folders with a hundred thousand files.

### Fixed

- Unplugging the mouse could end the app after GTK's inspector had been opened with a shortcut.
- The message of an empty folder pushed the terminal out of a low window.

## 0.1.1 (2026-12-22)

- Opening the app no longer freezes while a phone or camera is plugged in.

## 0.1.0 (2026-12-22)

- First version.

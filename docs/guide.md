# User guide

- [First steps](#first-steps)
- [Search](#search)
- [Sharing with other devices](#sharing-with-other-devices)
- [Working as administrator](#working-as-administrator)
- [In the terminal](#in-the-terminal)
- [Where Obsidra keeps its files](#where-obsidra-keeps-its-files)
- [When something does not work](#when-something-does-not-work)
- [Keyboard shortcuts](#keyboard-shortcuts)

## First steps

- <kbd>Ctrl</kbd> + <kbd>K</kbd> opens the command palette. Type a few letters of any command, folder or open tab to get there, so there is no need to learn the menus.
- <kbd>Space</kbd> shows the selected file at once, <kbd>Enter</kbd> opens it in a window of its own.
- <kbd>Ctrl</kbd> + <kbd>L</kbd> takes a path, and also a command: when there is no such place, the program runs in the terminal panel, in the open folder.
- Right-click a tab to give it a name of its own.
- <kbd>F3</kbd> puts two folders side by side, <kbd>F4</kbd> opens a terminal that follows the folder.
- <kbd>Ctrl</kbd> + <kbd>Z</kbd> takes back copying, moving, renaming and moving to the trash. Deleting permanently can not be taken back.
- Preferences (<kbd>Ctrl</kbd> + <kbd>,</kbd>) change the look, the panels, the search, your own menu commands and every shortcut.

## Search

<kbd>Ctrl</kbd> + <kbd>F</kbd> searches the folder you are in and everything below it. <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>F</kbd> searches everywhere at once. All words must be in the name, in any order. These filters can be mixed with words:

| Filter | Finds |
|---|---|
| `*.rs` | names that match the whole pattern |
| `ext:pdf` | files with this extension |
| `type:image` | a kind: `image`, `video`, `audio`, `document`, `archive`, `code`, `folder` or `file` |
| `size:>10mb` | larger files, or smaller ones with `<` |
| `modified:<7d` | changed in the last seven days. `modified:today` and `modified:yesterday` work too |
| `content:word` | files with this word inside |
| `stars:4` | files with this rating |
| `comment:word` | files with this word in their comment |
| `hidden:yes` | hidden files too |

For example, `holiday type:image size:>5mb` finds large pictures with "holiday" in their name. <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>D</kbd> keeps a search in the sidebar.

## Tidy a folder

"Sort into folders" (find it with <kbd>Ctrl</kbd> + <kbd>K</kbd>) puts the files of a folder into subfolders by kind, date, letter, extension or tag. It shows what would happen first, and <kbd>Ctrl</kbd> + <kbd>Z</kbd> undoes it.

With **My rules** you say yourself what goes where, in the words of the search above: `type:image` into `Pictures`, `invoice ext:pdf` into `Bills`, `modified:>30d` into `Old`. The first rule a file fits wins, and your rules are kept.

## Sort by two columns

In the details view, click a column to sort, then <kbd>Shift</kbd>+click a second one: files that are equal in the first are put in order by the second. Name, size, changed, type, extension, created and permissions can be the second.

## Sharing with other devices

"Share by link" (<kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>L</kbd>) shows a link and a QR code. Any phone or computer in the same network can open it in its browser, and nothing has to be installed there. The connection is not encrypted, so use it in networks you trust.

Obsidra listens on the network only while you share or receive something, and never changes your firewall. If other devices get no answer, let these ports through:

| For | Port |
|---|---|
| Share by link | 8490, TCP |
| Receiving from nearby devices (LocalSend) | 53317, TCP and UDP |

With `firewalld`, until the next restart:

```bash
sudo firewall-cmd --add-port=8490/tcp
```

With `ufw`:

```bash
sudo ufw allow 8490/tcp
```

## Working as administrator

"Open as administrator" in the menu of a folder asks for a password and opens that folder in the same window. It needs `polkit` and one of the packages: the AppImage can not do it.

## In the terminal

| Command | Does |
|---|---|
| `obsidra ~/Downloads /etc` | opens two tabs |
| `obsidra --select ~/notes.txt` | shows where a file is |
| `obsidra --view report.pdf` | opens a file in its own window |
| `obsidra sftp://user@server/` | opens a place on the network |

`man obsidra` lists all options.

## Where Obsidra keeps its files

| Folder | Holds |
|---|---|
| `~/.config/obsidra` | settings, the tabs of the last time, and text that was not saved yet |
| `~/.cache/obsidra` | the search index. It is made again when it is deleted |
| `~/.cache/thumbnails` | small pictures of files, shared with other programs |
| `~/.local/share/Trash` | the trash, shared with other programs |

Removing Obsidra leaves these folders alone.

## When something does not work

**A film has sound but no picture:** switch on Preferences, "Decode films without the graphics card", and open the film again. This works where films play through `mpv` (`mpv` or `libmpv` installed).

- **After an update the old version is still there:** Obsidra keeps running while a window is open. Quit it with <kbd>Ctrl</kbd> + <kbd>Q</kbd> and start it again.
- **A feature is greyed out or missing:** it may need one of the [optional helpers](../README.md#optional-helpers).
- **The AppImage does not start:** make it executable with `chmod +x`. If it says that FUSE is missing, start it with `APPIMAGE_EXTRACT_AND_RUN=1` in front.
- **To try it with fresh settings:** `OBSIDRA_CONFIG_DIR=$(mktemp -d) obsidra`, after quitting the one that is open.
- **Anything else:** start `obsidra` in a terminal, make it happen again, and [report it](https://github.com/maremon7415/obsidra/issues/new/choose) with what the terminal says.

## Keyboard shortcuts

Every one can be changed in Preferences, Shortcuts. <kbd>Ctrl</kbd> + <kbd>?</kbd> shows them in the app.

### Go

| | |
|---|---|
| Back | <kbd>Alt</kbd> + <kbd>←</kbd> |
| Forward | <kbd>Alt</kbd> + <kbd>→</kbd> |
| Parent folder | <kbd>Alt</kbd> + <kbd>↑</kbd> or <kbd>Backspace</kbd> |
| Reload | <kbd>F5</kbd> or <kbd>Ctrl</kbd> + <kbd>R</kbd> |
| Save this search | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>D</kbd> |
| Home | <kbd>Alt</kbd> + <kbd>Home</kbd> |
| Type a path | <kbd>Ctrl</kbd> + <kbd>L</kbd> |
| Search | <kbd>Ctrl</kbd> + <kbd>F</kbd> |
| Search everywhere | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>F</kbd> |
| Find a command or place | <kbd>Ctrl</kbd> + <kbd>K</kbd> or <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>P</kbd> |

### Files

| | |
|---|---|
| Open | <kbd>Alt</kbd> + <kbd>↓</kbd> |
| Open in new tab | <kbd>Ctrl</kbd> + <kbd>Enter</kbd> |
| Open with other app | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>O</kbd> |
| Show in its folder | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Enter</kbd> |
| New folder | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>N</kbd> |
| Duplicate | <kbd>Ctrl</kbd> + <kbd>D</kbd> |
| Rename many | <kbd>Ctrl</kbd> + <kbd>F2</kbd> |
| Change dates | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>J</kbd> |
| Music details | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>A</kbd> |
| Move to trash | <kbd>Delete</kbd> |
| Delete permanently | <kbd>Shift</kbd> + <kbd>Delete</kbd> |
| Properties | <kbd>Alt</kbd> + <kbd>Enter</kbd> |
| Put on the shelf | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd> |

### Edit

| | |
|---|---|
| Cut | <kbd>Ctrl</kbd> + <kbd>X</kbd> |
| Copy | <kbd>Ctrl</kbd> + <kbd>C</kbd> |
| Paste | <kbd>Ctrl</kbd> + <kbd>V</kbd> |
| Copy path | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>C</kbd> |
| Copy names | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>N</kbd> |
| Rename | <kbd>F2</kbd> |
| Select all | <kbd>Ctrl</kbd> + <kbd>A</kbd> |
| Invert selection | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>I</kbd> |
| Select by name | <kbd>Ctrl</kbd> + <kbd>S</kbd> |
| Select all of this type | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>A</kbd> |
| Filter this folder | <kbd>Ctrl</kbd> + <kbd>I</kbd> |
| Undo | <kbd>Ctrl</kbd> + <kbd>Z</kbd> |
| Redo | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>Z</kbd> or <kbd>Ctrl</kbd> + <kbd>Y</kbd> |
| History | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Z</kbd> |
| Symbolic link | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>V</kbd> |
| Relative symbolic link | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>Alt</kbd> + <kbd>V</kbd> |
| Hard link | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>V</kbd> |

### View

| | |
|---|---|
| Details | <kbd>Ctrl</kbd> + <kbd>1</kbd> |
| Grid | <kbd>Ctrl</kbd> + <kbd>2</kbd> |
| Compact | <kbd>Ctrl</kbd> + <kbd>3</kbd> |
| Columns | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>4</kbd> |
| Photos | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>5</kbd> |
| Larger icons | <kbd>Ctrl</kbd> + <kbd>+</kbd> or <kbd>Ctrl</kbd> + <kbd>equal</kbd> or <kbd>Ctrl</kbd> + <kbd>KP_Add</kbd> |
| Smaller icons | <kbd>Ctrl</kbd> + <kbd>-</kbd> or <kbd>Ctrl</kbd> + <kbd>KP_Subtract</kbd> |
| Normal icon size | <kbd>Ctrl</kbd> + <kbd>0</kbd> |
| Show or hide hidden files | <kbd>Ctrl</kbd> + <kbd>H</kbd> |
| Everything below | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>B</kbd> |
| Quick look | <kbd>Space</kbd> |
| Compare the two files | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>B</kbd> |
| Preview pane | <kbd>Alt</kbd> + <kbd>P</kbd> |
| Sidebar | <kbd>F9</kbd> |
| Terminal panel | <kbd>F4</kbd> |
| Switch between files and terminal | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>F4</kbd> |
| Folder tree | <kbd>F7</kbd> |
| Full screen | <kbd>F11</kbd> |

### Tabs and windows

| | |
|---|---|
| New window | <kbd>Ctrl</kbd> + <kbd>N</kbd> |
| New tab | <kbd>Ctrl</kbd> + <kbd>T</kbd> |
| Close tab | <kbd>Ctrl</kbd> + <kbd>W</kbd> |
| Reopen closed tab | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>T</kbd> |
| Save tabs as workspace | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>W</kbd> |
| Workspaces | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>W</kbd> |

### Quick look

A small card over the folder. With two files selected it shows them side by side.

| | |
|---|---|
| Open and close | <kbd>Space</kbd> |
| File before or after | <kbd>←</kbd> <kbd>→</kbd> |
| Page before or after | <kbd>Page Up</kbd> <kbd>Page Down</kbd> |
| Details | <kbd>I</kbd> |
| Copy the marked text | <kbd>Ctrl</kbd> + <kbd>C</kbd> |
| Open the file | <kbd>Enter</kbd> |

### Pictures

| | |
|---|---|
| File before or after | <kbd>←</kbd> <kbd>→</kbd> |
| Fit, real size | <kbd>F</kbd>, <kbd>1</kbd> |
| Turn right, turn left | <kbd>R</kbd>, <kbd>Shift</kbd> + <kbd>R</kbd> |
| Crop, draw and brighten | <kbd>E</kbd> |
| Pick colours under a magnifier | <kbd>C</kbd> |
| Beside the next picture | <kbd>V</kbd> |
| What is behind clear parts | <kbd>B</kbd> |
| Details, with the colours and a histogram | <kbd>I</kbd> |
| Other pictures of the folder | <kbd>T</kbd> |
| Slide show | <kbd>F5</kbd> |

### Fonts

A font opens with a line of text in eight sizes: type your own words into it, choose a style, or pull the sliders of a variable font. “Characters” shows all it has, and a click copies one. “About” names its designer and licence. “Install” makes it available in all of your programs, for you alone; to take it away again, delete it from `~/.local/share/fonts`.

### Films and songs

They open in small windows: a film fills its own, and its controls come when the pointer moves; a song has a compact player with the other files of its folder below it. Hold a film anywhere to move its window.

| | |
|---|---|
| Play or pause | <kbd>Space</kbd> or <kbd>K</kbd> |
| 5 or 10 seconds back and on | <kbd>←</kbd> <kbd>→</kbd> or <kbd>J</kbd> <kbd>L</kbd> |
| To a tenth of it | <kbd>0</kbd> to <kbd>9</kbd> |
| One picture back or on | <kbd>,</kbd> <kbd>.</kbd> |
| Chapter before or after | <kbd>B</kbd> <kbd>N</kbd> |
| Slower, faster, usual speed | <kbd>[</kbd> <kbd>]</kbd> <kbd>Backspace</kbd> |
| Volume, sound off | <kbd>↑</kbd> <kbd>↓</kbd> or the wheel, <kbd>M</kbd> |
| Save or copy the picture | <kbd>S</kbd>, <kbd>Ctrl</kbd> + <kbd>C</kbd> |
| Begin and end a part, save it, forget it | <kbd>I</kbd> <kbd>O</kbd>, <kbd>E</kbd>, <kbd>X</kbd> |
| Subtitles on or off, earlier, later | <kbd>C</kbd>, <kbd>G</kbd>, <kbd>H</kbd> |
| Again and again (the part, or all of it) | <kbd>R</kbd> |
| Other files of the folder | <kbd>P</kbd> |
| Turn right, fill the window | <kbd>T</kbd>, <kbd>Z</kbd> |
| Very small window, full screen | <kbd>W</kbd>, <kbd>F</kbd> |
| What the file is made of | <kbd>D</kbd> |

A part is saved without loss and at once, exactly to the picture, as its sound alone, or as a GIF. Drop a subtitle file on a film to show it.

### Two panes

| | |
|---|---|
| Split view | <kbd>F3</kbd> |
| Switch to the other pane | <kbd>F6</kbd> |
| Copy to the other pane | <kbd>Shift</kbd> + <kbd>F5</kbd> |
| Move to the other pane | <kbd>Shift</kbd> + <kbd>F6</kbd> or <kbd>F8</kbd> |
| Compare panes | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>M</kbd> |

### Folders

| | |
|---|---|
| Pin this folder to the sidebar | <kbd>Ctrl</kbd> + <kbd>B</kbd> |

### Archives

| | |
|---|---|
| Compress | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>C</kbd> |
| Extract here | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>X</kbd> |
| Extract to | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>E</kbd> |

### Git

In a folder that Git watches, the status bar shows the branch and how many commits are only here (↑) or only at the server (↓), and changed files carry a letter.

| | |
|---|---|
| Changes since the last commit | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>G</kbd> |

### Tools

| | |
|---|---|
| Convert to | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>F</kbd> |
| Send to | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>S</kbd> |
| Share by link | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>L</kbd> |
| Disk usage | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>U</kbd> |
| Find duplicates | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>D</kbd> |
| Clean up | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>K</kbd> |
| Sort into folders | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>O</kbd> |
| Save list of files | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>L</kbd> |
| Open terminal here | <kbd>Shift</kbd> + <kbd>F4</kbd> or <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>T</kbd> |

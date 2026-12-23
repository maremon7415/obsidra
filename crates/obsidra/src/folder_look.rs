//! The icon and colour someone gave a folder. They live in the folder's `.directory` file, where Dolphin
//! keeps its own, so both show the same. An icon set in Nautilus (`metadata::custom-icon`) is read too.

use obsidra_core::{lang::tr, mark, t, tn};
use crate::chooser;
use crate::icons::{self, Icon, Place};
use crate::window::Window;
use adw::prelude::*;
use gtk::gdk_pixbuf::Pixbuf;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const FILE: &str = ".directory";
const GROUP: &str = "Desktop Entry";
/// Ours: Icon= can hold a colour or a symbol, but not both.
const COLOUR: &str = "X-Obsidra-Color";
const LARGEST: u64 = 20_000_000;

/// The names are those of the desktop's own coloured folder icons ("folder-red"). The colours belong to the
/// drawing, like those in `icons.rs`.
const COLOURS: [(&str, &str, [u8; 3]); 10] = [
    ("red", mark!("Red"), [212, 84, 72]),
    ("orange", mark!("Orange"), [222, 128, 58]),
    ("yellow", mark!("Yellow"), [212, 172, 52]),
    ("green", mark!("Green"), [104, 168, 76]),
    ("cyan", mark!("Teal"), [52, 160, 158]),
    ("blue", mark!("Blue"), [74, 138, 210]),
    ("violet", mark!("Violet"), [146, 106, 196]),
    ("magenta", mark!("Pink"), [204, 96, 150]),
    ("brown", mark!("Brown"), [150, 112, 84]),
    ("grey", mark!("Grey"), [124, 134, 142]),
];
const SYMBOLS: [(Place, &str, &str); 7] = [
    (Place::Documents, "folder-documents", mark!("Documents")),
    (Place::Downloads, "folder-download", mark!("Downloads")),
    (Place::Pictures, "folder-pictures", mark!("Pictures")),
    (Place::Music, "folder-music", mark!("Music")),
    (Place::Videos, "folder-videos", mark!("Videos")),
    (Place::Desktop, "user-desktop", mark!("Desktop")),
    (Place::Home, "user-home", mark!("Home")),
];

#[derive(Clone, Debug, Default, PartialEq)]
struct Look {
    colour: Option<[u8; 3]>,
    symbol: Option<Place>,
    /// A picture of the user's.
    picture: Option<gdk::Texture>,
    /// An icon of the desktop's theme that is none of the above.
    named: Option<String>,
}

fn colour(name: &str) -> Option<[u8; 3]> {
    let name = if name == "gray" { "grey" } else { name };
    COLOURS.iter().find(|c| c.0 == name).map(|c| c.2)
}

/// What an Icon= line asks for, apart from pictures.
fn meaning(icon: &str) -> Look {
    let short = icon.trim_start_matches("folder-").trim_start_matches("color-");
    let symbol = SYMBOLS.iter().find(|s| s.1 == icon).map(|s| s.0).or(match icon {
        "folder-downloads" => Some(Place::Downloads),
        "folder-image" | "folder-images" | "folder-picture" => Some(Place::Pictures),
        "folder-sound" => Some(Place::Music),
        "folder-video" => Some(Place::Videos),
        "folder-home" => Some(Place::Home),
        _ => None,
    });
    let colour = if icon.starts_with("folder-") { colour(short) } else { None };
    let plain = matches!(icon, "" | "folder" | "inode-directory");
    Look { colour, symbol, named: (colour.is_none() && symbol.is_none() && !plain).then(|| icon.to_owned()), picture: None }
}

fn picture(path: &Path) -> Option<gdk::Texture> {
    // A pipe or a device by that name would never finish reading.
    path.metadata().ok().filter(|m| m.is_file() && m.len() < LARGEST)?;
    #[allow(deprecated)] // The way without a Pixbuf can't scale while it reads.
    Pixbuf::from_file_at_size(path, 256, 256).ok().map(|p| gdk::Texture::for_pixbuf(&p))
}

/// Reads the disk.
fn read(folder: &Path) -> Option<Look> {
    let file = folder.join(FILE);
    let keys = glib::KeyFile::new();
    if file.metadata().is_ok_and(|m| m.is_file() && m.len() < 100_000) && keys.load_from_file(&file, glib::KeyFileFlags::NONE).is_ok() {
        let icon = keys.string(GROUP, "Icon").unwrap_or_default();
        let own = keys.string(GROUP, COLOUR).ok().and_then(|c| colour(&c));
        let mut look = if icon.contains('/') { Look { picture: picture(&folder.join(icon.as_str())), ..Look::default() } } else { meaning(&icon) };
        look.colour = own.or(look.colour);
        if look != Look::default() {
            return Some(look);
        }
    }
    let info = gio::File::for_path(folder).query_info("metadata::custom-icon,metadata::custom-icon-name", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok()?;
    let look = match (info.attribute_string("metadata::custom-icon"), info.attribute_string("metadata::custom-icon-name")) {
        (Some(uri), _) => {
            let path = if uri.contains("://") { gio::File::for_uri(&uri).path()? } else { folder.join(uri.as_str()) };
            Look { picture: picture(&path), ..Look::default() }
        }
        (None, Some(name)) => meaning(&name),
        _ => return None,
    };
    (look != Look::default()).then_some(look)
}

struct Known {
    /// When the folder last changed; `.directory` coming or going changes it too.
    changed: i64,
    /// None while it is being read.
    look: Option<Option<Rc<Look>>>,
    /// Who drew this folder, to draw it again.
    seen: Vec<glib::WeakRef<gtk::Widget>>,
}

thread_local!(static KNOWN: RefCell<HashMap<PathBuf, Known>> = RefCell::default());

fn redraw(seen: &[glib::WeakRef<gtk::Widget>]) {
    seen.iter().filter_map(|w| w.upgrade()).for_each(|w| w.queue_draw());
}

/// The look of a folder drawn by `on`: None when it has none, or while that is not known yet, in which case
/// `on` is drawn again as soon as it is.
fn known(on: &gtk::Widget, folder: &Path, changed: i64) -> Option<Rc<Look>> {
    let look = KNOWN.with_borrow_mut(|all| {
        if all.len() > 4096 {
            all.clear();
        }
        let known = all.get_mut(folder).filter(|k| k.changed == changed)?;
        if !known.seen.iter().any(|w| w.upgrade().as_ref() == Some(on)) {
            known.seen.retain(|w| w.upgrade().is_some());
            known.seen.push(on.downgrade());
        }
        Some(known.look.clone())
    });
    if let Some(look) = look {
        return look.flatten();
    }
    // Until the new look is read the old one stays, so nothing flickers.
    let old = KNOWN.with_borrow_mut(|all| all.insert(folder.into(), Known { changed, look: None, seen: vec![on.downgrade()] })).and_then(|k| k.look.flatten());
    ask(on, folder, changed);
    old
}

thread_local! {
    /// What is to be read, the newest last, and the widget that asked.
    static ASKED: RefCell<Vec<(usize, PathBuf, i64)>> = const { RefCell::new(vec![]) };
    static READING: Cell<bool> = const { Cell::new(false) };
}

/// A few folders at a time. A widget that draws another folder by now has scrolled away from the one before.
fn ask(on: &gtk::Widget, folder: &Path, changed: i64) {
    let on = on.as_ptr() as usize;
    ASKED.with_borrow_mut(|asked| {
        for (_, gone, _) in asked.extract_if(.., |a| a.0 == on) {
            KNOWN.with_borrow_mut(|all| all.remove(&gone));
        }
        asked.push((on, folder.into(), changed));
    });
    if READING.replace(true) {
        return;
    }
    glib::spawn_future_local(async {
        loop {
            glib::timeout_future(std::time::Duration::from_millis(20)).await;
            let some = ASKED.with_borrow_mut(|asked| asked.split_off(asked.len().saturating_sub(12)));
            if some.is_empty() {
                return READING.set(false);
            }
            let looks = gio::spawn_blocking(move || some.into_iter().map(|(_, folder, changed)| (read(&folder), folder, changed)).collect::<Vec<_>>()).await.unwrap_or_default();
            KNOWN.with_borrow_mut(|all| {
                for (look, folder, changed) in looks {
                    if let Some(known) = all.get_mut(&folder).filter(|k| k.changed == changed) {
                        if look.is_some() {
                            redraw(&known.seen);
                        }
                        known.look = Some(look.map(Rc::new));
                    }
                }
            });
        }
    });
}

/// The picture for a folder that has a look of its own.
pub fn art(on: &gtk::Widget, folder: &Path, changed: i64, px: i32, accent: &gdk::RGBA, dark: bool) -> Option<gdk::Texture> {
    Some(draw(&*known(on, folder, changed)?, folder, px, accent, dark))
}

fn draw(look: &Look, folder: &Path, px: i32, accent: &gdk::RGBA, dark: bool) -> gdk::Texture {
    if let Some(picture) = &look.picture {
        return picture.clone();
    }
    if let Some(name) = &look.named && let Some(texture) = themed(name) {
        return texture;
    }
    let tint = look.colour.map_or(*accent, |[r, g, b]| gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0));
    icons::texture(look.symbol.map_or_else(|| icons::folder(folder), |s| Icon::Folder(Some(s))), px, &tint, dark)
}

/// An icon of the desktop by its name; read once.
fn themed(name: &str) -> Option<gdk::Texture> {
    thread_local!(static NAMED: RefCell<HashMap<String, Option<gdk::Texture>>> = RefCell::default());
    if let Some(known) = NAMED.with_borrow(|n| n.get(name).cloned()) {
        return known;
    }
    let texture = icons::outside_file(name).and_then(|p| picture(&p));
    NAMED.with_borrow_mut(|n| n.insert(name.into(), texture.clone()));
    texture
}

/// Writes the choice, keeping everything else in the file. Reads and writes the disk.
fn store(folder: &Path, icon: Option<&str>, colour: Option<&str>) -> std::io::Result<()> {
    let file = folder.join(FILE);
    // A link stays a link.
    let file = file.canonicalize().unwrap_or(file);
    let keys = glib::KeyFile::new();
    match keys.load_from_file(&file, glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS) {
        Ok(()) => {}
        Err(e) if e.matches(glib::FileError::Noent) => {}
        Err(e) if file.metadata().is_ok_and(|m| m.len() > 0) => return Err(Error::new(ErrorKind::InvalidData, e.message().to_owned())),
        Err(_) => {}
    }
    for (key, value) in [("Icon", icon), (COLOUR, colour)] {
        match value {
            Some(value) => keys.set_string(GROUP, key, value),
            None => _ = keys.remove_key(GROUP, key),
        }
    }
    let empty = keys.groups().iter().all(|g| keys.keys(g).is_ok_and(|k| k.is_empty()));
    if empty {
        return std::fs::remove_file(&file).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) });
    }
    let temp = file.with_file_name(format!(".directory.{}.tmp", std::process::id()));
    std::fs::write(&temp, keys.to_data().as_bytes()).and_then(|()| std::fs::rename(&temp, &file)).inspect_err(|_| _ = std::fs::remove_file(&temp))
}

fn save(folder: &Path, icon: Option<&str>, colour: Option<&str>) -> std::io::Result<()> {
    store(folder, icon, colour)?;
    // An icon given in Nautilus would show again once ours is gone.
    let file = gio::File::for_path(folder);
    let named = file.query_info("metadata::custom-icon,metadata::custom-icon-name", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE);
    for name in ["metadata::custom-icon", "metadata::custom-icon-name"] {
        if named.as_ref().is_ok_and(|i| i.has_attribute(name)) {
            let name = std::ffi::CString::new(name).expect("no NUL in it");
            // SAFETY: "invalid" with no value is how GIO unsets an attribute; the safe binding has no word for it.
            unsafe { gio::ffi::g_file_set_attribute(file.as_ptr(), name.as_ptr(), gio::ffi::G_FILE_ATTRIBUTE_TYPE_INVALID, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut()) };
        }
    }
    Ok(())
}

/// What the dialog has picked so far.
#[derive(Default)]
struct Picked {
    colour: Cell<Option<usize>>,
    symbol: Cell<Option<usize>>,
    picture: RefCell<Option<(PathBuf, gdk::Texture)>>,
}

/// The one picked folder, or else the folder on screen.
fn wanted(window: &Window) -> Vec<PathBuf> {
    let picked = window.pane().selected();
    if picked.is_empty() { window.pane().location().folder().map(Path::to_owned).into_iter().collect() } else { picked.iter().map(|e| e.path()).collect() }
}

pub fn possible(window: &Window) -> bool {
    use obsidra_core::Location;
    let picked = window.pane().selected();
    let at = window.pane().location();
    !matches!(at, Location::Archive { .. } | Location::Trash) && if picked.is_empty() { at.folder().is_some() } else { picked.iter().all(|e| e.is_dir()) }
}

pub fn choose(window: &Window) {
    let folders = wanted(window);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let Some(first) = folders.first().cloned() else { return };
        let look = gio::spawn_blocking(move || read(&first)).await.ok().flatten().unwrap_or_default();
        dialog(&window, folders, &look);
    });
}

fn dialog(window: &Window, folders: Vec<PathBuf>, now: &Look) {
    let picked = Rc::new(Picked::default());
    picked.colour.set(now.colour.and_then(|c| COLOURS.iter().position(|x| x.2 == c)));
    picked.symbol.set(now.symbol.and_then(|s| SYMBOLS.iter().position(|x| x.0 == s)));

    let preview = gtk::Image::builder().pixel_size(112).css_classes(["look-preview"]).build();
    let first = folders[0].clone();
    let (own, named) = (now.picture.clone(), now.named.clone());
    let touched = Rc::new(Cell::new(false));
    let show = Rc::new(glib::clone!(#[weak] preview, #[strong] picked, #[strong] touched, move || {
        #[allow(deprecated)] // The replacement needs a newer GTK than our floor.
        let accent = preview.style_context().lookup_color("accent_bg_color").unwrap_or(gdk::RGBA::WHITE);
        let look = Look {
            colour: picked.colour.get().map(|i| COLOURS[i].2),
            symbol: picked.symbol.get().map(|i| SYMBOLS[i].0),
            picture: picked.picture.borrow().as_ref().map(|p| p.1.clone()).or_else(|| own.clone().filter(|_| !touched.get())),
            named: named.clone().filter(|_| !touched.get()),
        };
        preview.set_paintable(Some(&draw(&look, &first, 112 * preview.scale_factor(), &accent, adw::StyleManager::default().is_dark())));
    }));
    preview.connect_map(glib::clone!(#[strong] show, move |_| show()));

    let heading = |text: &str| gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading", "soft"]).margin_top(18).margin_bottom(8).build();
    let colours = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(11).min_children_per_line(6).column_spacing(2).row_spacing(6).homogeneous(true).build();
    let symbols = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(8).min_children_per_line(4).column_spacing(2).row_spacing(4).homogeneous(true).build();
    let toggles = |holder: &gtk::FlowBox, buttons: Vec<gtk::ToggleButton>, start: Option<usize>, set: fn(&Picked, Option<usize>)| {
        for (at, button) in buttons.iter().enumerate() {
            // The first one is "none".
            let index = at.checked_sub(1);
            button.set_group(buttons.first().filter(|_| at > 0));
            button.set_active(index == start);
            button.connect_toggled(glib::clone!(#[strong] show, #[strong] picked, #[strong] touched, move |b| if b.is_active() {
                set(&picked, index);
                picked.picture.take();
                touched.set(true);
                show();
            }));
            holder.append(&gtk::FlowBoxChild::builder().child(button).focusable(false).build());
        }
    };
    let swatch = |label: &str, class: String| {
        let dot = gtk::ToggleButton::builder().tooltip_text(label).halign(gtk::Align::Center).css_classes(["swatch", class.as_str()]).build();
        dot.update_property(&[gtk::accessible::Property::Label(label)]);
        dot
    };
    let dots = std::iter::once(swatch(t!("The usual colour"), "swatch-usual".into())).chain(COLOURS.iter().map(|c| swatch(tr(c.1), format!("swatch-{}", c.0)))).collect();
    toggles(&colours, dots, picked.colour.get(), |p, i| p.colour.set(i));
    let mark = |label: &str, icon: &str| {
        let button = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(label).css_classes(["flat", "look-symbol"]).build();
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        button
    };
    let marks = std::iter::once(mark(t!("No symbol"), "action-unavailable-symbolic"))
        // Adwaita draws the desktop as one more folder.
        .chain(SYMBOLS.iter().map(|s| mark(tr(s.2), &if s.0 == Place::Desktop { "video-display-symbolic".into() } else { format!("{}-symbolic", s.1) })))
        .collect();
    toggles(&symbols, marks, picked.symbol.get(), |p, i| p.symbol.set(i));

    let own = gtk::Button::builder().label(t!("Use a picture…")).css_classes(["pill-small"]).halign(gtk::Align::Center).margin_top(18).build();
    let apply = gtk::Button::builder().label(t!("Apply")).css_classes(["suggested-action"]).build();
    let cancel = gtk::Button::builder().label(t!("Cancel")).build();
    let head = adw::HeaderBar::builder().css_classes(["dialog-head"]).show_end_title_buttons(false).show_start_title_buttons(false).build();
    let title = match &folders[..] {
        [one] => obsidra_core::Location::Path(one.clone()).title(),
        many => tn!("{n} folder", "{n} folders", n = many.len()),
    };
    head.set_title_widget(Some(&adw::WindowTitle::new(t!("Folder icon and colour"), &title)));
    head.pack_start(&cancel);
    head.pack_end(&apply);
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(22).margin_end(22).margin_top(6).margin_bottom(24).build();
    for part in [preview.upcast_ref::<gtk::Widget>(), heading(t!("Colour")).upcast_ref(), colours.upcast_ref(), heading(t!("Symbol")).upcast_ref(), symbols.upcast_ref(), own.upcast_ref()] {
        body.append(part);
    }
    let page = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()).build();
    page.add_top_bar(&head);
    let dialog = adw::Dialog::builder().title(t!("Folder icon and colour")).content_width(460).child(&page).default_widget(&apply).build();
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));
    own.connect_clicked(glib::clone!(#[weak] window, #[strong] show, #[strong] picked, move |_| {
        glib::spawn_future_local(glib::clone!(#[weak] window, #[strong] show, #[strong] picked, async move {
            let filter = chooser::Filter { name: t!("Pictures").into(), rules: vec![(1, "image/*".into())] };
            let wanted = chooser::Ask { title: t!("Picture for this folder").into(), filter: Some(filter), app: "obsidra:picture".into(), ..Default::default() };
            let Some(path) = chooser::ask(&window, wanted).await.and_then(|a| a.path()) else { return };
            let at = path.clone();
            match gio::spawn_blocking(move || picture(&at)).await.ok().flatten().filter(|_| path.to_str().is_some()) {
                Some(texture) => {
                    picked.picture.replace(Some((path, texture)));
                    show();
                }
                None => window.toast(t!("This file can't be used as a picture")),
            }
        }));
    }));
    apply.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        dialog.close();
        let colour = picked.colour.get().map(|i| COLOURS[i].0);
        let icon = match (&*picked.picture.borrow(), picked.symbol.get(), colour) {
            (Some((path, _)), ..) => path.to_str().map(str::to_owned),
            // An icon we have no button for stays unless something else was chosen.
            _ if !touched.get() => return,
            (_, Some(symbol), _) => Some(SYMBOLS[symbol].1.to_owned()),
            (_, None, Some(colour)) => Some(format!("folder-{colour}")),
            _ => None,
        };
        let colour = colour.filter(|_| picked.symbol.get().is_some() && picked.picture.borrow().is_none());
        set(&window, folders.clone(), icon, colour);
    }));
    dialog.present(Some(window));
}

/// Gives the folders this icon and colour; two times None is the usual look again.
pub fn set(window: &Window, folders: Vec<PathBuf>, icon: Option<String>, colour: Option<&'static str>) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let all = folders.clone();
        let done = gio::spawn_blocking(move || all.iter().try_for_each(|f| save(f, icon.as_deref(), colour))).await;
        KNOWN.with_borrow_mut(|known| folders.iter().filter_map(|f| known.remove(f)).for_each(|k| redraw(&k.seen)));
        if let Ok(Err(e)) = done {
            window.toast(&t!("The icon was not saved. {why}", why = obsidra_core::ops::explain(&e)));
        }
    });
}

pub fn swatch_css() -> String {
    COLOURS.iter().map(|(name, _, [r, g, b])| format!(".swatch-{name} {{ background-color: rgb({r},{g},{b}); }}\n")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_dolphin_writes_and_keeps_the_rest() {
        let t = std::env::temp_dir().join(format!("obsidra-look-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let file = t.join(FILE);
        assert_eq!(meaning("folder-red").colour, colour("red"));
        assert_eq!(meaning("folder-violet").symbol, None);
        assert_eq!(meaning("steam").named.as_deref(), Some("steam"));
        assert_eq!(meaning("folder"), Look::default());

        std::fs::write(&file, "[Desktop Entry]\nIcon=folder-red\nName[de]=Bilder\n\n[Dolphin]\nViewMode=1\n").unwrap();
        assert_eq!(read(&t).unwrap().colour, colour("red"));
        store(&t, Some("folder-music"), Some("blue")).unwrap();
        let look = read(&t).unwrap();
        assert_eq!((look.symbol, look.colour), (Some(Place::Music), colour("blue")));
        store(&t, None, None).unwrap();
        let left = std::fs::read_to_string(&file).unwrap();
        assert!(left.contains("ViewMode=1") && left.contains("Name[de]=Bilder") && !left.contains("Icon"), "{left}");

        std::fs::write(&file, "[Desktop Entry]\nIcon=folder-red\n").unwrap();
        store(&t, None, None).unwrap();
        assert!(!file.exists());
        // Not ours to replace.
        std::fs::write(&file, "no key file at all").unwrap();
        assert!(store(&t, Some("folder-red"), None).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "no key file at all");
        std::fs::remove_dir_all(&t).unwrap();
    }
}

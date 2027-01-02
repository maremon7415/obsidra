//! Preferences, the shortcuts overview and the about page. Every change applies at once.

use obsidra_core::{lang::tr, mark, t};
use crate::actions::{self, Action};
use crate::bundle;
use crate::chooser::{self, Ask, What};
use crate::lang;
use crate::places;
use crate::settings::{self, Settings, Theme, ViewMode};
use crate::portal::config;
use crate::sidebar;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::{Location, sort::SortBy};

fn group(title: &str, rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    rows.iter().for_each(|r| group.add(*r));
    group
}

fn switch(title: &str, subtitle: &str, get: fn(&Settings) -> bool, set: fn(&mut Settings, bool)) -> gtk::Widget {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(get(&settings::get())).build();
    row.connect_active_notify(move |r| settings::update(|s| set(s, r.is_active())));
    row.upcast()
}

/// Shown only while hidden files are shown; its own choice is kept while it is hidden.
fn hidden_first_row() -> gtk::Widget {
    let row = switch(t!("Hidden files on top"), t!("Grouped first, instead of mixed in by name"), |s| s.sort.hidden_first, |s, v| s.sort.hidden_first = v);
    let show = glib::clone!(#[weak] row, #[upgrade_or] false, move |s: &Settings| {
        row.set_visible(s.show_hidden);
        row.root().is_some()
    });
    show(&settings::get());
    settings::on_change(show);
    row
}

fn choice<T: Copy + PartialEq + 'static>(title: &str, options: &[(T, &'static str)], get: fn(&Settings) -> T, set: fn(&mut Settings, T)) -> gtk::Widget {
    let names: Vec<&str> = options.iter().map(|o| tr(o.1)).collect();
    let values: Vec<T> = options.iter().map(|o| o.0).collect();
    let now = get(&settings::get());
    let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&names)).selected(options.iter().position(|o| o.0 == now).unwrap_or(0) as u32).build();
    row.connect_selected_notify(move |r| settings::update(|s| set(s, values[r.selected() as usize])));
    row.upcast()
}

fn language(window: &Window) -> adw::PreferencesGroup {
    let choices = lang::choices();
    let codes: Vec<&str> = [""].into_iter().chain(choices.iter().map(|l| l.code)).collect();
    let names: Vec<&str> = [t!("Same as the system")].into_iter().chain(choices.iter().map(|l| l.name)).collect();
    let now = settings::get().language.clone();
    let row = adw::ComboRow::builder().title(t!("Language")).subtitle(t!("Changes the next time Obsidra starts")).model(&gtk::StringList::new(&names)).selected(codes.iter().position(|c| *c == now).unwrap_or(0) as u32).build();
    let again = gtk::Button::builder().label(t!("Restart now")).tooltip_text(t!("Your tabs come back")).valign(gtk::Align::Center).visible(lang::changed()).css_classes(["suggested-action", "pill-small"]).build();
    again.connect_clicked(glib::clone!(#[weak] window, move |_| window.restart()));
    row.add_suffix(&again);
    row.connect_selected_notify(move |r| {
        settings::update(|s| s.language = codes[r.selected() as usize].into());
        again.set_visible(lang::changed());
    });
    let group = adw::PreferencesGroup::new();
    group.add(&row);
    group
}

pub fn present(window: &Window) {
    present_at(window, "general");
}

pub fn present_at(window: &Window, page: &str) {
    let dialog = adw::PreferencesDialog::builder().title(t!("Preferences")).search_enabled(true).content_width(720).content_height(680).build();
    let make = |name: &str, title: &str, icon: &str| adw::PreferencesPage::builder().name(name).title(title).icon_name(icon).build();

    let looks = make("appearance", t!("Appearance"), "preferences-desktop-appearance-symbolic");
    looks.add(&group(t!("Colours"), &[
        &choice(t!("Theme"), &[(Theme::System, t!("Follow the desktop")), (Theme::Light, t!("Light")), (Theme::Dark, t!("Dark"))], |s| s.theme, |s, v| s.theme = v),
        accents(window).upcast_ref(),
    ]));
    looks.add(&language(window));
    let size = adw::ActionRow::builder().title(t!("Icon size")).subtitle(t!("In the grid and photos views")).build();
    let scale = gtk::Scale::builder().adjustment(&gtk::Adjustment::new(settings::get().icon_size as f64, 48.0, 256.0, 16.0, 32.0, 0.0)).width_request(180).valign(gtk::Align::Center).build();
    scale.update_property(&[gtk::accessible::Property::Label(t!("Icon size"))]);
    scale.connect_value_changed(glib::clone!(#[weak] window, move |s| crate::pane::size_icons(&window, s.value() as i32)));
    size.add_suffix(&scale);
    looks.add(&group(t!("Listing"), &[
        &choice(t!("View"), &[(ViewMode::Details, t!("Details")), (ViewMode::Grid, t!("Grid")), (ViewMode::Compact, t!("Compact")), (ViewMode::Columns, t!("Columns")), (ViewMode::Photos, t!("Photos"))], |s| s.view, |s, v| s.view = v),
        &choice(t!("Sort by"), &[(SortBy::Name, t!("Name")), (SortBy::Modified, t!("Date modified")), (SortBy::Size, t!("Size")), (SortBy::Type, t!("Type"))], |s| s.sort.by, |s, v| s.sort.by = v),
        &switch(t!("Reverse the order"), t!("Largest, newest or Z first"), |s| s.sort.descending, |s, v| s.sort.descending = v),
        &switch(t!("Folders before files"), "", |s| s.sort.folders_first, |s, v| s.sort.folders_first = v),
        &choice(t!("Group by"), &crate::pane::GROUPS, |s| s.group, |s, v| s.group = v),
        &switch(t!("Folder sizes"), t!("Measures every folder you open in the details view"), |s| s.folder_sizes, |s, v| s.folder_sizes = v),
        size.upcast_ref(),
        &switch(t!("Picture and video thumbnails"), t!("Turn off on a slow drive or network"), |s| s.thumbnails, |s, v| s.thumbnails = v),
        &switch(t!("Decode films without the graphics card"), t!("Try this if a film has sound but stays black. Films need more of the processor then."), |s| s.films_without_card, |s, v| s.films_without_card = v),
        &switch(t!("Show what is inside on folders"), t!("Up to four pictures on the folder icon"), |s| s.folder_previews, |s, v| s.folder_previews = v),
    ]));

    let hidden_first = hidden_first_row();
    let behaviour = make("general", t!("General"), "preferences-system-symbolic");
    behaviour.add(&group(t!("Files"), &[
        &switch(t!("Open with one click"), "", |s| s.single_click, |s, v| s.single_click = v),
        &switch(t!("Check boxes for selecting"), t!("Shown when you point at a file; handy with one click and on a touch screen"), |s| s.check_boxes, |s, v| s.check_boxes = v),
        &switch(t!("Show hidden files"), t!("Names that start with a dot"), |s| s.show_hidden, |s, v| s.show_hidden = v),
        &hidden_first,
        &switch(t!("Ask before moving to trash"), t!("Undo brings files back either way"), |s| s.confirm_trash, |s, v| s.confirm_trash = v),
    ]));
    behaviour.add(&group(t!("Open in Obsidra"), &[
        &switch(t!("Documents"), t!("PDF, Word, sheets, books, letters, databases, 3D models and more"), |s| s.open_here.documents, |s, v| s.open_here.documents = v),
        &switch(t!("Text and code"), t!("With an editor"), |s| s.open_here.text, |s, v| s.open_here.text = v),
        &switch(t!("Pictures"), "", |s| s.open_here.pictures, |s, v| s.open_here.pictures = v),
        &switch(t!("Sound and video"), "", |s| s.open_here.media, |s, v| s.open_here.media = v),
    ]));
    behaviour.add(&group(t!("Copying"), &[
        &switch(t!("One big copy at a time"), t!("On the same drive this is faster than several at once"), |s| s.queue_transfers, |s, v| s.queue_transfers = v),
        &switch(t!("Check copies"), t!("Reads every copy back and compares it with the original. Takes about twice as long."), |s| s.verify_copies, |s, v| s.verify_copies = v),
        &choice(t!("Speed limit"), &crate::transfers::SPEEDS, |s| s.speed_limit, |s, v| s.speed_limit = v),
    ]));
    behaviour.add(&group(t!("Starting up"), &[
        &switch(t!("Bring back open tabs"), "", |s| s.restore_session, |s, v| s.restore_session = v),
        &switch(t!("Stay ready after closing"), t!("The next window opens at once. Ends by itself after ten minutes."), |s| s.stay_ready, |s, v| s.stay_ready = v),
        default_app().upcast_ref(),
        for_other_apps().upcast_ref(),
    ]));
    if let Some(image) = bundle::image() {
        behaviour.add(&group("AppImage", &[in_menu(image).upcast_ref()]));
    }
    let name = adw::EntryRow::builder().title(t!("Name others see")).text(crate::tools::own_name()).show_apply_button(true).build();
    name.connect_apply(|n| settings::update(|s| s.share_name = n.text().trim().into()));
    behaviour.add(&group(t!("Receiving files"), &[
        &switch(t!("Receive from nearby devices"), t!("From LocalSend on the same network. You are asked before anything is saved."), |s| s.receive, |s, v| s.receive = v),
        name.upcast_ref(),
    ]));

    let panels = make("panels", t!("Panels"), "sidebar-show-symbolic");
    panels.add(&sections());
    panels.add(&hidden_places());
    panels.add(&pins());
    panels.add(&group(t!("At the side"), &[
        &switch(t!("Shelf"), t!("Collects files from several folders, below the sidebar"), |s| s.show_shelf, |s, v| s.show_shelf = v),
        &switch(t!("Preview pane"), t!("Shows the selected file on the right"), |s| s.show_preview, |s, v| s.show_preview = v),
    ]));
    panels.add(&group(t!("Terminal"), &[
        &switch(t!("The terminal follows the folder"), t!("Going to another folder runs cd, while nothing else runs in the terminal"), |s| s.terminal_follows_pane, |s, v| s.terminal_follows_pane = v),
        &switch(t!("The folder follows the terminal"), t!("A cd in the terminal goes to that folder in the window too"), |s| s.pane_follows_terminal, |s, v| s.pane_follows_terminal = v),
        terminal_font().upcast_ref(),
    ]));

    let search = crate::index::page::page();
    let keys = make("shortcuts", t!("Shortcuts"), "preferences-desktop-keyboard-shortcuts-symbolic");
    for (title, commands) in groups() {
        let group = adw::PreferencesGroup::builder().title(tr(title)).build();
        for action in commands {
            group.add(&key_row(&dialog, action));
        }
        keys.add(&group);
    }
    [&behaviour, &looks, &panels, &search, &crate::commands::page::page(&dialog), &keys].into_iter().for_each(|p| dialog.add(p));
    dialog.set_visible_page_name(page);
    dialog.present(Some(window));
}

/// What the sidebar is made of.
fn sections() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("Sidebar")).build();
    for title in sidebar::SECTIONS {
        let (name, about) = match title {
            "Pinned" => (t!("Pinned folders"), ""),
            "Searches" => (t!("Saved searches"), t!("Shown once there is one")),
            "Folders" => (t!("Folder tree"), t!("All folders as branches that open")),
            other => (tr(other), ""),
        };
        let row = adw::SwitchRow::builder().title(name).subtitle(about).active(sidebar::section_shown(&settings::get(), title)).build();
        row.connect_active_notify(move |r| settings::update(|s| if r.is_active() { sidebar::show_section(s, title) } else { sidebar::hide_section(s, title) }));
        group.add(&row);
    }
    group
}

/// Places hidden from the sidebar's own menu, to bring them back.
fn hidden_places() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("Hidden from the sidebar")).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    group.add(&list);
    let fill = glib::clone!(#[weak] list, #[weak] group, #[upgrade_or] false, move |s: &Settings| {
        ui::clear(&list);
        for (key, name) in &s.hidden_places {
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(name)).build();
            let back = gtk::Button::builder().label(t!("Show again")).css_classes(["pill-small"]).valign(gtk::Align::Center).build();
            back.update_property(&[gtk::accessible::Property::Label(&t!("Show {name} again", name))]);
            let key = key.clone();
            back.connect_clicked(move |_| {
                let key = key.clone();
                glib::idle_add_local_once(move || settings::update(|s| _ = s.hidden_places.remove(&key)));
            });
            row.add_suffix(&back);
            list.append(&row);
        }
        group.set_visible(!s.hidden_places.is_empty());
        list.root().is_some()
    });
    fill(&settings::get());
    settings::on_change(fill);
    group
}

fn terminal_font() -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(t!("Font")).build();
    let even = gtk::CustomFilter::new(|o| match o.downcast_ref::<pango::FontFace>() {
        Some(face) => face.family().is_monospace(),
        None => o.downcast_ref::<pango::FontFamily>().is_some_and(|f| f.is_monospace()),
    });
    let button = gtk::FontDialogButton::builder().css_classes(["font-choice"]).dialog(&gtk::FontDialog::builder().title(t!("Font of the terminal")).filter(&even).build()).valign(gtk::Align::Center).build();
    let reset = ui::icon_button("edit-undo-symbolic", t!("Back to the desktop's font"));
    row.add_suffix(&button);
    row.add_suffix(&reset);
    let show = glib::clone!(#[weak] row, #[weak] button, #[weak] reset, move || {
        let font = settings::get().terminal_font.clone();
        row.set_subtitle(if font.is_some() { "" } else { t!("The desktop's own for text of even width") });
        reset.set_visible(font.is_some());
        button.set_font_desc(&pango::FontDescription::from_string(font.as_deref().unwrap_or("Monospace 11")));
    });
    show();
    button.connect_font_desc_notify(glib::clone!(#[weak] row, #[weak] reset, move |b| if let Some(font) = b.font_desc() {
        let font = font.to_str().to_string();
        if settings::get().terminal_font.as_deref().unwrap_or("Monospace 11") != font {
            settings::update(|s| s.terminal_font = Some(font));
            row.set_subtitle("");
            reset.set_visible(true);
        }
    }));
    reset.connect_clicked(move |_| {
        settings::update(|s| s.terminal_font = None);
        show();
    });
    row
}

fn accents(window: &Window) -> adw::PreferencesRow {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["accents"]).build();
    let name = gtk::Label::builder().xalign(0.0).css_classes(["soft", "caption"]).build();
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    head.append(&gtk::Label::builder().label(t!("Accent")).xalign(0.0).hexpand(true).build());
    head.append(&name);
    column.append(&head);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let now = settings::get().accent.clone();
    let mut first: Option<gtk::ToggleButton> = None;
    // What each dot stands for, so that a cancelled colour choice can bring the old one back.
    let mut dots: Vec<(Option<settings::Accent>, gtk::ToggleButton)> = vec![];
    let choices = std::iter::once((None, t!("Desktop's own"))).chain(crate::ACCENTS.iter().enumerate().map(|(i, (n, _))| (Some(i), tr(n))));
    for (index, label) in choices {
        let dot = gtk::ToggleButton::builder().tooltip_text(label).css_classes(["swatch", &format!("swatch-{}", index.map_or("desktop".into(), |i| i.to_string()))]).build();
        dot.update_property(&[gtk::accessible::Property::Label(label)]);
        dot.set_group(first.as_ref());
        first.get_or_insert(dot.clone());
        dot.connect_toggled(glib::clone!(#[weak] name, move |d| if d.is_active() {
            name.set_label(label);
            settings::update(|s| s.accent = index.map(settings::Accent::Swatch));
        }));
        dot.set_active(index.map(settings::Accent::Swatch) == now);
        dots.push((index.map(settings::Accent::Swatch), dot.clone()));
        line.append(&dot);
    }
    // A colour of one's own, picked in the same chooser the rest of the app uses.
    let own = gtk::ToggleButton::builder().tooltip_text(t!("Own colour")).css_classes(["swatch", "swatch-own"]).build();
    own.update_property(&[gtk::accessible::Property::Label(t!("Own colour"))]);
    own.set_group(first.as_ref());
    first.get_or_insert(own.clone());
    own.set_active(matches!(&now, Some(settings::Accent::Own(_))));
    if matches!(&now, Some(settings::Accent::Own(_))) {
        name.set_label(t!("Own colour"));
    }
    let fill = own_swatch_provider();
    if let Some(settings::Accent::Own(hex)) = &now {
        fill.load_from_string(&own_swatch(hex));
    }
    let dots = std::rc::Rc::new(dots);
    let window = window.clone();
    own.connect_clicked(glib::clone!(#[weak] name, move |d| {
        // The colour the chooser starts from: the one kept, else the accent in use.
        let current = match settings::get().accent.as_ref() {
            Some(settings::Accent::Own(hex)) => obsidra_core::colour::hex(hex),
            Some(settings::Accent::Swatch(i)) => crate::ACCENTS.get(*i).and_then(|(_, c)| obsidra_core::colour::hex(c[0])),
            None => None,
        };
        let current = current.map_or_else(|| gdk::RGBA::new(0.4, 0.55, 0.5, 1.0), |[r, g, b]| {
            gdk::RGBA::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0)
        });
        let button = d.clone();
        gtk::ColorDialog::new().choose_rgba(Some(&window), Some(&current), None::<&gio::Cancellable>, glib::clone!(#[weak] name, #[strong] dots, #[strong] fill, move |picked| {
            match picked {
                Ok(rgba) => {
                    let hex = format!("#{:02X}{:02X}{:02X}", (f64::from(rgba.red()) * 255.0).round() as u8, (f64::from(rgba.green()) * 255.0).round() as u8, (f64::from(rgba.blue()) * 255.0).round() as u8);
                    settings::update(|s| s.accent = Some(settings::Accent::Own(hex.clone())));
                    fill.load_from_string(&own_swatch(&hex));
                    name.set_label(t!("Own colour"));
                }
                Err(_) => {
                    // Nothing was picked: the old choice comes back.
                    button.set_active(false);
                    let accent = settings::get().accent.clone();
                    match dots.iter().find(|(a, _)| *a == accent) {
                        Some((_, back)) => back.set_active(true),
                        None => button.set_active(true),
                    }
                }
            }
        }));
    }));
    line.append(&own);
    column.append(&line);
    adw::PreferencesRow::builder().title(t!("Accent")).child(&column).activatable(false).build()
}

thread_local! {
    /// Paints the swatch of a colour of one's own; one provider serves every Preferences.
    static OWN_SWATCH: (std::cell::OnceCell<gtk::CssProvider>, std::cell::Cell<bool>) = const { (std::cell::OnceCell::new(), std::cell::Cell::new(false)) };
}

fn own_swatch_provider() -> gtk::CssProvider {
    OWN_SWATCH.with(|(provider, added)| {
        let fill = provider.get_or_init(gtk::CssProvider::new).clone();
        if !added.replace(true)
            && let Some(display) = gdk::Display::default()
        {
            gtk::style_context_add_provider_for_display(&display, &fill, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        fill
    })
}

/// The swatch of a colour of one's own.
fn own_swatch(hex: &str) -> String {
    format!(".swatch.swatch-own {{ background: {hex}; }}\n")
}

/// The rules for the swatches come from the one table of accents.
pub fn swatch_css() -> String {
    crate::ACCENTS.iter().enumerate().map(|(i, (_, c))| format!(".swatch-{i} {{ background: {}; }}\n", c[0])).collect()
}

fn default_app() -> adw::ActionRow {
    const FOLDER: &str = "inode/directory";
    let id = format!("{}.desktop", crate::APP_ID);
    let row = adw::ActionRow::builder().title(t!("Default file manager")).build();
    let button = gtk::Button::builder().label(t!("Make default")).css_classes(["pill-small"]).valign(gtk::Align::Center).build();
    row.add_suffix(&button);
    let show = glib::clone!(#[weak] row, #[weak] button, #[strong] id, move || {
        let now = gio::AppInfo::default_for_type(FOLDER, false);
        let ours = now.as_ref().and_then(|a| a.id()).is_some_and(|i| i == id);
        row.set_subtitle(&if ours { t!("Folders open in Obsidra").into() } else { now.map_or(t!("None is set").into(), |a| t!("Folders open in {name}", name = a.display_name())) });
        button.set_visible(!ours);
    });
    show();
    button.connect_clicked(move |button| {
        let done = match gio::AppInfo::all().into_iter().find(|a| a.id().is_some_and(|i| i == id)) {
            Some(app) => app.set_as_default_for_type(FOLDER).map_err(|e| e.message().to_string()),
            None if bundle::DIR.is_some() => Err(t!("First switch on “Show in the applications menu” below.").into()),
            None => Err(t!("Install Obsidra first: its launcher file is not in your applications folder.").into()),
        };
        match done {
            Ok(()) => show(),
            Err(why) => if let Some(row) = button.ancestor(adw::ActionRow::static_type()).and_downcast::<adw::ActionRow>() { row.set_subtitle(&why) },
        }
    });
    row
}

/// An AppImage has nobody who installs it.
fn in_menu(image: std::path::PathBuf) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(t!("Show in the applications menu")).sensitive(false).build();
    row.set_subtitle(t!("Also lets you make Obsidra the default file manager. Leave the AppImage where it is, or switch this off and on after moving it."));
    let quiet = std::rc::Rc::new(std::cell::Cell::new(true));
    glib::spawn_future_local(glib::clone!(#[weak] row, #[strong] quiet, async move {
        row.set_active(gio::spawn_blocking(move || bundle::in_menu(&image)).await.unwrap_or_default());
        row.set_sensitive(true);
        quiet.set(false);
    }));
    row.connect_active_notify(move |row| {
        if quiet.get() {
            return;
        }
        let on = row.is_active();
        row.set_sensitive(false);
        glib::spawn_future_local(glib::clone!(#[weak] row, #[strong] quiet, async move {
            if let Err(e) = gio::spawn_blocking(move || bundle::set_in_menu(on)).await.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("try again")))) {
                row.set_subtitle(&t!("This could not be changed: {e}", e = format_args!("{e:#}")));
                quiet.set(true);
                row.set_active(!on);
                quiet.set(false);
            }
            row.set_sensitive(true);
        }));
    });
    row
}

/// The desktop's own file says which program answers, so the switch shows what is in there.
fn for_other_apps() -> adw::SwitchRow {
    const ABOUT: &str = mark!("Opening and saving files in browsers and other apps that ask the desktop for its file window");
    let row = adw::SwitchRow::builder().title(t!("Use this window in other apps too")).subtitle(tr(ABOUT)).sensitive(false).build();
    let quiet = std::rc::Rc::new(std::cell::Cell::new(true));
    glib::spawn_future_local(glib::clone!(#[weak] row, #[strong] quiet, async move {
        let (on, installed) = gio::spawn_blocking(|| (config::is_on(), config::installed())).await.unwrap_or_default();
        row.set_active(on);
        // What is on can always be switched off.
        row.set_sensitive(on || installed);
        if !installed {
            row.set_subtitle(if bundle::DIR.is_some() { t!("First switch on “Show in the applications menu” below, then open the preferences again.") } else { t!("This needs the files of an installed Obsidra. It does not work from a build folder.") });
        }
        quiet.set(false);
    }));
    row.connect_active_notify(move |row| {
        if quiet.get() {
            return;
        }
        let on = row.is_active();
        row.set_sensitive(false);
        glib::spawn_future_local(glib::clone!(#[weak] row, #[strong] quiet, async move {
            let done = gio::spawn_blocking(move || if on { config::switch_on() } else { config::switch_off() }).await;
            let why = match done {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(t!("This could not be changed: {e}", e = format_args!("{e:#}"))),
                Err(_) => Some(t!("This could not be changed. Try again.").into()),
            };
            if why.is_some() {
                quiet.set(true);
                row.set_active(!on);
                quiet.set(false);
            }
            row.set_subtitle(&why.unwrap_or_else(|| {
                let now = if on { t!("Obsidra’s window opens in other apps after you log out and in again. Apps that keep running need a restart.") } else { t!("Other apps get the desktop’s own window back after you log out and in again. Apps that keep running need a restart.") };
                now.into()
            }));
            row.set_sensitive(true);
        }));
    });
    row
}

fn pins() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("Pinned folders")).build();
    let add = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text(t!("Pin a folder")).css_classes(["flat"]).build();
    add.update_property(&[gtk::accessible::Property::Label(t!("Pin a folder"))]);
    add.connect_clicked(|button| {
        let Some(window) = button.root().and_downcast::<gtk::Window>() else { return };
        glib::spawn_future_local(async move {
            let question = Ask { what: What::Folders, title: t!("Pin folders").into(), accept: t!("_Pin").into(), app: "obsidra:pin".into(), ..Default::default() };
            let picked = chooser::ask(&window, question).await.unwrap_or_default().paths;
            settings::update(|s| for path in picked.into_iter().filter(|p| p.to_str().is_some()) {
                if !s.bookmarks.contains(&path) {
                    s.bookmarks.push(path);
                }
            });
        });
    });
    group.set_header_suffix(Some(&add));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    group.add(&list);
    let fill = glib::clone!(#[weak] list, #[upgrade_or] false, move |s: &Settings| {
        ui::clear(&list);
        for path in &s.bookmarks {
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(&places::label(path))).subtitle(glib::markup_escape_text(&places::short(path))).build();
            row.add_prefix(&gtk::Image::from_icon_name(places::icon(&Location::Path(path.clone()))));
            let remove = ui::icon_button("list-remove-symbolic", &t!("Unpin {path}", path = places::label(path)));
            let gone = path.clone();
            remove.connect_clicked(move |_| settings::update(|s| s.bookmarks.retain(|b| *b != gone)));
            row.add_suffix(&remove);
            list.append(&row);
        }
        list.set_visible(!s.bookmarks.is_empty());
        list.root().is_some()
    });
    fill(&settings::get());
    settings::on_change(fill);
    group
}

// ---- keys

/// Commands under their headings, in the order they are defined.
fn groups() -> Vec<(&'static str, Vec<&'static Action>)> {
    let mut all: Vec<(&str, Vec<&Action>)> = vec![];
    for action in actions::all() {
        match all.iter_mut().find(|(name, _)| *name == action.group) {
            Some((_, list)) => list.push(action),
            None => all.push((action.group, vec![action])),
        }
    }
    all
}

/// The other command that already answers to `key`: its name, "own:3" for the user's own, and what people call it.
fn taken(key: &str, by_other_than: &str) -> Option<(String, String)> {
    let wanted = gtk::accelerator_parse(key)?;
    let built_in = actions::all().find(|a| a.name != by_other_than && a.keys_now().iter().any(|k| gtk::accelerator_parse(k) == Some(wanted))).map(|a| (a.name.to_owned(), a.title().to_owned()));
    built_in.or_else(|| {
        let own = settings::get().commands.clone().into_iter().enumerate().map(|(i, o)| (format!("own:{i}"), o));
        own.into_iter().find(|(name, o)| name != by_other_than && gtk::accelerator_parse(&o.key) == Some(wanted)).map(|(name, o)| (name, o.name))
    })
}

/// Takes `key` away from the command that has it now.
pub fn free(key: &str, for_whom: &str) {
    let Some((holder, _)) = taken(key, for_whom) else { return };
    if let Some(i) = holder.strip_prefix("own:").and_then(|i| i.parse::<usize>().ok()) {
        return settings::update(|s| s.commands[i].key.clear());
    }
    let wanted = gtk::accelerator_parse(key);
    if let Some(action) = actions::all().find(|a| a.name == holder) {
        set_keys(action.name, action.keys_now().into_iter().filter(|k| gtk::accelerator_parse(k) != wanted).collect());
    }
}

fn set_keys(name: &str, keys: Vec<String>) {
    let built_in = actions::all().find(|a| a.name == name).map(|a| a.keys.to_vec()).unwrap_or_default();
    settings::update(|s| if keys == built_in { s.keys.remove(name); } else { s.keys.insert(name.into(), keys); });
}

fn key_row(dialog: &adw::PreferencesDialog, action: &'static Action) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(action.title()).activatable(true).build();
    let keys = adw::Bin::builder().valign(gtk::Align::Center).build();
    let reset = ui::icon_button("edit-undo-symbolic", t!("Back to the built-in keys"));
    row.add_suffix(&keys);
    row.add_suffix(&reset);
    let show = glib::clone!(#[weak] keys, #[weak] reset, #[upgrade_or] false, move |s: &Settings| {
        match action.key_label() {
            Some(label) => keys.set_child(Some(&ui::keycaps(&label))),
            None => keys.set_child(Some(&gtk::Label::builder().label(t!("None")).css_classes(["soft"]).build())),
        }
        reset.set_visible(s.keys.contains_key(action.name));
        keys.root().is_some()
    });
    show(&settings::get());
    settings::on_change(show);
    reset.connect_clicked(|_| settings::update(|s| _ = s.keys.remove(action.name)));
    row.connect_activated(glib::clone!(#[weak] dialog, move |_| ask_key(&dialog, action.title(), action.name.into(), move |new| {
        if let Some(key) = &new {
            free(key, action.name);
        }
        set_keys(action.name, new.into_iter().collect());
    })));
    row
}

/// `set` gets the new keys, or None for no keys. Freeing them for `me` is up to it.
pub fn ask_key(parent: &impl IsA<gtk::Widget>, heading: &str, me: String, set: impl Fn(Option<String>) + 'static) {
    let caps = adw::Bin::builder().height_request(40).halign(gtk::Align::Center).build();
    let dialog = adw::AlertDialog::builder().heading(heading).body(t!("Press the new keys. Backspace removes them.")).extra_child(&caps).close_response("cancel").build();
    dialog.add_responses(&[("cancel", t!("Cancel")), ("set", t!("Set"))]);
    dialog.set_response_appearance("set", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("set", false);
    let picked: std::rc::Rc<std::cell::RefCell<Vec<String>>> = std::rc::Rc::default();
    let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    keys.connect_key_pressed(glib::clone!(#[weak] dialog, #[weak] caps, #[strong] picked, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
        let mods = mods & gtk::accelerator_get_default_mod_mask();
        let bare = mods.is_empty();
        // Escape, Tab and Enter keep working the dialog.
        if bare && [gdk::Key::Escape, gdk::Key::Tab, gdk::Key::Return, gdk::Key::KP_Enter].contains(&key) {
            return glib::Propagation::Proceed;
        }
        if bare && key == gdk::Key::BackSpace {
            picked.take();
            caps.set_child(Some(&gtk::Label::new(Some(t!("No keys")))));
            dialog.set_body(t!("The command stays in the menus."));
            dialog.set_response_enabled("set", true);
            return glib::Propagation::Stop;
        }
        let key = key.to_lower();
        if !gtk::accelerator_valid(key, mods) {
            return glib::Propagation::Stop;
        }
        let name = gtk::accelerator_name(key, mods).to_string();
        caps.set_child(Some(&ui::keycaps(&actions::key_label(key, mods))));
        let letter = (bare || mods == gdk::ModifierType::SHIFT_MASK) && key.to_unicode().is_some_and(|c| c.is_alphanumeric());
        dialog.set_body(&if letter {
            t!("Letters alone jump to a file by its name. Add Ctrl or Alt.").into()
        } else if let Some(other) = taken(&name, &me) {
            t!("“{name}” uses these keys now. Setting them here takes them away from it.", name = other.1)
        } else {
            t!("These keys are free.").into()
        });
        dialog.set_response_enabled("set", !letter);
        picked.replace(vec![name]);
        glib::Propagation::Stop
    }));
    dialog.add_controller(keys);
    dialog.connect_response(Some("set"), move |_, _| {
        set(picked.take().pop());
    });
    dialog.present(Some(parent));
}

/// Every command and its keys, for looking up rather than changing.
pub fn shortcuts(window: &Window) {
    let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).min_children_per_line(1).max_children_per_line(2).column_spacing(40).row_spacing(24).css_classes(["shortcuts"]).build();
    let column = |title: &str, lines: Vec<(String, String)>| {
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).width_request(270).build();
        column.append(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).build());
        for (label, keys) in lines {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            line.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).wrap(true).build());
            line.append(&ui::keycaps(&keys));
            column.append(&line);
        }
        flow.append(&gtk::FlowBoxChild::builder().child(&column).focusable(false).build());
    };
    let tabs = [(t!("Next tab"), "Ctrl+Tab"), (t!("Previous tab"), "Ctrl+Shift+Tab"), (t!("Go to tab 1 to 9"), "Alt+1")];
    for (title, commands) in groups() {
        let mut lines: Vec<(String, String)> = commands.iter().filter_map(|a| Some((a.title().to_owned(), a.key_label()?))).collect();
        if title == "Tabs and windows" {
            lines.extend(tabs.map(|(label, key)| (label.to_owned(), key.to_owned())));
        }
        if lines.is_empty() {
            continue;
        }
        column(tr(title), lines);
    }
    let own: Vec<(String, String)> = settings::get().commands.clone().into_iter().filter_map(|o| gtk::accelerator_parse(&o.key).map(|(k, m)| (o.name, actions::key_label(k, m)))).collect();
    if !own.is_empty() {
        column(t!("My commands"), own);
    }
    let view = adw::ToolbarView::new();
    let head = adw::HeaderBar::new();
    let change = gtk::Button::builder().label(t!("Change…")).css_classes(["flat"]).build();
    head.pack_start(&change);
    view.add_top_bar(&head);
    view.set_content(Some(&gtk::ScrolledWindow::builder().child(&flow).hscrollbar_policy(gtk::PolicyType::Never).build()));
    let dialog = adw::Dialog::builder().title(t!("Keyboard shortcuts")).child(&view).content_width(720).content_height(620).build();
    change.connect_clicked(glib::clone!(#[weak] dialog, #[weak] window, move |_| {
        dialog.close();
        present_at(&window, "shortcuts");
    }));
    dialog.present(Some(window));
}

pub fn about(window: &Window) {
    adw::AboutDialog::builder()
        .application_name("Obsidra")
        .application_icon(crate::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .comments(t!("A fast file manager for Linux"))
        .license_type(gtk::License::MitX11)
        .build()
        .present(Some(window));
}

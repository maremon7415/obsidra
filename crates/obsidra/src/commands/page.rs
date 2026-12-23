//! The page of the preferences where people make menu commands of their own.

use obsidra_core::{lang::tr, mark, t};
use super::{Count, Kind, Own, service};
use crate::settings::{self, Settings};
use crate::{places, prefs, ui};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

const KINDS: [(Kind, &str); 8] = [
    (Kind::Anything, mark!("Files and folders")),
    (Kind::Files, mark!("Files")),
    (Kind::Folders, mark!("Folders")),
    (Kind::Pictures, mark!("Pictures")),
    (Kind::Videos, mark!("Videos")),
    (Kind::Audio, mark!("Music and sound")),
    (Kind::Text, mark!("Text files")),
    (Kind::Endings, mark!("Names that end in…")),
];
const COUNTS: [(Count, &str); 3] = [(Count::One, mark!("Exactly one")), (Count::Many, mark!("One or more")), (Count::Folder, mark!("None: it works on the open folder"))];
const ICONS: [&str; 24] = [
    "system-run-symbolic", "utilities-terminal-symbolic", "applications-graphics-symbolic", "applications-multimedia-symbolic", "applications-engineering-symbolic", "applications-utilities-symbolic",
    "image-x-generic-symbolic", "video-x-generic-symbolic", "audio-x-generic-symbolic", "text-x-generic-symbolic", "x-office-document-symbolic", "package-x-generic-symbolic",
    "document-edit-symbolic", "document-print-symbolic", "document-send-symbolic", "mail-send-symbolic", "folder-symbolic", "folder-remote-symbolic",
    "network-server-symbolic", "drive-harddisk-symbolic", "changes-prevent-symbolic", "edit-copy-symbolic", "starred-symbolic", "view-refresh-symbolic",
];

pub fn page(dialog: &adw::PreferencesDialog) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder().name("commands").title(t!("Menu commands")).icon_name("system-run-symbolic").build();
    page.add(&own(dialog));
    page.add(&foreign());
    page
}

fn own(dialog: &adw::PreferencesDialog) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("My commands")).description(t!("They show in the menu when you right-click files they are meant for.")).build();
    let add = gtk::Button::builder().child(&adw::ButtonContent::builder().icon_name("list-add-symbolic").label(t!("Add")).build()).css_classes(["flat"]).valign(gtk::Align::Center).build();
    add.connect_clicked(glib::clone!(#[weak] dialog, move |_| edit(&dialog, None)));
    group.set_header_suffix(Some(&add));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    group.add(&list);
    let seen = RefCell::new(None);
    let fill = glib::clone!(#[weak] list, #[weak] dialog, #[upgrade_or] false, move |s: &Settings| {
        if seen.replace(Some(s.commands.clone())).as_ref() == Some(&s.commands) {
            return list.root().is_some();
        }
        ui::clear(&list);
        let last = s.commands.len().saturating_sub(1);
        for (i, own) in s.commands.iter().enumerate() {
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(&own.name)).subtitle(glib::markup_escape_text(&own.run)).subtitle_lines(1).activatable(true).build();
            row.add_prefix(&gtk::Image::from_icon_name(own.icon()));
            if let Some((key, mods)) = gtk::accelerator_parse(&own.key) {
                let keys = ui::keycaps(&crate::actions::key_label(key, mods));
                keys.set_valign(gtk::Align::Center);
                keys.set_margin_end(6);
                row.add_suffix(&keys);
            }
            let buttons = gtk::Box::builder().valign(gtk::Align::Center).build();
            for (icon, says, to) in [("go-up-symbolic", t!("Move {name} up", name = own.name), i.checked_sub(1)), ("go-down-symbolic", t!("Move {name} down", name = own.name), Some(i + 1).filter(|n| *n <= last))] {
                let button = ui::icon_button(icon, &says);
                button.set_sensitive(to.is_some());
                button.connect_clicked(glib::clone!(#[weak] list, move |_| if let Some(to) = to {
                    // The rows are made anew by the change, this button with them.
                    glib::idle_add_local_once(move || {
                        settings::update(|s| if to.max(i) < s.commands.len() { s.commands.swap(i, to) });
                        list.row_at_index(to as i32).inspect(|r| _ = r.grab_focus());
                    });
                }));
                buttons.append(&button);
            }
            let remove = ui::icon_button("user-trash-symbolic", &t!("Remove {name}", name = own.name));
            remove.connect_clicked(glib::clone!(#[weak] dialog, #[strong] own, move |_| {
                let own = own.clone();
                let toast = adw::Toast::builder().title(t!("“{name}” removed", name = own.name)).use_markup(false).button_label(t!("Undo")).build();
                glib::idle_add_local_once(glib::clone!(#[strong] own, move || settings::update(|s| if s.commands.get(i) == Some(&own) { s.commands.remove(i); })));
                toast.connect_button_clicked(move |_| settings::update(|s| s.commands.insert(i.min(s.commands.len()), own.clone())));
                dialog.add_toast(toast);
            }));
            buttons.append(&remove);
            row.add_suffix(&buttons);
            row.connect_activated(glib::clone!(#[weak] dialog, move |_| edit(&dialog, Some(i))));
            list.append(&row);
        }
        if s.commands.is_empty() {
            let line = adw::ActionRow::builder().title(t!("None yet")).subtitle(t!("For example, to turn a picture into a PDF or open a folder in your editor")).build();
            line.add_prefix(&gtk::Image::from_icon_name("system-run-symbolic"));
            list.append(&line);
        }
        list.root().is_some()
    });
    fill(&settings::get());
    settings::on_change(fill);
    group
}

fn foreign() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("From other programs")).build();
    let on = adw::SwitchRow::builder().title(t!("Show their commands in the menu")).subtitle(t!("The service menus of KDE’s Dolphin and the scripts of Nautilus")).active(settings::get().foreign_commands).build();
    on.connect_active_notify(|r| settings::update(|s| s.foreign_commands = r.is_active()));
    group.add(&on);
    let found = adw::ActionRow::builder().title(t!("Service menus")).build();
    let scripts = adw::ActionRow::builder().title(t!("Scripts")).subtitle(glib::markup_escape_text(&t!("Every executable file in {folder}", folder = places::short(&service::scripts_folder())))).build();
    group.add(&found);
    group.add(&scripts);
    glib::spawn_future_local(glib::clone!(#[weak] group, #[weak] found, async move {
        let Ok((good, bad)) = gio::spawn_blocking(service::menu_files).await else { return };
        found.set_subtitle(&t!("Menu files in use: {count}", count = good.len()));
        if bad.is_empty() {
            return;
        }
        let row = adw::ExpanderRow::builder().title(t!("Left out")).subtitle(t!("These menu files are not marked as executable, so nobody has said they may run programs. To use one, tick “Run” under Permissions in its properties.")).build();
        row.add_prefix(&gtk::Image::from_icon_name("changes-prevent-symbolic"));
        for path in bad {
            row.add_row(&adw::ActionRow::builder().title(glib::markup_escape_text(&path.file_name().unwrap_or_default().to_string_lossy())).subtitle(glib::markup_escape_text(&places::short(&path))).build());
        }
        group.add(&row);
    }));
    group
}

fn combo<T: Copy + PartialEq + 'static>(title: &str, options: &'static [(T, &'static str)], now: T, changed: impl Fn(T) + 'static) -> adw::ComboRow {
    let names: Vec<&str> = options.iter().map(|o| tr(o.1)).collect();
    let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&names)).selected(options.iter().position(|o| o.0 == now).unwrap_or(0) as u32).build();
    row.connect_selected_notify(move |r| changed(options[r.selected() as usize].0));
    row
}

/// Makes a command, or changes the one at `index`.
fn edit(parent: &adw::PreferencesDialog, index: Option<usize>) {
    let before = index.and_then(|i| settings::get().commands.get(i).cloned());
    let draft = Rc::new(RefCell::new(before.clone().unwrap_or_default()));
    let now = draft.borrow().clone();

    let name = adw::EntryRow::builder().title(t!("Name in the menu")).text(&now.name).build();
    let picker = icons(&draft);
    name.add_suffix(&picker);
    let run = adw::EntryRow::builder().title(t!("Command")).text(&now.run).build();
    let problem = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["caption", "error"]).visible(false).margin_top(8).margin_start(12).margin_end(12).build();
    let what = adw::PreferencesGroup::new();
    what.add(&name);
    what.add(&run);
    what.add(&problem);
    what.add(&help());

    let endings = adw::EntryRow::builder().title(t!("Endings, such as png, tar.gz")).text(&now.endings).build();
    let kind = combo(t!("For"), &KINDS, now.kind, glib::clone!(#[strong] draft, #[weak] endings, move |v| {
        draft.borrow_mut().kind = v;
        endings.set_visible(v == Kind::Endings);
    }));
    let count = combo(t!("When this many are selected"), &COUNTS, now.count, glib::clone!(#[strong] draft, #[weak] kind, #[weak] endings, move |v| {
        draft.borrow_mut().count = v;
        kind.set_visible(v != Count::Folder);
        endings.set_visible(v != Count::Folder && draft.borrow().kind == Kind::Endings);
    }));
    kind.set_visible(now.count != Count::Folder);
    endings.set_visible(now.count != Count::Folder && now.kind == Kind::Endings);
    let when = adw::PreferencesGroup::builder().title(t!("When to offer it")).build();
    when.add(&count);
    when.add(&kind);
    when.add(&endings);

    let output = adw::SwitchRow::builder().title(t!("Show what it writes")).subtitle(t!("Opens a window with its output, where it can be stopped")).active(now.output).build();
    let shell = adw::SwitchRow::builder().title(t!("Run in a shell")).subtitle(t!("Allows signs such as | and >, and several commands in a row")).active(now.shell).build();
    let key = adw::ActionRow::builder().title(t!("Shortcut")).activatable(true).build();
    let caps = adw::Bin::builder().valign(gtk::Align::Center).build();
    key.add_suffix(&caps);
    let how = adw::PreferencesGroup::builder().title(t!("How to run it")).build();
    how.add(&output);
    how.add(&shell);
    how.add(&key);
    let show_key = Rc::new(glib::clone!(#[weak] caps, #[strong] draft, move || match gtk::accelerator_parse(&draft.borrow().key) {
        Some((key, mods)) => caps.set_child(Some(&ui::keycaps(&crate::actions::key_label(key, mods)))),
        None => caps.set_child(Some(&gtk::Label::builder().label(t!("None")).css_classes(["soft"]).build())),
    }));
    show_key();

    let page = adw::PreferencesPage::new();
    [&what, &when, &how].into_iter().for_each(|g| page.add(g));
    let cancel = gtk::Button::with_label(t!("Cancel"));
    let save = gtk::Button::builder().label(if index.is_some() { t!("Save") } else { t!("Add") }).css_classes(["suggested-action"]).build();
    let head = adw::HeaderBar::builder().css_classes(["dialog-head"]).show_end_title_buttons(false).show_start_title_buttons(false).build();
    head.pack_start(&cancel);
    head.pack_end(&save);
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&head);
    let dialog = adw::Dialog::builder().title(if index.is_some() { t!("Change the command") } else { t!("New command") }).child(&view).content_width(520).content_height(640).focus_widget(&name).build();

    let check = Rc::new(glib::clone!(#[weak] save, #[weak] problem, #[weak] run, #[strong] draft, move || {
        let draft = draft.borrow();
        let wrong = draft.problem();
        // An empty field needs no telling off.
        let tell = wrong.filter(|_| !draft.run.trim().is_empty());
        problem.set_visible(tell.is_some());
        problem.set_label(tell.unwrap_or_default());
        if tell.is_some() { run.add_css_class("error") } else { run.remove_css_class("error") }
        save.set_sensitive(wrong.is_none() && !draft.name.trim().is_empty());
    }));
    check();
    let typed = |row: &adw::EntryRow, set: fn(&mut Own, String)| {
        row.connect_changed(glib::clone!(#[strong] draft, #[strong] check, move |r| {
            set(&mut draft.borrow_mut(), r.text().into());
            check();
        }));
    };
    typed(&name, |o, t| o.name = t);
    typed(&run, |o, t| o.run = t);
    typed(&endings, |o, t| o.endings = t);
    output.connect_active_notify(glib::clone!(#[strong] draft, move |r| draft.borrow_mut().output = r.is_active()));
    shell.connect_active_notify(glib::clone!(#[strong] draft, #[strong] check, move |r| {
        draft.borrow_mut().shell = r.is_active();
        check();
    }));
    let me = index.map_or("own:new".into(), |i| format!("own:{i}"));
    key.connect_activated(glib::clone!(#[weak] dialog, #[strong] draft, #[strong] me, move |_| {
        prefs::ask_key(&dialog, t!("Shortcut"), me.clone(), glib::clone!(#[strong] draft, #[strong] show_key, move |new| {
            draft.borrow_mut().key = new.unwrap_or_default();
            show_key();
        }));
    }));
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));
    save.connect_clicked(glib::clone!(#[weak] dialog, move |_| {
        let mut own = draft.borrow().clone();
        own.name = own.name.trim().into();
        if !own.key.is_empty() {
            prefs::free(&own.key, &me);
        }
        settings::update(|s| match index.and_then(|i| s.commands.get_mut(i)) {
            Some(old) => *old = own,
            None => s.commands.push(own),
        });
        dialog.close();
    }));
    dialog.present(Some(parent));
}

/// The placeholders, behind a line that opens.
fn help() -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder().title(t!("Placeholders for the selected files")).subtitle(t!("%F stands for all of them, %f for one at a time")).build();
    for (code, means) in [
        ("%F", t!("All selected files, each as an argument of its own")),
        ("%f", t!("One file. With several selected, the command is started once for each")),
        ("%n", t!("The name of the file without its folder")),
        ("%d", t!("The folder the file is in")),
        ("%u and %U", t!("Like %f and %F, as addresses that begin with file://")),
        ("%%", t!("A percent sign")),
    ] {
        let line = adw::ActionRow::builder().title(means).build();
        line.add_prefix(&gtk::Label::builder().label(code).css_classes(["monospace", "soft"]).width_chars(9).xalign(0.0).build());
        row.add_row(&line);
    }
    row.add_row(&adw::ActionRow::builder().title(t!("Names with spaces or quotation marks arrive whole, so the placeholders need no quotation marks around them. The command starts in the open folder.")).build());
    row
}

fn icons(draft: &Rc<RefCell<Own>>) -> gtk::MenuButton {
    let grid = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).min_children_per_line(6).max_children_per_line(6).build();
    let popover = gtk::Popover::builder().child(&grid).build();
    let button = gtk::MenuButton::builder().icon_name(draft.borrow().icon()).popover(&popover).tooltip_text(t!("Choose an icon")).css_classes(["flat"]).valign(gtk::Align::Center).build();
    button.update_property(&[gtk::accessible::Property::Label(t!("Choose an icon"))]);
    for icon in ICONS {
        let one = ui::icon_button(icon, icon.trim_end_matches("-symbolic").replace('-', " ").as_str());
        one.connect_clicked(glib::clone!(#[weak] button, #[weak] popover, #[strong] draft, move |_| {
            draft.borrow_mut().icon = icon.into();
            button.set_icon_name(icon);
            popover.popdown();
        }));
        grid.append(&gtk::FlowBoxChild::builder().child(&one).focusable(false).build());
    }
    button
}

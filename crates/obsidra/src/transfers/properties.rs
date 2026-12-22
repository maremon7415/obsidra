//! Everything about one item, or about many at once.

use super::parts::{date, exact_size, label, picture};
use super::{Ask, run_job, show_failures, toast, what};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::ops::info::{self, Sums, Usage};
use obsidra_core::ops::Control;
use obsidra_core::{Entry, format, list};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

/// What only one file has, read off the interface thread.
struct Details {
    entry: Entry,
    accessed: i64,
    target: Option<PathBuf>,
    kind: String,
    owner: String,
    group: String,
}

fn read(path: &Path) -> Option<Details> {
    use std::os::unix::fs::MetadataExt;
    let mut entry = list::entry_for(path)?;
    let accessed = std::fs::symlink_metadata(path).map_or(0, |m| m.atime());
    let sort = gio::File::for_path(path).query_info("standard::content-type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE);
    let kind = sort.ok().and_then(|i| i.content_type()).map_or_else(|| "application/octet-stream".into(), |t| t.to_string());
    // "/" has no name of its own.
    if entry.name.is_empty() {
        entry.name = path.into();
    }
    Some(Details { accessed, target: entry.is_link.then(|| std::fs::read_link(path).ok()).flatten(), kind, owner: info::owner_name(entry.uid, false), group: info::owner_name(entry.gid, true), entry })
}

pub fn show(window: &Window, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let all = paths.clone();
        // One at a time would be slow over a network, and more than a few thousand only matter as a sum.
        let read = gio::spawn_blocking(move || all.iter().take(5000).filter_map(|p| read(p)).collect::<Vec<_>>()).await;
        match read {
            Ok(items) if !items.is_empty() => build(&window, paths, items),
            _ => toast(&window, &format!("{} is no longer there", what(&paths)), None),
        }
    }));
}

fn build(window: &Window, paths: Vec<PathBuf>, items: Vec<Details>) {
    let control = Control::default();
    let stack = adw::ViewStack::new();
    let single = if let [one] = items.as_slice() { Some(one) } else { None };

    let general = adw::PreferencesPage::new();
    general.add(&hero(&paths, &items));
    general.add(&sizes(&paths, &items, &control));
    if let Some(one) = single {
        general.add(&times(one));
        if !one.entry.is_dir() && !one.entry.broken {
            general.add(&opens_with(window, &one.kind));
        }
    }
    stack.add_titled_with_icon(&general, Some("general"), "General", "document-properties-symbolic");
    if items.iter().any(|i| !i.entry.broken) {
        stack.add_titled_with_icon(&permissions(window, &paths, &items), Some("permissions"), "Permissions", "system-users-symbolic");
    }
    if let Some(one) = single.filter(|i| i.entry.kind == obsidra_core::Kind::File && !i.entry.broken) {
        stack.add_titled_with_icon(&checksums(&one.entry.path(), &control), Some("checksums"), "Checksums", "security-high-symbolic");
    }

    let header = adw::HeaderBar::builder().title_widget(&adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).build()).build();
    let page = adw::ToolbarView::builder().content(&stack).build();
    page.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title("Properties").content_width(500).content_height(640).css_classes(["ops-properties"]).child(&page).build();
    // Counting a big folder or a big file stops with the window.
    dialog.connect_closed(move |_| control.cancel());
    dialog.present(Some(window));
}

fn hero(paths: &[PathBuf], items: &[Details]) -> adw::PreferencesGroup {
    let face = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
    let (title, kind) = match items {
        [one] => {
            face.append(&picture(&one.entry.path(), one.entry.is_dir(), 96));
            let kind = if one.entry.broken { "Broken link".into() } else { gio::content_type_get_description(&one.kind).to_string() };
            (one.entry.display_name().into_owned(), if one.entry.is_link && !one.entry.broken { format!("Link to {}", lower_first(&kind)) } else { kind })
        }
        many => {
            face.append(&gtk::Image::builder().icon_name("edit-copy-symbolic").pixel_size(48).css_classes(["soft"]).build());
            let folders = many.iter().filter(|i| i.entry.is_dir()).count();
            let parts = [(many.len() - folders, "file", "files"), (folders, "folder", "folders")];
            let parts: Vec<_> = parts.into_iter().filter(|p| p.0 > 0).map(|(n, one, more)| format::count(n, one, more)).collect();
            (format::count(paths.len(), "item", "items"), parts.join(" and "))
        }
    };
    face.append(&gtk::Label::builder().label(title).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).selectable(true).css_classes(["title-3"]).build());
    face.append(&gtk::Label::builder().label(kind).css_classes(["soft"]).build());
    let group = adw::PreferencesGroup::new();
    group.add(&face);
    group
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    // "PDF document" keeps its capitals.
    match (chars.next(), chars.next()) {
        (Some(a), Some(b)) if !b.is_uppercase() => a.to_lowercase().chain([b]).chain(chars).collect(),
        _ => text.into(),
    }
}

/// A line that shows a value: caption left, selectable value right.
fn line(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).build();
    row.add_suffix(&gtk::Label::builder().label(value).selectable(true).can_focus(false).xalign(1.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).css_classes(["soft", "ops-value"]).build());
    row
}

fn sizes(paths: &[PathBuf], items: &[Details], control: &Control) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let dir = items[0].entry.dir.clone();
    if items.iter().all(|i| i.entry.dir == dir) {
        let row = line("Location", &dir.to_string_lossy());
        let copy = super::parts::icon_button("edit-copy-symbolic", "Copy path");
        let text = match paths {
            [one] => one.to_string_lossy().into_owned(),
            _ => dir.to_string_lossy().into_owned(),
        };
        copy.connect_clicked(move |b| b.clipboard().set_text(&text));
        row.add_suffix(&copy);
        group.add(&row);
    }
    if let [Details { target: Some(target), .. }] = items {
        group.add(&line("Link target", &target.to_string_lossy()));
    }
    if let [one] = items
        && !one.entry.is_dir()
    {
        group.add(&line("Size", &exact_size(one.entry.size)));
        return group;
    }
    let (size, inside, disk) = (line("Size", ""), line("Contents", ""), line("Space on disk", ""));
    let value = |row: &adw::ActionRow| {
        // The label made in `line`; the row keeps no other reference to it.
        fn find(w: &gtk::Widget) -> Option<gtk::Label> {
            if w.has_css_class("ops-value") {
                return w.clone().downcast().ok();
            }
            std::iter::successors(w.first_child(), |c| c.next_sibling()).find_map(|c| find(&c))
        }
        find(row.upcast_ref()).expect("made with a value")
    };
    let spinner = gtk::Spinner::builder().spinning(true).build();
    size.add_suffix(&spinner);
    [&size, &inside, &disk].into_iter().for_each(|r| group.add(r));
    let labels = [value(&size), value(&inside), value(&disk)];
    let usage = Arc::new(Usage::default());
    let tops = items.iter().filter(|i| i.entry.is_dir() && !i.entry.is_link).count() as u64;
    let work = {
        let (paths, usage, control) = (paths.to_vec(), usage.clone(), control.clone());
        std::thread::spawn(move || info::measure(&paths, &usage, &control))
    };
    let control = control.clone();
    glib::spawn_future_local(async move {
        loop {
            let over = work.is_finished();
            let n = |a: &std::sync::atomic::AtomicU64| a.load(Relaxed);
            labels[0].set_label(&exact_size(n(&usage.bytes)));
            let mut text = format!("{}, {}", format::count(n(&usage.files) as usize, "file", "files"), format::count(n(&usage.folders).saturating_sub(tops) as usize, "folder", "folders"));
            if n(&usage.locked) > 0 {
                text += &format!(", {} without access", n(&usage.locked));
            }
            labels[1].set_label(&text);
            labels[2].set_label(&format::size(n(&usage.on_disk)));
            if over || control.canceller().is_cancelled() {
                spinner.set_visible(false);
                return;
            }
            glib::timeout_future(Duration::from_millis(100)).await;
        }
    });
    group
}

fn times(one: &Details) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.add(&line("Modified", &date(one.entry.modified)));
    if let Some(created) = one.entry.created {
        group.add(&line("Created", &date(created)));
    }
    group.add(&line("Last opened", &date(one.accessed)));
    group
}

fn opens_with(window: &Window, kind: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let apps = gio::AppInfo::all_for_type(kind);
    let what = gio::content_type_get_description(kind);
    if apps.is_empty() {
        group.add(&line("Opens with", "No app for this type is installed"));
        return group;
    }
    let names: Vec<_> = apps.iter().map(|a| a.display_name()).collect();
    let row = adw::ComboRow::builder().title("Opens with").subtitle(format!("For every file of the type \u{201c}{what}\u{201d}")).model(&gtk::StringList::new(&names.iter().map(|n| n.as_str()).collect::<Vec<_>>())).build();
    let default = gio::AppInfo::default_for_type(kind, false);
    let current = default.and_then(|d| apps.iter().position(|a| a.equal(&d)));
    row.set_selected(current.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
    let kind = kind.to_string();
    row.connect_selected_notify(glib::clone!(#[weak] window, move |row| {
        let Some(app) = apps.get(row.selected() as usize) else { return };
        if let Err(e) = app.set_as_default_for_type(&kind) {
            toast(&window, &format!("The default app was not changed: {e}"), None);
        }
    }));
    group.add(&row);
    group
}

fn permissions(window: &Window, paths: &[PathBuf], items: &[Details]) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let mine = items.iter().all(|i| info::may_change(i.entry.uid));
    let any_dir = items.iter().any(|i| i.entry.is_dir());
    let modes: Vec<u32> = items.iter().filter(|i| !i.entry.broken).map(|i| i.entry.mode & 0o7777).collect();
    // Bits that every item has, and bits that only some have.
    let all = modes.iter().fold(0o7777, |a, m| a & m);
    let mixed = modes.iter().fold(0, |a, m| a | m) & !all;

    let owners = adw::PreferencesGroup::new();
    let same = |of: fn(&Details) -> &String| if items.iter().all(|i| of(i) == of(&items[0])) { of(&items[0]).clone() } else { "Different".into() };
    owners.add(&line("Owner", &same(|i| &i.owner)));
    owners.add(&line("Group", &same(|i| &i.group)));
    page.add(&owners);

    let grid = gtk::Grid::builder().row_spacing(4).column_spacing(8).css_classes(["ops-slab", "ops-modes"]).sensitive(mine).build();
    let run = if any_dir && items.iter().all(|i| i.entry.is_dir()) { "Enter" } else { "Run" };
    for (col, (text, hint)) in [("Read", "See what is in it"), ("Write", "Change it"), (run, "Run a program, or enter a folder")].into_iter().enumerate() {
        grid.attach(&gtk::Label::builder().label(text).tooltip_text(hint).hexpand(true).css_classes(["soft", "caption-heading"]).build(), col as i32 + 1, 0, 1, 1);
    }
    let set = Rc::new(Cell::new(all));
    let unclear = Rc::new(Cell::new(mixed));
    let octal = gtk::Entry::builder().max_length(4).width_chars(5).max_width_chars(5).valign(gtk::Align::Center).sensitive(mine).css_classes(["monospace"]).build();
    octal.update_property(&[gtk::accessible::Property::Label("Permissions as a number")]);
    let letters = adw::ActionRow::builder().title("As a number").build();
    letters.add_suffix(&octal);

    let whole = adw::SwitchRow::builder().title("Everything inside too").subtitle("Files only become programs if they already were").visible(any_dir).sensitive(mine).build();
    let apply = gtk::Button::builder().label("Change permissions").halign(gtk::Align::Center).sensitive(false).css_classes(["suggested-action", "pill"]).build();

    let mut boxes = vec![];
    for (row, who) in ["Owner", "Group", "Others"].into_iter().enumerate() {
        grid.attach(&gtk::Label::builder().label(who).xalign(0.0).width_chars(8).build(), 0, row as i32 + 1, 1, 1);
        for (col, right) in ["read", "write", "run or enter"].into_iter().enumerate() {
            let bit = 0o400 >> (row * 3 + col);
            let check = gtk::CheckButton::builder().halign(gtk::Align::Center).build();
            check.update_property(&[gtk::accessible::Property::Label(&format!("{who} can {right}"))]);
            grid.attach(&check, col as i32 + 1, row as i32 + 1, 1, 1);
            boxes.push((bit, check));
        }
    }
    let boxes = Rc::new(boxes);
    // The boxes and the number show the same thing; `busy` stops them from answering each other.
    let busy = Rc::new(Cell::new(false));
    let draw = Rc::new(glib::clone!(#[strong] boxes, #[strong] busy, #[strong] set, #[strong] unclear, #[weak] letters, #[weak] apply, #[weak] whole, #[weak] octal, move |typed: bool| {
        busy.set(true);
        for (bit, check) in boxes.iter() {
            check.set_active(set.get() & bit != 0);
            check.set_inconsistent(unclear.get() & bit != 0);
        }
        let (mode, vague) = (set.get(), unclear.get());
        if !typed {
            octal.set_text(&if vague != 0 { String::new() } else { format!("{mode:03o}") });
            octal.set_placeholder_text(Some("mixed"));
        }
        octal.remove_css_class("error");
        letters.set_subtitle(&if vague != 0 { "Different for these items".into() } else { symbols(mode) });
        apply.set_sensitive(mine && ((mode, vague) != (all, mixed) || whole.is_active()));
        busy.set(false);
    }));
    draw(false);
    for (bit, check) in boxes.iter() {
        let bit = *bit;
        check.connect_toggled(glib::clone!(#[strong] draw, #[strong] busy, #[strong] set, #[strong] unclear, move |check| {
            if !busy.get() {
                unclear.set(unclear.get() & !bit);
                set.set(if check.is_active() { set.get() | bit } else { set.get() & !bit });
                draw(false);
            }
        }));
    }
    octal.connect_changed(glib::clone!(#[strong] draw, #[strong] busy, #[strong] set, #[strong] unclear, #[weak] apply, move |octal| {
        if busy.get() {
            return;
        }
        match u32::from_str_radix(&octal.text(), 8) {
            Ok(mode) if octal.text_length() >= 3 => {
                set.set(mode);
                unclear.set(0);
                draw(true);
            }
            _ => {
                octal.add_css_class("error");
                apply.set_sensitive(false);
            }
        }
    }));
    whole.connect_active_notify(glib::clone!(#[strong] draw, move |_| draw(true)));
    let paths = paths.to_vec();
    apply.connect_clicked(glib::clone!(#[weak] window, #[weak] whole, move |button| {
        let (on, vague, inside) = (set.get(), unclear.get(), whole.is_active());
        let off = 0o7777 & !on & !vague;
        let (work_on, words) = (paths.clone(), super::Words { noun: "Change", doing: "", done: "changed", what: String::new(), target: String::new(), places: String::new() });
        let text = format!("Changed permissions of {}", what(&paths));
        button.set_sensitive(false);
        let work = move |control: &Control, _: &Ask| info::set_mode(&work_on, on, off, inside, control);
        run_job(&window, format!("Changing permissions of {}", what(&paths)), String::new(), false, work, move |window, report| {
            super::settle(window, &[]);
            if report.failed.is_empty() { toast(window, &text, None) } else { show_failures(window, &words, report) }
        });
    }));

    let access = adw::PreferencesGroup::builder().title("Who can do what").build();
    if !mine {
        access.set_description(Some("Only the owner can change this."));
    }
    access.add(&grid);
    page.add(&access);
    let more = adw::PreferencesGroup::new();
    more.add(&letters);
    more.add(&whole);
    page.add(&more);
    if mine {
        let end = adw::PreferencesGroup::new();
        end.add(&apply);
        page.add(&end);
    }
    page
}

/// 0o754 -> "rwxr-xr--"
fn symbols(mode: u32) -> String {
    let mut out: Vec<char> = (0..9).map(|i| if mode & (0o400 >> i) != 0 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect();
    for (bit, at, letter) in [(0o4000, 2, 's'), (0o2000, 5, 's'), (0o1000, 8, 't')] {
        if mode & bit != 0 {
            out[at] = if out[at] == 'x' { letter } else { letter.to_ascii_uppercase() };
        }
    }
    out.into_iter().collect()
}

fn checksums(path: &Path, control: &Control) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let sums: Rc<RefCell<Option<Sums>>> = Rc::default();

    let start = adw::PreferencesGroup::builder().description("A checksum is a fingerprint of the contents. Compare it with the one from a download page to know that the file is complete and unchanged.").build();
    let compute = gtk::Button::builder().label("Calculate").halign(gtk::Align::Center).css_classes(["suggested-action", "pill"]).build();
    let bar = gtk::ProgressBar::builder().css_classes(["ops-bar"]).visible(false).build();
    let face = gtk::Box::new(gtk::Orientation::Vertical, 12);
    face.append(&compute);
    face.append(&bar);
    start.add(&face);
    page.add(&start);

    let results = adw::PreferencesGroup::builder().visible(false).build();
    let rows: Vec<_> = ["MD5", "SHA-256", "BLAKE3"]
        .into_iter()
        .map(|title| {
            let row = adw::ActionRow::builder().title(title).css_classes(["property", "ops-sum"]).subtitle_selectable(true).build();
            let copy = super::parts::icon_button("edit-copy-symbolic", &format!("Copy {title}"));
            copy.connect_clicked(glib::clone!(#[weak] row, move |b| b.clipboard().set_text(&row.subtitle().unwrap_or_default())));
            row.add_suffix(&copy);
            results.add(&row);
            row
        })
        .collect();

    let compare = adw::PreferencesGroup::builder().title("Compare").build();
    let expected = adw::EntryRow::builder().title("Paste the checksum you were given").build();
    let verdict = label("", &[]);
    verdict.add_css_class("ops-verdict");
    compare.add(&expected);
    compare.add(&verdict);
    page.add(&compare);
    page.add(&results);

    let judge = Rc::new(glib::clone!(#[weak] verdict, #[weak] expected, #[strong] sums, move || {
        // "sha256sum" prints the file name behind the sum.
        let given = expected.text().split_whitespace().next().unwrap_or_default().trim_start_matches("sha256:").to_lowercase();
        let (text, class) = match (&*sums.borrow(), given.as_str()) {
            (_, "") => ("", "soft"),
            (None, _) => ("Calculate to compare", "soft"),
            (Some(s), g) if g == s.md5 => ("Match: this is the MD5 of the file", "ops-good"),
            (Some(s), g) if g == s.sha256 => ("Match: this is the SHA-256 of the file", "ops-good"),
            (Some(s), g) if g == s.blake3 => ("Match: this is the BLAKE3 of the file", "ops-good"),
            (Some(_), g) if ![32, 64].contains(&g.len()) => ("This is not a complete MD5, SHA-256 or BLAKE3 checksum", "ops-problem"),
            _ => ("No match: the file is damaged, changed or a different one", "ops-problem"),
        };
        verdict.set_label(text);
        verdict.set_css_classes(&["ops-verdict", class]);
    }));
    expected.connect_changed(glib::clone!(#[strong] judge, move |_| judge()));

    let (path, stop) = (path.to_path_buf(), control.clone());
    compute.connect_clicked(move |button| {
        button.set_visible(false);
        bar.set_visible(true);
        let control = Control::default();
        let (work, path) = (control.clone(), path.clone());
        let handle = std::thread::spawn(move || info::checksums(&path, &work));
        glib::spawn_future_local(glib::clone!(#[weak] button, #[weak] bar, #[weak] results, #[strong] rows, #[strong] sums, #[strong] judge, #[weak] start, #[strong] stop, async move {
            while !handle.is_finished() {
                bar.set_fraction(control.progress().fraction());
                if stop.canceller().is_cancelled() {
                    return control.cancel();
                }
                glib::timeout_future(Duration::from_millis(60)).await;
            }
            bar.set_visible(false);
            match handle.join() {
                Ok(Ok(found)) => {
                    for (row, text) in rows.iter().zip([&found.md5, &found.sha256, &found.blake3]) {
                        row.set_subtitle(text);
                    }
                    results.set_visible(true);
                    start.set_visible(false);
                    sums.replace(Some(found));
                    judge();
                }
                failed => {
                    let why = failed.ok().and_then(|r| r.err()).map_or_else(|| "The file could not be read.".into(), |e| obsidra_core::ops::explain(&e));
                    start.set_description(Some(&why));
                    button.set_visible(true);
                }
            }
        }));
    });
    page
}

#[cfg(test)]
mod tests {
    #[test]
    fn modes_read_like_ls() {
        assert_eq!(super::symbols(0o754), "rwxr-xr--");
        assert_eq!(super::symbols(0o4755), "rwsr-xr-x");
        assert_eq!(super::symbols(0o1666), "rw-rw-rwT");
        assert_eq!(super::lower_first("Plain text"), "plain text");
        assert_eq!(super::lower_first("PDF document"), "PDF document");
    }
}

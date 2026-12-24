//! Everything about one item, or about many at once.

use obsidra_core::{t, tn};
use super::parts::{date, exact_size, label, picture};
use super::{Request, access, start, toast, what};
use crate::viewer;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::ops::info::{self, Sums, Usage};
use obsidra_core::ops::Control;
use obsidra_core::versions::{self, Found};
use obsidra_core::{Entry, format, list, meta, notes};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

/// What only one file has, read off the interface thread.
pub struct Details {
    pub entry: Entry,
    accessed: i64,
    target: Option<PathBuf>,
    kind: String,
}

/// `look`: at the contents, for what kind of file it is.
fn read(path: &Path, look: bool) -> Option<Details> {
    use std::os::unix::fs::MetadataExt;
    let mut entry = list::entry_for(path)?;
    let accessed = std::fs::symlink_metadata(path).map_or(0, |m| m.atime());
    let sort = look.then(|| gio::File::for_path(path).query_info("standard::content-type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE));
    let kind = sort.and_then(Result::ok).and_then(|i| i.content_type()).map_or_else(|| "application/octet-stream".into(), |t| t.to_string());
    // "/" has no name of its own.
    if entry.name.is_empty() {
        entry.name = path.into();
    }
    Some(Details { accessed, target: entry.is_link.then(|| std::fs::read_link(path).ok()).flatten(), kind, entry })
}

pub fn show(window: &Window, paths: Vec<PathBuf>) {
    show_on(window, window.upcast_ref(), paths);
}

/// With the page of earlier versions in front. They have been found already.
pub fn show_versions(window: &Window, path: PathBuf, found: Found) {
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let one = path.clone();
        if let Ok(Some(item)) = gio::spawn_blocking(move || read(&one, true)).await {
            build(&window, window.upcast_ref(), vec![path], vec![item], Some(found));
        }
    }));
}

/// `on` is the window the person looks at; `window` does the work and tells about it.
pub fn show_on(window: &Window, on: &gtk::Widget, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    glib::spawn_future_local(glib::clone!(#[weak] window, #[weak] on, async move {
        let all = paths.clone();
        // More than a few thousand only matter as a sum. Of several, no one asks for the kind.
        let read = gio::spawn_blocking(move || all.iter().take(5000).filter_map(|p| read(p, all.len() == 1)).collect::<Vec<_>>()).await;
        match read {
            Ok(items) if !items.is_empty() => build(&window, &on, paths, items, None),
            _ => toast(&window, &t!("{what} is no longer there", what = what(&paths)), None),
        }
    }));
}

fn build(window: &Window, on: &gtk::Widget, paths: Vec<PathBuf>, items: Vec<Details>, found: Option<Found>) {
    let control = Control::default();
    let stack = adw::ViewStack::new();
    let single = if let [one] = items.as_slice() { Some(one) } else { None };

    let general = adw::PreferencesPage::new();
    general.add(&hero(&paths, &items));
    general.add(&sizes((!window.pane().is_admin()).then_some(window), &paths, &items, &control));
    let change_dates = gtk::Button::builder().label(t!("Change…")).css_classes(["flat"]).valign(gtk::Align::Center).sensitive(!window.pane().is_admin()).build();
    change_dates.update_property(&[gtk::accessible::Property::Label(t!("Change the dates"))]);
    if let Some(one) = single.filter(|i| !i.entry.is_dir() && obsidra_core::archive::is_archive(&i.entry.display_name())) {
        general.add(&super::packed::group(&one.entry.path()));
    }
    if let Some(one) = single {
        general.add(&times(one, &change_dates));
        if !one.entry.is_dir() && !one.entry.broken {
            general.add(&opens_with(window, &one.entry.display_name(), &one.kind));
        }
    }
    if !window.pane().is_admin() && items.iter().any(|i| !i.entry.is_link) {
        general.add(&notes_of(window, &paths));
    }
    stack.add_titled_with_icon(&general, Some("general"), t!("General"), "document-properties-symbolic");
    if items.iter().any(|i| !i.entry.broken) {
        stack.add_titled_with_icon(&access::page(window, &paths, &items), Some("permissions"), t!("Permissions"), "system-users-symbolic");
    }
    if let Some(one) = single.filter(|i| i.entry.is_dir() && info::may_change(i.entry.uid)) {
        stack.add_titled_with_icon(&super::sharing::page(window, &one.entry.path()), Some("sharing"), t!("Sharing"), "obsidra-shared-symbolic");
    }
    if single.is_none() {
        let group = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title(t!("Dates")).subtitle(t!("When they were modified and last opened")).build();
        row.add_suffix(&change_dates);
        group.add(&row);
        general.add(&group);
    }
    if let Some(one) = single.filter(|i| i.entry.kind == obsidra_core::Kind::File && !i.entry.broken) {
        stack.add_titled_with_icon(&checksums(&one.entry.path(), &control), Some("checksums"), t!("Checksums"), "obsidra-checksum-symbolic");
        let path = one.entry.path();
        glib::spawn_future_local(glib::clone!(#[weak] stack, async move {
            // Most files have none, and then there is no page for it.
            if let Ok(Ok(all)) = gio::spawn_blocking(move || info::attributes(&path)).await
                && !all.is_empty()
            {
                stack.add_titled_with_icon(&attributes(&all), Some("attributes"), t!("Attributes"), "view-list-symbolic");
            }
        }));
    }

    let header = adw::HeaderBar::builder().title_widget(&adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).build()).build();
    let page = adw::ToolbarView::builder().content(&stack).build();
    page.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title(t!("Properties")).content_width(640).content_height(640).css_classes(["ops-properties"]).child(&page).build();
    if let Some(one) = single.filter(|i| !i.entry.is_link && (i.entry.is_dir() || i.entry.kind == obsidra_core::Kind::File)) {
        let (path, cancel) = (one.entry.path(), control.canceller().clone());
        glib::spawn_future_local(glib::clone!(#[weak] window, #[weak] stack, #[weak] dialog, async move {
            let first = found.is_some();
            let found = match found {
                Some(found) => Ok(found),
                None => {
                    let path = path.clone();
                    gio::spawn_blocking(move || versions::find(&path, &cancel)).await
                }
            };
            if let Ok(found) = found && (!found.versions.is_empty() || found.closed.is_some()) {
                stack.add_titled_with_icon(&super::versions::page(&window, &dialog, &path, found), Some("versions"), t!("Versions"), "obsidra-versions-symbolic");
                if first {
                    stack.set_visible_child_name("versions");
                }
            }
        }));
    }
    change_dates.connect_clicked(glib::clone!(#[weak] window, #[weak] on, #[weak] dialog, move |_| {
        // What it shows would be out of date.
        dialog.close();
        super::dates::show(&window, &on, paths.clone());
    }));
    // Counting a big folder or a big file stops with the window.
    dialog.connect_closed(move |_| control.cancel());
    dialog.present(Some(on));
}

fn attributes(all: &[(String, String)]) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::builder().description(t!("Notes that programs and the system keep with this file. Copying to some drives loses them.")).build();
    for (name, value) in all {
        let row = adw::ActionRow::builder().title(glib::markup_escape_text(name)).subtitle(glib::markup_escape_text(if value.is_empty() { t!("Empty") } else { value })).subtitle_selectable(true).css_classes(["property", "ops-sum"]).build();
        let copy = super::parts::icon_button("edit-copy-symbolic", &t!("Copy the value of {name}", name));
        let value = value.clone();
        copy.connect_clicked(move |b| b.clipboard().set_text(&value));
        row.add_suffix(&copy);
        group.add(&row);
    }
    page.add(&group);
    page
}

fn hero(paths: &[PathBuf], items: &[Details]) -> adw::PreferencesGroup {
    let face = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
    let (title, kind) = match items {
        [one] => {
            face.append(&picture(&one.entry.path(), one.entry.is_dir(), 96));
            let kind = if one.entry.broken { t!("Broken link").into() } else { crate::icons::describe_file(&one.entry, &one.kind) };
            (one.entry.display_name().into_owned(), if one.entry.is_link && !one.entry.broken { t!("Link to {kind}", kind = lower_first(&kind)) } else { kind })
        }
        many => {
            face.append(&gtk::Image::builder().icon_name("edit-copy-symbolic").pixel_size(48).css_classes(["soft"]).build());
            let folders = many.iter().filter(|i| i.entry.is_dir()).count();
            let files = many.len() - folders;
            let (file_words, folder_words) = (tn!("{n} file", "{n} files", n = files), tn!("{n} folder", "{n} folders", n = folders));
            let what = match (files, folders) {
                (_, 0) => file_words,
                (0, _) => folder_words,
                _ => t!("{one} and {other}", one = file_words, other = folder_words),
            };
            (tn!("{n} item", "{n} items", n = paths.len()), what)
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
pub fn line(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).build();
    row.add_suffix(&gtk::Label::builder().label(value).selectable(true).can_focus(false).xalign(1.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).css_classes(["soft", "ops-value"]).build());
    row
}

/// Where a link leads, to be changed. A path without a leading slash counts from the folder of the link.
fn leads(window: &Window, path: &Path, target: &Path) -> adw::EntryRow {
    let row = adw::EntryRow::builder().title(t!("Link target")).text(target.to_string_lossy()).show_apply_button(true).build();
    let (window, path) = (window.downgrade(), path.to_owned());
    row.connect_apply(move |row| {
        if let Some(window) = window.upgrade().filter(|_| !row.text().is_empty()) {
            start(&window, Request::Relink { path: path.clone(), to: row.text().as_str().into() });
        }
    });
    row
}

fn sizes(window: Option<&Window>, paths: &[PathBuf], items: &[Details], control: &Control) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let dir = items[0].entry.dir.clone();
    if items.iter().all(|i| i.entry.dir == dir) {
        let row = line(t!("Location"), &dir.to_string_lossy());
        let copy = super::parts::icon_button("obsidra-copy-path-symbolic", t!("Copy path"));
        let text = match paths {
            [one] => one.to_string_lossy().into_owned(),
            _ => dir.to_string_lossy().into_owned(),
        };
        copy.connect_clicked(move |b| b.clipboard().set_text(&text));
        row.add_suffix(&copy);
        group.add(&row);
    }
    if let [Details { target: Some(target), .. }] = items {
        match (window, paths) {
            (Some(window), [path]) => group.add(&leads(window, path, target)),
            _ => group.add(&line(t!("Link target"), &target.to_string_lossy())),
        }
    }
    if let [one] = items
        && !one.entry.is_dir()
    {
        group.add(&line(t!("Size"), &exact_size(one.entry.size)));
        return group;
    }
    let (size, inside, disk) = (line(t!("Size"), ""), line(t!("Contents"), ""), line(t!("Space on disk"), ""));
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
            let mut text = format!("{}, {}", tn!("{n} file", "{n} files", n = n(&usage.files)), tn!("{n} folder", "{n} folders", n = n(&usage.folders).saturating_sub(tops)));
            if n(&usage.locked) > 0 {
                text += &t!(", {size} without access", size = n(&usage.locked));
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

fn times(one: &Details, change: &gtk::Button) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let modified = line(t!("Modified"), &date(one.entry.modified));
    modified.add_suffix(change);
    group.add(&modified);
    if let Some(created) = one.entry.created {
        group.add(&line(t!("Created"), &date(created)));
    }
    group.add(&line(t!("Last opened"), &date(one.accessed)));
    group
}

/// What is done to every file.
type Change = Box<dyn Fn(&Path) -> anyhow::Result<()> + Send>;

/// Stars and a comment: what all the files share, and a change goes to all of them.
fn notes_of(window: &Window, paths: &[PathBuf]) -> adw::PreferencesGroup {
    let paths: Arc<[PathBuf]> = paths.into();
    let group = adw::PreferencesGroup::new();
    let row = adw::ActionRow::builder().title(t!("Rating")).build();
    let line = gtk::Box::builder().valign(gtk::Align::Center).css_classes(["stars"]).build();
    let halves = Rc::new(Cell::new(0));
    let stars: Rc<Vec<gtk::Button>> = Rc::new((1..=5).map(|n| crate::ui::icon_button("obsidra-star-off-symbolic", &tn!("{n} star", "{n} stars", n = n))).collect());
    let show = {
        let (halves, stars) = (halves.clone(), stars.clone());
        Rc::new(move |now: u8| {
            halves.set(now);
            for (i, star) in stars.iter().enumerate() {
                let left = usize::from(now).saturating_sub(i * 2);
                star.set_icon_name(["obsidra-star-off-symbolic", "starred-symbolic", "obsidra-star-on-symbolic"][left.min(2)]);
                if left > 0 { star.add_css_class("on") } else { star.remove_css_class("on") }
            }
        })
    };
    let save = {
        let (window, paths) = (window.downgrade(), paths.clone());
        Rc::new(move |change: Change| {
            let (window, paths) = (window.clone(), paths.clone());
            async move {
                let done = gio::spawn_blocking(move || {
                    let done = paths.iter().try_for_each(|p| change(p));
                    paths.iter().filter_map(|p| p.parent()).for_each(meta::forget);
                    done
                }).await;
                let Some(window) = window.upgrade() else { return false };
                window.pane().reload();
                if let Ok(Err(e)) = &done {
                    toast(&window, &format!("{e:#}"), None);
                }
                matches!(done, Ok(Ok(())))
            }
        })
    };
    for (i, star) in stars.iter().enumerate() {
        star.connect_clicked(glib::clone!(#[strong] halves, #[strong] show, #[strong] save, move |_| {
            let (before, full) = (halves.get(), i as u8 * 2 + 2);
            // The star that is the last one now takes them all off.
            let now = if before == full { 0 } else { full };
            show(now);
            glib::spawn_future_local(glib::clone!(#[strong] show, #[strong] save, async move {
                if !save(Box::new(move |p| notes::set_stars(p, now))).await {
                    show(before);
                }
            }));
        }));
        line.append(star);
    }
    row.add_suffix(&line);
    group.add(&row);
    let comment = adw::EntryRow::builder().title(t!("Comment")).build();
    group.add(&comment);
    glib::spawn_future_local(glib::clone!(#[weak] comment, async move {
        let Ok(all) = gio::spawn_blocking(move || paths.iter().map(|p| notes::of(p)).collect::<Vec<_>>()).await else { return };
        if let Some(first) = all.first() {
            if all.iter().all(|n| n.stars == first.stars) {
                show(first.stars.unwrap_or(0));
            }
            if all.iter().all(|n| n.comment == first.comment) {
                comment.set_text(first.comment.as_deref().unwrap_or_default());
            }
        }
        // Only now, so that filling it in is no change.
        comment.set_show_apply_button(true);
        comment.connect_apply(move |c| {
            let text = c.text();
            let save = save.clone();
            glib::spawn_future_local(async move { save(Box::new(move |p| notes::set_comment(p, &text))).await });
        });
    }));
    group
}

fn opens_with(window: &Window, name: &str, kind: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    // None is Obsidra itself.
    let ours = viewer::knows(name, kind).then_some(None);
    let apps: Vec<Option<gio::AppInfo>> = ours.into_iter().chain(gio::AppInfo::all_for_type(kind).into_iter().filter(|a| !viewer::ours(a)).map(Some)).collect();
    let what = crate::icons::describe(kind);
    if apps.is_empty() {
        group.add(&line(t!("Opens with"), t!("No app for this type is installed")));
        return group;
    }
    let names: Vec<_> = apps.iter().map(|a| a.as_ref().map_or("Obsidra".into(), |a| a.display_name())).collect();
    let row = adw::ComboRow::builder().title(t!("Opens with")).subtitle(t!("For every file of the type “{what}”", what)).model(&gtk::StringList::new(&names.iter().map(|n| n.as_str()).collect::<Vec<_>>())).build();
    let default = if viewer::opens(name, kind).is_some() { None } else { gio::AppInfo::default_for_type(kind, false) };
    let current = apps.iter().position(|a| match (a, &default) { (Some(a), Some(d)) => a.equal(d), (None, None) => true, _ => false });
    row.set_selected(current.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
    let kind = kind.to_string();
    row.connect_selected_notify(glib::clone!(#[weak] window, move |row| {
        let Some(app) = apps.get(row.selected() as usize) else { return };
        if let Err(e) = viewer::always(&kind, app.as_ref()) {
            toast(&window, &t!("The default app was not changed: {e}", e), None);
        }
    }));
    group.add(&row);
    group
}

fn checksums(path: &Path, control: &Control) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let sums: Rc<RefCell<Option<Sums>>> = Rc::default();

    let start = adw::PreferencesGroup::builder().description(t!("A checksum is a fingerprint of the contents. Compare it with the one from a download page to know that the file is complete and unchanged.")).build();
    let compute = gtk::Button::builder().label(t!("Calculate")).halign(gtk::Align::Center).css_classes(["suggested-action", "pill"]).build();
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
            let copy = super::parts::icon_button("edit-copy-symbolic", &t!("Copy {title}", title));
            copy.connect_clicked(glib::clone!(#[weak] row, move |b| b.clipboard().set_text(&row.subtitle().unwrap_or_default())));
            row.add_suffix(&copy);
            results.add(&row);
            row
        })
        .collect();

    let compare = adw::PreferencesGroup::builder().title(t!("Compare")).build();
    let expected = adw::EntryRow::builder().title(t!("Paste the checksum you were given")).build();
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
            (None, _) => (t!("Calculate to compare"), "soft"),
            (Some(s), g) if g == s.md5 => (t!("Match: this is the MD5 of the file"), "ops-good"),
            (Some(s), g) if g == s.sha256 => (t!("Match: this is the SHA-256 of the file"), "ops-good"),
            (Some(s), g) if g == s.blake3 => (t!("Match: this is the BLAKE3 of the file"), "ops-good"),
            (Some(_), g) if ![32, 64].contains(&g.len()) => (t!("This is not a complete MD5, SHA-256 or BLAKE3 checksum"), "ops-problem"),
            _ => (t!("No match: the file is damaged, changed or a different one"), "ops-problem"),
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
                    let why = failed.ok().and_then(|r| r.err()).map_or_else(|| t!("The file could not be read.").into(), |e| obsidra_core::ops::explain(&e));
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
    fn kinds_read_well_in_a_sentence() {
        assert_eq!(super::lower_first("Plain text"), "plain text");
        assert_eq!(super::lower_first("PDF document"), "PDF document");
    }
}

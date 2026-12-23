//! Extracting, opening files from inside archives, and asking for passwords.

use obsidra_core::{t, tn};
use super::{is_archive, job, short};
use crate::chooser::{self, Ask, What};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::archive::{self, Extracted, Locked};
use obsidra_core::{Cancel, Location, format};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone)]
pub struct Wanted {
    pub file: PathBuf,
    /// None: everything.
    pub members: Option<Vec<PathBuf>>,
}

/// What Extract means right now: the selected archives, or what is selected inside the open one.
pub fn wanted(window: &Window) -> Vec<Wanted> {
    let picked = window.pane().selected();
    match window.pane().location() {
        Location::Trash => vec![],
        Location::Archive { file, inner } => {
            let members: Vec<PathBuf> = picked.iter().map(|e| inner.join(&e.name)).collect();
            // Nothing selected inside a folder of the archive: that folder.
            let members = if members.is_empty() && !inner.as_os_str().is_empty() { vec![inner] } else { members };
            vec![Wanted { file, members: (!members.is_empty()).then_some(members) }]
        }
        _ if picked.is_empty() || !picked.iter().all(|e| is_archive(e)) => vec![],
        _ => picked.iter().map(|e| Wanted { file: e.path(), members: None }).collect(),
    }
}

/// Whether `wanted` finds something.
pub fn possible(window: &Window) -> bool {
    matches!(window.pane().location(), Location::Archive { .. }) || possible_whole(window)
}

/// Whether it finds whole archives.
pub fn possible_own(window: &Window) -> bool {
    match window.pane().location() {
        Location::Archive { inner, .. } => inner.as_os_str().is_empty() && window.pane().selected().is_empty(),
        _ => possible_whole(window),
    }
}

fn possible_whole(window: &Window) -> bool {
    super::all_are(window, is_archive)
}

/// The folder of the archive. For one inside another, whose own copy is private, that of the outer one.
fn beside(file: &Path) -> PathBuf {
    match archive::origin(file) {
        Some((outer, _)) => beside(&outer),
        None => file.parent().unwrap_or(Path::new("/")).to_owned(),
    }
}

pub fn here(window: &Window) {
    match &wanted(window)[..] {
        [one] => run(window, one.clone(), beside(&one.file)),
        many => each(window, many.iter().map(|w| (w.file.clone(), beside(&w.file))).collect(), false),
    }
}

/// Every archive into a new folder of its own name.
pub fn own(window: &Window) {
    each(window, wanted(window).into_iter().map(|w| (w.file.clone(), beside(&w.file))).collect(), true);
}

pub fn to(window: &Window) {
    let all = wanted(window);
    let Some(first) = all.first() else { return };
    let question = Ask { what: What::Folder, title: t!("Extract to").into(), accept: t!("_Extract").into(), folder: first.file.parent().map(Into::into), ..Default::default() };
    let window = window.clone();
    glib::spawn_future_local(async move {
        let Some(dest) = chooser::ask(&window, question).await.and_then(|a| a.path()) else { return };
        match &all[..] {
            [one] => run(&window, one.clone(), dest),
            many => each(&window, many.iter().map(|w| (w.file.clone(), dest.clone())).collect(), false),
        }
    });
}

pub fn run(window: &Window, one: Wanted, dest: PathBuf) {
    let name = one.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (again, folder) = (one.clone(), dest.clone());
    let places = t!("To {folder}", folder = short(&dest));
    let work = move |cancel: &Cancel, tell: archive::OnProgress| archive::extract(&one.file, one.members.as_deref(), &dest, cancel, tell);
    job::start(window, t!("Extracting “{name}”", name), places, work, move |window, done| match done {
        Ok(out) => finished(window, &out, &name),
        Err(e) if e.is::<Locked>() => {
            let file = again.file.clone();
            ask_password(window, &file, move |window| run(window, again, folder));
        }
        Err(e) => job::failed(window, &t!("“{name}” was not extracted", name), &e),
    });
}

/// One after the other, as one job. Locked ones are asked about at the end, when the rest is done.
fn each(window: &Window, all: Vec<(PathBuf, PathBuf)>, own: bool) {
    if all.is_empty() {
        return;
    }
    let title = match &all[..] {
        [(one, _)] => t!("Extracting “{name}”", name = name(one)),
        many => tn!("Extracting {n} archive", "Extracting {n} archives", n = many.len()),
    };
    let places = t!("To {folder}", folder = short(&all[0].1));
    let work = move |cancel: &Cancel, tell: archive::OnProgress| {
        let mut out = vec![];
        for (at, (file, dest)) in all.iter().enumerate() {
            // Every archive counts the same: how much is in the next ones is not known yet.
            let share = |p: archive::Progress| tell(archive::Progress { done: at as u64 * 1000 + p.done * 1000 / p.total.max(1).max(p.done), total: all.len() as u64 * 1000, name: p.name });
            let done = if own { archive::extract_to_own_folder(file, dest, cancel, &share) } else { archive::extract(file, None, dest, cancel, &share) };
            if cancel.is_cancelled() && out.is_empty() {
                done?;
                break;
            }
            out.push((file.clone(), dest.clone(), done));
            if cancel.is_cancelled() {
                break;
            }
        }
        Ok(out)
    };
    job::start(window, title, places, work, move |window, done| {
        let results = match done {
            Ok(results) => results,
            Err(e) => return job::failed(window, t!("Nothing was extracted"), &e),
        };
        let (mut all, mut locked, mut wrong) = (Extracted { items: vec![], skipped: vec![] }, vec![], vec![]);
        for (file, dest, result) in results {
            match result {
                Ok(out) => {
                    all.items.extend(out.items);
                    all.skipped.extend(out.skipped);
                }
                Err(e) if e.is::<Locked>() => locked.push((file, dest)),
                Err(e) => wrong.push(format!("\u{201c}{}\u{201d}: {e:#}", name(&file))),
            }
        }
        if !all.items.is_empty() {
            finished(window, &all, &what(&all.items));
        }
        match &wrong[..] {
            [] => {}
            [one] => job::failed(window, t!("An archive was not extracted"), &anyhow::anyhow!(one.clone())),
            many => job::failed(window, &tn!("{n} archive was not extracted", "{n} archives were not extracted", n = many.len()), &anyhow::anyhow!(many.join("\n\n"))),
        }
        ask_each(window, locked, own);
    });
}

fn ask_each(window: &Window, mut locked: Vec<(PathBuf, PathBuf)>, own: bool) {
    let Some(one) = locked.pop() else { return };
    ask_password(window, &one.0.clone(), move |window| {
        each(window, vec![one], own);
        ask_each(window, locked, own);
    });
}

fn name(file: &Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn what(paths: &[PathBuf]) -> String {
    match paths {
        [one] => name(one),
        many => tn!("{n} item", "{n} items", n = many.len()),
    }
}

/// Reads whole archives and says whether everything in them is as it was packed.
pub fn test(window: &Window) {
    test_files(window, wanted(window).into_iter().map(|w| w.file).collect());
}

fn test_files(window: &Window, files: Vec<PathBuf>) {
    let title = match &files[..] {
        [one] => t!("Testing “{name}”", name = name(one)),
        many => tn!("Testing {n} archive", "Testing {n} archives", n = many.len()),
    };
    let work = move |cancel: &Cancel, tell: archive::OnProgress| {
        let mut out = vec![];
        for (at, file) in files.iter().enumerate() {
            let share = |p: archive::Progress| tell(archive::Progress { done: at as u64 * 1000 + p.done * 1000 / p.total.max(1).max(p.done), total: files.len() as u64 * 1000, name: p.name });
            let tested = archive::test(file, cancel, &share);
            if cancel.is_cancelled() {
                tested?;
            } else {
                out.push((file.clone(), tested));
            }
        }
        Ok(out)
    };
    job::start(window, title, String::new(), work, |window, done| match done {
        Ok(results) => {
            if let [(file, Err(e))] = &results[..]
                && e.is::<Locked>()
            {
                let file = file.clone();
                return ask_password(window, &file.clone(), move |window| test_files(window, vec![file]));
            }
            tested(window, &results);
        }
        Err(e) => job::failed(window, t!("The test did not finish"), &e),
    });
}

fn tested(window: &Window, results: &[(PathBuf, anyhow::Result<archive::Tested>)]) {
    let bad = results.iter().filter(|(_, r)| r.is_err()).count();
    let heading = match (results, bad) {
        ([(file, _)], 0) => t!("“{file}” is in order", file = name(file)),
        ([(file, _)], _) => t!("“{file}” is damaged", file = name(file)),
        (_, 0) => tn!("All {n} archive is in order", "All {n} archives are in order", n = results.len()),
        (_, bad) => tn!("{bad} of {n} archive did not pass", "{bad} of {n} archives did not pass", n = results.len(), bad),
    };
    let line = |result: &anyhow::Result<archive::Tested>| match result {
        Ok(t) => tn!("{n} file unpacked without an error, {size} in all.", "{n} files unpacked without an error, {size} in all.", n = t.files, size = format::size(t.bytes)),
        Err(e) => format!("{e:#}"),
    };
    let dialog = adw::AlertDialog::new(Some(&heading), None);
    if let [(_, one)] = results {
        dialog.set_body(&line(one));
    } else {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 10);
        for (file, result) in results {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let icon = gtk::Image::builder().icon_name(if result.is_ok() { "object-select-symbolic" } else { "dialog-warning-symbolic" }).css_classes([if result.is_ok() { "success" } else { "error" }]).valign(gtk::Align::Start).build();
            let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
            text.append(&gtk::Label::builder().label(name(file)).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).css_classes(["heading"]).build());
            text.append(&gtk::Label::builder().label(line(result)).xalign(0.0).wrap(true).css_classes(["soft", "caption"]).build());
            row.append(&icon);
            row.append(&text);
            list.append(&row);
        }
        dialog.set_extra_child(Some(&gtk::ScrolledWindow::builder().child(&list).propagate_natural_height(true).max_content_height(320).hscrollbar_policy(gtk::PolicyType::Never).build()));
    }
    dialog.add_response("close", t!("Close"));
    dialog.present(Some(window));
}

fn finished(window: &Window, out: &Extracted, name: &str) {
    let what = match &out.items[..] {
        [one] => t!("Extracted {name}", name = one.file_name().unwrap_or_default().to_string_lossy()),
        many => tn!("Extracted {n} item", "Extracted {n} items", n = many.len()),
    };
    window.toast(&match out.skipped.len() {
        0 => what,
        n => tn!("{what}. {n} item was left out as unsafe or unreadable.", "{what}. {n} items were left out as unsafe or unreadable.", n = n, what),
    });
    job::made(window, t!("Extract “{name}”", name), &out.items);
}

/// Unpacks one file of an archive to a private temporary copy and hands over its path.
pub fn open_member(window: &Window, file: &Path, inner: &Path, then: impl FnOnce(&Window, PathBuf) + 'static) {
    let (file, inner) = (file.to_owned(), inner.to_owned());
    let name = inner.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (from, member) = (file.clone(), inner.clone());
    job::start(window, t!("Opening “{name}”", name), String::new(), move |cancel, tell| archive::open_member(&from, &member, cancel, tell), move |window, done| match done {
        Ok(path) => {
            super::inside::watch(window, &file, &inner, &path);
            then(window, path);
        }
        Err(e) if e.is::<Locked>() => ask_password(window, &file.clone(), move |window| open_member(window, &file, &inner, then)),
        Err(e) => job::failed(window, &t!("“{name}” did not open", name), &e),
    });
}

/// Asks until the password opens `file` or the person gives up, then calls `then`.
/// The password stays in memory, so every later use of the archive just works.
pub fn ask_password(window: &Window, file: &Path, then: impl FnOnce(&Window) + 'static) {
    let entry = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).placeholder_text(t!("Password")).build();
    let wrong = gtk::Label::builder().label(t!("That password does not open it. Try again.")).css_classes(["error", "caption"]).xalign(0.0).wrap(true).build();
    let told = gtk::Revealer::builder().child(&wrong).build();
    let open = gtk::Button::builder().label(t!("Unlock")).css_classes(["suggested-action", "pill"]).sensitive(false).halign(gtk::Align::Fill).build();
    let name = gtk::Label::builder().label(file.file_name().unwrap_or_default().to_string_lossy()).css_classes(["title-3"]).ellipsize(pango::EllipsizeMode::Middle).build();
    let hint = gtk::Label::builder().label(t!("This archive is locked. Its password opens it until you close Obsidra.")).css_classes(["soft"]).wrap(true).justify(gtk::Justification::Center).build();
    let lock = gtk::Image::builder().icon_name("system-lock-screen-symbolic").pixel_size(40).css_classes(["lock"]).margin_bottom(6).build();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_start(28).margin_end(28).margin_bottom(28).build();
    body.append(&lock);
    body.append(&name);
    body.append(&hint);
    entry.set_margin_top(14);
    open.set_margin_top(8);
    body.append(&entry);
    body.append(&told);
    body.append(&open);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    let dialog = adw::Dialog::builder().title(t!("Password needed")).content_width(380).child(&page).default_widget(&open).focus_widget(&entry).build();

    entry.connect_changed(glib::clone!(#[weak] open, #[weak] told, move |e| {
        open.set_sensitive(!e.text().is_empty());
        told.set_reveal_child(false);
    }));
    let file = file.to_owned();
    let then = Rc::new(Cell::new(Some(then)));
    open.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[weak]
        dialog,
        #[weak]
        entry,
        #[weak]
        told,
        #[weak]
        wrong,
        move |open| {
            let (file, password) = (file.clone(), entry.text().to_string());
            open.set_sensitive(false);
            open.set_label(t!("Checking…"));
            let then = then.clone();
            glib::spawn_future_local(glib::clone!(
                #[weak]
                open,
                async move {
                    let result = gio::spawn_blocking(move || archive::unlock(&file, &password)).await;
                    open.set_label(t!("Unlock"));
                    match result {
                        Ok(Ok(())) => {
                            dialog.close();
                            if let Some(then) = then.take() {
                                then(&window);
                            }
                        }
                        Ok(Err(e)) => {
                            wrong.set_label(&if e.is::<Locked>() { t!("That password does not open it. Try again.").into() } else { format!("{e:#}") });
                            told.set_reveal_child(true);
                            entry.grab_focus();
                            entry.select_region(0, -1);
                        }
                        Err(_) => told.set_reveal_child(true),
                    }
                }
            ));
        }
    ));
    dialog.present(Some(window));
}

//! Extracting, opening files from inside archives, and asking for passwords.

use obsidra_core::{t, tn};
use super::{is_archive, job, short};
use crate::chooser::{self, Ask, Choice, What};
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::archive::{self, Damaged, Extracted, Locked};
use obsidra_core::ops::{self, Control, Report, Request};
use obsidra_core::{Cancel, Location, format};
use std::cell::{Cell, RefCell};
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

/// The selected file that something else opens, but that is an archive underneath: an e-book, an app, a document.
pub fn insides(window: &Window) -> Option<PathBuf> {
    match (&window.pane().selected()[..], window.pane().location()) {
        (_, Location::Archive { .. } | Location::Trash) => None,
        ([one], _) if !one.is_dir() && window.chooser().is_none() && (is_archive(one) || archive::has_inside(&one.display_name())) => Some(one.path()),
        _ => None,
    }
}

pub fn look_inside(window: &Window) {
    if let Some(file) = insides(window) {
        window.pane().navigate(&Location::Archive { file, inner: PathBuf::new() });
    }
}

/// The folder of the archive. For one inside another, whose own copy is private, that of the outer one.
fn beside(file: &Path) -> PathBuf {
    match archive::origin(file) {
        Some((outer, _)) => beside(&outer),
        None => file.parent().unwrap_or(Path::new("/")).to_owned(),
    }
}

/// One round of extracting, whatever number of archives.
#[derive(Clone, Default)]
struct Plan {
    /// Each with the folder it goes to.
    all: Vec<(Wanted, PathBuf)>,
    /// Each into a new folder of its own name.
    own: bool,
    /// Keeps what a damaged archive still gives.
    broken: bool,
    /// Afterwards: show what came out, and put the archives in the trash.
    open: bool,
    trash: bool,
}

pub fn here(window: &Window) {
    go(window, Plan { all: wanted(window).into_iter().map(|w| (w.clone(), beside(&w.file))).collect(), ..Default::default() });
}

/// Members that were copied or dragged to `dest`.
pub fn members(window: &Window, one: Wanted, dest: PathBuf) {
    go(window, Plan { all: vec![(one, dest)], ..Default::default() });
}

/// Every archive into a new folder of its own name.
pub fn own(window: &Window) {
    go(window, Plan { all: wanted(window).into_iter().map(|w| (w.clone(), beside(&w.file))).collect(), own: true, ..Default::default() });
}

pub fn to(window: &Window) {
    let all = wanted(window);
    let Some(first) = all.first() else { return };
    let check = |id: &str, label: &str, on: bool| Choice { id: id.into(), label: label.into(), options: vec![], now: on.to_string() };
    let mut choices = vec![check("open", t!("Open the folder afterwards"), crate::settings::get().unpack_opens)];
    // An archive inside another is only a copy of ours, and one that is open on screen is still wanted.
    if first.members.is_none() && archive::origin(&first.file).is_none() && !matches!(window.pane().location(), Location::Archive { .. }) {
        choices.insert(0, check("own", t!("In a new folder of its own"), false));
        choices.push(check("trash", &tn!("Move the archive to the trash afterwards", "Move the archives to the trash afterwards", n = all.len()), false));
    }
    let question = Ask { what: What::Folder, title: t!("Extract to").into(), accept: t!("_Extract").into(), folder: first.file.parent().map(Into::into), choices, ..Default::default() };
    let window = window.clone();
    glib::spawn_future_local(async move {
        let Some(answer) = chooser::ask(&window, question).await else { return };
        let on = |id: &str| answer.choices.iter().any(|(i, v)| i == id && v == "true");
        let (own, open, trash) = (on("own"), on("open"), on("trash"));
        crate::settings::update(|s| s.unpack_opens = open);
        let Some(dest) = answer.path() else { return };
        go(&window, Plan { all: all.into_iter().map(|w| (w, dest.clone())).collect(), own, open, trash, broken: false });
    });
}

type Results = Vec<((Wanted, PathBuf), anyhow::Result<Extracted>)>;

/// One after the other, as one job. Locked ones are asked about at the end, when the rest is done.
fn go(window: &Window, plan: Plan) {
    let title = match &plan.all[..] {
        [] => return,
        [(one, _)] => t!("Extracting “{name}”", name = name(&one.file)),
        many => tn!("Extracting {n} archive", "Extracting {n} archives", n = many.len()),
    };
    let places = t!("To {folder}", folder = short(&plan.all[0].1));
    let again = Plan { all: vec![], ..plan.clone() };
    let work = move |cancel: &Cancel, ask: &transfers::Ask, tell: archive::OnProgress| {
        let mut out: Results = vec![];
        let (mut put, count) = (vec![], plan.all.len() as u64);
        // "Do this for all" means all archives as well.
        let answers = RefCell::new([None; 2]);
        let ask = |conflict: &ops::Conflict| {
            let sort = usize::from(conflict.can_merge());
            if let Some(answer) = answers.borrow()[sort] {
                return ops::Choice { answer, for_all: true };
            }
            let choice = ask(conflict);
            if choice.for_all {
                answers.borrow_mut()[sort] = Some(choice.answer);
            }
            choice
        };
        for (at, one) in plan.all.into_iter().enumerate() {
            // Every archive counts the same: how much is in the next ones is not known yet.
            let share = |p: archive::Progress| if count == 1 { tell(p) } else { tell(archive::Progress { done: at as u64 * 1000 + p.done * 1000 / p.total.max(1).max(p.done), total: count * 1000, name: p.name }) };
            let how = archive::How { own_folder: plan.own, broken: plan.broken, ask: Some(&ask) };
            let done = archive::extract_how(&one.0.file, one.0.members.as_deref(), &one.1, how, cancel, &share);
            if cancel.is_cancelled() && out.is_empty() {
                done?;
                break;
            }
            // Only what came out whole makes the archive superfluous.
            if plan.trash && done.as_ref().is_ok_and(|d| d.skipped.is_empty() && d.damaged.is_empty() && !d.items.is_empty()) {
                put.extend(archive::volumes(&one.0.file));
            }
            let stop = cancel.is_cancelled();
            if !stop || done.is_ok() {
                out.push((one, done));
            }
            if stop {
                break;
            }
        }
        let trashed = if put.is_empty() { Report::default() } else { ops::run(&Request::Trash(put), &Control::default(), &|_| unreachable!("nothing is in the way in the trash")) };
        Ok((out, trashed))
    };
    job::start_asking(window, title, places, work, move |window, done| match done {
        Ok((results, trashed)) => finished(window, results, trashed, again),
        Err(e) => job::failed(window, t!("Nothing was extracted"), &e),
    });
}

fn finished(window: &Window, results: Results, trashed: Report, again: Plan) {
    let single = if let [((one, _), _)] = &results[..] { Some(name(&one.file)) } else { None };
    let (mut out, mut locked, mut broken, mut wrong, mut dest) = (Extracted::default(), vec![], vec![], vec![], None);
    let mut done = 0;
    for (one, result) in results {
        match result {
            Ok(got) => {
                done += 1;
                out.items.extend(got.items);
                out.skipped.extend(got.skipped);
                out.damaged.extend(got.damaged);
                out.steps.extend(got.steps);
                dest = Some(one.1);
            }
            Err(e) if e.is::<Locked>() => locked.push(one),
            Err(e) => {
                wrong.push((name(&one.0.file), format!("{e:#}")));
                if e.is::<Damaged>() {
                    broken.push(one);
                }
            }
        }
    }
    if let Some(dest) = dest {
        let what = match &out.items[..] {
            // Everything was there, and the person kept that.
            [] => t!("Nothing new was extracted").into(),
            [one] => t!("Extracted {name}", name = name(one)),
            many => tn!("Extracted {n} item", "Extracted {n} items", n = many.len()),
        };
        let text = match out.skipped.len() {
            0 => what,
            n => tn!("{what}. {n} item was left out as unsafe or unreadable.", "{what}. {n} items were left out as unsafe or unreadable.", n = n, what),
        };
        let label = t!("Extract “{name}”", name = single.unwrap_or_else(|| what_of(&out.items)));
        if again.open && !out.items.is_empty() {
            let to = match &out.items[..] {
                [one] if one.is_dir() => one.clone(),
                _ => dest,
            };
            window.pane().navigate(&Location::Path(to));
        }
        out.steps.extend(trashed.undo.map_or_else(Vec::new, |u| u.steps));
        transfers::told_made(window, &text, ops::Undo { label, steps: out.steps }, &out.items);
        if let Some(failed) = trashed.failed.first() {
            job::failed(window, t!("The archive was not moved to the trash"), &anyhow::anyhow!(failed.why.clone()));
        }
    }
    if !out.damaged.is_empty() {
        incomplete(window, &out.damaged);
    }
    if !wrong.is_empty() {
        let heading = match &wrong[..] {
            [(one, _)] => t!("“{name}” was not extracted", name = one),
            many => tn!("{n} archive was not extracted", "{n} archives were not extracted", n = many.len()),
        };
        let body = if let [(_, why)] = &wrong[..] { why.clone() } else { wrong.iter().map(|(name, why)| format!("“{name}”: {why}")).collect::<Vec<_>>().join("\n\n") };
        rescue(window, &heading, &body, Plan { all: broken, broken: true, trash: false, ..again.clone() });
    }
    if let Some((one, _)) = locked.first() {
        // The password mostly opens the others too. What it does not open is asked about next.
        let file = one.file.clone();
        ask_password(window, &file, move |window| go(window, Plan { all: locked, ..again }));
    } else if done == 0 && wrong.is_empty() {
        window.toast(t!("Nothing was extracted"));
    }
}

/// Says what went wrong, and offers to get out what is still good.
fn rescue(window: &Window, heading: &str, body: &str, plan: Plan) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("close", t!("Close"));
    if !plan.all.is_empty() {
        dialog.add_response("rescue", t!("Extract what is good"));
        dialog.set_response_appearance("rescue", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("rescue"));
    }
    dialog.connect_response(Some("rescue"), glib::clone!(#[weak] window, move |_, _| go(&window, plan.clone())));
    dialog.present(Some(window));
}

fn incomplete(window: &Window, damaged: &[String]) {
    const SHOWN: usize = 12;
    let mut body = tn!("The archive is damaged. This is incomplete, changed or missing:", "The archive is damaged. These are incomplete, changed or missing:", n = damaged.len());
    body += "\n\n";
    body += &damaged[..damaged.len().min(SHOWN)].join("\n");
    if damaged.len() > SHOWN {
        body += "\n";
        body += &tn!("and {n} more", "and {n} more", n = damaged.len() - SHOWN);
    }
    let dialog = adw::AlertDialog::new(Some(t!("Not everything came out whole")), Some(&body));
    dialog.add_response("close", t!("Close"));
    dialog.present(Some(window));
}

fn name(file: &Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn what_of(paths: &[PathBuf]) -> String {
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
    if let [(file, Err(e))] = results
        && e.is::<Damaged>()
    {
        let one = (Wanted { file: file.clone(), members: None }, beside(file));
        return rescue(window, &heading, &format!("{e:#}"), Plan { all: vec![one], broken: true, ..Default::default() });
    }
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

//! Runs file operations and shows them. `start` is the way in; `indicator` belongs in the header.

mod access;
mod admin;
mod bulk;
mod conflict;
mod dates;
mod history;
mod panel;
mod packed;
mod parts;
mod properties;
mod queue;
mod sharing;
mod versions;
pub use access::allow_running;
pub use versions::show_changes;
mod songs;

use obsidra_core::{mark, t, tn};
use crate::actions::Action;
use crate::settings;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::admin as wire;
use obsidra_core::ops::{self, Choice, Conflict, Control, Failure, Report, Request, Step, Undo, names};
use obsidra_core::{Location, format, tags};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[allow(unused_imports)] // For the header and the close button of the window.
pub use panel::{indicator, is_busy};
pub use parts::exact_size;
pub use properties::show as properties;
pub use properties::show_on as properties_on;
pub use sharing::{begin as begin_shares, is_shared};
pub use admin::{Trouble, forget_copies, rows as rows_as_admin};

pub const ACTIONS: &[Action] = &[
    Action { name: "undo", label: mark!("Undo"), group: mark!("Edit"), icon: "edit-undo-symbolic", keys: &["<Ctrl>z"], run: |w| if !typing(w, "text.undo") { turn_back(w, Stack::Undo, None, 0) }, enabled: Some(|_| Stack::Undo.with(|s| !s.is_empty())) },
    Action { name: "redo", label: mark!("Redo"), group: mark!("Edit"), icon: "edit-redo-symbolic", keys: &["<Ctrl><Shift>z", "<Ctrl>y"], run: |w| if !typing(w, "text.redo") { turn_back(w, Stack::Redo, None, 0) }, enabled: Some(|_| Stack::Redo.with(|s| !s.is_empty())) },
    Action { name: "history", label: mark!("History"), group: mark!("Edit"), icon: "obsidra-history-symbolic", keys: &["<Ctrl><Alt>z"], run: history::show, enabled: None },
    Action { name: "paste-link", label: mark!("Symbolic link"), group: mark!("Edit"), icon: "insert-link-symbolic", keys: &["<Ctrl><Shift>v"], run: |w| paste_links(w, |sources, to| Request::Link { sources, to }), enabled: Some(can_link) },
    Action { name: "paste-relative-link", label: mark!("Relative symbolic link"), group: mark!("Edit"), icon: "obsidra-link-relative-symbolic", keys: &["<Ctrl><Shift><Alt>v"], run: |w| paste_links(w, |sources, to| Request::RelativeLink { sources, to }), enabled: Some(can_link) },
    Action { name: "paste-hard-link", label: mark!("Hard link"), group: mark!("Edit"), icon: "obsidra-link-hard-symbolic", keys: &["<Ctrl><Alt>v"], run: |w| paste_links(w, |sources, to| Request::HardLink { sources, to }), enabled: Some(can_link) },
    Action { name: "open-as-admin", label: mark!("Open as administrator"), group: mark!("Files"), icon: "obsidra-admin-symbolic", keys: &[], run: admin::open, enabled: Some(admin::can_open) },
    Action { name: "new-folder", label: mark!("New folder"), group: mark!("Files"), icon: "folder-new-symbolic", keys: &["<Ctrl><Shift>n"], run: |w| ask_name(w, true), enabled: Some(|w| new_in(w).is_some() && !w.pane().is_flat()) },
    Action { name: "new-file", label: mark!("New file"), group: mark!("Files"), icon: "document-new-symbolic", keys: &[], run: |w| ask_name(w, false), enabled: Some(|w| new_in(w).is_some()) },
    Action { name: "duplicate", label: mark!("Duplicate"), group: mark!("Files"), icon: "obsidra-duplicate-symbolic", keys: &["<Ctrl>d"], run: |w| if !typing(w, "") { start(w, Request::Duplicate(selected(w))) }, enabled: Some(|w| in_folder(w) && picked(w)) },
    Action { name: "bulk-rename", label: mark!("Rename many"), group: mark!("Files"), icon: "obsidra-rename-many-symbolic", keys: &["<Ctrl>F2"], run: |w| bulk::show(w, w.pane().selected().to_vec()), enabled: Some(removable) },
    Action { name: "change-dates", label: mark!("Change dates…"), group: mark!("Files"), icon: "obsidra-dates-symbolic", keys: &["<Ctrl><Alt>j"], run: |w| dates::show(w, w.upcast_ref(), selected(w)), enabled: Some(|w| on_disk(w) && !w.pane().is_admin()) },
    Action { name: "music-details", label: mark!("Music details…"), group: mark!("Files"), icon: "obsidra-song-symbolic", keys: &["<Ctrl><Alt>a"], run: |w| songs::show(w, selected(w)), enabled: Some(songs::can_edit) },
    Action { name: "trash", label: mark!("Move to trash"), group: mark!("Files"), icon: "user-trash-symbolic", keys: &["Delete"], run: trash, enabled: Some(|w| removable(w) || in_trash(w) && picked(w)) },
    Action { name: "delete-permanently", label: mark!("Delete permanently"), group: mark!("Files"), icon: "edit-delete-symbolic", keys: &["<Shift>Delete"], run: |w| if !typing(w, "clipboard.cut") { start(w, Request::Delete(selected(w))) }, enabled: Some(|w| removable(w) || in_trash(w) && picked(w)) },
    Action { name: "restore", label: mark!("Restore"), group: mark!("Trash"), icon: "obsidra-restore-symbolic", keys: &[], run: |w| start(w, Request::Restore(selected(w))), enabled: Some(|w| in_trash(w) && picked(w)) },
    Action { name: "empty-trash", label: mark!("Empty trash"), group: mark!("Trash"), icon: "obsidra-bin-empty-symbolic", keys: &[], run: |w| start(w, Request::EmptyTrash), enabled: None },
    Action { name: "versions", label: mark!("Earlier versions…"), group: mark!("Files"), icon: "obsidra-versions-symbolic", keys: &[], run: versions::show, enabled: Some(versions::possible) },
    Action { name: "properties", label: mark!("Properties"), group: mark!("Files"), icon: "document-properties-symbolic", keys: &["<Alt>Return"], run: |w| properties::show(w, here_or_selected(w)), enabled: Some(|w| picked(w) || in_folder(w)) },
];

fn in_folder(w: &Window) -> bool {
    w.pane().location().folder().is_some()
}

/// The folder on screen that new things go into, in an archive too.
fn new_in(w: &Window) -> Option<PathBuf> {
    w.pane().location().folder().map(Path::to_path_buf).or_else(|| crate::tools::packed_folder(w))
}

/// Real files, or what is in an archive that can be changed.
fn removable(w: &Window) -> bool {
    on_disk(w) || picked(w) && crate::tools::packed_folder(w).is_some()
}

fn can_link(w: &Window) -> bool {
    in_folder(w) && !w.pane().is_admin() && crate::clipboard::has_files()
}

fn paste_links(w: &Window, make: fn(Vec<PathBuf>, PathBuf) -> Request) {
    if let Some(to) = w.pane().location().folder() {
        crate::clipboard::paste_links(w, to, make);
    }
}

fn in_trash(w: &Window) -> bool {
    w.pane().location() == Location::Trash
}

fn picked(w: &Window) -> bool {
    !w.pane().selected().is_empty()
}

/// The selection is real files in their usual places.
fn on_disk(w: &Window) -> bool {
    matches!(w.pane().location(), Location::Path(_) | Location::Below(_) | Location::Search { .. } | Location::Tag(_) | Location::Recent) && picked(w)
}

fn selected(w: &Window) -> Vec<PathBuf> {
    w.pane().selected().iter().map(|e| e.path()).collect()
}

fn here_or_selected(w: &Window) -> Vec<PathBuf> {
    let paths = selected(w);
    if paths.is_empty() { w.pane().location().folder().map(Path::to_path_buf).into_iter().collect() } else { paths }
}

/// Window shortcuts come before the focused widget. While someone edits text, or a dialog is open,
/// Delete and Ctrl+Z must never reach the files: they do `edit` in the text field instead.
/// A palette in a dialog must therefore close before it runs a command.
fn typing(w: &Window, edit: &str) -> bool {
    let Some(focus) = gtk::prelude::GtkWindowExt::focus(w) else { return w.visible_dialog().is_some() };
    if focus.is::<gtk::Text>() || focus.is::<gtk::TextView>() {
        if edit == "delete" {
            focus.emit_by_name::<()>("delete-from-cursor", &[&gtk::DeleteType::Chars, &1i32]);
        } else if !edit.is_empty() {
            let _ = focus.activate_action(edit, None);
        }
        return true;
    }
    w.visible_dialog().is_some()
}

fn trash(w: &Window) {
    if typing(w, "delete") {
        return;
    }
    let paths = selected(w);
    start(w, if in_trash(w) { Request::Delete(paths) } else { Request::Trash(paths) });
}

/// The one way the interface changes files. Returns at once. Asks before anything that can't be undone.
pub fn start(window: &Window, request: Request) {
    // Choosing a file never changes the others, whatever way the request came.
    if window.chooser().is_some() && !matches!(request, Request::NewFolder(_) | Request::Rename(_)) {
        return;
    }
    if crate::tools::take(window, &request) {
        return;
    }
    let empty = match &request {
        Request::Copy { sources, .. } | Request::Move { sources, .. } | Request::Link { sources, .. } | Request::RelativeLink { sources, .. } | Request::HardLink { sources, .. } => sources.is_empty(),
        Request::Duplicate(p) | Request::Trash(p) | Request::Restore(p) | Request::Delete(p) => p.is_empty(),
        Request::Dates { paths: p, .. } | Request::Songs { files: p, .. } => p.is_empty(),
        Request::Rename(p) | Request::Sort(p) => p.is_empty(),
        Request::Batch(parts) => parts.is_empty(),
        _ => false,
    };
    if empty {
        return;
    }
    let admin = window.pane().is_admin();
    let request = match request {
        // The trash belongs to a person, and root's own is not where anyone would look.
        Request::Trash(paths) if admin => Request::Delete(paths),
        request => request,
    };
    let question = match &request {
        Request::Delete(paths) if admin => Some((t!("Delete {what} as administrator?", what = what(paths)), t!("There is no trash for this, so it can not be undone. Deleting files of the system can stop it from working."), t!("Delete permanently"))),
        Request::Delete(paths) => Some((t!("Delete {what} permanently?", what = what(paths)), t!("This skips the trash and can not be undone."), t!("Delete permanently"))),
        Request::EmptyTrash => Some((t!("Empty the trash?").into(), t!("Everything in it will be deleted permanently, on every connected drive. This can not be undone."), t!("Empty trash"))),
        Request::Trash(paths) if settings::get().confirm_trash => Some((t!("Move {what} to the trash?", what = what(paths)), t!("You can restore it from there."), t!("Move to trash"))),
        _ => None,
    };
    let Some((heading, body, yes)) = question else { return go(window, vec![request], admin) };
    let dialog = adw::AlertDialog::new(Some(&heading), Some(body));
    dialog.add_responses(&[("cancel", t!("Cancel")), ("yes", yes)]);
    dialog.set_response_appearance("yes", if matches!(request, Request::Trash(_)) { adw::ResponseAppearance::Suggested } else { adw::ResponseAppearance::Destructive });
    dialog.set_default_response(Some(if matches!(request, Request::Trash(_)) { "yes" } else { "cancel" }));
    dialog.choose(Some(window), gio::Cancellable::NONE, glib::clone!(#[weak] window, move |answer| {
        if answer == "yes" {
            go(&window, vec![request], admin);
        }
    }));
}

/// `admin`: through the helper that runs as root.
fn go(window: &Window, requests: Vec<Request>, admin: bool) {
    let words = Words::of(&requests[0]);
    let many = requests.len() > 1 || matches!(&requests[0], Request::Copy { sources, .. } | Request::Move { sources, .. } | Request::Restore(sources) if sources.len() > 1);
    let prefs = settings::get();
    let work = {
        let requests = requests.clone();
        move |id: u64, control: &Control, ask: &Ask| {
            // The helper that runs as root can not check.
            if !admin {
                control.verify(prefs.verify_copies);
            }
            let mut all = Report::default();
            for request in &requests {
                if !all.cancelled {
                    all.absorb(if admin { admin::report(&wire::Job::Do(request.clone()), control, ask) } else { queue::run(id, request, control, ask, prefs.queue_transfers) });
                }
            }
            all
        }
    };
    run_numbered(window, words.doing.clone(), words.places.clone(), many, work, move |window, mut report| {
        let undoable = report.undo.take().map(|undo| {
            Stack::Redo.with(Vec::clear);
            (t!("Undo"), Stack::Undo, Stack::Undo.push(undo, admin))
        });
        settle(window, &report.made, touched(&requests, &report.made));
        // A new or renamed item is its own message.
        let quiet = matches!(&requests[0], Request::NewFolder(_) | Request::NewFile { .. }) || matches!(&requests[0], Request::Rename(p) if p.len() == 1);
        if !report.failed.is_empty() {
            if report.retry.is_empty() && report.made.is_empty() {
                report.retry = requests;
            }
            show_failures(window, &words.failed, report);
        } else if report.cancelled {
            let text = if report.made.is_empty() { words.stopped.to_owned() } else { tn!("{what}, {n} item already done", "{what}, {n} items already done", n = report.made.len(), what = words.stopped) };
            toast(window, &text, undoable);
        } else if !quiet {
            let all_skipped = report.skipped > 0 && report.made.is_empty();
            let mut text = if all_skipped { t!("Nothing changed").to_string() } else { words.done.clone() };
            if report.skipped > 0 {
                text = tn!("{text}, {n} skipped", "{text}, {n} skipped", n = report.skipped, text);
            }
            toast(window, &text, undoable);
        }
    });
}

/// Speeds to choose from, for the preferences and the transfers panel.
pub const SPEEDS: [(u64, &str); 7] = [(0, mark!("No limit")), (1 << 20, "1 MB/s"), (5 << 20, "5 MB/s"), (10 << 20, "10 MB/s"), (25 << 20, "25 MB/s"), (50 << 20, "50 MB/s"), (100 << 20, "100 MB/s")];

/// How to talk about a request: whole sentences, since every language orders them its own way.
struct Words {
    /// "Copying 3 items", the title of its job.
    doing: String,
    /// "Copied 3 items to Pictures".
    done: String,
    /// "Copy cancelled".
    stopped: &'static str,
    /// "“a.txt” was not copied to Pictures", for so many items and what they are called.
    failed: Box<dyn Fn(usize, String) -> String>,
    /// "Photos → Backup", under the title of a job.
    places: String,
}

impl Words {
    fn of(request: &Request) -> Self {
        let name = |p: &Path| ops::name_of(p).to_string_lossy().into_owned();
        let parent = |p: &[PathBuf]| p.first().and_then(|p| p.parent()).map(name).unwrap_or_default();
        let way = |from: &[PathBuf], to: &str| format!("{} \u{2192} {to}", parent(from));
        let olds = |p: &[(PathBuf, PathBuf)]| p.iter().map(|p| p.0.clone()).collect::<Vec<_>>();
        match request {
            Request::Copy { sources, to } => {
                let what = what(sources);
                let place = name(to);
                let (doing, done, places) = (t!("Copying {what}", what), t!("Copied {what} to {place}", what, place = &place), way(sources, &name(to)));
                Words { doing, done, stopped: t!("Copy cancelled"), failed: Box::new(move |n, what| tn!("{what} was not copied to {place}", "{what} were not copied to {place}", n = n, what, place = &place)), places }
            }
            Request::Move { sources, to } => {
                let what = what(sources);
                let place = name(to);
                let (doing, done, places) = (t!("Moving {what}", what), t!("Moved {what} to {place}", what, place = &place), way(sources, &name(to)));
                Words { doing, done, stopped: t!("Move cancelled"), failed: Box::new(move |n, what| tn!("{what} was not moved to {place}", "{what} were not moved to {place}", n = n, what, place = &place)), places }
            }
            Request::Link { sources, to } | Request::RelativeLink { sources, to } | Request::HardLink { sources, to } => {
                let what = what(sources);
                let place = name(to);
                let (doing, done, places) = (t!("Linking {what}", what), t!("Linked {what} in {place}", what, place = &place), way(sources, &name(to)));
                Words { doing, done, stopped: t!("Link cancelled"), failed: Box::new(move |n, what| tn!("{what} was not linked in {place}", "{what} were not linked in {place}", n = n, what, place = &place)), places }
            }
            Request::Duplicate(p) => {
                let what = what(p);
                Words { doing: t!("Duplicating {what}", what), done: t!("Duplicated {what}", what), stopped: t!("Duplicate cancelled"), failed: Box::new(|n, what| tn!("{what} was not duplicated", "{what} were not duplicated", n = n, what)), places: parent(p) }
            }
            Request::Rename(p) => {
                let olds = olds(p);
                let what = what(&olds);
                Words { doing: t!("Renaming {what}", what), done: t!("Renamed {what}", what), stopped: t!("Rename cancelled"), failed: Box::new(|n, what| tn!("{what} was not renamed", "{what} were not renamed", n = n, what)), places: parent(&olds) }
            }
            Request::Sort(p) => {
                let olds = olds(p);
                let what = what(&olds);
                Words { doing: t!("Sorting {what}", what), done: t!("Sorted {what} into folders", what), stopped: t!("Sort cancelled"), failed: Box::new(|n, what| tn!("{what} was not sorted into folders", "{what} were not sorted into folders", n = n, what)), places: parent(&olds) }
            }
            Request::NewFolder(p) | Request::NewFile { path: p, .. } => {
                let what = what(std::slice::from_ref(p));
                Words { doing: t!("Creating {what}", what), done: t!("Created {what}", what), stopped: t!("Create cancelled"), failed: Box::new(|n, what| tn!("{what} was not created", "{what} were not created", n = n, what)), places: parent(std::slice::from_ref(p)) }
            }
            Request::Trash(p) => {
                let what = what(p);
                Words { doing: t!("Trashing {what}", what), done: t!("Moved {what} to the trash", what), stopped: t!("Move to trash cancelled"), failed: Box::new(|n, what| tn!("{what} was not moved to the trash", "{what} were not moved to the trash", n = n, what)), places: way(p, t!("Trash")) }
            }
            Request::Restore(p) => {
                let what = what(p);
                Words { doing: t!("Restoring {what}", what), done: t!("Restored {what}", what), stopped: t!("Restore cancelled"), failed: Box::new(|n, what| tn!("{what} was not restored", "{what} were not restored", n = n, what)), places: t!("From the trash").into() }
            }
            Request::Delete(p) => {
                let what = what(p);
                Words { doing: t!("Deleting {what}", what), done: t!("Deleted {what}", what), stopped: t!("Delete cancelled"), failed: Box::new(|n, what| tn!("{what} was not deleted", "{what} were not deleted", n = n, what)), places: parent(p) }
            }
            Request::Dates { paths: p, .. } => {
                let what = what(p);
                Words { doing: t!("Changing dates of {what}", what), done: t!("Changed dates of {what}", what), stopped: t!("Change dates cancelled"), failed: Box::new(|n, what| tn!("The dates of {what} were not changed", "The dates of {what} were not changed", n = n, what)), places: parent(p) }
            }
            Request::Relink { path: p, .. } => {
                let what = what(std::slice::from_ref(p));
                Words { doing: t!("Changing where {what} leads", what), done: t!("Changed where {what} leads", what), stopped: t!("Change link cancelled"), failed: Box::new(|_, what| t!("The link {what} was not changed", what)), places: parent(std::slice::from_ref(p)) }
            }
            Request::Songs { files: p, .. } => {
                let what = what(p);
                Words { doing: t!("Changing details of {what}", what), done: t!("Changed details of {what}", what), stopped: t!("Change music details cancelled"), failed: Box::new(|n, what| tn!("The details of {what} were not changed", "The details of {what} were not changed", n = n, what)), places: parent(p) }
            }
            Request::EmptyTrash => {
                Words { doing: t!("Emptying the trash").into(), done: t!("Emptied the trash").into(), stopped: t!("Empty trash cancelled"), failed: Box::new(|n, what| tn!("{what} was not deleted", "{what} were not deleted", n = n, what)), places: String::new() }
            }
            Request::Batch(_) => {
                Words { doing: t!("Synchronising the folders").into(), done: t!("Synchronised the folders").into(), stopped: t!("Synchronise cancelled"), failed: Box::new(|n, what| tn!("{what} was not synchronised", "{what} were not synchronised", n = n, what)), places: String::new() }
            }
        }
    }
}

fn what(paths: &[PathBuf]) -> String {
    match paths {
        [one] => format!("\u{201c}{}\u{201d}", ops::name_of(one).to_string_lossy()),
        many => tn!("{n} item", "{n} items", n = many.len()),
    }
}

pub type Ask<'a> = dyn Fn(&Conflict) -> Choice + 'a;

/// Runs `work` on a thread of its own with a row in the transfers panel; `done` gets its report back here.
/// For work that is not a `Request`, such as unpacking an archive. `many`: offer "do this for all".
pub fn run_job(
    window: &Window,
    title: String,
    places: String,
    many: bool,
    work: impl FnOnce(&Control, &Ask) -> Report + Send + 'static,
    done: impl FnOnce(&Window, Report) + 'static,
) {
    run_numbered(window, title, places, many, move |_, control, ask| work(control, ask), done);
}

/// `work` is told its number too, which is its place in the queue.
fn run_numbered(
    window: &Window,
    title: String,
    places: String,
    many: bool,
    work: impl FnOnce(u64, &Control, &Ask) -> Report + Send + 'static,
    done: impl FnOnce(&Window, Report) + 'static,
) {
    enum Event {
        Ask(Box<Conflict>, async_channel::Sender<Choice>),
        Done(Report),
    }
    let job = panel::Job::new(title, places);
    let (id, control) = (job.id, job.control.clone());
    let (tx, rx) = async_channel::unbounded();
    // Not the shared pool: a paused job would keep a thread from the folder listings.
    let spawned = std::thread::Builder::new().name("transfer".into()).spawn(move || {
        let ask = |c: &Conflict| {
            let (answer, wait) = async_channel::bounded(1);
            let _ = tx.send_blocking(Event::Ask(Box::new(c.clone()), answer));
            wait.recv_blocking().unwrap_or(Choice { answer: ops::Answer::Cancel, for_all: false })
        };
        let report = work(id, &control, &ask);
        // Costs nothing for files without tags.
        for step in report.undo.iter().flat_map(|u| &u.steps) {
            if let ops::Step::Moved { from, to } = step {
                tags::moved(from, to);
            }
        }
        let _ = tx.send_blocking(Event::Done(report));
    });
    match spawned {
        Ok(thread) => job.thread.replace(Some(thread)),
        Err(e) => return toast(window, &t!("This could not be started: {e}", e), None),
    };
    panel::add(&job);
    let app = window.application();
    thread_local!(static WATCHED: Cell<bool> = const { Cell::new(false) });
    if let Some(app) = app.as_ref().filter(|_| !WATCHED.replace(true)) {
        app.connect_shutdown(|_| {
            panel::stop_all();
            forget_copies();
        });
    }
    let weak = window.downgrade();
    glib::spawn_future_local(async move {
        // Closing the window does not stop a copy half way.
        let _open = app.as_ref().map(|a| a.hold());
        let awake = app.as_ref().map(|a| (a, a.inhibit(weak.upgrade().as_ref(), gtk::ApplicationInhibitFlags::SUSPEND | gtk::ApplicationInhibitFlags::LOGOUT, Some(&job.title))));
        let mut report = None;
        let mut many = many;
        while let Ok(event) = rx.recv().await {
            match event {
                Event::Ask(conflict, answer) => {
                    job.waiting.set(true);
                    // Without a window there is nobody to ask, and dropping `answer` cancels.
                    if let Some(window) = weak.upgrade().filter(|w| w.is_visible()) {
                        let _ = answer.send(conflict::ask(&window, &conflict, many).await).await;
                    }
                    job.waiting.set(false);
                    // A merged folder may ask about each file in it.
                    many |= conflict.can_merge();
                }
                Event::Done(r) => report = Some(r),
            }
        }
        if let Some((app, cookie)) = awake.filter(|(_, c)| *c != 0) {
            app.uninhibit(cookie);
        }
        panel::end(&job);
        if let (Some(app), Some(report)) = (&app, &report) {
            panel::tell_if_away(app, &job, report);
        }
        let report = report.unwrap_or_else(|| Report {
            failed: vec![Failure { path: PathBuf::new(), why: t!("Obsidra ran into an unexpected problem. Check the files before you try again.").into(), denied: false, no_trash: false }],
            ..Report::default()
        });
        if let Some(window) = weak.upgrade() {
            done(&window, report);
        }
    });
}

/// Paths that can be undone before older work is forgotten.
const MOST_STEPS: usize = 300_000;

struct Entered {
    id: u64,
    undo: Undo,
    /// Seconds since 1970.
    when: i64,
    /// Done by the helper that runs as root, so only that can turn it back.
    admin: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Stack {
    Undo,
    Redo,
}

thread_local! {
    /// Shared by all windows: a file moved in one can be brought back in another. By `Stack`.
    static STACKS: RefCell<[Vec<Entered>; 2]> = const { RefCell::new([vec![], vec![]]) };
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

impl Stack {
    fn with<R>(self, f: impl FnOnce(&mut Vec<Entered>) -> R) -> R {
        STACKS.with_borrow_mut(|s| f(&mut s[self as usize]))
    }

    fn push(self, undo: Undo, admin: bool) -> u64 {
        let id = NEXT.replace(NEXT.get() + 1);
        self.with(|s| {
            s.push(Entered { id, undo, when: glib::real_time() / 1_000_000, admin });
            // Moving a hundred thousand files a few times is all right to keep, a hundred times is not.
            let mut steps = 0;
            let kept = s.iter().rev().take(100).take_while(|e| {
                let fits = steps < MOST_STEPS;
                steps += e.undo.steps.len();
                fits
            }).count();
            s.drain(..s.len() - kept);
        });
        id
    }
}

/// Records what other tools changed (an unpacked archive), so Ctrl+Z covers it too.
pub fn remember(window: &Window, undo: Undo) {
    Stack::Redo.with(Vec::clear);
    let made: Vec<_> = undo.steps.iter().filter_map(|s| if let ops::Step::Made(p) = s { Some(p.clone()) } else { None }).collect();
    Stack::Undo.push(undo, false);
    settle(window, &made, None);
}

/// The same, with a message that has the Undo button.
pub fn told(window: &Window, text: &str, undo: Undo) {
    tell(window, text, undo, &[]);
}

/// The same for new files, which are selected then.
pub fn told_made(window: &Window, text: &str, undo: Undo, made: &[PathBuf]) {
    tell(window, text, undo, made);
}

fn tell(window: &Window, text: &str, undo: Undo, made: &[PathBuf]) {
    // A drive without a trash keeps nothing to go back to.
    let button = (!undo.steps.is_empty()).then(|| {
        Stack::Redo.with(Vec::clear);
        (t!("Undo"), Stack::Undo, Stack::Undo.push(undo, false))
    });
    settle(window, made, None);
    toast(window, text, button);
}

/// Undoes or redoes the last entry of `stack`, or the one a toast was about, and `more` after that.
fn turn_back(window: &Window, stack: Stack, id: Option<u64>, more: usize) {
    let id = stack.with(|s| match id {
        Some(id) => s.iter().find(|e| e.id == id).map(|e| e.id),
        None => s.last().map(|e| e.id),
    });
    let Some(id) = id else { return };
    // Root has no trash, so taking back a copy it made means deleting that.
    let gone: Vec<PathBuf> = stack.with(|s| s.iter().filter(|e| e.id == id && e.admin).flat_map(|e| &e.undo.steps).filter_map(|s| if let Step::Made(p) = s { Some(p.clone()) } else { None }).collect());
    if gone.is_empty() {
        return turn_back_now(window, stack, id, more);
    }
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        if crate::ui::confirm(&window, &t!("Delete {what} as administrator?", what = what(&gone)), t!("Undoing this deletes what was made. There is no trash for it, so it can not be done again."), t!("Delete permanently")).await {
            turn_back_now(&window, stack, id, more);
        }
    }));
}

fn turn_back_now(window: &Window, stack: Stack, id: u64, more: usize) {
    let entry = stack.with(|s| s.iter().position(|e| e.id == id).map(|at| s.remove(at)));
    let Some(Entered { undo, admin, .. }) = entry else { return };
    windows(window).for_each(|w| w.queue_status());
    let undoing = stack == Stack::Undo;
    let label = undo.label.clone();
    let title = if undoing { t!("Undoing: {label}", label = &label) } else { t!("Redoing: {label}", label = &label) };
    let work = move |control: &Control, ask: &Ask| if admin { admin::report(&wire::Job::Undo(undo.clone()), control, ask).or_left(undo) } else { ops::undo(&undo, control) };
    run_job(window, title, String::new(), false, work, move |window, mut report| {
        if let Some(left) = report.left.take() {
            stack.push(left, admin);
        }
        let other = if undoing { Stack::Redo } else { Stack::Undo };
        let id = report.undo.take().map(|back| other.push(back, admin));
        settle(window, &report.made, None);
        if !report.failed.is_empty() {
            let failed = move |n: usize, what: String| if undoing { tn!("{what} was not undone", "{what} were not undone", n = n, what) } else { tn!("{what} was not done again", "{what} were not done again", n = n, what) };
            show_failures(window, &failed, report);
        } else if report.cancelled {
            toast(window, if undoing { t!("Undo cancelled") } else { t!("Redo cancelled") }, None);
        } else if more > 0 {
            turn_back(window, stack, None, more - 1);
        } else {
            let text = if undoing { t!("Undone: {label}", label) } else { t!("Done again: {label}", label) };
            toast(window, &text, id.map(|id| (if undoing { t!("Redo") } else { t!("Undo") }, other, id)));
        }
    });
}

trait OrLeft {
    /// When nothing was done at all, everything is still to be undone.
    fn or_left(self, undo: Undo) -> Self;
}

impl OrLeft for Report {
    fn or_left(mut self, undo: Undo) -> Self {
        let nothing = self.undo.is_none() && self.left.is_none() && (self.cancelled || self.failed.iter().any(|f| f.path.as_os_str().is_empty()));
        if nothing {
            self.left = Some(undo);
        }
        self
    }
}

/// Someone opened a file they may not read.
pub fn offer_to_edit(window: &Window, file: PathBuf) {
    if window.pane().is_admin() {
        return admin::edit(window, file);
    }
    let dialog = adw::AlertDialog::new(Some(&t!("You may not read {what}", what = what(std::slice::from_ref(&file)))), Some(t!("Its permissions keep you out. An administrator can open a private copy of it, and you decide whether changes are saved back.")));
    dialog.add_responses(&[("cancel", t!("Cancel")), ("open", t!("Open as administrator"))]);
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    dialog.choose(Some(window), gio::Cancellable::NONE, glib::clone!(#[weak] window, move |answer| if answer == "open" {
        admin::edit(&window, file);
    }));
}

/// A plain message that has to be read.
fn say(window: &Window, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("close", t!("Close"))]);
    dialog.present(Some(window));
}

/// Asked once after the start: copies that a crash cut off, and what they left behind.
pub fn offer_unfinished(window: &Window) {
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        for (job, left) in gio::spawn_blocking(queue::unfinished).await.unwrap_or_default() {
            let size = left.iter().map(|l| l.1).sum();
            let transfer = job.transfer.clone();
            let question = if transfer.moving { t!("Moving {what} was interrupted", what = what(&transfer.sources)) } else { t!("Copying {what} was interrupted", what = what(&transfer.sources)) };
            let place = ops::name_of(&transfer.to).to_string_lossy().into_owned();
            let body = t!("Obsidra or the computer stopped before it was done. Unfinished files that take up {size} are still in {place}. The originals are untouched.", size = format::size(size), place);
            let dialog = adw::AlertDialog::new(Some(&question), Some(&body));
            dialog.add_responses(&[("later", t!("Not now")), ("remove", t!("Remove unfinished files")), ("continue", t!("Continue"))]);
            dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
            dialog.set_response_appearance("continue", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("continue"));
            dialog.set_close_response("later");
            let answer = dialog.choose_future(Some(&window)).await;
            if answer == "later" {
                continue;
            }
            let go_on = answer == "continue";
            let cleaned = gio::spawn_blocking(move || job.clean(&left, go_on)).await;
            if let Ok(report) = cleaned
                && let [first, ..] = &report.failed[..]
            {
                say(&window, t!("The unfinished files were not removed"), &first.why);
            } else if go_on {
                start(&window, transfer.request());
            } else {
                toast(&window, t!("The unfinished files are removed"), None);
            }
        }
    }));
}

fn windows(window: &Window) -> impl Iterator<Item = Window> {
    window.application().into_iter().flat_map(|a| a.windows()).filter_map(|w| w.downcast().ok())
}

fn parents<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> impl Iterator<Item = PathBuf> {
    paths.into_iter().filter_map(|p| p.parent().map(Path::to_path_buf))
}

/// The folders these change; None when only the disk knows.
fn touched(requests: &[Request], made: &[PathBuf]) -> Option<HashSet<PathBuf>> {
    let mut all: HashSet<PathBuf> = parents(made).collect();
    for request in requests {
        match request {
            Request::Move { sources, to } => {
                all.extend(parents(sources));
                all.insert(to.clone());
            }
            Request::Copy { to, .. } | Request::Link { to, .. } | Request::RelativeLink { to, .. } | Request::HardLink { to, .. } => _ = all.insert(to.clone()),
            Request::Duplicate(paths) | Request::Trash(paths) | Request::Delete(paths) | Request::Dates { paths, .. } | Request::Songs { files: paths, .. } => all.extend(parents(paths)),
            Request::Rename(pairs) | Request::Sort(pairs) => all.extend(parents(pairs.iter().flat_map(|(a, b)| [a, b]))),
            Request::NewFolder(path) | Request::NewFile { path, .. } | Request::Relink { path, .. } => all.extend(parents([path])),
            Request::Restore(_) | Request::EmptyTrash | Request::Batch(_) => return None,
        }
    }
    Some(all)
}

/// After a change: fresh listings, and undo and redo greyed out or not, in every window.
/// What was made is selected where its folder is open. `touched`: the folders that changed, when they are known.
fn settle(window: &Window, made: &[PathBuf], touched: Option<HashSet<PathBuf>>) {
    for window in windows(window) {
        window.queue_status();
        for pane in window.panes() {
            pane.select_made(made);
            pane.reload_after(touched.as_ref());
        }
    }
}

fn toast(window: &Window, text: &str, button: Option<(&str, Stack, u64)>) {
    let toast = adw::Toast::builder().title(text).use_markup(false).build();
    if let Some((label, stack, id)) = button {
        toast.set_button_label(Some(label));
        toast.connect_button_clicked(glib::clone!(#[weak] window, move |_| turn_back(&window, stack, Some(id), 0)));
    }
    window.show_toast(toast);
}

/// `failed`: the sentence for so many items and what they are called.
fn show_failures(window: &Window, failed: &dyn Fn(usize, String) -> String, report: Report) {
    let not = |path: &Path| if path.as_os_str().is_empty() { t!("Something went wrong").to_string() } else { failed(1, what(&[path.to_owned()])) };
    let dialog = adw::AlertDialog::new(None, None);
    match report.failed.as_slice() {
        [one] => {
            dialog.set_heading(Some(&not(&one.path)));
            dialog.set_body(&one.why);
        }
        many => {
            dialog.set_heading(Some(&failed(many.len(), tn!("{n} item", "{n} items", n = many.len()))));
            if !report.made.is_empty() {
                dialog.set_body(t!("Everything else is done."));
            }
            let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["ops-failures"]).build();
            for failure in many.iter().take(200) {
                let row = gtk::Box::new(gtk::Orientation::Vertical, 2);
                row.append(&parts::label(&ops::name_of(&failure.path).to_string_lossy(), &["heading"]));
                row.append(&gtk::Label::builder().label(&failure.why).xalign(0.0).wrap(true).css_classes(["soft"]).build());
                row.set_tooltip_text(Some(&failure.path.to_string_lossy()));
                list.append(&row);
            }
            if many.len() > 200 {
                list.append(&parts::label(&tn!("and {n} more", "and {n} more", n = many.len() - 200), &["soft"]));
            }
            let scroll = gtk::ScrolledWindow::builder().child(&list).propagate_natural_height(true).max_content_height(300).hscrollbar_policy(gtk::PolicyType::Never).build();
            scroll.add_css_class("ops-slab");
            dialog.set_extra_child(Some(&scroll));
        }
    }
    dialog.add_responses(&[("close", t!("Close"))]);
    let denied = !window.pane().is_admin() && report.failed.iter().any(|f| f.denied);
    let as_admin: Vec<Request> = report.retry.iter().filter(|r| denied && !matches!(r, Request::Trash(_) | Request::Restore(_) | Request::EmptyTrash | Request::Link { .. } | Request::RelativeLink { .. } | Request::HardLink { .. })).cloned().collect();
    let trashless: Vec<PathBuf> = report.failed.iter().filter(|f| denied && f.denied && report.retry.iter().any(|r| matches!(r, Request::Trash(_)))).map(|f| f.path.clone()).collect();
    let no_trash: Vec<PathBuf> = report.failed.iter().filter(|f| f.no_trash).map(|f| f.path.clone()).collect();
    if !no_trash.is_empty() {
        dialog.add_response("delete", t!("Delete permanently"));
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    } else if !report.retry.is_empty() && as_admin.is_empty() && trashless.is_empty() {
        dialog.add_response("again", t!("Try again"));
        dialog.set_response_appearance("again", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("again"));
    }
    if !as_admin.is_empty() {
        dialog.add_response("admin", t!("Continue as administrator"));
        dialog.set_response_appearance("admin", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("admin"));
    } else if !trashless.is_empty() {
        dialog.add_response("admin-delete", t!("Delete as administrator"));
        dialog.set_response_appearance("admin-delete", adw::ResponseAppearance::Destructive);
    }
    dialog.choose(Some(window), gio::Cancellable::NONE, glib::clone!(#[weak] window, move |answer| match answer.as_str() {
        "admin" => go(&window, as_admin, true),
        "admin-delete" => _ = glib::spawn_future_local(async move {
            if crate::ui::confirm(&window, &t!("Delete {what} as administrator?", what = what(&trashless)), t!("There is no trash for this, so it can not be undone. Deleting files of the system can stop it from working."), t!("Delete permanently")).await {
                go(&window, vec![Request::Delete(trashless)], true);
            }
        }),
        "again" => go(&window, report.retry, false),
        // The button named the consequence, so there is no second question.
        "delete" => go(&window, vec![Request::Delete(no_trash)], false),
        _ => {}
    }));
}

/// Asks for the name of a new folder or file.
fn ask_name(window: &Window, folder: bool) {
    ask_new_item(window, folder, if folder { t!("New folder") } else { t!("New file.txt") }, "");
}

/// The same for a file that begins with something.
pub fn ask_new(window: &Window, name: &str, contents: &'static str) {
    ask_new_item(window, false, name, contents);
}

/// The name is filled in with one that is free.
fn ask_new_item(window: &Window, folder: bool, name: &str, contents: &'static str) {
    let Some(dir) = new_in(window) else { return };
    let packed = if let Location::Archive { file, .. } = window.pane().location() { Some(file) } else { None };
    let name = name.to_owned();
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let first = dir.join(name);
        let there = move |path: &Path| match &packed {
            Some(file) => path.strip_prefix(file).is_ok_and(|inner| obsidra_core::archive::holds(file, inner)),
            None => std::fs::symlink_metadata(path).is_ok(),
        };
        let look = there.clone();
        let path = gio::spawn_blocking(move || if look(&first) { names::free(&first, folder, false, look) } else { first }).await;
        let taken = move |path: PathBuf| {
            let there = there.clone();
            gio::spawn_blocking(move || there(&path))
        };
        let Ok(path) = path else { return };
        let name = ops::name_of(&path).to_string_lossy().into_owned();
        let entry = gtk::Entry::builder().text(&name).activates_default(true).build();
        entry.update_property(&[gtk::accessible::Property::Label(t!("Name"))]);
        let problem = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["ops-problem", "caption"]).build();
        // The line keeps its height, so the dialog does not jump while typing.
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        body.append(&entry);
        body.append(&problem);
        let place = ops::name_of(&dir).to_string_lossy().into_owned();
        let dialog = adw::AlertDialog::new(Some(if folder { t!("New folder") } else { t!("New file") }), Some(&t!("In {place}", place)));
        dialog.set_extra_child(Some(&body));
        dialog.add_responses(&[("cancel", t!("Cancel")), ("create", t!("Create"))]);
        dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("create"));
        entry.connect_changed(glib::clone!(#[weak] dialog, #[weak] problem, #[strong] dir, move |entry| {
            let text = entry.text();
            let show = move |dialog: &adw::AlertDialog, why: Option<&str>| {
                problem.set_label(why.unwrap_or_default());
                dialog.set_response_enabled("create", why.is_none());
            };
            let why = names::problem(std::ffi::OsStr::new(text.trim()));
            show(&dialog, why);
            if why.is_some() {
                return;
            }
            let path = dir.join(text.trim());
            let taken = taken.clone();
            glib::spawn_future_local(glib::clone!(#[weak] entry, async move {
                if taken(path).await.unwrap_or(false) && entry.text() == text {
                    show(&dialog, Some(t!("Something with this name is already here")));
                }
            }));
        }));
        let stem = names::split(std::ffi::OsStr::new(&name), folder).0.len();
        let stem = name[..stem].chars().count() as i32;
        entry.connect_map(move |entry| {
            glib::idle_add_local_once(glib::clone!(#[weak] entry, move || {
                entry.grab_focus();
                entry.select_region(0, stem);
            }));
        });
        if dialog.choose_future(Some(&window)).await == "create" {
            let path = dir.join(entry.text().trim());
            if contents.starts_with("#!") && window.pane().on_disk() && !window.pane().is_admin() {
                let new = path.clone();
                let made = gio::spawn_blocking(move || crate::tools::handy::write_script(&new, contents)).await;
                return match made {
                    Ok(Ok(())) => {
                        let what = what(std::slice::from_ref(&path));
                        toast(&window, &t!("Created {what}", what), None);
                        remember(&window, ops::Undo { label: t!("Create {what}", what), steps: vec![Step::Made(path)] });
                    }
                    Ok(Err(e)) => window.toast(&ops::explain(&e)),
                    Err(_) => window.toast(t!("Something went wrong.")),
                };
            }
            start(&window, if folder { Request::NewFolder(path) } else { Request::NewFile { path, contents: contents.into() } });
        }
    }));
}

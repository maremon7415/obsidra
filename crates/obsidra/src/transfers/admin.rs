//! Asks the helper that runs as root (`obsidra-admin`) to do what the user may not.

use obsidra_core::{lang::tr, t};
use super::Ask;
use crate::pane::Pane;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::admin::{Event, Job, Say, Stamp};
use obsidra_core::ops::{Control, Failure, Report};
use obsidra_core::{Cancel, Entry};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Fixed on purpose: what runs as root is never looked up in PATH or taken from the environment.
const HELPERS: [&str; 2] = ["/usr/lib/obsidra/obsidra-admin", "/usr/local/lib/obsidra/obsidra-admin"];
const PKEXEC: [&str; 2] = ["/usr/bin/pkexec", "/bin/pkexec"];
const POLICY: [&str; 2] = ["/usr/share/polkit-1/actions", "/usr/local/share/polkit-1/actions"];

/// The command that starts the helper, or a sentence about what is missing.
fn command() -> Result<Command, String> {
    // For tests and screenshots, which can not type a password. Not in a released app.
    #[cfg(debug_assertions)]
    if let Some(helper) = std::env::var_os("OBSIDRA_ADMIN_HELPER") {
        return Ok(Command::new(helper));
    }
    let there = |list: &[&str]| list.iter().find(|p| Path::new(p).is_file()).map(|p| p.to_string());
    let pkexec = there(&PKEXEC).ok_or(t!("The program “pkexec” is not installed. It asks for the administrator's password. Install the package “polkit” (on Debian and Ubuntu “pkexec”)."))?;
    let helper = there(&HELPERS).ok_or(t!("The helper program obsidra-admin is not installed. It comes with the packages of Obsidra; install one of those to work as administrator."))?;
    if !POLICY.iter().any(|dir| Path::new(dir).join(format!("{}.policy", crate::APP_ID)).is_file()) {
        return Err(t!("The file {policy}/{app_id}.policy is missing, so the system does not know what Obsidra may ask for. Install Obsidra again.", policy = POLICY[0], app_id = crate::APP_ID));
    }
    let mut command = Command::new(pkexec);
    command.arg("--disable-internal-agent").arg(helper);
    Ok(command)
}

pub enum Trouble {
    /// The password dialog was closed.
    Dismissed,
    Failed(String),
}

/// Runs one job and blocks until it is over; for worker threads.
pub fn talk(job: &Job, control: &Control, ask: &Ask, mut hear: impl FnMut(Event)) -> Result<Report, Trouble> {
    let failed = |text: String| Trouble::Failed(text);
    let mut child = command().map_err(failed)?.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| failed(t!("The administrator helper could not be started: {e}", e)))?;
    let say = Arc::new(Mutex::new(child.stdin.take()));
    let send = |what: &[u8]| {
        if let Some(to) = say.lock().unwrap().as_mut() {
            // When it is gone, the reading below finds out.
            let _ = to.write_all(what).and_then(|()| to.write_all(b"\n")).and_then(|()| to.flush());
        }
    };
    send(&serde_json::to_vec(job).expect("plain data"));
    let over = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (say, over, control) = (say.clone(), over.clone(), control.clone());
        std::thread::spawn(move || {
            let mut paused = false;
            while !over.load(Relaxed) {
                if control.canceller().is_cancelled() {
                    // The end of its input tells the helper to stop and clean up.
                    say.lock().unwrap().take();
                    return;
                }
                if control.is_paused() != paused {
                    paused = !paused;
                    let line = serde_json::to_string(&Say::Pause(paused)).expect("plain data") + "\n";
                    let _ = say.lock().unwrap().as_mut().map(|s| s.write_all(line.as_bytes()));
                }
                std::thread::sleep(Duration::from_millis(60));
            }
        })
    };
    let mut result = None;
    for line in BufReader::new(child.stdout.take().expect("piped")).lines() {
        let Ok(event) = line.map_err(|_| ()).and_then(|l| serde_json::from_str::<Event>(&l).map_err(|_| ())) else { break };
        match event {
            Event::Progress(p) => control.mirror(&p),
            Event::Ask(conflict) => send(&serde_json::to_vec(&Say::Answer(ask(&conflict))).expect("plain data")),
            Event::Done(report) => result = Some(Ok(report)),
            Event::Refused(why) => result = Some(Err(failed(tr(&why).into()))),
            other => hear(other),
        }
    }
    over.store(true, Relaxed);
    say.lock().unwrap().take();
    let mut complaint = String::new();
    let _ = child.stderr.take().expect("piped").take(4096).read_to_string(&mut complaint);
    let status = child.wait();
    let _ = watcher.join();
    result.unwrap_or_else(|| Err(match status.ok().and_then(|s| s.code()) {
        Some(126) => Trouble::Dismissed,
        Some(127) if complaint.contains("agent") => failed(t!("Nothing on this desktop can ask for the administrator's password. Start a polkit agent, for example polkit-kde-agent or polkit-gnome.").into()),
        Some(127) => failed(t!("You were not allowed to work as administrator. The password was wrong too often, or your account is not an administrator.").into()),
        _ => failed(t!("The administrator helper stopped before it was done. Check the files before you try again.").into()),
    }))
}

/// The same for the transfers panel, where everything is a report.
pub fn report(job: &Job, control: &Control, ask: &Ask) -> Report {
    match talk(job, control, ask, drop) {
        Ok(mut report) => {
            // The helper speaks English: root's own settings have no say in the language here.
            report.failed.iter_mut().for_each(|f| f.why = tr(&f.why).into());
            for undo in report.undo.iter_mut().chain(&mut report.left) {
                match job {
                    Job::Do(request) => undo.label = obsidra_core::ops::label(request),
                    Job::Change { paths, .. } => undo.label = t!("Change permissions of {what}", what = super::what(paths)),
                    _ => {}
                }
            }
            report
        }
        Err(Trouble::Dismissed) => Report { cancelled: true, ..Report::default() },
        Err(Trouble::Failed(why)) => Report { failed: vec![Failure { path: PathBuf::new(), why, denied: false, no_trash: false }], ..Report::default() },
    }
}

fn no_questions(_: &obsidra_core::ops::Conflict) -> obsidra_core::ops::Choice {
    obsidra_core::ops::Choice { answer: obsidra_core::ops::Answer::Cancel, for_all: false }
}

/// The rows of a folder only root may read. Blocks.
pub fn rows(dir: &Path, cancel: &Cancel) -> Result<Vec<Entry>, Trouble> {
    let control = Control::default();
    let mut all = vec![];
    talk(&Job::List(dir.into()), &control, &no_questions, |event| if let Event::Rows(some) = event {
        all.extend(some);
    })?;
    if cancel.is_cancelled() { Err(Trouble::Dismissed) } else { Ok(all) }
}

// ---- editing a file of root

/// Copies that are open in an app right now. Not on the disk: this folder lives in memory, only the user
/// can enter it, and logging out empties it.
fn scratch() -> PathBuf {
    glib::user_runtime_dir().join("obsidra-edit").join(std::process::id().to_string())
}

/// Copies whose changes were not saved back.
struct Copy {
    dir: PathBuf,
    changed: Rc<Cell<bool>>,
    _monitor: gio::FileMonitor,
}

thread_local!(static COPIES: RefCell<Vec<Copy>> = const { RefCell::new(vec![]) });

/// At the end of the app. What was not saved back stays until the user logs out.
pub fn forget_copies() {
    COPIES.with_borrow_mut(|all| all.drain(..).filter(|c| !c.changed.get()).for_each(|c| _ = std::fs::remove_dir_all(&c.dir)));
    let _ = std::fs::remove_dir(scratch());
}

/// Opens a private copy of `file` in the user's own app, and offers to put it back whenever it is saved.
pub fn edit(window: &Window, file: PathBuf) {
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let asked = file.clone();
        let read = gio::spawn_blocking(move || {
            use std::os::unix::fs::DirBuilderExt;
            let name = asked.file_name().unwrap_or_default().to_owned();
            let failed = |e: std::io::Error| Trouble::Failed(t!("There is no private folder to work in: {e}", e));
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(scratch()).map_err(failed)?;
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = scratch().join(NEXT.fetch_add(1, Relaxed).to_string());
            std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(failed)?;
            let copy = dir.join(name);
            let mut seen = None;
            let done = talk(&Job::Read { file: asked, copy: copy.clone() }, &Control::default(), &no_questions, |event| if let Event::Stamp(stamp) = event {
                seen = Some(stamp);
            });
            if done.is_err() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            done.map(|_| (dir, copy, seen))
        })
        .await;
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match read {
            Ok(Ok((dir, copy, Some(seen)))) => follow(&window, file, dir, copy, seen),
            Ok(Err(Trouble::Dismissed)) => {}
            Ok(Err(Trouble::Failed(why))) => super::say(&window, &t!("“{name}” was not opened", name), &why),
            _ => super::say(&window, &t!("“{name}” was not opened", name), t!("The administrator helper gave no answer. Try again.")),
        }
    }));
}

fn stamp(path: &Path) -> Option<Stamp> {
    std::fs::metadata(path).ok().map(|m| Stamp::from(&m))
}

fn follow(window: &Window, file: PathBuf, dir: PathBuf, copy: PathBuf, seen: Stamp) {
    // The folder and not the file: most editors write a new file and give it the old name.
    let Ok(monitor) = gio::File::for_path(&dir).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else { return };
    let changed = Rc::new(Cell::new(false));
    let (seen, last, busy) = (Rc::new(Cell::new(seen)), Rc::new(Cell::new(stamp(&copy))), Rc::new(Cell::new(false)));
    let app = window.application().and_downcast::<adw::Application>();
    monitor.connect_changed(glib::clone!(#[strong] changed, #[strong] copy, move |_, _, _, _| {
        if busy.replace(true) {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[strong] app, #[strong] file, #[strong] copy, #[strong] seen, #[strong] last, #[strong] busy, #[strong] changed, async move {
            // Until the editor is done with it.
            loop {
                glib::timeout_future(Duration::from_millis(400)).await;
                let path = copy.clone();
                let now = gio::spawn_blocking(move || stamp(&path)).await.ok().flatten();
                if now.is_none() || now == last.get() {
                    break;
                }
                last.set(now);
                changed.set(true);
                let Some(app) = &app else { break };
                // The window it was opened from may be closed by now.
                let window = crate::working_window(app, file.parent().unwrap_or(Path::new("/")));
                let on = crate::viewer::window_of(&copy).unwrap_or_else(|| window.clone().upcast());
                if ask_to_save(&on, &file).await {
                    save(&window, &file, &copy, &seen, &changed).await;
                }
            }
            busy.set(false);
        }));
    }));
    COPIES.with_borrow_mut(|all| all.push(Copy { dir, changed, _monitor: monitor }));
    crate::pane::open_copy(window, &copy);
    window.toast(t!("This is a private copy. You are asked before it replaces the original."));
}

async fn ask_to_save(window: &gtk::Window, file: &Path) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let dialog = adw::AlertDialog::new(Some(&t!("Save “{name}” as administrator?", name)), Some(&t!("You changed your copy. Saving replaces {file} for everyone who uses this computer.", file = file.display())));
    dialog.add_responses(&[("no", t!("Not now")), ("yes", t!("Save as administrator"))]);
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    dialog.set_close_response("no");
    window.present();
    dialog.choose_future(Some(window)).await == "yes"
}

async fn save(window: &Window, file: &Path, copy: &Path, seen: &Cell<Stamp>, changed: &Cell<bool>) {
    let job = Job::Write { copy: copy.into(), file: file.into(), seen: seen.get() };
    let done = gio::spawn_blocking(move || {
        let mut stamp = None;
        talk(&job, &Control::default(), &no_questions, |event| if let Event::Stamp(s) = event {
            stamp = Some(s);
        })
        .map(|_| stamp)
    })
    .await;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    match done {
        Ok(Ok(Some(new))) => {
            seen.set(new);
            changed.set(false);
            let on = crate::viewer::window_of(copy).unwrap_or_else(|| window.clone().upcast());
            crate::viewer::tell(&on, &t!("Saved “{name}” as administrator", name));
            window.panes().iter().for_each(Pane::reload);
        }
        Ok(Err(Trouble::Dismissed)) => window.toast(t!("Not saved. Your copy is still open.")),
        Ok(Err(Trouble::Failed(why))) => super::say(window, &t!("“{name}” was not saved", name), &t!("{why}\n\nYour version is in {copy}", why, copy = copy.display())),
        _ => super::say(window, &t!("“{name}” was not saved", name), &t!("The administrator helper gave no answer.\n\nYour version is in {copy}", copy = copy.display())),
    }
}

/// By the permission bits: whether opening `entry` in the usual way would end in "read only" or not at all.
pub fn is_foreign(entry: &Entry) -> bool {
    // SAFETY: always succeeds.
    let me = unsafe { libc::geteuid() };
    me != 0 && entry.uid != me && entry.mode & 0o002 == 0
}

/// "Open as administrator": a file as a private copy, a folder in the pane.
pub fn open(window: &Window) {
    let pane = window.pane();
    match pane.one_selected() {
        Some(e) if !e.is_dir() => edit(window, e.path()),
        Some(e) => pane.navigate_as_admin(&e.path()),
        None => if let Some(dir) = pane.location().folder() {
            pane.navigate_as_admin(dir);
        }
    }
}

pub fn can_open(window: &Window) -> bool {
    let pane = window.pane();
    match pane.one_selected() {
        Some(e) => pane.on_disk() && !e.broken && if e.is_dir() { !pane.is_admin() } else { pane.is_admin() || is_foreign(&e) },
        None => pane.selected_count() == 0 && pane.location().folder().is_some() && !pane.is_admin(),
    }
}


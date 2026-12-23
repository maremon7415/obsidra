//! Changing the archive a pane is in. File operations whose paths lead into an archive come here
//! from `transfers::start`, so pasting, dropping, renaming and deleting need no code of their own.

use obsidra_core::{t, tn};
use super::extract::{self, Wanted};
use super::{job, short};
use crate::clipboard;
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::archive::{self, Change, Clash, Locked};
use obsidra_core::ops::{self, Answer, Choice, Control, Request, Undo};
use obsidra_core::Location;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// The folder on screen when it is inside an archive that can be changed, as "<archive>/<folder>".
pub fn folder(window: &Window) -> Option<PathBuf> {
    folder_at(window.pane().location())
}

pub fn folder_at(at: Location) -> Option<PathBuf> {
    match at {
        Location::Archive { file, inner } if archive::may_change(&file) => Some(if inner.as_os_str().is_empty() { file } else { file.join(inner) }),
        _ => None,
    }
}

/// The open archive that `path` is in, and where in it. No file on disk has such a path.
fn split(window: &Window, path: &Path) -> Option<(PathBuf, PathBuf)> {
    let windows = window.application().map(|a| a.windows()).unwrap_or_default();
    let panes = windows.into_iter().filter_map(|w| w.downcast::<Window>().ok()).flat_map(|w| w.panes());
    let open = panes.filter_map(|p| if let Location::Archive { file, .. } = p.location() { Some(file) } else { None });
    let file = open.filter(|f| path.starts_with(f)).max_by_key(|f| f.as_os_str().len())?;
    let inner = path.strip_prefix(&file).ok()?.to_owned();
    Some((file, inner))
}

fn name(path: &Path) -> String {
    ops::name_of(path).to_string_lossy().into_owned()
}

fn what(paths: &[PathBuf]) -> String {
    match paths {
        [one] => format!("\u{201c}{}\u{201d}", name(one)),
        many => tn!("{n} item", "{n} items", n = many.len()),
    }
}

/// Whether the request is about real files only. If not, it is done here.
pub fn take(window: &Window, request: &Request) -> bool {
    let within = |path: &Path| split(window, path).filter(|(_, inner)| !inner.as_os_str().is_empty());
    let inner = |paths: &[PathBuf]| -> Vec<PathBuf> { paths.iter().filter_map(|p| within(p)).map(|(_, i)| i).collect() };
    match request {
        Request::Copy { sources, to } | Request::Move { sources, to } => {
            let moving = matches!(request, Request::Move { .. });
            match (sources.first().and_then(|p| within(p)), split(window, to)) {
                (None, None) => return false,
                (Some((file, _)), None) => extract::members(window, Wanted { file, members: Some(inner(sources)) }, to.clone()),
                (None, Some((file, into))) => add(window, file, sources.clone(), into, moving),
                (Some((from, _)), Some((file, into))) if moving && from == file => {
                    let pairs: Vec<_> = inner(sources).into_iter().map(|p| (p.clone(), into.join(p.file_name().unwrap_or_default()))).collect();
                    let made = pairs.iter().map(|(_, to)| file.join(to)).collect();
                    let what = what(sources);
                    Work { file, change: Change::Rename(pairs), doing: t!("Moving {what}", what), done: t!("Moved {what}", what), undo: t!("Move {what}", what), made, originals: vec![] }.start(window);
                }
                (Some((from, _)), Some((file, into))) => take_out(window, from, inner(sources), move |window, copies| add(window, file, copies, into, false)),
            }
        }
        Request::Duplicate(sources) => {
            let Some((file, one)) = sources.first().and_then(|p| within(p)) else { return false };
            let into = one.parent().map(Path::to_owned).unwrap_or_default();
            take_out(window, file.clone(), inner(sources), move |window, copies| put(window, file, copies, into, Clash::KeepBoth, vec![]));
        }
        Request::Link { sources, to } | Request::RelativeLink { sources, to } | Request::HardLink { sources, to } => {
            if sources.first().and_then(|p| within(p)).is_none() && split(window, to).is_none() {
                return false;
            }
            window.toast(t!("Links to files can't be made in or out of an archive"));
        }
        Request::Trash(paths) | Request::Delete(paths) => {
            let Some((file, _)) = paths.first().and_then(|p| within(p)) else { return false };
            let what = what(paths);
            let done = t!("Removed {what} from {file}", what, file = name(&file));
            Work { change: Change::Remove(inner(paths)), doing: t!("Removing {what}", what), done, undo: t!("Remove {what}", what), made: vec![], originals: vec![], file }.start(window);
        }
        Request::Rename(pairs) => {
            let Some((file, _)) = pairs.first().and_then(|p| within(&p.0)) else { return false };
            let what = what(&pairs.iter().map(|p| p.0.clone()).collect::<Vec<_>>());
            let inside = pairs.iter().filter_map(|(a, b)| Some((a.strip_prefix(&file).ok()?.into(), b.strip_prefix(&file).ok()?.into()))).collect();
            Work { file, change: Change::Rename(inside), doing: t!("Renaming {what}", what), done: t!("Renamed {what}", what), undo: t!("Rename {what}", what), made: pairs.iter().map(|p| p.1.clone()).collect(), originals: vec![] }.start(window);
        }
        Request::NewFolder(path) => {
            let Some((file, inner)) = within(path) else { return false };
            let what = what(std::slice::from_ref(path));
            Work { file, change: Change::NewFolder(inner), doing: t!("Creating {what}", what), done: t!("Created {what}", what), undo: t!("Create {what}", what), made: vec![path.clone()], originals: vec![] }.start(window);
        }
        Request::NewFile { path, contents } => {
            let Some((file, inner)) = within(path) else { return false };
            let (contents, new) = (contents.clone(), name(path));
            glib::spawn_future_local(glib::clone!(#[weak] window, async move {
                let made = gio::spawn_blocking(move || archive::cache_file(&new, &contents)).await;
                let into = inner.parent().map(Path::to_owned).unwrap_or_default();
                match made {
                    Ok(Ok(copy)) => put(&window, file, vec![copy], into, Clash::KeepBoth, vec![]),
                    Ok(Err(e)) => job::failed(&window, t!("The file was not created"), &e),
                    Err(_) => {}
                }
            }));
        }
        // A batch comes from comparing two folders on disk.
        Request::Restore(_) | Request::EmptyTrash | Request::Sort(_) | Request::Dates { .. } | Request::Relink { .. } | Request::Songs { .. } | Request::Batch(_) => return false,
    }
    true
}

/// Asks what to do about names that are taken, then puts the files in.
fn add(window: &Window, file: PathBuf, sources: Vec<PathBuf>, into: PathBuf, moving: bool) {
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let (f, s, i) = (file.clone(), sources.clone(), into.clone());
        // An archive that can't be read says so when the work starts.
        let taken = gio::spawn_blocking(move || archive::clashes(&f, &s, &i)).await.ok().and_then(Result::ok).unwrap_or_default();
        let clash = match &taken[..] {
            [] => Clash::Refuse,
            names => {
                let paths: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
                let heading = if names.len() == 1 { t!("{what} is already in this archive", what = what(&paths)) } else { t!("{what} are already in this archive", what = what(&paths)) };
                let dialog = adw::AlertDialog::new(Some(&heading), Some(t!("Replacing merges folders. Keeping both gives the new ones a number.")));
                dialog.add_responses(&[("cancel", t!("Cancel")), ("both", t!("Keep both")), ("replace", t!("Replace"))]);
                dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("both"));
                match dialog.choose_future(Some(&window)).await.as_str() {
                    "both" => Clash::KeepBoth,
                    "replace" => Clash::Replace,
                    _ => return,
                }
            }
        };
        let originals = if moving { sources.clone() } else { vec![] };
        put(&window, file, sources, into, clash, originals);
    }));
}

fn put(window: &Window, file: PathBuf, sources: Vec<PathBuf>, into: PathBuf, clash: Clash, originals: Vec<PathBuf>) {
    let what = what(&sources);
    // A copy beside the old one gets its number while it is written, and the old one is not what was made.
    let named = if matches!(clash, Clash::KeepBoth) { &[][..] } else { &sources[..] };
    let made = named.iter().map(|s| file.join(&into).join(s.file_name().unwrap_or_default())).collect();
    let done = t!("Added {what} to {file}", what, file = name(&file));
    Work { change: Change::Add { sources, into, clash }, doing: t!("Adding {what}", what), done, undo: t!("Add {what}", what), made, originals, file }.start(window);
}

/// One change to an archive, with the words for it.
#[derive(Clone)]
struct Work {
    file: PathBuf,
    change: Change,
    doing: String,
    done: String,
    undo: String,
    /// To be selected afterwards.
    made: Vec<PathBuf>,
    /// Files that were moved in: they go to the trash once the archive is safe.
    originals: Vec<PathBuf>,
}

impl Work {
    fn start(self, window: &Window) {
        if !archive::may_change(&self.file) {
            return window.toast(&t!("{file} can only be read. Convert it to zip or 7z to change it.", file = name(&self.file)));
        }
        let (file, change, originals) = (self.file.clone(), self.change.clone(), self.originals.clone());
        let work = move |cancel: &obsidra_core::Cancel, tell: archive::OnProgress| {
            let mut steps = archive::change(&file, &change, cancel, tell)?;
            let mut left = 0;
            if !originals.is_empty() {
                let cancel = |_: &ops::Conflict| Choice { answer: Answer::Cancel, for_all: false };
                let report = ops::run(&Request::Trash(originals), &Control::default(), &cancel);
                left = report.failed.len();
                steps.extend(report.undo.into_iter().flat_map(|u| u.steps));
            }
            Ok((steps, left))
        };
        job::start(window, self.doing.clone(), t!("In {file}", file = short(&self.file)), work, move |window, done| match done {
            Ok((steps, left)) => {
                window.panes().iter().for_each(|p| p.select_made(&self.made));
                let mut text = self.done;
                if left > 0 {
                    text += t!(". The originals could not be moved to the trash, so they are still there.");
                }
                transfers::told(window, &text, Undo { label: self.undo, steps });
            }
            Err(e) if e.is::<Locked>() => {
                let file = self.file.clone();
                extract::ask_password(window, &file, move |window| self.start(window));
            }
            Err(e) => job::failed(window, t!("The archive was not changed"), &e),
        });
    }
}

/// Unpacks members to a private folder and hands over the copies.
fn take_out(window: &Window, file: PathBuf, members: Vec<PathBuf>, then: impl FnOnce(&Window, Vec<PathBuf>) + 'static) {
    let (from, wanted) = (file.clone(), members.clone());
    let title = t!("Copying {what}", what = what(&members));
    job::start(window, title, t!("From {file}", file = short(&file)), move |cancel, tell| archive::take_out(&from, &wanted, cancel, tell), move |window, done| match done {
        Ok(copies) => then(window, copies),
        Err(e) if e.is::<Locked>() => extract::ask_password(window, &file.clone(), move |window| take_out(window, file, members, then)),
        Err(e) => job::failed(window, t!("Nothing was copied"), &e),
    });
}

/// Ctrl+C inside an archive: copies outside of it go on the clipboard.
pub fn copy(window: &Window) {
    let Location::Archive { file, inner } = window.pane().location() else { return };
    let members: Vec<_> = window.pane().selected().iter().map(|e| inner.join(&e.name)).collect();
    take_out(window, file, members, |window, copies| {
        clipboard::set_files(&copies, false);
        window.toast(&t!("Copied {what}", what = what(&copies)));
    });
}

// ---- opened copies that change

struct Watched {
    copy: PathBuf,
    _monitor: gio::FileMonitor,
}

thread_local! {
    static WATCHED: RefCell<Vec<Watched>> = const { RefCell::new(vec![]) };
}

type Stamp = Option<(std::time::SystemTime, u64)>;

/// Offers to put an opened copy back whenever another program has saved it.
pub fn watch(window: &Window, file: &Path, member: &Path, copy: &Path) {
    if !archive::may_change(file) || WATCHED.with_borrow(|w| w.iter().any(|w| w.copy == copy)) {
        return;
    }
    let Ok(monitor) = gio::File::for_path(copy).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) else { return };
    let app = window.application();
    let stamp = |path: PathBuf| gio::spawn_blocking(move || -> Stamp { std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len()))) });
    let (seen, waiting, asking) = (Rc::new(Cell::new(None::<Stamp>)), Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    glib::spawn_future_local(glib::clone!(#[strong] seen, #[to_owned] copy, async move { seen.set(stamp(copy).await.ok()) }));
    let (file, member, path) = (file.to_owned(), member.to_owned(), copy.to_owned());
    monitor.connect_changed(move |_, _, _, _| {
        // Editors save in several steps; the last one counts.
        if waiting.replace(true) {
            return;
        }
        let (app, file, member, path) = (app.clone(), file.clone(), member.clone(), path.clone());
        glib::spawn_future_local(glib::clone!(#[strong] seen, #[strong] waiting, #[strong] asking, async move {
            glib::timeout_future(Duration::from_millis(900)).await;
            waiting.set(false);
            let now = stamp(path.clone()).await.ok();
            // Gone for a moment, or only looked at.
            if now.is_none_or(|n| n.is_none()) || seen.replace(now) == now || asking.get() {
                return;
            }
            let Some(app) = app.and_downcast::<adw::Application>() else { return };
            let Some(on) = crate::viewer::window_of(&path).or_else(|| app.active_window()) else { return };
            on.present();
            asking.set(true);
            let what = what(std::slice::from_ref(&path));
            let dialog = adw::AlertDialog::new(Some(&t!("{what} was changed", what)), Some(&t!("It was opened from {file}. Save the new version into the archive?", file = name(&file))));
            dialog.add_responses(&[("no", t!("Not now")), ("yes", t!("Save into archive"))]);
            dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("yes"));
            let answer = dialog.choose_future(Some(&on)).await;
            asking.set(false);
            if answer == "yes" {
                let window = crate::working_window(&app, file.parent().unwrap_or(Path::new("/")));
                let (done, undo) = (t!("Saved {what} into {file}", what, file = name(&file)), t!("Save {what}", what));
                Work { file, change: Change::Update { member, with: path }, doing: t!("Saving {what}", what), done, undo, made: vec![], originals: vec![] }.start(&window);
            }
        }));
    });
    WATCHED.with_borrow_mut(|w| w.push(Watched { copy: copy.to_owned(), _monitor: monitor }));
}

// ---- dragging out

mod imp {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;

    #[derive(Default)]
    pub struct Packed {
        pub window: glib::WeakRef<Window>,
        pub file: RefCell<PathBuf>,
        pub members: RefCell<Vec<PathBuf>>,
        /// The copies, once they are made. The channel closes at that moment, whether it worked or not.
        pub copies: Rc<RefCell<Vec<PathBuf>>>,
        pub coming: RefCell<Option<async_channel::Receiver<()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Packed {
        const NAME: &'static str = "ObsidraPacked";
        type Type = super::Packed;
        type ParentType = gdk::ContentProvider;
    }

    impl ObjectImpl for Packed {}

    impl ContentProviderImpl for Packed {
        fn formats(&self) -> gdk::ContentFormats {
            gdk::ContentFormatsBuilder::new().add_type(gdk::FileList::static_type()).add_mime_type("text/uri-list").build()
        }

        /// Only drops in this app ask for the value. They get the paths in the archive, which `take` understands.
        fn value(&self, kind: glib::Type) -> Result<glib::Value, glib::Error> {
            if kind != gdk::FileList::static_type() {
                return Err(glib::Error::new(gio::IOErrorEnum::NotSupported, t!("Only files")));
            }
            let file = self.file.borrow();
            let files: Vec<_> = self.members.borrow().iter().map(|m| gio::File::for_path(file.join(m))).collect();
            Ok(gdk::FileList::from_array(&files).to_value())
        }

        /// Other apps get copies, which are made when the first one asks.
        fn write_mime_type_future(&self, _: &str, stream: &gio::OutputStream, priority: glib::Priority) -> Pin<Box<dyn Future<Output = Result<(), glib::Error>> + 'static>> {
            if self.coming.borrow().is_none() {
                let (tx, rx) = async_channel::bounded::<()>(1);
                self.coming.replace(Some(rx));
                if let Some(window) = self.window.upgrade() {
                    let copies = self.copies.clone();
                    super::take_out(&window, self.file.borrow().clone(), self.members.borrow().clone(), move |_, made| {
                        copies.replace(made);
                        drop(tx);
                    });
                }
            }
            let (ready, copies, stream) = (self.coming.borrow().clone().expect("set above"), self.copies.clone(), stream.clone());
            Box::pin(async move {
                let _ = ready.recv().await;
                let list: String = copies.borrow().iter().map(|p| format!("{}\r\n", gio::File::for_path(p).uri())).collect();
                if list.is_empty() {
                    return Err(glib::Error::new(gio::IOErrorEnum::Cancelled, t!("The files were not unpacked")));
                }
                stream.write_all_future(list.into_bytes(), priority).await.map(drop).map_err(|(_, e)| e)
            })
        }
    }
}

glib::wrapper! {
    /// Members of an archive on their way out of the window.
    pub struct Packed(ObjectSubclass<imp::Packed>) @extends gdk::ContentProvider;
}

pub fn dragged(window: &Window) -> Option<gdk::ContentProvider> {
    let Location::Archive { file, inner } = window.pane().location() else { return None };
    let packed: Packed = glib::Object::new();
    packed.imp().window.set(Some(window));
    packed.imp().file.replace(file);
    packed.imp().members.replace(window.pane().selected().iter().map(|e| inner.join(&e.name)).collect());
    Some(packed.upcast())
}

//! What a listing knows beyond names and dates: the text of the columns, the order and groups that
//! follow from it, and the sizes of folders. Everything slow happens on worker threads.

use obsidra_core::{lang::tr, t, tn};
use super::{Column, Pane, columns, folder_name};
use crate::icons::{self, Icon};
use crate::settings::{self, ViewMode};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use obsidra_core::group::{self, Calendar, Group, GroupBy};
use obsidra_core::meta::{self, Medium, Need};
use obsidra_core::ops::info::owner_name;
use obsidra_core::sort::{self, Sort, SortBy, Value};
use obsidra_core::{Cancel, Entry, Location, format, tags, usage};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// Folder, its date when it was measured, and what it holds.
// shortcut: a change deeper inside leaves the date alone, so the size is old until F5 or a new measurement.
static SIZES: LazyLock<Mutex<HashMap<PathBuf, (i64, u64)>>> = LazyLock::new(Default::default);

/// The size of a file, or of a folder that was measured since it last changed.
fn size_of(entry: &Entry) -> Option<u64> {
    if !entry.is_dir() {
        return Some(entry.size);
    }
    let sizes = SIZES.lock().unwrap();
    if sizes.is_empty() { None } else { sizes.get(&entry.path()).filter(|s| s.0 == entry.modified).map(|s| s.1) }
}

type Names = HashMap<(u32, bool), Box<str>>;
static NAMES: LazyLock<Mutex<Names>> = LazyLock::new(Default::default);

fn known_owner(id: u32, group: bool) -> Option<Box<str>> {
    NAMES.lock().unwrap().get(&(id, group)).cloned()
}

pub fn owner(id: u32, group: bool) -> Box<str> {
    if let Some(known) = known_owner(id, group) {
        return known;
    }
    // Asked without the lock: on some networks a name takes a while.
    let name: Box<str> = owner_name(id, group).into();
    NAMES.lock().unwrap().insert((id, group), name.clone());
    name
}

/// "rwxr-xr--", as `ls` writes it.
pub fn permissions(mode: u32) -> String {
    let mut out: Vec<u8> = (0..9).map(|i| if mode >> (8 - i) & 1 == 1 { b"rwx"[i % 3] } else { b'-' }).collect();
    for (bit, at, set, bare) in [(0o4000, 2, b's', b'S'), (0o2000, 5, b's', b'S'), (0o1000, 8, b't', b'T')] {
        if mode & bit != 0 {
            out[at] = if out[at] == b'-' { bare } else { set };
        }
    }
    String::from_utf8(out).expect("plain letters")
}

fn named(tags: &[u8]) -> String {
    tags.iter().map(|&t| tr(tags::TAGS[usize::from(t)])).collect::<Vec<_>>().join(", ")
}

/// "★★★½☆"
pub fn stars(halves: Option<u8>) -> String {
    let Some(n) = halves.map(usize::from) else { return String::new() };
    format!("{}{}{}", "★".repeat(n / 2), if n % 2 == 1 { "½" } else { "" }, "☆".repeat(5 - n.div_ceil(2)))
}

/// The columns that say the same wherever they are shown.
fn told(column: Column, entry: &Entry, date: &dyn Fn(i64) -> String) -> String {
    let date = |at: Option<i64>| at.map(date).unwrap_or_default();
    let words = |t: &Option<Box<str>>| t.as_deref().unwrap_or_default().to_owned();
    match column {
        Column::Created => date(entry.created),
        Column::Permissions => permissions(entry.mode),
        Column::Owner => owner(entry.uid, false).into(),
        Column::Group => owner(entry.gid, true).into(),
        Column::Extension => entry.extension(),
        _ => {
            let Some(m) = meta::known(entry, column.need()) else { return String::new() };
            match column {
                Column::Opened => date(m.opened),
                Column::Items => m.items.map(|n| n.to_string()).unwrap_or_default(),
                Column::Target => words(&m.target),
                Column::Dimensions => m.pixels.map(|(w, h)| format!("{w} \u{d7} {h}")).unwrap_or_default(),
                Column::Taken => date(m.taken),
                Column::Camera => words(&m.camera),
                Column::Duration => m.seconds.map(meta::length).unwrap_or_default(),
                Column::Title => words(&m.title),
                Column::Artist => words(&m.artist),
                Column::Album => words(&m.album),
                Column::Rating => stars(m.notes.stars),
                // A column is one line.
                Column::Comment => m.notes.comment.as_deref().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" "),
                _ => String::new(),
            }
        }
    }
}

/// A column in a list that is written to a file: whole dates, and bytes when `exact`.
pub fn written(column: Column, entry: &Entry, root: Option<&Path>, exact: bool) -> String {
    match column {
        Column::Folder => folder_name(&entry.dir, root),
        Column::Modified => format::stamp(entry.modified),
        Column::Kind => icons::file_type(entry).label.to_string(),
        Column::Size => size_of(entry).map(|s| if exact { s.to_string() } else { format::size(s) }).unwrap_or_default(),
        Column::Tags => named(&tags::of(&entry.path())),
        _ => told(column, entry, &format::stamp),
    }
}

/// How a listing is put in order. Made on the interface thread, used on a worker.
#[derive(Clone)]
pub struct Order {
    pub sort: Sort,
    pub group: GroupBy,
    /// Pictures and films only, by the day they were taken.
    pub photos: bool,
    /// Folders are named from here on.
    pub root: Option<PathBuf>,
}

impl Order {
    pub fn need(&self) -> Need {
        columns::need_for(self.sort.by)
    }

    pub fn needs_sizes(&self) -> bool {
        self.sort.by == SortBy::Size || self.group == GroupBy::Size
    }

    pub fn wants(&self, entry: &Entry) -> bool {
        !self.photos || matches!(meta::medium(entry), Some(Medium::Picture | Medium::Film))
    }

    /// Sorts, then gathers the groups.
    pub fn arrange(&self, shown: &mut Vec<Arc<Entry>>) -> Vec<Group> {
        use SortBy::*;
        match self.sort.by {
            // The order they came in.
            Match if self.sort.descending => shown.reverse(),
            Match => {}
            Name | Modified | Type | Extension | Permissions => sort::sort(shown, self.sort),
            Size if SIZES.lock().unwrap().is_empty() => sort::sort(shown, self.sort),
            _ => sort::sort_with(shown, self.sort, |e| self.value(e)),
        }
        if self.group == GroupBy::Nothing {
            return vec![];
        }
        let calendar = Calendar::new(glib::real_time() / 1_000_000, self.photos);
        let up = !self.sort.descending;
        // Sorting by date the other way round turns the groups of dates around as well.
        let backwards = match self.group {
            GroupBy::Name => self.sort.by == Name && !up,
            GroupBy::Date => matches!(self.sort.by, Modified | Created | Opened | Taken) && up,
            GroupBy::Size => self.sort.by == Size && up,
            GroupBy::Folder => self.sort.by == Folder && !up,
            _ => false,
        };
        group::gather(shown, backwards, |e| match self.group {
            GroupBy::Name => group::letter(&e.display_name()),
            GroupBy::Kind => kind(e),
            GroupBy::Date => calendar.group(self.date(e)),
            GroupBy::Size => size_of(e).map_or((-1, t!("Folders").into()), group::size),
            GroupBy::Tag => tags::of(&e.path()).first().map_or((99, t!("Not tagged").into()), |&t| (t.into(), tr(tags::TAGS[usize::from(t)]).into())),
            GroupBy::Folder => (0, folder_name(&e.dir, self.root.as_deref())),
            GroupBy::Nothing => unreachable!("handled above"),
        })
    }

    /// The date the groups go by is the one the listing is sorted by.
    fn date(&self, e: &Entry) -> i64 {
        let known = || meta::known(e, self.need());
        match self.sort.by {
            SortBy::Created => e.created,
            SortBy::Opened => known().and_then(|m| m.opened),
            SortBy::Taken => known().and_then(|m| m.taken),
            _ => None,
        }
        .unwrap_or(e.modified)
    }

    fn value(&self, e: &Entry) -> Option<Value> {
        let text = |t: Option<Box<str>>| t.map(Value::Text);
        let number = |n: Option<i64>| n.map(Value::Number);
        match self.sort.by {
            SortBy::Size => number(Some(size_of(e).unwrap_or(0) as i64)),
            SortBy::Created => number(e.created),
            SortBy::Owner => text(Some(owner(e.uid, false))),
            SortBy::Group => text(Some(owner(e.gid, true))),
            SortBy::Tags => {
                let tags = tags::of(&e.path());
                (!tags.is_empty()).then(|| Value::Text(tags.iter().map(|t| (b'0' + t) as char).collect::<String>().into()))
            }
            // A photo without a date of its own stands where the file's date puts it.
            SortBy::Taken if self.photos => number(Some(self.date(e))),
            by => {
                let m = meta::known(e, self.need())?;
                match by {
                    SortBy::Opened => number(m.opened),
                    SortBy::Items => number(m.items.map(Into::into)),
                    SortBy::Dimensions => number(m.pixels.map(|(w, h)| i64::from(w) * i64::from(h))),
                    SortBy::Taken => number(m.taken),
                    SortBy::Duration => number(m.seconds.map(Into::into)),
                    SortBy::Target => text(m.target.clone()),
                    SortBy::Camera => text(m.camera.clone()),
                    SortBy::Title => text(m.title.clone()),
                    SortBy::Artist => text(m.artist.clone()),
                    SortBy::Album => text(m.album.clone()),
                    SortBy::Rating => number(m.notes.stars.map(Into::into)),
                    SortBy::Comment => text(m.notes.comment.clone()),
                    _ => None,
                }
            }
        }
    }
}

/// What sort of file it is, in the order the kinds are shown.
pub fn kind(e: &Entry) -> (i64, String) {
    let titles = [t!("Folders"), t!("Pictures"), t!("Videos"), t!("Music and sound"), t!("Documents"), t!("Code and text"), t!("Archives"), t!("Programs"), t!("Fonts and disk images"), t!("Everything else")];
    let at = match icons::file_type(e).icon {
        Icon::Folder(_) => 0,
        Icon::Image | Icon::Vector | Icon::Palette => 1,
        Icon::Video => 2,
        Icon::Audio => 3,
        Icon::Document | Icon::Book | Icon::Pdf | Icon::Sheet | Icon::Slides => 4,
        Icon::Code(_) | Icon::Script | Icon::Web | Icon::Notebook | Icon::Text | Icon::Markdown | Icon::Log | Icon::Config => 5,
        Icon::Archive => 6,
        Icon::Program | Icon::Package => 7,
        Icon::Font | Icon::Disk | Icon::Machine => 8,
        _ => 9,
    };
    (at as i64, titles[at].into())
}

/// A line at the foot of the listing while something longer runs, with a way to stop it.
pub struct WorkBar {
    pub widget: gtk::Revealer,
    label: gtk::Label,
    work: std::cell::RefCell<Cancel>,
}

impl WorkBar {
    pub fn new() -> std::rc::Rc<Self> {
        let line = gtk::Box::builder().spacing(10).css_classes(["work-bar"]).build();
        let label = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["soft"]).build();
        let stop = gtk::Button::builder().label(t!("Stop")).css_classes(["flat"]).build();
        let spinner = gtk::Spinner::builder().spinning(true).build();
        line.append(&spinner);
        line.append(&label);
        line.append(&stop);
        let widget = gtk::Revealer::builder().child(&line).transition_type(gtk::RevealerTransitionType::SlideUp).transition_duration(140).visible(false).build();
        // A hidden spinner would keep the window drawing frames.
        widget.connect_child_revealed_notify(|r| if !r.reveals_child() {
            r.set_visible(false)
        });
        let bar = std::rc::Rc::new(WorkBar { widget, label, work: Default::default() });
        stop.connect_clicked(glib::clone!(
            #[weak]
            bar,
            move |_| {
                bar.work.borrow().cancel();
                bar.hide();
            }
        ));
        bar
    }

    /// Only work that takes a while gets to be seen.
    fn show(self: &std::rc::Rc<Self>, text: &str, work: &Cancel) {
        self.label.set_label(text);
        self.work.replace(work.clone());
        glib::timeout_add_local_once(Duration::from_millis(500), glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[strong]
            work,
            move || if !work.is_cancelled() && std::rc::Rc::strong_count(&bar) > 0 && bar.is_for(&work) {
                bar.widget.set_visible(true);
                bar.widget.set_reveal_child(true);
            }
        ));
    }

    fn is_for(&self, work: &Cancel) -> bool {
        self.work.borrow().is(work)
    }

    fn done(&self, work: &Cancel) {
        if self.is_for(work) {
            self.work.take();
            self.hide();
        }
    }

    fn hide(&self) {
        self.widget.set_reveal_child(false);
        if !self.widget.is_child_revealed() {
            self.widget.set_visible(false);
        }
    }
}

impl Pane {
    pub fn order(&self) -> Order {
        let photos = self.view() == ViewMode::Photos;
        let mut sort = self.sort();
        if photos && sort.by != SortBy::Taken {
            sort = Sort { by: SortBy::Taken, descending: true, folders_first: false, then: None, ..sort };
        }
        let at = self.location();
        let group = match self.group() {
            _ if photos => GroupBy::Date,
            GroupBy::Folder if !self.lists_many_folders() => GroupBy::Nothing,
            by => by,
        };
        let root = if let Location::Search { root, .. } | Location::Below(root) = at { Some(root) } else { None };
        Order { sort, photos, group, root }
    }

    pub(super) fn column_text(&self, column: Column, entry: &Entry) -> String {
        match column {
            Column::Folder => self.folder_label(entry),
            Column::Line => self.imp().lines.borrow().lock().unwrap().get(&entry.path()).map(|l| l.to_string()).unwrap_or_default(),
            Column::Modified => self.date(entry.modified),
            Column::Kind => icons::file_type(entry).label.to_string(),
            Column::Size => match size_of(entry) {
                Some(size) => format::size(size),
                None if self.imp().measuring.borrow().is_some() && !entry.is_link => "\u{2026}".into(),
                None => String::new(),
            },
            Column::Permissions | Column::Owner | Column::Group if !self.on_disk() => String::new(),
            Column::Tags => named(&self.tags_of(entry)),
            // `learn_shown` asks for the names.
            Column::Owner => known_owner(entry.uid, false).map_or_else(|| entry.uid.to_string(), Into::into),
            Column::Group => known_owner(entry.gid, true).map_or_else(|| entry.gid.to_string(), Into::into),
            _ => told(column, entry, &|t| self.date(t)),
        }
    }

    /// Reads what the columns on screen are missing about these files.
    pub(super) fn learn_shown(&self, mut near: Vec<Arc<Entry>>) {
        let need = match self.view() {
            ViewMode::Details => self.columns().iter().fold(Need::NOTHING, |n, c| n.and(c.0.need())),
            ViewMode::Photos => Need::MEDIA,
            _ => Need::NOTHING,
        };
        if self.view() == ViewMode::Details && self.on_disk() && self.columns().iter().any(|c| matches!(c.0, Column::Owner | Column::Group)) {
            let ids: HashSet<_> = near.iter().flat_map(|e| [(e.uid, false), (e.gid, true)]).filter(|(id, group)| known_owner(*id, *group).is_none()).collect();
            if !ids.is_empty() {
                glib::spawn_future_local(glib::clone!(#[weak(rename_to = pane)] self, async move {
                    _ = gio::spawn_blocking(move || ids.into_iter().for_each(|(id, group)| _ = owner(id, group))).await;
                    pane.cells(|c| c.queue_draw());
                }));
            }
        }
        if need == Need::NOTHING || !self.on_disk() {
            return;
        }
        near.retain(|e| meta::known(e, need).is_none());
        // One at a time; what scrolled into view meanwhile is asked for afterwards.
        if near.is_empty() || self.imp().learning.replace(true) {
            return;
        }
        let cancel = self.imp().loading.borrow().clone();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let whole = gio::spawn_blocking(move || meta::learn(&near, need, None, &cancel)).await;
                pane.imp().learning.set(false);
                if pane.view() == ViewMode::Photos {
                    pane.board().learned();
                }
                pane.cells(|c| c.queue_draw());
                if whole.unwrap_or(false) {
                    pane.wake_thumbnails();
                }
            }
        ));
    }

    /// The order needs to know things about every file: reads them, then sorts again.
    pub(super) fn learn_all(&self) {
        let entries = self.imp().all.borrow().clone();
        let order = self.order();
        let cancel = Cancel::default();
        self.imp().sorting.replace(cancel.clone()).cancel();
        let what = tn!("{n} file", "{n} files", n = entries.len());
        self.work_bar().show(&t!("Looking into {what} to put them in order", what), &cancel);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let stop = cancel.clone();
                let whole = gio::spawn_blocking(move || {
                    let some: Vec<_> = entries.iter().filter(|e| order.wants(e)).cloned().collect();
                    meta::learn(&some, order.need(), None, &stop)
                })
                .await;
                pane.work_bar().done(&cancel);
                if whole.unwrap_or(false) {
                    pane.publish_known();
                }
            }
        ));
    }

    /// Starts measuring the folders here, or stops it.
    pub fn toggle_folder_sizes(&self) {
        if let Some(running) = self.imp().measuring.take() {
            running.cancel();
            self.work_bar().done(&running);
            return self.cells(|c| c.queue_draw());
        }
        if let Some(dir) = self.location().folder() {
            forget_sizes(dir);
        }
        self.measure_folders();
    }

    /// What the preferences ask for in every folder. A network would be read from end to end, so there only by hand.
    pub(super) fn measure_if_wanted(&self) {
        let near = self.location().folder().is_some() && !self.imp().far.get();
        if near && self.view() == ViewMode::Details && settings::get().folder_sizes && self.imp().measuring.borrow().is_none() {
            self.measure_folders();
        }
    }

    fn measure_folders(&self) {
        let Some(root) = self.location().folder().map(Path::to_owned) else { return };
        let dates: HashMap<PathBuf, i64> = self.imp().list.entries().iter().filter(|e| e.is_dir() && !e.is_link && size_of(e).is_none()).map(|e| (e.path(), e.modified)).collect();
        if dates.is_empty() {
            return;
        }
        let cancel = Cancel::default();
        self.imp().measuring.replace(Some(cancel.clone()));
        let what = tn!("{n} folder", "{n} folders", n = dates.len());
        self.work_bar().show(&t!("Measuring {what}", what), &cancel);
        self.cells(|c| c.queue_draw());
        let (send, sizes) = async_channel::unbounded();
        let (folders, stop) = (dates.keys().cloned().collect::<Vec<_>>(), cancel.clone());
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let work = gio::spawn_blocking(move || usage::folder_sizes(&root, &folders, &stop, &|folder, size| _ = send.send_blocking((folder.to_owned(), size))));
                while let Ok(first) = sizes.recv().await {
                    let mut known = SIZES.lock().unwrap();
                    if known.len() > 50_000 {
                        known.clear();
                    }
                    for (folder, size) in std::iter::once(first).chain(std::iter::from_fn(|| sizes.try_recv().ok())) {
                        let date = dates[&folder];
                        known.insert(folder, (date, size));
                    }
                    drop(known);
                    pane.cells(|c| c.queue_draw());
                }
                let _ = work.await;
                pane.work_bar().done(&cancel);
                if cancel.is_cancelled() {
                    return;
                }
                pane.imp().measuring.take();
                pane.cells(|c| c.queue_draw());
                if pane.order().needs_sizes() {
                    pane.publish();
                }
                // A folder that changed while it was measured has a new date by now.
                if let Some(window) = pane.window() {
                    window.queue_status();
                }
            }
        ));
    }

    pub(super) fn stop_measuring(&self) {
        for work in self.imp().measuring.take().into_iter().chain([self.imp().sorting.take()]) {
            work.cancel();
            self.work_bar().done(&work);
        }
    }
}

pub fn forget_sizes(dir: &Path) {
    SIZES.lock().unwrap().retain(|folder, _| folder.parent() != Some(dir));
}

#[cfg(test)]
mod tests {
    #[test]
    fn modes() {
        assert_eq!(super::permissions(0o100754), "rwxr-xr--");
        assert_eq!(super::permissions(0o41777), "rwxrwxrwt");
        assert_eq!(super::permissions(0o104644), "rwSr--r--");
    }
}

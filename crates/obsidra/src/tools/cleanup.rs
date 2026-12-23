//! Clean up: what a folder could do without, in one list to choose from. What is chosen goes to the trash.

use obsidra_core::{lang::{self, tr}, mark, t, tn};
use super::{folder, short};
use crate::icons;
use crate::transfers;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::cleanup::{self, Found, Kind, Limits};
use obsidra_core::ops::Request;
use obsidra_core::{Cancel, Location, format};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// More rows than this nobody reads. The largest and the oldest come first, so the rest matters least.
const ROWS: usize = 5000;

const DAY: i64 = 86_400;
const SIZES: [(u64, &str); 5] = [(10 << 20, mark!("Over 10 MB")), (50 << 20, mark!("Over 50 MB")), (100 << 20, mark!("Over 100 MB")), (500 << 20, mark!("Over 500 MB")), (1 << 30, mark!("Over 1 GB"))];
const AGES: [(i64, &str); 4] = [(182 * DAY, mark!("For six months")), (365 * DAY, mark!("For a year")), (2 * 365 * DAY, mark!("For two years")), (5 * 365 * DAY, mark!("For five years"))];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    EmptyFolders,
    EmptyFiles,
    BrokenLinks,
    Large,
    Old,
}

/// The parts, their names, and what to say when there is nothing.
const PARTS: [(Part, &str, &str, &str); 5] = [
    (Part::EmptyFolders, mark!("Empty folders"), mark!("No empty folders"), mark!("Every folder here has something in it.")),
    (Part::EmptyFiles, mark!("Empty files"), mark!("No empty files"), mark!("Every file here has something in it.")),
    (Part::BrokenLinks, mark!("Broken links"), mark!("No broken links"), mark!("Every link here leads somewhere.")),
    (Part::Large, mark!("Large files"), mark!("No large files"), mark!("Nothing here is over this size.")),
    (Part::Old, mark!("Forgotten files"), mark!("No forgotten files"), mark!("Everything here was opened or changed since then.")),
];

/// Which of the finds belong to a part, the most worthwhile first.
fn rows(all: &[Found], part: Part, size: u64, before: i64) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..all.len())
        .filter(|&i| match (part, all[i].kind) {
            (Part::EmptyFolders, Kind::EmptyFolder) | (Part::EmptyFiles, Kind::EmptyFile) | (Part::BrokenLinks, Kind::BrokenLink) => true,
            (Part::Large, Kind::File) => all[i].size >= size,
            (Part::Old, Kind::File) => all[i].touched < before,
            _ => false,
        })
        .collect();
    match part {
        Part::Large => rows.sort_by_key(|&i| std::cmp::Reverse(all[i].size)),
        Part::Old => rows.sort_by_key(|&i| all[i].touched),
        _ => rows.sort_by(|&a, &b| all[a].path.cmp(&all[b].path)),
    }
    rows
}

pub fn open(window: &Window) {
    use glib::UserDirectory::*;
    let Some(root) = folder(window) else { return };
    let status = gtk::Label::builder().css_classes(["title-2"]).label(t!("Looking for things to clean up")).build();
    let detail = gtk::Label::builder().css_classes(["soft"]).label(short(&root)).ellipsize(pango::EllipsizeMode::Middle).build();
    let bar = gtk::ProgressBar::builder().css_classes(["ops-bar"]).width_request(320).halign(gtk::Align::Center).margin_top(18).build();
    let busy = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).valign(gtk::Align::Center).vexpand(true).margin_start(24).margin_end(24).margin_bottom(48).build();
    busy.append(&status);
    busy.append(&detail);
    busy.append(&bar);
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(180).build();
    stack.add_named(&busy, Some("busy"));
    let page = adw::ToolbarView::builder().content(&stack).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Clean up"), &short(&root))).build());
    let dialog = adw::Dialog::builder().title(t!("Clean up")).content_width(760).content_height(660).child(&page).build();

    let cancel = Cancel::default();
    dialog.connect_closed(glib::clone!(#[strong] cancel, move |_| cancel.cancel()));
    let (send, progress) = async_channel::bounded::<u64>(1);
    let now = glib::real_time() / 1_000_000;
    let limits = Limits { size: SIZES[0].0, before: now - AGES[0].0 };
    // The desktop expects its own folders to be there, empty or not.
    let keep: Vec<PathBuf> = [Desktop, Documents, Downloads, Music, Pictures, PublicShare, Templates, Videos].into_iter().filter_map(glib::user_special_dir).collect();
    let at = root.clone();
    let find = gio::spawn_blocking(move || cleanup::find(&at, limits, &keep, &cancel, &|n| _ = send.force_send(n)));
    dialog.present(Some(window));

    glib::spawn_future_local(glib::clone!(
        #[weak]
        window,
        #[weak]
        dialog,
        #[weak]
        stack,
        async move {
            while let Ok(n) = progress.recv().await {
                bar.pulse();
                detail.set_label(&tn!("{n} file seen", "{n} files seen", n = n));
            }
            let next: gtk::Widget = match find.await {
                Ok(Ok((all, _))) if all.is_empty() => {
                    adw::StatusPage::builder().icon_name("object-select-symbolic").title(t!("Nothing to clean up")).description(t!("No empty folders or files, no broken links, and nothing large or forgotten. Hidden files were left out.")).build().upcast()
                }
                Ok(Ok((all, _))) => View::show(&window, &dialog, &page, root, all, now),
                Ok(Err(e)) => adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title(t!("The search did not finish")).description(format!("{e:#}")).build().upcast(),
                Err(_) => return,
            };
            stack.add_named(&next, Some("done"));
            stack.set_visible_child_name("done");
        }
    ));
}

struct View {
    window: Window,
    dialog: glib::WeakRef<adw::Dialog>,
    root: PathBuf,
    all: Vec<Found>,
    now: i64,
    part: Cell<Part>,
    size: Cell<u64>,
    age: Cell<i64>,
    /// Chosen in any part, by their place in `all`.
    chosen: RefCell<HashSet<usize>>,
    /// The rows on screen, by what they show. GTK does not fill a row again whose item stays the same.
    bound: RefCell<Vec<(usize, gtk::ListItem)>>,
    /// Places in `all`, as boxed numbers.
    store: gio::ListStore,
    pages: gtk::Stack,
    nothing: adw::StatusPage,
    limits: gtk::Stack,
    chips: Vec<(Part, gtk::ToggleButton)>,
    every: gtk::CheckButton,
    note: gtk::Label,
    sum: gtk::Label,
    count: gtk::Label,
    go: gtk::Button,
    quiet: Cell<bool>,
}

impl View {
    fn show(window: &Window, dialog: &adw::Dialog, page: &adw::ToolbarView, root: PathBuf, all: Vec<Found>, now: i64) -> gtk::Widget {
        let picker = |names: Vec<&str>, at: u32, says: &str| {
            let d = gtk::DropDown::builder().model(&gtk::StringList::new(&names)).selected(at).valign(gtk::Align::Center).halign(gtk::Align::End).tooltip_text(says).build();
            d.update_property(&[gtk::accessible::Property::Label(says)]);
            d
        };
        let sizes = picker(SIZES.iter().map(|s| tr(s.1)).collect(), 2, t!("How large a file has to be"));
        let ages = picker(AGES.iter().map(|s| tr(s.1)).collect(), 1, t!("How long nobody opened or changed it"));
        let limits = gtk::Stack::builder().hhomogeneous(false).build();
        limits.add_named(&gtk::Box::new(gtk::Orientation::Horizontal, 0), Some("none"));
        limits.add_named(&sizes, Some("size"));
        limits.add_named(&ages, Some("age"));

        let mut chips: Vec<(Part, gtk::ToggleButton)> = vec![];
        let line = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(5).column_spacing(6).row_spacing(6).build();
        for (part, ..) in PARTS {
            let chip = gtk::ToggleButton::builder().css_classes(["flat", "chip"]).build();
            chip.set_group(chips.first().map(|c| &c.1));
            line.insert(&chip, -1);
            chips.push((part, chip));
        }
        // The buttons take the keys, the boxes around them would only be in the way.
        std::iter::successors(line.first_child(), |c| c.next_sibling()).for_each(|c| c.set_focusable(false));

        let every = gtk::CheckButton::builder().label(t!("Select all")).build();
        let note = gtk::Label::builder().css_classes(["soft", "caption"]).hexpand(true).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        let second = gtk::Box::builder().spacing(12).height_request(34).build();
        second.append(&every);
        second.append(&note);
        second.append(&limits);
        let head = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["cleanup-head"]).build();
        head.append(&line);
        head.append(&second);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let list = gtk::ListView::builder().model(&gtk::NoSelection::new(Some(store.clone()))).single_click_activate(true).css_classes(["cleanup-list"]).build();
        list.update_property(&[gtk::accessible::Property::Label(t!("What was found"))]);
        let nothing = adw::StatusPage::builder().icon_name("object-select-symbolic").css_classes(["compact"]).build();
        let pages = gtk::Stack::new();
        pages.add_named(&gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build(), Some("list"));
        pages.add_named(&nothing, Some("nothing"));

        let sum = gtk::Label::builder().xalign(0.0).css_classes(["usage-total"]).build();
        let count = gtk::Label::builder().xalign(0.0).css_classes(["soft"]).ellipsize(pango::EllipsizeMode::End).build();
        let go = gtk::Button::builder().label(t!("Move to trash")).css_classes(["suggested-action", "pill"]).valign(gtk::Align::Center).build();
        let numbers = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
        numbers.append(&sum);
        numbers.append(&count);
        let foot = gtk::Box::builder().spacing(12).css_classes(["tool-foot"]).build();
        foot.append(&numbers);
        foot.append(&go);
        page.add_bottom_bar(&foot);

        let view = Rc::new(View {
            window: window.clone(),
            dialog: dialog.downgrade(),
            root,
            all,
            now,
            part: Cell::new(Part::EmptyFolders),
            size: Cell::new(SIZES[2].0),
            age: Cell::new(AGES[1].0),
            chosen: RefCell::default(),
            bound: RefCell::default(),
            store,
            pages,
            nothing,
            limits,
            chips,
            every,
            note,
            sum,
            count,
            go,
            quiet: Cell::new(false),
        });
        list.set_factory(Some(&view.factory()));
        list.connect_activate(glib::clone!(#[weak] view, move |_, at| view.flip(at)));
        // Space does what a click does, as in every other list of choices.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(|keys, key, _, _| {
            let row = keys.widget().and_then(|w| w.root()).and_then(|r| r.focus());
            if key == gdk::Key::space && row.is_some_and(|r| !r.is::<gtk::Button>() && r.activate()) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        list.add_controller(keys);
        sizes.connect_selected_notify(glib::clone!(#[weak] view, move |d| {
            view.size.set(SIZES[d.selected() as usize].0);
            view.refresh();
        }));
        ages.connect_selected_notify(glib::clone!(#[weak] view, move |d| {
            view.age.set(AGES[d.selected() as usize].0);
            view.refresh();
        }));
        for (part, chip) in &view.chips {
            let part = *part;
            chip.connect_toggled(glib::clone!(#[weak] view, move |c| if c.is_active() {
                view.part.set(part);
                view.refresh();
            }));
        }
        view.every.connect_toggled(glib::clone!(#[weak] view, move |c| if !view.quiet.get() {
            let shown = view.shown();
            let mut chosen = view.chosen.borrow_mut();
            for i in &shown {
                if c.is_active() { chosen.insert(*i) } else { chosen.remove(i) };
            }
            drop(chosen);
            view.repaint();
        }));
        view.go.connect_clicked(glib::clone!(#[weak] view, move |b| {
            b.set_sensitive(false);
            view.clear_away();
        }));
        // Start where there is something to see.
        let first = PARTS.iter().find(|p| !view.rows(p.0).is_empty()).map_or(Part::EmptyFolders, |p| p.0);
        view.chips.iter().filter(|c| c.0 == first).for_each(|c| c.1.set_active(true));
        view.refresh();

        let whole = gtk::Box::new(gtk::Orientation::Vertical, 0);
        whole.append(&head);
        whole.append(&view.pages);
        // The page keeps the view alive, and lets go of it when the dialog closes.
        let held = RefCell::new(Some(view));
        dialog.connect_closed(move |_| _ = held.take());
        whole.upcast()
    }

    fn rows(&self, part: Part) -> Vec<usize> {
        rows(&self.all, part, self.size.get(), self.now - self.age.get())
    }

    fn shown(&self) -> Vec<usize> {
        self.store.iter::<glib::BoxedAnyObject>().flatten().map(|o| *o.borrow::<usize>()).collect()
    }

    /// Another part, or another limit.
    fn refresh(&self) {
        let part = self.part.get();
        let mut rows = vec![];
        for (p, chip) in &self.chips {
            let here = self.rows(*p);
            let name = tr(PARTS.iter().find(|x| x.0 == *p).expect("every part has a name").1);
            chip.set_label(&if here.is_empty() { name.into() } else { format!("{name}  {}", lang::number(here.len() as u64)) });
            if *p == part {
                rows = here;
            }
        }
        self.limits.set_visible_child_name(match part {
            Part::Large => "size",
            Part::Old => "age",
            _ => "none",
        });
        let found = rows.len();
        rows.truncate(ROWS);
        // What a stricter limit took off the list is not chosen any more.
        let kept: HashSet<usize> = PARTS.iter().filter(|p| p.0 != part).flat_map(|p| self.rows(p.0)).chain(rows.iter().copied()).collect();
        self.chosen.borrow_mut().retain(|i| kept.contains(i));
        self.note.set_label(&match part {
            _ if found > ROWS && part == Part::Large => t!("The {count} largest are listed", count = lang::number(ROWS as u64)),
            _ if found > ROWS && part == Part::Old => t!("The {count} oldest are listed", count = lang::number(ROWS as u64)),
            _ if found > ROWS => t!("The first {count} are listed", count = lang::number(ROWS as u64)),
            _ => String::new(),
        });
        self.every.set_visible(found > 0);
        let new: Vec<_> = rows.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.store.splice(0, self.store.n_items(), &new);
        let words = PARTS.iter().find(|p| p.0 == part).expect("every part has words");
        self.nothing.set_title(tr(words.2));
        self.nothing.set_description(Some(tr(words.3)));
        self.pages.set_visible_child_name(if found > 0 { "list" } else { "nothing" });
        self.count_up();
    }

    /// Rows on screen are filled again from the choice.
    fn repaint(&self) {
        self.bound.borrow().iter().for_each(|(i, item)| self.mark(*i, item));
        self.count_up();
    }

    fn flip(&self, at: u32) {
        let Some(item) = self.store.item(at).and_downcast::<glib::BoxedAnyObject>() else { return };
        let i = *item.borrow::<usize>();
        let mut chosen = self.chosen.borrow_mut();
        if !chosen.remove(&i) {
            chosen.insert(i);
        }
        drop(chosen);
        self.repaint();
    }

    fn mark(&self, i: usize, item: &gtk::ListItem) {
        let goes = self.chosen.borrow().contains(&i);
        if let Some(check) = item.child().and_then(|c| c.first_child()).and_downcast::<gtk::CheckButton>() {
            check.set_active(goes);
        }
        let file = self.all[i].path.file_name().unwrap_or_default().to_string_lossy();
        item.set_accessible_label(&format!("{file}, {}", if goes { "chosen" } else { t!("not chosen") }));
    }

    fn count_up(&self) {
        let chosen = self.chosen.borrow();
        let bytes: u64 = chosen.iter().map(|&i| self.all[i].size).sum();
        let items = tn!("{n} item", "{n} items", n = chosen.len());
        let (sum, count) = match () {
            _ if chosen.is_empty() => (t!("Nothing chosen").into(), t!("Choose what can go").into()),
            _ if bytes == 0 => (items, t!("They take up no space").into()),
            _ => (format::size(bytes), tn!("in {n} chosen item", "in {n} chosen items", n = chosen.len())),
        };
        self.sum.set_label(&sum);
        self.count.set_label(&count);
        self.go.set_sensitive(!chosen.is_empty());
        let shown = self.shown();
        let here = shown.iter().filter(|i| chosen.contains(i)).count();
        drop(chosen);
        self.quiet.set(true);
        self.every.set_inconsistent(here > 0 && here < shown.len());
        self.every.set_active(here > 0 && here == shown.len());
        self.quiet.set(false);
    }

    fn factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(glib::clone!(#[weak(rename_to = view)] self, move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let check = gtk::CheckButton::builder().focusable(false).can_target(false).valign(gtk::Align::Center).build();
            let name = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build();
            let place = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::Start).css_classes(["soft", "caption"]).build();
            let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
            text.append(&name);
            text.append(&place);
            let date = gtk::Label::builder().css_classes(["soft", "caption"]).build();
            let size = gtk::Label::builder().css_classes(["soft"]).width_chars(9).xalign(1.0).build();
            let show = ui::icon_button("folder-open-symbolic", t!("Show in a new tab"));
            show.connect_clicked(glib::clone!(#[weak] view, #[weak] item, move |_| view.show_in_tab(item.position())));
            let line = gtk::Box::builder().spacing(12).build();
            line.append(&check);
            line.append(&gtk::Image::new());
            line.append(&text);
            line.append(&date);
            line.append(&size);
            line.append(&show);
            item.set_child(Some(&line));
        }));
        factory.connect_bind(glib::clone!(#[weak(rename_to = view)] self, move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let i = *item.item().and_downcast::<glib::BoxedAnyObject>().unwrap().borrow::<usize>();
            let found = &view.all[i];
            let parts: Vec<gtk::Widget> = std::iter::successors(item.child().and_then(|c| c.first_child()), |c| c.next_sibling()).collect();
            let [check, icon, text, date, size, _] = &parts[..] else { return };
            let file = found.path.file_name().unwrap_or_default().to_string_lossy();
            let line = item.child().and_downcast::<gtk::Box>().unwrap();
            line.remove(icon);
            line.insert_child_after(&icons::image(if found.kind == Kind::EmptyFolder { icons::Icon::Folder(None) } else { icons::named(&file) }, 24), Some(check));
            let label = |w: Option<gtk::Widget>, text: &str| w.and_downcast::<gtk::Label>().unwrap().set_label(text);
            label(text.first_child(), &file);
            label(text.last_child(), &place_of(&found.path, &view.root));
            label(Some(date.clone()), &crate::lang::moment(found.touched, t!("%-d %b %Y")));
            label(Some(size.clone()), &if found.kind == Kind::File { format::size(found.size) } else { String::new() });
            view.mark(i, item);
            view.bound.borrow_mut().push((i, item.clone()));
        }));
        factory.connect_unbind(glib::clone!(#[weak(rename_to = view)] self, move |_, item| view.bound.borrow_mut().retain(|b| b.1 != *item)));
        factory
    }

    fn show_in_tab(&self, at: u32) {
        let Some(item) = self.store.item(at).and_downcast::<glib::BoxedAnyObject>() else { return };
        let path = &self.all[*item.borrow::<usize>()].path;
        self.window.open_tab(&Location::Path(path.parent().unwrap_or(path).into()));
        if let (Some(name), true) = (path.file_name(), self.window.pane().location().folder() == path.parent()) {
            self.window.pane().select_names(&[name.into()]);
        }
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.close();
        }
    }

    fn clear_away(&self) {
        let picked: Vec<Found> = self.chosen.borrow().iter().map(|&i| self.all[i].clone()).collect();
        let (window, dialog, root, wanted) = (self.window.clone(), self.dialog.upgrade(), self.root.clone(), picked.len());
        glib::spawn_future_local(async move {
            // The search may be minutes old.
            let mut safe = gio::spawn_blocking(move || picked.into_iter().filter(|f| cleanup::still(&root, f)).map(|f| f.path).collect::<Vec<_>>()).await.unwrap_or_default();
            safe.sort();
            if let Some(dialog) = dialog {
                dialog.close();
            }
            if safe.len() < wanted {
                window.toast(&match wanted - safe.len() {
                    1 => t!("1 item has changed since the search and stays").to_string(),
                    n => tn!("{n} item has changed since the search and stays", "{n} items have changed since the search and stay", n = n),
                });
            }
            if !safe.is_empty() {
                transfers::start(&window, Request::Trash(safe));
            }
        });
    }
}

fn place_of(path: &Path, root: &Path) -> String {
    match path.parent().map(|p| p.strip_prefix(root).unwrap_or(p)) {
        Some(p) if !p.as_os_str().is_empty() => p.display().to_string(),
        _ => t!("In this folder").into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_worthwhile_first() {
        let found = |path: &str, kind, size, touched| Found { path: path.into(), kind, size, touched };
        let all = [found("/b", Kind::File, 20, 5), found("/a", Kind::File, 90, 9), found("/z", Kind::EmptyFolder, 0, 1), found("/c", Kind::EmptyFolder, 0, 2), found("/l", Kind::BrokenLink, 0, 0)];
        assert_eq!(rows(&all, Part::Large, 20, 0), [1, 0]);
        assert_eq!(rows(&all, Part::Large, 21, 0), [1]);
        assert_eq!(rows(&all, Part::Old, 0, 9), [0]);
        assert_eq!(rows(&all, Part::EmptyFolders, 0, 0), [3, 2]);
        assert_eq!(rows(&all, Part::BrokenLinks, 0, 0), [4]);
    }
}

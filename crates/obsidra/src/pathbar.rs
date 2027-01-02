//! Where you are: breadcrumbs, a typed path with completion, and the search field, in one place.

use obsidra_core::{lang::tr, mark, t, tn};
use crate::places;
use crate::settings;
use crate::ui;
use crate::{index, session};
use crate::window::Window;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::search::{How, MOST};
use obsidra_core::{Kind, Location, list, sort};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// Search words offered as buttons, in the syntax the search understands.
const CHIPS: [(&str, &str); 9] = [
    (mark!("Images"), "type:image"),
    (mark!("Video"), "type:video"),
    (mark!("Audio"), "type:audio"),
    (mark!("Documents"), "type:document"),
    (mark!("Archives"), "type:archive"),
    ("PDF", "ext:pdf"),
    (mark!("Over 10 MB"), "size:>10mb"),
    (mark!("Last 7 days"), "modified:<7d"),
    (mark!("Last 30 days"), "modified:<30d"),
];

mod imp {
    use super::*;

    /// Lays crumbs out from the end; the ones that don't fit wait behind a button at the start.
    #[derive(Default)]
    pub struct Crumbs {
        pub more: RefCell<Option<gtk::Widget>>,
        pub crumbs: RefCell<Vec<gtk::Widget>>,
        pub first: Cell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Crumbs {
        const NAME: &'static str = "ObsidraCrumbs";
        type Type = super::Crumbs;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Crumbs {
        fn dispose(&self) {
            self.more.take().iter().chain(&self.crumbs.take()).for_each(|w| w.unparent());
        }
    }

    impl WidgetImpl for Crumbs {
        fn measure(&self, way: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let crumbs = self.crumbs.borrow();
            let sizes = crumbs.iter().map(|c| c.measure(way, -1));
            match way {
                gtk::Orientation::Horizontal => (60, sizes.map(|s| s.1).sum::<i32>().max(60), -1, -1),
                _ => {
                    let high = sizes.map(|s| s.1).max().unwrap_or(28);
                    (high, high, -1, -1)
                }
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let (more, crumbs) = (self.more.borrow(), self.crumbs.borrow());
            let (Some(more), false) = (more.as_ref(), crumbs.is_empty()) else { return };
            let wants: Vec<i32> = crumbs.iter().map(|c| c.measure(gtk::Orientation::Horizontal, -1).1).collect();
            let all = wants.iter().sum::<i32>() <= width;
            let button = if all { 0 } else { more.measure(gtk::Orientation::Horizontal, -1).1 };
            let mut first = 0;
            if !all {
                let mut left = width - button;
                first = wants.len() - 1;
                left -= wants[first];
                while first > 0 && wants[first - 1] <= left {
                    first -= 1;
                    left -= wants[first];
                }
            }
            self.first.set(first);
            more.set_child_visible(!all);
            let rtl = self.obj().direction() == gtk::TextDirection::Rtl;
            let mut x = 0;
            let mut place = |w: &gtk::Widget, want: i32| {
                let at = if rtl { width - x - want } else { x };
                w.size_allocate(&gtk::Allocation::new(at, 0, want, height), -1);
                x += want;
            };
            if !all {
                place(more, button);
            }
            for (i, crumb) in crumbs.iter().enumerate() {
                crumb.set_child_visible(i >= first);
                if i >= first {
                    // Alone and still too long: the last crumb shortens its name.
                    let least = crumb.measure(gtk::Orientation::Horizontal, -1).0;
                    place(crumb, wants[i].min((width - button).max(least)));
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Crumbs(ObjectSubclass<imp::Crumbs>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Crumbs {
    fn set(&self, new: Vec<gtk::Widget>) {
        new.iter().for_each(|c| c.set_parent(self));
        let old = self.imp().crumbs.replace(new);
        old.iter().for_each(|c| c.unparent());
        self.queue_resize();
    }
}

struct Crumb {
    label: String,
    icon: Option<gio::Icon>,
    to: Location,
}

/// The steps from a drive or the home folder down to `at`.
fn steps(at: &Location, drives: &[places::Drive]) -> Vec<Crumb> {
    let themed = |name: &str| Some(gio::ThemedIcon::new(name).upcast::<gio::Icon>());
    match at {
        Location::Path(path) => {
            let home = glib::home_dir();
            let mut best = drives.iter().filter_map(|d| Some((d.path.clone()?, d.name.clone(), Some(d.icon.clone())))).filter(|(p, ..)| path.starts_with(p)).max_by_key(|(p, ..)| p.components().count());
            if path.starts_with(&home) && best.as_ref().is_none_or(|(p, ..)| !p.starts_with(&home)) {
                best = Some((home.clone(), Location::Path(home).title(), themed("user-home-symbolic")));
            }
            let (root, label, icon) = best.unwrap_or_else(|| ("/".into(), t!("System").into(), themed("drive-harddisk-system-symbolic")));
            let mut crumbs = vec![Crumb { label, icon, to: Location::Path(root.clone()) }];
            let mut now = root.clone();
            for part in path.strip_prefix(&root).unwrap_or(path).components() {
                now.push(part);
                crumbs.push(Crumb { label: part.as_os_str().to_string_lossy().into(), icon: None, to: Location::Path(now.clone()) });
            }
            crumbs
        }
        Location::Below(folder) => {
            let mut crumbs = steps(&Location::Path(folder.clone()), drives);
            crumbs.push(Crumb { label: t!("Everything below").into(), icon: themed(places::icon(at)), to: at.clone() });
            crumbs
        }
        Location::Archive { file, inner } => {
            // Above an archive in an archive is the outer one, not the private folder its copy is in.
            let above = Location::Archive { file: file.clone(), inner: PathBuf::new() }.parent();
            let mut crumbs = above.map(|p| steps(&p, drives)).unwrap_or_default();
            let mut now = PathBuf::new();
            crumbs.push(Crumb { label: Location::Path(file.clone()).title(), icon: themed(places::icon(at)), to: Location::Archive { file: file.clone(), inner: now.clone() } });
            for part in inner {
                now.push(part);
                crumbs.push(Crumb { label: part.to_string_lossy().into(), icon: None, to: Location::Archive { file: file.clone(), inner: now.clone() } });
            }
            crumbs
        }
        other => vec![Crumb { label: other.title(), icon: themed(places::icon(other)), to: other.clone() }],
    }
}

pub struct PathBar {
    window: glib::WeakRef<Window>,
    pub widget: gtk::Box,
    /// The row of search options shown under the header.
    pub filters: gtk::Revealer,
    stack: gtk::Stack,
    crumbs: Crumbs,
    entry: gtk::Entry,
    popover: gtk::Popover,
    found: gtk::ListBox,
    asked: Cell<u32>,
    search: gtk::Entry,
    everywhere: gtk::ToggleButton,
    here: gtk::ToggleButton,
    contents: gtk::ToggleButton,
    words: gtk::ToggleButton,
    regex: gtk::ToggleButton,
    /// Below the filters: where the finds come from, when that is not as usual.
    note: gtk::Box,
    /// How many searches back the arrow keys went, and the words from before that.
    recalled: Cell<usize>,
    own_words: RefCell<String>,
    chips: gtk::Box,
    typing: Cell<u32>,
    /// Set while the field is being filled from the pane, so that isn't taken for typing.
    quiet: Cell<bool>,
}

impl PathBar {
    pub fn new(window: &Window) -> Rc<Self> {
        let toggle = |label: &str| gtk::ToggleButton::builder().label(label).css_classes(["flat", "chip"]).build();
        let mark = |icon: &str, name: &str| {
            let button = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(name).focus_on_click(false).valign(gtk::Align::Center).css_classes(["flat", "in-field"]).build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            button
        };
        let bar = Rc::new(PathBar {
            window: window.downgrade(),
            widget: gtk::Box::builder().hexpand(true).css_classes(["pathbar"]).build(),
            filters: gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideDown).transition_duration(220).build(),
            stack: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(140).hexpand(true).vhomogeneous(true).hhomogeneous(false).build(),
            crumbs: glib::Object::builder().property("hexpand", true).property("valign", gtk::Align::Center).property("overflow", gtk::Overflow::Hidden).build(),
            entry: gtk::Entry::builder().hexpand(true).primary_icon_name("folder-symbolic").primary_icon_activatable(false).build(),
            popover: gtk::Popover::builder().autohide(false).has_arrow(false).position(gtk::PositionType::Bottom).halign(gtk::Align::Start).can_focus(false).css_classes(["complete"]).build(),
            found: gtk::ListBox::builder().css_classes(["places"]).build(),
            asked: Cell::default(),
            search: gtk::Entry::builder().hexpand(true).primary_icon_name("system-search-symbolic").primary_icon_activatable(false).placeholder_text(t!("Search by name")).build(),
            everywhere: toggle(t!("Everywhere")),
            here: toggle(t!("This folder")),
            contents: toggle(t!("Inside files")),
            words: mark("obsidra-whole-words-symbolic", t!("Whole words only")),
            regex: mark("obsidra-regex-symbolic", t!("Regular expressions")),
            note: gtk::Box::builder().spacing(8).visible(false).css_classes(["search-note"]).build(),
            recalled: Cell::default(),
            own_words: RefCell::default(),
            chips: gtk::Box::builder().spacing(4).build(),
            typing: Cell::default(),
            quiet: Cell::default(),
        });
        bar.entry.update_property(&[gtk::accessible::Property::Label(t!("Path"))]);
        bar.search.update_property(&[gtk::accessible::Property::Label(t!("Search"))]);
        let more = ui::icon_button("view-more-horizontal-symbolic", t!("Folders above"));
        more.set_parent(&bar.crumbs);
        more.connect_clicked(glib::clone!(#[weak] bar, move |b| bar.show_hidden(b)));
        bar.crumbs.imp().more.replace(Some(more.upcast()));
        bar.stack.add_named(&bar.crumbs, Some("crumbs"));
        bar.stack.add_named(&bar.entry, Some("entry"));
        let field = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        field.append(&bar.search);
        field.append(&bar.words);
        field.append(&bar.regex);
        let save = ui::action_button("save-search");
        save.add_css_class("in-field");
        field.append(&save);
        bar.stack.add_named(&field, Some("search"));
        bar.widget.append(&bar.stack);
        let empty = gtk::GestureClick::new();
        empty.connect_released(glib::clone!(#[weak] bar, move |_, _, _, _| if bar.mode() == "crumbs" { bar.edit() }));
        bar.widget.add_controller(empty);
        bar.build_entry();
        bar.build_search();
        bar
    }

    fn mode(&self) -> glib::GString {
        self.stack.visible_child_name().unwrap_or_default()
    }

    /// Shows where the active pane is.
    pub fn follow(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else { return };
        let at = window.pane().location();
        if let Location::Search { root, query, contents, how } = &at {
            self.show_search();
            self.quiet.set(true);
            if self.search.text() != *query {
                self.search.set_text(query);
            }
            self.contents.set_active(*contents);
            (if how.everywhere { &self.everywhere } else { &self.here }).set_active(true);
            self.words.set_active(how.words);
            self.regex.set_active(how.regex);
            self.name_here(root);
            self.quiet.set(false);
            if how.everywhere {
                index::refresh(index::Want::WhenOld);
            }
            self.mark_chips();
            return;
        }
        if self.mode() != "crumbs" {
            self.show_crumbs();
        }
        let all = steps(&at, &places::known_drives());
        let last = all.len() - 1;
        let next: Vec<Option<Location>> = (0..all.len()).map(|i| all.get(i + 1).map(|c| c.to.clone())).collect();
        let widgets = all.into_iter().enumerate().map(|(i, crumb)| self.crumb(crumb, i == last, next[i].clone())).collect();
        self.crumbs.set(widgets);
    }

    fn crumb(self: &Rc<Self>, crumb: Crumb, last: bool, next: Option<Location>) -> gtk::Widget {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if let Some(icon) = &crumb.icon {
            line.append(&gtk::Image::from_gicon(icon));
        }
        line.append(&gtk::Label::builder().label(&crumb.label).single_line_mode(true).ellipsize(pango::EllipsizeMode::Middle).max_width_chars(28).build());
        let button = gtk::Button::builder().child(&line).css_classes(["flat", "crumb"]).build();
        button.update_property(&[gtk::accessible::Property::Label(&crumb.label)]);
        if last {
            button.add_css_class("last");
        }
        let window = self.window.clone();
        let to = crumb.to.clone();
        button.connect_clicked(glib::clone!(#[weak(rename_to = bar)] self, #[strong] window, #[strong] to, move |_| {
            // The last crumb is where you already are, so it edits the path instead.
            if last { bar.edit() } else if let Some(w) = window.upgrade() { w.go(&to) }
        }));
        let middle = gtk::GestureClick::builder().button(2).build();
        middle.connect_released(glib::clone!(#[strong] to, move |_, _, _, _| if let Some(w) = window.upgrade() { w.open_tab(&to) }));
        button.add_controller(middle);
        let both = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        both.append(&button);
        if let Location::Path(folder) = &crumb.to {
            let folder = folder.clone();
            places::accept_files(&button, glib::clone!(#[strong] folder, move || Some(Location::Path(folder.clone()))));
            if let Some(next) = next {
                let arrow = ui::icon_button("pan-end-symbolic", &t!("Folders in {folder}", folder = crumb.label));
                arrow.add_css_class("crumb-arrow");
                arrow.connect_clicked(glib::clone!(#[weak(rename_to = bar)] self, move |b| bar.show_folders(b, &folder, &next)));
                both.append(&arrow);
            }
        } else if !last {
            both.append(&gtk::Image::builder().icon_name("pan-end-symbolic").css_classes(["soft"]).build());
        }
        both.upcast()
    }

    fn drop_list(&self, under: &gtk::Button, items: Vec<(String, Location, bool)>) {
        let list = gtk::ListBox::builder().css_classes(["places"]).build();
        let add = glib::clone!(#[weak] list, move |name: &str, here: bool| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.append(&gtk::Image::from_icon_name(if here { "folder-open-symbolic" } else { "folder-symbolic" }));
            line.append(&gtk::Label::builder().label(name).single_line_mode(true).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).max_width_chars(36).build());
            let row = gtk::ListBoxRow::builder().child(&line).build();
            list.append(&row);
            if here {
                list.select_row(Some(&row));
            }
        });
        // What fits on the screen, and the rest of thousands while nothing else happens.
        let items = Rc::new(items);
        items.iter().take(60).for_each(|(name, _, here)| add(name, *here));
        if items.len() > 60 {
            let (items, mut at) = (items.clone(), 60);
            glib::idle_add_local(move || {
                items.iter().skip(at).take(25).for_each(|(name, _, here)| add(name, *here));
                at += 25;
                if at < items.len() { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
            });
        }
        if items.is_empty() {
            list.append(&gtk::ListBoxRow::builder().child(&gtk::Label::builder().label(t!("No other folders")).css_classes(["soft"]).build()).activatable(false).build());
        }
        let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).propagate_natural_width(true).max_content_height(380).min_content_width(200).build();
        let popover = gtk::Popover::builder().child(&scroll).has_arrow(false).css_classes(["complete"]).build();
        ui::back_to_files(&popover);
        popover.set_parent(under);
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        let window = self.window.clone();
        list.connect_row_activated(glib::clone!(#[weak] popover, move |_, row| {
            popover.popdown();
            if let (Some(w), Some((_, to, _))) = (window.upgrade(), items.get(row.index() as usize)) {
                w.go(to);
            }
        }));
        popover.popup();
    }

    fn show_folders(self: &Rc<Self>, under: &gtk::Button, folder: &Path, next: &Location) {
        let (folder, next, under) = (folder.to_owned(), next.clone(), under.clone());
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = bar)] self, async move {
            let names = gio::spawn_blocking(move || folders_in(&folder, "", 2000)).await.unwrap_or_default();
            if under.root().is_some() {
                bar.drop_list(&under, names.into_iter().map(|p| { let at = Location::Path(p); (at.title(), at.clone(), at == next) }).collect());
            }
        }));
    }

    fn show_hidden(&self, under: &gtk::Button) {
        let Some(window) = self.window.upgrade() else { return };
        let mut all = steps(&window.pane().location(), &places::known_drives());
        all.truncate(self.crumbs.imp().first.get());
        self.drop_list(under, all.into_iter().rev().map(|c| (c.label, c.to, false)).collect());
    }

    fn show_crumbs(&self) {
        self.popover.popdown();
        self.filters.set_reveal_child(false);
        self.stack.set_visible_child(&self.crumbs);
        self.widget.remove_css_class("typing");
    }

    /// Back to the crumbs with the listing focused.
    fn leave(&self) {
        self.show_crumbs();
        if let Some(window) = self.window.upgrade() {
            window.pane().focus_list();
        }
    }

    // ---- typing a path

    pub fn edit(&self) {
        let Some(window) = self.window.upgrade() else { return };
        let text = match window.pane().location().folder() {
            Some(p) if p.parent().is_some() => format!("{}/", places::short(p)),
            Some(_) => "/".into(),
            None => "~/".into(),
        };
        self.filters.set_reveal_child(false);
        self.stack.set_visible_child(&self.entry);
        self.widget.add_css_class("typing");
        self.quiet.set(true);
        self.entry.set_text(&text);
        self.quiet.set(false);
        self.entry.remove_css_class("error");
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    /// Someone began to type a whole path.
    pub fn edit_from(&self, c: char) {
        self.edit();
        self.entry.set_text(&c.to_string());
        self.entry.set_position(-1);
    }

    fn base(&self) -> PathBuf {
        self.window.upgrade().and_then(|w| w.pane().location().folder().map(Path::to_owned)).unwrap_or_else(glib::home_dir)
    }

    fn build_entry(self: &Rc<Self>) {
        let scroll = gtk::ScrolledWindow::builder().child(&self.found).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(320).min_content_width(280).build();
        self.popover.set_child(Some(&scroll));
        self.popover.set_parent(&self.widget);
        self.widget.connect_destroy(glib::clone!(#[weak(rename_to = popover)] self.popover, move |_| popover.unparent()));
        self.entry.connect_changed(glib::clone!(#[weak(rename_to = bar)] self, move |e| {
            e.remove_css_class("error");
            if !bar.quiet.get() {
                bar.complete();
            }
        }));
        self.entry.connect_activate(glib::clone!(#[weak(rename_to = bar)] self, move |_| bar.enter()));
        self.found.connect_row_activated(glib::clone!(#[weak(rename_to = bar)] self, move |_, row| {
            bar.take(row);
            bar.enter();
        }));
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = bar)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            match key {
                gdk::Key::Escape if bar.popover.is_visible() => bar.popover.popdown(),
                gdk::Key::Escape => bar.leave(),
                gdk::Key::Down | gdk::Key::Up => {
                    let down = key == gdk::Key::Down;
                    let next = match bar.found.selected_row() {
                        Some(row) => row.index() + if down { 1 } else { -1 },
                        None => 0,
                    };
                    if let Some(row) = bar.found.row_at_index(next) {
                        bar.found.select_row(Some(&row));
                        bar.take(&row);
                    }
                }
                gdk::Key::Tab if bar.popover.is_visible() => {
                    if let Some(row) = bar.found.selected_row().or_else(|| bar.found.row_at_index(0)) {
                        bar.take(&row);
                        bar.complete();
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        self.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(glib::clone!(#[weak(rename_to = bar)] self, move |_| {
            // Clicking a suggestion takes the focus for a moment; anything else ends the edit.
            glib::timeout_add_local_once(Duration::from_millis(150), glib::clone!(#[weak] bar, move || {
                if bar.mode() == "entry" && !bar.entry.has_focus() && bar.entry.focus_child().is_none() && bar.window.upgrade().is_some_and(|w| w.is_active()) {
                    bar.show_crumbs();
                }
            }));
        }));
        self.entry.add_controller(focus);
    }

    /// Puts a suggestion in the field without asking for new ones.
    fn take(&self, row: &gtk::ListBoxRow) {
        self.quiet.set(true);
        self.entry.set_text(&format!("{}/", row.widget_name()));
        self.entry.set_position(-1);
        self.quiet.set(false);
    }

    fn complete(self: &Rc<Self>) {
        let text = self.entry.text().to_string();
        let turn = self.asked.get() + 1;
        self.asked.set(turn);
        let start = text.rsplit_once('/').map_or(&text[..], |(_, s)| s);
        if text.is_empty() || text == "~" || text.contains("://") {
            return self.popover.popdown();
        }
        let start = start.to_owned();
        let folder = places::expand(&text[..text.len() - start.len()], &self.base());
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = bar)] self, async move {
            let names = gio::spawn_blocking(move || folders_in(&folder, &start, 40)).await.unwrap_or_default();
            if bar.asked.get() != turn || bar.mode() != "entry" {
                return;
            }
            ui::clear(&bar.found);
            for path in &names {
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                line.append(&gtk::Image::from_icon_name(places::icon(&Location::Path(path.clone()))));
                line.append(&gtk::Label::builder().label(Location::Path(path.clone()).title()).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build());
                let row = gtk::ListBoxRow::builder().child(&line).name(places::short(path)).build();
                bar.found.append(&row);
            }
            bar.popover.set_width_request(bar.widget.width().min(520));
            if names.is_empty() { bar.popover.popdown() } else { bar.popover.popup() }
        }));
    }

    fn enter(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else { return };
        let text = self.entry.text().trim().to_owned();
        self.popover.popdown();
        if text.is_empty() {
            return self.leave();
        }
        if text.contains("://") && !text.starts_with("file://") {
            crate::sidebar::connect(&window, text, false);
            return self.leave();
        }
        let path = if text.starts_with("file://") { gio::File::for_uri(&text).path().unwrap_or_default() } else { places::expand(&text, &self.base()) };
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = bar)] self, async move {
            if window.go_path(&path).await {
                return bar.leave();
            }
            // Not a place: a program's name runs it in the terminal panel, in the open folder.
            let program = text.split_whitespace().next().filter(|w| !w.contains('/') && glib::find_program_in_path(w).is_some());
            if let (Some(_), Some(Location::Path(folder))) = (program, window.try_pane().map(|p| p.location())) {
                bar.leave();
                window.tab().open_console().run_line(text, folder);
            } else {
                bar.entry.add_css_class("error");
                window.toast(&t!("There is nothing at {path}", path = places::short(&path)));
            }
        }));
    }

    // ---- searching

    fn build_search(self: &Rc<Self>) {
        self.everywhere.set_tooltip_text(Some(t!("Your home folder and the drives chosen in the preferences")));
        self.contents.set_tooltip_text(Some(t!("Look for the words inside files, not only in their names")));
        self.everywhere.set_group(Some(&self.here));
        self.here.set_active(true);
        let line = gtk::Box::builder().spacing(4).css_classes(["filters"]).build();
        let scope = gtk::Box::builder().css_classes(["linked", "scope"]).build();
        scope.append(&self.here);
        scope.append(&self.everywhere);
        line.append(&scope);
        line.append(&self.contents);
        line.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        for (label, word) in CHIPS {
            let chip = gtk::ToggleButton::builder().label(tr(label)).tooltip_text(word).css_classes(["flat", "chip"]).build();
            chip.connect_toggled(glib::clone!(#[weak(rename_to = bar)] self, move |c| if !bar.quiet.get() {
                bar.search.set_text(&with_word(&bar.search.text(), word, c.is_active()));
                bar.search.grab_focus_without_selecting();
                bar.search.set_position(-1);
            }));
            self.chips.append(&chip);
        }
        line.append(&self.chips);
        let both = gtk::Box::new(gtk::Orientation::Vertical, 0);
        both.append(&gtk::ScrolledWindow::builder().child(&line).vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).css_classes(["filter-line"]).build());
        both.append(&self.note);
        self.filters.set_child(Some(&both));
        index::on_change(glib::clone!(#[weak(rename_to = bar)] self, #[upgrade_or] false, move |_| {
            bar.show_note();
            true
        }));
        for toggle in [&self.everywhere, &self.contents, &self.words, &self.regex] {
            toggle.connect_toggled(glib::clone!(#[weak(rename_to = bar)] self, move |_| {
                bar.search.set_placeholder_text(Some(if bar.contents.is_active() { t!("Search inside files") } else { t!("Search by name") }));
                bar.show_note();
                bar.typed();
            }));
        }
        self.search.connect_changed(glib::clone!(#[weak(rename_to = bar)] self, move |_| bar.typed()));
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(glib::clone!(#[weak(rename_to = bar)] self, move |_| if bar.mode() == "search" { bar.remember() }));
        self.search.add_controller(focus);
        self.search.connect_activate(glib::clone!(#[weak(rename_to = bar)] self, move |_| if let Some(w) = bar.window.upgrade() {
            // Enter goes to the first result, a second one opens it.
            w.pane().focus_list();
            w.pane().pick_cursor();
        }));
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = bar)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| match key {
            gdk::Key::Escape => {
                bar.stop_search();
                glib::Propagation::Stop
            }
            gdk::Key::Up => {
                bar.recall(1);
                glib::Propagation::Stop
            }
            gdk::Key::Down if bar.recalled.get() > 0 => {
                bar.recall(-1);
                glib::Propagation::Stop
            }
            gdk::Key::Down => {
                if let Some(w) = bar.window.upgrade() {
                    w.pane().focus_list();
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }));
        self.search.add_controller(keys);
    }

    /// Steps through what was searched for before: 1 is an older one, -1 a newer one, and last the words typed now.
    fn recall(&self, by: isize) {
        let now = self.recalled.get();
        if now == 0 {
            self.own_words.replace(self.search.text().into());
        }
        let own = self.own_words.borrow().clone();
        let old: Vec<String> = session::searches().into_iter().filter(|w| *w != own.trim()).collect();
        let to = now.saturating_add_signed(by).min(old.len());
        if to == now {
            return;
        }
        self.search.set_text(if to == 0 { &own } else { &old[to - 1] });
        self.search.set_position(-1);
        // Typing anything starts over.
        self.recalled.set(to);
    }

    fn remember(&self) {
        if let Some(Location::Search { query, .. }) = self.window.upgrade().and_then(|w| w.try_pane()).map(|p| p.location()) {
            session::searched(&query);
        }
        self.recalled.set(0);
    }

    fn name_here(&self, root: &Path) {
        self.here.set_tooltip_text(Some(&t!("{folder} and the folders in it", folder = places::short(root))));
    }

    /// What there is to know about a search over everything, when it is not just the finds.
    pub fn show_note(&self) {
        while let Some(old) = self.note.first_child() {
            self.note.remove(&old);
        }
        self.note.set_visible(false);
        if !self.everywhere.is_active() || self.mode() != "search" {
            return;
        }
        type Press = fn();
        let now = index::state();
        let known = now.about.as_ref().map(|a| index::ago(a.at));
        let (text, button): (String, Option<(&str, Press)>) = match (known, now.working) {
            _ if now.off => (t!("There is no list of your files, so this reads the disk and only looks in your home folder.").into(), Some((t!("Keep a list"), || settings::update(|s| s.index = true)))),
            (None, Some(count)) => (tn!("Listing your files, {n} name so far. Until that is done, a search reads the disk and takes longer.", "Listing your files, {n} names so far. Until that is done, a search reads the disk and takes longer.", n = count), None),
            (_, None) if now.trouble.is_some() => (now.trouble.unwrap_or_default(), Some((t!("Try again"), || index::refresh(index::Want::Now)))),
            (Some(ago), None) if now.saving => (t!("The battery saver is on, so this goes by the list from {ago}.", ago), Some((t!("Bring it up to date"), || index::refresh(index::Want::Now)))),
            (None, None) if now.saving => (t!("The battery saver is on, so there is no list of your files yet and a search reads the disk.").into(), Some((t!("Make the list now"), || index::refresh(index::Want::Now)))),
            _ if self.window.upgrade().and_then(|w| w.try_pane()).is_some_and(|p| p.entry_count() >= MOST) => (tn!("These are the {n} best match. More words or a filter narrow them down.", "These are the {n} best matches. More words or a filter narrow them down.", n = MOST), None),
            _ => return,
        };
        self.note.append(&gtk::Label::builder().label(&text).wrap(true).xalign(0.0).css_classes(["soft", "caption"]).build());
        if let Some((label, press)) = button {
            let button = gtk::Button::builder().label(label).css_classes(["flat", "chip"]).valign(gtk::Align::Center).build();
            button.connect_clicked(move |_| press());
            self.note.append(&button);
        }
        self.note.set_visible(true);
    }

    fn show_search(&self) {
        self.popover.popdown();
        self.stack.set_visible_child_name("search");
        self.widget.add_css_class("typing");
        self.filters.set_reveal_child(true);
    }

    /// Opens the search field, or closes it when it is already the thing in use.
    pub fn toggle_search(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else { return };
        if self.mode() == "search" && self.search.focus_child().is_some() {
            return self.stop_search();
        }
        if self.mode() != "search" {
            self.quiet.set(true);
            self.search.set_text("");
            let folder = window.pane().location().folder().map(Path::to_owned);
            self.here.set_sensitive(folder.is_some());
            (if folder.is_some() { &self.here } else { &self.everywhere }).set_active(true);
            [&self.contents, &self.words, &self.regex].iter().for_each(|t| t.set_active(false));
            folder.inspect(|f| self.name_here(f));
            self.quiet.set(false);
            self.mark_chips();
        }
        self.show_search();
        self.search.grab_focus();
        self.show_note();
        index::refresh(index::Want::WhenOld);
    }

    /// The same for a search over everything.
    pub fn search_everywhere(self: &Rc<Self>) {
        let (open, typing) = (self.mode() == "search", self.search.focus_child().is_some());
        if !open || typing && self.everywhere.is_active() {
            self.toggle_search();
        }
        if self.mode() == "search" {
            self.everywhere.set_active(true);
            self.search.grab_focus();
        }
    }

    pub fn stop_search(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else { return };
        self.remember();
        self.typing.set(self.typing.get() + 1);
        if matches!(window.pane().location(), Location::Search { .. }) {
            if window.pane().can_back() { window.pane().back() } else { window.pane().up() }
        }
        self.leave();
    }

    fn mark_chips(&self) {
        let text = self.search.text();
        let mut chip = self.chips.first_child();
        self.quiet.set(true);
        for (_, word) in CHIPS {
            let Some(now) = chip else { break };
            now.downcast_ref::<gtk::ToggleButton>().unwrap().set_active(text.split_whitespace().any(|w| w == word));
            chip = now.next_sibling();
        }
        self.quiet.set(false);
    }

    fn typed(self: &Rc<Self>) {
        if self.quiet.get() {
            return;
        }
        self.recalled.set(0);
        self.mark_chips();
        let turn = self.typing.get() + 1;
        self.typing.set(turn);
        glib::timeout_add_local_once(Duration::from_millis(180), glib::clone!(#[weak(rename_to = bar)] self, move || {
            let Some(window) = bar.window.upgrade().filter(|_| bar.typing.get() == turn) else { return };
            let pane = window.pane();
            let now = pane.location();
            let query = bar.search.text().trim().to_owned();
            let searching = matches!(now, Location::Search { .. });
            if query.is_empty() {
                // Nothing to look for: show the folder again but keep the field open.
                if searching && pane.can_back() {
                    pane.back();
                    bar.show_search();
                    bar.search.grab_focus();
                }
                return;
            }
            let root = match &now {
                Location::Search { root, .. } => root.clone(),
                other => other.folder().map_or_else(obsidra_core::index::home, Path::to_owned),
            };
            let how = How { everywhere: bar.everywhere.is_active(), words: bar.words.is_active(), regex: bar.regex.is_active() };
            let to = Location::Search { root, query, contents: bar.contents.is_active(), how };
            if to == now {
                return;
            }
            // One search is one step in the history, however many letters it took.
            if searching { pane.replace(&to) } else { pane.navigate(&to) }
        }));
    }
}

/// Adds or removes a filter word. A new `type:` or `modified:` takes the place of the old one.
fn with_word(query: &str, word: &str, on: bool) -> String {
    let key = word.split(':').next().unwrap_or(word);
    let mut words: Vec<&str> = query.split_whitespace().filter(|w| *w != word && !(on && w.split_once(':').is_some_and(|(k, _)| k == key))).collect();
    if on {
        words.push(word);
    }
    words.join(" ")
}

/// Sub-folders whose name starts with `start`; dot folders only when asked for.
fn folders_in(folder: &Path, start: &str, limit: usize) -> Vec<PathBuf> {
    let low = start.to_lowercase();
    let mut found: Vec<_> = list::list_dir(folder)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.kind == Kind::Dir && (start.starts_with('.') || !e.is_hidden()) && e.display_name().to_lowercase().starts_with(&low))
        .collect();
    found.sort_by(|a, b| sort::compare(a, b, sort::Sort::default()));
    found.truncate(limit);
    found.iter().map(|e| e.path()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_words() {
        assert_eq!(with_word("cat", "type:image", true), "cat type:image");
        assert_eq!(with_word("cat type:image", "type:video", true), "cat type:video");
        assert_eq!(with_word("cat type:video x", "type:video", false), "cat x");
    }

    #[test]
    fn crumbs_start_at_home_or_the_drive() {
        let home = glib::home_dir();
        let at = steps(&Location::Path(home.join("a/b")), &[]);
        assert_eq!(at.iter().map(|c| c.label.as_str()).skip(1).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(at[0].to, Location::Path(home));
        let at = steps(&Location::Archive { file: "/x/y.zip".into(), inner: "in/side".into() }, &[]);
        assert_eq!(at.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["System", "x", "y.zip", "in", "side"]);
    }
}

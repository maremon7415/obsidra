//! A software package: what it is, what it needs and which files it brings. The system's own app installs it.

use super::tree::Tree;
use super::*;
use crate::viewer::Can;
use obsidra_core::kinds::package::{self, Kind, Package};
use obsidra_core::{Cancel, Location, format};

struct Parcel {
    me: Weak<Parcel>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    tree: RefCell<Option<Rc<Tree>>>,
    /// How many files there are, once that is known.
    files: Cell<Option<usize>>,
    kind: Cell<Option<Kind>>,
    stop: RefCell<Cancel>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let parcel = Rc::new_cyclic(|me| Parcel { me: me.clone(), frame, path, stage: stage(), tree: RefCell::default(), files: Cell::default(), kind: Cell::default(), stop: RefCell::default() });
    parcel.begin();
    parcel
}

impl Parcel {
    fn begin(&self) {
        let (path, me) = (self.path.clone(), self.me.clone());
        read(move || package::read(&path), move |made| {
            let Some(parcel) = me.upgrade() else { return };
            match made {
                Ok(about) => parcel.show(about),
                Err(why) => office::fail(parcel.frame.upgrade(), &parcel.stage, t!("This package can’t be shown"), why),
            }
        });
    }

    fn show(&self, about: Package) {
        self.kind.set(Some(about.kind));
        let (head, icon, waits) = self.head(&about);
        let tree = Tree::new(&head);
        put(&self.stage, &tree.widget);
        self.tree.replace(Some(tree.clone()));
        self.files.set(None);
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
        let stop = Cancel::default();
        self.stop.replace(stop.clone()).cancel();
        let (path, work, me) = (self.path.clone(), stop.clone(), self.me.clone());
        // All of it may have to be unpacked for this.
        read(move || {
            let (files, icon) = package::contents(&path, &about, &work);
            Ok((files, icon.and_then(|i| crate::thumbs::from_bytes(&i, 256)).as_ref().and_then(crate::thumbs::raw)))
        }, move |made| {
            let Some(parcel) = me.upgrade().filter(|_| !stop.is_cancelled()) else { return };
            waits.set_visible(false);
            let Ok((files, picture)) = made else { return };
            if let Some(picture) = picture {
                // Not into the drawing that is there: that one follows the theme.
                let own = gtk::Image::builder().paintable(&picture.texture()).pixel_size(80).valign(gtk::Align::Start).build();
                if let Some(line) = icon.parent().and_downcast::<gtk::Box>() {
                    line.prepend(&own);
                    line.remove(&icon);
                }
            }
            parcel.files.set(Some(files.len()));
            tree.fill(files);
            if let Some(frame) = parcel.frame.upgrade() {
                frame.refresh();
            }
        });
    }

    fn head(&self, about: &Package) -> (gtk::Box, gtk::Image, gtk::Widget) {
        let head = column(14);
        head.add_css_class("kind-head");
        let top = gtk::Box::builder().spacing(18).build();
        let icon = icons::image(icons::named("a.deb"), 80);
        icon.set_valign(gtk::Align::Start);
        top.append(&icon);
        let side = column(3);
        side.set_valign(gtk::Align::Center);
        side.set_hexpand(true);
        side.append(&words(&about.name, &["title-2"]));
        let line: Vec<&str> = [about.version.as_str(), about.arch.as_str(), about.kind.name()].into_iter().filter(|t| !t.is_empty()).collect();
        side.append(&words(&line.join("  ·  "), &["soft"]));
        if !about.summary.is_empty() {
            side.append(&words(&about.summary, &[]));
        }
        top.append(&side);
        head.append(&top);
        if let Some(frame) = self.frame.upgrade() {
            let row = gtk::Box::builder().spacing(8).build();
            let name = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let open = gtk::Button::builder().css_classes(["suggested-action"]).build();
            open.set_label(t!("Open with…"));
            open.set_action_name(Some("view.other-app"));
            // Which app installs it on this system.
            glib::spawn_future_local(glib::clone!(#[weak] open, #[strong(rename_to = path)] self.path, async move {
                let mime = crate::pane::content_type(path).await;
                if let Some(app) = gio::AppInfo::default_for_type(&mime, false).filter(|a| !crate::viewer::ours(a)) {
                    open.set_label(&t!("Open in {app}", app = app.display_name()));
                    open.set_action_name(Some("view.outside"));
                }
            }));
            row.append(&open);
            if archive::is_archive(&name) {
                let browse = gtk::Button::with_label(t!("Browse as a folder"));
                let path = self.path.clone();
                browse.connect_clicked(glib::clone!(#[weak] frame, move |_| if let Some(app) = frame.app() {
                    let window = crate::front_window(&app);
                    window.open_tab(&Location::Archive { file: path.clone(), inner: PathBuf::new() });
                    window.present();
                }));
                row.append(&browse);
            }
            head.append(&row);
        }
        let card = column(0);
        card.add_css_class("card-plain");
        card.add_css_class("facts-card");
        let add = |name: &str, value: &str| if !value.is_empty() { card.append(&fact(&self.frame, name, value)) };
        add(if about.kind == Kind::AppImage { t!("Size") } else { t!("Installed size") }, &about.size.map(format::size).unwrap_or_default());
        add(t!("Made by"), &about.maker);
        add(t!("Licence"), &about.licence);
        add(t!("Web page"), &about.home);
        add(t!("Comes from"), &about.source);
        if card.first_child().is_some() {
            head.append(&card);
        }
        for (name, text) in [(t!("Description"), about.about.clone()), (t!("Needs"), about.needs.join(", "))] {
            if !text.is_empty() {
                let card = column(6);
                card.add_css_class("card-plain");
                card.add_css_class("event");
                card.append(&words(name, &["event-title"]));
                card.append(&long(&self.frame, &text));
                head.append(&card);
            }
        }
        let waits = gtk::Box::builder().spacing(8).margin_start(4).build();
        waits.append(&gtk::Spinner::builder().spinning(true).build());
        waits.append(&words(t!("Looking at the files…"), &["soft"]));
        waits.set_visible(about.kind != Kind::Flatpak);
        head.append(&waits);
        (head, icon, waits.upcast())
    }
}

impl Reader for Parcel {
    fn widget(&self) -> gtk::Widget {
        self.stage.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: self.files.get().is_some_and(|n| n > 0), ..Can::default() }
    }

    fn facts(&self) -> String {
        match self.files.get() { Some(0) | None => String::new(), Some(n) => tn!("{n} file", "{n} files", n = n) }
    }

    fn find(&self, words: &str, step: i32) {
        if let (Some(tree), Some(frame)) = (&*self.tree.borrow(), self.frame.upgrade()) {
            let (now, all) = tree.find(words, step);
            frame.found(now, all);
        }
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        // The only one that is written as text.
        (self.kind.get() == Some(Kind::Flatpak)).then(|| source_menu(&self.frame))
    }

    fn turn(&self, by: i32) {
        if let Some(tree) = &*self.tree.borrow() {
            tree.turn(by);
        }
    }

    fn changed(&self) {
        self.begin();
    }

    fn leave(&self) {
        self.stop.borrow().cancel();
        self.tree.take();
    }
}

//! A torrent: which files it brings, and where they come from.

use super::tree::Tree;
use super::*;
use crate::viewer::Can;
use obsidra_core::format;
use obsidra_core::kinds::torrent::{self, Torrent};

struct Offer {
    me: Weak<Offer>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    tree: RefCell<Option<Rc<Tree>>>,
    says: RefCell<String>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let offer = Rc::new_cyclic(|me| Offer { me: me.clone(), frame, path, stage: stage(), tree: RefCell::default(), says: RefCell::default() });
    offer.begin();
    offer
}

impl Offer {
    fn begin(&self) {
        let (path, me) = (self.path.clone(), self.me.clone());
        read(move || torrent::read(&path), move |made| {
            let Some(offer) = me.upgrade() else { return };
            match made {
                Ok(torrent) => offer.show(torrent),
                Err(why) => office::fail(offer.frame.upgrade(), &offer.stage, t!("This torrent can’t be shown"), why),
            }
        });
    }

    fn show(&self, torrent: Torrent) {
        let says = format!("{}, {}", tn!("{n} file", "{n} files", n = torrent.files.len()), format::size(torrent.size));
        let head = column(14);
        head.add_css_class("kind-head");
        let top = gtk::Box::builder().spacing(18).build();
        let icon = icons::image(icons::named("a.torrent"), 64);
        icon.set_valign(gtk::Align::Start);
        top.append(&icon);
        let side = column(3);
        side.set_valign(gtk::Align::Center);
        side.set_hexpand(true);
        side.append(&words(&torrent.name, &["title-2"]));
        side.append(&words(&says, &["soft"]));
        if torrent.private {
            side.append(&words(t!("Private: only the trackers below know who has it"), &["soft"]));
        }
        top.append(&side);
        head.append(&top);
        if self.frame.upgrade().is_some() {
            let row = gtk::Box::builder().spacing(8).build();
            let magnet = gtk::Button::builder().child(&adw::ButtonContent::builder().icon_name("insert-link-symbolic").label(t!("Copy the magnet link")).build()).build();
            let (frame, link) = (self.frame.clone(), torrent.magnet.clone());
            magnet.connect_clicked(move |b| {
                b.clipboard().set_text(&link);
                if let Some(frame) = frame.upgrade() {
                    frame.toast(t!("Copied the magnet link"));
                }
            });
            row.append(&magnet);
            head.append(&row);
        }
        let card = column(0);
        card.add_css_class("card-plain");
        card.add_css_class("facts-card");
        let add = |name: &str, value: &str| if !value.is_empty() { card.append(&fact(&self.frame, name, value)) };
        add(t!("Comment"), &torrent.comment);
        add(t!("Made with"), &torrent.maker);
        add(t!("Date"), &torrent.made.map(|d| crate::lang::moment(d, t!("%A, %-d %B %Y, %H:%M"))).unwrap_or_default());
        add(t!("Checksum"), &torrent.hash);
        head.append(&card);
        if !torrent.trackers.is_empty() {
            let card = column(6);
            card.add_css_class("card-plain");
            card.add_css_class("event");
            card.append(&words(t!("Trackers"), &["event-title"]));
            card.append(&long(&self.frame, &torrent.trackers.join("\n")));
            head.append(&card);
        }
        let tree = Tree::new(&head);
        tree.fill(torrent.files);
        put(&self.stage, &tree.widget);
        self.tree.replace(Some(tree));
        self.says.replace(says);
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }
}

impl Reader for Offer {
    fn widget(&self) -> gtk::Widget {
        self.stage.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: self.tree.borrow().is_some(), ..Can::default() }
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        office::elsewhere()
    }

    fn facts(&self) -> String {
        self.says.borrow().clone()
    }

    fn find(&self, words: &str, step: i32) {
        if let (Some(tree), Some(frame)) = (&*self.tree.borrow(), self.frame.upgrade()) {
            let (now, all) = tree.find(words, step);
            frame.found(now, all);
        }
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
        self.tree.take();
    }
}

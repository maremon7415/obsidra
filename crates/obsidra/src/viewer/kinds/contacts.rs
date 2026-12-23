//! Contacts as cards: a click copies a number or an address. Several are listed at the side, where the search narrows them.

use super::*;
use crate::viewer::Can;
use obsidra_core::kinds::cards::{self, Contact, What as Kind};

struct People {
    me: Weak<People>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    outer: adw::Bin,
    tools: gtk::Box,
    side: RefCell<Option<Rc<Side>>>,
    all: RefCell<Rc<Vec<Contact>>>,
    now: Cell<usize>,
    found: RefCell<(String, usize)>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let people = Rc::new_cyclic(|me| People { me: me.clone(), frame, path, stage: stage(), outer: adw::Bin::new(), tools: gtk::Box::builder().build(), side: RefCell::default(), all: RefCell::default(), now: Cell::default(), found: RefCell::default() });
    people.outer.set_child(Some(&people.stage));
    people.begin();
    people
}

/// What a value is, in words.
fn called(what: Kind, of: &str) -> String {
    let kind = match what {
        Kind::Phone => match of {
            "CELL" => return t!("Mobile").into(),
            "FAX" => return t!("Fax").into(),
            "PAGER" => return t!("Pager").into(),
            _ => t!("Phone"),
        },
        Kind::Mail => t!("Mail"),
        Kind::Chat => t!("Chat"),
        Kind::Address => t!("Address"),
        Kind::Web => t!("Web page"),
        Kind::Birthday => t!("Birthday"),
        Kind::Anniversary => t!("Anniversary"),
        Kind::Note => t!("Note"),
    };
    let of = match of {
        "" | "CELL" | "FAX" | "PAGER" => return kind.into(),
        "HOME" => t!("home"),
        "WORK" => t!("work"),
        own => own,
    };
    t!("{kind}, {of}", kind, of)
}

fn date(text: &str) -> String {
    let Some((year, month, day)) = cards::birthday(text) else { return text.into() };
    // A leap year, for those without one.
    let date = glib::DateTime::from_local(year.unwrap_or(2000), month, day, 12, 0, 0.0);
    date.map(|d| crate::lang::date(&d, if year.is_some() { t!("%-d %B %Y") } else { t!("%-d %B") })).unwrap_or_else(|_| text.into())
}

impl People {
    fn begin(&self) {
        let (path, me) = (self.path.clone(), self.me.clone());
        read(move || cards::contacts(&path), move |made| {
            let Some(people) = me.upgrade() else { return };
            match made {
                Ok(all) => people.fill(all),
                Err(why) => office::fail(people.frame.upgrade(), &people.stage, t!("These contacts can’t be shown"), why),
            }
        });
    }

    fn fill(self: &Rc<Self>, all: Vec<Contact>) {
        let all = Rc::new(all);
        self.all.replace(all.clone());
        if all.len() > 1 && self.side.borrow().is_none() {
            let me = self.me.clone();
            self.outer.set_child(None::<&gtk::Widget>);
            let people = self.me.clone();
            let side = Side::new(&self.stage, t!("Contacts"), move |i| {
                let one = people.upgrade().and_then(|p| p.all.borrow().get(i).cloned()).unwrap_or_default();
                Row { mark: Some(initials(&one.name, 32).upcast()), title: one.name, under: one.work }
            }, move |i| if let Some(p) = me.upgrade() { p.show(i) });
            self.tools.append(&side.toggle);
            side.offer(self.frame.upgrade().is_some());
            self.outer.set_child(Some(&side.widget));
            self.side.replace(Some(side));
        }
        let now = self.now.get().min(all.len() - 1);
        if let Some(side) = &*self.side.borrow() {
            side.fill(0..all.len());
            side.select(now);
        }
        self.show(now);
    }

    fn show(&self, i: usize) {
        self.now.set(i);
        let Some(one) = self.all.borrow().get(i).cloned() else { return };
        let page = column(14);
        let top = column(4);
        top.set_margin_bottom(4);
        let face = gtk::Overlay::builder().child(&initials(&one.name, 92)).halign(gtk::Align::Center).margin_bottom(8).build();
        top.append(&face);
        let label = |text: &str, classes: &[&str]| {
            let label = words(text, classes);
            label.set_xalign(0.5);
            label.set_justify(gtk::Justification::Center);
            label
        };
        top.append(&label(if one.name.is_empty() { t!("No name") } else { &one.name }, &["title-2"]));
        for text in [&one.nick, &one.work].into_iter().filter(|t| !t.is_empty() && **t != one.name) {
            top.append(&label(text, &["soft"]));
        }
        page.append(&top);
        // One card for ways to reach them, one for the rest.
        for card in one.facts.chunk_by(|a, b| (a.what < Kind::Birthday) == (b.what < Kind::Birthday)) {
            let list = column(0);
            list.add_css_class("card-plain");
            list.add_css_class("facts-card");
            for f in card {
                let value = if matches!(f.what, Kind::Birthday | Kind::Anniversary) { date(&f.value) } else { f.value.clone() };
                list.append(&fact(&self.frame, &called(f.what, &f.of), &value));
            }
            page.append(&list);
        }
        put(&self.stage, &scrolled(&page, 520));
        if let Some(photo) = one.photo {
            glib::spawn_future_local(async move {
                let made = gio::spawn_blocking(move || crate::thumbs::from_bytes(&photo, 256).as_ref().and_then(crate::thumbs::raw)).await;
                if let Ok(Some(image)) = made {
                    let picture = gtk::Picture::builder().paintable(&image.texture()).content_fit(gtk::ContentFit::Cover).overflow(gtk::Overflow::Hidden).css_classes(["face"]).build();
                    face.add_overlay(&picture);
                }
            });
        }
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }
}

impl Reader for People {
    fn widget(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: self.all.borrow().len() > 1, ..Can::default() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.tools.clone().upcast()]
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        office::elsewhere()
    }

    fn facts(&self) -> String {
        tn!("{n} contact", "{n} contacts", n = self.all.borrow().len())
    }

    /// The list holds only those that have the words in them.
    fn find(&self, words: &str, step: i32) {
        let words = words.trim().to_lowercase();
        let side = self.side.borrow();
        let Some(side) = &*side else { return };
        if self.found.borrow().0 != words {
            let all = self.all.borrow();
            let has = |c: &Contact| [&c.name, &c.nick, &c.work].iter().any(|t| t.to_lowercase().contains(&words)) || c.facts.iter().any(|f| f.value.to_lowercase().contains(&words) || digits(&f.value, &words));
            let fits: Vec<usize> = all.iter().enumerate().filter(|(_, c)| words.is_empty() || has(c)).map(|c| c.0).collect();
            let count = fits.len();
            let next = if fits.contains(&self.now.get()) { None } else { fits.first().copied() };
            side.fill(fits.into_iter());
            if !words.is_empty() && self.frame.upgrade().is_some() {
                side.offer(true);
            }
            self.found.replace((words, count));
            if let Some(next) = next {
                side.select(next);
                self.show(next);
            }
        } else if let Some(next) = side.beside(step).filter(|n| *n != self.now.get()) {
            side.select(next);
            self.show(next);
        }
        if let Some(frame) = self.frame.upgrade() {
            frame.found(side.place(), self.found.borrow().1);
        }
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        Some(source_menu(&self.frame))
    }

    fn turn(&self, by: i32) {
        if let Some((side, next)) = self.side.borrow().as_ref().and_then(|s| Some((s, s.beside(by)?))) {
            side.select(next);
            self.show(next);
        }
    }

    fn changed(&self) {
        self.begin();
    }
}

/// "0301234" finds "+49 (030) 12-34".
fn digits(value: &str, words: &str) -> bool {
    let only = |t: &str| t.chars().filter(char::is_ascii_digit).collect::<String>();
    words.len() > 2 && words.chars().all(|c| c.is_ascii_digit() || " +-()/".contains(c)) && only(value).contains(&only(words))
}

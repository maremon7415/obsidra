//! A letter: who wrote it, its text, and the files that came with it. A mailbox lists its letters at the side.

use super::*;
use crate::viewer::office::pages::{Pages, Reading, print_doc};
use crate::viewer::{Can, Zoom};
use obsidra_core::Cancel;
use obsidra_core::doc::Doc;
use obsidra_core::format;
use obsidra_core::kinds::letter::{self, Letter, Person};
use std::sync::Mutex;

struct Mail {
    me: Weak<Mail>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    outer: adw::Bin,
    tools: gtk::Box,
    side: RefCell<Option<Rc<Side>>>,
    all: RefCell<Rc<Vec<letter::Entry>>>,
    now: RefCell<Option<Arc<Letter>>>,
    text: RefCell<Option<Rc<Pages>>>,
    /// Which letter was asked for last.
    turn: Cell<usize>,
    stop: Cancel,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let mail = Rc::new_cyclic(|me| Mail {
        me: me.clone(),
        frame,
        path,
        stage: stage(),
        outer: adw::Bin::new(),
        tools: gtk::Box::builder().spacing(2).build(),
        side: RefCell::default(),
        all: RefCell::default(),
        now: RefCell::default(),
        text: RefCell::default(),
        turn: Cell::default(),
        stop: Cancel::default(),
    });
    mail.outer.set_child(Some(&mail.stage));
    mail.begin();
    mail
}

fn when(date: Option<i64>, format: &str) -> String {
    date.map(|d| crate::lang::moment(d, format)).unwrap_or_default()
}

impl Mail {
    fn begin(self: &Rc<Self>) {
        let (path, stop, mail) = (self.path.clone(), self.stop.clone(), self.me.clone());
        read(move || match letter::mailbox(&path, &stop)? {
            None => Letter::read(&path, None).map(|l| (vec![], Some(l))),
            Some(all) => Ok((all, None)),
        }, move |made| {
            let Some(mail) = mail.upgrade() else { return };
            match made {
                Ok((_, Some(letter))) => mail.show(letter),
                Ok((all, _)) => mail.many(all),
                Err(why) => office::fail(mail.frame.upgrade(), &mail.stage, t!("This letter can’t be shown"), why),
            }
        });
    }

    fn many(self: &Rc<Self>, all: Vec<letter::Entry>) {
        let all = Rc::new(all);
        self.all.replace(all.clone());
        let mail = self.me.clone();
        // In a box, so that the stage has a new parent before the old one lets go of it.
        self.outer.set_child(None::<&gtk::Widget>);
        let rows = all.clone();
        let side = Side::new(&self.stage, t!("Letters"), move |i| {
            let one = &rows[i];
            let from = if one.from.is_empty() { t!("Unknown sender").to_owned() } else { one.from.clone() };
            let date = when(one.date, t!("%-d %b %Y"));
            Row { mark: Some(initials(&from, 32).upcast()), title: if one.subject.is_empty() { t!("No subject").into() } else { one.subject.clone() }, under: if date.is_empty() { from } else { format!("{from}  ·  {date}") } }
        }, move |i| if let Some(m) = mail.upgrade() { m.open(i) });
        side.fill(0..all.len());
        self.tools.prepend(&side.toggle);
        side.offer(self.frame.upgrade().is_some());
        self.outer.set_child(Some(&side.widget));
        side.select(0);
        self.side.replace(Some(side));
        self.open(0);
    }

    fn open(self: &Rc<Self>, i: usize) {
        self.turn.set(i);
        let Some(at) = self.all.borrow().get(i).map(|e| e.at) else { return };
        let (path, mail) = (self.path.clone(), self.me.clone());
        read(move || Letter::read(&path, Some(at)), move |made| {
            let Some(mail) = mail.upgrade().filter(|m| m.turn.get() == i) else { return };
            match made {
                Ok(letter) => mail.show(letter),
                // The others can still be read.
                Err(why) => put(&mail.stage, &gtk::Label::builder().label(why.to_string()).wrap(true).css_classes(["soft", "nothing"]).build()),
            }
        });
    }

    fn show(self: &Rc<Self>, letter: Letter) {
        let letter = Arc::new(letter);
        self.now.replace(Some(letter.clone()));
        let page = column(0);
        let head = self.head(&letter);
        page.append(&adw::Clamp::builder().maximum_size(760).tightening_threshold(760).child(&head).css_classes(["letter-head"]).build());
        let (source, path, frame) = (letter.clone(), self.path.clone(), self.frame.clone());
        let mail = self.me.clone();
        // The document is made once here to know what it holds, and handed over then.
        read(move || Ok(source.doc(&path, None)), move |made| {
            let (Some(mail), Ok((doc, missing))) = (mail.upgrade(), made) else { return };
            if !mail.now.borrow().as_ref().is_some_and(|l| Arc::ptr_eq(l, &letter)) {
                return;
            }
            if missing > 0 {
                let line = gtk::Box::builder().spacing(8).css_classes(["letter-note"]).build();
                line.append(&gtk::Image::from_icon_name("security-high-symbolic"));
                line.append(&words(&tn!("{n} picture from the internet was not loaded", "{n} pictures from the internet were not loaded", n = missing), &["caption"]));
                head.append(&line);
            }
            if let Some(old) = mail.text.take() {
                old.leave();
            }
            if doc.is_empty() {
                let why = if letter.sealed { t!("This letter is encrypted. Only the app that holds your key can read it.") } else { t!("There is no text in this letter.") };
                page.append(&gtk::Label::builder().label(why).wrap(true).justify(gtk::Justification::Center).max_width_chars(42).vexpand(true).css_classes(["soft", "nothing"]).build());
            } else {
                let text = Pages::of(frame.clone(), mail.path.clone(), once(doc, letter.clone()));
                let widget = text.widget();
                widget.set_vexpand(true);
                page.append(&widget);
                while let Some(old) = mail.tools.last_child().filter(|w| !w.is::<gtk::ToggleButton>()) {
                    mail.tools.remove(&old);
                }
                mail.tools.append(&text.paper_button());
                mail.text.replace(Some(text));
            }
            put(&mail.stage, &page);
            if let Some(frame) = frame.upgrade() {
                frame.refresh();
                frame.make_menu();
            }
        });
    }

    fn head(self: &Rc<Self>, letter: &Arc<Letter>) -> gtk::Box {
        let head = column(10);
        let top = gtk::Box::builder().spacing(14).build();
        let sender = letter.from.first().cloned().unwrap_or(Person { name: t!("Unknown sender").into(), address: String::new() });
        let mark = initials(sender.shown(), 44);
        mark.set_valign(gtk::Align::Start);
        top.append(&mark);
        let side = column(3);
        side.set_hexpand(true);
        let subject = words(if letter.subject.is_empty() { t!("No subject") } else { &letter.subject }, &["letter-subject"]);
        subject.set_selectable(true);
        subject.set_focusable(false);
        side.append(&subject);
        side.append(&self.people(&letter.from, None));
        for (name, all) in [(t!("To"), &letter.to), (t!("Copy to"), &letter.copy)] {
            if !all.is_empty() {
                side.append(&self.people(all, Some(name)));
            }
        }
        let date = when(letter.date, t!("%A, %-d %B %Y, %H:%M"));
        if !date.is_empty() {
            side.append(&words(&date, &["soft", "caption"]));
        }
        top.append(&side);
        head.append(&top);
        if !letter.parts.is_empty() {
            head.append(&self.files(letter));
        }
        head
    }

    /// "To Ben, Carla": a click shows all of them with their addresses.
    fn people(&self, all: &[Person], before: Option<&str>) -> gtk::Widget {
        let short = all.iter().take(12).map(Person::shown).collect::<Vec<_>>().join(", ");
        let long = all.iter().map(|p| if p.name.is_empty() || p.address.is_empty() { p.shown().to_owned() } else { format!("{} <{}>", p.name, p.address) }).collect::<Vec<_>>();
        let line = gtk::Box::builder().spacing(6).build();
        if let Some(before) = before {
            line.append(&gtk::Label::builder().label(before).valign(gtk::Align::Baseline).css_classes(["soft"]).build());
        }
        // Who wrote it is what a swindler lies about: the address is always seen.
        let text = if before.is_none() { long.join(", ") } else { short };
        let label = gtk::Label::builder().label(&text).xalign(0.0).valign(gtk::Align::Baseline).ellipsize(pango::EllipsizeMode::End).build();
        line.append(&label);
        let button = gtk::Button::builder().child(&line).halign(gtk::Align::Start).css_classes(["flat", "letter-people"]).tooltip_text(t!("Show the addresses")).build();
        let (open, full) = (Cell::new(false), long.join("\n"));
        button.connect_clicked(move |_| {
            open.set(!open.get());
            label.set_label(if open.get() { &full } else { &text });
            label.set_ellipsize(if open.get() { pango::EllipsizeMode::None } else { pango::EllipsizeMode::End });
            label.set_wrap(open.get());
            label.set_wrap_mode(pango::WrapMode::WordChar);
        });
        button.upcast()
    }

    fn files(&self, letter: &Arc<Letter>) -> gtk::Widget {
        let row = gtk::Box::builder().spacing(6).build();
        for part in letter.parts.iter().take(200) {
            let line = gtk::Box::builder().spacing(8).build();
            line.append(&icons::image(icons::named(&part.name), 20));
            line.append(&gtk::Label::new(Some(&short(&part.name))));
            line.append(&gtk::Label::builder().label(format::size(part.bytes.len() as u64)).css_classes(["soft", "caption"]).build());
            let chip = gtk::Button::builder().child(&line).css_classes(["flat", "file-chip"]).tooltip_text(&part.name).build();
            chip.update_property(&[gtk::accessible::Property::Label(&t!("Open {name}", name = part.name))]);
            let (frame, one) = (self.frame.clone(), part.clone());
            chip.connect_clicked(glib::clone!(#[strong] frame, #[strong] one, move |_| if let Some(frame) = frame.upgrade() {
                open_inside(&frame, &one.name, one.bytes.clone());
            }));
            ui::on_context(&chip, glib::clone!(#[weak] chip, move |at| {
                let run = |open: bool| -> Box<dyn Fn()> {
                    let (frame, one) = (frame.clone(), one.clone());
                    Box::new(move || if let Some(frame) = frame.upgrade() {
                        if open { open_inside(&frame, &one.name, one.bytes.clone()) } else { save_inside(&frame, vec![(one.name.clone(), one.bytes.clone())]) }
                    })
                };
                ui::popup(&chip, at, vec![(t!("Open"), run(true)), (t!("Save as…"), run(false))]);
            }));
            row.append(&chip);
        }
        let line = gtk::Box::builder().spacing(6).build();
        let scroll = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).propagate_natural_width(true).child(&row).css_classes(["file-chips"]).build();
        line.append(&scroll);
        if self.frame.upgrade().is_some() {
            let name = if letter.parts.len() == 1 { t!("Save the file") } else { t!("Save all files") };
            let save = ui::icon_button("document-save-symbolic", name);
            let (frame, letter) = (self.frame.clone(), letter.clone());
            save.connect_clicked(move |_| if let Some(frame) = frame.upgrade() {
                save_inside(&frame, letter.parts.iter().map(|p| (p.name.clone(), p.bytes.clone())).collect());
            });
            line.append(&save);
        }
        line.upcast()
    }
}

/// A long name without its middle. A label that shortens itself would leave nothing in a row that scrolls.
fn short(name: &str) -> String {
    let all: Vec<char> = name.chars().collect();
    if all.len() <= 28 { name.into() } else { format!("{}…{}", all[..15].iter().collect::<String>().trim_end(), all[all.len() - 11..].iter().collect::<String>()) }
}

/// Hands over the document that is there already, and makes it anew for the next time.
fn once(doc: Doc, letter: Arc<Letter>) -> Reading {
    let ready = Mutex::new(Some(doc));
    Arc::new(move |path| Ok(ready.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_else(|| letter.doc(path, None).0)))
}

/// The head of a letter for paper.
fn printed(letter: &Letter) -> String {
    let safe = |text: &str| glib::markup_escape_text(text).to_string();
    let people = |all: &[Person]| all.iter().map(|p| if p.name.is_empty() || p.address.is_empty() { p.shown().to_owned() } else { format!("{} <{}>", p.name, p.address) }).collect::<Vec<_>>().join(", ");
    let lines = [(t!("From"), people(&letter.from)), (t!("To"), people(&letter.to)), (t!("Copy to"), people(&letter.copy)), (t!("Date"), when(letter.date, t!("%A, %-d %B %Y, %H:%M"))), (t!("Files"), letter.parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", "))];
    let rows: String = lines.iter().filter(|l| !l.1.is_empty()).map(|(name, value)| format!("<tr><td valign=top style='color:#5f6b69;padding:1px 14px 1px 0'>{}</td><td style='padding:1px 0'>{}</td></tr>", safe(name), safe(value))).collect();
    format!("<h2>{}</h2><table>{rows}</table><hr>", safe(&letter.subject))
}

impl Reader for Mail {
    fn widget(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }

    fn can(&self) -> Can {
        let text = self.text.borrow().as_ref().map(|t| t.can()).unwrap_or_default();
        Can { print: self.now.borrow().is_some(), ..text }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.tools.clone().upcast()]
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        office::elsewhere()
    }

    fn facts(&self) -> String {
        let text = self.text.borrow().as_ref().map(|t| t.facts()).unwrap_or_default();
        match self.all.borrow().len() {
            0 => text,
            all => t!("Letter {number} of {count} · {facts}", number = self.turn.get() + 1, count = all, facts = text),
        }
    }

    fn zoom(&self, how: Zoom) {
        if let Some(text) = &*self.text.borrow() {
            text.zoom(how);
        }
    }

    fn find(&self, words: &str, step: i32) {
        if let Some(text) = &*self.text.borrow() {
            text.find(words, step);
        }
    }

    fn print(&self) {
        let (Some(frame), Some(letter)) = (self.frame.upgrade(), self.now.borrow().clone()) else { return };
        let (path, head) = (self.path.clone(), printed(&letter));
        read(move || Ok(letter.doc(&path, Some(&head)).0), move |doc| if let Ok(doc) = doc { print_doc(&frame, Arc::new(doc)) });
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        Some(source_menu(&self.frame))
    }

    fn turn(&self, by: i32) {
        let next = self.side.borrow().as_ref().and_then(|s| s.beside(by).inspect(|i| s.select(*i)));
        match (next, self.me.upgrade(), &*self.text.borrow()) {
            (Some(i), Some(mail), _) => mail.open(i),
            (_, _, Some(text)) => text.turn(by),
            _ => {}
        }
    }

    fn changed(&self) {
        if let Some(mail) = self.me.upgrade().filter(|_| self.all.borrow().is_empty()) {
            mail.begin();
        }
    }

    fn leave(&self) {
        self.stop.cancel();
        if let Some(text) = self.text.take() {
            text.leave();
        }
        self.now.take();
    }
}

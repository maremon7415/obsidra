//! A database: its tables at the side, their rows in the grid that shows sheets, and how they are made.

use super::*;
use crate::viewer::office::sheet::Sheets;
use crate::viewer::{Can, Zoom};
use obsidra_core::Cancel;
use obsidra_core::kinds::database::{Column, Database, Rows, is_database};

struct Tables {
    me: Weak<Tables>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    /// The rows, or how the table is made.
    pages: gtk::Stack,
    outer: adw::Bin,
    tools: gtk::Box,
    structure: gtk::ToggleButton,
    note: adw::Banner,
    cells: Rc<Sheets>,
    side: RefCell<Option<Rc<Side>>>,
    base: RefCell<Option<Arc<Database>>>,
    rows: RefCell<Option<Arc<Rows>>>,
    counts: RefCell<Vec<Option<u64>>>,
    now: Cell<usize>,
    stop: RefCell<Cancel>,
    saving: RefCell<Cancel>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let stage = stage();
    let structure = gtk::ToggleButton::builder().focus_on_click(false).icon_name("document-properties-symbolic").tooltip_text(t!("Structure of the table")).css_classes(["flat"]).valign(gtk::Align::Center).visible(false).build();
    structure.update_property(&[gtk::accessible::Property::Label(t!("Structure of the table"))]);
    let tables = Rc::new_cyclic(|me| Tables {
        me: me.clone(),
        cells: Sheets::empty(frame.clone(), path.clone()),
        frame,
        path,
        stage,
        pages: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vexpand(true).build(),
        outer: adw::Bin::new(),
        tools: gtk::Box::builder().spacing(2).build(),
        structure,
        note: adw::Banner::new(""),
        side: RefCell::default(),
        base: RefCell::default(),
        rows: RefCell::default(),
        counts: RefCell::default(),
        now: Cell::default(),
        stop: RefCell::default(),
        saving: RefCell::default(),
    });
    tables.pages.add_named(&tables.cells.widget(), Some("rows"));
    tables.outer.set_child(Some(&tables.stage));
    tables.structure.connect_toggled(glib::clone!(#[weak] tables, move |b| if b.is_active() { tables.show_structure() } else { tables.pages.set_visible_child_name("rows") }));
    tables.begin();
    tables
}

impl Tables {
    fn begin(&self) {
        let (path, me) = (self.path.clone(), self.me.clone());
        read(move || Database::open(&path), move |made| {
            let Some(tables) = me.upgrade() else { return };
            match made {
                Ok(base) => tables.fill(base),
                // Many files are called ".db" and are something else.
                Err(Trouble::Damaged) if !is_database(&tables.path) && tables.frame.upgrade().is_some() => if let Some(f) = tables.frame.upgrade() { f.show_as(crate::viewer::text::make) },
                Err(why) => office::fail(tables.frame.upgrade(), &tables.stage, t!("This database can’t be shown"), why),
            }
        });
    }

    fn fill(self: &Rc<Self>, base: Database) {
        let base = Arc::new(base);
        // The same table again, after the file was read anew.
        let last = self.base.replace(Some(base.clone())).and_then(|b| Some(b.tables.get(self.now.get())?.name.clone()));
        let now = last.and_then(|n| base.tables.iter().position(|t| t.name == n)).unwrap_or(0);
        self.counts.replace(vec![None; base.tables.len()]);
        self.note.set_title(base.note.unwrap_or_default());
        self.note.set_revealed(base.note.is_some());
        if base.tables.is_empty() {
            return put(&self.stage, &gtk::Label::builder().label(t!("There are no tables in this database.")).wrap(true).css_classes(["soft", "nothing"]).build());
        }
        if self.side.borrow().is_none() {
            let page = column(0);
            page.append(&self.note);
            page.append(&self.pages);
            put(&self.stage, &page);
            let (me, picked) = (self.me.clone(), self.me.clone());
            self.outer.set_child(None::<&gtk::Widget>);
            let side = Side::new(&self.stage, t!("Tables"), move |i| me.upgrade().map(|t| t.row(i)).unwrap_or_default(), move |i| if let Some(t) = picked.upgrade() { t.show(i) });
            self.tools.append(&side.toggle);
            self.tools.append(&self.structure);
            self.cells.tools().iter().for_each(|w| self.tools.append(w));
            self.structure.set_visible(true);
            side.offer(self.frame.upgrade().is_some() && base.tables.len() > 1);
            self.outer.set_child(Some(&side.widget));
            self.side.replace(Some(side));
        }
        if let Some(side) = &*self.side.borrow() {
            side.fill(0..base.tables.len());
            side.select(now);
        }
        self.show(now);
        let stop = Cancel::default();
        self.stop.replace(stop.clone()).cancel();
        let (send, come) = async_channel::unbounded();
        gio::spawn_blocking(move || base.count(&stop, |i, n| _ = send.send_blocking((i, n))));
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            while let Ok(first) = come.recv().await {
                let Some(tables) = me.upgrade() else { return };
                let news: Vec<_> = std::iter::once(first).chain(std::iter::from_fn(|| come.try_recv().ok())).collect();
                for (i, n) in &news {
                    if let Some(slot) = tables.counts.borrow_mut().get_mut(*i) {
                        *slot = Some(*n);
                    }
                }
                if let Some(side) = &*tables.side.borrow() {
                    side.again(news.iter().map(|n| n.0));
                }
            }
        });
    }

    fn row(&self, i: usize) -> Row {
        let base = self.base.borrow();
        let Some(table) = base.as_ref().and_then(|b| b.tables.get(i)) else { return Row::default() };
        let under = match (table.view, self.counts.borrow().get(i).copied().flatten()) {
            (true, _) => t!("View").into(),
            (_, Some(n)) => tn!("{n} row", "{n} rows", n = n),
            // So that the rows do not jump when it comes.
            _ => "…".into(),
        };
        Row { title: table.name.clone(), under, mark: None }
    }

    fn show(&self, i: usize) {
        self.now.set(i);
        let Some(base) = self.base.borrow().clone() else { return };
        let me = self.me.clone();
        read(move || base.rows(i), move |rows| {
            let Some(tables) = me.upgrade().filter(|t| t.now.get() == i) else { return };
            match rows {
                Ok(rows) => {
                    tables.rows.replace(Some(rows.clone()));
                    tables.cells.show_rows(rows);
                    if tables.structure.is_active() {
                        tables.show_structure();
                    } else {
                        tables.pages.set_visible_child_name("rows");
                    }
                }
                // Tables that a module makes up, which is not here.
                Err(_) => {
                    tables.rows.take();
                    tables.show_structure();
                }
            }
            if let Some(frame) = tables.frame.upgrade() {
                frame.refresh();
                frame.make_menu();
            }
        });
    }

    fn show_structure(&self) {
        let (Some(base), i, me) = (self.base.borrow().clone(), self.now.get(), self.me.clone()) else { return };
        let of = base.clone();
        read(move || of.columns(i), move |columns| {
            let Some(tables) = me.upgrade().filter(|t| t.now.get() == i) else { return };
            let page = tables.structure_page(&base, i, &columns.unwrap_or_default());
            if let Some(old) = tables.pages.child_by_name("structure") {
                tables.pages.remove(&old);
            }
            tables.pages.add_named(&page, Some("structure"));
            tables.pages.set_visible_child_name("structure");
        });
    }

    fn structure_page(&self, base: &Database, i: usize, columns: &[Column]) -> gtk::Widget {
        let page = column(14);
        page.append(&words(&base.tables[i].name, &["title-2"]));
        if self.rows.borrow().is_none() {
            page.append(&words(t!("The rows of this table can’t be read here."), &["soft"]));
        }
        if !columns.is_empty() {
            let card = column(0);
            card.add_css_class("card-plain");
            card.add_css_class("facts-card");
            for c in columns {
                let line = gtk::Box::builder().spacing(12).css_classes(["structure-row"]).build();
                let name = words(&c.name, &["event-title"]);
                name.set_hexpand(true);
                line.append(&name);
                let mut about = vec![];
                if !c.usual.is_empty() {
                    about.push(t!("otherwise {value}", value = c.usual));
                }
                if c.key {
                    about.push(t!("key").into());
                } else if c.needed {
                    about.push(t!("never empty").into());
                }
                line.append(&words(&about.join(", "), &["soft", "caption"]));
                line.append(&gtk::Label::builder().label(&c.kind).xalign(1.0).css_classes(["structure-kind"]).build());
                card.append(&line);
            }
            page.append(&card);
        }
        for sql in base.tables[i].sql.iter().filter(|s| !s.is_empty()) {
            let card = gtk::Box::builder().spacing(8).css_classes(["card-plain", "sql"]).build();
            let text = words(sql, &["monospace"]);
            text.set_hexpand(true);
            card.append(&text);
            let button = ui::icon_button("edit-copy-symbolic", t!("Copy"));
            button.set_valign(gtk::Align::Start);
            let (frame, sql) = (self.frame.clone(), sql.clone());
            button.connect_clicked(move |b| copy(b, &frame, &sql));
            card.append(&button);
            page.append(&card);
        }
        scrolled(&page, 640).upcast()
    }

    /// Saves the whole table as text with commas, which any sheet can read.
    fn export(&self) {
        let (Some(frame), Some(rows)) = (self.frame.upgrade(), self.rows.borrow().clone()) else { return };
        let stop = Cancel::default();
        self.saving.replace(stop.clone()).cancel();
        glib::spawn_future_local(async move {
            let name: String = rows.table.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).take(60).collect();
            let ask = Ask { what: What::Save, title: t!("Save the table").into(), name: Some(format!("{name}.csv").into()), app: "obsidra:view".into(), ..Ask::default() };
            let Some(to) = chooser::ask(&frame.window, ask).await.and_then(|a| a.path()) else { return };
            let shown = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let halt = stop.clone();
            frame.notice("export", &t!("Saving “{name}”…", name = shown), vec![(t!("Cancel"), Box::new(move |_: &Rc<Frame>| halt.cancel()))]);
            let work = stop.clone();
            let saved = gio::spawn_blocking(move || rows.export(&to, &work)).await;
            frame.unnotice("export");
            match saved {
                Ok(Ok(())) => frame.toast(&t!("Saved as “{name}”", name = shown)),
                _ if stop.is_cancelled() => frame.toast(t!("Cancelled")),
                Ok(Err(e)) => frame.toast(&t!("The table was not saved. {why}", why = e.downcast_ref::<std::io::Error>().map_or_else(|| e.to_string(), ops::explain))),
                Err(_) => frame.toast(t!("Something went wrong.")),
            }
        });
    }
}

impl Reader for Tables {
    fn widget(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { save: false, type_in: false, print: false, ..self.cells.can() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.tools.clone().upcast()]
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        office::elsewhere()
    }

    fn facts(&self) -> String {
        match (&*self.base.borrow(), &*self.rows.borrow()) {
            (Some(base), Some(_)) => if base.tables.len() == 1 { self.cells.facts() } else { format!("{} · {}", tn!("{n} table", "{n} tables", n = base.tables.len()), self.cells.facts()) },
            (Some(base), _) => tn!("{n} table", "{n} tables", n = base.tables.len()),
            _ => String::new(),
        }
    }

    fn zoom(&self, how: Zoom) {
        self.cells.zoom(how);
    }

    fn find(&self, words: &str, step: i32) {
        self.structure.set_active(false);
        self.cells.find(words, step);
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        self.rows.borrow().as_ref()?;
        let (menu, actions) = (gio::Menu::new(), gio::SimpleActionGroup::new());
        menu.append(Some(t!("Save the table as CSV…")), Some("read.export"));
        let export = gio::SimpleAction::new("export", None);
        let me = self.me.clone();
        export.connect_activate(move |_, _| if let Some(t) = me.upgrade() { t.export() });
        actions.add_action(&export);
        Some((menu, actions))
    }

    fn turn(&self, by: i32) {
        if let Some((side, next)) = self.side.borrow().as_ref().and_then(|s| Some((s, s.beside(by)?))) {
            side.select(next);
            self.show(next);
        }
    }

    /// Some programs write every few seconds: the rows do not run away under the reader's eyes.
    fn changed(&self) {
        let me = self.me.clone();
        match self.frame.upgrade() {
            Some(frame) => frame.notice("changed", t!("Another app changed this database."), vec![(t!("Read it again"), Box::new(move |f: &Rc<Frame>| {
                f.unnotice("changed");
                if let Some(t) = me.upgrade() {
                    t.begin();
                }
            }))]),
            None => self.begin(),
        }
    }

    fn leave(&self) {
        self.stop.borrow().cancel();
        self.saving.borrow().cancel();
        self.cells.leave();
        self.rows.take();
        self.base.take();
    }
}

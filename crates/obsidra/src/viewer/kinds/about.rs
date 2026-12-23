//! Programs and libraries, certificates and keys, compiled modules, tables of data and subtitles: what there is to
//! know about them, and lists that can be sorted and looked through.

use super::*;
use crate::viewer::Can;
use gtk::gdk;
use obsidra_core::about::{self, About, Card, Table, Tone, Value};
use obsidra_core::format;

struct Facts {
    me: Weak<Facts>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    pages: RefCell<Option<gtk::Stack>>,
    lists: RefCell<Vec<Rc<List>>>,
    as_text: gtk::Button,
    says: RefCell<String>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let as_text = gtk::Button::builder().label(t!("Show the text")).action_name("view.as-text").focus_on_click(false).css_classes(["flat"]).valign(gtk::Align::Center).visible(false).build();
    let facts = Rc::new_cyclic(|me| Facts { me: me.clone(), frame, path, stage: stage(), pages: RefCell::default(), lists: RefCell::default(), as_text, says: RefCell::default() });
    facts.begin();
    facts
}

impl Facts {
    fn begin(&self) {
        let (path, me) = (self.path.clone(), self.me.clone());
        read(move || about::read(&path), move |made| {
            let Some(facts) = me.upgrade() else { return };
            match (made, facts.frame.upgrade()) {
                (Ok(about), _) => facts.show(about),
                // Many endings are used for other things too. Its text or bytes are always there.
                (Err(Trouble::Damaged | Trouble::Empty), Some(frame)) => frame.show_as(crate::viewer::text::make),
                (Err(why), frame) => office::fail(frame, &facts.stage, t!("This file can’t be shown"), why),
            }
        });
    }

    fn show(&self, about: About) {
        let last = self.pages.borrow().as_ref().and_then(|p| p.visible_child_name());
        self.as_text.set_visible(about.text);
        let mut says = about.line.clone();
        let pages = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).hexpand(true).vexpand(true).build();
        if !about.cards.is_empty() {
            pages.add_titled(&self.front(&about), Some("front"), t!("Overview"));
        } else if let [only] = &about.tables[..] {
            says = [about.title.as_str(), &about.line, if only.more { t!("There are more, which are left out") } else { "" }].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
        }
        let mut lists = vec![];
        for (i, table) in about.tables.into_iter().enumerate() {
            let title = format!("{}  {}{}", table.name, obsidra_core::lang::number(table.rows.len() as u64), if table.more { "+" } else { "" });
            let list = List::new(table, self.frame.clone());
            pages.add_titled(&list.widget, Some(&i.to_string()), &title);
            lists.push(list);
        }
        self.lists.replace(lists);
        let page = column(0);
        if pages.pages().n_items() > 1 {
            let switch = gtk::StackSwitcher::builder().stack(&pages).halign(gtk::Align::Center).css_classes(["about-tabs"]).build();
            let scroll = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&switch).css_classes(["about-strip"]).build();
            page.append(&scroll);
        }
        page.append(&pages);
        if let Some(last) = last.filter(|l| pages.child_by_name(l).is_some()) {
            pages.set_visible_child_name(&last);
        }
        self.pages.replace(Some(pages));
        self.says.replace(says);
        put(&self.stage, &page);
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn front(&self, about: &About) -> gtk::Widget {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let page = column(18);
        let top = gtk::Box::builder().spacing(18).build();
        let icon = icons::image(icons::named(if about.program { "a.so" } else { &name }), 64);
        icon.set_valign(gtk::Align::Start);
        top.append(&icon);
        let side = column(3);
        side.set_valign(gtk::Align::Center);
        side.set_hexpand(true);
        side.append(&words(if about.title.is_empty() { &name } else { &about.title }, &["title-2"]));
        side.append(&words(&about.line, &["soft"]));
        top.append(&side);
        page.append(&top);
        // The values of all cards stand below each other.
        let names = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        about.cards.iter().for_each(|c| page.append(&self.card(c, &names)));
        scrolled(&page, 680).upcast()
    }

    fn card(&self, card: &Card, names: &gtk::SizeGroup) -> gtk::Box {
        let whole = column(6);
        if !card.title.is_empty() {
            whole.append(&words(&card.title, &["heading"]));
        }
        if let Some((tone, text)) = &card.note {
            let (icon, class) = match tone {
                Tone::Good => ("object-select-symbolic", "good"),
                Tone::Warning => ("dialog-warning-symbolic", "warned"),
                Tone::Bad => ("dialog-error-symbolic", "bad"),
            };
            let line = gtk::Box::builder().spacing(10).css_classes(["about-note", class]).build();
            line.append(&gtk::Image::builder().icon_name(icon).valign(gtk::Align::Start).build());
            let label = words(text, &[]);
            label.set_hexpand(true);
            line.append(&label);
            whole.append(&line);
        }
        if !card.facts.is_empty() {
            let facts = column(0);
            facts.add_css_class("card-plain");
            facts.add_css_class("facts-card");
            for (name, value) in &card.facts {
                let line = fact(&self.frame, name, &shown(value));
                if matches!(value, Value::Code(_) | Value::Address(_)) {
                    line.add_css_class("code");
                }
                if let Some(name) = line.child().and_then(|c| c.first_child()).and_downcast::<gtk::Label>() {
                    name.set_wrap(false);
                    names.add_widget(&name);
                }
                facts.append(&line);
            }
            whole.append(&facts);
        }
        whole
    }

    /// The list on the screen.
    fn list(&self) -> Option<Rc<List>> {
        let at = self.pages.borrow().as_ref()?.visible_child_name()?;
        self.lists.borrow().get(at.parse::<usize>().ok()?).cloned()
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::Text(t) | Value::Code(t) => t.clone(),
        Value::Time(at) => crate::lang::moment(*at, t!("%-d %B %Y, %H:%M")),
        Value::Size(n) => format::size(*n),
        Value::Number(n) => obsidra_core::lang::number(*n),
        Value::Address(0) => String::new(),
        Value::Address(n) => format!("0x{n:x}"),
        Value::Moment(ms) => about::moment(*ms),
    }
}

impl Reader for Facts {
    fn widget(&self) -> gtk::Widget {
        self.stage.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: !self.lists.borrow().is_empty(), ..Can::default() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.as_text.clone().upcast()]
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        office::elsewhere()
    }

    fn facts(&self) -> String {
        self.says.borrow().clone()
    }

    fn find(&self, words: &str, step: i32) {
        let list = self.list().filter(|l| step != 0 || words.is_empty() || l.has(words)).or_else(|| {
            if words.is_empty() {
                return None;
            }
            // From a page without it, it goes to the first list that has it.
            let lists = self.lists.borrow();
            let Some(at) = lists.iter().position(|l| l.has(words)) else { return self.list().or(lists.first().cloned()) };
            self.pages.borrow().as_ref()?.set_visible_child_name(&at.to_string());
            lists.get(at).cloned()
        });
        match list {
            Some(list) => list.find(words, step),
            None => if let Some(frame) = self.frame.upgrade() { frame.found(0, 0) },
        }
    }

    fn turn(&self, by: i32) {
        match self.list() {
            Some(list) => scroll_page(&list.view, by),
            None => if let Some(scroll) = self.pages.borrow().as_ref().and_then(|p| p.visible_child()).and_downcast::<gtk::ScrolledWindow>() {
                let at = scroll.vadjustment();
                at.set_value(at.value() + at.page_size() * 0.9 * f64::from(by));
            },
        }
    }

    fn changed(&self) {
        self.begin();
    }

    fn leave(&self) {
        self.lists.take();
    }
}

/// A table of which only the rows on the screen are widgets.
struct List {
    me: Weak<List>,
    frame: Weak<Frame>,
    widget: gtk::ScrolledWindow,
    view: gtk::ColumnView,
    pick: gtk::SingleSelection,
    rows: gtk::StringList,
    table: Arc<Table>,
    words: RefCell<String>,
    /// Counts what was asked for, so that only the last answer is shown.
    turn: Cell<u32>,
}

impl List {
    fn new(table: Table, frame: Weak<Frame>) -> Rc<Self> {
        let table = Arc::new(table);
        let rows = gtk::StringList::new(&[]);
        let pick = gtk::SingleSelection::builder().model(&rows).autoselect(false).can_unselect(true).build();
        let view = gtk::ColumnView::builder().model(&pick).show_column_separators(false).reorderable(false).css_classes(["about-list"]).build();
        view.update_property(&[gtk::accessible::Property::Label(&table.name)]);
        for (i, head) in table.heads.iter().enumerate() {
            let first = table.rows.first().map(|r| r[i].clone());
            let right = matches!(first, Some(Value::Size(_) | Value::Number(_) | Value::Address(_)));
            let code = matches!(first, Some(Value::Code(_) | Value::Address(_) | Value::Moment(_)));
            let wide = i == table.wide;
            let factory = gtk::SignalListItemFactory::new();
            factory.connect_setup(move |_, item| {
                let label = gtk::Label::builder().xalign(if right { 1.0 } else { 0.0 }).yalign(0.0).build();
                if wide {
                    // Several lines are only in subtitles.
                    label.set_ellipsize(pango::EllipsizeMode::End);
                }
                if code { label.add_css_class("monospace") }
                if !wide { label.add_css_class("soft") }
                item.downcast_ref::<gtk::ListItem>().expect("list items").set_child(Some(&label));
            });
            let of = table.clone();
            factory.connect_bind(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().expect("list items");
                let (Some(row), Some(label)) = (number(item).and_then(|n| of.rows.get(n)), item.child().and_downcast::<gtk::Label>()) else { return };
                let text = shown(&row[i]);
                label.set_tooltip_text(Some(&text).filter(|t| wide && t.chars().count() > 40).map(String::as_str));
                label.set_label(&text);
            });
            let column = gtk::ColumnViewColumn::builder().title(*head).factory(&factory).expand(wide).resizable(true).build();
            // Only says that the heading can be clicked. The sorting happens away from the interface.
            column.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
            view.append_column(&column);
        }
        let widget = gtk::ScrolledWindow::builder().child(&view).hexpand(true).vexpand(true).build();
        let list = Rc::new_cyclic(|me| List { me: me.clone(), frame, widget, view, pick, rows, table, words: RefCell::default(), turn: Cell::default() });
        if let Some(sorter) = list.view.sorter() {
            sorter.connect_changed(glib::clone!(#[weak] list, move |_, _| list.fill(None)));
        }
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak] list, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            if key == gdk::Key::c && mods.contains(gdk::ModifierType::CONTROL_MASK) && let Some(text) = list.picked() {
                copy(&list.view, &list.frame, &text);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }));
        list.view.add_controller(keys);
        list.view.connect_activate(glib::clone!(#[weak] list, move |_, _| if let Some(text) = list.picked() {
            copy(&list.view, &list.frame, &text);
        }));
        list.fill(None);
        list
    }

    /// What is worth copying of the chosen row.
    fn picked(&self) -> Option<String> {
        let at = self.pick.selected_item().and_downcast::<gtk::StringObject>()?.string().parse::<usize>().ok()?;
        self.table.rows.get(at).map(|r| shown(&r[self.table.wide]))
    }

    fn has(&self, words: &str) -> bool {
        matching(&self.table, words).next().is_some()
    }

    /// Lists the rows with the words in the order of the heading that was clicked, and goes to one of them.
    fn fill(&self, then: Option<i32>) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        let order = self.view.sorter().and_downcast::<gtk::ColumnViewSorter>().and_then(|s| {
            let column = s.primary_sort_column()?;
            let at = (0..self.table.heads.len() as u32).find(|i| self.view.columns().item(*i).is_some_and(|c| c == *column.upcast_ref::<glib::Object>()))?;
            Some((at as usize, s.primary_sort_order() == gtk::SortType::Descending))
        });
        let (table, words, me) = (self.table.clone(), self.words.borrow().clone(), self.me.clone());
        read(move || {
            let mut rows: Vec<u32> = matching(&table, &words).collect();
            if let Some((column, down)) = order {
                let of = |i: &u32| &table.rows[*i as usize][column];
                rows.sort_by(|a, b| compare(of(a), of(b)));
                if down {
                    rows.reverse();
                }
            }
            Ok(rows.iter().map(u32::to_string).collect::<Vec<_>>())
        }, move |made| {
            let (Some(list), Ok(rows)) = (me.upgrade(), made) else { return };
            if list.turn.get() != turn {
                return;
            }
            list.rows.splice(0, list.rows.n_items(), &rows.iter().map(String::as_str).collect::<Vec<_>>());
            if let Some(step) = then {
                list.step(step);
            }
        });
    }

    fn find(&self, words: &str, step: i32) {
        if self.words.replace(words.to_owned()) == words {
            return self.step(step);
        }
        self.pick.set_selected(gtk::INVALID_LIST_POSITION);
        self.fill(Some(0));
    }

    fn step(&self, step: i32) {
        let Some(frame) = self.frame.upgrade() else { return };
        let all = self.rows.n_items();
        if all == 0 || self.words.borrow().is_empty() {
            return frame.found(0, 0);
        }
        let now = match self.pick.selected() {
            gtk::INVALID_LIST_POSITION => 0,
            at => (i64::from(at) + i64::from(step)).rem_euclid(i64::from(all)) as u32,
        };
        self.view.scroll_to(now, None, gtk::ListScrollFlags::SELECT, None);
        frame.found(now as usize + 1, all as usize);
    }
}

fn matching(table: &Table, words: &str) -> impl Iterator<Item = u32> {
    let words = words.to_lowercase();
    let has = move |v: &Value| matches!(v, Value::Text(t) | Value::Code(t) if t.to_lowercase().contains(&words));
    (0..table.rows.len() as u32).filter(move |i| table.rows[*i as usize].iter().any(&has))
}

fn compare(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a, b) {
        (Value::Size(a), Value::Size(b)) | (Value::Number(a), Value::Number(b)) | (Value::Address(a), Value::Address(b)) => a.cmp(b),
        (Value::Time(a), Value::Time(b)) | (Value::Moment(a), Value::Moment(b)) => a.cmp(b),
        (Value::Text(a) | Value::Code(a), Value::Text(b) | Value::Code(b)) => match (a.parse::<f64>(), b.parse::<f64>()) {
            (Ok(a), Ok(b)) => a.total_cmp(&b),
            _ => a.cmp(b),
        },
        _ => std::cmp::Ordering::Equal,
    }
}

//! A calendar as a list of days with their events, from today on; what lies before is above.

use super::*;
use crate::viewer::Can;
use obsidra_core::kinds::cards::{self, Calendar, Event, Every, Rule, When};

/// One line of the list.
#[derive(Clone, Copy, PartialEq)]
enum Item {
    Todos,
    /// Between what was and what comes.
    Today,
    /// Year and month.
    Month(i32, i32),
    /// Which event, and whether it is the first of its day.
    Event(usize, bool),
}

struct Days {
    me: Weak<Days>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    calendar: RefCell<Rc<Calendar>>,
    items: RefCell<Rc<Vec<Item>>>,
    pick: gtk::SingleSelection,
    rows: gtk::StringList,
    list: gtk::ListView,
    /// What the search found, and for which words.
    found: RefCell<(String, Vec<u32>)>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let rows = gtk::StringList::new(&[]);
    let pick = gtk::SingleSelection::builder().model(&rows).autoselect(false).can_unselect(true).build();
    let days = Rc::new_cyclic(|me| Days {
        me: me.clone(),
        frame,
        path,
        stage: stage(),
        calendar: RefCell::default(),
        items: RefCell::default(),
        list: gtk::ListView::builder().model(&pick).css_classes(["kind-list"]).build(),
        pick,
        rows,
        found: RefCell::default(),
    });
    days.list.update_property(&[gtk::accessible::Property::Label(t!("Events"))]);
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(glib::clone!(#[weak] days, move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("list items");
        let Some(what) = number(item).and_then(|i| days.items.borrow().get(i).copied()) else { return };
        let row = days.row(what);
        // The rows are wider than what is good to read.
        item.set_child(Some(&adw::Clamp::builder().maximum_size(760).tightening_threshold(760).child(&row).build()));
        item.set_selectable(matches!(what, Item::Event(..)));
        item.set_activatable(false);
    }));
    factory.connect_unbind(|_, item| item.downcast_ref::<gtk::ListItem>().expect("list items").set_child(None::<&gtk::Widget>));
    days.list.set_factory(Some(&factory));
    days.begin();
    days
}

/// The time in the reader's own zone. A whole day is the same day everywhere.
fn local(when: &When) -> Option<glib::DateTime> {
    let zone = match (&when.zone, when.whole_day) {
        (None, _) | (_, true) => glib::TimeZone::local(),
        (Some(name), _) if name == "UTC" => glib::TimeZone::utc(),
        (Some(name), _) => {
            // Some programs write "/example.org/Europe/Berlin".
            let parts: Vec<&str> = name.trim_matches('/').split('/').collect();
            let short = parts[parts.len().saturating_sub(2)..].join("/");
            // An unknown name gives UTC; one that is a path would be read as a file.
            let known = |n: &&str| !n.starts_with(['/', ':', '.']) && !n.contains("..") && glib::TimeZone::new(Some(n)).identifier() == **n;
            [name.as_str(), &short].into_iter().find(known).map(|n| glib::TimeZone::new(Some(n))).unwrap_or_else(|| glib::TimeZone::from_offset(when.ahead.unwrap_or(0) as i32))
        }
    };
    let clock = glib::DateTime::from_unix_utc(when.clock).ok()?;
    glib::DateTime::new(&zone, clock.year(), clock.month(), clock.day_of_month(), clock.hour(), clock.minute(), clock.seconds()).ok()?.to_local().ok()
}

fn say(at: &glib::DateTime, format: &str) -> String {
    crate::lang::date(at, format)
}

fn day_of(at: &glib::DateTime) -> (i32, i32) {
    (at.year(), at.day_of_year())
}

/// "09:00 – 10:30", "28 December, 09:00 – 2 January, 10:00", "All day".
fn span(event: &Event) -> String {
    let Some((start, from)) = event.start.as_ref().and_then(|s| Some((s, local(s)?))) else { return String::new() };
    let to = event.end.as_ref().and_then(local);
    if start.whole_day {
        // The end is the first day that is free again.
        let last = to.and_then(|t| t.add_days(-1).ok()).filter(|t| *t > from);
        return match last {
            Some(last) => t!("{from} to {to}", from = say(&from, t!("%-d %B")), to = say(&last, t!("%-d %B %Y"))),
            None => t!("All day").into(),
        };
    }
    match to.filter(|t| *t > from) {
        Some(to) if day_of(&to) == day_of(&from) => t!("{from} – {to}", from = say(&from, "%H:%M"), to = say(&to, "%H:%M")),
        Some(to) => t!("{from} – {to}", from = say(&from, "%H:%M"), to = say(&to, t!("%-d %B %Y, %H:%M"))),
        None => say(&from, "%H:%M"),
    }
}

/// "Every 2 weeks on Monday, Friday, until 3 May 2027".
fn often(rule: &Rule) -> String {
    let n = rule.step;
    let nth = |nth: i32, day: u8| {
        let day = crate::lang::weekday(day);
        match nth {
            1 => t!("the first {day}", day),
            2 => t!("the second {day}", day),
            3 => t!("the third {day}", day),
            4 => t!("the fourth {day}", day),
            -1 => t!("the last {day}", day),
            _ => day.to_owned(),
        }
    };
    let days = rule.days.iter().take(8).map(|d| nth(d.0, d.1)).collect::<Vec<_>>().join(", ");
    let dates = rule.month_days.iter().take(12).map(|d| if *d == -1 { t!("the last day").to_owned() } else { d.to_string() }).collect::<Vec<_>>().join(", ");
    let workdays = rule.days == [(0, 1), (0, 2), (0, 3), (0, 4), (0, 5)] && n == 1 && matches!(rule.every, Every::Day | Every::Week);
    let mut text = match rule.every {
        _ if workdays => t!("Every weekday").into(),
        Every::Day if n == 1 => t!("Every day").into(),
        Every::Day => tn!("Every {n} day", "Every {n} days", n = n),
        Every::Week if n == 1 => t!("Every week").into(),
        Every::Week => tn!("Every {n} week", "Every {n} weeks", n = n),
        Every::Month if n == 1 => t!("Every month").into(),
        Every::Month => tn!("Every {n} month", "Every {n} months", n = n),
        Every::Year if n == 1 => t!("Every year").into(),
        Every::Year => tn!("Every {n} year", "Every {n} years", n = n),
    };
    if !workdays && !days.is_empty() {
        text = t!("{often} on {days}", often = text, days);
    } else if !dates.is_empty() && rule.every != Every::Day {
        text = t!("{often} on day {days}", often = text, days = dates);
    }
    match (&rule.until.as_ref().and_then(local), rule.count) {
        (Some(until), _) => t!("{often}, until {date}", often = text, date = say(until, t!("%-d %B %Y"))),
        (_, Some(count)) => tn!("{often}, {n} time", "{often}, {n} times", n = count, often = text),
        _ => text,
    }
}

impl Days {
    fn begin(&self) {
        let (path, me) = (self.path.clone(), self.me.clone());
        read(move || cards::calendar(&path), move |made| {
            let Some(days) = me.upgrade() else { return };
            match made {
                Ok(calendar) => days.show(calendar),
                Err(why) => office::fail(days.frame.upgrade(), &days.stage, t!("This calendar can’t be shown"), why),
            }
        });
    }

    fn show(self: &Rc<Self>, calendar: Calendar) {
        let again = !self.items.borrow().is_empty();
        let today = glib::DateTime::now_local().ok();
        let (mut items, mut start) = (vec![], None);
        let (mut month, mut day) = ((0, 0), (0, 0));
        for (i, event) in calendar.events.iter().enumerate() {
            if event.todo {
                if i == 0 {
                    items.push(Item::Todos);
                }
                items.push(Item::Event(i, false));
                continue;
            }
            let at = event.start.as_ref().and_then(local);
            let (now, date) = at.as_ref().map_or(((0, 0), (0, 0)), |a| ((a.year(), a.month()), day_of(a)));
            if at.as_ref().zip(today.as_ref()).is_some_and(|(a, t)| day_of(a) >= day_of(t)) && start.is_none() {
                start = Some(items.len());
                items.push(Item::Today);
                // What follows says its month and day again.
                (month, day) = ((0, 0), (0, 0));
            }
            if now != month && at.is_some() {
                items.push(Item::Month(now.0, now.1));
            }
            items.push(Item::Event(i, date != day));
            (month, day) = (now, date);
        }
        let count = items.len();
        self.items.replace(Rc::new(items));
        self.calendar.replace(Rc::new(calendar));
        self.found.take();
        let names: Vec<String> = (0..count).map(|i| i.to_string()).collect();
        self.rows.splice(0, self.rows.n_items(), &names.iter().map(String::as_str).collect::<Vec<_>>());
        self.pick.set_selected(gtk::INVALID_LIST_POSITION);
        if count == 0 {
            put(&self.stage, &gtk::Label::builder().label(t!("There are no events in this calendar.")).wrap(true).css_classes(["soft", "nothing"]).build());
        } else if !again {
            put(&self.stage, &gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&self.list).build());
            // From the end back to it: so it stands at the top.
            if let Some(start) = start.filter(|s| *s > 2) {
                self.list.scroll_to(count as u32 - 1, gtk::ListScrollFlags::NONE, None);
                self.list.scroll_to(start as u32, gtk::ListScrollFlags::NONE, None);
            }
        }
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn row(&self, item: Item) -> gtk::Widget {
        let calendar = self.calendar.borrow().clone();
        let (i, first) = match item {
            Item::Todos => return words(t!("To do"), &["kind-title"]).upcast(),
            Item::Today => {
                let date = glib::DateTime::now_local().map(|d| say(&d, t!("%A, %-d %B %Y"))).unwrap_or_default();
                return words(&t!("Today, {date}", date), &["kind-title", "today-title"]).upcast();
            }
            Item::Month(year, month) => {
                let date = glib::DateTime::from_local(year, month, 1, 0, 0, 0.0).ok();
                return words(&date.map(|d| say(&d, t!("%B %Y"))).unwrap_or_default(), &["kind-title"]).upcast();
            }
            Item::Event(i, first) => (i, first),
        };
        let event = &calendar.events[i];
        let line = gtk::Box::builder().spacing(12).build();
        let date = event.start.as_ref().and_then(local);
        let side = column(0);
        side.set_width_request(46);
        if event.todo {
            side.append(&gtk::Image::builder().icon_name(if event.done { "object-select-symbolic" } else { "bullet-symbolic" }).css_classes(["todo-mark", if event.done { "done" } else { "open" }]).halign(gtk::Align::End).build());
        } else if let Some(date) = date.as_ref().filter(|_| first) {
            let today = glib::DateTime::now_local().is_ok_and(|t| day_of(&t) == day_of(date));
            let number = gtk::Label::builder().label(date.day_of_month().to_string()).css_classes(["day-number"]).build();
            side.append(&number);
            side.append(&gtk::Label::builder().label(say(date, "%A").chars().take(3).collect::<String>()).css_classes(["soft", "caption"]).build());
            if today {
                side.add_css_class("today");
            }
        }
        line.append(&side);
        line.append(&self.card(event));
        let title = if event.title.is_empty() { t!("No title") } else { &event.title };
        let spoken = [title.to_owned(), date.map(|d| say(&d, t!("%A, %-d %B %Y"))).unwrap_or_default(), span(event), event.place.clone()];
        line.update_property(&[gtk::accessible::Property::Label(&spoken.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(", "))]);
        line.upcast()
    }

    fn card(&self, event: &Event) -> gtk::Widget {
        let card = column(4);
        card.set_hexpand(true);
        card.add_css_class("card-plain");
        card.add_css_class("event");
        card.append(&words(if event.title.is_empty() { t!("No title") } else { &event.title }, &["event-title"]));
        if event.cancelled || event.done {
            card.add_css_class("over");
        }
        let detail = |icon: &str, text: &str| if !text.is_empty() {
            let line = gtk::Box::builder().spacing(8).build();
            line.append(&gtk::Image::builder().icon_name(icon).valign(gtk::Align::Start).css_classes(["soft", "detail-mark"]).build());
            line.append(&words(text, &[]));
            card.append(&line);
        };
        if event.cancelled {
            detail("action-unavailable-symbolic", t!("Cancelled"));
        }
        if event.todo {
            if let Some(due) = event.end.as_ref().and_then(|e| Some((e, local(e)?))) {
                detail("document-open-recent-symbolic", &t!("Due {date}", date = say(&due.1, if due.0.whole_day { t!("%-d %B %Y") } else { t!("%-d %B %Y, %H:%M") })));
            }
        } else {
            detail("document-open-recent-symbolic", &span(event));
        }
        if let Some(rule) = &event.rule {
            detail("emblem-synchronizing-symbolic", &often(rule));
        }
        detail("find-location-symbolic", &event.place);
        let mut people = event.guests.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
        if event.guests.len() > 6 {
            people = tn!("{people} and {n} more", "{people} and {n} more", n = event.guests.len() - 6, people);
        }
        detail("system-users-symbolic", &if people.is_empty() { event.host.clone() } else { people });
        if !event.link.is_empty() {
            detail("insert-link-symbolic", &event.link);
        }
        if !event.about.is_empty() {
            // Not by the label: it counts the lines of each paragraph on its own.
            let end = event.about.char_indices().nth(320).map(|c| c.0).into_iter().chain(event.about.match_indices('\n').nth(3).map(|m| m.0)).min();
            let about = column(0);
            about.append(&linked(&self.frame, end.map_or(&event.about, |e| &event.about[..e]), &["event-about"]));
            card.append(&about);
            if end.is_some() {
                let more = gtk::Button::builder().label(t!("Show all")).halign(gtk::Align::Start).css_classes(["flat", "more"]).build();
                let (frame, whole) = (self.frame.clone(), event.about.clone());
                more.connect_clicked(move |more| {
                    if let Some(short) = about.first_child() {
                        about.remove(&short);
                    }
                    about.append(&linked(&frame, &whole, &["event-about"]));
                    more.set_visible(false);
                });
                card.append(&more);
            }
        }
        let text = [event.title.clone(), event.start.as_ref().and_then(local).map(|d| say(&d, t!("%A, %-d %B %Y"))).unwrap_or_default(), span(event), event.place.clone(), event.link.clone(), event.about.clone()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
        let frame = self.frame.clone();
        ui::on_context(&card, glib::clone!(#[weak] card, move |at| {
            let (frame, text, on) = (frame.clone(), text.clone(), card.clone());
            ui::popup(&card, at, vec![(t!("Copy"), Box::new(move || copy(&on, &frame, &text)) as Box<dyn Fn()>)]);
        }));
        card.upcast()
    }
}

impl Reader for Days {
    fn widget(&self) -> gtk::Widget {
        self.stage.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: !self.items.borrow().is_empty(), ..Can::default() }
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        office::elsewhere()
    }

    fn facts(&self) -> String {
        let calendar = self.calendar.borrow();
        let todos = calendar.events.iter().filter(|e| e.todo).count();
        let events = calendar.events.len() - todos;
        let mut parts = vec![calendar.name.clone()];
        if events > 0 {
            parts.push(tn!("{n} event", "{n} events", n = events));
        }
        if todos > 0 {
            parts.push(tn!("{n} to-do", "{n} to-dos", n = todos));
        }
        parts.retain(|p| !p.is_empty());
        parts.join(" · ")
    }

    fn find(&self, words: &str, step: i32) {
        let words = words.trim().to_lowercase();
        let mut found = self.found.borrow_mut();
        let fresh = found.0 != words;
        if fresh {
            let (calendar, items) = (self.calendar.borrow(), self.items.borrow());
            let has = |e: &Event| [&e.title, &e.place, &e.about, &e.host].iter().any(|t| t.to_lowercase().contains(&words)) || e.guests.iter().any(|g| g.to_lowercase().contains(&words));
            let all = items.iter().enumerate().filter(|(_, i)| matches!(i, Item::Event(e, _) if !words.is_empty() && has(&calendar.events[*e]))).map(|i| i.0 as u32).collect();
            *found = (words, all);
        }
        let all = &found.1;
        let at = all.iter().position(|a| *a == self.pick.selected());
        let next = match (at, all.len()) {
            (_, 0) => None,
            (Some(at), n) if !fresh => Some((at as i64 + step as i64).rem_euclid(n as i64) as usize),
            (at, _) => Some(at.unwrap_or(0)),
        };
        match next {
            Some(next) => self.list.scroll_to(all[next], gtk::ListScrollFlags::SELECT, None),
            None => self.pick.set_selected(gtk::INVALID_LIST_POSITION),
        }
        if let Some(frame) = self.frame.upgrade() {
            frame.found(next.map_or(0, |n| n + 1), all.len());
        }
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        Some(source_menu(&self.frame))
    }

    fn turn(&self, by: i32) {
        scroll_page(&self.list, by);
    }

    fn changed(&self) {
        self.begin();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_in_words() {
        let rule = |every, step, days: &[(i32, u8)]| Rule { every, step, count: None, until: None, days: days.to_vec(), month_days: vec![], months: vec![] };
        assert_eq!(often(&rule(Every::Week, 2, &[(0, 1), (0, 5)])), "Every 2 weeks on Monday, Friday");
        assert_eq!(often(&Rule { count: Some(3), ..rule(Every::Month, 1, &[(2, 2)]) }), "Every month on the second Tuesday, 3 times");
        assert_eq!(often(&rule(Every::Week, 1, &[(0, 1), (0, 2), (0, 3), (0, 4), (0, 5)])), "Every weekday");
        assert_eq!(often(&Rule { month_days: vec![1, -1], ..rule(Every::Month, 1, &[]) }), "Every month on day 1, the last day");
    }
}

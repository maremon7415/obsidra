//! The permissions page: who owns something and who may do what with it.

use obsidra_core::{lang::tr, mark, t, tn};
use super::parts::icon_button;
use super::properties::{Details, line};
use super::{Ask, Stack, Step, admin, parents, run_job, settle, show_failures, toast, what, wire};
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::ops::info::{self, Change, Grant, Rule};
use obsidra_core::ops::{Control, Undo};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Every permission bit of one or many things.
#[derive(Clone, Copy, PartialEq)]
struct Bits {
    /// What all of them have.
    on: u32,
    /// What only some have; left alone.
    mixed: u32,
}

impl Bits {
    fn rule(self, spare: bool) -> Rule {
        Rule { set: self.on, clear: 0o7777 & !self.on & !self.mixed, spare }
    }
}

const SPECIAL: [(u32, &str, &str); 3] = [
    (0o4000, mark!("Runs as its owner"), mark!("Whoever starts this program gets the rights of its owner")),
    (0o2000, mark!("Runs as its group"), mark!("In a folder: what is made in it belongs to the same group")),
    (0o1000, mark!("Only owners delete"), mark!("In a shared folder nobody can remove the files of others")),
];

pub fn page(window: &Window, paths: &[PathBuf], items: &[Details]) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let mine = items.iter().all(|i| info::may_change(i.entry.uid));
    let any_dir = items.iter().any(|i| i.entry.is_dir());
    let all_dirs = items.iter().all(|i| i.entry.is_dir());
    let modes: Vec<u32> = items.iter().filter(|i| !i.entry.broken).map(|i| i.entry.mode & 0o7777).collect();
    let on = modes.iter().fold(0o7777, |a, m| a & m);
    let before = Bits { on, mixed: modes.iter().fold(0, |a, m| a | m) & !on };
    let bits = Rc::new(Cell::new(before));

    let owners = adw::PreferencesGroup::new();
    let same = |of: fn(&Details) -> u32| items.iter().all(|i| of(i) == of(&items[0])).then(|| of(&items[0]));
    let owner = Account::new(t!("Owner"), false, same(|i| i.entry.uid), t!("Different"));
    let group = Account::new(t!("Group"), true, same(|i| i.entry.gid), t!("Different"));
    owners.add(&owner.row);
    owners.add(&group.row);
    page.add(&owners);

    // ---- read, write, run
    let grid = gtk::Grid::builder().row_spacing(4).column_spacing(8).css_classes(["ops-slab", "ops-modes"]).build();
    let run = if all_dirs { t!("Enter") } else { t!("Run") };
    for (col, (text, hint)) in [(t!("Read"), t!("See what is in it")), (t!("Write"), t!("Change it")), (run, t!("Run a program, or enter a folder"))].into_iter().enumerate() {
        grid.attach(&gtk::Label::builder().label(text).tooltip_text(hint).hexpand(true).css_classes(["soft", "caption-heading"]).build(), col as i32 + 1, 0, 1, 1);
    }
    let mut boxes = vec![];
    let says = [
        [t!("Owner can read"), t!("Owner can write"), t!("Owner can run or enter")],
        [t!("Group can read"), t!("Group can write"), t!("Group can run or enter")],
        [t!("Others can read"), t!("Others can write"), t!("Others can run or enter")],
    ];
    for (row, who) in [t!("Owner"), t!("Group"), t!("Others")].into_iter().enumerate() {
        grid.attach(&gtk::Label::builder().label(who).xalign(0.0).width_chars(8).build(), 0, row as i32 + 1, 1, 1);
        for (col, says) in says[row].into_iter().enumerate() {
            let check = gtk::CheckButton::builder().halign(gtk::Align::Center).tooltip_text(says).build();
            check.update_property(&[gtk::accessible::Property::Label(says)]);
            grid.attach(&check, col as i32 + 1, row as i32 + 1, 1, 1);
            boxes.push((0o400 >> (row * 3 + col), check));
        }
    }
    let number = Number::new(t!("As a number"), t!("Permissions as a number"));
    let special = adw::ExpanderRow::builder().title(t!("Special permissions")).build();
    let switches: Vec<_> = SPECIAL
        .into_iter()
        .map(|(bit, title, hint)| {
            let row = adw::SwitchRow::builder().title(tr(title)).subtitle(tr(hint)).build();
            special.add_row(&row);
            (bit, row)
        })
        .collect();

    // ---- what is inside
    let whole = adw::SwitchRow::builder().title(t!("Everything inside too")).subtitle(t!("With rules of their own for folders and files")).visible(any_dir).build();
    let folders = Number::new(t!("Folders inside"), t!("Permissions of the folders inside, as a number"));
    let files = Number::new(t!("Files inside"), t!("Permissions of the files inside, as a number"));
    let keep_programs = adw::SwitchRow::builder().title(t!("Keep programs runnable")).subtitle(t!("Files that can be run now still can afterwards")).active(true).build();
    let inside: [&gtk::Widget; 3] = [folders.row.upcast_ref(), files.row.upcast_ref(), keep_programs.upcast_ref()];

    let apply = gtk::Button::builder().halign(gtk::Align::Center).sensitive(false).css_classes(["suggested-action", "pill"]).build();
    let (boxes, switches) = (Rc::new(boxes), Rc::new(switches));
    // Everything shows the same bits; `busy` stops the parts from answering each other.
    let busy = Rc::new(Cell::new(false));
    // Until someone types numbers of their own, the rules for the inside follow the folder.
    let own = Rc::new(Cell::new(false));
    let draw: Rc<dyn Fn()> = Rc::new(glib::clone!(
        #[strong] boxes, #[strong] switches, #[strong] busy, #[strong] own, #[strong] bits, #[strong] number, #[strong] folders, #[strong] files, #[strong] owner, #[strong] group,
        #[weak] special, #[weak] whole, #[weak] keep_programs, #[weak] apply,
        move || {
            busy.set(true);
            let now = bits.get();
            for (bit, check) in boxes.iter() {
                check.set_active(now.on & bit != 0);
                check.set_inconsistent(now.mixed & bit != 0);
            }
            for (bit, row) in switches.iter() {
                row.set_active(now.on & bit != 0);
            }
            let set: Vec<_> = SPECIAL.iter().filter(|s| now.on & s.0 != 0).map(|s| tr(s.1)).collect();
            special.set_subtitle(&if set.is_empty() { t!("None").into() } else { set.join(", ") });
            number.show((now.mixed == 0).then_some(now.on));
            if !own.get() && now.mixed == 0 {
                folders.show(Some(now.on & 0o777));
                files.show(Some(now.on & 0o666));
            }
            let open = whole.is_active();
            for row in [folders.row.upcast_ref::<gtk::Widget>(), files.row.upcast_ref(), keep_programs.upcast_ref()] {
                row.set_visible(open);
            }
            let fine = number.is_fine() && (!open || folders.value.get().is_some() && files.value.get().is_some());
            let moved = owner.new_id().is_some() || group.new_id().is_some();
            apply.set_sensitive(fine && (now != before || moved || open));
            let helped = !mine || owner.new_id().is_some() || group.new_id().is_some_and(|g| !in_group(g));
            apply.set_label(if helped { t!("Change as administrator") } else { t!("Change permissions") });
            busy.set(false);
        }
    ));
    draw();
    let change = |f: Box<dyn Fn(&mut Bits)>| {
        let (draw, busy, bits) = (draw.clone(), busy.clone(), bits.clone());
        move || if !busy.get() {
            let mut now = bits.get();
            f(&mut now);
            bits.set(now);
            draw();
        }
    };
    let flip = |bit: u32, active: Box<dyn Fn() -> bool>| change(Box::new(move |b| {
        b.mixed &= !bit;
        b.on = if active() { b.on | bit } else { b.on & !bit };
    }));
    for (bit, check) in boxes.iter() {
        let weak = check.downgrade();
        let f = flip(*bit, Box::new(move || weak.upgrade().is_some_and(|c| c.is_active())));
        check.connect_toggled(move |_| f());
    }
    for (bit, row) in switches.iter() {
        let weak = row.downgrade();
        let f = flip(*bit, Box::new(move || weak.upgrade().is_some_and(|c| c.is_active())));
        row.connect_active_notify(move |_| f());
    }
    let typed = change(Box::new(glib::clone!(#[strong] number, move |b| if let Some(mode) = number.value.get() {
        *b = Bits { on: mode, mixed: 0 };
    })));
    number.connect(&busy, typed);
    for part in [&folders, &files] {
        part.connect(&busy, glib::clone!(#[strong] own, #[strong] draw, move || {
            own.set(true);
            draw();
        }));
    }
    whole.connect_active_notify(glib::clone!(#[strong] draw, move |_| draw()));
    for account in [&owner, &group] {
        account.row.connect_selected_notify(glib::clone!(#[strong] draw, move |_| draw()));
    }

    let targets = paths.to_vec();
    apply.connect_clicked(glib::clone!(#[weak] window, #[weak] whole, #[weak] keep_programs, #[strong] bits, #[strong] owner, #[strong] group, #[strong] folders, #[strong] files, move |button| {
        let plain = |n: &Number, spare| Bits { on: n.value.get().unwrap_or(0), mixed: 0o7000 }.rule(spare);
        // Files that ran before keep that right, so it must not be cleared either.
        let for_files = || {
            let mut rule = plain(&files, false);
            if keep_programs.is_active() {
                rule.clear &= !0o111;
            }
            rule
        };
        let change = Change {
            rule: if bits.get() == before { Rule::default() } else { bits.get().rule(false) },
            inside: whole.is_active().then(|| (plain(&folders, false), for_files())),
            uid: owner.new_id(),
            gid: group.new_id(),
        };
        button.set_sensitive(false);
        let helped = !mine || change.uid.is_some() || change.gid.is_some_and(|g| !in_group(g));
        run_change(&window, targets.clone(), change, helped);
    }));

    let access = adw::PreferencesGroup::builder().title(t!("Who can do what")).build();
    if !mine {
        access.set_description(Some(t!("This belongs to someone else, so changes need an administrator.")));
    }
    access.add(&grid);
    page.add(&access);
    let more = adw::PreferencesGroup::new();
    more.add(&number.row);
    more.add(&special);
    page.add(&more);
    if any_dir {
        let below = adw::PreferencesGroup::new();
        below.add(&whole);
        inside.into_iter().for_each(|w| below.add(w));
        page.add(&below);
    }
    let end = adw::PreferencesGroup::new();
    end.add(&apply);
    page.add(&end);
    if let ([path], [one]) = (paths, items)
        && !one.entry.broken
    {
        page.add(&people(window, path, one.entry.is_dir(), mine));
    }
    page
}

/// A member of a group can give their files to it.
fn in_group(gid: u32) -> bool {
    // SAFETY: plain getters; the buffer is as long as the count passed with it.
    unsafe {
        let mut groups = vec![0; libc::getgroups(0, std::ptr::null_mut()).max(0) as usize];
        let n = libc::getgroups(groups.len() as i32, groups.as_mut_ptr()).max(0) as usize;
        groups[..n.min(groups.len())].contains(&gid) || libc::getegid() == gid
    }
}

/// Lets the files be run by those whose bits are in `who`.
pub fn allow_running(window: &Window, paths: Vec<PathBuf>, who: u32) {
    run_change(window, paths, Change { rule: Rule { set: who & 0o111, ..Rule::default() }, ..Change::default() }, false);
}

fn run_change(window: &Window, paths: Vec<PathBuf>, change: Change, helped: bool) {
    let text = t!("Changed permissions of {what}", what = what(&paths));
    let folders = parents(&paths).collect();
    let title = t!("Changing permissions of {what}", what = what(&paths));
    let work = move |control: &Control, ask: &Ask| if helped { admin::report(&wire::Job::Change { paths, what: change }, control, ask) } else { info::change(&paths, &change, control) };
    run_job(window, title, String::new(), false, work, move |window, mut report| {
        let undoable = report.undo.take().map(|undo| {
            Stack::Redo.with(Vec::clear);
            (t!("Undo"), Stack::Undo, Stack::Undo.push(undo, helped))
        });
        settle(window, &[], Some(folders));
        if !report.failed.is_empty() {
            show_failures(window, &|n, what| tn!("{what} was not changed", "{what} were not changed", n = n, what), report);
        } else if undoable.is_none() {
            toast(window, t!("Nothing changed"), None);
        } else {
            toast(window, &text, undoable);
        }
    });
}

/// 0o754 -> "rwxr-xr--"
fn symbols(mode: u32) -> String {
    let mut out: Vec<char> = (0..9).map(|i| if mode & (0o400 >> i) != 0 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect();
    for (bit, at, letter) in [(0o4000, 2, 's'), (0o2000, 5, 's'), (0o1000, 8, 't')] {
        if mode & bit != 0 {
            out[at] = if out[at] == 'x' { letter } else { letter.to_ascii_uppercase() };
        }
    }
    out.into_iter().collect()
}

/// A row for people who think in "755".
#[derive(Clone)]
struct Number {
    row: adw::ActionRow,
    entry: gtk::Entry,
    value: Rc<Cell<Option<u32>>>,
}

impl Number {
    fn new(title: &str, name: &str) -> Self {
        let entry = gtk::Entry::builder().max_length(4).width_chars(5).max_width_chars(5).valign(gtk::Align::Center).placeholder_text("mixed").css_classes(["monospace"]).build();
        entry.update_property(&[gtk::accessible::Property::Label(name)]);
        let row = adw::ActionRow::builder().title(title).build();
        row.add_suffix(&entry);
        Number { row, entry, value: Rc::default() }
    }

    /// Leaves the text alone while it already means this, so typing is not disturbed.
    fn show(&self, mode: Option<u32>) {
        if self.value.replace(mode) != mode || self.entry.text().is_empty() {
            self.entry.set_text(&mode.map(|m| format!("{m:03o}")).unwrap_or_default());
        }
        self.row.set_subtitle(&mode.map_or(t!("Different for these items").into(), symbols));
        self.entry.remove_css_class("error");
    }

    fn is_fine(&self) -> bool {
        self.entry.text().is_empty() || self.value.get().is_some()
    }

    fn connect(&self, busy: &Rc<Cell<bool>>, then: impl Fn() + 'static) {
        let (row, value, busy) = (self.row.downgrade(), self.value.clone(), busy.clone());
        self.entry.connect_changed(move |entry| {
            if busy.get() {
                return;
            }
            let mode = u32::from_str_radix(&entry.text(), 8).ok().filter(|_| entry.text_length() >= 3);
            value.set(mode);
            if let (Some(mode), Some(row)) = (mode, row.upgrade()) {
                row.set_subtitle(&symbols(mode));
            }
            then();
            if mode.is_none() { entry.add_css_class("error") } else { entry.remove_css_class("error") }
        });
    }
}

/// A choice among the people or groups of this computer.
#[derive(Clone)]
struct Account {
    row: adw::ComboRow,
    ids: Rc<RefCell<Vec<Option<u32>>>>,
    was: Option<u32>,
}

impl Account {
    fn new(title: &str, group: bool, was: Option<u32>, none: &str) -> Self {
        let row = adw::ComboRow::builder().title(title).enable_search(true).build();
        row.set_expression(Some(gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string")));
        let ids = Rc::new(RefCell::new(vec![was]));
        let first = was.map_or(none.into(), |id| info::owner_name(id, group));
        row.set_model(Some(&gtk::StringList::new(&[&first])));
        let account = Account { row, ids, was };
        // Names can come from a server.
        glib::spawn_future_local(glib::clone!(#[strong] account, async move {
            let Ok(mut all) = gio::spawn_blocking(move || info::accounts(group)).await else { return };
            // People first, then root, then the ones that belong to services.
            all.sort_by_key(|(id, name)| (match id { 1000..60000 => 0, 0 => 1, _ => 2 }, name.to_lowercase()));
            all.retain(|(id, _)| Some(*id) != account.was);
            let names: Vec<&str> = std::iter::once(first.as_str()).chain(all.iter().map(|a| a.1.as_str())).collect();
            account.ids.borrow_mut().extend(all.iter().map(|a| Some(a.0)));
            account.row.set_model(Some(&gtk::StringList::new(&names)));
        }));
        account
    }

    /// What was picked, if that is something else than before.
    fn new_id(&self) -> Option<u32> {
        self.ids.borrow().get(self.row.selected() as usize).copied().flatten().filter(|id| Some(*id) != self.was)
    }
}

// ---- access lists

fn has_tools() -> bool {
    ["getfacl", "setfacl"].iter().all(|t| glib::find_program_in_path(t).is_some())
}

/// Single people and groups with rights of their own.
fn people(window: &Window, path: &Path, is_dir: bool, mine: bool) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("More people and groups")).build();
    if !has_tools() {
        group.add(&line(t!("Not available"), t!("Install the package “acl” to give single people access")));
        return group;
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.set_placeholder(Some(&gtk::Label::builder().label(t!("Nobody else has rights of their own")).css_classes(["soft", "ops-none"]).build()));
    group.add(&list);
    type Again = Rc<dyn Fn()>;
    let fill: Rc<RefCell<Option<Again>>> = Rc::default();
    let act: Rc<dyn Fn(Vec<Grant>, bool)> = Rc::new(glib::clone!(#[weak] window, #[to_owned] path, #[strong] fill, move |grants, take| {
        let fill = fill.clone();
        glib::spawn_future_local(glib::clone!(#[weak] window, #[to_owned] path, async move {
            let on = path.clone();
            let done = gio::spawn_blocking(move || grants.iter().map(|g| Ok(Step::Acl { list: info::set_grant(&on, g, take)?, path: on.clone() })).collect::<std::io::Result<Vec<_>>>()).await;
            match done {
                Ok(Ok(steps)) => {
                    let undo = Undo { label: t!("Change permissions of {what}", what = what(std::slice::from_ref(&path))), steps };
                    super::remember(&window, undo);
                }
                Ok(Err(e)) => super::say(&window, t!("The access was not changed"), &obsidra_core::ops::explain(&e)),
                Err(_) => {}
            }
            let again = fill.borrow().clone();
            if let Some(again) = again {
                again();
            }
        }));
    }));
    let read: Rc<dyn Fn()> = Rc::new(glib::clone!(#[weak] list, #[weak] group, #[to_owned] path, #[strong] act, move || {
        glib::spawn_future_local(glib::clone!(#[weak] list, #[weak] group, #[to_owned] path, #[strong] act, async move {
            let Ok(found) = gio::spawn_blocking(move || info::acl(&path)).await else { return };
            ui::clear(&list);
            match found {
                Ok(text) => info::grants(&text).into_iter().for_each(|g| list.append(&grant_row(g, is_dir, mine, &act))),
                Err(e) => group.set_description(Some(&obsidra_core::ops::explain(&e))),
            }
        }));
    }));
    fill.replace(Some(read.clone()));
    // `act` holds `fill` holds `read` holds `act`: cut when the dialog goes.
    group.connect_destroy(move |_| _ = fill.take());
    read();
    if mine {
        let add = icon_button("list-add-symbolic", t!("Give someone access"));
        add.connect_clicked(glib::clone!(#[weak] window, move |_| ask_grant(&window, is_dir, act.clone())));
        group.set_header_suffix(Some(&add));
    }
    group
}

fn grant_row(grant: Grant, is_dir: bool, mine: bool, act: &Rc<dyn Fn(Vec<Grant>, bool)>) -> adw::ActionRow {
    let subtitle = match (grant.group, grant.later) {
        (false, false) => t!("Person"),
        (true, false) => t!("Group"),
        (false, true) => t!("Person, for what is made in here later"),
        (true, true) => t!("Group, for what is made in here later"),
    };
    let row = adw::ActionRow::builder().title(glib::markup_escape_text(&grant.who)).subtitle(subtitle).build();
    row.add_prefix(&gtk::Image::from_icon_name(if grant.group { "system-users-symbolic" } else { "avatar-default-symbolic" }));
    for (bit, name) in [(4, t!("Read")), (2, t!("Write")), (1, if is_dir { t!("Enter") } else { t!("Run") })] {
        let check = gtk::CheckButton::builder().label(name).active(grant.may & bit != 0).sensitive(mine).valign(gtk::Align::Center).build();
        check.connect_toggled(glib::clone!(#[strong] grant, #[strong] act, move |c| {
            let mut grant = grant.clone();
            grant.may = if c.is_active() { grant.may | bit } else { grant.may & !bit };
            act(vec![grant], false);
        }));
        row.add_suffix(&check);
    }
    if mine {
        let remove = icon_button("list-remove-symbolic", &t!("Remove the access of {who}", who = grant.who));
        remove.connect_clicked(glib::clone!(#[strong] act, move |_| act(vec![grant.clone()], true)));
        row.add_suffix(&remove);
    }
    row
}

fn ask_grant(window: &Window, is_dir: bool, act: Rc<dyn Fn(Vec<Grant>, bool)>) {
    let form = adw::PreferencesGroup::new();
    let kind = adw::ComboRow::builder().title(t!("Who")).model(&gtk::StringList::new(&["A person", "A group"])).build();
    let (person, group) = (Account::new(t!("Name"), false, None, t!("Choose")), Account::new(t!("Name"), true, None, t!("Choose")));
    group.row.set_visible(false);
    let may = adw::ComboRow::builder().title(t!("May")).model(&gtk::StringList::new(&[t!("Read"), t!("Read and write")])).build();
    let later = adw::SwitchRow::builder().title(t!("Also what is made in here later")).visible(is_dir).build();
    form.add(&kind);
    form.add(&person.row);
    form.add(&group.row);
    form.add(&may);
    form.add(&later);
    let dialog = adw::AlertDialog::new(Some(t!("Give someone access")), None);
    dialog.set_extra_child(Some(&form));
    dialog.add_responses(&[("cancel", t!("Cancel")), ("give", t!("Give access"))]);
    dialog.set_response_appearance("give", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("give", false);
    let judge = glib::clone!(#[weak] dialog, #[weak] kind, #[strong] person, #[strong] group, move || {
        let is_group = kind.selected() == 1;
        person.row.set_visible(!is_group);
        group.row.set_visible(is_group);
        dialog.set_response_enabled("give", if is_group { group.new_id() } else { person.new_id() }.is_some());
    });
    for row in [&kind, &person.row, &group.row] {
        row.connect_selected_notify(glib::clone!(#[strong] judge, move |_| judge()));
    }
    dialog.choose(Some(window), gio::Cancellable::NONE, move |answer| {
        let is_group = kind.selected() == 1;
        let account = if is_group { &group } else { &person };
        let Some(name) = account.row.selected_item().and_downcast::<gtk::StringObject>().filter(|_| answer == "give") else { return };
        // Without "enter" a folder that may be read shows nothing.
        let may = if may.selected() == 1 { 6 } else { 4 } | is_dir as u32;
        let grant = Grant { later: false, group: is_group, who: name.string().into(), may };
        let later = later.is_active().then(|| Grant { later: true, ..grant.clone() });
        act([grant].into_iter().chain(later).collect(), false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_rules() {
        assert_eq!(symbols(0o754), "rwxr-xr--");
        assert_eq!(symbols(0o4711), "rws--x--x");
        assert_eq!(symbols(0o1666), "rw-rw-rwT");
        let rule = Bits { on: 0o640, mixed: 0o010 }.rule(false);
        assert_eq!((rule.on(0o757), rule.on(0o644)), (0o650 & !0o010 | 0o010, 0o640));
    }
}

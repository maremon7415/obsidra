//! Renaming many items at once, with every new name visible before anything happens.

use obsidra_core::{lang::{self, tr}, mark, t, tn};
use super::parts::label;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::ops::Request;
use obsidra_core::rename::{Case, Line, Rule, plan};
use obsidra_core::meta::{self, Need};
use obsidra_core::{Cancel, Entry, format};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const CASES: [(&str, Case); 5] = [(mark!("Keep as it is"), Case::Keep), (mark!("lower case"), Case::Lower), (mark!("UPPER CASE"), Case::Upper), (mark!("Title Case"), Case::Title), (mark!("Sentence case"), Case::Sentence)];

struct Form {
    mode: gtk::Stack,
    find: gtk::Entry,
    replace: gtk::Entry,
    regex: gtk::CheckButton,
    match_case: gtk::CheckButton,
    extension: gtk::CheckButton,
    template: gtk::Entry,
    start: gtk::SpinButton,
    case: gtk::DropDown,
    trim: gtk::CheckButton,
}

impl Form {
    fn rule(&self) -> Rule {
        let find = self.mode.visible_child_name().is_some_and(|n| n == "find");
        let only = |on: bool, entry: &gtk::Entry| if on { entry.text().to_string() } else { String::new() };
        Rule {
            template: only(!find, &self.template),
            find: only(find, &self.find),
            replace: only(find, &self.replace),
            regex: self.regex.is_active(),
            match_case: self.match_case.is_active(),
            extension: self.extension.is_active(),
            case: CASES[self.case.selected().min(4) as usize].1,
            trim: self.trim.is_active(),
            start: self.start.value() as u64,
        }
    }

    /// Calls `f` whenever anything in the form changes.
    fn on_change(&self, f: impl Fn() + Clone + 'static) {
        for entry in [&self.find, &self.replace, &self.template] {
            entry.connect_changed(glib::clone!(#[strong] f, move |_| f()));
        }
        for check in [&self.regex, &self.match_case, &self.extension, &self.trim] {
            check.connect_toggled(glib::clone!(#[strong] f, move |_| f()));
        }
        self.start.connect_value_changed(glib::clone!(#[strong] f, move |_| f()));
        self.case.connect_selected_notify(glib::clone!(#[strong] f, move |_| f()));
        self.mode.connect_visible_child_notify(move |_| f());
    }
}

/// A caption over a field, tied together for screen readers.
fn field(text: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let caption = gtk::Label::builder().label(text).xalign(0.0).css_classes(["soft", "caption-heading"]).mnemonic_widget(widget).build();
    let field = gtk::Box::new(gtk::Orientation::Vertical, 4);
    field.append(&caption);
    field.append(widget);
    field
}

fn check(text: &str) -> gtk::CheckButton {
    gtk::CheckButton::with_label(text)
}

pub fn show(window: &Window, entries: Vec<Arc<Entry>>) {
    if entries.is_empty() {
        return;
    }
    let count = tn!("{n} item", "{n} items", n = entries.len());
    let form = Rc::new(Form {
        mode: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vhomogeneous(true).build(),
        find: gtk::Entry::builder().hexpand(true).activates_default(true).build(),
        replace: gtk::Entry::builder().hexpand(true).activates_default(true).placeholder_text(t!("Nothing")).build(),
        regex: check(t!("Regular expression")),
        match_case: check(t!("Match case")),
        extension: check(t!("Include extension")),
        template: gtk::Entry::builder().hexpand(true).activates_default(true).text("{name} {nn}").build(),
        start: gtk::SpinButton::with_range(0.0, 1e9, 1.0),
        case: gtk::DropDown::from_strings(&CASES.map(|c| tr(c.0))),
        trim: check(t!("Remove extra spaces")),
    });
    form.start.set_value(1.0);

    let row = |spacing| gtk::Box::new(gtk::Orientation::Horizontal, spacing);
    let find = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let fields = row(12);
    fields.set_homogeneous(true);
    fields.append(&field(t!("Find"), &form.find));
    fields.append(&field(t!("Replace with"), &form.replace));
    find.append(&fields);
    let checks = row(18);
    [&form.match_case, &form.regex, &form.extension].into_iter().for_each(|c| checks.append(c));
    find.append(&checks);
    form.mode.add_titled(&find, Some("find"), t!("Replace text"));

    let build = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let fields = row(12);
    fields.append(&field(t!("New name"), &form.template));
    fields.append(&field(t!("Count from"), &form.start));
    build.append(&fields);
    let tokens = row(6);
    tokens.append(&label(t!("Insert"), &["soft"]));
    let token = |text: &str, token: &'static str| {
        let button = gtk::Button::builder().label(text).css_classes(["ops-token"]).build();
        button.connect_clicked(glib::clone!(#[weak(rename_to = entry)] form.template, move |_| {
            entry.delete_selection();
            let mut at = entry.position();
            entry.insert_text(token, &mut at);
            entry.grab_focus_without_selecting();
            entry.set_position(at);
        }));
        button
    };
    for (text, word) in [(t!("Current name"), "{name}"), (t!("Number"), "{n}"), ("001", "{nnn}"), (t!("Date changed"), "{date}"), (t!("Extension"), "{ext}")] {
        tokens.append(&token(text, word));
    }
    tokens.append(&more(token));
    build.append(&tokens);
    form.mode.add_titled(&build, Some("template"), t!("Build a name"));

    let switch = gtk::StackSwitcher::builder().stack(&form.mode).halign(gtk::Align::Center).build();
    let common = row(18);
    let case = row(8);
    case.append(&gtk::Label::builder().label(t!("Letters")).css_classes(["soft"]).mnemonic_widget(&form.case).build());
    case.append(&form.case);
    common.append(&case);
    common.append(&form.trim);

    let list = gio::ListStore::new::<glib::BoxedAnyObject>();
    let view = gtk::ListView::builder().model(&gtk::NoSelection::new(Some(list.clone()))).factory(&rows()).css_classes(["ops-preview"]).build();
    view.update_property(&[gtk::accessible::Property::Label(t!("Old and new names"))]);
    let scroll = gtk::ScrolledWindow::builder().child(&view).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).css_classes(["ops-slab"]).build();
    let status = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft"]).build();

    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["ops-bulk"]).build();
    body.append(&switch);
    body.append(&form.mode);
    body.append(&common);
    body.append(&scroll);
    body.append(&status);

    let apply = gtk::Button::builder().label(t!("Rename")).css_classes(["suggested-action"]).sensitive(false).build();
    let cancel = gtk::Button::with_label(t!("Cancel"));
    let header = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
    header.pack_start(&cancel);
    header.pack_end(&apply);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title(t!("Rename {count}", count)).content_width(720).content_height(620).child(&page).default_widget(&apply).focus_widget(&form.find).build();
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));

    let closed = Cancel::default();
    dialog.connect_closed(glib::clone!(#[strong] closed, move |_| closed.cancel()));
    // Only the newest preview counts; older ones may still be on their way.
    let turn = Rc::new(Cell::new(0u32));
    let lines: Rc<RefCell<Vec<Line>>> = Rc::default();
    let refresh = glib::clone!(#[weak] form, #[weak] list, #[weak] status, #[weak] apply, #[strong] lines, move || {
        turn.set(turn.get() + 1);
        let (mine, rule, entries) = (turn.get(), form.rule(), entries.clone());
        // What is on the screen no longer matches the form, so it can't be applied.
        apply.set_sensitive(false);
        glib::spawn_future_local(glib::clone!(#[strong] turn, #[strong] lines, #[strong] closed, #[weak] form, async move {
            if entries.len() > 500 {
                glib::timeout_future(Duration::from_millis(80)).await;
            }
            if turn.get() != mine {
                return;
            }
            if rule.reads_files() {
                show_status(&status, t!("Reading what the files say about themselves"), false);
            }
            let Ok(planned) = gio::spawn_blocking(move || {
                if rule.reads_files() {
                    // Read once and remembered, so typing on costs nothing.
                    meta::learn(&entries, Need::MEDIA, None, &closed);
                }
                plan(&entries, &rule)
            }).await else { return };
            if turn.get() != mine {
                return;
            }
            form.find.remove_css_class("error");
            match planned {
                Err(why) => {
                    form.find.add_css_class("error");
                    show_status(&status, &t!("The search pattern has a mistake: {why}", why), true);
                }
                Ok(planned) => {
                    let changed = planned.iter().filter(|l| l.changes()).count();
                    let bad = planned.iter().filter(|l| l.problem.is_some()).count();
                    let general = planned.iter().filter(|l| l.stand_in).count();
                    match (bad, changed) {
                        (0, 1..) if general > 0 => show_status(&status, &tn!("{n} file does not say everything the name asks for, so something general stands there", "{n} files do not say everything the name asks for, so something general stands there", n = general), false),
                        (0, 0) => show_status(&status, t!("Nothing changes yet"), false),
                        (0, n) if n == planned.len() => show_status(&status, t!("All of them get a new name"), false),
                        (0, n) => show_status(&status, &t!("{now} of {all} get a new name", now = lang::number(n as u64), all = lang::number(planned.len() as u64)), false),
                        (n, _) => show_status(&status, &tn!("{n} new name can not be used", "{n} new names can not be used", n = n), true),
                    }
                    apply.set_sensitive(bad == 0 && changed > 0);
                    let rows: Vec<_> = planned.iter().map(|l| glib::BoxedAnyObject::new(l.clone())).collect();
                    list.splice(0, list.n_items(), &rows);
                    lines.replace(planned);
                }
            }
        }));
    });
    form.on_change(refresh.clone());
    refresh();
    apply.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, #[strong] form, move |_| {
        let _ = &form; // Lives as long as the button does.
        let pairs = lines.borrow().iter().filter(|l| l.changes()).map(|l| (l.old.clone(), l.target())).collect();
        dialog.close();
        super::start(&window, Request::Rename(pairs));
    }));
    dialog.present(Some(window));
}

/// The words that not everybody needs, behind one button.
fn more(token: impl Fn(&str, &'static str) -> gtk::Button) -> gtk::MenuButton {
    let all = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["ops-words"]).build();
    let popover = gtk::Popover::builder().child(&all).build();
    let groups: [(&str, &[(&str, &'static str)]); 3] = [
        (t!("Any file"), &[(t!("Folder"), "{folder}"), (t!("Size"), "{size}")]),
        (t!("Photos"), &[(t!("Date taken"), "{taken}"), (t!("Camera"), "{camera}"), (t!("Width"), "{width}"), (t!("Height"), "{height}")]),
        (t!("Music"), &[(t!("Artist"), "{artist}"), (t!("Album"), "{album}"), (t!("Title"), "{title}"), (t!("Track"), "{track}"), (t!("Year"), "{year}")]),
    ];
    for (name, words) in groups {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for (text, word) in words {
            let button = token(text, word);
            button.connect_clicked(glib::clone!(#[weak] popover, move |_| popover.popdown()));
            line.append(&button);
        }
        let part = gtk::Box::new(gtk::Orientation::Vertical, 5);
        part.append(&label(name, &["soft", "caption-heading"]));
        part.append(&line);
        all.append(&part);
    }
    gtk::MenuButton::builder().label(t!("More")).popover(&popover).css_classes(["ops-more"]).build()
}

fn show_status(status: &gtk::Label, text: &str, bad: bool) {
    status.set_label(text);
    status.set_css_classes(&[if bad { "ops-problem" } else { "soft" }]);
}

fn rows() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let row = gtk::Box::builder().spacing(12).build();
        let old = label("", &["soft"]);
        let new = label("", &[]);
        let why = label("", &["ops-problem", "caption"]);
        let right = gtk::Box::builder().spacing(10).build();
        right.append(&new);
        right.append(&why);
        let halves = gtk::Box::builder().spacing(28).homogeneous(true).hexpand(true).build();
        halves.append(&old);
        halves.append(&right);
        let arrow = gtk::Image::builder().icon_name("go-next-symbolic").css_classes(["soft"]).halign(gtk::Align::Center).can_target(false).build();
        let over = gtk::Overlay::builder().child(&halves).hexpand(true).build();
        over.add_overlay(&arrow);
        row.append(&over);
        item.downcast_ref::<gtk::ListItem>().unwrap().set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let line = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let line = line.borrow::<Line>();
        let over = item.child().unwrap().first_child().and_downcast::<gtk::Overlay>().unwrap();
        let halves = over.child().unwrap();
        let old = halves.first_child().and_downcast::<gtk::Label>().unwrap();
        let right = halves.last_child().unwrap();
        let new = right.first_child().and_downcast::<gtk::Label>().unwrap();
        let why = right.last_child().and_downcast::<gtk::Label>().unwrap();
        let before = obsidra_core::ops::name_of(&line.old).to_string_lossy().into_owned();
        let after = line.name.to_string_lossy().into_owned();
        old.set_label(&before);
        new.set_label(&after);
        let (start, end) = changed(&before, &after);
        new.set_attributes(Some(&mark(start..end, pango::AttrInt::new_weight(pango::Weight::Bold).into())));
        // The same edges, measured in the old name.
        old.set_attributes(Some(&mark(start..before.len() - (after.len() - end), pango::AttrInt::new_strikethrough(true).into())));
        new.set_css_classes(if line.changes() { &[] } else { &["soft"] });
        why.set_label(line.problem.unwrap_or_default());
        why.set_visible(line.problem.is_some());
        over.last_child().unwrap().set_visible(line.changes());
        item.child().unwrap().set_tooltip_text(Some(&format!("{before} \u{2192} {after}")));
    });
    factory
}

fn mark(at: std::ops::Range<usize>, mut look: pango::Attribute) -> pango::AttrList {
    let attrs = pango::AttrList::new();
    if !at.is_empty() {
        look.set_start_index(at.start as u32);
        look.set_end_index(at.end as u32);
        attrs.insert(look);
    }
    attrs
}

/// The bytes of `after` between the common start and the common end.
fn changed(before: &str, after: &str) -> (usize, usize) {
    let start: usize = before.chars().zip(after.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let tail: usize = before[start..].chars().rev().zip(after[start..].chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    (start, after.len() - tail)
}

#[cfg(test)]
mod tests {
    #[test]
    fn marks_only_what_changed() {
        assert_eq!(super::changed("img_1.jpg", "trip_1.jpg"), (0, 4));
        assert_eq!(super::changed("aé.txt", "aéé.txt"), (3, 5));
        assert_eq!(super::changed("same", "same"), (4, 4));
    }
}

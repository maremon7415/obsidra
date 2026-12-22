//! Finding files that exist more than once, and moving the spare ones to the trash.

use super::{folder, short};
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::dupes::{self, Group, Progress};
use obsidra_core::ops::Request;
use obsidra_core::{Cancel, format};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Copies of one file that get a row; more than this are left alone.
const SHOWN: usize = 100;

/// One group and which of its files go. At least one always stays.
struct Choice {
    group: Group,
    goes: RefCell<Vec<bool>>,
}

impl Choice {
    fn new(mut group: Group) -> Self {
        group.files.truncate(SHOWN);
        let goes = (0..group.files.len()).map(|i| i > 0).collect();
        Choice { group, goes: RefCell::new(goes) }
    }

    /// Flips one file. When that would leave none, another one stays instead.
    fn flip(&self, at: usize) {
        let mut goes = self.goes.borrow_mut();
        goes[at] = !goes[at];
        if goes.iter().all(|g| *g) {
            let stays = if at == 0 { 1 } else { 0 };
            goes[stays] = false;
        }
    }

    fn keep(&self, rule: Keep) {
        let files = &self.group.files;
        let all = 0..files.len();
        let stays = match rule {
            Keep::Oldest => all.min_by_key(|&i| (files[i].modified, i)),
            Keep::Newest => all.max_by_key(|&i| (files[i].modified, i)),
            Keep::Shortest => all.min_by_key(|&i| (files[i].path.as_os_str().len(), i)),
        };
        *self.goes.borrow_mut() = (0..files.len()).map(|i| Some(i) != stays).collect();
    }

    fn count(&self) -> usize {
        self.goes.borrow().iter().filter(|g| **g).count()
    }
}

#[derive(Clone, Copy)]
enum Keep {
    Oldest,
    Newest,
    Shortest,
}

const RULES: [(Keep, &str); 3] = [(Keep::Oldest, "Keep the oldest"), (Keep::Newest, "Keep the newest"), (Keep::Shortest, "Keep the shortest path")];

pub fn open(window: &Window) {
    let Some(root) = folder(window) else { return };
    let status = gtk::Label::builder().css_classes(["title-2"]).label("Looking for duplicates").build();
    let detail = gtk::Label::builder().css_classes(["soft"]).label(short(&root)).ellipsize(pango::EllipsizeMode::Middle).build();
    let bar = gtk::ProgressBar::builder().css_classes(["job-bar"]).width_request(320).halign(gtk::Align::Center).margin_top(18).build();
    let busy = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).valign(gtk::Align::Center).vexpand(true).margin_start(24).margin_end(24).margin_bottom(48).build();
    busy.append(&status);
    busy.append(&detail);
    busy.append(&bar);

    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(180).build();
    stack.add_named(&busy, Some("busy"));
    let page = adw::ToolbarView::builder().content(&stack).build();
    let title = adw::WindowTitle::new("Duplicates", &short(&root));
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&title).build());
    let dialog = adw::Dialog::builder().title("Duplicates").content_width(760).content_height(660).child(&page).build();

    let cancel = Cancel::default();
    dialog.connect_closed(glib::clone!(#[strong] cancel, move |_| cancel.cancel()));
    let (send, progress) = async_channel::bounded::<Progress>(1);
    let at = root.clone();
    let find = gio::spawn_blocking(move || {
        dupes::find(&at, &cancel, &|p| {
            let _ = send.force_send(p);
        })
    });
    dialog.present(Some(window));

    glib::spawn_future_local(glib::clone!(
        #[weak]
        window,
        #[weak]
        dialog,
        #[weak]
        stack,
        async move {
            while let Ok(p) = progress.recv().await {
                match p {
                    Progress::Looking(files) => {
                        bar.pulse();
                        detail.set_label(&format!("{} seen", format::count(files as usize, "file", "files")));
                    }
                    Progress::Comparing(done, all) => {
                        status.set_label("Comparing files");
                        bar.set_fraction(done as f64 / all.max(1) as f64);
                        detail.set_label(&format!("{} of {}", format::size(done), format::size(all)));
                    }
                }
            }
            let next: gtk::Widget = match find.await {
                Ok(Ok(groups)) if groups.is_empty() => {
                    adw::StatusPage::builder().icon_name("object-select-symbolic").title("No duplicates").description("Every file here is the only one of its kind. Hidden files and files under 1 KB were not compared.").build().upcast()
                }
                Ok(Ok(groups)) => results(&window, &dialog, &page, &root, groups),
                Ok(Err(e)) => adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title("The search did not finish").description(format!("{e:#}")).build().upcast(),
                Err(_) => return,
            };
            stack.add_named(&next, Some("done"));
            stack.set_visible_child_name("done");
        }
    ));
}

fn results(window: &Window, dialog: &adw::Dialog, page: &adw::ToolbarView, root: &Path, groups: Vec<Group>) -> gtk::Widget {
    let choices: Rc<Vec<Rc<Choice>>> = Rc::new(groups.into_iter().map(|g| Rc::new(Choice::new(g))).collect());
    let mut store = gio::ListStore::new::<glib::BoxedAnyObject>();
    store.extend(choices.iter().map(|c| glib::BoxedAnyObject::new(c.clone())));

    let sum = gtk::Label::builder().xalign(0.0).css_classes(["usage-total"]).build();
    let count = gtk::Label::builder().xalign(0.0).css_classes(["soft"]).ellipsize(pango::EllipsizeMode::End).build();
    let go = gtk::Button::builder().label("Move to trash").css_classes(["suggested-action", "pill"]).valign(gtk::Align::Center).build();
    let update: Rc<dyn Fn()> = Rc::new(glib::clone!(
        #[strong]
        choices,
        #[weak]
        sum,
        #[weak]
        count,
        #[weak]
        go,
        move || {
            let files: usize = choices.iter().map(|c| c.count()).sum();
            let bytes = choices.iter().map(|c| c.count() as u64 * c.group.size).sum();
            sum.set_label(&format::size(bytes));
            count.set_label(&format!("by moving {}. One of each stays.", format::count(files, "copy", "copies")));
            go.set_sensitive(files > 0);
        }
    ));
    update();

    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        item.set_activatable(false);
        item.set_focusable(false);
        item.set_child(Some(&gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["twins"]).build()));
    });
    let root = root.to_owned();
    factory.connect_bind(glib::clone!(#[strong] update, move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let choice = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap().borrow::<Rc<Choice>>().clone();
        fill(&item.child().and_downcast::<gtk::Box>().unwrap(), &choice, &root, &update);
    }));
    let list = gtk::ListView::builder().model(&gtk::NoSelection::new(Some(store.clone()))).factory(&factory).css_classes(["twins-list"]).build();

    let names: Vec<&str> = RULES.iter().map(|(_, name)| *name).collect();
    let rule = gtk::DropDown::builder().model(&gtk::StringList::new(&names)).valign(gtk::Align::Center).tooltip_text("Which copy stays").build();
    rule.connect_selected_notify(glib::clone!(#[strong] choices, #[strong] update, move |d| {
        choices.iter().for_each(|c| c.keep(RULES[d.selected() as usize].0));
        // Rows on screen are built again from the new choice.
        store.items_changed(0, store.n_items(), store.n_items());
        update();
    }));
    let numbers = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
    numbers.append(&sum);
    numbers.append(&count);
    let foot = gtk::Box::builder().spacing(12).css_classes(["tool-foot"]).build();
    foot.append(&numbers);
    foot.append(&rule);
    foot.append(&go);
    page.add_bottom_bar(&foot);

    let busy = Rc::new(Cell::new(false));
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |go| {
        if busy.replace(true) {
            return;
        }
        go.set_sensitive(false);
        let plan: Vec<(Vec<PathBuf>, Vec<PathBuf>)> = choices
            .iter()
            .map(|c| {
                let goes = c.goes.borrow();
                let side = |which: bool| c.group.files.iter().zip(goes.iter()).filter(|(_, g)| **g == which).map(|(f, _)| f.path.clone()).collect();
                (side(false), side(true))
            })
            .collect();
        glib::spawn_future_local(async move {
            // The search may be minutes old: a group whose kept file is gone keeps all its copies.
            let safe = gio::spawn_blocking(move || plan.into_iter().filter(|(stay, _)| stay.iter().any(|p| p.is_file())).flat_map(|(_, go)| go).collect::<Vec<_>>()).await.unwrap_or_default();
            dialog.close();
            if safe.is_empty() {
                window.toast("Nothing was moved: these files have changed since the search");
            } else {
                transfers::start(&window, Request::Trash(safe));
            }
        });
    }));
    gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build().upcast()
}

fn fill(card: &gtk::Box, choice: &Rc<Choice>, root: &Path, update: &Rc<dyn Fn()>) {
    while let Some(old) = card.first_child() {
        card.remove(&old);
    }
    let group = &choice.group;
    let first = &group.files[0].path;
    let (kind, _) = gio::content_type_guess(Some(first), None::<&[u8]>);
    let icon = gtk::Image::builder().gicon(&gio::content_type_get_symbolic_icon(&kind)).css_classes(["soft"]).build();
    let name = gtk::Label::builder().label(first.file_name().unwrap_or_default().to_string_lossy()).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).css_classes(["heading"]).build();
    let size = gtk::Label::builder().label(format!("{} × {}", group.files.len(), format::size(group.size))).css_classes(["soft"]).build();
    let head = gtk::Box::builder().spacing(10).css_classes(["twins-head"]).build();
    head.append(&icon);
    head.append(&name);
    head.append(&size);
    card.append(&head);

    let rows: Rc<RefCell<Vec<(gtk::CheckButton, gtk::Label, gtk::Box)>>> = Rc::default();
    let paint = {
        let (rows, choice) = (rows.clone(), choice.clone());
        Rc::new(move || {
            for ((check, badge, line), goes) in rows.borrow().iter().zip(choice.goes.borrow().iter()) {
                check.set_active(*goes);
                badge.set_label(if *goes { "To trash" } else { "Stays" });
                line.set_css_classes(if *goes { &["twin", "goes"] } else { &["twin"] });
            }
        })
    };
    for (at, file) in group.files.iter().enumerate() {
        // The heading has the name already, and the title the folder that was searched.
        let inside = file.path.strip_prefix(root).unwrap_or(&file.path);
        let text = match inside.parent() {
            _ if file.path.file_name() != first.file_name() => inside.display().to_string(),
            Some(folder) if !folder.as_os_str().is_empty() => folder.display().to_string(),
            _ => "In this folder".into(),
        };
        let path = gtk::Label::builder().label(&text).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Start).tooltip_text(file.path.to_string_lossy()).build();
        let day = glib::DateTime::from_unix_local(file.modified).and_then(|d| d.format("%-d %b %Y")).unwrap_or_default();
        let date = gtk::Label::builder().label(day).css_classes(["soft", "caption"]).build();
        let badge = gtk::Label::builder().css_classes(["badge"]).width_chars(8).build();
        let line = gtk::Box::builder().spacing(10).build();
        let check = gtk::CheckButton::builder().tooltip_text("Move this copy to the trash").build();
        line.append(&check);
        line.append(&path);
        line.append(&date);
        line.append(&badge);
        // The whole line is the target, not only the small box.
        let press = gtk::GestureClick::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let flip = {
            let (choice, paint, update) = (choice.clone(), paint.clone(), update.clone());
            move || {
                choice.flip(at);
                paint();
                update();
            }
        };
        press.connect_released(glib::clone!(#[strong] flip, move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            flip();
        }));
        line.add_controller(press);
        // Space and Enter on the box arrive here; paint() sets what is already true.
        check.connect_toggled(glib::clone!(#[strong] choice, move |c| {
            if c.is_active() != choice.goes.borrow()[at] {
                flip();
            }
        }));
        card.append(&line);
        rows.borrow_mut().push((check, badge, line));
    }
    paint();
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidra_core::dupes::Copy;

    #[test]
    fn one_always_stays() {
        let file = |p: &str, modified| Copy { path: p.into(), modified };
        let c = Choice::new(Group { size: 5, files: vec![file("/long/path/a", 1), file("/b", 2), file("/deep/c", 3)] });
        assert_eq!((c.goes.borrow().clone(), c.count()), (vec![false, true, true], 2));
        c.flip(0);
        assert_eq!(*c.goes.borrow(), [true, false, true]);
        c.flip(1);
        assert_eq!(*c.goes.borrow(), [false, true, true]);
        c.keep(Keep::Newest);
        assert_eq!(*c.goes.borrow(), [true, true, false]);
        c.keep(Keep::Shortest);
        assert_eq!(*c.goes.borrow(), [true, false, true]);
    }
}

//! Holding files against the checksums somebody published for them.

use super::{job, picked_files};
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::format;
use obsidra_core::ops::sums::{self, Line, Verdict};
use obsidra_core::ops::{Control, name_of};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

pub fn create(window: &Window) {
    let files: Vec<PathBuf> = window.pane().selected().iter().filter(|e| !e.is_dir()).map(|e| e.path()).collect();
    let title = format!("Calculating the checksum of {}", if let [one] = &files[..] { format!("“{}”", name(one)) } else { format::count(files.len(), "file", "files") });
    crate::tools::job::start_with(window, title, String::new(), move |control| Ok(sums::write_list(&files, control)?), |window, done| match done {
        Ok(list) => {
            window.toast(&format!("Created {}", name(&list)));
            job::made(window, "Create checksum file".into(), &[list]);
        }
        Err(e) => job::failed(window, "The checksum file was not created", &e),
    });
}

fn name(path: &Path) -> String {
    name_of(path).to_string_lossy().into_owned()
}

type Wanted = Vec<(PathBuf, Line)>;

/// The dialog: a verdict on top, ways to say what is expected, and a row for each file of a list.
struct Sheet {
    face: gtk::Image,
    head: gtk::Label,
    about: gtk::Label,
    bar: gtk::ProgressBar,
    list: gtk::ListBox,
    listing: gtk::ScrolledWindow,
    /// Counts checks, so that only the newest one speaks.
    turn: Cell<u32>,
    running: RefCell<Control>,
}

impl Sheet {
    fn say(&self, icon: &str, class: &str, head: &str, about: &str) {
        self.face.set_icon_name(Some(icon));
        self.face.set_css_classes(&["sum-face", class]);
        self.head.set_label(head);
        self.about.set_label(about);
        self.about.set_visible(!about.is_empty());
    }

    fn idle(&self) {
        self.turn.set(self.turn.get() + 1);
        self.running.borrow().cancel();
        self.bar.set_visible(false);
        self.listing.set_visible(false);
        self.say("security-medium-symbolic", "soft", "Is it the same file?", "Paste the checksum from the download page, or choose the list that came with it.");
    }

    /// `from`: where the checksums are from. `outside`: how many names of the list were left out.
    fn check(self: &Rc<Self>, wanted: Wanted, from: String, outside: usize) {
        self.running.borrow().cancel();
        let (turn, control) = (self.turn.get() + 1, Control::default());
        self.turn.set(turn);
        self.running.replace(control.clone());
        ui::clear(&self.list);
        self.listing.set_visible(false);
        self.bar.set_fraction(0.0);
        self.bar.set_visible(true);
        self.say("security-medium-symbolic", "soft", "Checking…", &from);
        let work = control.clone();
        let handle = std::thread::spawn(move || {
            let total = wanted.iter().filter_map(|(p, _)| std::fs::metadata(p).ok()).map(|m| m.len()).sum::<u64>();
            let mut out: Vec<(PathBuf, Verdict)> = vec![];
            for (path, line) in wanted {
                if work.canceller().is_cancelled() {
                    break;
                }
                let verdict = sums::check(&path, &line, &work);
                out.push((path, verdict));
            }
            (total, out)
        });
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = sheet)] self, async move {
            while !handle.is_finished() {
                glib::timeout_future(Duration::from_millis(60)).await;
                if sheet.turn.get() == turn {
                    sheet.bar.set_fraction(control.progress().fraction());
                }
            }
            if sheet.turn.get() == turn && let Ok((_, results)) = handle.join() {
                sheet.show(&results, &from, outside);
            }
        }));
    }

    fn show(&self, results: &[(PathBuf, Verdict)], from: &str, outside: usize) {
        self.bar.set_visible(false);
        let count = |f: fn(&Verdict) -> bool| results.iter().filter(|(_, v)| f(v)).count();
        let (good, bad) = (count(|v| matches!(v, Verdict::Good(_))), count(|v| matches!(v, Verdict::Bad)));
        let left_out = if outside > 0 { format!("{from}. {} outside its folder and not checked.", format::count(outside, "name in it is", "names in it are")) } else { from.to_string() };
        if let [(_, verdict)] = results {
            return match verdict {
                Verdict::Good(kind) => self.say("security-high-symbolic", "good", "The file is complete and unchanged", &format!("{} matches. {left_out}", kind.title())),
                Verdict::Bad => self.say("security-low-symbolic", "bad", "This is not the same file", &format!("It is damaged, incomplete or a different version. {left_out}")),
                Verdict::Missing => self.say("security-low-symbolic", "bad", "The file is not here", &left_out),
                Verdict::Failed(why) => self.say("security-low-symbolic", "bad", "The file could not be read", why),
            };
        }
        let head = if good == results.len() {
            format!("All {} are complete and unchanged", format::count(good, "file", "files"))
        } else if bad > 0 {
            format!("{bad} of {} do not match", format::count(results.len(), "file", "files"))
        } else {
            format!("{good} of {} match, the rest could not be checked", format::count(results.len(), "file", "files"))
        };
        let fine = good == results.len();
        self.say(if fine { "security-high-symbolic" } else { "security-low-symbolic" }, if fine { "good" } else { "bad" }, &head, &left_out);
        // What needs attention comes first.
        let mut order: Vec<_> = results.iter().collect();
        order.sort_by_key(|(_, v)| match v {
            Verdict::Bad => 0,
            Verdict::Failed(_) => 1,
            Verdict::Missing => 2,
            Verdict::Good(_) => 3,
        });
        for (path, verdict) in order.iter().take(500) {
            let (icon, class, text) = match verdict {
                Verdict::Good(kind) => ("object-select-symbolic", "good", format!("{} matches", kind.title())),
                Verdict::Bad => ("dialog-warning-symbolic", "bad", "Does not match".into()),
                Verdict::Missing => ("edit-find-symbolic", "soft", "Not here".into()),
                Verdict::Failed(why) => ("dialog-warning-symbolic", "bad", why.clone()),
            };
            let row = gtk::Box::builder().spacing(10).css_classes(["sum-row"]).build();
            row.append(&gtk::Image::builder().icon_name(icon).css_classes([class]).build());
            row.append(&gtk::Label::builder().label(name(path)).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).build());
            row.append(&gtk::Label::builder().label(text).css_classes(["soft", "caption"]).ellipsize(pango::EllipsizeMode::End).build());
            self.list.append(&row);
        }
        // A dialog on the screen does not grow for its content, so the list says how much it needs.
        self.listing.set_min_content_height((results.len() as i32 * 37).min(280));
        self.listing.set_visible(true);
    }
}

pub fn verify(window: &Window) {
    let files: Vec<PathBuf> = window.pane().selected().iter().filter(|e| !e.is_dir()).map(|e| e.path()).collect();
    if picked_files(window).is_empty() {
        return;
    }
    let is_list = matches!(&files[..], [one] if sums::is_list(&name(one)));
    let face = gtk::Image::builder().pixel_size(44).build();
    let head = gtk::Label::builder().css_classes(["title-3"]).wrap(true).justify(gtk::Justification::Center).build();
    let about = gtk::Label::builder().css_classes(["soft"]).wrap(true).wrap_mode(pango::WrapMode::WordChar).justify(gtk::Justification::Center).build();
    let bar = gtk::ProgressBar::builder().css_classes(["ops-bar"]).margin_top(6).visible(false).build();
    let top = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).valign(gtk::Align::Center).height_request(150).build();
    for part in [face.upcast_ref::<gtk::Widget>(), head.upcast_ref(), about.upcast_ref(), bar.upcast_ref()] {
        top.append(part);
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["sum-list"]).build();
    let listing = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(280).css_classes(["ops-slab"]).margin_top(12).visible(false).build();
    let sheet = Rc::new(Sheet { face, head, about, bar, list, listing, turn: Cell::new(0), running: RefCell::default() });
    sheet.idle();

    let expected = adw::EntryRow::builder().title("Checksum").visible(files.len() == 1 && !is_list).build();
    let choose = adw::ActionRow::builder().title("Choose a checksum file…").activatable(true).visible(!is_list).build();
    choose.add_prefix(&gtk::Image::from_icon_name("document-open-symbolic"));
    let ways = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(12).visible(!is_list).build();
    ways.append(&expected);
    ways.append(&choose);
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(24).margin_end(24).margin_bottom(24).build();
    body.append(&top);
    body.append(&sheet.listing);
    body.append(&ways);
    let what = if let [one] = &files[..] { name(one) } else { format::count(files.len(), "file", "files") };
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Verify checksums", &what)).build());
    let dialog = adw::Dialog::builder().title("Verify checksums").content_width(480).child(&page).build();

    expected.connect_changed(glib::clone!(#[strong] sheet, #[strong] files, move |entry| {
        let text = entry.text();
        let line = sums::parse(text.trim().as_bytes(), "").into_iter().next();
        let odd = line.is_none() && !text.trim().is_empty();
        if odd { entry.add_css_class("error") } else { entry.remove_css_class("error") }
        entry.set_title(if odd { "This is not a complete checksum" } else { "Checksum" });
        match line {
            Some(line) => sheet.check(vec![(files[0].clone(), line)], "Compared with what you pasted".into(), 0),
            None => sheet.idle(),
        }
    }));
    let wanted = files.clone();
    choose.connect_activated(glib::clone!(#[weak] window, #[strong] sheet, move |_| {
        let picker = gtk::FileDialog::builder().title("Choose a checksum file").modal(true).build();
        picker.set_initial_folder(wanted[0].parent().map(gio::File::for_path).as_ref());
        glib::spawn_future_local(glib::clone!(#[strong] sheet, #[strong] wanted, async move {
            let Some(list) = picker.open_future(Some(&window)).await.ok().and_then(|f| f.path()) else { return };
            sheet.against(list, wanted).await;
        }));
    }));
    let running = sheet.clone();
    dialog.connect_closed(move |_| {
        running.turn.set(running.turn.get() + 1);
        running.running.borrow().cancel();
    });
    // What can be known without asking is checked at once.
    glib::spawn_future_local(async move {
        if is_list {
            let list = files[0].clone();
            let read = gio::spawn_blocking(move || sums::read_list(&list)).await;
            match read {
                Ok(Ok((wanted, outside))) => sheet.check(wanted, format!("From {}", name(&files[0])), outside),
                Ok(Err(e)) => sheet.say("security-low-symbolic", "bad", "This list can't be used", &e.to_string()),
                Err(_) => {}
            }
            return;
        }
        let all = files.clone();
        let found: Vec<(PathBuf, PathBuf, Line)> = gio::spawn_blocking(move || all.into_iter().filter_map(|f| sums::lists_for(&f).into_iter().next().map(|(list, line)| (f, list, line))).collect()).await.unwrap_or_default();
        if let Some((_, list, _)) = found.first() && found.len() == files.len() && sheet.turn.get() == 1 {
            let from = format!("From {}, found beside it", name(list));
            sheet.check(found.into_iter().map(|(f, _, line)| (f, line)).collect(), from, 0);
        }
    });
    dialog.present(Some(window));
}

impl Sheet {
    /// A list from anywhere: its lines are matched by name, or used as they are when it names nothing.
    async fn against(self: &Rc<Self>, list: PathBuf, files: Vec<PathBuf>) {
        let from = format!("From {}", name(&list));
        let shown = name(&list);
        let read = gio::spawn_blocking(move || {
            let text = std::fs::metadata(&list).and_then(|m| if m.len() > 16 << 20 { Err(std::io::Error::other("This file is too big to be a checksum list.")) } else { std::fs::read(&list) })?;
            Ok::<_, std::io::Error>(sums::parse(&text, &shown))
        });
        let lines = match read.await {
            Ok(Ok(lines)) => lines,
            Ok(Err(e)) => return self.say("security-low-symbolic", "bad", "This list can't be used", &e.to_string()),
            Err(_) => return,
        };
        let wanted: Wanted = files
            .iter()
            .filter_map(|f| {
                let named = lines.iter().find(|l| l.name.as_ref().is_some_and(|n| n.file_name() == f.file_name()));
                let bare = lines.first().filter(|l| files.len() == 1 && lines.len() == 1 && l.name.is_none());
                Some((f.clone(), named.or(bare)?.clone()))
            })
            .collect();
        if wanted.is_empty() {
            self.idle();
            return self.say("security-low-symbolic", "bad", "Nothing to compare with", &format!("{} says nothing about {}.", from.trim_start_matches("From "), if files.len() == 1 { "this file" } else { "these files" }));
        }
        self.check(wanted, from, 0);
    }
}

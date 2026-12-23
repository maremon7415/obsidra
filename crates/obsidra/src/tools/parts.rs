//! Cutting a file into numbered parts and putting them together again.

use obsidra_core::{lang::tr, mark, t};
use super::{job, picked_files, short};
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use obsidra_core::{archive, format};
use std::path::PathBuf;
use std::rc::Rc;

const SIZES: [(&str, u64); 4] = [(mark!("25 MB, for e-mail"), 25_000_000), ("100 MB", 100_000_000), (mark!("700 MB, for a CD"), 700_000_000), (mark!("4 GB, for FAT32 drives"), (4 << 30) - 1)];
const MB: u64 = 1_000_000;

/// Two rows that pick how big a part may be: the usual sizes, or any number of megabytes.
#[derive(Clone)]
pub struct SizeRows {
    pub pick: adw::ComboRow,
    pub other: adw::SpinRow,
    /// Whether the first choice is not to split at all.
    optional: bool,
}

impl SizeRows {
    pub fn new(title: &str, optional: bool, now: Option<u64>) -> Self {
        let mut names: Vec<&str> = if optional { vec![t!("One file")] } else { vec![] };
        names.extend(SIZES.iter().map(|s| tr(s.0)));
        names.push(t!("Another size…"));
        let pick = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&names)).build();
        let other = adw::SpinRow::with_range(1.0, 1_000_000.0, 1.0);
        other.set_title(t!("Megabytes in each part"));
        other.set_value(now.map_or(50.0, |n| (n / MB) as f64));
        let known = now.and_then(|n| SIZES.iter().position(|s| s.1 == n));
        let first = usize::from(optional);
        pick.set_selected(match (now, known) {
            (None, _) => 0,
            (_, Some(at)) => at + first,
            _ => SIZES.len() + first,
        } as u32);
        let rows = SizeRows { pick, other, optional };
        let show = glib::clone!(#[strong(rename_to = other)] rows.other, move |pick: &adw::ComboRow| other.set_visible(pick.selected() as usize == SIZES.len() + first));
        show(&rows.pick);
        rows.pick.connect_selected_notify(show);
        rows
    }

    pub fn size(&self) -> Option<u64> {
        let at = (self.pick.selected() as usize).checked_sub(usize::from(self.optional))?;
        Some(SIZES.get(at).map_or(self.other.value() as u64 * MB, |s| s.1))
    }

    pub fn on_change(&self, f: impl Fn() + 'static) {
        let f = Rc::new(f);
        let again = f.clone();
        self.pick.connect_selected_notify(move |_| f());
        self.other.connect_value_notify(move |_| again());
    }
}

pub fn can_split(window: &Window) -> bool {
    matches!(&window.pane().selected()[..], [one] if !one.is_dir() && one.size > MB) && !picked_files(window).is_empty()
}

pub fn split(window: &Window) {
    let (Some(entry), Some(file)) = (window.pane().selected().first().cloned(), picked_files(window).pop()) else { return };
    let rows = SizeRows::new(t!("Size of a part"), false, None);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&rows.pick);
    list.append(&rows.other);
    let result = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft"]).margin_top(14).margin_bottom(14).build();
    let go = gtk::Button::builder().label(t!("Split file")).css_classes(["suggested-action", "pill"]).build();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(24).margin_end(24).margin_top(8).margin_bottom(24).build();
    body.append(&list);
    body.append(&result);
    body.append(&go);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Split file"), &entry.display_name())).build());
    let dialog = adw::Dialog::builder().title(t!("Split file")).content_width(440).child(&page).default_widget(&go).build();

    let (name, total) = (entry.display_name().into_owned(), entry.size);
    let update = glib::clone!(#[strong] rows, #[weak] result, #[weak] go, move || {
        let size = rows.size().unwrap_or(MB);
        let count = total.div_ceil(size);
        go.set_sensitive((2..=999).contains(&count));
        result.set_label(&match count {
            0 | 1 => t!("The file has {size}, so it fits in one part.", size = format::size(total)),
            1000.. => t!("That makes more than 999 parts. Choose a bigger size.").into(),
            _ => t!("Makes {count} files, “{name}.001” to “{name}.{count}”. The original stays.", count, name),
        });
    });
    update();
    rows.on_change(update);
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        dialog.close();
        let (file, size) = (file.clone(), rows.size().unwrap_or(MB));
        let title = t!("Splitting “{file}”", file = file.file_name().unwrap_or_default().to_string_lossy());
        let places = t!("In {file}", file = short(file.parent().unwrap_or(&file)));
        job::start(&window, title, places, move |cancel, tell| archive::split(&file, size, cancel, tell), |window, done| match done {
            Ok(parts) => {
                window.toast(&t!("Split into {parts} parts", parts = parts.len()));
                job::made(window, t!("Split file").into(), &parts);
            }
            Err(e) => job::failed(window, t!("The file was not split"), &e),
        });
    }));
    dialog.present(Some(window));
}

pub fn joinable(window: &Window) -> Option<PathBuf> {
    picked_files(window).into_iter().find(|p| p.file_name().is_some_and(|n| archive::is_part(&n.to_string_lossy())))
}

pub fn join(window: &Window) {
    let Some(part) = joinable(window) else { return };
    let title = t!("Joining “{name}”", name = part.file_stem().unwrap_or_default().to_string_lossy());
    let places = t!("In {name}", name = short(part.parent().unwrap_or(&part)));
    job::start(window, title, places, move |cancel, tell| archive::join(&part, cancel, tell), |window, done| match done {
        Ok(whole) => {
            window.toast(&t!("Made {name}", name = whole.file_name().unwrap_or_default().to_string_lossy()));
            job::made(window, t!("Join parts").into(), &[whole]);
        }
        Err(e) => job::failed(window, t!("The parts were not joined"), &e),
    });
}

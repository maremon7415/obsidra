//! What a folder or several chosen files come to, by kind: at the side while no single file is chosen.

use crate::icons::{self, Icon};
use crate::tools::treemap::{KINDS, kind_of};
use adw::prelude::*;
use gtk::pango;
use obsidra_core::{Entry, format, lang::tr, t, tn};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub folders: usize,
    /// How many files of each of `KINDS`, and their bytes.
    kinds: [(usize, u64); KINDS.len()],
}

impl Sum {
    pub fn of(entries: &[Arc<Entry>]) -> Self {
        let mut sum = Sum::default();
        for entry in entries {
            if entry.is_dir() {
                sum.folders += 1;
            } else {
                let kind = &mut sum.kinds[kind_of(&entry.name)];
                *kind = (kind.0 + 1, kind.1 + entry.size);
            }
        }
        sum
    }

    pub fn items(&self) -> usize {
        self.folders + self.kinds.iter().map(|k| k.0).sum::<usize>()
    }

    fn bytes(&self) -> u64 {
        self.kinds.iter().map(|k| k.1).sum()
    }
}

/// The page of a folder called `name`, or of what was chosen in it.
pub fn page(sum: &Sum, name: &str, folder: bool) -> gtk::Widget {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).valign(gtk::Align::Center).css_classes(["sum"]).build();
    let icon = icons::image(if folder { Icon::Folder(None) } else { Icon::Document }, 80);
    icon.set_margin_bottom(8);
    page.append(&icon);
    let line = |text: &str, class: &str| gtk::Label::builder().label(text).wrap(true).wrap_mode(pango::WrapMode::WordChar).lines(2).ellipsize(pango::EllipsizeMode::Middle).justify(gtk::Justification::Center).css_classes([class]).build();
    let count = tn!("{n} item", "{n} items", n = sum.items());
    page.append(&line(if folder { name } else { &count }, "title-4"));
    let bytes = (sum.bytes() > 0).then(|| format::size(sum.bytes()));
    let facts = [folder.then_some(count.clone()), bytes].into_iter().flatten().collect::<Vec<_>>().join("  \u{b7}  ");
    if !facts.is_empty() {
        page.append(&line(&facts, "soft"));
    }
    let rows = gtk::Grid::builder().column_spacing(10).row_spacing(8).margin_top(18).build();
    let mut row = 0;
    let mut add = |mark: gtk::Widget, what: &str, count: usize, size: String| {
        mark.set_valign(gtk::Align::Center);
        rows.attach(&mark, 0, row, 1, 1);
        rows.attach(&gtk::Label::builder().label(what).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::End).build(), 1, row, 1, 1);
        rows.attach(&gtk::Label::builder().label(obsidra_core::lang::number(count as u64)).xalign(1.0).css_classes(["soft", "numeric"]).build(), 2, row, 1, 1);
        rows.attach(&gtk::Label::builder().label(size).xalign(1.0).css_classes(["soft", "numeric"]).build(), 3, row, 1, 1);
        row += 1;
    };
    if sum.folders > 0 {
        add(gtk::Image::builder().icon_name("folder-symbolic").pixel_size(12).css_classes(["soft"]).build().upcast(), t!("Folders"), sum.folders, String::new());
    }
    let mut kinds: Vec<_> = sum.kinds.iter().zip(KINDS).filter(|(k, _)| k.0 > 0).collect();
    kinds.sort_by_key(|(k, _)| std::cmp::Reverse(k.1));
    for (&(count, bytes), (class, label)) in kinds {
        let dot = gtk::Box::builder().halign(gtk::Align::Center).css_classes(["dot", &format!("kind-{class}")]).build();
        add(dot.upcast(), tr(label), count, format::size(bytes));
    }
    page.append(&rows);
    gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&page).build().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums() {
        let all: Vec<_> = [("a.jpg", 5), ("b.PNG", 7), ("c.mp4", 100), ("notes", 1)].iter().map(|(name, size)| Arc::new(Entry {
            dir: std::path::Path::new("/x").into(), name: name.into(), kind: obsidra_core::Kind::File, is_link: false, broken: false,
            size: *size, modified: 0, created: None, mode: 0, uid: 0, gid: 0,
        })).collect();
        let sum = Sum::of(&all);
        assert_eq!((sum.items(), sum.bytes(), sum.folders), (4, 113, 0));
        assert_eq!(sum.kinds[0], (2, 12));
        assert_eq!(sum.kinds[1], (1, 100));
    }
}

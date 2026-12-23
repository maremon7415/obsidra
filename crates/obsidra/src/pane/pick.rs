//! Selecting many files at once: by a pattern, or everything of one kind.

use obsidra_core::{lang, t, tn};
use super::Pane;
use crate::icons;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib};
use obsidra_core::format;
use obsidra_core::search::glob;

/// "*.jpg, *.png": the alternatives. A word without `*` or `?` may be anywhere in the name.
fn patterns(text: &str) -> Vec<Vec<char>> {
    let word = |w: &str| if w.contains(['*', '?']) { w.to_owned() } else { format!("*{w}*") };
    text.to_lowercase().split([',', ';']).map(str::trim).filter(|w| !w.is_empty()).map(|w| word(w).chars().collect()).collect()
}

impl Pane {
    fn matching(&self, text: &str) -> gtk::Bitset {
        let wanted = patterns(text);
        let found = gtk::Bitset::new_empty();
        for (i, e) in self.imp().list.entries().iter().enumerate() {
            let name = self.shown_name(e).to_lowercase();
            if wanted.iter().any(|p| glob(p, &name)) {
                found.add(i as u32);
            }
        }
        found
    }

    /// Asks for a pattern and counts what it would select while it is typed.
    pub fn ask_pattern(&self) {
        let text = gtk::Entry::builder().placeholder_text("*.jpg, *.png").width_chars(24).build();
        text.update_property(&[gtk::accessible::Property::Label(t!("Names to select"))]);
        let count = gtk::Label::builder().xalign(0.0).hexpand(true).css_classes(["soft", "caption"]).build();
        let add = gtk::Button::builder().label(t!("Add")).tooltip_text(t!("Keep what is selected and add these")).css_classes(["flat"]).build();
        let select = gtk::Button::builder().label(t!("Select")).css_classes(["suggested-action"]).build();
        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        foot.append(&count);
        foot.append(&add);
        foot.append(&select);
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["pattern"]).build();
        column.append(&gtk::Label::builder().label(t!("Select by name")).xalign(0.0).css_classes(["heading"]).build());
        column.append(&text);
        column.append(&foot);
        let popover = gtk::Popover::builder().child(&column).position(gtk::PositionType::Bottom).has_arrow(false).build();
        popover.set_parent(self);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(self.width() / 2, 8, 1, 1)));

        let show = glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[weak]
            text,
            #[weak]
            count,
            #[weak]
            add,
            #[weak]
            select,
            move || {
                let n = pane.matching(&text.text()).size() as usize;
                count.set_label(&if text.text().trim().is_empty() {
                    t!("* is any text, ? one letter").into()
                } else if n == 0 {
                    t!("Nothing here is called that").into()
                } else {
                    tn!("{n} file of {all}", "{n} files of {all}", n = n, all = lang::number(pane.entry_count() as u64))
                });
                select.set_sensitive(n > 0);
                add.set_sensitive(n > 0 && pane.selected_count() > 0);
            }
        );
        show();
        text.connect_changed(move |_| show());
        let done = glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[weak]
            text,
            #[weak]
            popover,
            move |more: bool| {
                let set = pane.matching(&text.text());
                if set.is_empty() {
                    return;
                }
                let first = set.minimum();
                if more {
                    set.union(&pane.imp().list.selection());
                }
                pane.select_set(&set);
                popover.popdown();
                pane.scroll_to(first, true);
            }
        );
        text.connect_activate(glib::clone!(#[strong] done, move |_| done(false)));
        select.connect_clicked(glib::clone!(#[strong] done, move |_| done(false)));
        add.connect_clicked(move |_| done(true));
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |p| {
                let p = p.clone();
                glib::idle_add_local_once(move || {
                    p.unparent();
                    pane.focus_list();
                });
            }
        ));
        popover.popup();
        text.grab_focus();
    }

    /// Everything of the same type as what is selected.
    pub fn select_same_kind(&self) {
        let kinds: std::collections::HashSet<_> = self.selected().iter().map(|e| icons::file_type(e).label.clone()).collect();
        self.select_where(|e| kinds.contains(&icons::file_type(e).label));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_patterns() {
        let fits = |text: &str, name: &str| patterns(text).iter().any(|p| glob(p, name));
        assert!(fits("*.JPG", "a.jpg") && !fits("*.jpg", "a.jpg.txt"));
        assert!(fits("*.png; report", "my report 2.pdf") && fits("img_??", "img_07"));
        assert!(!fits(" , ", "a") && !fits("", "a"));
    }
}

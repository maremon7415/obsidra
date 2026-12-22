//! Renaming in place.

use super::Pane;
use super::cell::Cell as FileCell;
use crate::transfers;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib};
use obsidra_core::Entry;
use obsidra_core::ops::Request;
use std::sync::Arc;

pub struct Renaming {
    entry: Arc<Entry>,
    cell: FileCell,
    text: gtk::Entry,
    warning: gtk::Popover,
}

/// How many characters of a name to select: all but the ending.
fn stem(name: &str, dir: bool) -> i32 {
    let end = if dir { None } else { name.find(".tar.").filter(|&i| i > 0).or_else(|| name.rfind('.').filter(|&i| i > 0)) };
    name[..end.unwrap_or(name.len())].chars().count() as i32
}

fn problem(name: &str, taken: bool) -> Option<String> {
    Some(match name {
        "" => "A name needs at least one character".into(),
        "." | ".." => "This name has a special meaning; pick another".into(),
        _ if name.contains('/') => "A name can’t contain a slash".into(),
        _ if name.len() > 255 => "This name is too long".into(),
        _ if taken => format!("“{name}” is already here"),
        _ => return None,
    })
}

impl Pane {
    /// Starts editing the first selected name.
    pub fn rename_selected(&self) {
        let set = self.imp().selection.selection();
        if !set.is_empty() {
            self.rename_row(set.minimum());
        }
    }

    fn rename_row(&self, at: u32) {
        self.scroll_to(at, gtk::ListScrollFlags::NONE);
        // A row that was out of view gets its cell in the next frames.
        let frames = std::cell::Cell::new(0);
        let wanted = self.imp().list.entries().get(at as usize).cloned();
        let begin = move |pane: &Pane| {
            let mut found = None;
            pane.cells(|c| if c.is_mapped() && c.entry() == wanted {
                found = Some(c.clone())
            });
            match found {
                Some(cell) => {
                    pane.edit(&cell);
                    true
                }
                None => frames.replace(frames.get() + 1) > 10,
            }
        };
        if !begin(self) {
            self.add_tick_callback(move |pane, _| if begin(pane) { glib::ControlFlow::Break } else { glib::ControlFlow::Continue });
        }
    }

    fn edit(&self, cell: &FileCell) {
        self.stop_renaming();
        let Some(entry) = cell.entry() else { return };
        let name = entry.display_name().into_owned();
        let text = gtk::Entry::builder().text(&name).css_classes(["rename"]).has_frame(false).build();
        text.update_property(&[gtk::accessible::Property::Label("New name")]);
        let label = gtk::Label::builder().wrap(true).max_width_chars(32).build();
        let warning = gtk::Popover::builder().child(&label).autohide(false).can_focus(false).position(gtk::PositionType::Bottom).css_classes(["rename-warning"]).build();
        cell.set_editor(Some(text.clone().upcast()));
        warning.set_parent(&text);
        self.imp().renaming.replace(Some(Renaming { entry: entry.clone(), cell: cell.clone(), text: text.clone(), warning: warning.clone() }));
        text.grab_focus();
        text.select_region(0, stem(&name, entry.is_dir()));

        text.connect_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[weak]
            warning,
            #[weak]
            label,
            move |text| {
                let wrong = pane.name_problem(&text.text());
                label.set_label(wrong.as_deref().unwrap_or_default());
                if wrong.is_some() {
                    text.add_css_class("error");
                    warning.popup();
                } else {
                    text.remove_css_class("error");
                    warning.popdown();
                }
            }
        ));
        text.connect_activate(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| pane.finish_renaming(false, true)
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                match key {
                    gdk::Key::Escape => {
                        let at = pane.imp().renaming.borrow().as_ref().and_then(|r| r.cell.position());
                        pane.stop_renaming();
                        if let Some(at) = at {
                            pane.scroll_to(at, gtk::ListScrollFlags::FOCUS);
                        }
                    }
                    gdk::Key::Tab => pane.finish_renaming(true, true),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        text.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| pane.finish_renaming(false, false)
        ));
        text.add_controller(focus);
    }

    fn name_problem(&self, name: &str) -> Option<String> {
        let imp = self.imp();
        let own = imp.renaming.borrow().as_ref().map(|r| r.entry.clone())?;
        // From what is listed, hidden files included; the engine checks the disk itself.
        let taken = own.name != name && imp.all.borrow().iter().any(|e| e.name == name && e.dir == own.dir);
        problem(name, taken)
    }

    /// Applies the new name. An unusable one keeps the editor open, or is dropped when the user has gone elsewhere.
    fn finish_renaming(&self, next: bool, stay: bool) {
        let imp = self.imp();
        let Some((entry, new, at)) = imp.renaming.borrow().as_ref().map(|r| (r.entry.clone(), r.text.text(), r.cell.position())) else { return };
        if self.name_problem(&new).is_some() {
            if !stay {
                self.stop_renaming();
            }
            return;
        }
        let following = at.map(|a| a + 1).filter(|&a| next && a < imp.list.n_items());
        self.stop_renaming();
        // A name that is not UTF-8 looks unchanged too, and then it is.
        if *new != *entry.display_name()
            && let Some(window) = self.window()
        {
            transfers::start(&window, Request::Rename(vec![(entry.path(), entry.dir.join(&new))]));
            if !next {
                self.imp().expected.replace([new.as_str().into()].into());
            }
        }
        match (following, at) {
            (Some(row), _) => {
                self.select_rows(&[row]);
                self.rename_row(row);
            }
            (None, Some(at)) if stay => self.scroll_to(at, gtk::ListScrollFlags::FOCUS),
            _ => {}
        }
    }

    pub(super) fn stop_renaming(&self) {
        // Taken out first: removing the editor makes it lose the focus, which would come back here.
        let Some(r) = self.imp().renaming.take() else { return };
        r.warning.unparent();
        r.cell.set_editor(None);
    }

    pub(super) fn stop_renaming_in(&self, cell: &FileCell) {
        if self.imp().renaming.borrow().as_ref().is_some_and(|r| r.cell == *cell) {
            self.stop_renaming();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(stem("photo.jpg", false), 5);
        assert_eq!(stem("back.up.tar.gz", false), 7);
        assert_eq!(stem(".bashrc", false), 7);
        assert_eq!(stem("v1.2", true), 4);
        assert_eq!(stem("ছবি.png", false), 3);
        assert!(problem("a/b", false).is_some() && problem("", false).is_some() && problem("x", true).is_some());
        assert!(problem("fine.txt", false).is_none());
    }
}

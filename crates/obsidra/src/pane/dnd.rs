//! Dragging files out of the listing and dropping them into it.

use super::Pane;
use crate::{clipboard, icons, thumbs, transfers, ui};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::ops::Request;
use obsidra_core::{Entry, Location};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// The folder row under a drag, and the wait before it opens by itself.
#[derive(Default)]
pub struct Hover {
    row: Option<PathBuf>,
    spring: Option<glib::SourceId>,
}

thread_local! {
    /// File system of each path seen during a drag; None while it is being looked up.
    static DEVICES: RefCell<HashMap<PathBuf, Option<u64>>> = RefCell::default();
}

fn device(path: &Path) -> Option<u64> {
    if let Some(known) = DEVICES.with_borrow(|d| d.get(path).copied()) {
        return known;
    }
    DEVICES.with_borrow_mut(|d| d.insert(path.into(), None));
    let path = path.to_owned();
    glib::spawn_future_local(async move {
        let of = path.clone();
        let dev = gio::spawn_blocking(move || of.symlink_metadata().ok().map(|m| m.dev())).await.ok().flatten();
        DEVICES.with_borrow_mut(|d| d.insert(path, dev));
    });
    None
}

/// What may be done with the files above `target`. On Wayland GTK names only the action agreed on last, so the first answer would
/// stay for the whole drag; until the files are dropped the compositor itself keeps to what their owner allows. Wayland has no links
/// either, but whoever lets its files be copied can't mind one.
fn offered(target: &gtk::DropTarget, dropped: bool) -> gdk::DragAction {
    let Some(files) = target.current_drop() else { return target.actions() };
    if !files.display().backend().is_wayland() {
        files.actions()
    } else if !dropped {
        target.actions()
    } else if files.actions().contains(gdk::DragAction::COPY) {
        files.actions() | gdk::DragAction::LINK
    } else {
        files.actions()
    }
}

/// Ctrl copies, Shift moves, Alt links; without a key, files stay on their file system by moving.
fn choose(offered: gdk::DragAction, keys: gdk::ModifierType, same_disk: bool) -> gdk::DragAction {
    let wanted = if keys.contains(gdk::ModifierType::CONTROL_MASK) {
        gdk::DragAction::COPY
    } else if keys.contains(gdk::ModifierType::SHIFT_MASK) {
        gdk::DragAction::MOVE
    } else if keys.contains(gdk::ModifierType::ALT_MASK) {
        gdk::DragAction::LINK
    } else if same_disk {
        gdk::DragAction::MOVE
    } else {
        gdk::DragAction::COPY
    };
    [wanted, gdk::DragAction::COPY, gdk::DragAction::MOVE, gdk::DragAction::LINK].into_iter().find(|a| offered.contains(*a)).unwrap_or(gdk::DragAction::empty())
}

fn files_in(value: Option<glib::Value>) -> Vec<PathBuf> {
    value.and_then(|v| v.get::<gdk::FileList>().ok()).map(|l| l.files().iter().filter_map(|f| f.path()).collect()).unwrap_or_default()
}

/// The files of a drag, in a form that answers questions about thousands of them at every move of the pointer.
#[derive(Default)]
pub struct Dragged {
    files: Vec<PathBuf>,
    set: HashSet<PathBuf>,
    /// The folders they are in.
    from: HashSet<PathBuf>,
}

impl Dragged {
    fn new(files: Vec<PathBuf>) -> Self {
        Dragged { set: files.iter().cloned().collect(), from: files.iter().filter_map(|f| f.parent().map(Into::into)).collect(), files }
    }

    /// Whether these files can go there at all: not into themselves, and not to where they already are.
    fn fit(&self, to: &Path, action: gdk::DragAction) -> bool {
        !to.ancestors().any(|a| self.set.contains(a)) && (action == gdk::DragAction::COPY || !self.from.contains(to))
    }
}

impl Pane {
    pub(super) fn start_drags(&self) {
        let source = gtk::DragSource::builder().actions(gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK).propagation_phase(gtk::PropagationPhase::Capture).build();
        source.connect_prepare(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            None,
            move |source, x, y| {
                let imp = pane.imp();
                // Fingers scroll. In the columns view the column under the pointer has this too.
                if source.current_sequence().is_some() || imp.strip.borrow().is_some() {
                    return None;
                }
                if pane.location() == Location::Home || imp.renaming.borrow().is_some() || imp.arriving.get().is_some() {
                    return None;
                }
                let (cell, cx, cy) = pane.cell_at(x, y)?;
                let at = cell.position()?;
                // The empty part of a row starts a rubber band, unless the row was picked before.
                if cell.on_check(cx, cy) || !cell.on_content(cx, cy) && !pane.board().pressed_picked() {
                    return None;
                }
                if !imp.list.is_selected(at) {
                    pane.select_rows(&[at]);
                }
                if !pane.on_disk() {
                    return crate::tools::dragged_packed(&pane.window()?);
                }
                let paths: Vec<_> = pane.selected().iter().map(|e| e.path()).collect();
                Some(clipboard::provider(&paths, false))
            }
        ));
        source.connect_drag_begin(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_, drag| {
                if let Ok(icon) = gtk::DragIcon::for_drag(drag).downcast::<gtk::DragIcon>() {
                    icon.set_child(Some(&pane.drag_icon()));
                    drag.set_hotspot(-12, -8);
                }
            }
        ));
        self.imp().stage.add_controller(source);
    }

    /// Up to three of the files as a loose pile, with their number.
    fn drag_icon(&self) -> gtk::Widget {
        let files = self.selected();
        let pile = gtk::Fixed::new();
        let shown = files.len().min(3);
        for (i, e) in files.iter().take(3).enumerate().rev() {
            let step = 7.0 * (shown - 1 - i) as f64;
            let picture = thumbs::want(e, 48 * self.scale_factor(), adw::StyleManager::default().is_dark()).and_then(|w| thumbs::cached(&w));
            let art = picture.unwrap_or_else(|| icons::texture(icons::of(e), 48 * self.scale_factor(), &self.accent(), adw::StyleManager::default().is_dark()));
            let image = gtk::Image::builder().paintable(&art).pixel_size(48).build();
            pile.put(&image, 14.0 - step + 7.0 * (shown - 1) as f64 / 2.0, step / 2.0 + 4.0);
        }
        let over = gtk::Overlay::builder().child(&pile).build();
        if files.len() > 1 {
            over.add_overlay(&gtk::Label::builder().label(files.len().to_string()).halign(gtk::Align::End).valign(gtk::Align::Start).css_classes(["drag-count"]).build());
        }
        let line = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).css_classes(["drag-icon"]).build();
        line.append(&over);
        if let [one] = &files[..] {
            line.append(&gtk::Label::builder().label(one.display_name()).max_width_chars(22).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(["drag-name"]).build());
        }
        line.upcast()
    }

    pub(super) fn is_drop_target(&self, entry: &Entry) -> bool {
        self.imp().drop.borrow().row.as_ref().is_some_and(|p| entry.is_dir() && *p == entry.path())
    }

    /// In an archive: whether the files are in it already. Then they move, and anything else is copied.
    fn within(&self, files: &[PathBuf]) -> Option<bool> {
        let Location::Archive { file, .. } = self.location() else { return None };
        Some(files.first().is_some_and(|f| f.starts_with(file)))
    }

    /// The folder a drop at this point goes to, and whether it is a row of its own.
    fn drop_folder(&self, x: f64, y: f64) -> Option<(PathBuf, bool)> {
        let packed = crate::tools::packed_folder_at(self.location());
        if self.holds_columns() || self.location() == Location::Trash || !self.on_disk() && packed.is_none() {
            return None;
        }
        let row = self.cell_at(x, y).and_then(|(c, ..)| c.entry()).filter(|e| e.is_dir()).map(|e| (e.path(), true));
        row.or_else(|| self.location().folder().map(Into::into).or(packed).map(|p| (p, false)))
    }

    /// Everything below a folder is in it already: let go over the list, nothing moves up out of its own folder.
    fn has_already(&self, files: &[PathBuf], to: &Path) -> bool {
        self.is_flat() && files.iter().any(|f| f.starts_with(to))
    }

    /// Read once, when they are there to be read.
    fn dragged(&self, target: &gtk::DropTarget) -> Rc<Dragged> {
        let mut dragged = self.imp().dragged.borrow_mut();
        if dragged.files.is_empty() {
            *dragged = Rc::new(Dragged::new(files_in(target.value())));
        }
        dragged.clone()
    }

    fn hover(&self, row: Option<PathBuf>) {
        let mut hover = self.imp().drop.borrow_mut();
        if hover.row == row {
            return;
        }
        if let Some(timer) = hover.spring.take() {
            timer.remove();
        }
        if let Some(path) = row.clone() {
            hover.spring = Some(glib::timeout_add_local_once(
                Duration::from_millis(850),
                glib::clone!(
                    #[weak(rename_to = pane)]
                    self,
                    move || {
                        let mut hover = pane.imp().drop.borrow_mut();
                        (hover.spring, hover.row) = (None, None);
                        drop(hover);
                        pane.navigate(&match pane.location() {
                            Location::Archive { file, .. } => Location::Archive { inner: path.strip_prefix(&file).unwrap_or(&path).into(), file },
                            _ => Location::Path(path),
                        });
                    }
                ),
            ));
        }
        hover.row = row;
        drop(hover);
        self.cells(|c| c.queue_draw());
    }

    /// Every column takes drops of its own, the pane that holds them does not.
    fn holds_columns(&self) -> bool {
        self.imp().strip.borrow().is_some()
    }

    pub(super) fn accept_drops(&self) {
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK);
        target.set_preload(true);
        let over = glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            gdk::DragAction::empty(),
            move |target: &gtk::DropTarget, x: f64, y: f64| {
                pane.board().near_edge(y);
                let dragged = pane.dragged(target);
                let files = &dragged.files;
                let place = pane.drop_folder(x, y).filter(|(to, row)| *row || !pane.has_already(files, to));
                let offered = offered(target, false);
                let action = place.as_ref().map_or(gdk::DragAction::empty(), |(to, _)| {
                    let same = pane.within(files).unwrap_or_else(|| files.first().is_some_and(|f| device(f).is_some_and(|d| device(to) == Some(d))));
                    let action = if pane.is_choosing() { gdk::DragAction::COPY } else { choose(offered, ui::held_keys(&pane), same) };
                    if pane.is_choosing() || dragged.fit(to, action) { action } else { gdk::DragAction::empty() }
                });
                pane.hover(place.filter(|(to, row)| *row && !dragged.set.contains(to)).map(|p| p.0));
                action
            }
        );
        target.connect_enter(glib::clone!(
            #[strong]
            over,
            move |t, x, y| {
                DEVICES.take();
                if let Some(pane) = t.widget().and_then(|w| w.ancestor(Pane::static_type())).and_downcast::<Pane>() {
                    pane.imp().dragged.take();
                }
                over(t, x, y)
            }
        ));
        target.connect_motion(over);
        target.connect_leave(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| {
                pane.board().drift(0.0);
                pane.hover(None);
                pane.imp().dragged.take();
            }
        ));
        target.connect_drop(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            false,
            move |target, value, x, y| {
                let files = files_in(Some(value.clone()));
                let place = pane.drop_folder(x, y).filter(|(to, row)| *row || !pane.has_already(&files, to));
                pane.board().drift(0.0);
                pane.hover(None);
                let (Some((to, _)), Some(window), false) = (place, pane.window(), files.is_empty()) else { return false };
                if let Some(chooser) = window.chooser() {
                    chooser.dropped(&window, files);
                    return true;
                }
                let offered = offered(target, true);
                let keys = ui::held_keys(&pane);
                let packed = pane.within(&files);
                glib::spawn_future_local(async move {
                    let (first, folder) = (files[0].clone(), to.clone());
                    let same = match packed {
                        Some(same) => same,
                        None => gio::spawn_blocking(move || matches!((first.symlink_metadata(), folder.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev())).await.unwrap_or(false),
                    };
                    let action = choose(offered, keys, same);
                    let dragged = Dragged::new(files);
                    if !dragged.fit(&to, action) {
                        return;
                    }
                    let files = dragged.files;
                    let request = match action {
                        gdk::DragAction::MOVE => Request::Move { sources: files, to },
                        gdk::DragAction::LINK => Request::Link { sources: files, to },
                        _ if files.iter().all(|f| f.parent() == Some(&to)) => Request::Duplicate(files),
                        _ => Request::Copy { sources: files, to },
                    };
                    transfers::start(&window, request);
                });
                true
            }
        ));
        self.imp().stage.add_controller(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_disks_decide() {
        let all = gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK;
        let none = gdk::ModifierType::empty();
        assert_eq!(choose(all, none, true), gdk::DragAction::MOVE);
        assert_eq!(choose(all, none, false), gdk::DragAction::COPY);
        assert_eq!(choose(all, gdk::ModifierType::CONTROL_MASK, true), gdk::DragAction::COPY);
        assert_eq!(choose(gdk::DragAction::COPY, gdk::ModifierType::SHIFT_MASK, true), gdk::DragAction::COPY);
        let files = Dragged::new(vec![PathBuf::from("/a/b")]);
        assert!(!files.fit(Path::new("/a/b/c"), gdk::DragAction::COPY));
        assert!(!files.fit(Path::new("/a"), gdk::DragAction::MOVE));
        assert!(files.fit(Path::new("/a"), gdk::DragAction::COPY));
        assert!(files.fit(Path::new("/x"), gdk::DragAction::MOVE));
    }
}

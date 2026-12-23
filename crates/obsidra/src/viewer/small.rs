//! The windows of films and songs. They are small, a film fills its own to the edges, and its bars lie
//! over it and go away together with its controls.

use super::{Frame, settings};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dress {
    #[default]
    Usual,
    Song,
    Film,
}

/// The width of the smallest film window.
const TINY: i32 = 400;

/// A window of this shape with the area of a wide film that is `width` across, no larger than `most`.
fn shaped((wide, high): (i32, i32), width: i32, most: (i32, i32)) -> (i32, i32) {
    let shape = f64::from(wide.max(1)) / f64::from(high.max(1));
    let area = f64::from(width) * f64::from(width) * 9.0 / 16.0;
    let (w, h) = ((area * shape).sqrt(), (area / shape).sqrt());
    let by = (f64::from(most.0) / w).min(f64::from(most.1) / h).min(1.0);
    ((w * by).round().max(f64::from(TINY).min(w)) as i32, (h * by).round().max(180.0) as i32)
}

impl Frame {
    /// `film` is its size when that is known already.
    pub fn dress(&self, how: Dress, film: Option<(i32, i32)>) {
        if self.dress.replace(how) == how {
            return;
        }
        for (class, on) in [("film-window", how == Dress::Film), ("song-window", how == Dress::Song)] {
            if on { self.window.add_css_class(class) } else { self.window.remove_css_class(class) }
        }
        self.window.set_size_request(if how == Dress::Usual { 360 } else { 320 }, if how == Dress::Usual { 300 } else { 180 });
        self.show_top(true);
        self.set_bars();
        match how {
            Dress::Usual => {
                if self.window.is_mapped() {
                    let (wide, high) = settings::get().viewer_size;
                    self.window.set_default_size(wide, high);
                }
            }
            Dress::Song => {
                let size = settings::get().song_size;
                self.ask_size(size);
            }
            Dress::Film => self.ask_size(self.film_size(film.unwrap_or((16, 9)))),
        }
    }

    /// Which bars there are, and whether the file lies below them.
    pub(super) fn set_bars(&self) {
        let (how, full) = (self.dress.get(), self.window.is_fullscreen());
        let film = how == Dress::Film;
        self.page.set_extend_content_to_top_edge(film || full);
        self.page.set_extend_content_to_bottom_edge(full);
        self.page.set_reveal_top_bars(film || !full);
        self.page.set_reveal_bottom_bars(how == Dress::Usual && !full);
    }

    /// The bar over a film.
    pub fn show_top(&self, on: bool) {
        let on = on || self.dress.get() != Dress::Film;
        if on { self.header.remove_css_class("away") } else { self.header.add_css_class("away") }
        self.header.set_can_target(on);
    }

    /// Whether the user is at the bar over a film.
    pub fn at_top(&self) -> bool {
        self.menu.is_active() || self.header.state_flags().contains(gtk::StateFlags::PRELIGHT)
    }

    fn film_size(&self, film: (i32, i32)) -> (i32, i32) {
        let display = WidgetExt::display(&self.window);
        let monitor = self.window.surface().and_then(|s| display.monitor_at_surface(&s)).or_else(|| display.monitors().item(0).and_downcast::<gdk::Monitor>());
        let room = monitor.map_or((1280, 720), |m| (m.geometry().width(), m.geometry().height()));
        shaped(film, settings::get().film_width, (room.0 * 7 / 10, room.1 * 7 / 10))
    }

    fn ask_size(&self, size: (i32, i32)) {
        if !self.window.is_maximized() && !self.window.is_fullscreen() {
            self.asked.set(size);
            self.below.set(0);
            self.window.set_default_size(size.0, size.1);
        }
    }

    /// Gives the window the shape of its film, unless the user has given it another.
    pub fn fit_film(&self, film: (i32, i32)) {
        if self.dress.get() == Dress::Film && self.window.default_size() == self.asked.get() {
            let size = self.film_size(film);
            if size != self.asked.get() {
                self.ask_size(size);
            }
        }
    }

    /// Makes place for something so high below the player, and takes it away again with 0.
    pub fn grow(&self, high: i32) {
        let by = high - self.below.replace(high);
        let (now, asked) = (self.window.default_size(), self.asked.get());
        if !self.window.is_maximized() && !self.window.is_fullscreen() {
            self.window.set_default_size(now.0, (now.1 + by).max(180));
            // What the user made of the window before stays what the user made of it.
            self.asked.set((asked.0, asked.1 + by));
        }
    }

    /// Between a very small window for the corner of the screen and the usual one.
    pub fn shrink(&self, film: (i32, i32)) {
        self.window.set_fullscreened(false);
        self.window.set_maximized(false);
        let tiny = self.window.default_size().0 <= TINY + 20;
        self.ask_size(if tiny { self.film_size(film) } else { shaped(film, TINY, (TINY, TINY)) });
    }

    pub(super) fn keep_size(&self) {
        let window = &self.window;
        let (size, big) = (window.default_size(), window.is_maximized() || window.is_fullscreen());
        let changed = !big && size != self.asked.get();
        let size = (size.0, size.1 - self.below.get());
        settings::update(|s| match self.dress.get() {
            Dress::Usual => {
                s.viewer_maximized = window.is_maximized();
                if !big {
                    s.viewer_size = (window.width(), window.height());
                }
            }
            Dress::Song if changed => s.song_size = size,
            Dress::Film if changed => s.film_width = (f64::from(size.0) * f64::from(size.1) * 16.0 / 9.0).sqrt().round() as i32,
            _ => {}
        });
    }

    /// A film is taken by the picture itself and carried elsewhere, as a small window has little else to hold.
    pub fn carry_by(self: &Rc<Self>, film: &impl IsA<gtk::Widget>) {
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = frame)] self, move |g, dx, dy| {
            if dx.abs() + dy.abs() < 10.0 || frame.dress.get() != Dress::Film || frame.window.is_fullscreen() {
                return;
            }
            let (Some(top), Some(device), Some((x, y))) = (frame.window.surface().and_downcast::<gdk::Toplevel>(), g.current_event_device(), g.start_point()) else { return };
            let Some(at) = g.widget().and_then(|w| w.compute_point(&frame.window, &gtk::graphene::Point::new(x as f32, y as f32))) else { return };
            let shadow = frame.window.surface_transform();
            g.set_state(gtk::EventSequenceState::Claimed);
            top.begin_move(&device, gdk::BUTTON_PRIMARY as i32, f64::from(at.x()) + shadow.0, f64::from(at.y()) + shadow.1, g.current_event_time());
        }));
        film.add_controller(drag);
    }
}

#[cfg(test)]
mod tests {
    use super::shaped;

    #[test]
    fn windows_of_films() {
        let screen = (1344, 756);
        assert_eq!(shaped((1920, 1080), 800, screen), (800, 450));
        assert_eq!(shaped((3840, 2160), 800, screen), (800, 450));
        // Of a phone: as much to see, but never higher than the screen.
        assert_eq!(shaped((1080, 1920), 800, screen), (425, 756));
        assert_eq!(shaped((1920, 1080), 400, (400, 400)), (400, 225));
        assert_eq!(shaped((1920, 1080), 3000, screen), (1344, 756));
    }
}

//! Small pieces the transfer dialogs share.

use crate::icons;
use adw::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib};
use obsidra_core::format;
use std::path::Path;

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(classes.to_vec()).build()
}

pub fn icon_button(icon: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder().icon_name(icon).tooltip_text(name).valign(gtk::Align::Center).css_classes(["flat", "circular"]).build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

/// The icon of a file, replaced by the picture itself when it is one.
pub fn picture(path: &Path, is_dir: bool, size: i32) -> gtk::Widget {
    let kind = if is_dir { "inode/directory".into() } else { gio::content_type_guess(Some(path), None::<&[u8]>).0 };
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(160).width_request(size).height_request(size).halign(gtk::Align::Center).build();
    stack.add_child(&icons::image(if is_dir { icons::folder(path) } else { icons::named(&path.to_string_lossy()) }, size.min(64)));
    if gio::content_type_is_a(&kind, "image/*") {
        let path = path.to_path_buf();
        let load = move || {
            // A 50 MB scan is not worth the wait here.
            if std::fs::metadata(&path).ok()?.len() > 50 << 20 {
                return None;
            }
            let image = gdk_pixbuf::Pixbuf::from_file_at_scale(&path, size * 2, size * 2, true).ok()?;
            Some(gdk::Texture::for_pixbuf(&image.apply_embedded_orientation().unwrap_or(image)))
        };
        glib::spawn_future_local(glib::clone!(#[weak] stack, async move {
            if let Ok(Some(texture)) = gio::spawn_blocking(load).await {
                let picture = gtk::Picture::builder().paintable(&texture).content_fit(gtk::ContentFit::ScaleDown).css_classes(["ops-picture"]).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
                stack.add_child(&picture);
                stack.set_visible_child(&picture);
            }
        }));
    }
    stack.upcast()
}

/// "14:05" today, "12 Mar, 14:05" before that.
pub fn moment(seconds: i64) -> String {
    let (Ok(then), Ok(now)) = (glib::DateTime::from_unix_local(seconds), glib::DateTime::now_local()) else { return String::new() };
    let today = (then.year(), then.day_of_year()) == (now.year(), now.day_of_year());
    then.format(if today { "%H:%M" } else { "%-d %b, %H:%M" }).map(Into::into).unwrap_or_default()
}

/// "12 March 2026, 14:05"
pub fn date(seconds: i64) -> String {
    let time = glib::DateTime::from_unix_local(seconds);
    time.and_then(|t| t.format("%-d %B %Y, %H:%M")).map_or_else(|_| "Unknown".into(), Into::into)
}

/// "4.2 GB (4,509,715,660 bytes)"
pub fn exact_size(bytes: u64) -> String {
    if bytes < 1024 { format::count(bytes as usize, "byte", "bytes") } else { format!("{} ({})", format::size(bytes), format::count(bytes as usize, "byte", "bytes")) }
}

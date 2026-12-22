//! Work that takes a while, shown as one floating row with a bar and Cancel.

use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::archive::{OnProgress, Progress};
use obsidra_core::{Cancel, format};
use std::time::Duration;

/// Runs `work` on a worker thread, then `done` here. The row appears only when the work takes
/// longer than a moment. A job stopped by its Cancel button never reaches `done`.
pub fn start<T: Send + 'static>(window: &Window, title: &str, work: impl FnOnce(&Cancel, OnProgress) -> anyhow::Result<T> + Send + 'static, done: impl FnOnce(&Window, anyhow::Result<T>) + 'static) {
    let cancel = Cancel::default();
    let (tell, told) = async_channel::bounded::<Progress>(1);
    let stop = cancel.clone();
    let running = gio::spawn_blocking(move || {
        work(&stop, &|p| {
            // The row only wants the newest; a full channel means it has not drawn the last one yet.
            let _ = tell.force_send(p);
        })
    });
    let (window, title, stop) = (window.clone(), title.to_owned(), cancel.clone());
    glib::spawn_future_local(async move {
        // Closing the window must not leave half an archive behind.
        let _alive = window.application().map(|a| a.hold());
        let row = glib::spawn_future_local(glib::clone!(
            #[weak]
            window,
            async move {
                glib::timeout_future(Duration::from_millis(350)).await;
                show(&window, &title, &stop, told).await;
            }
        ));
        let result = running.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Something went wrong inside Obsidra. Nothing was changed.")));
        // Asked before the row goes, because dismissing it cancels too.
        let stopped = cancel.is_cancelled();
        row.abort();
        if stopped && result.is_err() {
            window.toast("Cancelled");
        } else {
            done(&window, result);
        }
    });
}

/// Takes the toast away when the job ends, however it ends.
struct Shown(adw::Toast);

impl Drop for Shown {
    fn drop(&mut self) {
        self.0.dismiss();
    }
}

async fn show(window: &Window, title: &str, cancel: &Cancel, told: async_channel::Receiver<Progress>) {
    let Some(overlay) = window.pane().ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() else { return };
    let name = gtk::Label::builder().label(title).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).build();
    let amount = gtk::Label::builder().css_classes(["soft", "caption"]).build();
    let bar = gtk::ProgressBar::builder().css_classes(["job-bar"]).build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&name);
    line.append(&amount);
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(7).width_request(300).css_classes(["job"]).build();
    body.append(&line);
    body.append(&bar);
    let toast = adw::Toast::builder().custom_title(&body).timeout(0).button_label("Cancel").priority(adw::ToastPriority::High).build();
    toast.connect_dismissed(glib::clone!(#[strong] cancel, move |_| cancel.cancel()));
    // The button means cancel; so does closing the toast.
    let shown = Shown(toast.clone());
    overlay.add_toast(toast);
    while let Ok(p) = told.recv().await {
        if p.total > 0 && p.done >= p.total {
            // Everything is read, but compressors take a while to write the last of it.
            amount.set_label("Finishing…");
            bar.set_fraction(1.0);
        } else if p.total > 0 {
            bar.set_fraction(p.done as f64 / p.total as f64);
            amount.set_label(&format!("{} of {}", format::size(p.done), format::size(p.total)));
        } else {
            bar.pulse();
            amount.set_label(&format::size(p.done));
        }
        if !p.name.is_empty() {
            name.set_tooltip_text(Some(&p.name));
        }
    }
    // All bytes are through; the last files are being put in place.
    std::future::pending::<()>().await;
    drop(shown);
}

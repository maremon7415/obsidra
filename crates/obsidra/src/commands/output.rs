//! What a command writes, while it writes it.

use obsidra_core::t;
use super::{Run, spawn};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Past this much text the window would only get slower.
const MOST: i32 = 2_000_000;

pub fn present(window: &Window, name: &str, run: Run) {
    let view = gtk::TextView::builder().editable(false).cursor_visible(false).monospace(true).wrap_mode(gtk::WrapMode::WordChar).css_classes(["command-output"]).build();
    view.update_property(&[gtk::accessible::Property::Label(t!("Output"))]);
    let scroll = gtk::ScrolledWindow::builder().child(&view).vexpand(true).build();
    let empty = gtk::Label::builder().label(t!("Nothing written yet")).css_classes(["soft"]).can_target(false).build();
    let over = gtk::Overlay::builder().child(&scroll).build();
    over.add_overlay(&empty);
    let spinner = gtk::Spinner::builder().spinning(true).build();
    let state = gtk::Label::builder().label(t!("Running…")).xalign(0.0).hexpand(true).wrap(true).build();
    let copy = gtk::Button::builder().label(t!("Copy all")).css_classes(["flat"]).sensitive(false).build();
    let stop = gtk::Button::with_label(t!("Stop"));
    let foot = gtk::Box::builder().spacing(8).css_classes(["command-foot"]).build();
    for part in [spinner.upcast_ref::<gtk::Widget>(), state.upcast_ref(), copy.upcast_ref(), stop.upcast_ref()] {
        foot.append(part);
    }
    let page = adw::ToolbarView::builder().content(&over).build();
    page.add_top_bar(&adw::HeaderBar::builder().css_classes(["dialog-head"]).build());
    page.add_bottom_bar(&foot);
    let dialog = adw::Dialog::builder().title(name).child(&page).content_width(680).content_height(460).can_close(false).build();
    dialog.connect_close_attempt(glib::clone!(#[weak] state, move |_| state.set_label(t!("Still running. Stop it to close this window."))));

    let running: Rc<RefCell<Option<gio::Subprocess>>> = Rc::default();
    let stopped = Rc::new(Cell::new(false));
    let cancel = gio::Cancellable::new();
    let finished = Rc::new(Cell::new(false));
    stop.connect_clicked(glib::clone!(#[weak] dialog, #[strong] running, #[strong] stopped, #[strong] cancel, #[strong] finished, move |_| {
        if finished.get() {
            dialog.close();
            return;
        }
        stopped.set(true);
        // shortcut: only the program itself is told, not what it started; give it a process group if that matters.
        if let Some(process) = &*running.borrow() {
            process.send_signal(libc::SIGTERM);
        }
        cancel.cancel();
    }));
    copy.connect_clicked(glib::clone!(#[weak] view, move |_| {
        let text = view.buffer();
        crate::clipboard::set_text(&text.text(&text.start_iter(), &text.end_iter(), false));
    }));
    dialog.present(Some(window));
    glib::spawn_future_local(glib::clone!(#[weak] dialog, async move {
        let write = |text: &str| {
            empty.set_visible(false);
            copy.set_sensitive(true);
            let bar = scroll.vadjustment();
            let at_end = bar.value() + bar.page_size() >= bar.upper() - 40.0;
            let buffer = view.buffer();
            buffer.insert(&mut buffer.end_iter(), text);
            if at_end {
                glib::idle_add_local_once(glib::clone!(#[weak] scroll, move || scroll.vadjustment().set_value(f64::MAX)));
            }
        };
        let mut code = 0;
        for line in &run.lines {
            if stopped.get() {
                break;
            }
            let process = match spawn(&run, line, gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_MERGE) {
                Ok(process) => process,
                Err(e) => {
                    write(&format!("{}\n", e.message()));
                    code = 127;
                    break;
                }
            };
            running.replace(Some(process.clone()));
            let pipe = process.stdout_pipe().expect("asked for");
            let mut rest: Vec<u8> = vec![];
            loop {
                let read = gio::CancellableFuture::new(pipe.read_bytes_future(1 << 15, glib::Priority::DEFAULT_IDLE), cancel.clone());
                let Ok(Ok(bytes)) = read.await else { break };
                if bytes.is_empty() {
                    break;
                }
                rest.extend_from_slice(&bytes);
                write(&take_text(&mut rest));
                if view.buffer().char_count() > MOST {
                    write(t!("\nThere is more, but it is no longer shown here.\n"));
                    stopped.set(true);
                    process.send_signal(libc::SIGTERM);
                    break;
                }
            }
            if !rest.is_empty() {
                write(&String::from_utf8_lossy(&rest));
            }
            if !stopped.get() && process.wait_future().await.is_ok() {
                code = if process.has_exited() { process.exit_status() } else { -1 };
            }
        }
        running.take();
        finished.set(true);
        spinner.set_visible(false);
        state.set_label(&match code {
            _ if stopped.get() => t!("Stopped").to_owned(),
            0 => t!("Finished").to_owned(),
            -1 => t!("Ended by a signal").to_owned(),
            code => t!("Ended with error {code}", code),
        });
        if code != 0 && !stopped.get() {
            state.add_css_class("error");
        }
        empty.set_label(t!("It wrote nothing"));
        stop.set_label(t!("Close"));
        dialog.set_can_close(true);
        stop.grab_focus();
    }));
}

/// Takes the whole characters off the front; half of one waits for the next read.
fn take_text(bytes: &mut Vec<u8>) -> String {
    let whole = match std::str::from_utf8(bytes) {
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        _ => bytes.len(),
    };
    let rest = bytes.split_off(whole);
    // A bare NUL would end the text for GTK.
    String::from_utf8_lossy(&std::mem::replace(bytes, rest)).replace('\0', "\u{fffd}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn characters_are_not_cut_in_half() {
        let mut bytes = "aé".as_bytes()[..2].to_vec();
        assert_eq!(super::take_text(&mut bytes), "a");
        bytes.push(0xa9);
        assert_eq!(super::take_text(&mut bytes), "é");
        bytes.extend([0xff, b'b']);
        assert_eq!(super::take_text(&mut bytes), "\u{fffd}b");
    }
}

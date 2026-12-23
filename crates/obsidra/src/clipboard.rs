//! Files on the clipboard, in the forms Nautilus, Dolphin, Thunar and browsers understand.

use obsidra_core::t;
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::ops::{Request, names};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const GNOME: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";
const URIS: &str = "text/uri-list";

thread_local! {
    /// What this app cut and has not pasted yet; shown dimmed.
    static CUT: RefCell<Rc<HashSet<PathBuf>>> = RefCell::default();
}

pub fn cut_files() -> Rc<HashSet<PathBuf>> {
    CUT.with_borrow(Rc::clone)
}

fn clipboard() -> gdk::Clipboard {
    gdk::Display::default().expect("a display").clipboard()
}

/// Calls back after every change of the clipboard, once the cut marks are up to date.
pub fn on_change(f: impl Fn() + 'static) -> (gdk::Clipboard, glib::SignalHandlerId) {
    let board = clipboard();
    let id = board.connect_changed(move |board| {
        if !board.is_local() {
            CUT.take();
        }
        f();
    });
    (board, id)
}

pub fn set_files(paths: &[PathBuf], cut: bool) {
    // First, so that the change signal already finds the new marks.
    CUT.set(Rc::new(if cut { paths.iter().cloned().collect() } else { HashSet::new() }));
    if let Err(e) = clipboard().set_content(Some(&provider(paths, cut))) {
        eprintln!("obsidra: clipboard: {e}");
    }
}

/// The same bundle serves copy, cut and drag.
pub fn provider(paths: &[PathBuf], cut: bool) -> gdk::ContentProvider {
    let files: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
    let mut gnome = String::from(if cut { "cut" } else { "copy" });
    files.iter().for_each(|f| gnome += &format!("\n{}", f.uri()));
    let text = paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
    gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()),
        gdk::ContentProvider::for_bytes(GNOME, &glib::Bytes::from_owned(gnome)),
        gdk::ContentProvider::for_bytes(KDE_CUT, &glib::Bytes::from_static(if cut { b"1" } else { b"0" })),
        gdk::ContentProvider::for_value(&text.to_value()),
    ])
}

/// Escape after a cut: nothing is going to move.
pub fn forget_cut() {
    CUT.take();
    let _ = clipboard().set_content(None::<&gdk::ContentProvider>);
}

pub fn set_text(text: &str) {
    CUT.take();
    clipboard().set_text(text);
}

pub fn can_paste() -> bool {
    let formats = clipboard().formats();
    [GNOME, URIS, "text/plain", "text/plain;charset=utf-8"].iter().any(|m| formats.contain_mime_type(m))
        || [gdk::FileList::static_type(), gdk::Texture::static_type(), String::static_type()].iter().any(|t| formats.contains_type(*t))
        || formats.mime_types().iter().any(|m| m.starts_with("image/"))
}

async fn read(mime: &str) -> Option<Vec<u8>> {
    let (stream, _) = clipboard().read_future(&[mime], glib::Priority::DEFAULT).await.ok()?;
    let mut all = vec![];
    loop {
        let part = stream.read_bytes_future(1 << 16, glib::Priority::DEFAULT).await.ok()?;
        if part.is_empty() {
            return Some(all);
        }
        all.extend_from_slice(&part);
    }
}

/// `copy` or `cut` on the first line, then one address per line. Plain uri lists have no first word.
fn parse(text: &str) -> (bool, Vec<PathBuf>) {
    let paths = text.lines().map(str::trim).filter(|l| l.contains("://")).filter_map(|l| gio::File::for_uri(l).path()).collect();
    (text.trim_start().starts_with("cut"), paths)
}

async fn files() -> Option<(bool, Vec<PathBuf>)> {
    let formats = clipboard().formats();
    if formats.contain_mime_type(GNOME) {
        return Some(parse(&String::from_utf8_lossy(&read(GNOME).await?)));
    }
    if !formats.contain_mime_type(URIS) && !formats.contains_type(gdk::FileList::static_type()) {
        return None;
    }
    let cut = formats.contain_mime_type(KDE_CUT) && read(KDE_CUT).await.is_some_and(|b| b.first() == Some(&b'1'));
    let list = clipboard().read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await.ok()?;
    let paths = list.get::<gdk::FileList>().ok()?.files().iter().filter_map(|f| f.path()).collect();
    Some((cut, paths))
}

/// Links to the files on the clipboard. `make` says of which kind.
pub fn paste_links(window: &Window, to: &Path, make: fn(Vec<PathBuf>, PathBuf) -> Request) {
    let to = to.to_owned();
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        match files().await.filter(|(_, p)| !p.is_empty()) {
            Some((_, sources)) => transfers::start(&window, make(sources, to)),
            None => window.toast(t!("Copy files first, then paste links to them here")),
        }
    }));
}

pub fn has_files() -> bool {
    let formats = clipboard().formats();
    [GNOME, URIS].iter().any(|m| formats.contain_mime_type(m)) || formats.contains_type(gdk::FileList::static_type())
}

/// Files, a picture or text from the clipboard, into `to`.
pub fn paste(window: &Window, to: &Path) {
    let to = to.to_owned();
    glib::spawn_future_local(glib::clone!(
        #[weak]
        window,
        async move {
            if let Some((cut, sources)) = files().await.filter(|(_, p)| !p.is_empty()) {
                let here = sources.iter().all(|s| s.parent() == Some(&to));
                match (cut, here) {
                    (true, true) => return,
                    (true, false) => {
                        transfers::start(&window, Request::Move { sources, to });
                        // Pasting a cut twice would look for files that are gone.
                        forget_cut();
                    }
                    (false, true) => transfers::start(&window, Request::Duplicate(sources)),
                    (false, false) => transfers::start(&window, Request::Copy { sources, to }),
                }
                return;
            }
            // Asking for text first would turn a picture copied from a browser into its address.
            let picture = clipboard().read_texture_future().await.ok().flatten();
            let text = if picture.is_none() { clipboard().read_text_future().await.ok().flatten() } else { None };
            let (name, ending) = if picture.is_some() { (t!("Pasted image"), "png") } else { (t!("Pasted text"), "txt") };
            let made = gio::spawn_blocking(move || {
                let contents = match (picture, text) {
                    (Some(p), _) => p.save_to_png_bytes().to_vec(),
                    (_, Some(t)) if !t.is_empty() => t.as_bytes().to_vec(),
                    _ => return None,
                };
                let path = to.join(format!("{name}.{ending}"));
                let path = if path.symlink_metadata().is_ok() { names::free(&path, false, false, |_| false) } else { path };
                Some((path, contents))
            })
            .await;
            match made {
                Ok(Some((path, contents))) => {
                    transfers::start(&window, Request::NewFile { path, contents });
                }
                _ => window.toast(t!("There is nothing on the clipboard to paste here")),
            }
        }
    ));
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_what_others_write() {
        let (cut, paths) = super::parse("cut\nfile:///a%20b/c.txt\r\nfile:///d");
        assert!(cut);
        assert_eq!(paths, [std::path::PathBuf::from("/a b/c.txt"), "/d".into()]);
        assert!(!super::parse("file:///x").0);
    }
}

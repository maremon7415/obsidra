//! What an archive has in it, for its properties.

use super::properties::line;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::archive::{self, Details, Locked};
use obsidra_core::{format, t, tn};
use std::path::Path;

/// Filled in once the archive has been read. Stays away when it can't be.
pub fn group(file: &Path) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().visible(false).build();
    let file = file.to_owned();
    glib::spawn_future_local(glib::clone!(#[weak] group, async move {
        match gio::spawn_blocking(move || archive::details(&file)).await {
            Ok(Ok(d)) => fill(&group, &d),
            Ok(Err(e)) if e.is::<Locked>() => group.add(&line(t!("Password"), t!("Needed even to see the file names"))),
            _ => return,
        }
        group.set_visible(true);
    }));
    group
}

fn fill(group: &adw::PreferencesGroup, d: &Details) {
    group.add(&line(t!("Contents"), &format!("{}, {}", tn!("{n} file", "{n} files", n = d.files), tn!("{n} folder", "{n} folders", n = d.folders))));
    let size = format::size(d.size);
    // More than all of it is what a small file in a big wrapper takes.
    let share = if d.size > 0 && d.packed < d.size { t!("{size}, packed to {percent}% of that", size, percent = (d.packed * 100).div_ceil(d.size)) } else { size };
    group.add(&line(t!("Unpacked"), &share));
    if !d.methods.is_empty() {
        let methods = d.methods.join(", ");
        group.add(&line(t!("Compression"), &if d.solid { t!("{methods}, all files as one", methods) } else { methods }));
    }
    if d.locked {
        group.add(&line(t!("Password"), t!("Needed")));
    }
    if !d.comment.is_empty() {
        group.add(&line(t!("Comment"), &d.comment));
    }
}

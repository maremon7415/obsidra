use crate::{Cancel, Entry, Location};
use anyhow::Result;
use std::path::PathBuf;

/// The files a search looked into, each with the line it found.
type Lines = Vec<(PathBuf, Box<str>)>;

/// Reads any location. `batch` is called as entries arrive (search streams, folders come whole), with the lines
/// that a search inside files found.
pub fn load(at: &Location, cancel: &Cancel, all: &(dyn Fn(Vec<Entry>, Lines) + Sync)) -> Result<()> {
    let batch = |entries| all(entries, vec![]);
    match at {
        Location::Home => {}
        Location::Path(p) => batch(crate::list::list_dir(p)?),
        Location::Below(p) => _ = crate::below::run(p, false, cancel, &batch)?,
        Location::Archive { file, inner } => batch(crate::archive::entries(file, inner)?),
        Location::Search { root, query, contents, how } => crate::search::run(root, query, *contents, *how, cancel, &|found| {
            let lines = found.iter().filter_map(|f| Some((f.entry.path(), f.line.clone()?))).collect();
            all(found.into_iter().map(|f| f.entry).collect(), lines);
        })?,
        Location::Tag(tag) => batch(crate::tags::entries(tag)?),
        Location::Recent => batch(crate::recent::files(500).into_iter().map(|(e, _)| e).collect()),
        Location::Trash => batch(crate::trash::entries()?),
    }
    Ok(())
}

use crate::{Cancel, Entry, Location};
use anyhow::Result;

/// Reads any location. `batch` is called as entries arrive (search streams, folders come whole).
pub fn load(at: &Location, cancel: &Cancel, batch: &(dyn Fn(Vec<Entry>) + Sync)) -> Result<()> {
    match at {
        Location::Home => {}
        Location::Path(p) => batch(crate::list::list_dir(p)?),
        Location::Below(p) => _ = crate::below::run(p, false, cancel, batch)?,
        Location::Archive { file, inner } => batch(crate::archive::entries(file, inner)?),
        Location::Search { root, query, contents } => crate::search::run(root, query, *contents, cancel, batch)?,
        Location::Tag(tag) => batch(crate::tags::entries(tag)?),
        Location::Recent => batch(crate::recent::files(500).into_iter().map(|(e, _)| e).collect()),
        Location::Trash => batch(crate::trash::entries()?),
    }
    Ok(())
}

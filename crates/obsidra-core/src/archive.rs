use crate::Entry;
use anyhow::{Result, bail};
use std::path::Path;

/// The direct children of `inner` inside the archive. `Entry::dir` is `<archive>/<inner>`.
pub fn entries(_file: &Path, _inner: &Path) -> Result<Vec<Entry>> {
    bail!("Archives are not built yet")
}

pub fn is_archive(_name: &str) -> bool {
    false
}

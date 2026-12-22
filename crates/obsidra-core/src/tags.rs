use crate::Entry;
use anyhow::Result;
use std::path::Path;

pub const TAGS: [&str; 7] = ["Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Gray"];

pub fn entries(_tag: &str) -> Result<Vec<Entry>> {
    Ok(vec![])
}

/// The tags of a file, as indexes into `TAGS`.
pub fn of(_path: &Path) -> Vec<u8> {
    vec![]
}

pub fn set(_path: &Path, _tags: &[u8]) -> Result<()> {
    Ok(())
}

use crate::{Cancel, Entry};
use anyhow::{Result, bail};
use std::path::Path;

pub fn run(_root: &Path, _query: &str, _contents: bool, _cancel: &Cancel, _batch: &(dyn Fn(Vec<Entry>) + Sync)) -> Result<()> {
    bail!("Search is not built yet")
}

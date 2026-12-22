use crate::Entry;
use anyhow::Result;

/// Everything in every trash can. `Entry::path()` is the file inside the can.
pub fn entries() -> Result<Vec<Entry>> {
    Ok(vec![])
}

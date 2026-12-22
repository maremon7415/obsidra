use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Dir,
    File,
    /// Socket, fifo or device: listed, but never opened or read.
    Special,
}

/// One row of a listing. Links report what they point at in `kind` and `size`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Shared by every entry of a folder, so a big listing stays small.
    #[serde(with = "crate::wire")]
    pub dir: Arc<Path>,
    #[serde(with = "crate::wire")]
    pub name: OsString,
    pub kind: Kind,
    pub is_link: bool,
    /// A link whose target is missing.
    pub broken: bool,
    pub size: u64,
    /// Seconds since the epoch.
    pub modified: i64,
    pub created: Option<i64>,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

impl Entry {
    pub fn path(&self) -> PathBuf {
        self.dir.join(&self.name)
    }

    pub fn display_name(&self) -> std::borrow::Cow<'_, str> {
        self.name.to_string_lossy()
    }

    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    pub fn is_hidden(&self) -> bool {
        self.name.as_encoded_bytes().first() == Some(&b'.')
    }

    /// Lower-case extension without the dot; empty for folders and dotfiles.
    pub fn extension(&self) -> String {
        if self.is_dir() {
            return String::new();
        }
        Path::new(&self.name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
    }
}

//! What the app and its helper that runs as root say to each other: one JSON value a line.
//! The app writes a `Job` first and `Say`s after that; the helper answers with `Event`s and ends
//! with `Done` or `Refused`. Closing the helper's input stops it.

use crate::ops::info::Change;
use crate::ops::{Choice, Conflict, Progress, Report, Request, Undo};
use crate::{Entry, wire};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

/// Everything the helper can be asked for. Adding to this list widens what root does for a user.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Job {
    /// The rows of a folder.
    List(#[serde(with = "wire")] PathBuf),
    /// Copies a file to a new path that the user can write to; the copy is the user's.
    Read { #[serde(with = "wire")] file: PathBuf, #[serde(with = "wire")] copy: PathBuf },
    /// Puts an edited copy in the place of the file, unless that changed since it was read.
    Write { #[serde(with = "wire")] copy: PathBuf, #[serde(with = "wire")] file: PathBuf, seen: Stamp },
    /// Copy, move, duplicate, rename, new folder, new file and delete. Everything else is refused.
    Do(Request),
    Change { #[serde(with = "wire::list")] paths: Vec<PathBuf>, what: Change },
    Undo(Undo),
}

/// Tells whether a file is still the one that was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub inode: u64,
    pub size: u64,
    pub modified: (i64, i64),
}

impl From<&std::fs::Metadata> for Stamp {
    fn from(st: &std::fs::Metadata) -> Self {
        Stamp { inode: st.ino(), size: st.len(), modified: (st.mtime(), st.mtime_nsec()) }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Say {
    Answer(Choice),
    Pause(bool),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Event {
    Progress(Progress),
    Ask(Box<Conflict>),
    Rows(Vec<Entry>),
    /// The file as it was read or written.
    Stamp(Stamp),
    Done(Report),
    /// Nothing was done, and why.
    Refused(String),
}

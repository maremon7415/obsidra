//! The parts of Obsidra that need no window. Nothing here touches GTK, and every
//! function that reads the disk blocks: call it from a worker thread.

pub mod about;
pub mod admin;
pub mod archive;
pub mod below;
pub mod child;
pub mod cleanup;
pub mod cloud;
pub mod colour;
pub mod compare;
pub mod convert;
pub mod covers;
pub mod diff;
pub mod doc;
pub mod dupes;
pub mod entry;
pub mod far;
pub mod film;
pub mod font;
pub mod format;
pub mod git;
pub mod group;
pub mod index;
pub mod kinds;
pub mod lang;
pub mod list;
pub mod listing;
pub mod load;
pub mod localsend;
pub mod location;
pub mod meta;
pub mod notes;
pub mod ops;
pub mod paper;
pub mod palette;
pub mod picture;
pub mod raster;
pub mod recent;
pub mod rename;
pub mod rules;
pub mod retouch;
pub mod search;
pub mod share;
pub mod shot;
pub mod smb;
pub mod songs;
pub mod sort;
pub mod subtitles;
pub mod tags;
pub mod text;
pub mod trash;
pub mod usage;
pub mod versions;
pub mod wire;
pub mod words;

pub use entry::{Entry, Kind};
pub use location::Location;

/// Set from the interface thread to stop a worker.
#[derive(Clone, Default, Debug)]
pub struct Cancel(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether both stop the same work.
    pub fn is(&self, other: &Cancel) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

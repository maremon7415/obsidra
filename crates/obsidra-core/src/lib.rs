//! The parts of Obsidra that need no window. Nothing here touches GTK, and every
//! function that reads the disk blocks: call it from a worker thread.

pub mod admin;
pub mod archive;
pub mod covers;
pub mod diff;
pub mod dupes;
pub mod entry;
pub mod format;
pub mod git;
pub mod list;
pub mod load;
pub mod location;
pub mod ops;
pub mod recent;
pub mod rename;
pub mod search;
pub mod shot;
pub mod sort;
pub mod subtitles;
pub mod table;
pub mod tags;
pub mod trash;
pub mod usage;
pub mod wire;

pub use entry::{Entry, Kind};
pub use location::Location;

/// Set from the interface thread to stop a worker.
#[derive(Clone, Default, Debug)]
pub struct Cancel(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

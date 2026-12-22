use std::path::PathBuf;

/// A change to the disk the user asked for. Every one of them goes through the engine,
/// so every one has progress, conflicts and undo.
#[derive(Clone, Debug)]
pub enum Request {
    Copy { sources: Vec<PathBuf>, to: PathBuf },
    Move { sources: Vec<PathBuf>, to: PathBuf },
    Link { sources: Vec<PathBuf>, to: PathBuf },
    /// Copies next to the originals.
    Duplicate(Vec<PathBuf>),
    /// Old and new full paths.
    Rename(Vec<(PathBuf, PathBuf)>),
    NewFolder(PathBuf),
    NewFile { path: PathBuf, contents: Vec<u8> },
    Trash(Vec<PathBuf>),
    /// Paths inside a trash can, back to where they came from.
    Restore(Vec<PathBuf>),
    /// For good. The interface asks first.
    Delete(Vec<PathBuf>),
    EmptyTrash,
}

use crate::t;
use crate::search::How;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Anywhere a pane can be. Network places are plain paths: gvfs mounts them under /run/user.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Location {
    Home,
    Path(PathBuf),
    /// All files of a folder and the folders in it, as one list.
    Below(PathBuf),
    /// A folder inside an archive; `inner` is empty at the archive's root.
    Archive { file: PathBuf, inner: PathBuf },
    /// `root` is where the search began, also when it goes everywhere.
    Search {
        root: PathBuf,
        query: String,
        contents: bool,
        #[serde(default)]
        how: How,
    },
    Tag(String),
    Recent,
    Trash,
}

impl Location {
    pub fn title(&self) -> String {
        let name = |p: &Path| p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
        match self {
            Location::Home => t!("Home").into(),
            Location::Path(p) => name(p),
            Location::Below(p) => t!("Everything in {name}", name = name(p)),
            Location::Archive { file, inner } => name(if inner.as_os_str().is_empty() { file } else { inner }),
            Location::Search { query, .. } => t!("Search: {query}", query),
            Location::Tag(t) => t.clone(),
            Location::Recent => t!("Recent").into(),
            Location::Trash => t!("Trash").into(),
        }
    }

    pub fn parent(&self) -> Option<Location> {
        match self {
            Location::Path(p) => p.parent().map(|p| Location::Path(p.into())),
            Location::Archive { file, inner } => Some(match inner.parent() {
                Some(up) => Location::Archive { file: file.clone(), inner: up.into() },
                // An archive opened from inside another one leads back there.
                None => match crate::archive::origin(file) {
                    Some((outer, member)) => Location::Archive { file: outer, inner: member.parent()?.into() },
                    None => Location::Path(file.parent()?.into()),
                },
            }),
            Location::Search { root, .. } | Location::Below(root) => Some(Location::Path(root.clone())),
            _ => None,
        }
    }

    /// The same place in a form that means something after a restart: copies of nested archives are private and short-lived.
    pub fn lasting(self) -> Location {
        match &self {
            Location::Archive { file, .. } if let Some((outer, member)) = crate::archive::origin(file) => Location::Archive { file: outer, inner: member.parent().map(Into::into).unwrap_or_default() }.lasting(),
            _ => self,
        }
    }

    /// The real folder new files go into, when there is one.
    pub fn folder(&self) -> Option<&Path> {
        match self {
            Location::Path(p) | Location::Below(p) => Some(p),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_leaves_an_archive() {
        let file = PathBuf::from("/a/b.zip");
        let deep = Location::Archive { file: file.clone(), inner: "x".into() };
        let root = deep.parent().unwrap();
        assert_eq!(root, Location::Archive { file, inner: "".into() });
        assert_eq!(root.parent(), Some(Location::Path("/a".into())));
        assert_eq!(Location::Path("/".into()).parent(), None);
    }
}

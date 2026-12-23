//! Stars and a comment, kept on the file itself where KDE's programs keep them too.

use crate::t;
use anyhow::{Context, Result, bail};
use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// 0 to 10, as halves of a star.
const STARS: &CStr = c"user.baloo.rating";
const COMMENT: &CStr = c"user.xdg.comment";
/// The kernel takes no more.
const MOST: usize = 65_536;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    /// Halves of a star, up to ten. None is not rated.
    pub stars: Option<u8>,
    pub comment: Option<Box<str>>,
}

pub fn of(path: &Path) -> Notes {
    let text = |name| attribute(path, name).ok().map(|t| t.trim_end_matches('\0').trim().to_owned()).filter(|t| !t.is_empty());
    Notes { stars: text(STARS).and_then(|t| t.parse().ok()).filter(|n| (1..=10).contains(n)), comment: text(COMMENT).map(Into::into) }
}

/// Halves of a star; 0 takes them off.
pub fn set_stars(path: &Path, halves: u8) -> Result<()> {
    let text = if halves == 0 { String::new() } else { halves.min(10).to_string() };
    put(path, STARS, &text)
}

pub fn set_comment(path: &Path, text: &str) -> Result<()> {
    let text = text.trim();
    if text.len() > MOST {
        bail!(t!("The comment is too long"));
    }
    put(path, COMMENT, text)
}

fn put(path: &Path, name: &CStr, text: &str) -> Result<()> {
    set_attribute(path, name, text).map_err(|e| match e.raw_os_error() {
        Some(libc::ENOTSUP | libc::EPERM) => anyhow::anyhow!(t!("the drive it is on can’t keep them")),
        Some(libc::ENOSPC | libc::E2BIG | libc::EDQUOT) => anyhow::anyhow!(t!("there is no room for it on this drive")),
        _ => e.into(),
    }).with_context(|| t!("The notes of “{name}” were not changed", name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()))
}

/// One attribute of the file, or of the link itself.
pub(crate) fn attribute(path: &Path, name: &CStr) -> io::Result<String> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: both strings end in NUL and the length is that of the buffer.
    let get = |buf: &mut [u8]| usize::try_from(unsafe { libc::lgetxattr(path.as_ptr(), name.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) }).map_err(|_| io::Error::last_os_error());
    let mut buf = vec![0; 512];
    let len = match get(&mut buf) {
        Err(e) if e.raw_os_error() == Some(libc::ERANGE) => {
            buf.resize(MOST, 0);
            get(&mut buf)?
        }
        len => len?,
    };
    buf.truncate(len);
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// An empty text takes the attribute away.
pub(crate) fn set_attribute(path: &Path, name: &CStr, text: &str) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: strings end in NUL, and the value is passed with its length.
    let done = unsafe { if text.is_empty() { libc::lremovexattr(path.as_ptr(), name.as_ptr()) } else { libc::lsetxattr(path.as_ptr(), name.as_ptr(), text.as_ptr().cast(), text.len(), 0) } };
    let e = io::Error::last_os_error();
    if done == 0 || (text.is_empty() && e.raw_os_error() == Some(libc::ENODATA)) { Ok(()) } else { Err(e) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stars_and_words() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("a");
        std::fs::write(&file, "").unwrap();
        assert_eq!(of(&file), Notes::default());
        if set_attribute(&file, STARS, "8").is_err() {
            return; // Not every disk has attributes.
        }
        let long = "a line\n".repeat(200);
        set_comment(&file, &long).unwrap();
        assert_eq!(of(&file), Notes { stars: Some(8), comment: Some(long.trim().into()) });
        set_stars(&file, 0).unwrap();
        set_comment(&file, " ").unwrap();
        assert_eq!(of(&file), Notes::default());
        // What others wrote there may be anything.
        set_attribute(&file, STARS, "eleven").unwrap();
        assert_eq!(of(&file).stars, None);
        assert!(set_stars(&t.path().join("gone"), 2).is_err());
    }
}

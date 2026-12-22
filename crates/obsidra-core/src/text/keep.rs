//! Copies of text that is not saved yet, for the day the app or the computer stops in the middle.

use super::Stamp;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// No text that can be edited is longer.
const MOST: u64 = 256 << 20;

/// What stands in front of the text, on a line of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// The file it belongs to, byte by byte: names need not be UTF-8.
    path: Vec<u8>,
    /// The file as it was when the text was read.
    pub seen: Option<Stamp>,
    /// Seconds since 1970.
    pub when: i64,
}

impl Note {
    pub fn new(path: &Path, seen: Option<Stamp>, when: i64) -> Self {
        Note { path: path.as_os_str().as_bytes().into(), seen, when }
    }

    pub fn path(&self) -> PathBuf {
        std::ffi::OsStr::from_bytes(&self.path).into()
    }
}

/// Where the copy for a file goes.
fn place(dir: &Path, path: &Path) -> PathBuf {
    dir.join(format!("{}.txt", &blake3::hash(path.as_os_str().as_bytes()).to_hex()[..32]))
}

/// Only the user can read it: the text may be a password.
pub fn write(dir: &Path, note: &Note, text: &str) -> io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let to = place(dir, &note.path());
    let part = to.with_extension(format!("{}.part", std::process::id()));
    let work = || {
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&part)?;
        serde_json::to_writer(&mut file, note)?;
        file.write_all(b"\n")?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&part, &to)
    };
    work().inspect_err(|_| _ = std::fs::remove_file(&part))
}

fn open(file: &Path) -> Option<(Note, BufReader<io::Take<std::fs::File>>)> {
    let mut read = BufReader::new(std::fs::File::open(file).ok()?.take(MOST));
    let mut line = vec![];
    (&mut read).take(64 << 10).read_until(b'\n', &mut line).ok()?;
    Some((serde_json::from_slice(&line).ok()?, read))
}

pub fn read(dir: &Path, path: &Path) -> Option<(Note, String)> {
    let (note, mut rest) = open(&place(dir, path))?;
    let mut text = String::new();
    rest.read_to_string(&mut text).ok()?;
    Some((note, text))
}

pub fn drop(dir: &Path, path: &Path) {
    let _ = std::fs::remove_file(place(dir, path));
}

/// Every copy in the folder.
pub fn all(dir: &Path) -> Vec<Note> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut notes: Vec<Note> = files.filter(|p| p.extension().is_some_and(|e| e == "txt")).filter_map(|p| Some(open(&p)?.0)).collect();
    notes.sort_by_key(|n| -n.when);
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("unsaved");
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/x/\xff.txt"));
        let note = Note::new(odd, None, 5);
        write(&kept, &note, "a\nb\r\n\u{e9}").unwrap();
        assert_eq!(read(&kept, odd), Some((note.clone(), "a\nb\r\n\u{e9}".into())));
        assert_eq!(all(&kept), [note]);
        let file = place(&kept, odd);
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&file, b"not a note").unwrap();
        assert_eq!(read(&kept, odd), None);
        drop(&kept, odd);
        assert!(all(&kept).is_empty() && std::fs::read_dir(&kept).unwrap().next().is_none());
    }
}

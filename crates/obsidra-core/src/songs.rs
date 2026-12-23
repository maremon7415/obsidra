//! What a music file says about itself: reading it and writing it anew.

use crate::t;
use crate::ops::{self, Control, Step, sys};
use crate::text::{Stamp, may_write};
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{FileType, TaggedFile};
use lofty::picture::{Picture, PictureType};
use lofty::prelude::*;
use lofty::tag::{Tag, items::Timestamp};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// More than any cover needs, and what a file is allowed to make us hold.
pub const COVER: u64 = 10 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Track,
    Year,
}

pub const FIELDS: [Field; 7] = [Field::Title, Field::Artist, Field::Album, Field::AlbumArtist, Field::Genre, Field::Track, Field::Year];

/// What becomes different. Everything that is not named here stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// An empty text takes the field away.
    pub fields: Vec<(Field, String)>,
    pub cover: Option<Cover>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cover {
    Remove,
    /// A JPEG or PNG file.
    Put(Vec<u8>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Song {
    /// In the order of `FIELDS`; empty when it does not say.
    pub fields: [String; 7],
    pub cover: Option<Vec<u8>>,
}

pub fn can_edit(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| ["mp3", "flac", "ogg", "oga", "opus", "m4a", "m4b"].contains(&ext.to_lowercase().as_str()))
}

/// None: it is good. Otherwise what is wrong with it.
pub fn problem(field: Field, text: &str) -> Option<&'static str> {
    let number = |most: u32| text.is_empty() || text.parse::<u32>().is_ok_and(|n| (1..=most).contains(&n));
    match field {
        Field::Track if !number(9999) => Some(t!("The track is a number")),
        Field::Year if !number(9999) => Some(t!("The year is a number, like 1998")),
        _ => None,
    }
}

/// As it is written and read back: "03" is 3.
fn clean(field: Field, text: &str) -> String {
    match (field, text.trim().parse::<u32>()) {
        (Field::Track | Field::Year, Ok(n)) => n.to_string(),
        _ => text.trim().into(),
    }
}

fn get(tag: &Tag, field: Field) -> String {
    let text = |t: Option<std::borrow::Cow<str>>| t.map(|t| t.trim().to_owned()).unwrap_or_default();
    match field {
        Field::Title => text(tag.title()),
        Field::Artist => text(tag.artist()),
        Field::Album => text(tag.album()),
        Field::AlbumArtist => tag.get_string(ItemKey::AlbumArtist).unwrap_or_default().trim().into(),
        Field::Genre => text(tag.genre()),
        Field::Track => tag.track().map(|n| n.to_string()).unwrap_or_default(),
        Field::Year => tag.date().map(|d| d.year.to_string()).unwrap_or_default(),
    }
}

fn put(tag: &mut Tag, field: Field, text: &str) {
    match (field, text) {
        (Field::Title, "") => tag.remove_title(),
        (Field::Title, t) => tag.set_title(t.into()),
        (Field::Artist, "") => tag.remove_artist(),
        (Field::Artist, t) => tag.set_artist(t.into()),
        (Field::Album, "") => tag.remove_album(),
        (Field::Album, t) => tag.set_album(t.into()),
        (Field::AlbumArtist, "") => tag.remove_key(ItemKey::AlbumArtist),
        (Field::AlbumArtist, t) => _ = tag.insert_text(ItemKey::AlbumArtist, t.into()),
        (Field::Genre, "") => tag.remove_genre(),
        (Field::Genre, t) => tag.set_genre(t.into()),
        (Field::Track, t) => match t.parse() {
            Ok(n) => tag.set_track(n),
            Err(_) => tag.remove_track(),
        },
        (Field::Year, t) => match t.parse() {
            Ok(year) => tag.set_date(Timestamp { year, ..Timestamp::default() }),
            Err(_) => tag.remove_date(),
        },
    }
}

/// The error of the drive when there is one below, and otherwise words for the person.
fn plain(e: &(dyn std::error::Error + 'static), otherwise: &str) -> io::Error {
    let mut at = Some(e);
    while let Some(e) = at {
        if let Some(code) = e.downcast_ref::<io::Error>().and_then(io::Error::raw_os_error) {
            return io::Error::from_raw_os_error(code);
        }
        at = e.source();
    }
    io::Error::other(otherwise.to_owned())
}

fn open(path: &Path, covers: bool) -> io::Result<TaggedFile> {
    let no = |e: &(dyn std::error::Error + 'static)| plain(e, t!("This music file can not be read. It may be damaged."));
    // A pipe would never begin.
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::other(t!("This is not a music file.")));
    }
    let probe = lofty::probe::Probe::open(path).map_err(|e| no(&e))?.options(ParseOptions::new().read_cover_art(covers));
    let probe = probe.guess_file_type()?;
    if !matches!(probe.file_type(), Some(FileType::Mpeg | FileType::Flac | FileType::Vorbis | FileType::Opus | FileType::Mp4)) {
        return Err(io::Error::other(t!("The details of this kind of music file can not be changed.")));
    }
    probe.read().map_err(|e| no(&e))
}

pub fn read(path: &Path) -> io::Result<Song> {
    let file = open(path, true)?;
    let Some(tag) = file.primary_tag().or(file.first_tag()) else { return Ok(Song::default()) };
    let front = tag.pictures().iter().find(|p| p.pic_type() == PictureType::CoverFront).or(tag.pictures().first());
    Ok(Song { fields: FIELDS.map(|f| get(tag, f)), cover: front.map(|p| p.data().to_vec()) })
}

/// Writes a new file beside the old one, reads it back, and only then lets it take the place.
/// The old one goes to the trash; the steps bring it back.
pub fn write(path: &Path, change: &Change, ctl: &Control) -> io::Result<Vec<Step>> {
    let path = &path.canonicalize()?;
    if change.fields.iter().any(|(f, t)| problem(*f, t.trim()).is_some()) {
        return Err(io::Error::other(t!("The track and the year have to be numbers.")));
    }
    let before = std::fs::metadata(path)?;
    if !may_write(path) {
        return Err(io::Error::last_os_error());
    }
    let part = ops::temp_in(path.parent().ok_or(io::ErrorKind::NotFound)?);
    let work = || {
        let old = File::open(path)?;
        let new = OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&part)?;
        ops::contents(&old, &new, ctl)?;
        let seconds = fill(&part, change)?;
        let mine = new.metadata()?;
        if (mine.uid(), mine.gid()) != (before.uid(), before.gid()) {
            std::os::unix::fs::fchown(&new, Some(before.uid()), Some(before.gid()))?;
        }
        sys::copy_xattrs(&old, &new);
        new.set_permissions(PermissionsExt::from_mode(before.mode() & 0o7777))?;
        new.sync_all()?;
        let made = open(&part, false)?;
        let tag = made.primary_tag().or(made.first_tag());
        let told = |f| tag.map(|t| get(t, f)).unwrap_or_default();
        let whole = made.properties().duration().as_secs_f64();
        if (whole - seconds).abs() > 1.0 + seconds / 100.0 || change.fields.iter().any(|(f, t)| told(*f) != clean(*f, t)) {
            return Err(io::Error::other(t!("The new file did not come out right, so the old one was kept.")));
        }
        let now = std::fs::metadata(path)?;
        if now.ino() != before.ino() || Stamp::from(&now) != Stamp::from(&before) {
            return Err(io::Error::other(t!("Another program changed this file in the meantime, so it was left alone.")));
        }
        ops::replace(&part, path, ctl)
    };
    work().inspect_err(|_| _ = std::fs::remove_file(&part))
}

/// Changes the copy and answers how long the music plays.
fn fill(part: &Path, change: &Change) -> io::Result<f64> {
    let mut file = open(part, true)?;
    let seconds = file.properties().duration().as_secs_f64();
    let kind = file.primary_tag_type();
    if file.primary_tag().is_none() {
        // What an older kind of tag says must not be lost behind an empty new one.
        let mut tag = Tag::new(kind);
        if let Some(old) = file.first_tag() {
            FIELDS.iter().for_each(|&f| put(&mut tag, f, &get(old, f)));
            old.pictures().iter().for_each(|p| tag.push_picture(p.clone()));
        }
        file.insert_tag(tag);
    }
    let cover = match &change.cover {
        Some(Cover::Put(bytes)) => {
            let mut picture = Picture::from_reader(&mut &bytes[..]).map_err(|_| io::Error::other(t!("This picture can not be a cover. Take a JPEG or PNG file.")))?;
            picture.set_pic_type(PictureType::CoverFront);
            Some(picture)
        }
        _ => None,
    };
    let kinds: Vec<_> = file.tags().iter().map(Tag::tag_type).collect();
    for tag_type in kinds {
        let Some(tag) = file.tag_mut(tag_type) else { continue };
        change.fields.iter().for_each(|(f, t)| put(tag, *f, &clean(*f, t)));
        if tag_type != kind || change.cover.is_none() {
            continue;
        }
        while tag.picture_count() > 0 {
            tag.remove_picture(0);
        }
        if let Some(cover) = &cover {
            tag.push_picture(cover.clone());
        }
    }
    file.save_to_path(part, WriteOptions::default()).map_err(|e| plain(&e, t!("The details could not be written into this file.")))?;
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Silent MPEG frames, 128 kbit/s at 44.1 kHz: a second and a half.
    fn mp3(dir: &Path) -> PathBuf {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        let path = dir.join("a.mp3");
        std::fs::write(&path, frame.repeat(60)).unwrap();
        path
    }

    fn change(all: &[(Field, &str)]) -> Change {
        Change { fields: all.iter().map(|(f, t)| (*f, t.to_string())).collect(), cover: None }
    }

    #[test]
    fn details_of_a_song() {
        let t = tempfile::tempdir().unwrap();
        let path = mp3(t.path());
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o640)).unwrap();
        let link = t.path().join("link.mp3");
        std::os::unix::fs::symlink("a.mp3", &link).unwrap();
        let sound = std::fs::read(&path).unwrap();
        assert_eq!(read(&path).unwrap(), Song::default());
        let ctl = Control::default();
        let all = change(&[(Field::Title, " Rain "), (Field::Artist, "\u{c6}on"), (Field::AlbumArtist, "Many"), (Field::Track, "03"), (Field::Year, "1998"), (Field::Genre, "Jazz")]);
        write(&link, &all, &ctl).unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        assert_eq!(read(&path).unwrap().fields, ["Rain", "\u{c6}on", "", "Many", "Jazz", "3", "1998"]);
        assert!(std::fs::read(&path).unwrap().ends_with(&sound), "the music itself is the same");
        // What is not named stays, an empty text takes away.
        write(&path, &change(&[(Field::Artist, ""), (Field::Album, "Sea")]), &ctl).unwrap();
        assert_eq!(read(&path).unwrap().fields, ["Rain", "", "Sea", "Many", "Jazz", "3", "1998"]);
        let png = [&b"\x89PNG\r\n\x1a\n"[..], &[0; 20]].concat();
        write(&path, &Change { cover: Some(Cover::Put(png.clone())), ..Change::default() }, &ctl).unwrap();
        assert_eq!(read(&path).unwrap().cover, Some(png));
        write(&path, &Change { cover: Some(Cover::Remove), ..Change::default() }, &ctl).unwrap();
        assert_eq!(read(&path).unwrap().cover, None);
        assert_eq!(read(&path).unwrap().fields[0], "Rain");
    }

    #[test]
    fn what_can_not_be_written_stays_whole() {
        let t = tempfile::tempdir().unwrap();
        let path = mp3(t.path());
        let before = std::fs::read(&path).unwrap();
        let ctl = Control::default();
        assert!(write(&path, &change(&[(Field::Track, "three")]), &ctl).is_err());
        assert!(write(&path, &Change { cover: Some(Cover::Put(b"no picture".to_vec())), ..Change::default() }, &ctl).is_err());
        ctl.cancel();
        assert!(write(&path, &change(&[(Field::Title, "x")]), &ctl).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let text = t.path().join("b.mp3");
        std::fs::write(&text, "not music at all").unwrap();
        assert!(write(&text, &change(&[(Field::Title, "x")]), &Control::default()).is_err());
        assert_eq!(std::fs::read(&text).unwrap(), b"not music at all");
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 2, "nothing is left beside them");
        assert!(can_edit("a.MP3") && !can_edit("a.wav") && !can_edit("mp3"));
    }
}

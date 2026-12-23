//! Small changes to a picture file itself that cost no quality: turning it, and taking out what it tells about its owner.

use crate::t;
use crate::Cancel;
use crate::archive::{self, Scratch, create_part};
use crate::convert::Tools;
use crate::ops::Step;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::{Command, Stdio};

fn ending(name: &str) -> String {
    Path::new(name).extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// By name only. The other kinds would be compressed again, and lose a little each time.
pub fn can_turn(name: &str) -> bool {
    matches!(ending(name).as_str(), "jpg" | "jpeg" | "jpe" | "png" | "bmp" | "tif" | "tiff")
}

pub fn can_strip(name: &str) -> bool {
    matches!(ending(name).as_str(), "jpg" | "jpeg" | "jpe" | "png" | "webp")
}

/// Turns the picture a quarter and returns the steps that undo it.
pub fn turn(file: &Path, clockwise: bool, cancel: &Cancel) -> Result<Vec<Step>> {
    let real = file.canonicalize()?;
    let bytes = std::fs::read(&real)?;
    let tools = Tools::get();
    let angle = if clockwise { "90" } else { "270" };
    if !bytes.starts_with(b"\xff\xd8") {
        let magick = tools.magick.as_ref().context(t!("Install ImageMagick to turn this kind of picture"))?;
        return with_program(&real, |from, to| {
            let mut command = Command::new(magick);
            command.arg(from).args(["-rotate", angle, "+repage"]).arg(to);
            command
        }, cancel);
    }
    // Most cameras note which way is up. Changing the note touches nothing else.
    let now = orientation(&bytes);
    if let Some((at, big, value)) = now && value != 1 {
        return swap(&real, &noted(bytes, at, big, turned(value, clockwise)));
    }
    if let Some(jpegtran) = &tools.jpegtran {
        let done = with_program(&real, |from, to| {
            let mut command = Command::new(jpegtran);
            command.args(["-rotate", angle, "-copy", "all", "-perfect", "-outfile"]).arg(to).arg(from);
            command
        }, cancel);
        // Sizes that are no multiple of the blocks inside can't be turned without cutting the edge.
        if done.is_ok() {
            return done;
        }
    }
    let value = turned(1, clockwise);
    match now {
        Some((at, big, _)) => swap(&real, &noted(bytes, at, big, value)),
        None => swap(&real, &[&bytes[..2], &jpeg_note(value), &bytes[2..]].concat()),
    }
}

fn with_program(real: &Path, command: impl Fn(&Path, &Path) -> Command, cancel: &Cancel) -> Result<Vec<Step>> {
    let scratch = Scratch::new(real.parent().context(t!("Pick a file"))?)?;
    let kind = ending(&real.to_string_lossy());
    let (from, to) = (scratch.0.join(format!("in.{kind}")), scratch.0.join(format!("out.{kind}")));
    std::os::unix::fs::symlink(real, &from)?;
    let before = std::fs::metadata(real)?;
    let done = command(&from, &to).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if cancel.is_cancelled() {
        bail!(t!("Cancelled"));
    }
    if !done.success() || std::fs::metadata(&to).map_or(0, |m| m.len()) == 0 {
        bail!(t!("The picture could not be turned"));
    }
    archive::put_in_place(&to, real, &before)
}

/// Writes the new contents beside the file and lets them take its place.
fn swap(real: &Path, bytes: &[u8]) -> Result<Vec<Step>> {
    let before = std::fs::metadata(real)?;
    let (_scratch, part) = create_part(real, bytes)?;
    archive::put_in_place(&part, real, &before)
}

/// Takes out camera, place, dates, names and comments. The colour profile and which way is up stay.
/// None when there was nothing to take out.
pub fn strip(file: &Path) -> Result<Option<Vec<Step>>> {
    let real = file.canonicalize()?;
    let bytes = std::fs::read(&real)?;
    let clean = stripped(&bytes).context(t!("This picture is damaged or not what its name says, so it was left alone"))?;
    if clean == bytes { Ok(None) } else { swap(&real, &clean).map(Some) }
}

fn stripped(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(b"\xff\xd8") {
        strip_jpeg(bytes)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        strip_png(bytes)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12)? == b"WEBP" {
        strip_webp(bytes)
    } else {
        None
    }
}

/// EXIF counts the eight ways a picture can lie from 1 to 8.
fn turned(value: u16, clockwise: bool) -> u16 {
    const RIGHT: [u16; 8] = [6, 7, 8, 5, 2, 3, 4, 1];
    let once = |v: u16| RIGHT[usize::from(v) - 1];
    if clockwise { once(value) } else { once(once(once(value))) }
}

/// Where the orientation is in this TIFF block, whether it is big-endian, and its value.
fn tiff_orientation(tiff: &[u8]) -> Option<(usize, bool, u16)> {
    let big = match tiff.get(..4)? {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let short = |at: usize| tiff.get(at..at + 2).map(|b| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) });
    let long = |at: usize| tiff.get(at..at + 4).map(|b| if big { u32::from_be_bytes(b.try_into().unwrap()) } else { u32::from_le_bytes(b.try_into().unwrap()) });
    let first = long(4)? as usize;
    for i in 0..usize::from(short(first)?) {
        let entry = first + 2 + i * 12;
        if short(entry)? == 0x112 && short(entry + 2)? == 3 {
            let value = short(entry + 8)?;
            return (1..=8).contains(&value).then_some((entry + 8, big, value));
        }
    }
    None
}

/// Marker, start and end, the marker included.
pub(crate) type Segment = (u8, usize, usize);

/// The segments of a JPEG up to the picture data, and where that starts.
pub(crate) fn segments(bytes: &[u8]) -> Option<(Vec<Segment>, usize)> {
    let (mut at, mut out) = (2, vec![]);
    loop {
        // Any number of FF may stand in front of a marker.
        while bytes.get(at)? == &0xff && bytes.get(at + 1)? == &0xff {
            at += 1;
        }
        if bytes.get(at)? != &0xff {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        if marker == 0xda {
            return Some((out, at));
        }
        let length = usize::from(u16::from_be_bytes([*bytes.get(at + 2)?, *bytes.get(at + 3)?]));
        let end = at + 2 + length;
        if length < 2 || end > bytes.len() {
            return None;
        }
        out.push((marker, at, end));
        at = end;
    }
}

fn orientation(bytes: &[u8]) -> Option<(usize, bool, u16)> {
    let (segments, _) = segments(bytes)?;
    let (_, start, end) = segments.into_iter().find(|&(m, s, e)| m == 0xe1 && bytes[s + 4..e].starts_with(b"Exif\0\0"))?;
    tiff_orientation(&bytes[start + 10..end]).map(|(at, big, value)| (start + 10 + at, big, value))
}

/// Which way up a JPEG lies, as cameras count it.
pub(crate) fn lies(bytes: &[u8]) -> u16 {
    orientation(bytes).map_or(1, |(_, _, value)| value)
}

/// Whether a GIF, WebP or AVIF has more than one frame, from its first bytes or, for a GIF, its list of parts.
pub fn moves(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let look = || -> Option<bool> {
        let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
        let mut head = [0; 21];
        file.read_exact(&mut head).ok()?;
        if head.starts_with(b"RIFF") {
            return Some(&head[12..16] == b"VP8X" && head[20] & 2 != 0);
        }
        if &head[4..8] == b"ftyp" {
            return Some(&head[8..12] == b"avis");
        }
        if !head.starts_with(b"GIF8") {
            return None;
        }
        let colours = |flags: u8| if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
        file.seek(SeekFrom::Start(13 + colours(head[10]))).ok()?;
        let mut frames = 0;
        loop {
            let mut one = [0];
            file.read_exact(&mut one).ok()?;
            match one[0] {
                0x21 => file.seek_relative(1).ok()?,
                0x2c => {
                    frames += 1;
                    if frames > 1 {
                        return Some(true);
                    }
                    let mut about = [0; 9];
                    file.read_exact(&mut about).ok()?;
                    file.seek_relative(colours(about[8]) as i64 + 1).ok()?;
                }
                _ => return Some(false),
            }
            loop {
                file.read_exact(&mut one).ok()?;
                if one[0] == 0 {
                    break;
                }
                file.seek_relative(one[0].into()).ok()?;
            }
        }
    };
    look().unwrap_or(false)
}

/// Whether a JPEG has such a note at all.
pub(crate) fn says_how_it_lies(bytes: &[u8]) -> bool {
    orientation(bytes).is_some()
}

fn noted(mut bytes: Vec<u8>, at: usize, big: bool, value: u16) -> Vec<u8> {
    bytes[at..at + 2].copy_from_slice(&if big { value.to_be_bytes() } else { value.to_le_bytes() });
    bytes
}

/// A TIFF block that says nothing but which way is up.
fn tiff_note(value: u16) -> Vec<u8> {
    let mut out = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    out.extend(value.to_be_bytes());
    out.extend([0; 6]);
    out
}

fn jpeg_note(value: u16) -> Vec<u8> {
    let tiff = tiff_note(value);
    let mut out = vec![0xff, 0xe1];
    out.extend((tiff.len() as u16 + 8).to_be_bytes());
    out.extend(b"Exif\0\0");
    out.extend(tiff);
    out
}

fn strip_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let (head, data) = segments(bytes)?;
    let mut out = bytes[..2].to_vec();
    let keep = |marker: u8, body: &[u8]| match marker {
        // What the program that reads it needs: JFIF, the colour profile, Adobe's colour kind.
        0xe0 | 0xee => true,
        0xe2 => body.starts_with(b"ICC_PROFILE\0"),
        0xe1..=0xef | 0xfe => false,
        _ => true,
    };
    let note = orientation(bytes).filter(|o| o.2 != 1).map(|o| jpeg_note(o.2));
    let mut noted = false;
    for (marker, start, end) in head {
        // JFIF wants to be first.
        if marker != 0xe0 && !noted {
            out.extend(note.iter().flatten());
            noted = true;
        }
        if keep(marker, &bytes[start + 4..end]) {
            out.extend(&bytes[start..end]);
        }
    }
    // Phones hang films and more pictures behind the end, with places and dates of their own.
    let mut at = data;
    loop {
        let from = at + memchr::memchr(0xff, &bytes[at..])?;
        match *bytes.get(from + 1)? {
            0xd9 => {
                out.extend(&bytes[data..from + 2]);
                return Some(out);
            }
            0xff => at = from + 1,
            _ => at = from + 2,
        }
    }
}

fn strip_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = bytes[..8].to_vec();
    let mut at = 8;
    loop {
        let length = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        let end = at.checked_add(length)?.checked_add(12)?;
        let chunk = bytes.get(at..end)?;
        match &chunk[4..8] {
            b"tEXt" | b"zTXt" | b"iTXt" | b"tIME" => {}
            b"eXIf" => {
                if let Some((_, _, value)) = tiff_orientation(&chunk[8..8 + length]).filter(|o| o.2 != 1) {
                    let body = [b"eXIf".to_vec(), tiff_note(value)].concat();
                    let mut crc = flate2::Crc::new();
                    crc.update(&body);
                    out.extend((body.len() as u32 - 4).to_be_bytes());
                    out.extend(&body);
                    out.extend(crc.sum().to_be_bytes());
                }
            }
            b"IEND" => {
                out.extend(chunk);
                return Some(out);
            }
            _ => out.extend(chunk),
        }
        at = end;
    }
}

fn strip_webp(bytes: &[u8]) -> Option<Vec<u8>> {
    let end = 8 + u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let bytes = bytes.get(..end)?;
    let mut out = bytes[..12].to_vec();
    let mut at = 12;
    while at < end {
        let length = u32::from_le_bytes(bytes.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let next = at + 8 + length.checked_next_multiple_of(2)?;
        // The last one may lack its padding.
        let chunk = bytes.get(at..next.min(end))?;
        match &chunk[..4] {
            b"EXIF" | b"XMP " => {}
            b"VP8X" => {
                let from = out.len();
                out.extend(chunk);
                // The marks that say EXIF and XMP follow.
                *out.get_mut(from + 8)? &= !0b1100;
            }
            _ => out.extend(chunk),
        }
        at = next;
    }
    let size = out.len() as u32 - 8;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn make(dir: &Path, name: &str, size: &str) -> Option<PathBuf> {
        let magick = Tools::get().magick.as_ref()?;
        let to = dir.join(name);
        Command::new(magick).args(["-size", size, "gradient:red-blue", "-set", "comment", "secret"]).arg(&to).status().ok()?.success().then_some(to)
    }

    fn look(file: &Path) -> String {
        let out = Command::new(Tools::get().magick.as_ref().unwrap()).args(["identify", "-format", "%wx%h %[orientation] "]).arg(file).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn four_turns_are_none() {
        for value in 1..=8 {
            let mut v = value;
            (0..4).for_each(|_| v = turned(v, true));
            assert_eq!(v, value);
            assert_eq!(turned(turned(value, true), false), value);
        }
        assert_eq!((turned(1, true), turned(1, false), turned(6, true)), (6, 8, 3));
    }

    #[test]
    fn turns_without_loss() {
        let t = crate::ops::tests::dir();
        // 32 by 16 fits the blocks of a JPEG, 33 by 17 does not.
        let (Some(even), Some(odd), Some(png)) = (make(t.path(), "even.jpg", "32x16"), make(t.path(), "odd.jpg", "33x17"), make(t.path(), "a.png", "33x17")) else { return };
        let before = std::fs::read(&odd).unwrap();
        turn(&even, true, &Cancel::default()).unwrap();
        if Tools::get().jpegtran.is_some() {
            assert!(look(&even).starts_with("16x32"), "{}", look(&even));
        }
        let steps = turn(&odd, true, &Cancel::default()).unwrap();
        assert_eq!(look(&odd), "33x17 RightTop");
        crate::ops::undo(&crate::ops::Undo { label: String::new(), steps }, &crate::ops::Control::default());
        assert_eq!(std::fs::read(&odd).unwrap(), before);
        for want in ["LeftBottom", "BottomRight"] {
            turn(&odd, false, &Cancel::default()).unwrap();
            assert_eq!(look(&odd), format!("33x17 {want}"));
        }
        turn(&png, false, &Cancel::default()).unwrap();
        assert!(look(&png).starts_with("17x33"));
    }

    #[test]
    fn strips_and_still_opens() {
        let t = crate::ops::tests::dir();
        for name in ["a.jpg", "a.png", "a.webp"] {
            let Some(file) = make(t.path(), name, "33x17") else { return };
            let mut bytes = std::fs::read(&file).unwrap();
            if name.ends_with("jpg") {
                // Lying on its side, with a film behind the end.
                bytes = [&bytes[..2], &jpeg_note(6), &bytes[2..], b"ftyp secret film"].concat();
            } else if name.ends_with("webp") {
                bytes.extend(b"EXIF\x06\0\0\0secret");
                let size = bytes.len() as u32 - 8;
                bytes[4..8].copy_from_slice(&size.to_le_bytes());
            }
            std::fs::write(&file, &bytes).unwrap();
            assert!(bytes.windows(6).any(|w| w == b"secret"), "{name}");
            assert!(strip(&file).unwrap().is_some());
            let after = std::fs::read(&file).unwrap();
            assert!(!after.windows(6).any(|w| w == b"secret"), "{name}");
            assert!(look(&file).starts_with(if name.ends_with("jpg") { "33x17 RightTop" } else { "33x17" }), "{name} {}", look(&file));
            assert!(strip(&file).unwrap().is_none(), "nothing is left to take out of {name}");
            // Cut short anywhere, it is refused or fine, never a crash.
            for cut in 0..after.len() {
                stripped(&after[..cut]);
                orientation(&after[..cut]);
            }
        }
    }
}

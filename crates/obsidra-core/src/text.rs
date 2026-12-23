//! Text files as an editor needs them: what they are written in, how to read them without losing a byte,
//! and how to save them so that neither the old nor the new text can get lost.

pub mod json;
pub mod keep;
pub mod log;
pub mod secret;
pub mod tree;

use crate::{lang::tr, mark, t};
use crate::ops::{self, sys};
use encoding_rs as rs;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// How the letters of a file are written as bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coding {
    pub letters: &'static rs::Encoding,
    /// Starts with the mark that says which one it is.
    pub mark: bool,
}

impl Default for Coding {
    fn default() -> Self {
        Coding { letters: rs::UTF_8, mark: false }
    }
}

/// What can be chosen, by the names people know.
pub const CODINGS: [(&str, &rs::Encoding); 22] = [
    ("UTF-8", rs::UTF_8),
    ("UTF-16 LE", rs::UTF_16LE),
    ("UTF-16 BE", rs::UTF_16BE),
    (mark!("Western (Windows-1252, Latin-1)"), rs::WINDOWS_1252),
    (mark!("Western (ISO-8859-15)"), rs::ISO_8859_15),
    (mark!("Central European (Windows-1250)"), rs::WINDOWS_1250),
    (mark!("Central European (ISO-8859-2)"), rs::ISO_8859_2),
    (mark!("Baltic (Windows-1257)"), rs::WINDOWS_1257),
    (mark!("Cyrillic (Windows-1251)"), rs::WINDOWS_1251),
    (mark!("Cyrillic (KOI8-R)"), rs::KOI8_R),
    (mark!("Cyrillic (KOI8-U)"), rs::KOI8_U),
    (mark!("Greek (Windows-1253)"), rs::WINDOWS_1253),
    (mark!("Turkish (Windows-1254)"), rs::WINDOWS_1254),
    (mark!("Hebrew (Windows-1255)"), rs::WINDOWS_1255),
    (mark!("Arabic (Windows-1256)"), rs::WINDOWS_1256),
    (mark!("Vietnamese (Windows-1258)"), rs::WINDOWS_1258),
    (mark!("Thai (Windows-874)"), rs::WINDOWS_874),
    (mark!("Japanese (Shift JIS)"), rs::SHIFT_JIS),
    (mark!("Japanese (EUC-JP)"), rs::EUC_JP),
    (mark!("Chinese (GB18030)"), rs::GB18030),
    (mark!("Chinese (Big5)"), rs::BIG5),
    (mark!("Korean (EUC-KR)"), rs::EUC_KR),
];

impl Coding {
    pub fn name(self) -> &'static str {
        CODINGS.iter().find(|c| c.1 == self.letters).map_or(self.letters.name(), |c| tr(c.0))
    }

    /// The bytes of one unit: a line ends where one whole unit says so.
    pub fn unit(self) -> usize {
        if self.is_wide() { 2 } else { 1 }
    }

    fn is_wide(self) -> bool {
        self.letters == rs::UTF_16LE || self.letters == rs::UTF_16BE
    }

    fn mark_bytes(self) -> &'static [u8] {
        match self.letters {
            e if e == rs::UTF_8 => b"\xef\xbb\xbf",
            e if e == rs::UTF_16LE => b"\xff\xfe",
            e if e == rs::UTF_16BE => b"\xfe\xff",
            _ => b"",
        }
    }
}

/// Judges by the first bytes of a file. None when it is not text. `whole` says that this is all of it.
pub fn detect(head: &[u8], whole: bool) -> Option<Coding> {
    if let Some((letters, _)) = rs::Encoding::for_bom(head) {
        return Some(Coding { letters, mark: true });
    }
    if head.contains(&0) {
        // Letters of most alphabets have a zero in one half of every pair, always the same half.
        let zeros = |from: usize| head.iter().skip(from).step_by(2).filter(|b| **b == 0).count() * 2;
        let (high, low, all) = (zeros(0), zeros(1), head.len());
        let letters = match () {
            _ if low * 10 > all * 6 && high * 20 < all => rs::UTF_16LE,
            _ if high * 10 > all * 6 && low * 20 < all => rs::UTF_16BE,
            _ => return None,
        };
        return Some(Coding { letters, mark: false });
    }
    match std::str::from_utf8(head) {
        Ok(_) => return Some(Coding::default()),
        // A letter that was cut in half by the end of `head` is no mistake.
        Err(e) if !whole && e.error_len().is_none() => return Some(Coding::default()),
        Err(_) => {}
    }
    // Mostly good letters of UTF-8: a few bytes are damaged, or a log mixes its sources.
    let (good, bad) = head.utf8_chunks().fold((0, 0), |(good, bad), c| (good + c.valid().chars().filter(|c| !c.is_ascii()).count(), bad + usize::from(!c.invalid().is_empty())));
    if good > bad * 4 {
        return Some(Coding::default());
    }
    let odd = head.iter().filter(|b| **b < 0x20 && !matches!(**b, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b | 0x08)).count();
    // Data that happens to hold no zero.
    (odd * 50 <= head.len()).then_some(Coding { letters: rs::WINDOWS_1252, mark: false })
}

/// The text, and whether every byte of it fits the coding. Text that does not must not be saved over the file.
pub fn decode(bytes: &[u8], coding: Coding) -> (String, bool) {
    let bytes = if coding.mark { bytes.strip_prefix(coding.mark_bytes()).unwrap_or(bytes) } else { bytes };
    let (text, wrong) = coding.letters.decode_without_bom_handling(bytes);
    (text.into_owned(), !wrong)
}

/// The bytes for a file, or the first letter that this coding has no bytes for.
pub fn encode(text: &str, coding: Coding) -> Result<Vec<u8>, char> {
    let mut out = if coding.mark { coding.mark_bytes().to_vec() } else { vec![] };
    if coding.is_wide() {
        let bytes: fn(u16) -> [u8; 2] = if coding.letters == rs::UTF_16LE { u16::to_le_bytes } else { u16::to_be_bytes };
        out.reserve(text.len() * 2);
        text.encode_utf16().for_each(|u| out.extend(bytes(u)));
        return Ok(out);
    }
    if coding.letters == rs::UTF_8 {
        out.extend_from_slice(text.as_bytes());
        return Ok(out);
    }
    let mut encoder = coding.letters.new_encoder();
    let mut rest = text;
    loop {
        out.reserve(encoder.max_buffer_length_from_utf8_without_replacement(rest.len()).unwrap_or(rest.len()).max(16));
        let (result, read) = encoder.encode_from_utf8_to_vec_without_replacement(rest, &mut out, true);
        rest = &rest[read..];
        match result {
            rs::EncoderResult::InputEmpty => return Ok(out),
            rs::EncoderResult::OutputFull => {}
            rs::EncoderResult::Unmappable(c) => return Err(c),
        }
    }
}

/// Every "\n" among some bytes.
pub fn line_feeds(bytes: &[u8]) -> impl Iterator<Item = usize> {
    memchr::memchr_iter(b'\n', bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Ends {
    /// Linux, macOS
    #[default]
    Lf,
    /// Windows
    Crlf,
    /// Very old Macs
    Cr,
    /// Several kinds. The text keeps them as they are.
    Mixed,
}

impl Ends {
    pub fn of(text: &str) -> Self {
        let (mut lf, mut crlf, mut cr) = (false, false, false);
        let bytes = text.as_bytes();
        for at in memchr::memchr2_iter(b'\n', b'\r', bytes) {
            match bytes[at] {
                b'\r' if bytes.get(at + 1) == Some(&b'\n') => crlf = true,
                b'\r' => cr = true,
                _ if at > 0 && bytes[at - 1] == b'\r' => {}
                _ => lf = true,
            }
        }
        match (lf, crlf, cr) {
            (_, false, false) => Ends::Lf,
            (false, true, false) => Ends::Crlf,
            (false, false, true) => Ends::Cr,
            _ => Ends::Mixed,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Ends::Lf => "LF",
            Ends::Crlf => "CRLF",
            Ends::Cr => "CR",
            Ends::Mixed => t!("Mixed line endings"),
        }
    }

    /// With "\n" at the end of every line, for the editor. Mixed ones stay.
    pub fn plain(self, text: String) -> String {
        match self {
            Ends::Crlf => text.replace("\r\n", "\n"),
            Ends::Cr => text.replace('\r', "\n"),
            _ => text,
        }
    }

    /// The way back.
    pub fn written(self, text: String) -> String {
        match self {
            Ends::Crlf => text.replace('\n', "\r\n"),
            Ends::Cr => text.replace('\n', "\r"),
            _ => text,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    Tab,
    Spaces(usize),
}

impl Indent {
    /// What most lines that go deeper than the one before use.
    pub fn of(text: &str) -> Option<Self> {
        let (mut tabs, mut steps, mut before) = (0usize, [0usize; 9], 0usize);
        for line in text.lines().take(5000).filter(|l| !l.trim().is_empty()) {
            if line.starts_with('\t') {
                tabs += 1;
                continue;
            }
            let now = line.len() - line.trim_start_matches(' ').len();
            // " * " inside a comment is no step.
            if let Some(count) = now.checked_sub(before).and_then(|s| steps.get_mut(s)).filter(|_| now >= 2) {
                *count += 1;
            }
            before = now;
        }
        steps[..2].fill(0);
        let (width, count) = steps.iter().enumerate().max_by_key(|(width, count)| (**count, usize::MAX - width)).map(|(w, c)| (w, *c))?;
        match (tabs, count) {
            (0, 0) => None,
            (t, c) if t > c => Some(Indent::Tab),
            _ => Some(Indent::Spaces(width)),
        }
    }

    pub fn text(self) -> String {
        match self {
            Indent::Tab => "\t".into(),
            Indent::Spaces(n) => " ".repeat(n),
        }
    }
}

/// Tells whether a file is still the one that was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    seconds: i64,
    nanos: i64,
    size: u64,
}

impl From<&Metadata> for Stamp {
    fn from(m: &Metadata) -> Self {
        Stamp { seconds: m.mtime(), nanos: m.mtime_nsec(), size: m.len() }
    }
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().as_ref().map(Stamp::from)
    }
}

/// Reads all of a file that is at most `most` bytes long, and stays one while it is read.
pub fn read(path: &Path, most: u64) -> io::Result<(Vec<u8>, Stamp)> {
    // A pipe would never end, or never begin.
    let mut file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(io::Error::other(t!("This is not a file with contents.")));
    }
    let mut bytes = Vec::with_capacity(before.len().min(most) as usize);
    (&mut file).take(most + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most {
        return Err(io::Error::from_raw_os_error(libc::EFBIG));
    }
    Ok((bytes, Stamp::from(&before)))
}

/// Whether the user may write to this file. The answer of the kernel, which knows about read-only drives too.
pub fn may_write(path: &Path) -> bool {
    // SAFETY: the path ends in NUL.
    sys::c(path).is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::W_OK) } == 0)
}

#[derive(Debug)]
pub enum Refused {
    /// Another program wrote to it since it was read.
    Changed,
    Failed(io::Error),
}

impl From<io::Error> for Refused {
    fn from(e: io::Error) -> Self {
        Refused::Failed(e)
    }
}

/// Puts `bytes` into the file at `path`, or makes it. The old contents stay whole until the new ones are on the disk.
/// Links stay links, and owner, permissions and attributes stay as they are.
///
/// `seen` is the state the text came from; None overwrites whatever is there. `spare` is called before a file has to be
/// written in place, which is not safe against a power cut: it must put the text somewhere else first.
pub fn save(path: &Path, bytes: &[u8], seen: Option<Stamp>, spare: &dyn Fn() -> io::Result<()>) -> Result<Stamp, Refused> {
    let real = match path.canonicalize() {
        Ok(real) => real,
        Err(e) if e.kind() == ErrorKind::NotFound => return make(path, bytes).map_err(Refused::Failed),
        Err(e) => return Err(e.into()),
    };
    let before = std::fs::metadata(&real)?;
    if !before.is_file() {
        return Err(io::Error::other(t!("This is not a file with contents.")).into());
    }
    if seen.is_some_and(|s| s != Stamp::from(&before)) {
        return Err(Refused::Changed);
    }
    if !may_write(&real) {
        return Err(io::Error::last_os_error().into());
    }
    // A second name for the same file would keep the old text.
    if before.nlink() == 1 {
        match beside(&real, bytes, &before) {
            Ok(done) => return done.ok_or(Refused::Changed),
            // The folder takes no new files, or the new one could not get the same owner.
            Err(e) if sys::is(&e, &[libc::EACCES, libc::EPERM, libc::EROFS, libc::ENAMETOOLONG, libc::EXDEV]) => {}
            Err(e) => return Err(e.into()),
        }
    }
    spare()?;
    Ok(in_place(&real, bytes)?)
}

/// None when the file changed in the meantime.
fn beside(real: &Path, bytes: &[u8], before: &Metadata) -> io::Result<Option<Stamp>> {
    let dir = real.parent().ok_or(ErrorKind::NotFound)?;
    let part = ops::temp_in(dir);
    let work = || {
        let mut new = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
        new.write_all(bytes)?;
        let mine = new.metadata()?;
        if (mine.uid(), mine.gid()) != (before.uid(), before.gid()) {
            std::os::unix::fs::fchown(&new, Some(before.uid()), Some(before.gid()))?;
        }
        // Reading is all this needs, and a file one may only write to has no attributes to copy.
        if let Ok(old) = File::open(real) {
            sys::copy_xattrs(&old, &new);
        }
        new.set_permissions(PermissionsExt::from_mode(before.mode() & 0o7777))?;
        new.sync_all()?;
        let stamp = Stamp::from(&new.metadata()?);
        let now = std::fs::metadata(real)?;
        if now.ino() != before.ino() || Stamp::from(&now) != Stamp::from(before) {
            return Ok(None);
        }
        std::fs::rename(&part, real)?;
        // The name lasts only once the folder is on the disk. Not every drive can be asked for that.
        let _ = File::open(dir).and_then(|d| d.sync_all());
        Ok(Some(stamp))
    };
    let done = work();
    if !matches!(done, Ok(Some(_))) {
        let _ = std::fs::remove_file(&part);
    }
    done
}

fn in_place(real: &Path, bytes: &[u8]) -> io::Result<Stamp> {
    let old = std::fs::read(real);
    let file = OpenOptions::new().write(true).open(real)?;
    let size = file.metadata()?.len();
    if bytes.len() as u64 > size {
        // Better to learn now that the drive is full.
        // SAFETY: the descriptor is open; the call changes nothing when it fails.
        let done = unsafe { libc::fallocate(std::os::fd::AsRawFd::as_raw_fd(&file), libc::FALLOC_FL_KEEP_SIZE, 0, bytes.len() as i64) };
        if let Err(e) = sys::check(done as i64)
            && !sys::is(&e, &[libc::EOPNOTSUPP, libc::ENOSYS, libc::EINVAL])
        {
            return Err(e);
        }
    }
    let write = |bytes: &[u8]| {
        file.write_all_at(bytes, 0)?;
        file.set_len(bytes.len() as u64)?;
        file.sync_all()
    };
    if let Err(e) = write(bytes) {
        if let Ok(old) = old {
            let _ = write(&old);
        }
        return Err(e);
    }
    Ok(Stamp::from(&file.metadata()?))
}

/// A new file, never over one that appeared in the meantime.
fn make(path: &Path, bytes: &[u8]) -> io::Result<Stamp> {
    // A link to nothing: the file it means is the one to make.
    let path = &std::fs::read_link(path).map_or_else(|_| path.to_path_buf(), |to| path.parent().map(|p| p.join(&to)).unwrap_or(to));
    let part = ops::temp_in(path.parent().ok_or(ErrorKind::NotFound)?);
    let work = || {
        let mut new = OpenOptions::new().write(true).create_new(true).open(&part)?;
        new.write_all(bytes)?;
        new.sync_all()?;
        let stamp = Stamp::from(&new.metadata()?);
        sys::rename_new(&part, path)?;
        Ok(stamp)
    };
    work().inspect_err(|_| _ = std::fs::remove_file(&part))
}

#[cfg(test)]
mod tests;

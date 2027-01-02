//! Archives: telling what a file is, browsing it like a folder, and the shared pieces of
//! reading and writing. zip, 7z and rar are read by `rarchive`; everything that is a tar inside
//! some compression goes through `tar`. Nothing in an archive is trusted.

mod cores;
mod create;
mod details;
mod edit;
mod extract;
mod names;
mod old;
mod outside;
mod parts;
mod salvage;
#[cfg(test)]
mod tests;
mod zipped;

pub(crate) use create::dos_time;
use crate::t;
pub use create::{Format, Level, Moment, Options, create, moment};
pub use details::{Details, details};
pub use edit::{Change, Clash, Tested, change, clashes, holds, may_change, rewrite, test, write_new};
pub(crate) use edit::put_in_place;
pub use names::{Alphabet, read_names_as};
pub use extract::{Extracted, How, cache_file, convert, extract, extract_how, files, open_member, origin, read_members, take_out};
pub use parts::{is_part, join, parts, split, volumes};

use crate::{Cancel, Entry, Kind};
use anyhow::{Context, Result, bail};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Why an archive did not open. Ask for a password, call `unlock`, and try again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locked {
    Needed,
    Wrong,
}

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Locked::Needed => t!("This archive needs a password"),
            Locked::Wrong => t!("That password does not open this archive"),
        })
    }
}

impl std::error::Error for Locked {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Packing {
    None,
    Gz,
    Bz2,
    Xz,
    Zst,
    Lz4,
    Lzip,
    Lzma,
    Brotli,
    /// The `.Z` files of the old `compress`.
    Lzw,
    /// Read by `bsdtar`, which turns the archive into a tar stream: iso, cab, rpm, cpio, xar, lha.
    Bsdtar,
    /// The files of a Debian package: a tar inside of an "ar".
    Deb,
}

impl Packing {
    fn can_be_written(self) -> bool {
        matches!(self, Packing::None | Packing::Gz | Packing::Bz2 | Packing::Xz | Packing::Zst)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    /// zip, 7z and rar.
    Packed,
    Tar(Packing),
    /// One compressed file, like `notes.txt.gz`.
    Single(Packing),
    /// Read by an installed 7-Zip.
    Outside,
}

/// Short names for a tar in some compression.
const TARS: [&str; 10] = ["tgz", "tbz", "tbz2", "txz", "tzst", "tlz", "tlz4", "taz", "tbr", "tlzma"];
const NAMES: [&str; 17] = ["zip", "7z", "rar", "tar", "gz", "bz2", "xz", "zst", "lz", "lz4", "lzma", "br", "z", "zip.001", "7z.001", "deb", "apk"];
const BSDTAR_NAMES: [&str; 9] = ["iso", "cab", "rpm", "cpio", "xar", "pkg", "lha", "lzh", "a"];
/// Those of the names above that 7-Zip reads as well.
const EITHER_NAMES: [&str; 6] = ["iso", "cab", "xar", "pkg", "lha", "lzh"];
const SEVENZIP_NAMES: [&str; 7] = ["wim", "esd", "swm", "squashfs", "sfs", "arj", "udf"];
/// Files that something else opens, but that have an archive inside worth a look.
const INSIDE_NAMES: [&str; 56] = [
    "jar", "war", "ear", "aar", "xpi", "crx", "nupkg", "vsix", "ipa", "aab", "appx", "msix", "epub", "docx", "docm", "xlsx", "xlsm", "pptx", "pptm", "odt", "ods", "odp", "odg", "cbz", "cbr", "cb7", "cbt",
    "kra", "ora", "sketch", "3mf", "usdz", "kmz", "sb3", "love", "mcpack", "xapk", "apks", "idml", "whl", "exe", "msi", "msp", "chm", "vhd", "vhdx", "qcow2", "vmdk", "vdi", "dmg", "img", "doc", "xls",
    "ppt", "swf", "snap",
];

fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|p| p.is_file())
}

fn has_bsdtar() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| on_path("bsdtar").is_some())
}

/// Whether `name` ends in a dot and one of these. A name is more than its ending.
fn ends(name: &str, list: &[&str]) -> bool {
    list.iter().any(|e| name.strip_suffix(e).is_some_and(|rest| rest.len() > 1 && rest.ends_with('.')))
}

/// By name only: files that open somewhere else, and that `entries` can probably look into.
pub fn has_inside(name: &str) -> bool {
    ends(&name.to_lowercase(), &INSIDE_NAMES)
}

/// By name only, so it is cheap enough for every row.
pub fn is_archive(name: &str) -> bool {
    let name = name.to_lowercase();
    ends(&name, &NAMES)
        || ends(&name, &TARS)
        || (ends(&name, &BSDTAR_NAMES) && (has_bsdtar() || (ends(&name, &EITHER_NAMES) && outside::installed())))
        || (ends(&name, &SEVENZIP_NAMES) && outside::installed())
}

/// "photos.tar.gz" -> "photos", "disc.part1.rar" -> "disc".
pub fn stem(file: &Path) -> OsString {
    let whole = file.file_name().unwrap_or(OsStr::new(t!("Archive"))).as_bytes();
    let mut name = whole;
    let cut = |name: &mut &[u8], end: &str| {
        let at = name.len().saturating_sub(end.len());
        let hit = at > 0 && name[at..].eq_ignore_ascii_case(end.as_bytes());
        if hit {
            *name = &name[..at];
        }
        hit
    };
    cut(&mut name, ".001");
    if let Some(dot) = name.iter().rposition(|&b| b == b'.').filter(|&d| d > 0) {
        let rar = name[dot..].eq_ignore_ascii_case(b".rar");
        name = &name[..dot];
        if rar && let Some(part) = name.windows(5).rposition(|w| w.eq_ignore_ascii_case(b".part")).filter(|&p| p > 0)
            && name[part + 5..].iter().all(u8::is_ascii_digit)
        {
            name = &name[..part];
        }
    }
    cut(&mut name, ".tar");
    OsStr::from_bytes(name).to_owned()
}

/// What the bytes say, whatever the name claims.
fn family(file: &Path) -> Result<Family> {
    let mut f = File::open(file).with_context(|| t!("Could not open {file}", file = file.display()))?;
    if !f.metadata()?.is_file() {
        bail!(t!("{file} is not a file", file = file.display()));
    }
    let mut head = Vec::new();
    (&mut f).take(512).read_to_end(&mut head)?;
    let starts = |magic: &[u8]| head.starts_with(magic);
    if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") || starts(b"PK\x07\x08") || starts(b"Rar!\x1a\x07") || starts(b"7z\xbc\xaf\x27\x1c") {
        return Ok(Family::Packed);
    }
    if is_tar_header(&head) {
        return Ok(Family::Tar(Packing::None));
    }
    if starts(b"!<arch>\ndebian-binary") {
        return Ok(Family::Tar(Packing::Deb));
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let packing = if starts(b"\x1f\x8b") {
        Packing::Gz
    } else if starts(b"BZh") {
        Packing::Bz2
    } else if starts(b"\xfd7zXZ\0") {
        Packing::Xz
    } else if starts(b"\x28\xb5\x2f\xfd") {
        Packing::Zst
    } else if starts(b"\x04\x22\x4d\x18") || starts(b"\x02\x21\x4c\x18") {
        Packing::Lz4
    } else if starts(b"LZIP") {
        Packing::Lzip
    } else if starts(b"\x1f\x9d") {
        Packing::Lzw
    // These two have nothing that says what they are.
    } else if ends(&name, &["lzma", "tlzma"]) {
        Packing::Lzma
    } else if ends(&name, &["br", "tbr"]) {
        Packing::Brotli
    } else {
        return other(file, &mut f, &head);
    };
    let mut first = Vec::new();
    unpack(file, packing, &Arc::default())?.take(512).read_to_end(&mut first)?;
    // An empty tar is nothing but zeros.
    let named_tar = (name.contains(".tar.") || ends(&name, &TARS)) && first.iter().all(|&b| b == 0) && !first.is_empty();
    Ok(if is_tar_header(&first) || named_tar { Family::Tar(packing) } else { Family::Single(packing) })
}

/// The kinds that other programs read.
fn other(file: &Path, f: &mut File, head: &[u8]) -> Result<Family> {
    let has = |at: usize, magic: &[u8]| head.get(at..).is_some_and(|h| h.starts_with(magic));
    let mut look = |at: SeekFrom, len: usize| {
        let mut bytes = vec![0; len];
        f.seek(at).and_then(|_| f.read_exact(&mut bytes)).map(|()| bytes).unwrap_or_default()
    };
    // The descriptions of a disc, 2 KB each. Discs of Windows show only a note to those who don't know UDF.
    let disc = look(SeekFrom::Start(16 * 2048), 16 * 2048);
    let says = |what: &[u8]| disc.chunks(2048).any(|d| d.get(1..6) == Some(what));
    let (iso, udf) = (says(b"CD001"), says(b"NSR02") || says(b"NSR03"));
    let lha = has(2, b"-lh") && has(6, b"-");
    let either = iso || lha || has(0, b"MSCF") || has(0, b"xar!");
    let bsdtar = [&b"\xed\xab\xee\xdb"[..], b"070701", b"070702", b"070707", b"!<arch>\n"].iter().any(|m| has(0, m));
    let sevenzip = [&b"MSWIM\0\0\0"[..], b"hsqs", b"\x60\xea", b"ITSF", b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1", b"conectix", b"vhdxfile", b"QFI\xfb", b"KDMV"].iter().any(|m| has(0, m));
    if (either || bsdtar) && has_bsdtar() && !(udf && outside::installed()) {
        return Ok(Family::Tar(Packing::Bsdtar));
    }
    if bsdtar {
        bail!(t!("Install bsdtar (libarchive) to open this kind of archive"));
    }
    if either || udf || sevenzip {
        return Ok(Family::Outside);
    }
    // A disk image says little about itself, and an installer is a program first. Zips with a program in front are found by their end.
    let image = has(510, b"\x55\xaa") || has(64, b"\x7f\x10\xda\xbe") || look(SeekFrom::Start(1080), 2) == b"\x53\xef" || look(SeekFrom::Start(512), 8) == b"EFI PART" || look(SeekFrom::End(-512), 4) == b"koly" || look(SeekFrom::End(-512), 8) == b"conectix";
    if (image || has(0, b"MZ") || has(0, b"FWS") || has(0, b"CWS")) && outside::installed() && matches!(rarchive::Archive::open(file), Err(rarchive::Error::NotArchive)) {
        return Ok(Family::Outside);
    }
    // Anything else fails there with a clear message.
    Ok(Family::Packed)
}

fn is_tar_header(block: &[u8]) -> bool {
    if block.len() < 512 || block[0] == 0 {
        return false;
    }
    let sum: u32 = block.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { b as u32 }).sum();
    let header = tar::Header::from_byte_slice(block);
    header.cksum().is_ok_and(|c| c == sum)
}

/// A file that tells how far it has been read.
struct Tracked {
    file: File,
    at: Arc<AtomicU64>,
}

impl Read for Tracked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        self.at.fetch_add(n as u64, Relaxed);
        Ok(n)
    }
}

impl Seek for Tracked {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = self.file.seek(to)?;
        self.at.store(at, Relaxed);
        Ok(at)
    }
}

/// `bsdtar`'s output; a failed run is an error at the end instead of a short archive.
struct Piped(Child);

impl Read for Piped {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.stdout.as_mut().expect("piped").read(buf)?;
        if n == 0 && !buf.is_empty() && !self.0.wait()?.success() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, t!("The archive is damaged or of a kind that can't be read")));
        }
        Ok(n)
    }
}

impl Drop for Piped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The decompressed bytes of `file`. `at` follows the position in the file itself.
fn unpack(file: &Path, packing: Packing, at: &Arc<AtomicU64>) -> Result<Box<dyn Read>> {
    match packing {
        Packing::Bsdtar => {
            let mut from = OsString::from("@");
            from.push(std::path::absolute(file)?);
            let child = Command::new("bsdtar").args(["-c", "-f", "-", "--format=pax"]).arg(from).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
            Ok(Box::new(Piped(child)))
        }
        Packing::Deb => debian(file, "data.tar", at),
        _ => {
            let mut raw = File::open(file)?;
            let plan = if packing == Packing::Xz { cores::xz_plan(&mut raw) } else { None };
            raw.seek(SeekFrom::Start(if plan.is_some() { 12 } else { 0 }))?;
            let raw = BufReader::with_capacity(256 << 10, Tracked { file: raw, at: at.clone() });
            Ok(match plan {
                Some(plan) => Box::new(cores::XzBlocks::new(raw, plan)),
                None => decode(raw, packing)?,
            })
        }
    }
}

/// What is in a compressed file, as a file in `dir` that has no name and is gone when nobody reads it any more.
pub fn unpacked(file: &Path, dir: &Path, most: u64) -> io::Result<File> {
    let Ok(Family::Single(packing)) = family(file) else { return Err(io::Error::other(t!("This is not an archive Obsidra can read"))) };
    let mut from = unpack(file, packing, &Arc::default()).map_err(io::Error::other)?.take(most + 1);
    let mut to = crate::ops::nameless(dir)?;
    if io::copy(&mut from, &mut to)? > most {
        return Err(io::Error::other(t!("This is too large to unpack")));
    }
    Ok(to)
}

pub(crate) fn decode_as(raw: impl BufRead + 'static, name: &str) -> Result<Box<dyn Read>> {
    decode(raw, match name { "gz" | "gzip" => Packing::Gz, "bz2" | "bzip2" => Packing::Bz2, "xz" => Packing::Xz, "lzma" => Packing::Lzma, "zst" | "zstd" => Packing::Zst, "" => Packing::None, _ => bail!(t!("This is not an archive Obsidra can read")) })
}

fn decode(raw: impl BufRead + 'static, packing: Packing) -> Result<Box<dyn Read>> {
    Ok(match packing {
        Packing::Gz => Box::new(flate2::bufread::MultiGzDecoder::new(raw)),
        Packing::Bz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(raw)),
        Packing::Xz => Box::new(lzma_rust2::XzReader::new_mem_limit(raw, true, cores::DICTIONARY_MAX)),
        Packing::Zst => Box::new(zstd::Decoder::with_buffer(raw)?),
        Packing::Lz4 => Box::new(old::Lz4::new(raw)),
        Packing::Lzip => Box::new(lzma_rust2::LzipReader::new(raw)),
        Packing::Lzma => Box::new(lzma_rust2::LzmaReader::new_mem_limit(raw, cores::DICTIONARY_MAX, None)?),
        Packing::Brotli => Box::new(brotli_decompressor::Decompressor::new(raw, 64 << 10)),
        Packing::Lzw => Box::new(old::Lzw::new(raw)?),
        _ => Box::new(raw),
    })
}

/// One of the tars in a Debian package: "control.tar" says what it is, "data.tar" has the files.
fn debian(file: &Path, part: &str, at: &Arc<AtomicU64>) -> Result<Box<dyn Read>> {
    let mut raw = BufReader::with_capacity(256 << 10, Tracked { file: File::open(file)?, at: at.clone() });
    raw.seek(SeekFrom::Start(8))?;
    for _ in 0..20 {
        let mut head = [0; 60];
        raw.read_exact(&mut head).map_err(damaged)?;
        let name = String::from_utf8_lossy(&head[..16]).trim_end().trim_end_matches('/').to_owned();
        let size: u64 = std::str::from_utf8(&head[48..58]).ok().and_then(|n| n.trim().parse().ok()).with_context(|| t!("This is not an archive Obsidra can read"))?;
        if let Some(rest) = name.strip_prefix(part) {
            return decode_as(raw.take(size), rest.trim_start_matches('.'));
        }
        raw.seek(SeekFrom::Current((size + size % 2) as i64))?;
    }
    bail!(t!("This is not an archive Obsidra can read"))
}

/// Longest run of headers (long names, pax records) before one member. `tar` keeps them in
/// memory, so a gigabyte of "name" has to stop here.
const HEADERS_MAX: u64 = 4 << 20;
/// Members one archive may have before it counts as an attack.
const MEMBERS_MAX: usize = 4_000_000;

/// What `tar` reads from: counts header bytes against a budget and stops on cancel.
struct TarSource<'a> {
    from: From,
    budget: Rc<Cell<u64>>,
    cancel: &'a Cancel,
    at: u64,
}

enum From {
    Plain(BufReader<Tracked>),
    Stream(Box<dyn Read>),
}

impl Read for TarSource<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let n = match &mut self.from {
            From::Plain(r) => r.read(buf),
            From::Stream(r) => r.read(buf),
        }?;
        self.at += n as u64;
        let left = self.budget.get();
        if left != u64::MAX {
            self.budget.set(left.checked_sub(n as u64).ok_or_else(|| io::Error::other(t!("This archive is damaged: a name in it is far too long")))?);
        }
        Ok(n)
    }
}

/// `tar` only ever skips forward. A stream does that by reading.
impl Seek for TarSource<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let SeekFrom::Current(by) = to else { return Err(io::ErrorKind::Unsupported.into()) };
        if let From::Plain(r) = &mut self.from {
            r.seek_relative(by)?;
            self.at = r.stream_position()?;
            return Ok(self.at);
        }
        let budget = self.budget.replace(u64::MAX);
        let want = u64::try_from(by).map_err(|_| io::ErrorKind::Unsupported)?;
        let got = io::copy(&mut self.by_ref().take(want), &mut io::sink())?;
        self.budget.set(budget);
        if got < want { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(self.at) }
    }
}

type TarEntry<'a, 'b> = tar::Entry<'a, TarSource<'b>>;

/// With `whole` it reads to the very end, where the compression has its own checksum.
fn each_tar_member<'b>(file: &Path, packing: Packing, at: &Arc<AtomicU64>, cancel: &'b Cancel, whole: bool, mut each: impl FnMut(&mut TarEntry<'_, 'b>) -> Result<()>) -> Result<()> {
    let from = match packing {
        Packing::None => From::Plain(BufReader::with_capacity(64 << 10, Tracked { file: File::open(file)?, at: at.clone() })),
        other => From::Stream(unpack(file, other, at)?),
    };
    let budget = Rc::new(Cell::new(HEADERS_MAX));
    let mut tar = tar::Archive::new(TarSource { from, budget: budget.clone(), cancel, at: 0 });
    let mut members = tar.entries_with_seek()?;
    loop {
        budget.set(HEADERS_MAX);
        let Some(member) = members.next() else { break };
        let mut member = member.map_err(damaged)?;
        budget.set(u64::MAX);
        each(&mut member)?;
    }
    if whole && packing != Packing::None {
        budget.set(u64::MAX);
        io::copy(&mut tar.into_inner(), &mut io::sink()).map_err(damaged)?;
    }
    Ok(())
}

/// Every file of a package or of the part of one that describes it: its path, its size and its bytes.
pub(crate) fn walk(file: &Path, control: bool, cancel: &Cancel, mut each: impl FnMut(PathBuf, u64, &mut dyn Read) -> bool) -> Result<()> {
    let packing = match family(file)? { Family::Tar(packing) => packing, _ => bail!(t!("This is not an archive Obsidra can read")) };
    let from = if control && packing == Packing::Deb { debian(file, "control.tar", &Arc::default())? } else { unpack(file, packing, &Arc::default())? };
    let budget = Rc::new(Cell::new(HEADERS_MAX));
    let mut tar = tar::Archive::new(TarSource { from: From::Stream(from), budget: budget.clone(), cancel, at: 0 });
    let mut members = tar.entries()?;
    loop {
        budget.set(HEADERS_MAX);
        let Some(member) = members.next() else { return Ok(()) };
        let mut member = member.map_err(damaged)?;
        budget.set(u64::MAX);
        if member.header().entry_type().is_dir() {
            continue;
        }
        let (path, size) = (member.path()?.into_owned(), member.size());
        if !each(path, size, &mut member) {
            return Ok(());
        }
        // Skipped here, so that a large file does not count as headers.
        io::copy(&mut member, &mut io::sink()).map_err(damaged)?;
    }
}

fn cancelled() -> io::Error {
    io::Error::other(Stopped)
}

#[derive(Debug)]
struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(t!("Cancelled"))
    }
}

impl std::error::Error for Stopped {}

/// The archive itself is broken. `How::broken` gets out what is still good.
#[derive(Debug)]
pub struct Damaged(String);

impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Damaged {}

fn damaged(e: io::Error) -> anyhow::Error {
    match e.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => Damaged(t!("The archive is damaged or incomplete ({e})", e)).into(),
        _ => e.into(),
    }
}

fn explain(e: rarchive::Error) -> anyhow::Error {
    use rarchive::Error as E;
    match e {
        E::Io(e) => e.into(),
        E::NeedPassword => Locked::Needed.into(),
        E::BadPassword => Locked::Wrong.into(),
        E::NotArchive => anyhow::anyhow!(t!("This is not an archive Obsidra can read")),
        E::OldFormat => anyhow::anyhow!(t!("RAR 1.3 and 1.4 archives are too old to read")),
        E::Unsupported(what) => anyhow::anyhow!(t!("This archive uses something Obsidra can't read: {what}", what)),
        E::Corrupt(what) => Damaged(t!("The archive is damaged ({what})", what)).into(),
        E::BadChecksum(name) => Damaged(t!("The archive is damaged: {name} does not match its checksum", name)).into(),
    }
}

/// `explain` for an archive whose password was found to be right: what still looks wrong is damage.
fn explain_open(e: rarchive::Error) -> anyhow::Error {
    match e {
        rarchive::Error::BadPassword => Damaged(t!("The archive is damaged ({what})", what = "checksum")).into(),
        e => explain(e),
    }
}

/// The last one given comes last.
static PASSWORDS: Mutex<Vec<(PathBuf, String)>> = Mutex::new(vec![]);

/// Checks the password and keeps it in memory until Obsidra closes; every function here uses it.
pub fn unlock(file: &Path, password: &str) -> Result<()> {
    let archive = rarchive::Archive::open_with_password(file, Some(password)).map_err(explain)?;
    archive.verify_password().map_err(explain)?;
    let mut all = PASSWORDS.lock().unwrap();
    all.retain(|(f, _)| f != file);
    all.push((file.into(), password.into()));
    Ok(())
}

fn password(file: &Path) -> Option<String> {
    PASSWORDS.lock().unwrap().iter().find(|(f, _)| f == file).map(|(_, p)| p.clone())
}

/// Tries what opened other archives, the newest first: what comes from one place mostly has one password.
fn try_known(file: &Path) -> bool {
    let mut known: Vec<String> = vec![];
    for (_, password) in PASSWORDS.lock().unwrap().iter().rev() {
        // Each try is slow on purpose.
        if known.len() < 5 && !known.contains(password) {
            known.push(password.clone());
        }
    }
    known.iter().any(|p| unlock(file, p).is_ok())
}

fn open_packed(file: &Path) -> Result<Packed> {
    let own = password(file);
    let first = open_with(file, own.as_deref());
    let locked = match &first {
        Ok(archive) => own.is_none() && archive.needs_password(),
        Err(e) => e.is::<Locked>(),
    };
    if locked && try_known(file) { open_with(file, password(file).as_deref()) } else { first }
}

fn open_with(file: &Path, password: Option<&str>) -> Result<Packed> {
    let inner = rarchive::Archive::open_with_password(file, password).map_err(|e| match e {
        // It begins like one. What a download that stopped early lacks is the end, and there the list is.
        rarchive::Error::NotArchive if salvage::is_zip(file) => Damaged(t!("The end of this archive is missing. Perhaps the download stopped early.").into()).into(),
        e => explain(e),
    })?;
    Ok(Packed { names: names::Names::new(file, &inner), inner })
}

/// A zip, 7z or rar with its names in readable form. Nothing should use `Entry::name` itself.
struct Packed {
    inner: rarchive::Archive,
    names: names::Names,
}

impl std::ops::Deref for Packed {
    type Target = rarchive::Archive;

    fn deref(&self) -> &rarchive::Archive {
        &self.inner
    }
}

/// A member's path made safe, or None: absolute paths lose their root, `..` is refused,
/// and so is anything no Linux file system could hold.
fn clean(name: &[u8]) -> Option<PathBuf> {
    if name.len() > 4000 || name.contains(&0) {
        return None;
    }
    let mut out = PathBuf::new();
    for (depth, part) in Path::new(OsStr::from_bytes(name)).components().enumerate() {
        match part {
            Component::Normal(p) if p.len() <= 255 && depth <= 256 => out.push(p),
            Component::RootDir | Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// The permission bits a member asks for, when it was made on Unix.
fn unix_mode(e: &rarchive::Entry, rar: bool) -> Option<u32> {
    let mode = if rar { e.attributes as u32 } else { (e.attributes >> 16) as u32 & 0xffff };
    (mode & libc::S_IFMT != 0 || (!rar && mode != 0)).then_some(mode & 0o777)
}

fn modified(e: &rarchive::Entry) -> Option<SystemTime> {
    e.mtime.or_else(|| {
        let dos = e.dos_time?;
        // SAFETY: tm is plain numbers; mktime only reads and normalises it.
        let secs = unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            tm.tm_year = (dos >> 25) as i32 + 80;
            tm.tm_mon = (dos >> 21 & 15) as i32 - 1;
            tm.tm_mday = (dos >> 16 & 31) as i32;
            tm.tm_hour = (dos >> 11 & 31) as i32;
            tm.tm_min = (dos >> 5 & 63) as i32;
            tm.tm_sec = (dos & 31) as i32 * 2;
            tm.tm_isdst = -1;
            libc::mktime(&mut tm)
        };
        Some(UNIX_EPOCH + std::time::Duration::from_secs(u64::try_from(secs).ok()?))
    })
}

fn seconds(t: Option<SystemTime>) -> i64 {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

/// Every folder of an archive with its rows.
#[derive(Default)]
struct Index {
    folders: HashMap<PathBuf, Vec<Entry>>,
    /// Where each path's row is: its folder's list and the position there.
    rows: HashMap<PathBuf, usize>,
    /// Names that are not UTF-8, and how they were read.
    odd: Vec<Vec<u8>>,
    alphabet: Option<Alphabet>,
}

struct Row {
    kind: Kind,
    is_link: bool,
    size: u64,
    modified: i64,
    mode: Option<u32>,
}

impl Index {
    fn add(&mut self, file: &Path, path: &Path, row: Row) -> Result<()> {
        if self.rows.len() >= MEMBERS_MAX {
            bail!(t!("This archive lists more than {members_max} files, which is not something Obsidra opens", members_max = MEMBERS_MAX));
        }
        let parent = path.parent().expect("clean paths have a name");
        if !parent.as_os_str().is_empty() && !self.folders.contains_key(parent) {
            self.add(file, parent, Row { kind: Kind::Dir, is_link: false, size: 0, modified: row.modified, mode: None })?;
        }
        let siblings = self.folders.entry(parent.into()).or_default();
        let (type_bits, default) = if row.kind == Kind::Dir { (libc::S_IFDIR, 0o755) } else { (libc::S_IFREG, 0o644) };
        let entry = Entry {
            dir: siblings.first().map_or_else(|| file.join(parent).into(), |e| e.dir.clone()),
            name: path.file_name().expect("clean paths have a name").into(),
            kind: row.kind,
            is_link: row.is_link,
            broken: false,
            size: row.size,
            modified: row.modified,
            created: None,
            mode: type_bits | row.mode.unwrap_or(default),
            // SAFETY: these calls can't fail.
            uid: unsafe { libc::getuid() },
            gid: unsafe { libc::getgid() },
        };
        match self.rows.get(path) {
            // A folder that already holds something stays a folder.
            Some(&at) if siblings[at].is_dir() && row.kind != Kind::Dir => return Ok(()),
            Some(&at) => siblings[at] = entry,
            None => {
                self.rows.insert(path.into(), siblings.len());
                siblings.push(entry);
            }
        }
        if row.kind == Kind::Dir {
            self.folders.entry(path.into()).or_default();
        }
        Ok(())
    }

    fn row(&self, path: &Path) -> Option<&Entry> {
        self.folders.get(path.parent()?)?.get(*self.rows.get(path)?)
    }

    fn read(file: &Path, password: Option<&str>, cancel: &Cancel) -> Result<Index> {
        let mut index = Index::default();
        index.folders.insert(PathBuf::new(), vec![]);
        match family(file)? {
            Family::Packed => {
                let archive = open_with(file, password)?;
                index.odd = archive.names.odd.iter().take(20).cloned().collect();
                index.alphabet = archive.names.alphabet;
                let rar = is_rar(file);
                for e in archive.entries() {
                    let Some(path) = clean(archive.names.of(e).as_bytes()) else { continue };
                    let kind = if e.is_dir { Kind::Dir } else { Kind::File };
                    index.add(file, &path, Row { kind, is_link: e.is_link, size: e.size, modified: seconds(modified(e)), mode: unix_mode(e, rar) })?;
                }
            }
            Family::Tar(packing) => each_tar_member(file, packing, &Arc::default(), cancel, false, |e| {
                let Some(path) = clean(&e.path_bytes()) else { return Ok(()) };
                let kind = e.header().entry_type();
                let row = |kind, is_link| Row {
                    kind,
                    is_link,
                    size: if kind == Kind::Dir || is_link { 0 } else { e.size() },
                    modified: e.header().mtime().unwrap_or(0) as i64,
                    mode: e.header().mode().ok().map(|m| m & 0o777),
                };
                if kind.is_dir() {
                    index.add(file, &path, row(Kind::Dir, false))
                } else if kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse() || kind.is_hard_link() {
                    index.add(file, &path, row(Kind::File, false))
                } else if kind.is_symlink() {
                    index.add(file, &path, row(Kind::File, true))
                } else {
                    Ok(())
                }
            })?,
            Family::Outside => outside::list(file, &mut |m| {
                let kind = if m.dir { Kind::Dir } else { Kind::File };
                index.add(file, &m.path, Row { kind, is_link: m.link, size: if m.dir || m.link { 0 } else { m.size }, modified: m.modified, mode: m.mode })
            })?,
            Family::Single(packing) => {
                // shortcut: sizes past 64 MB show the packed size, because only unpacking tells.
                const LOOK: u64 = 64 << 20;
                let meta = std::fs::metadata(file)?;
                let size = match io::copy(&mut unpack(file, packing, &Arc::default())?.take(LOOK), &mut io::sink()).map_err(damaged)? {
                    LOOK => meta.len().max(LOOK),
                    n => n,
                };
                index.add(file, Path::new(&stem(file)), Row { kind: Kind::File, is_link: false, size, modified: seconds(meta.modified().ok()), mode: None })?;
            }
        }
        Ok(index)
    }
}

fn is_rar(file: &Path) -> bool {
    let mut head = [0; 4];
    File::open(file).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head == b"Rar!"
}

type Stamp = (PathBuf, SystemTime, u64);

static RECENT: Mutex<Vec<(Stamp, Arc<Index>)>> = Mutex::new(vec![]);

/// Reads the archive anew the next time.
fn forget(file: &Path) {
    RECENT.lock().unwrap().retain(|(s, _)| s.0 != file);
}

/// Some names of an archive on screen that don't say what alphabet they are in, and the one they were read with.
/// Costs nothing: it knows only archives that were read already.
pub fn odd_names(file: &Path) -> Option<(Vec<Vec<u8>>, Alphabet)> {
    let recent = RECENT.lock().unwrap();
    let (_, index) = recent.iter().find(|(s, _)| s.0 == file)?;
    Some((index.odd.clone(), index.alphabet?))
}

fn index(file: &Path, cancel: &Cancel) -> Result<Arc<Index>> {
    let meta = std::fs::metadata(file).with_context(|| t!("Could not open {file}", file = file.display()))?;
    let stamp: Stamp = (file.into(), meta.modified()?, meta.len());
    if let Some((_, found)) = RECENT.lock().unwrap().iter().find(|(s, _)| *s == stamp) {
        return Ok(found.clone());
    }
    let index = match Index::read(file, password(file).as_deref(), cancel) {
        Err(e) if e.is::<Locked>() && try_known(file) => Index::read(file, password(file).as_deref(), cancel),
        read => read,
    };
    let index = Arc::new(index?);
    let mut recent = RECENT.lock().unwrap();
    recent.retain(|(s, _)| s.0 != stamp.0);
    recent.truncate(3);
    recent.insert(0, (stamp, index.clone()));
    Ok(index)
}

/// The direct children of `inner` inside the archive. `Entry::dir` is `<archive>/<inner>`.
/// Fails with `Locked` when even the names are encrypted.
pub fn entries(file: &Path, inner: &Path) -> Result<Vec<Entry>> {
    entries_unless(file, inner, &Cancel::default())
}

/// `entries`, given up when `cancel` says so: a large packed tar has to be unpacked to the end to be listed.
pub fn entries_unless(file: &Path, inner: &Path, cancel: &Cancel) -> Result<Vec<Entry>> {
    index(file, cancel)?.folders.get(inner).cloned().with_context(|| t!("There is no folder {path} in this archive", path = inner.display()))
}

/// How far a job is. `total` is 0 when nothing can tell.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    /// The file being worked on.
    pub name: String,
}

pub type OnProgress<'a> = &'a (dyn Fn(Progress) + Sync);

/// Counts bytes for `Progress`, tells the caller at most every 40 ms, and stops on cancel.
struct Meter<'a> {
    cancel: &'a Cancel,
    tell: OnProgress<'a>,
    done: Arc<AtomicU64>,
    total: u64,
    since: Instant,
    next: AtomicU64,
}

impl<'a> Meter<'a> {
    fn new(total: u64, cancel: &'a Cancel, tell: OnProgress<'a>) -> Self {
        Meter { cancel, tell, done: Arc::default(), total, since: Instant::now(), next: AtomicU64::new(0) }
    }

    fn add(&self, bytes: u64, name: impl FnOnce() -> String) -> io::Result<()> {
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let done = self.done.fetch_add(bytes, Relaxed) + bytes;
        let (now, next) = (self.since.elapsed().as_millis() as u64, self.next.load(Relaxed));
        if (now >= next || done == self.total) && self.next.compare_exchange(next, now + 40, Relaxed, Relaxed).is_ok() {
            (self.tell)(Progress { done: if self.total > 0 { done.min(self.total) } else { done }, total: self.total, name: name() });
        }
        Ok(())
    }
}

/// A folder of our own next to the result, gone again unless the work succeeds.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new(dir: &Path) -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        static COUNT: AtomicU64 = AtomicU64::new(0);
        clear_old(dir);
        loop {
            let path = dir.join(format!(".obsidra-{}-{}", std::process::id(), COUNT.fetch_add(1, Relaxed)));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                made => return made.with_context(|| t!("Could not write in {folder}", folder = dir.display())).map(|()| {
                    LIVE.lock().unwrap().push(path.clone());
                    Scratch(path)
                }),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        LIVE.lock().unwrap().retain(|p| *p != self.0);
    }
}

static LIVE: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

/// Takes away the unfinished work of threads that will not end by themselves any more, when Obsidra closes.
pub fn clean_up() {
    for path in std::mem::take(&mut *LIVE.lock().unwrap()) {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// What a crash or a power cut left behind in `dir`. A day old, because another sandbox may have the same numbers.
fn clear_old(dir: &Path) {
    let day = std::time::Duration::from_secs(86400);
    for old in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = old.file_name();
        let numbers = name.to_str().and_then(|n| n.strip_prefix(".obsidra-")).and_then(|n| n.split_once('-'));
        let Some((Ok(process), Ok(_))) = numbers.map(|(p, n)| (p.parse::<u32>(), n.parse::<u64>())) else { continue };
        let left = old.metadata().is_ok_and(|m| m.is_dir() && m.modified().is_ok_and(|t| t.elapsed().is_ok_and(|age| age > day)));
        if left && !Path::new(&format!("/proc/{process}")).exists() {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
}

/// New contents for `file`, in a hidden folder beside it.
pub(crate) fn create_part(file: &Path, bytes: &[u8]) -> Result<(Scratch, PathBuf)> {
    let scratch = Scratch::new(file.parent().context(t!("Pick a file"))?)?;
    let part = scratch.0.join("part");
    std::fs::write(&part, bytes)?;
    Ok((scratch, part))
}

/// Moves `from` into `dir` as `name`, or "name (2)" and so on when that is taken. Never replaces.
pub(crate) fn place(from: &Path, dir: &Path, name: &OsStr) -> Result<PathBuf> {
    use std::ffi::CString;
    let is_dir = from.symlink_metadata()?.is_dir();
    let old = CString::new(from.as_os_str().as_bytes())?;
    for n in 1.. {
        let to = dir.join(numbered(name, n, is_dir));
        let new = CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both strings end in NUL.
        if unsafe { libc::renameat2(libc::AT_FDCWD, old.as_ptr(), libc::AT_FDCWD, new.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
            return Ok(to);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EEXIST) => {}
            // Some network and FUSE file systems don't know the flag.
            Some(libc::EINVAL | libc::ENOSYS) => {
                if to.symlink_metadata().is_err() {
                    std::fs::rename(from, &to)?;
                    return Ok(to);
                }
            }
            _ => return Err(e).with_context(|| t!("Could not write {name}", name = to.display())),
        }
    }
    unreachable!("some number is free")
}

/// "a.tar.gz", 2 -> "a (2).tar.gz".
fn numbered(name: &OsStr, n: u32, is_dir: bool) -> OsString {
    if n == 1 {
        return name.into();
    }
    let bytes = name.as_bytes();
    let base = if is_dir { bytes } else { &bytes[..stem(Path::new(name)).len()] };
    let mut out = base.to_vec();
    out.extend(format!(" ({n})").bytes());
    out.extend(&bytes[base.len()..]);
    OsString::from_vec(out)
}

/// The first free name for a new archive or folder in `dir`.
pub fn free_name(dir: &Path, name: &OsStr) -> OsString {
    (1..).map(|n| numbered(name, n, false)).find(|n| dir.join(n).symlink_metadata().is_err()).expect("some number is free")
}

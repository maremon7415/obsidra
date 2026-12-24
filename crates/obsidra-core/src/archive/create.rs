//! Making archives. The result is written under a hidden name and renamed at the end.

use crate::t;
use super::*;
use super::cores::{Pieces, Way};
use crate::ops::sys;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::Metadata;
use std::io::{BufWriter, Write};
use std::num::NonZeroU64;
use std::os::unix::fs::{FileExt, MetadataExt};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarBz2 => "tar.bz2",
            Format::TarXz => "tar.xz",
            Format::TarZst => "tar.zst",
        }
    }

    pub fn can_encrypt(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }

    /// Whether 7-Zip and Obsidra can read it cut into numbered parts.
    pub fn can_split(self) -> bool {
        self.can_encrypt()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    Fast,
    #[default]
    Normal,
    Small,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub format: Format,
    pub level: Level,
    /// zip and 7z only. A 7z hides its file names too.
    pub password: Option<String>,
    /// zip and 7z only: the most bytes one file may have, as "name.7z.001", "name.7z.002" and so on.
    pub split: Option<u64>,
    /// 7z only: files are packed in small groups, so that one of them opens quickly and damage stays small.
    pub apart: bool,
    /// Files and folders with these names stay out, at any depth. `*` stands for anything.
    pub leave_out: Vec<String>,
}

pub(super) struct Item {
    pub path: PathBuf,
    /// The path inside the archive.
    pub name: PathBuf,
    pub meta: Metadata,
    pub mode: u32,
}

impl Item {
    /// zip and 7z keep names as text.
    pub fn text(&self) -> String {
        self.name.to_string_lossy().into_owned()
    }
}

/// Everything below `sources`, folders before what is in them. Links are kept as links; sockets and devices are left out.
pub(super) fn collect(sources: &[PathBuf], into: &Path, leave_out: &[String], cancel: &Cancel) -> Result<Vec<Item>> {
    let mut items = vec![];
    let mut used = std::collections::HashSet::new();
    let mut todo = vec![];
    let leave_out: Vec<Vec<char>> = leave_out.iter().map(|p| p.trim().trim_end_matches('/').to_lowercase().chars().collect()).filter(|p: &Vec<char>| !p.is_empty()).collect();
    let stays = |name: &OsStr| leave_out.is_empty() || { let name = name.to_string_lossy().to_lowercase(); !leave_out.iter().any(|p| crate::search::glob(p, &name)) };
    for source in sources.iter().rev().filter(|s| s.file_name().is_none_or(&stays)) {
        let name = source.file_name().with_context(|| t!("{path} can't be put in an archive", path = source.display()))?;
        // Files picked from a search can share a name.
        let name = (1..).map(|n| numbered(name, n, false)).find(|n| used.insert(n.clone())).expect("some number is free");
        todo.push((source.clone(), into.join(name)));
    }
    while let Some((path, name)) = todo.pop() {
        if cancel.is_cancelled() {
            bail!(Stopped);
        }
        let meta = path.symlink_metadata().with_context(|| t!("Could not read {path}", path = path.display()))?;
        let kind = meta.file_type();
        if kind.is_dir() {
            let mut inside = std::fs::read_dir(&path).and_then(|d| d.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()).with_context(|| t!("Could not read {path}", path = path.display()))?;
            inside.retain(|n| stays(n));
            inside.sort_unstable_by(|a, b| b.cmp(a));
            todo.extend(inside.into_iter().map(|n| (path.join(&n), name.join(n))));
        }
        if kind.is_dir() || kind.is_file() || kind.is_symlink() {
            items.push(Item { path, name, mode: meta.mode(), meta });
        }
    }
    Ok(items)
}

/// What `sources` were like at one moment, to see later that nobody changed them.
#[derive(PartialEq)]
pub struct Moment(Vec<(PathBuf, [i128; 5])>);

/// An error when something in there can't be put in an archive, such as a socket.
pub fn moment(sources: &[PathBuf], cancel: &Cancel) -> Result<Moment> {
    let (mut all, mut todo) = (vec![], sources.to_vec());
    while let Some(path) = todo.pop() {
        if cancel.is_cancelled() {
            bail!(Stopped);
        }
        let about = || t!("Could not read {path}", path = path.display());
        let m = path.symlink_metadata().with_context(about)?;
        if m.is_dir() {
            for entry in std::fs::read_dir(&path).with_context(about)? {
                todo.push(entry.with_context(about)?.path());
            }
        } else if !m.is_file() && !m.is_symlink() {
            bail!(t!("{path} can't be put in an archive", path = path.display()));
        }
        all.push((path, [m.dev().into(), m.ino().into(), m.len().into(), m.mtime().into(), m.mtime_nsec().into()]));
    }
    all.sort_unstable();
    Ok(Moment(all))
}

pub(super) fn total(items: &[Item]) -> u64 {
    items.iter().filter(|i| i.meta.is_file()).map(|i| i.meta.len()).sum()
}

/// Reads exactly what the header promised, so a file that changes meanwhile can't break the archive.
pub(super) struct Source<'a> {
    file: Option<File>,
    path: &'a Path,
    left: u64,
    meter: &'a Meter<'a>,
}

impl<'a> Source<'a> {
    pub fn new(item: &'a Item, meter: &'a Meter<'a>) -> Self {
        Source { file: None, path: &item.path, left: item.meta.len(), meter }
    }
}

impl Read for Source<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let about = |e: io::Error| io::Error::other(t!("Could not read {path}: {e}", path = self.path.display(), e));
        // Opened on the first read: a 7z block lists thousands of files at once.
        if self.file.is_none() {
            self.file = Some(File::open(self.path).map_err(about)?);
        }
        let most = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.file.as_mut().expect("just opened").read(&mut buf[..most]).map_err(about)?;
        if n == 0 {
            return Err(io::Error::other(t!("{path} changed while it was being read. Try again.", path = self.path.display())));
        }
        self.left -= n as u64;
        if self.left == 0 {
            self.file = None;
        }
        self.meter.add(n as u64, || self.path.file_name().unwrap_or_default().to_string_lossy().into_owned())?;
        Ok(n)
    }
}

/// Threads for LZMA. Each holds about twelve dictionaries, and two blocks of three.
fn lzma_threads(level: u32) -> u32 {
    let dictionary = u64::from(lzma_rust2::LzmaOptions::with_preset(level).dict_size);
    let room = cores::free_memory() / 2 / (dictionary * 18);
    (rarchive::threads() as u64).min(room).max(1) as u32
}

/// Packs `sources` into the new file `to`. A name that is taken meanwhile becomes "name (2)";
/// the path that was written is returned, the first part of a split archive. `parts` finds the others.
pub fn create(to: &Path, sources: &[PathBuf], how: &Options, cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let (dir, name) = (to.parent().context(t!("Pick a folder for the archive"))?, to.file_name().context(t!("Give the archive a name"))?);
    if how.password.is_some() && !how.format.can_encrypt() {
        bail!(t!("Only zip and 7z archives can have a password"));
    }
    if how.split.is_some() && !how.format.can_split() {
        bail!(t!("Only zip and 7z archives can be split into parts"));
    }
    let items = collect(sources, Path::new(""), &how.leave_out, cancel)?;
    if items.is_empty() {
        bail!(t!("There is nothing left to put in the archive"));
    }
    if how.format.can_encrypt() && items.iter().any(|i| i.name.to_str().is_none()) {
        // Names that are no text are written with a sign in place of what can't be read, and then two can be the same.
        let mut used = std::collections::HashSet::new();
        if let Some(twice) = items.iter().map(Item::text).find(|n| !used.insert(n.clone())) {
            bail!(t!("Two names would be the same in this kind of archive: {name}. A tar.gz keeps both.", name = twice));
        }
    }
    let scratch = Scratch::new(dir)?;
    let part = scratch.0.join("part");
    let written = cores::aside(|| write(&part, &items, how, &Meter::new(total(&items), cancel, tell)));
    // Whatever a compressor makes of being stopped, this is what happened.
    if cancel.is_cancelled() {
        bail!(Stopped);
    }
    match written? {
        1 => place(&nth(&part, 1), dir, name),
        many => Ok(place_parts(&part, many, dir, name)?.swap_remove(0)),
    }
}

/// Writes every part, or a single file as part 1, and tells how many there are.
fn write(part: &Path, items: &[Item], how: &Options, meter: &Meter) -> Result<usize> {
    let out = out(part, how.split.unwrap_or(u64::MAX), meter.cancel)?;
    let done = match how.format {
        Format::Zip => match &how.password {
            Some(password) => {
                let mut zip = zip::ZipWriter::new(out).set_auto_large_file();
                write_zip(&mut zip, items, how.level, Some((password, ZipLock::Aes(zip::AesMode::Aes256))), meter)?;
                zip.finish()?
            }
            None => {
                let mut zip = zipped::NewZip::new(out);
                zip.push(items, [1, 6, 9][how.level as usize], meter)?;
                zip.finish()?
            }
        },
        Format::SevenZ => {
            let mut writer = SevenZ::new(out, how.level, how.password.as_deref().map(|p| (p, true, ROUNDS)), meter.cancel)?;
            if how.apart {
                writer.together = 4 << 20;
            }
            writer.push(items, meter)?;
            writer.finish()?
        }
        Format::Tar => write_tar(out, items, meter)?,
        Format::TarGz => write_tar(Squeezer::new(out, Packing::Gz, how.level, meter.cancel)?, items, meter)?.finish()?,
        Format::TarBz2 => write_tar(Squeezer::new(out, Packing::Bz2, how.level, meter.cancel)?, items, meter)?.finish()?,
        Format::TarXz => write_tar(Squeezer::new(out, Packing::Xz, how.level, meter.cancel)?, items, meter)?.finish()?,
        Format::TarZst => write_tar(Squeezer::new(out, Packing::Zst, how.level, meter.cancel)?, items, meter)?.finish()?,
    };
    done.finish()
}

/// "a.7z", 2 -> "a.7z.002".
pub(super) fn nth(base: &Path, n: usize) -> PathBuf {
    let mut name = base.as_os_str().to_owned();
    name.push(format!(".{n:03}"));
    name.into()
}

/// Moves "part.001" and the rest to "name.001" and so on. All of them get a free name together.
pub(super) fn place_parts(part: &Path, count: usize, dir: &Path, name: &OsStr) -> Result<Vec<PathBuf>> {
    'names: for n in 1.. {
        let base = dir.join(numbered(name, n, false));
        // An old part behind the last one would be read as part of the new set.
        if sys::exists(&nth(&base, count + 1)) {
            continue;
        }
        let mut made: Vec<PathBuf> = vec![];
        for i in 1..=count {
            let to = nth(&base, i);
            if let Err(e) = sys::rename_new(&nth(part, i), &to) {
                for (at, done) in made.iter().enumerate() {
                    sys::rename_new(done, &nth(part, at + 1))?;
                }
                if e.kind() == io::ErrorKind::AlreadyExists {
                    continue 'names;
                }
                return Err(e).with_context(|| t!("Could not write {name}", name = to.display()));
            }
            made.push(to);
        }
        return Ok(made);
    }
    unreachable!("some number is free")
}

/// A file written as parts of at most `size` bytes. With no limit there is only part 1.
pub(super) struct Volumes {
    base: PathBuf,
    size: u64,
    at: u64,
    len: u64,
    count: usize,
    /// The part written last, counted from 0.
    open: Option<(usize, File)>,
}

impl Write for Volumes {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (part, offset) = ((self.at / self.size) as usize, self.at % self.size);
        if self.open.as_ref().is_none_or(|(n, _)| *n != part) {
            while self.count <= part {
                if self.count == 999 {
                    return Err(io::Error::other(t!("That size makes more than 999 parts. Choose a bigger one.")));
                }
                self.count += 1;
                File::create_new(nth(&self.base, self.count))?;
            }
            self.open = Some((part, File::options().write(true).open(nth(&self.base, part + 1))?));
        }
        let most = buf.len().min(usize::try_from(self.size - offset).unwrap_or(usize::MAX));
        let n = self.open.as_ref().expect("just opened").1.write_at(&buf[..most], offset)?;
        self.at += n as u64;
        self.len = self.len.max(self.at);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Volumes {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.at = match to {
            SeekFrom::Start(at) => at,
            SeekFrom::Current(by) => self.at.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?,
            SeekFrom::End(by) => self.len.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?,
        };
        Ok(self.at)
    }
}

/// Compressors work on after the last byte is read. This ends that too.
pub(super) struct Stoppable<'a>(BufWriter<Volumes>, &'a Cancel);

pub(super) fn out<'a>(base: &Path, size: u64, cancel: &'a Cancel) -> Result<Stoppable<'a>> {
    let volumes = Volumes { base: base.into(), size, at: 0, len: 0, count: 0, open: None };
    Ok(Stoppable(BufWriter::with_capacity(256 << 10, volumes), cancel))
}

impl Stoppable<'_> {
    pub fn finish(mut self) -> Result<usize> {
        self.0.flush()?;
        Ok(self.0.get_ref().count)
    }
}

impl Write for Stoppable<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.1.is_cancelled() { Err(cancelled()) } else { self.0.write(buf) }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Seek for Stoppable<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }

    // The default asks by seeking, and that empties the buffer every time.
    fn stream_position(&mut self) -> io::Result<u64> {
        self.0.stream_position()
    }
}

/// The compression around a tar, or around a single file.
pub(super) enum Squeezer<'a> {
    None(Stoppable<'a>),
    Pieces(Pieces<Stoppable<'a>>),
    Xz(Box<lzma_rust2::XzWriterMt<Stoppable<'a>>>),
    Zst(zstd::Encoder<'static, Stoppable<'a>>),
}

impl<'a> Squeezer<'a> {
    pub fn new(out: Stoppable<'a>, packing: Packing, level: Level, cancel: &Cancel) -> Result<Self> {
        let preset = [1, 6, 9][level as usize];
        Ok(match packing {
            Packing::None => Squeezer::None(out),
            Packing::Gz => Squeezer::Pieces(Pieces::new(out, Way::Gz, preset)?),
            Packing::Bz2 => Squeezer::Pieces(Pieces::new(out, Way::Bz2, preset)?),
            Packing::Xz => {
                let mut options = lzma_rust2::XzOptions::with_preset(preset);
                options.set_block_size(NonZeroU64::new(u64::from(options.lzma_options.dict_size) * 3));
                let mut packed = lzma_rust2::XzWriterMt::new(out, options, lzma_threads(preset))?;
                packed.set_cancellation(cancel.0.clone())?;
                Squeezer::Xz(Box::new(packed))
            }
            Packing::Zst => {
                let mut packed = zstd::Encoder::new(out, [3, 9, 19][level as usize])?;
                packed.multithread(rarchive::threads() as u32)?;
                Squeezer::Zst(packed)
            }
            _ => bail!(t!("This kind of archive can only be read")),
        })
    }

    pub fn finish(self) -> Result<Stoppable<'a>> {
        Ok(match self {
            Squeezer::None(out) => out,
            Squeezer::Pieces(w) => w.finish()?.0,
            Squeezer::Xz(w) => w.finish()?,
            Squeezer::Zst(w) => w.finish()?,
        })
    }
}

impl Write for Squeezer<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Squeezer::None(w) => w.write(buf),
            Squeezer::Pieces(w) => w.write(buf),
            Squeezer::Xz(w) => w.write(buf),
            Squeezer::Zst(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Squeezer::None(w) => w.flush(),
            Squeezer::Pieces(w) => w.flush(),
            Squeezer::Xz(w) => w.flush(),
            Squeezer::Zst(w) => w.flush(),
        }
    }
}

pub(super) fn write_tar<W: Write>(out: W, items: &[Item], meter: &Meter) -> Result<W> {
    let mut tar = tar::Builder::new(out);
    for item in items {
        let mut header = tar::Header::new_gnu();
        header.set_metadata(&item.meta);
        header.set_mode(item.mode & 0o7777);
        // Who owned the files here means nothing on the next machine.
        header.set_uid(0);
        header.set_gid(0);
        if item.meta.is_symlink() {
            tar.append_link(&mut header, &item.name, std::fs::read_link(&item.path)?)?;
        } else if item.meta.is_dir() {
            tar.append_data(&mut header, &item.name, io::empty())?;
        } else {
            tar.append_data(&mut header, &item.name, Source::new(item, meter))?;
        }
    }
    Ok(tar.into_inner()?)
}

/// Bytes packed in memory at once by the parallel zip path; bigger files are streamed.
const AT_ONCE: u64 = 64 << 20;

/// How the members of a zip are encrypted.
#[derive(Clone, Copy)]
pub(super) enum ZipLock {
    Aes(zip::AesMode),
    /// The weak one from the nineties, only for archives that have it already.
    Old,
}

pub(super) fn write_zip<W: Write + Seek>(zip: &mut zip::ZipWriter<W>, items: &[Item], level: Level, lock: Option<(&str, ZipLock)>, meter: &Meter) -> Result<()> {
    use zip::unstable::write::FileOptionsExt;
    use zip::write::{ExtendedFileOptions, FileOptions};
    let options = |item: &Item| -> Result<FileOptions<'_, '_, ExtendedFileOptions>> {
        let mut o = FileOptions::<ExtendedFileOptions>::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some([1, 6, 9][level as usize]))
            .unix_permissions(item.mode & 0o777)
            .last_modified_time(dos_time(item.meta.mtime()));
        if let Ok(t) = u32::try_from(item.meta.mtime()) {
            o = o.with_extended_timestamp(Some(t), None, None)?;
        }
        Ok(match lock {
            Some((p, ZipLock::Aes(mode))) => o.with_aes_encryption(mode, p),
            Some((p, ZipLock::Old)) => o.with_deprecated_encryption(p.as_bytes())?,
            None => o,
        })
    };
    let mut rest = items;
    while let Some(first) = rest.first() {
        if meter.cancel.is_cancelled() {
            bail!(Stopped);
        }
        if first.meta.is_dir() {
            zip.add_directory(first.text(), options(first)?)?;
        } else if first.meta.is_symlink() {
            zip.add_symlink(first.text(), std::fs::read_link(&first.path)?.to_string_lossy(), options(first)?)?;
        } else {
            // A run of small files is packed on every core, each in a zip of its own, and copied over in order.
            let mut bytes = 0;
            let run = rest.iter().take_while(|i| i.meta.is_file() && { bytes += i.meta.len(); bytes <= AT_ONCE }).count();
            if run < 2 {
                zip.start_file(first.text(), options(first)?.large_file(first.meta.len() >= u32::MAX as u64))?;
                io::copy(&mut Source::new(first, meter), zip)?;
            } else {
                let pack = |i: &Item| {
                    let mut one = zip::ZipWriter::new(io::Cursor::new(vec![]));
                    one.start_file(i.text(), options(i)?)?;
                    io::copy(&mut Source::new(i, meter), &mut one)?;
                    Ok(zip::ZipArchive::new(one.finish()?)?)
                };
                for mut one in cores::pool().install(|| rest[..run].par_iter().map(pack).collect::<Result<Vec<_>>>())? {
                    zip.raw_copy_file(one.by_index_raw(0)?)?;
                }
                rest = &rest[run..];
                continue;
            }
        }
        rest = &rest[1..];
    }
    Ok(())
}

/// The same as the number that stands in a zip.
pub(super) fn dos(secs: i64) -> u32 {
    let t = dos_time(secs);
    u32::from(t.datepart()) << 16 | u32::from(t.timepart())
}

/// Local time in the two-second steps zip uses. The exact time goes in an extra field.
pub(crate) fn dos_time(secs: i64) -> zip::DateTime {
    // SAFETY: localtime_r fills in the tm it is given.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    };
    let part = |n: i32| u8::try_from(n).unwrap_or(0);
    let year = u16::try_from(tm.tm_year + 1900).unwrap_or(0);
    zip::DateTime::from_date_and_time(year, part(tm.tm_mon + 1), part(tm.tm_mday), part(tm.tm_hour), part(tm.tm_min), part(tm.tm_sec)).unwrap_or_default()
}

/// Rounds for making a key out of a password, as a power of two: as many as 7-Zip itself does.
/// The crate's own 256 would make guessing passwords cheap.
pub(super) const ROUNDS: u8 = 19;

pub(super) struct SevenZ<'a, W: Write + Seek> {
    pub writer: sevenz_rust2::ArchiveWriter<W>,
    level: u32,
    aes: Option<sevenz_rust2::encoder_options::AesEncoderOptions>,
    /// Bytes of files that compress together in a block, so that one of them opens without unpacking everything.
    together: u64,
    cancel: &'a Cancel,
}

/// Whether a file's contents are compressed as they are. Small ones are not worth the look.
fn already_packed(item: &Item) -> bool {
    const LOOK: usize = 16 << 10;
    let len = item.meta.len();
    if !item.meta.is_file() || len < 64 << 10 {
        return false;
    }
    let Ok(file) = File::open(&item.path) else { return false };
    [0, len / 3, len / 3 * 2, len - LOOK as u64].iter().all(|&at| {
        let mut bytes = vec![0; LOOK];
        file.read_exact_at(&mut bytes, at).is_ok() && cores::hopeless(&bytes)
    })
}

impl<'a, W: Write + Seek> SevenZ<'a, W> {
    /// `lock`: the password, whether it hides the names too, and the rounds.
    pub fn new(out: W, level: Level, lock: Option<(&str, bool, u8)>, cancel: &'a Cancel) -> Result<Self> {
        let mut writer = sevenz_rust2::ArchiveWriter::new(out)?;
        writer.set_encrypt_header(lock.is_some_and(|l| l.1));
        let aes = lock.map(|(password, _, rounds)| {
            let mut aes = sevenz_rust2::encoder_options::AesEncoderOptions::new(password.into());
            aes.num_cycles_power = rounds;
            aes
        });
        Ok(SevenZ { writer, level: [1, 5, 9][level as usize], aes, together: 256 << 20, cancel })
    }

    /// Compression for the next block, or none. Each block gets a start value of its own, or equal beginnings would show.
    fn next_block(&mut self, packed: bool) {
        use sevenz_rust2::{EncoderConfiguration, EncoderMethod, encoder_options as options};
        let mut methods = vec![];
        if let Some(aes) = &mut self.aes {
            aes.iv = options::AesEncoderOptions::new("".into()).iv;
            methods.push(aes.clone().into());
        }
        if packed {
            let threads = lzma_threads(self.level);
            let dictionary = u64::from(lzma_rust2::LzmaOptions::with_preset(self.level).dict_size);
            let mut lzma = if threads > 1 { options::Lzma2Options::from_level_mt(self.level, threads, dictionary * 3) } else { options::Lzma2Options::from_level(self.level) };
            lzma.set_cancellation(self.cancel.0.clone());
            methods.push(EncoderConfiguration::new(EncoderMethod::LZMA2).with_options(lzma.into()));
        } else {
            methods.push(EncoderMethod::COPY.into());
        }
        self.writer.set_content_methods(methods);
    }

    /// One block of files that lie, and compress, together.
    pub fn block<R: Read>(&mut self, entries: Vec<sevenz_rust2::ArchiveEntry>, from: Vec<R>, packed: bool) -> Result<()> {
        self.next_block(packed);
        self.writer.push_archive_entries(entries, from.into_iter().map(sevenz_rust2::SourceReader::new).collect())?;
        Ok(())
    }

    pub fn push(&mut self, items: &[Item], meter: &Meter) -> Result<()> {
        use sevenz_rust2::ArchiveEntry;
        let entry = |item: &Item| {
            let mut e = if item.meta.is_dir() { ArchiveEntry::new_directory(&item.text()) } else { ArchiveEntry::new_file(&item.text()) };
            if let Ok(t) = item.meta.modified().map_err(drop).and_then(|t| t.try_into().map_err(drop)) {
                e.last_modified_date = t;
                e.has_last_modified_date = true;
            }
            e.has_windows_attributes = true;
            e.windows_attributes = if item.meta.is_dir() { 0x10 } else { 0x20 } | 0x8000 | (item.mode & 0xffff) << 16;
            e
        };
        let (data, bare): (Vec<&Item>, Vec<&Item>) = items.iter().partition(|i| i.meta.is_symlink() || (i.meta.is_file() && i.meta.len() > 0));
        for item in bare {
            self.writer.push_archive_entry::<&[u8]>(entry(item), None)?;
        }
        // Films and photos are packed already. Trying again takes minutes and gains nothing worth them.
        let packable: Vec<bool> = if self.level == 9 { vec![true; data.len()] } else { cores::pool().install(|| data.par_iter().map(|i| !already_packed(i)).collect()) };
        for packed in [true, false] {
            let data: Vec<&Item> = data.iter().zip(&packable).filter(|(_, p)| **p == packed).map(|(i, _)| *i).collect();
            let mut rest = &data[..];
            while !rest.is_empty() {
                if self.cancel.is_cancelled() {
                    bail!(Stopped);
                }
                let mut bytes = 0;
                let run = rest.iter().take_while(|i| { bytes += i.meta.len(); bytes <= self.together }).count().max(1);
                let readers = rest[..run].iter().map(|i| -> Result<Box<dyn Read>> {
                    Ok(if i.meta.is_symlink() { Box::new(io::Cursor::new(std::fs::read_link(&i.path)?.into_os_string().into_vec())) } else { Box::new(Source::new(i, meter)) })
                });
                self.block(rest[..run].iter().map(|i| entry(i)).collect(), readers.collect::<Result<_>>()?, packed)?;
                rest = &rest[run..];
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        self.next_block(true);
        Ok(self.writer.finish()?)
    }
}

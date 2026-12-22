//! Making archives, and changing zips. The result is written under a hidden name and renamed at the end.

use super::*;
use rayon::prelude::*;
use std::fs::Metadata;
use std::io::{BufWriter, Write};
use std::num::NonZeroU64;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    TarGz,
    TarXz,
    TarZst,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::TarGz => "tar.gz",
            Format::TarXz => "tar.xz",
            Format::TarZst => "tar.zst",
        }
    }

    pub fn can_encrypt(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    Fast,
    #[default]
    Normal,
    Small,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub format: Format,
    pub level: Level,
    /// zip and 7z only. A 7z hides its file names too.
    pub password: Option<String>,
}

struct Item {
    path: PathBuf,
    /// The path inside the archive.
    name: PathBuf,
    meta: Metadata,
}

impl Item {
    /// zip and 7z keep names as text.
    fn text(&self) -> String {
        self.name.to_string_lossy().into_owned()
    }
}

/// Everything below `sources`, folders before what is in them. Links are kept as links; sockets and devices are left out.
fn collect(sources: &[PathBuf], into: &Path, cancel: &Cancel) -> Result<Vec<Item>> {
    let mut items = vec![];
    let mut used = std::collections::HashSet::new();
    let mut todo = vec![];
    for source in sources.iter().rev() {
        let name = source.file_name().with_context(|| format!("{} can't be put in an archive", source.display()))?;
        // Files picked from a search can share a name.
        let name = (1..).map(|n| numbered(name, n, false)).find(|n| used.insert(n.clone())).expect("some number is free");
        todo.push((source.clone(), into.join(name)));
    }
    while let Some((path, name)) = todo.pop() {
        if cancel.is_cancelled() {
            bail!(Stopped);
        }
        let meta = path.symlink_metadata().with_context(|| format!("Could not read {}", path.display()))?;
        let kind = meta.file_type();
        if kind.is_dir() {
            let mut inside = std::fs::read_dir(&path).and_then(|d| d.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()).with_context(|| format!("Could not read {}", path.display()))?;
            inside.sort_unstable_by(|a, b| b.cmp(a));
            todo.extend(inside.into_iter().map(|n| (path.join(&n), name.join(n))));
        }
        if kind.is_dir() || kind.is_file() || kind.is_symlink() {
            items.push(Item { path, name, meta });
        }
    }
    Ok(items)
}

fn total(items: &[Item]) -> u64 {
    items.iter().filter(|i| i.meta.is_file()).map(|i| i.meta.len()).sum()
}

/// Reads exactly what the header promised, so a file that changes meanwhile can't break the archive.
struct Source<'a> {
    file: Option<File>,
    path: &'a Path,
    left: u64,
    meter: &'a Meter<'a>,
}

impl<'a> Source<'a> {
    fn new(item: &'a Item, meter: &'a Meter<'a>) -> Self {
        Source { file: None, path: &item.path, left: item.meta.len(), meter }
    }
}

impl Read for Source<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let about = |e: io::Error| io::Error::other(format!("Could not read {}: {e}", self.path.display()));
        // Opened on the first read: a 7z block lists thousands of files at once.
        if self.file.is_none() {
            self.file = Some(File::open(self.path).map_err(about)?);
        }
        let most = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.file.as_mut().expect("just opened").read(&mut buf[..most]).map_err(about)?;
        if n == 0 {
            return Err(io::Error::other(format!("{} changed while it was being read. Try again.", self.path.display())));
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
    let free = std::fs::read_to_string("/proc/meminfo").ok().and_then(|t| {
        t.lines().find_map(|l| l.strip_prefix("MemAvailable:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok())
    });
    let room = free.map_or(1 << 30, |kb| kb * 1024) / 2 / (dictionary * 18);
    (rarchive::threads() as u64).min(room).max(1) as u32
}

/// Packs `sources` into the new file `to`. A name that is taken meanwhile becomes "name (2)";
/// the path that was written is returned.
pub fn create(to: &Path, sources: &[PathBuf], how: &Options, cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let (dir, name) = (to.parent().context("Pick a folder for the archive")?, to.file_name().context("Give the archive a name")?);
    if how.password.is_some() && !how.format.can_encrypt() {
        bail!("Only zip and 7z archives can have a password");
    }
    let items = collect(sources, Path::new(""), cancel)?;
    let scratch = Scratch::new(dir)?;
    let part = scratch.0.join("part");
    let written = write(&part, &items, how, &Meter::new(total(&items), cancel, tell));
    // Whatever a compressor makes of being stopped, this is what happened.
    if cancel.is_cancelled() {
        bail!(Stopped);
    }
    written?;
    place(&part, dir, name)
}

fn write(part: &Path, items: &[Item], how: &Options, meter: &Meter) -> Result<()> {
    let out = Stoppable(BufWriter::with_capacity(256 << 10, File::create_new(part)?), meter.cancel);
    match how.format {
        Format::Zip => {
            let mut zip = zip::ZipWriter::new(out).set_auto_large_file();
            write_zip(&mut zip, items, how.level, how.password.as_deref(), meter)?;
            zip.finish()?.flush()?;
        }
        Format::SevenZ => write_7z(out, items, how, meter)?.flush()?,
        Format::TarGz => {
            let level = [1, 6, 9][how.level as usize];
            write_tar(flate2::write::GzEncoder::new(out, flate2::Compression::new(level)), items, meter)?.finish()?.flush()?;
        }
        Format::TarXz => {
            let level = [1, 6, 9][how.level as usize];
            let mut options = lzma_rust2::XzOptions::with_preset(level);
            options.set_block_size(NonZeroU64::new(u64::from(options.lzma_options.dict_size) * 3));
            let mut packed = lzma_rust2::XzWriterMt::new(out, options, lzma_threads(level))?;
            packed.set_cancellation(meter.cancel.0.clone())?;
            write_tar(packed, items, meter)?.finish()?.flush()?;
        }
        Format::TarZst => {
            let mut packed = zstd::Encoder::new(out, [3, 9, 19][how.level as usize])?;
            packed.multithread(rarchive::threads() as u32)?;
            write_tar(packed, items, meter)?.finish()?.flush()?;
        }
    }
    Ok(())
}

/// Compressors work on after the last byte is read. This ends that too.
struct Stoppable<'a>(BufWriter<File>, &'a Cancel);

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
}

fn write_tar<W: Write>(out: W, items: &[Item], meter: &Meter) -> Result<W> {
    let mut tar = tar::Builder::new(out);
    for item in items {
        let mut header = tar::Header::new_gnu();
        header.set_metadata(&item.meta);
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

fn write_zip<W: Write + Seek>(zip: &mut zip::ZipWriter<W>, items: &[Item], level: Level, password: Option<&str>, meter: &Meter) -> Result<()> {
    use zip::write::{ExtendedFileOptions, FileOptions, ZipFileBuilder};
    let options = |item: &Item| -> Result<FileOptions<'_, '_, ExtendedFileOptions>> {
        let mut o = FileOptions::<ExtendedFileOptions>::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some([1, 6, 9][level as usize]))
            .unix_permissions(item.meta.mode() & 0o777)
            .last_modified_time(dos_time(item.meta.mtime()));
        if let Ok(t) = u32::try_from(item.meta.mtime()) {
            o = o.with_extended_timestamp(Some(t), None, None)?;
        }
        Ok(match password {
            Some(p) => o.with_aes_encryption(zip::AesMode::Aes256, p),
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
            // A run of small files is compressed on every core, then written in order.
            let mut bytes = 0;
            let run = rest.iter().take_while(|i| i.meta.is_file() && { bytes += i.meta.len(); bytes <= AT_ONCE }).count();
            if password.is_some() || run < 2 {
                zip.start_file(first.text(), options(first)?.large_file(first.meta.len() >= u32::MAX as u64))?;
                io::copy(&mut Source::new(first, meter), zip)?;
            } else {
                let packed = rest[..run].par_iter().map(|i| {
                    let mut one = ZipFileBuilder::new(i.text(), options(i)?)?;
                    io::copy(&mut Source::new(i, meter), &mut one)?;
                    Ok(one.finish()?)
                });
                for one in packed.collect::<Result<Vec<_>>>()? {
                    zip.add_prepared_file(one)?;
                }
                rest = &rest[run..];
                continue;
            }
        }
        rest = &rest[1..];
    }
    Ok(())
}

/// Local time in the two-second steps zip uses. The exact time goes in an extra field.
fn dos_time(secs: i64) -> zip::DateTime {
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

fn write_7z<W: Write + Seek>(out: W, items: &[Item], how: &Options, meter: &Meter) -> Result<W> {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod, SourceReader, encoder_options as options};
    let level = [1, 5, 9][how.level as usize];
    let threads = lzma_threads(level);
    let mut writer = ArchiveWriter::new(out)?;
    let dictionary = u64::from(lzma_rust2::LzmaOptions::with_preset(level).dict_size);
    let mut lzma = if threads > 1 { options::Lzma2Options::from_level_mt(level, threads, dictionary * 3) } else { options::Lzma2Options::from_level(level) };
    lzma.set_cancellation(meter.cancel.0.clone());
    let mut methods = vec![];
    if let Some(p) = &how.password {
        let mut aes = options::AesEncoderOptions::new(p.as_str().into());
        // As many rounds as 7-Zip itself; the crate's 256 would make guessing passwords cheap.
        aes.num_cycles_power = 19;
        methods.push(aes.into());
        writer.set_encrypt_header(true);
    }
    methods.push(sevenz_rust2::EncoderConfiguration::new(EncoderMethod::LZMA2).with_options(lzma.into()));
    writer.set_content_methods(methods);

    let entry = |item: &Item| {
        let mut e = if item.meta.is_dir() { ArchiveEntry::new_directory(&item.text()) } else { ArchiveEntry::new_file(&item.text()) };
        if let Ok(t) = item.meta.modified().map_err(drop).and_then(|t| t.try_into().map_err(drop)) {
            e.last_modified_date = t;
            e.has_last_modified_date = true;
        }
        e.has_windows_attributes = true;
        e.windows_attributes = if item.meta.is_dir() { 0x10 } else { 0x20 } | 0x8000 | (item.meta.mode() & 0xffff) << 16;
        e
    };
    // Files compress together in blocks of up to 256 MB, so one of them opens without unpacking everything.
    const BLOCK: u64 = 256 << 20;
    let (data, bare): (Vec<&Item>, Vec<&Item>) = items.iter().partition(|i| i.meta.is_symlink() || (i.meta.is_file() && i.meta.len() > 0));
    for item in bare {
        writer.push_archive_entry::<&[u8]>(entry(item), None)?;
    }
    let mut rest = &data[..];
    while !rest.is_empty() {
        let mut bytes = 0;
        let run = rest.iter().take_while(|i| { bytes += i.meta.len(); bytes <= BLOCK }).count().max(1);
        let readers = rest[..run].iter().map(|i| {
            let from: Box<dyn Read> = if i.meta.is_symlink() { Box::new(io::Cursor::new(std::fs::read_link(&i.path)?.into_os_string().into_vec())) } else { Box::new(Source::new(i, meter)) };
            Ok(SourceReader::new(from))
        });
        writer.push_archive_entries(rest[..run].iter().map(|i| entry(i)).collect(), readers.collect::<Result<_>>()?)?;
        rest = &rest[run..];
    }
    Ok(writer.finish()?)
}

/// Puts `sources` into the folder `into` of a zip. Fails when a name is already there.
pub fn add(file: &Path, sources: &[PathBuf], into: &Path, cancel: &Cancel, tell: OnProgress) -> Result<()> {
    let there: Vec<OsString> = entries(file, into)?.into_iter().map(|e| e.name).collect();
    if let Some(name) = sources.iter().filter_map(|s| s.file_name()).find(|n| there.iter().any(|t| t == n)) {
        bail!("{} is already in this archive", name.to_string_lossy());
    }
    let items = collect(sources, into, cancel)?;
    let meter = Meter::new(total(&items), cancel, tell);
    rewrite(file, cancel, |_| true, |zip| write_zip(zip, &items, Level::Normal, password(file).as_deref(), &meter))
}

/// Takes members out of a zip, folders with everything in them.
pub fn remove(file: &Path, members: &[PathBuf], cancel: &Cancel) -> Result<()> {
    rewrite(file, cancel, |path| !members.iter().any(|m| path.starts_with(m)), |_| Ok(()))
}

type ZipOut = zip::ZipWriter<BufWriter<File>>;

/// Copies a zip without unpacking it, then swaps it in whole.
fn rewrite(file: &Path, cancel: &Cancel, keep: impl Fn(&Path) -> bool, more: impl FnOnce(&mut ZipOut) -> Result<()>) -> Result<()> {
    let from = File::open(file)?;
    let mut magic = [0; 2];
    (&from).read_exact(&mut magic)?;
    if &magic != b"PK" {
        bail!("Only zip archives can be changed. Extract this one and compress it again.");
    }
    let meta = from.metadata()?;
    let mut old = zip::ZipArchive::new(BufReader::new(from))?;
    let scratch = Scratch::new(file.parent().context("The archive has no folder")?)?;
    let part = scratch.0.join("part");
    let mut new = zip::ZipWriter::new(BufWriter::new(File::create_new(&part)?)).set_auto_large_file();
    new.set_raw_comment(old.comment().into())?;
    for i in 0..old.len() {
        if cancel.is_cancelled() {
            bail!(Stopped);
        }
        let member = old.by_index_raw(i)?;
        if clean(member.name_raw()).is_none_or(|p| keep(&p)) {
            new.raw_copy_file(member)?;
        }
    }
    more(&mut new)?;
    let out = new.finish()?.into_inner().map_err(|e| e.into_error())?;
    out.set_permissions(PermissionsExt::from_mode(meta.mode() & 0o777))?;
    out.sync_all()?;
    if std::fs::metadata(file)?.modified()? != meta.modified()? {
        bail!("The archive changed while it was being updated. Try again.");
    }
    std::fs::rename(&part, file)?;
    Ok(())
}

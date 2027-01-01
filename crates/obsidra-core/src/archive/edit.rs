//! Changing archives. The new archive is written beside the old one and read back; only then does
//! it take the old one's place, and the old one goes to the trash. What did not change is copied as it is packed.

use crate::t;
use super::extract::whole;
use super::create::{self, Item, SevenZ, Squeezer, ZipLock};
use super::*;
use crate::ops::{self, Control, Step, sys};
use sevenz_rust2::Password;
use std::collections::HashSet;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::mpsc::{Receiver, sync_channel};

/// What a new file does when its name is taken in the archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
    Refuse,
    /// Files are replaced, folders are merged.
    Replace,
    /// The new one becomes "name (2)".
    KeepBoth,
}

/// Paths are inside the archive, except for `sources` and `with`.
#[derive(Clone, Debug)]
pub enum Change {
    Add { sources: Vec<PathBuf>, into: PathBuf, clash: Clash },
    Remove(Vec<PathBuf>),
    /// Old and new full paths. Folders take along what is in them.
    Rename(Vec<(PathBuf, PathBuf)>),
    NewFolder(PathBuf),
    /// New contents for one file, which keeps its name and permissions.
    Update { member: PathBuf, with: PathBuf },
}

/// By name only: whether it is worth offering to change this archive. `change` has the last word.
pub fn may_change(file: &Path) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    ends(&name, &["zip", "7z", "jar", "war", "ear", "whl", "nupkg", "vsix", "cbz", "cb7", "cbt", "epub", "docx", "xlsx", "pptx", "odt", "ods", "odp", "odg", "kra", "ora", "tar", "gz", "bz2", "xz", "zst", "tgz", "tbz", "tbz2", "txz", "tzst"])
}

/// Whether the archive has something at this path. False when it can't be read either.
pub fn holds(file: &Path, inner: &Path) -> bool {
    index(file, &Cancel::default()).is_ok_and(|i| i.row(inner).is_some())
}

/// Which of these names the folder `into` of the archive already has.
pub fn clashes(file: &Path, sources: &[PathBuf], into: &Path) -> Result<Vec<OsString>> {
    let there: HashSet<OsString> = entries(file, into)?.into_iter().map(|e| e.name).collect();
    Ok(sources.iter().filter_map(|s| s.file_name()).filter(|n| there.contains(*n)).map(Into::into).collect())
}

/// What happens to the members that are there already.
#[derive(Default)]
struct Plan {
    drop: HashSet<PathBuf>,
    moves: Vec<(PathBuf, PathBuf)>,
}

impl Plan {
    /// Where a member goes: None when it is taken out.
    fn fate(&self, path: &Path) -> Option<PathBuf> {
        if !self.drop.is_empty() && path.ancestors().any(|p| self.drop.contains(p)) {
            return None;
        }
        for (from, to) in &self.moves {
            if let Ok(rest) = path.strip_prefix(from) {
                // Joining nothing would add a slash.
                return Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) });
            }
        }
        Some(path.into())
    }

    /// The same for a name as it is written in the archive. Names that are not safe paths stay as they are.
    fn renamed(&self, name: &str) -> Option<String> {
        let Some(path) = clean(name.as_bytes()) else { return Some(name.into()) };
        let new = self.fate(&path)?;
        Some(if new == path { name.into() } else { format!("{}{}", new.to_string_lossy(), if name.ends_with('/') { "/" } else { "" }) })
    }
}

/// Makes one change and returns the steps that undo it. The archive is as it was until the very end.
pub fn change(file: &Path, change: &Change, cancel: &Cancel, tell: OnProgress) -> Result<Vec<Step>> {
    // One at a time: a second change has to see what the first one made.
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());

    let password = password(file);
    // A link stays a link: what it points to is replaced.
    let real = file.canonicalize().with_context(|| t!("Could not open {file}", file = file.display()))?;
    let file = real.as_path();
    let (family, before) = (family(file)?, std::fs::metadata(file)?);
    refuse(file, family, password.as_deref())?;
    let index = Index::read(file, password.as_deref(), &Cancel::default())?;
    let scratch = Scratch::new(file.parent().context(t!("The archive has no folder"))?)?;
    let (plan, items) = plan(&index, change, family, &scratch, cancel)?;

    let (packed, added) = (before.len(), create::total(&items));
    if packed.saturating_add(added).saturating_add(extract::KEEP_FREE) > extract::free_space(&scratch.0)? {
        bail!(t!("There is not enough free space to write the changed archive. It is written anew before the old one goes."));
    }
    let meter = Meter::new(packed + added, cancel, tell);
    let part = scratch.0.join("part");
    let out = create::out(&part, u64::MAX, cancel)?;
    let secret = password.as_deref();
    let written = cores::aside(|| match family {
        Family::Packed if starts_with(file, b"7z\xbc\xaf\x27\x1c") => edit_7z(file, out, &plan, &items, secret, &meter),
        Family::Packed => edit_zip(file, out, &plan, &items, secret, &meter).map(|()| HashSet::new()),
        Family::Tar(packing) => edit_tar(file, packing, out, &plan, &items, &meter).map(|()| HashSet::new()),
        Family::Single(packing) => edit_single(packing, out, &items, &meter).map(|()| HashSet::new()),
        Family::Outside => unreachable!("refused above"),
    });
    if cancel.is_cancelled() {
        bail!(Stopped);
    }
    let mut fresh = written?;
    let part = create::nth(&part, 1);
    if !matches!(family, Family::Single(_)) {
        fresh.extend(items.iter().map(|i| i.name.clone()));
        verify(file, &part, &plan, &items, &fresh, secret, cancel).context(t!("The changed archive did not pass its check, so the old one was kept"))?;
    }
    put_in_place(&part, file, &before)
}

/// Kinds that can't be written, or not without losing something.
fn refuse(file: &Path, family: Family, password: Option<&str>) -> Result<()> {
    if is_rar(file) {
        bail!(t!("Rar archives can only be read. Convert it to zip or 7z to change it."));
    }
    if matches!(family, Family::Tar(p) | Family::Single(p) if !p.can_be_written()) || family == Family::Outside {
        bail!(t!("This kind of archive can only be read. Convert it to zip or 7z to change it."));
    }
    if file.extension().is_some_and(|e| e.len() >= 3 && e.as_bytes().iter().all(u8::is_ascii_digit)) {
        bail!(t!("This archive is split into parts. Extract it and compress it again to change it."));
    }
    if family == Family::Packed && !starts_with(file, b"PK") && !starts_with(file, b"7z\xbc\xaf\x27\x1c") {
        // Or it is no archive at all, and the reader says that better.
        Index::read(file, password, &Cancel::default())?;
        bail!(t!("This archive has a program in front of it, which would stop working. Extract it and compress it again."));
    }
    Ok(())
}

fn starts_with(file: &Path, magic: &[u8]) -> bool {
    let mut head = vec![0; magic.len()];
    File::open(file).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == magic
}

fn plan(index: &Index, change: &Change, family: Family, scratch: &Scratch, cancel: &Cancel) -> Result<(Plan, Vec<Item>)> {
    let mut plan = Plan::default();
    let kind = |path: &Path| index.row(path).map(|e| e.is_dir() && !e.is_link);
    let must = |path: &Path| kind(path).with_context(|| t!("“{path}” is no longer in the archive", path = path.display()));
    let taken = |path: &Path| anyhow::anyhow!(t!("“{name}” is already in this archive", name = path.file_name().unwrap_or_default().to_string_lossy()));
    let is_folder = |path: &Path| if index.folders.contains_key(path) { Ok(()) } else { Err(anyhow::anyhow!(t!("There is no folder {path} in this archive", path = path.display()))) };
    if matches!(family, Family::Single(_)) && !matches!(change, Change::Update { .. }) {
        bail!(t!("This is one compressed file, not an archive of several. Extract it and make a zip or 7z to add more."));
    }
    let mut items = vec![];
    match change {
        Change::Remove(paths) => {
            for path in paths {
                must(path)?;
                plan.drop.insert(path.clone());
            }
        }
        Change::Rename(pairs) => {
            for (from, to) in pairs {
                must(from)?;
                let to = clean(to.as_os_str().as_bytes()).filter(|t| t == to).context(t!("That name can't be used"))?;
                is_folder(to.parent().expect("clean paths have a name"))?;
                if to.starts_with(from) && to != *from {
                    bail!(t!("A folder can not be put inside itself."));
                }
                // Two that swap their names are fine.
                let in_the_way = kind(&to).is_some() && !pairs.iter().any(|(other, _)| *other == to);
                if in_the_way || plan.moves.iter().any(|(_, t)| *t == to) {
                    return Err(taken(&to));
                }
                plan.moves.push((from.clone(), to));
            }
        }
        Change::NewFolder(path) => {
            let path = clean(path.as_os_str().as_bytes()).filter(|p| p == path).context(t!("That name can't be used"))?;
            is_folder(path.parent().expect("clean paths have a name"))?;
            if kind(&path).is_some() {
                return Err(taken(&path));
            }
            // A real folder, so it gets the permissions new folders have.
            let real = scratch.0.join("new");
            std::fs::create_dir(&real)?;
            let meta = std::fs::metadata(&real)?;
            items.push(Item { path: real, name: path, mode: meta.mode(), meta });
        }
        Change::Update { member, with } => {
            if must(member)? {
                bail!(t!("“{path}” is a folder", path = member.display()));
            }
            let meta = std::fs::metadata(with).with_context(|| t!("Could not read {path}", path = with.display()))?;
            let mode = libc::S_IFREG | index.row(member).map_or(0o644, |e| e.mode & 0o777);
            plan.drop.insert(member.clone());
            items.push(Item { path: with.clone(), name: member.clone(), meta, mode });
        }
        Change::Add { sources, into, clash } => {
            is_folder(into)?;
            items = create::collect(sources, into, &[], cancel)?;
            let tops: Vec<PathBuf> = items.iter().map(|i| i.name.clone()).filter(|n| n.parent() == Some(into) && kind(n).is_some()).collect();
            match clash {
                Clash::Refuse => {
                    if let Some(top) = tops.first() {
                        return Err(taken(top));
                    }
                }
                Clash::KeepBoth => {
                    let mut used: HashSet<PathBuf> = items.iter().map(|i| i.name.clone()).collect();
                    for top in tops {
                        let is_dir = items.iter().any(|i| i.name == top && i.meta.is_dir());
                        let name = top.file_name().expect("has a name");
                        let free = (2..).map(|n| into.join(numbered(name, n, is_dir))).find(|p| kind(p).is_none() && !used.contains(p)).expect("some number is free");
                        used.insert(free.clone());
                        for item in &mut items {
                            if let Ok(rest) = item.name.strip_prefix(&top) {
                                item.name = if rest.as_os_str().is_empty() { free.clone() } else { free.join(rest) };
                            }
                        }
                    }
                }
                Clash::Replace => items.retain(|item| match kind(&item.name) {
                    // Two folders become one, and the one in the archive stays as it is.
                    Some(true) if item.meta.is_dir() => false,
                    Some(_) => {
                        plan.drop.insert(item.name.clone());
                        true
                    }
                    None => true,
                }),
            }
        }
    }
    Ok((plan, items))
}

// ---- zip

fn edit_zip(file: &Path, out: create::Stoppable, plan: &Plan, items: &[Item], password: Option<&str>, meter: &Meter) -> Result<()> {
    let known = open_with(file, password)?;
    if known.is_volume() {
        bail!(t!("This archive is split into parts. Extract it and compress it again to change it."));
    }
    let mut old = zip::ZipArchive::new(BufReader::new(File::open(file)?))?;
    // Names are read by rarchive everywhere else. The two must agree on which member is which.
    let names = known.entries();
    if names.len() != old.len() || (0..old.len()).any(|i| old.by_index_raw(i).is_ok_and(|m| m.name_raw() != names[i].raw_name)) {
        bail!(t!("Several files in this archive have the same name, and changing it would lose some of them. Extract it and compress it again."));
    }
    signed(file, &mut old)?;
    let mut new = zip::ZipWriter::new(out).set_auto_large_file();
    new.set_raw_comment(old.comment().into())?;
    let mut lock = None;
    for (i, name) in names.iter().enumerate() {
        if name.encrypted && !matches!(lock, Some(ZipLock::Aes(_))) {
            lock = Some(old.get_aes_verification_key_and_salt(i)?.map_or(ZipLock::Old, |info| ZipLock::Aes(info.aes_mode)));
        }
        let member = old.by_index_raw(i)?;
        let size = member.compressed_size();
        // Names in an old alphabet become UTF-8 on the way: half of each would leave both unreadable.
        let text = known.names.of(name);
        match plan.renamed(&text) {
            None => {}
            Some(to) if to == text && text == name.name => new.raw_copy_file(member)?,
            Some(to) => new.raw_copy_file_rename(member, to)?,
        }
        meter.add(size, || shown(&text))?;
    }
    let data = items.iter().any(|i| !i.meta.is_dir());
    let lock = match lock.filter(|_| data) {
        Some(lock) => {
            known.verify_password().map_err(explain)?;
            Some((password.ok_or(Locked::Needed)?, lock))
        }
        None => None,
    };
    create::write_zip(&mut new, items, Level::Normal, lock, meter)?;
    new.finish()?.finish()?;
    Ok(())
}

/// Signatures cover the archive as it is; a change would make them worthless without a word.
fn signed(file: &Path, zip: &mut zip::ZipArchive<BufReader<File>>) -> Result<()> {
    let why = t!("This archive is signed, and any change would break the signature. Extract it and compress it again.");
    let named = |n: &[u8]| {
        let name = String::from_utf8_lossy(n).to_uppercase();
        let in_meta = name.strip_prefix("META-INF/").is_some_and(|n| !n.contains('/') && [".SF", ".RSA", ".DSA", ".EC"].iter().any(|e| n.ends_with(e)));
        in_meta || name == "META-INF/DOCUMENTSIGNATURES.XML" || name.starts_with("_XMLSIGNATURES/")
    };
    if zip.file_names_raw().any(named) {
        bail!(why);
    }
    let first = (0..zip.len()).filter_map(|i| zip.by_index_raw(i).ok().map(|m| m.header_start())).min();
    if zip.offset() != 0 || first.is_some_and(|at| at != 0) {
        bail!(t!("This archive has a program in front of it, which would stop working. Extract it and compress it again."));
    }
    let (start, mut f) = (zip.central_directory_start(), File::open(file)?);
    let mut magic = [0; 16];
    // Android signs in a block between the files and their directory.
    if start >= 16 && f.seek(SeekFrom::Start(start - 16)).is_ok() && f.read_exact(&mut magic).is_ok() && &magic == b"APK Sig Block 42" {
        bail!(why);
    }
    // The format's own signature sits right behind the directory.
    f.seek(SeekFrom::Start(start))?;
    let mut rest = BufReader::new(f);
    let mut head = [0; 46];
    while rest.read_exact(&mut head[..4]).is_ok() && &head[..4] == b"PK\x01\x02" {
        rest.read_exact(&mut head[4..])?;
        let skip = [28, 30, 32].iter().map(|&at| i64::from(u16::from_le_bytes([head[at], head[at + 1]]))).sum();
        rest.seek_relative(skip)?;
    }
    if &head[..4] == b"PK\x05\x05" {
        bail!(why);
    }
    Ok(())
}

// ---- 7z

/// Returns the members that were packed again because something beside them in their block went.
fn edit_7z(file: &Path, out: create::Stoppable, plan: &Plan, items: &[Item], password: Option<&str>, meter: &Meter) -> Result<HashSet<PathBuf>> {
    // A hostile header can ask for a 4 GB dictionary.
    const MEMORY_KB: usize = 1 << 20;
    let hides_names = matches!(rarchive::Archive::open(file), Err(rarchive::Error::NeedPassword));
    let secret = password.map_or_else(Password::empty, Password::from);
    let mut source = BufReader::new(File::open(file)?);
    let old = sevenz_rust2::Archive::read_with_memory_limit(&mut source, &secret, MEMORY_KB)?;
    if old.files.iter().any(|e| e.is_anti_item) {
        bail!(t!("This is an update archive for 7-Zip. Obsidra can only read it."));
    }
    let rounds = old.blocks.iter().flat_map(|b| &b.coders).filter(|c| c.encoder_method_id() == sevenz_rust2::EncoderMethod::AES256_SHA256.id()).filter_map(|c| c.properties().first()).map(|p| p & 0x3f).max();
    let members = |block: usize| old.files.iter().zip(&old.stream_map.file_block_index).filter(move |(e, b)| e.has_stream && **b == Some(block)).map(|(e, _)| e);
    let stays = |e: &sevenz_rust2::ArchiveEntry| plan.renamed(&e.name).is_some();
    let again: HashSet<usize> = (0..old.blocks.len()).filter(|&b| members(b).any(stays) && !members(b).all(stays)).collect();

    let locked = rounds.is_some() || hides_names;
    let lock = match password {
        Some(p) if locked => Some((p, hides_names, rounds.unwrap_or(create::ROUNDS).max(create::ROUNDS))),
        None if locked && (!again.is_empty() || items.iter().any(|i| !i.meta.is_dir())) => bail!(Locked::Needed),
        _ => None,
    };
    if lock.is_some() {
        rarchive::Archive::open_with_password(file, password).and_then(|a| a.verify_password()).map_err(explain)?;
    }
    let mut new = SevenZ::new(out, Level::Normal, lock, meter.cancel)?;
    let mut fresh = HashSet::new();
    for block in 0..old.blocks.len() {
        if meter.cancel.is_cancelled() {
            bail!(Stopped);
        }
        let first = old.stream_map.block_first_pack_stream_index()[block];
        let size: u64 = old.pack_sizes()[first..].iter().take(old.blocks[block].packed_streams().len()).sum();
        if again.contains(&block) {
            let entries: Vec<_> = members(block).filter_map(|e| Some(sevenz_rust2::ArchiveEntry { name: plan.renamed(&e.name)?, ..e.clone() })).collect();
            fresh.extend(entries.iter().filter_map(|e| clean(e.name.as_bytes())));
            repack(file, &old, block, &secret, &stays, entries, &mut new)?;
        } else if members(block).any(stays) {
            new.writer.push_raw_block(&old, block, &mut source, |e| plan.renamed(&e.name).expect("all of them stay"))?;
        }
        meter.add(size, String::new)?;
    }
    for e in old.files.iter().filter(|e| !e.has_stream) {
        if let Some(name) = plan.renamed(&e.name) {
            new.writer.push_archive_entry::<&[u8]>(sevenz_rust2::ArchiveEntry { name, ..e.clone() }, None)?;
        }
    }
    new.push(items, meter)?;
    new.finish()?.finish()?;
    Ok(fresh)
}

/// Unpacks a block on another thread and packs what stays of it, without the contents touching the disk.
fn repack(file: &Path, old: &sevenz_rust2::Archive, block: usize, secret: &Password, stays: &(dyn Fn(&sevenz_rust2::ArchiveEntry) -> bool + Sync), entries: Vec<sevenz_rust2::ArchiveEntry>, new: &mut SevenZ<create::Stoppable>) -> Result<()> {
    std::thread::scope(|scope| {
        let (tx, rx) = sync_channel::<Vec<u8>>(8);
        let unpacking = scope.spawn(move || -> Result<()> {
            let mut from = BufReader::new(File::open(file)?);
            sevenz_rust2::BlockDecoder::new(1, block, old, secret, &mut from).for_each_entries(&mut |e, data| {
                if !e.has_stream || !stays(e) {
                    return Ok(true);
                }
                loop {
                    let mut chunk = vec![0; 128 << 10];
                    let n = data.read(&mut chunk)?;
                    chunk.truncate(n);
                    // Nobody listens any more once packing has failed. An empty chunk ends a file.
                    if tx.send(chunk).is_err() {
                        return Ok(false);
                    }
                    if n == 0 {
                        return Ok(true);
                    }
                }
            })?;
            Ok(())
        });
        let rx = Rc::new(rx);
        let pieces = entries.iter().map(|_| Piece { from: rx.clone(), now: io::Cursor::default(), over: false }).collect();
        drop(rx);
        let packed = new.block(entries, pieces, true);
        // Its reason comes first: the packing side only sees that the data stopped.
        unpacking.join().map_err(|_| anyhow::anyhow!(t!("Unpacking failed")))??;
        packed
    })
}

struct Piece {
    from: Rc<Receiver<Vec<u8>>>,
    now: io::Cursor<Vec<u8>>,
    over: bool,
}

impl Read for Piece {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.over {
            return Ok(0);
        }
        if self.now.position() == self.now.get_ref().len() as u64 {
            self.now = io::Cursor::new(self.from.recv().map_err(|_| io::ErrorKind::UnexpectedEof)?);
            self.over = self.now.get_ref().is_empty();
        }
        self.now.read(buf)
    }
}

// ---- tar

fn edit_tar(file: &Path, packing: Packing, out: create::Stoppable, plan: &Plan, items: &[Item], meter: &Meter) -> Result<()> {
    let mut from = unpack(file, packing, &meter.done)?;
    let mut to = Squeezer::new(out, packing, Level::Normal, meter.cancel)?;
    copy_tar(&mut *from, &mut to, plan, meter)?;
    create::write_tar(to, items, meter)?.finish()?.finish()?;
    Ok(())
}

/// The next 512 bytes; false at the end.
fn block(from: &mut dyn Read, into: &mut [u8; 512]) -> Result<bool> {
    let mut have = 0;
    while have < 512 {
        match from.read(&mut into[have..]).map_err(damaged)? {
            0 if have == 0 => return Ok(false),
            0 => return Err(damaged(io::ErrorKind::UnexpectedEof.into())),
            n => have += n,
        }
    }
    Ok(true)
}

fn body(from: &mut dyn Read, size: u64, mut to: impl Write, meter: &Meter) -> Result<()> {
    let mut left = size.checked_next_multiple_of(512).context(t!("The archive is damaged"))?;
    let mut buf = vec![0; 256 << 10];
    while left > 0 {
        let most = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = from.read(&mut buf[..most]).map_err(damaged)?;
        if n == 0 {
            return Err(damaged(io::ErrorKind::UnexpectedEof.into()));
        }
        to.write_all(&buf[..n])?;
        left -= n as u64;
        meter.add(0, String::new)?;
    }
    Ok(())
}

/// Copies the members header by header, so everything in them survives, known to us or not:
/// sparse files, owners, extended attributes.
fn copy_tar(from: &mut dyn Read, to: &mut dyn Write, plan: &Plan, meter: &Meter) -> Result<()> {
    use tar::EntryType as T;
    let mut head = [0; 512];
    // Headers that describe the member behind them: its type, and the header with its body.
    let mut before: Vec<(T, Vec<u8>)> = vec![];
    while block(from, &mut head)? {
        if head == [0; 512] {
            // Zeros up to the end, or it is two archives glued together and one would get lost.
            while block(from, &mut head)? {
                if head != [0; 512] {
                    bail!(t!("There is more data behind the end of this archive, and changing it would lose that. Extract it and compress it again."));
                }
                meter.add(0, String::new)?;
            }
            return Ok(());
        }
        if !is_tar_header(&head) {
            bail!(t!("The archive is damaged: a header does not match its checksum"));
        }
        let header = tar::Header::from_byte_slice(&head).clone();
        let (kind, mut size) = (header.entry_type(), header.entry_size().map_err(damaged)?);
        if matches!(kind, T::XHeader | T::GNULongName | T::GNULongLink) {
            if size > HEADERS_MAX || before.len() > 8 {
                bail!(t!("This archive is damaged: a name in it is far too long"));
            }
            let mut whole = head.to_vec();
            body(from, size, &mut whole, meter)?;
            before.push((kind, whole));
            continue;
        }
        if kind == T::XGlobalHeader {
            to.write_all(&head)?;
            body(from, size, &mut *to, meter)?;
            continue;
        }
        let records: Vec<(Vec<u8>, Vec<u8>)> = before.iter().filter(|(t, _)| *t == T::XHeader).map(|(_, b)| pax(b)).collect::<Result<Vec<_>>>()?.concat();
        let record = |key: &[u8]| records.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        let long = |kind: T| before.iter().rev().find(|(t, _)| *t == kind).map(|(_, b)| {
            let text = &b[512..512 + tar::Header::from_byte_slice(&b[..512]).entry_size().unwrap_or(0) as usize];
            text.split(|&c| c == 0).next().unwrap_or_default().to_vec()
        });
        if let Some(real) = record(b"size") {
            size = std::str::from_utf8(&real).ok().and_then(|t| t.parse().ok()).context(t!("The archive is damaged: a size in it is not a number"))?;
        }
        let mut sparse = vec![];
        if kind.is_gnu_sparse() && head[482] == 1 {
            // More of the map follows, in blocks that say whether another one comes.
            loop {
                let mut more = [0; 512];
                if !block(from, &mut more)? || sparse.len() as u64 > HEADERS_MAX {
                    bail!(t!("The archive is damaged: the map of a sparse file has no end"));
                }
                sparse.extend(more);
                if more[504] != 1 {
                    break;
                }
            }
        }
        let name = long(T::GNULongName).or_else(|| record(b"path")).unwrap_or_else(|| header.path_bytes().into_owned());
        let link = long(T::GNULongLink).or_else(|| record(b"linkpath")).or_else(|| header.link_name_bytes().map(|l| l.into_owned()));
        let path = clean(&name);
        let fate = match &path {
            Some(path) => plan.fate(path),
            None => Some(PathBuf::new()),
        };
        let Some(new) = fate else {
            before.clear();
            body(from, size, io::sink(), meter)?;
            continue;
        };
        let mut new_link = None;
        if let Some(target) = link.as_ref().filter(|_| kind.is_hard_link()).and_then(|l| clean(l)) {
            let Some(moved) = plan.fate(&target) else {
                bail!(t!("“{path}” has no contents of its own in this archive: it is a second name for “{target}”. Change or remove both.", path = path.unwrap_or_default().display(), target = target.display()));
            };
            new_link = (moved != target).then_some(moved);
        }
        if path.as_ref().is_none_or(|p| *p == new) && new_link.is_none() {
            before.iter().try_for_each(|(_, b)| to.write_all(b))?;
            to.write_all(&head)?;
        } else {
            let mut name = if path.as_ref() == Some(&new) { name } else { new.into_os_string().into_vec() };
            if kind.is_dir() && !name.ends_with(b"/") {
                name.push(b'/');
            }
            let link = new_link.map(|l| l.into_os_string().into_vec()).or(link);
            to.write_all(&renamed(header, &name, link.as_deref(), records)?)?;
        }
        before.clear();
        to.write_all(&sparse)?;
        body(from, size, &mut *to, meter)?;
    }
    Ok(())
}

/// The "length key=value" lines of an extended header.
fn pax(whole: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let size = tar::Header::from_byte_slice(&whole[..512]).entry_size()? as usize;
    let mut rest = &whole[512..512 + size];
    let mut out = vec![];
    while !rest.is_empty() {
        let parse = || {
            let space = rest.iter().position(|&b| b == b' ')?;
            let length: usize = std::str::from_utf8(&rest[..space]).ok()?.parse().ok()?;
            let line = rest.get(space + 1..length)?.strip_suffix(b"\n")?;
            let equals = line.iter().position(|&b| b == b'=')?;
            Some((length, line[..equals].to_vec(), line[equals + 1..].to_vec()))
        };
        let (length, key, value) = parse().context(t!("The archive is damaged: an extended header makes no sense"))?;
        out.push((key, value));
        rest = &rest[length..];
    }
    Ok(out)
}

/// The headers of a member under a new name. Names of any length go in an extended header, which every tar of this century reads.
fn renamed(mut header: tar::Header, name: &[u8], link: Option<&[u8]>, mut records: Vec<(Vec<u8>, Vec<u8>)>) -> Result<Vec<u8>> {
    records.retain(|(k, _)| k != b"path" && k != b"linkpath");
    let mut set = |field: &mut [u8; 100], value: &[u8], key: &[u8]| {
        let fits = value.len().min(100);
        *field = [0; 100];
        field[..fits].copy_from_slice(&value[..fits]);
        if value.len() > 100 || !value.is_ascii() {
            records.push((key.to_vec(), value.to_vec()));
        }
    };
    set(&mut header.as_old_mut().name, name, b"path");
    if let Some(link) = link {
        set(&mut header.as_old_mut().linkname, link, b"linkpath");
    }
    if let Some(ustar) = header.as_ustar_mut() {
        ustar.prefix = [0; 155];
    }
    header.set_cksum();
    let mut out = vec![];
    if !records.is_empty() {
        let mut lines = vec![];
        for (key, value) in records {
            // The length counts its own digits.
            let bare = key.len() + value.len() + 3;
            let mut length = bare + 1;
            while bare + length.to_string().len() != length {
                length = bare + length.to_string().len();
            }
            lines.extend([length.to_string().as_bytes(), b" ", &key, b"=", &value, b"\n"].concat());
        }
        let mut extra = tar::Header::new_ustar();
        extra.set_entry_type(tar::EntryType::XHeader);
        extra.as_old_mut().name[..13].copy_from_slice(b"PaxHeaders.0/");
        extra.set_mode(0o644);
        extra.set_size(lines.len() as u64);
        extra.set_cksum();
        out.extend(extra.as_bytes());
        out.extend(&lines);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.extend(header.as_bytes());
    Ok(out)
}

fn edit_single(packing: Packing, out: create::Stoppable, items: &[Item], meter: &Meter) -> Result<()> {
    let [item] = items else { bail!(t!("This is one compressed file, not an archive of several")) };
    let mut to = Squeezer::new(out, packing, Level::Normal, meter.cancel)?;
    io::copy(&mut create::Source::new(item, meter), &mut to)?;
    to.finish()?.finish()?;
    Ok(())
}

// ---- checking and swapping

#[derive(Debug, PartialEq)]
struct Seen {
    size: u64,
    /// None where the format keeps none.
    crc: Option<u32>,
}

/// Every file with its size and checksum. Folders are left out: one that nobody listed goes with its last file.
fn files(file: &Path, password: Option<&str>) -> Result<HashMap<PathBuf, Seen>> {
    if family(file)? == Family::Packed {
        let archive = open_with(file, password)?;
        return Ok(archive.entries().iter().filter(|e| !e.is_dir).filter_map(|e| Some((clean(archive.names.of(e).as_bytes())?, Seen { size: e.size, crc: e.crc32 }))).collect());
    }
    let index = Index::read(file, password, &Cancel::default())?;
    let rows = index.folders.iter().flat_map(|(dir, rows)| rows.iter().filter(|e| !e.is_dir()).map(move |e| (dir.join(&e.name), Seen { size: e.size, crc: None })));
    Ok(rows.collect())
}

/// Reads the new archive back. Its list must be the old one with the change made to it, and what was packed anew must unpack.
/// A tar has to be read whole for its list, and the compression around it has checksums of its own.
fn verify(old: &Path, new: &Path, plan: &Plan, items: &[Item], fresh: &HashSet<PathBuf>, password: Option<&str>, cancel: &Cancel) -> Result<()> {
    let mut want: HashMap<PathBuf, Seen> = files(old, password)?.into_iter().filter_map(|(path, seen)| Some((plan.fate(&path)?, seen))).collect();
    let mut have = files(new, password)?;
    let tar = !starts_with(new, b"PK") && !starts_with(new, b"7z");
    for item in items.iter().filter(|i| !i.meta.is_dir()) {
        let size = if tar && item.meta.is_symlink() { 0 } else { item.meta.len() };
        let crc = have.get(&clean(item.text().as_bytes()).unwrap_or_default()).and_then(|s| s.crc);
        want.insert(clean(item.text().as_bytes()).unwrap_or_default(), Seen { size, crc });
    }
    for (path, seen) in want {
        if have.remove(&path).as_ref() != Some(&seen) {
            bail!(t!("“{path}” is missing or different in it", path = path.display()));
        }
    }
    if let Some(path) = have.into_keys().next() {
        bail!(t!("“{path}” should not be in it", path = path.display()));
    }
    if !tar && !fresh.is_empty() {
        let archive = rarchive::Archive::open_with_password(new, password).map_err(explain)?;
        archive.extract(&mut Reader { only: Some(fresh), cancel, bytes: &AtomicU64::new(0), files: &AtomicU64::new(0), tell: None }).map_err(explain)?;
    }
    Ok(())
}

/// Unpacks into nothing: what comes out is only held against the checksums.
struct Reader<'a> {
    only: Option<&'a HashSet<PathBuf>>,
    cancel: &'a Cancel,
    bytes: &'a AtomicU64,
    files: &'a AtomicU64,
    tell: Option<&'a Meter<'a>>,
}

impl rarchive::Sink for Reader<'_> {
    fn begin(&mut self, e: &rarchive::Entry) -> io::Result<bool> {
        let wanted = !e.is_dir && self.only.is_none_or(|o| clean(e.name.as_bytes()).is_some_and(|p| o.contains(&p)));
        self.files.fetch_add(wanted.into(), Relaxed);
        Ok(wanted)
    }

    fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }
        self.bytes.fetch_add(bytes.len() as u64, Relaxed);
        self.tell.map_or(Ok(()), |m| m.add(bytes.len() as u64, String::new))
    }

    fn end(&mut self, _: &rarchive::Entry) -> io::Result<()> {
        Ok(())
    }
}

/// Changes a file: `write` makes the new one beside it, which then takes its place. The old one goes to the trash.
pub fn rewrite(file: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<Vec<Step>> {
    let real = file.canonicalize()?;
    let before = std::fs::metadata(&real)?;
    let scratch = Scratch::new(real.parent().context("That is no place for a file")?)?;
    let part = scratch.0.join(real.file_name().context("That is no place for a file")?);
    write(&part)?;
    put_in_place(&part, &real, &before)
}

/// Makes a new file, never half of one. What is there already goes to the trash: the file dialog has asked.
pub fn write_new(to: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let scratch = Scratch::new(to.parent().context("That is no place for a file")?)?;
    let part = scratch.0.join(to.file_name().context("That is no place for a file")?);
    write(&part)?;
    if to.symlink_metadata().is_ok() { _ = ops::replace(&part, to, &Control::default())? } else { std::fs::rename(&part, to)? }
    Ok(())
}

/// Gives `part` the owner, permissions and attributes of `file` and lets it take its place.
pub(crate) fn put_in_place(part: &Path, file: &Path, before: &std::fs::Metadata) -> Result<Vec<Step>> {
    let (old, new) = (File::open(file)?, File::options().read(true).write(true).open(part)?);
    let mine = new.metadata()?;
    if (mine.uid(), mine.gid()) != (before.uid(), before.gid())
        && std::os::unix::fs::fchown(&new, Some(before.uid()), Some(before.gid())).is_err()
    {
        bail!(t!("This file belongs to {owner}, and the changed one would belong to you. Copy it first, then change the copy.", owner = ops::info::owner_name(before.uid(), false)));
    }
    sys::copy_xattrs(&old, &new);
    new.set_permissions(PermissionsExt::from_mode(before.mode() & 0o7777))?;
    new.sync_all()?;
    let now = std::fs::metadata(file)?;
    if (now.modified()?, now.len(), now.ino()) != (before.modified()?, before.len(), before.ino()) {
        bail!(t!("The file changed while it was being updated. Try again."));
    }
    Ok(ops::replace(part, file, &Control::default())?)
}

// ---- looking for damage

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tested {
    pub files: u64,
    /// Unpacked.
    pub bytes: u64,
}

/// Unpacks everything into nothing. An error names what is damaged.
pub fn test(file: &Path, cancel: &Cancel, tell: OnProgress) -> Result<Tested> {
    cores::aside(|| test_here(file, cancel, tell))
}

fn test_here(file: &Path, cancel: &Cancel, tell: OnProgress) -> Result<Tested> {
    let family = family(file)?;
    // How far `bsdtar` is in the file, nothing tells.
    let mut meter = Meter::new(if matches!(family, Family::Tar(Packing::Bsdtar) | Family::Outside) { 0 } else { std::fs::metadata(file)?.len() }, cancel, tell);
    let (files, bytes) = (AtomicU64::new(0), AtomicU64::new(0));
    let mut buf = vec![0; 256 << 10];
    let mut drain = |from: &mut dyn Read, size: Option<u64>| -> Result<()> {
        let before = bytes.load(Relaxed);
        loop {
            let n = from.read(&mut buf).map_err(damaged)?;
            if n == 0 {
                whole(bytes.load(Relaxed) - before, size)?;
                files.fetch_add(1, Relaxed);
                return Ok(());
            }
            bytes.fetch_add(n as u64, Relaxed);
            meter.add(0, String::new)?;
        }
    };
    let done = match family {
        Family::Packed => {
            let archive = open_packed(file)?;
            if archive.needs_password() {
                archive.verify_password().map_err(explain)?;
            }
            meter.total = archive.entries().iter().fold(0, |sum, e| sum.saturating_add(e.size));
            let meter = &meter;
            archive.extract_parallel(rarchive::threads(), || Reader { only: None, cancel, bytes: &bytes, files: &files, tell: Some(meter) }).map_err(explain_open)
        }
        Family::Tar(packing) => each_tar_member(file, packing, &meter.done, cancel, true, |e| if e.header().entry_type().is_file() { let size = e.size(); drain(e, Some(size)) } else { Ok(()) }),
        Family::Single(packing) => drain(&mut *unpack(file, packing, &meter.done)?, None),
        Family::Outside => outside::list(file, &mut |m| {
            files.fetch_add(u64::from(!m.dir), Relaxed);
            bytes.fetch_add(m.size, Relaxed);
            Ok(())
        })
        .and_then(|()| outside::test(file, &meter, meter.total)),
    };
    if cancel.is_cancelled() {
        bail!(Stopped);
    }
    done?;
    Ok(Tested { files: files.into_inner(), bytes: bytes.into_inner() })
}

fn shown(name: &str) -> String {
    name.trim_end_matches('/').rsplit('/').next().unwrap_or_default().into()
}

/// The same tar under another compression, byte for byte. None when it has to be unpacked and packed again.
pub(super) fn repack_tar(file: &Path, to: &Path, how: &Options, cancel: &Cancel, tell: OnProgress) -> Result<Option<PathBuf>> {
    let packing = match how.format {
        Format::Tar => Packing::None,
        Format::TarGz => Packing::Gz,
        Format::TarBz2 => Packing::Bz2,
        Format::TarXz => Packing::Xz,
        Format::TarZst => Packing::Zst,
        _ => return Ok(None),
    };
    let Family::Tar(from) = family(file)? else { return Ok(None) };
    if from == Packing::Bsdtar {
        return Ok(None);
    }
    let (dir, name) = (to.parent().context(t!("Pick a folder for the archive"))?, to.file_name().context(t!("Give the archive a name"))?);
    let scratch = Scratch::new(dir)?;
    let part = scratch.0.join("part");
    cores::aside(|| -> Result<()> {
        let meter = Meter::new(std::fs::metadata(file)?.len(), cancel, tell);
        let mut from = unpack(file, from, &meter.done)?;
        let mut out = Squeezer::new(create::out(&part, u64::MAX, cancel)?, packing, how.level, cancel)?;
        let mut buf = vec![0; 256 << 10];
        loop {
            let n = from.read(&mut buf).map_err(damaged)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            meter.add(0, || name.to_string_lossy().into_owned())?;
        }
        out.finish()?.finish()?;
        Ok(())
    })?;
    place(&create::nth(&part, 1), dir, name).map(Some)
}

//! Packing and unpacking on every core, for the formats whose libraries use only one.

use crate::t;
use super::*;
use flate2::{Compress, Compression, Crc, FlushCompress};
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, sync_channel};

/// How far archive work stands back behind the interface when both want the processor.
fn step_back() {
    // SAFETY: a plain call about the calling thread. Linux keeps this number for each thread, and new threads inherit it.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 5) };
}

/// Does `work` on a thread that stands back, and so do all threads it starts.
pub(super) fn aside<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| {
        let done = s.spawn(|| {
            step_back();
            work()
        });
        done.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// Our own threads: seconds of packing in the shared ones would hold up sorting and searching.
pub(super) fn pool() -> &'static ThreadPool {
    static POOL: LazyLock<ThreadPool> = LazyLock::new(|| {
        // A piece that panicked never answers, which is an error where it is waited for.
        ThreadPoolBuilder::new().num_threads(rarchive::threads()).thread_name(|n| format!("archive-{n}")).start_handler(|_| step_back()).panic_handler(|_| {}).build().expect("threads can be started")
    });
    &POOL
}

/// Answers that come at any time, taken in the order in which they were asked for.
pub(super) struct Ordered<T>(VecDeque<Receiver<T>>);

impl<T: Send + 'static> Ordered<T> {
    pub fn new() -> Self {
        Ordered(VecDeque::new())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The other end goes to whoever does the work.
    pub fn expect(&mut self) -> std::sync::mpsc::SyncSender<T> {
        let (tx, rx) = sync_channel(1);
        self.0.push_back(rx);
        tx
    }

    pub fn next(&mut self) -> Option<io::Result<T>> {
        Some(self.0.pop_front()?.recv().map_err(|_| io::Error::other(t!("Obsidra ran into an unexpected problem."))))
    }
}

/// Bytes that no compression makes smaller, like those of a film or a photo. Looks at three places.
pub(super) fn hopeless(bytes: &[u8]) -> bool {
    const LOOK: usize = 16 << 10;
    if bytes.len() < LOOK {
        return false;
    }
    let mut out = Vec::with_capacity(LOOK * 2);
    let mut fast = Compress::new(Compression::fast(), false);
    [0, (bytes.len() - LOOK) / 2, bytes.len() - LOOK].iter().all(|&at| {
        let piece = &bytes[at..at + LOOK];
        fast.reset();
        out.clear();
        // The fast way finds what repeats, but not that some bytes are rare, as in base64 and hex.
        evenly_spread(piece) && fast.compress_vec(piece, &mut out, FlushCompress::Finish).is_ok() && out.len() > LOOK / 100 * 98
    })
}

/// Whether every byte occurs about as often as the others, so that shorter codes for some gain less than 2 %.
fn evenly_spread(bytes: &[u8]) -> bool {
    let mut counts = [0u32; 256];
    bytes.iter().for_each(|&b| counts[b as usize] += 1);
    let all = bytes.len() as f64;
    let bits: f64 = counts.iter().filter(|&&n| n > 0).map(|&n| f64::from(n) * (all / f64::from(n)).log2()).sum();
    bits > all * 8.0 * 0.98
}

/// How far back deflate looks.
const WINDOW: usize = 32 << 10;

/// Deflates `bytes[from..]`, knowing what comes before, up to a byte's edge but without an end.
fn deflate_piece(bytes: &[u8], from: usize, level: u32) -> io::Result<Vec<u8>> {
    let (before, new) = bytes.split_at(from);
    if hopeless(new) {
        let mut out = Vec::with_capacity(new.len() + new.len() / 1000 + 16);
        for part in new.chunks(0xffff) {
            let n = part.len() as u16;
            out.push(0);
            out.extend(n.to_le_bytes());
            out.extend((!n).to_le_bytes());
            out.extend(part);
        }
        return Ok(out);
    }
    let mut packer = Compress::new(Compression::new(level), false);
    if !before.is_empty() {
        packer.set_dictionary(before).map_err(io::Error::other)?;
    }
    let mut out = Vec::with_capacity(new.len() / 2 + 1024);
    loop {
        let done = packer.total_in() as usize;
        packer.compress_vec(&new[done..], &mut out, FlushCompress::Sync).map_err(io::Error::other)?;
        // Room left over means that everything is out.
        if packer.total_in() as usize == new.len() && out.len() < out.capacity() {
            return Ok(out);
        }
        out.reserve(out.capacity().max(1024));
    }
}

/// The end of a deflated stream: one last block with nothing in it.
const DEFLATE_END: [u8; 2] = [3, 0];

/// A whole small file, deflated on this thread.
pub(super) fn deflate(bytes: &[u8], level: u32) -> io::Result<Vec<u8>> {
    let mut packer = Compress::new(Compression::new(level), false);
    let mut out = Vec::with_capacity(bytes.len() / 2 + 64);
    while packer.compress_vec(&bytes[packer.total_in() as usize..], &mut out, FlushCompress::Finish).map_err(io::Error::other)? != flate2::Status::StreamEnd {
        out.reserve(out.capacity().max(1024));
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// Without a frame around it, as in a zip.
    Deflate,
    Gz,
    Bz2,
}

/// A compressor that packs pieces side by side and writes them in order.
pub(super) struct Pieces<W: Write> {
    out: W,
    way: Way,
    level: u32,
    size: usize,
    /// The next piece, behind the last bytes of the one before when those help.
    piece: Vec<u8>,
    known: usize,
    waiting: Ordered<io::Result<(Vec<u8>, Crc)>>,
    sum: Crc,
    packed: u64,
}

impl<W: Write> Pieces<W> {
    pub fn new(mut out: W, way: Way, level: u32) -> io::Result<Self> {
        if way == Way::Gz {
            out.write_all(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3])?;
        }
        // A bzip2 block of the level's size. Each piece becomes a stream of its own, as `pbzip2` does it.
        let size = if way == Way::Bz2 { level as usize * 100_000 - 100 } else { 1 << 20 };
        Ok(Pieces { out, way, level, size, piece: Vec::with_capacity(size + WINDOW), known: 0, waiting: Ordered::new(), sum: Crc::new(), packed: 0 })
    }

    fn send(&mut self) -> io::Result<()> {
        if self.piece.len() == self.known {
            return Ok(());
        }
        if self.waiting.len() > rarchive::threads() * 2 {
            self.take()?;
        }
        let mut next = Vec::with_capacity(self.size + WINDOW);
        if self.way != Way::Bz2 {
            next.extend(&self.piece[self.piece.len().saturating_sub(WINDOW)..]);
        }
        let known = std::mem::replace(&mut self.known, next.len());
        let piece = std::mem::replace(&mut self.piece, next);
        let (way, level, tx) = (self.way, self.level, self.waiting.expect());
        pool().spawn(move || {
            let mut sum = Crc::new();
            let packed = if way == Way::Bz2 {
                let mut packer = bzip2::write::BzEncoder::new(vec![], bzip2::Compression::new(level));
                packer.write_all(&piece).and_then(|()| packer.finish())
            } else {
                sum.update(&piece[known..]);
                deflate_piece(&piece, known, level)
            };
            let _ = tx.send(packed.map(|p| (p, sum)));
        });
        Ok(())
    }

    fn take(&mut self) -> io::Result<bool> {
        let Some(done) = self.waiting.next() else { return Ok(false) };
        let (bytes, sum) = done??;
        self.sum.combine(&sum);
        self.packed += bytes.len() as u64;
        self.out.write_all(&bytes)?;
        Ok(true)
    }

    /// What it was written to, the checksum of what went in, and how much came out.
    pub fn finish(mut self) -> io::Result<(W, u32, u64)> {
        self.send()?;
        while self.take()? {}
        if self.way != Way::Bz2 {
            self.out.write_all(&DEFLATE_END)?;
            self.packed += DEFLATE_END.len() as u64;
        } else if self.packed == 0 {
            self.out.write_all(&bzip2::write::BzEncoder::new(vec![], bzip2::Compression::new(self.level)).finish()?)?;
        }
        if self.way == Way::Gz {
            self.out.write_all(&self.sum.sum().to_le_bytes())?;
            self.out.write_all(&self.sum.amount().to_le_bytes())?;
        }
        Ok((self.out, self.sum.sum(), self.packed))
    }
}

impl<W: Write> Write for Pieces<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(self.known + self.size - self.piece.len());
        self.piece.extend_from_slice(&buf[..n]);
        if self.piece.len() == self.known + self.size {
            self.send()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// An xz file that was packed in blocks, as `xz -T0` and Obsidra do it, unpacked several blocks at a time.
pub(super) struct XzBlocks<R> {
    from: R,
    head: [u8; 12],
    /// For each block its bytes in the file, without the padding, and those that come out of it.
    left: std::vec::IntoIter<(u64, u64)>,
    side_by_side: usize,
    waiting: Ordered<io::Result<Vec<u8>>>,
    now: io::Cursor<Vec<u8>>,
}

/// The largest dictionary that is unpacked, in KB: a hostile header can ask for 4 GB.
pub(super) const DICTIONARY_MAX: u32 = 1 << 20;

fn number(from: &mut impl Read) -> Option<u64> {
    let mut n = 0u64;
    for shift in (0..63).step_by(7) {
        let mut b = [0];
        from.read_exact(&mut b).ok()?;
        n |= u64::from(b[0] & 0x7f) << shift;
        if b[0] < 0x80 {
            return Some(n);
        }
    }
    None
}

fn write_number(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

pub(super) type XzPlan = ([u8; 12], Vec<(u64, u64)>, usize);

/// None when it is one block, or anything else out of the ordinary: the usual reader takes that.
pub(super) fn xz_plan(from: &mut File) -> Option<XzPlan> {
    let len = from.seek(SeekFrom::End(0)).ok()?;
    let (mut head, mut foot) = ([0; 12], [0; 12]);
    from.seek(SeekFrom::Start(0)).ok()?;
    from.read_exact(&mut head).ok()?;
    from.seek(SeekFrom::Start(len.checked_sub(12)?)).ok()?;
    from.read_exact(&mut foot).ok()?;
    let index = (u64::from(u32::from_le_bytes(foot[4..8].try_into().ok()?)) + 1) * 4;
    if &foot[10..] != b"YZ" || foot[8..10] != head[6..8] || index > 1 << 20 {
        return None;
    }
    from.seek(SeekFrom::Start(len.checked_sub(12 + index)?)).ok()?;
    let mut list = vec![0; index as usize];
    from.read_exact(&mut list).ok()?;
    let mut list = &list[..];
    let mut mark = [0];
    list.read_exact(&mut mark).ok()?;
    let count = number(&mut list).filter(|&n| mark == [0] && n > 1 && n < 1 << 20)?;
    let blocks: Vec<_> = (0..count).map(|_| Some((number(&mut list)?, number(&mut list)?))).collect::<Option<_>>()?;
    let packed = blocks.iter().try_fold(0u64, |sum, b| sum.checked_add(b.0.checked_next_multiple_of(4)?))?;
    if packed != len - 24 - index {
        return None;
    }
    // Each lies in memory twice, packed and unpacked, beside its dictionary, which is not larger than itself.
    let most = blocks.iter().map(|b| b.0.saturating_add(b.1.saturating_mul(2))).max()?;
    let side_by_side = (free_memory() / 2 / most.max(1)).min(rarchive::threads() as u64 + 1) as usize;
    (side_by_side > 1).then_some((head, blocks, side_by_side))
}

impl<R: Read> XzBlocks<R> {
    /// `from` is at the first block.
    pub fn new(from: R, (head, blocks, side_by_side): XzPlan) -> Self {
        XzBlocks { from, head, left: blocks.into_iter(), side_by_side, waiting: Ordered::new(), now: Default::default() }
    }

    fn send(&mut self) -> io::Result<()> {
        while self.waiting.len() < self.side_by_side
            && let Some((packed, size)) = self.left.next()
        {
            let whole = packed.next_multiple_of(4);
            let mut one = Vec::with_capacity(whole as usize + 64);
            one.extend(self.head);
            let got = self.from.by_ref().take(whole).read_to_end(&mut one)?;
            if got as u64 != whole {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            // The block becomes a file of its own, with an index and an end that say what the real ones say about it.
            let start = one.len();
            one.extend([0, 1]);
            write_number(&mut one, packed);
            write_number(&mut one, size);
            one.resize(start + (one.len() - start).next_multiple_of(4), 0);
            let sum = crc(&one[start..]);
            one.extend(sum.to_le_bytes());
            let mut foot = (((one.len() - start) / 4 - 1) as u32).to_le_bytes().to_vec();
            foot.extend(&self.head[6..8]);
            one.extend(crc(&foot).to_le_bytes());
            one.extend(foot);
            one.extend(b"YZ");
            let tx = self.waiting.expect();
            pool().spawn(move || {
                let mut out = Vec::with_capacity(size as usize);
                let done = lzma_rust2::XzReader::new_mem_limit(&one[..], false, DICTIONARY_MAX).take(size + 1).read_to_end(&mut out);
                let _ = tx.send(done.and_then(|n| if n as u64 == size { Ok(out) } else { Err(io::ErrorKind::InvalidData.into()) }));
            });
        }
        Ok(())
    }
}

fn crc(bytes: &[u8]) -> u32 {
    let mut sum = Crc::new();
    sum.update(bytes);
    sum.sum()
}

impl<R: Read> Read for XzBlocks<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.now.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            self.send()?;
            match self.waiting.next() {
                Some(block) => self.now = io::Cursor::new(block??),
                None => return Ok(0),
            }
        }
    }
}

/// Bytes of memory that are free to use now.
pub(super) fn free_memory() -> u64 {
    let free = std::fs::read_to_string("/proc/meminfo").ok().and_then(|t| t.lines().find_map(|l| l.strip_prefix("MemAvailable:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()));
    free.map_or(1 << 30, |kb| kb * 1024)
}

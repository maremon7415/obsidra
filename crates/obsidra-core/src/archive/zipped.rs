//! Writing a new zip. The `zip` crate packs one file after the other; here small ones are packed side by side
//! and large ones in pieces, each on every core.

use super::cores::{Ordered, Pieces, Way, deflate, hopeless, pool};
use super::create::{Item, Source, dos};
use super::*;
use std::io::Write;
use std::os::unix::fs::MetadataExt;

/// Files up to this size are read and packed whole.
const WHOLE: u64 = 4 << 20;
/// Bytes of small files on their way at once.
const AT_ONCE: u64 = 64 << 20;
const STORED: u16 = 0;
const DEFLATED: u16 = 8;
/// Sizes from here on need the longer fields. A little early, because packing can add some.
const LARGE: u64 = 0xf000_0000;

/// What the two headers of a member say about its contents.
struct Contents {
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
}

pub(super) struct NewZip<W> {
    out: W,
    at: u64,
    list: Vec<u8>,
    count: u64,
}

impl<W: Write + Seek> NewZip<W> {
    pub fn new(out: W) -> Self {
        NewZip { out, at: 0, list: vec![], count: 0 }
    }

    /// The header in front of the contents. Its length does not depend on what is in `c`.
    fn head(name: &[u8], item: &Item, c: &Contents) -> Vec<u8> {
        let large = c.size >= LARGE;
        let mut h = b"PK\x03\x04".to_vec();
        Self::common(&mut h, name, item, c, large, 9 + if large { 20 } else { 0 });
        h.extend(name);
        stamp(&mut h, item);
        if large {
            h.extend([1, 0, 16, 0]);
            h.extend(c.size.to_le_bytes());
            h.extend(c.packed.to_le_bytes());
        }
        h
    }

    /// The fields both kinds of header have, from the version to the length of the extra fields.
    fn common(h: &mut Vec<u8>, name: &[u8], item: &Item, c: &Contents, long: bool, extra: u16) {
        h.extend((if long { 45u16 } else { 20 }).to_le_bytes());
        h.extend((if name.is_ascii() { 0u16 } else { 0x800 }).to_le_bytes());
        h.extend(c.method.to_le_bytes());
        h.extend(dos(item.meta.mtime()).to_le_bytes());
        h.extend(c.crc.to_le_bytes());
        for n in [c.packed, c.size] {
            h.extend((if c.size >= LARGE { u32::MAX } else { n as u32 }).to_le_bytes());
        }
        h.extend((name.len() as u16).to_le_bytes());
        h.extend(extra.to_le_bytes());
    }

    /// Writes a member that is packed already, and remembers it for the list at the end.
    fn put(&mut self, item: &Item, c: &Contents, bytes: &[u8]) -> Result<()> {
        let name = name(item)?;
        let head = Self::head(&name, item, c);
        self.out.write_all(&head)?;
        self.out.write_all(bytes)?;
        self.note(&name, item, c);
        self.at += (head.len() + bytes.len()) as u64;
        Ok(())
    }

    fn note(&mut self, name: &[u8], item: &Item, c: &Contents) {
        let (large, far) = (c.size >= LARGE, self.at >= u32::MAX as u64);
        let mut long = vec![];
        if large {
            long.extend(c.size.to_le_bytes());
            long.extend(c.packed.to_le_bytes());
        }
        if far {
            long.extend(self.at.to_le_bytes());
        }
        let l = &mut self.list;
        // Made on Unix.
        l.extend(b"PK\x01\x02\x2d\x03");
        Self::common(l, name, item, c, large || far, 9 + if long.is_empty() { 0 } else { 4 + long.len() as u16 });
        // No comment, on the first disk, nothing said about text.
        l.extend([0; 6]);
        l.extend((item.mode << 16 | if item.meta.is_dir() { 0x10 } else { 0 }).to_le_bytes());
        l.extend((if far { u32::MAX } else { self.at as u32 }).to_le_bytes());
        l.extend(name);
        stamp(l, item);
        if !long.is_empty() {
            l.extend([1, 0]);
            l.extend((long.len() as u16).to_le_bytes());
            l.extend(long);
        }
        self.count += 1;
    }

    pub fn push(&mut self, items: &[Item], level: u32, meter: &Meter) -> Result<()> {
        // A thread for each file would starve on many small ones: they go out in handfuls.
        let mut rest = items;
        while let Some(first) = rest.first() {
            if first.meta.is_file() && first.meta.len() > WHOLE {
                self.large(first, level, meter)?;
                rest = &rest[1..];
                continue;
            }
            let run = rest.iter().take_while(|i| !i.meta.is_file() || i.meta.len() <= WHOLE).count();
            self.small(&rest[..run], level, meter)?;
            rest = &rest[run..];
        }
        Ok(())
    }

    fn small(&mut self, items: &[Item], level: u32, meter: &Meter) -> Result<()> {
        type Packed = Result<Vec<(Contents, Vec<u8>)>>;
        pool().in_place_scope(|scope| {
            let mut waiting: Ordered<Packed> = Ordered::new();
            let mut asked = std::collections::VecDeque::<&[Item]>::new();
            let (mut rest, mut under_way) = (items, 0);
            let weight = |items: &[Item]| items.iter().map(|i| i.meta.len()).sum::<u64>();
            while !rest.is_empty() || !asked.is_empty() {
                if !rest.is_empty() && under_way < AT_ONCE {
                    let mut bytes = 0;
                    let hand = rest.iter().take(64).take_while(|i| { bytes += i.meta.len(); bytes <= 1 << 20 }).count().max(1);
                    let (now, later) = rest.split_at(hand);
                    rest = later;
                    under_way += weight(now) + 4096;
                    asked.push_back(now);
                    let tx = waiting.expect();
                    scope.spawn(move |_| {
                        let _ = tx.send(now.iter().map(|i| pack(i, level, meter)).collect());
                    });
                    continue;
                }
                let these = asked.pop_front().expect("the loop goes on for these");
                under_way -= weight(these) + 4096;
                for (item, (contents, bytes)) in these.iter().zip(waiting.next().expect("one for each")??) {
                    self.put(item, &contents, &bytes)?;
                }
            }
            Ok(())
        })
    }

    fn large(&mut self, item: &Item, level: u32, meter: &Meter) -> Result<()> {
        let (name, size) = (name(item)?, item.meta.len());
        let mut contents = Contents { method: DEFLATED, crc: 0, packed: 0, size };
        let head = Self::head(&name, item, &contents);
        self.out.write_all(&head)?;
        let mut pieces = Pieces::new(&mut self.out, Way::Deflate, level)?;
        let mut from = Source::new(item, meter);
        let mut buf = vec![0; 256 << 10];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            pieces.write_all(&buf[..n])?;
        }
        (_, contents.crc, contents.packed) = pieces.finish()?;
        // The sizes are known now.
        let end = self.at + head.len() as u64 + contents.packed;
        self.out.seek(SeekFrom::Start(self.at))?;
        self.out.write_all(&Self::head(&name, item, &contents))?;
        self.out.seek(SeekFrom::Start(end))?;
        self.note(&name, item, &contents);
        self.at = end;
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        let (start, len) = (self.at, self.list.len() as u64);
        let long = self.count >= 0xffff || start >= u32::MAX as u64 || len >= u32::MAX as u64;
        let mut end = std::mem::take(&mut self.list);
        if long {
            end.extend(b"PK\x06\x06");
            end.extend(44u64.to_le_bytes());
            end.extend([45, 3, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            for n in [self.count, self.count, len, start] {
                end.extend(n.to_le_bytes());
            }
            end.extend(b"PK\x06\x07\0\0\0\0");
            end.extend((start + len).to_le_bytes());
            end.extend(1u32.to_le_bytes());
        }
        end.extend(b"PK\x05\x06\0\0\0\0");
        let count = self.count.min(0xffff) as u16;
        end.extend(count.to_le_bytes());
        end.extend(count.to_le_bytes());
        for n in [len, start] {
            end.extend(n.min(u32::MAX as u64).to_le_bytes()[..4].iter());
        }
        end.extend([0, 0]);
        self.out.write_all(&end)?;
        Ok(self.out)
    }
}

/// The exact time, which the two-second steps of the header can't tell.
fn stamp(h: &mut Vec<u8>, item: &Item) {
    h.extend(b"UT\x05\0\x01");
    h.extend((item.meta.mtime().clamp(0, i32::MAX as i64) as u32).to_le_bytes());
}

fn name(item: &Item) -> Result<Vec<u8>> {
    let mut name = item.text().into_bytes();
    if item.meta.is_dir() {
        name.push(b'/');
    }
    if name.len() > 0xffff {
        bail!(t!("{path} can't be put in an archive", path = item.path.display()));
    }
    Ok(name)
}

/// Reads and packs one small file, a link or a folder.
fn pack(item: &Item, level: u32, meter: &Meter) -> Result<(Contents, Vec<u8>)> {
    let mut bytes = vec![];
    if item.meta.is_symlink() {
        bytes = std::fs::read_link(&item.path)?.into_os_string().into_vec();
    } else if item.meta.is_file() {
        bytes.reserve_exact(item.meta.len() as usize);
        Source::new(item, meter).read_to_end(&mut bytes)?;
    }
    let mut sum = flate2::Crc::new();
    sum.update(&bytes);
    let size = bytes.len() as u64;
    let packed = if !item.meta.is_file() || hopeless(&bytes) { None } else { Some(deflate(&bytes, level)?).filter(|p| p.len() < bytes.len()) };
    let method = if packed.is_some() { DEFLATED } else { STORED };
    let bytes = packed.unwrap_or(bytes);
    Ok((Contents { method, crc: sum.sum(), packed: bytes.len() as u64, size }, bytes))
}

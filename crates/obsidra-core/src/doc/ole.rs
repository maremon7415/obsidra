//! The container of the old office files: a small file system in one file.

use super::{Read, Trouble};
use std::collections::HashMap;
use std::path::Path;

pub const MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
/// Old office files were made for machines with little memory.
const MOST: u64 = 1 << 30;
const END: u32 = 0xFFFF_FFFA;

pub fn u16_at(b: &[u8], at: usize) -> usize {
    b.get(at..at.saturating_add(2)).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) as usize)
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at.saturating_add(4)).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

pub fn i16_at(b: &[u8], at: usize) -> i32 {
    u16_at(b, at) as u16 as i16 as i32
}

pub fn i32_at(b: &[u8], at: usize) -> i32 {
    u32_at(b, at) as i32
}

pub fn f64_at(b: &[u8], at: usize) -> f64 {
    f64::from_bits(u32_at(b, at) as u64 | (u32_at(b, at.saturating_add(4)) as u64) << 32)
}

/// A part of some bytes; what lies outside is left out.
pub fn cut(b: &[u8], from: usize, len: usize) -> &[u8] {
    let from = from.min(b.len());
    &b[from..from.saturating_add(len).min(b.len())]
}

pub struct Ole {
    bytes: Vec<u8>,
    shift: usize,
    fat: Vec<u32>,
    mini: Vec<u32>,
    small: Vec<u8>,
    cutoff: usize,
    /// By lower-case name: first sector and length.
    entries: HashMap<String, (u32, usize)>,
}

impl Ole {
    pub fn open(path: &Path) -> Read<Self> {
        let about = std::fs::metadata(path).map_err(|_| Trouble::Missing)?;
        if about.len() > MOST {
            return Err(Trouble::TooLarge);
        }
        Self::new(std::fs::read(path).map_err(|_| Trouble::Missing)?)
    }

    pub fn new(bytes: Vec<u8>) -> Read<Self> {
        if !bytes.starts_with(&MAGIC) || bytes.len() < 512 {
            return Err(Trouble::Damaged);
        }
        let shift = u16_at(&bytes, 30);
        if shift != 9 && shift != 12 {
            return Err(Trouble::Damaged);
        }
        let sectors = (bytes.len() >> shift) + 1;
        let mut out = Ole { shift, fat: vec![], mini: vec![], small: vec![], cutoff: u32_at(&bytes, 56) as usize, entries: HashMap::new(), bytes };
        // Where the table of sectors is: a hundred places here, the others in a chain.
        let mut places: Vec<u32> = (0..109).map(|i| u32_at(&out.bytes, 76 + i * 4)).collect();
        let mut next = u32_at(&out.bytes, 68);
        let each = (1usize << shift) / 4;
        while next < END && places.len() < sectors + 109 {
            let s = out.sector(next);
            if s.len() < each * 4 {
                break;
            }
            places.extend((0..each - 1).map(|i| u32_at(s, i * 4)));
            next = u32_at(s, (each - 1) * 4);
        }
        let mut fat = vec![];
        for p in places.into_iter().filter(|p| *p < END) {
            let s = out.sector(p);
            fat.extend((0..s.len() / 4).map(|i| u32_at(s, i * 4)));
            if fat.len() > sectors + each {
                break;
            }
        }
        out.fat = fat;
        let mini = out.chain(u32_at(&out.bytes, 60), usize::MAX);
        out.mini = (0..mini.len() / 4).map(|i| u32_at(&mini, i * 4)).collect();
        let dir = out.chain(u32_at(&out.bytes, 48), usize::MAX);
        for e in dir.as_chunks::<128>().0 {
            let len = u16_at(e, 64).min(64);
            let name: Vec<u16> = (0..len / 2).map(|i| u16_at(e, i * 2) as u16).take_while(|c| *c != 0).collect();
            let place = (u32_at(e, 116), u32_at(e, 120) as usize);
            match e[66] {
                5 => out.small = out.chain(place.0, place.1),
                // The first of a name is that of the file itself, not of something put into it.
                2 => _ = out.entries.entry(String::from_utf16_lossy(&name).to_lowercase()).or_insert(place),
                _ => {}
            }
        }
        Ok(out)
    }

    fn sector(&self, n: u32) -> &[u8] {
        cut(&self.bytes, (n as usize + 1) << self.shift, 1 << self.shift)
    }

    fn chain(&self, mut next: u32, len: usize) -> Vec<u8> {
        let mut out = vec![];
        // A chain that bites its tail ends with the size of the file.
        while next < END && out.len() < len && out.len() <= self.bytes.len() {
            let s = self.sector(next);
            if s.is_empty() {
                break;
            }
            out.extend_from_slice(s);
            next = self.fat.get(next as usize).copied().unwrap_or(END);
        }
        out.truncate(len);
        out
    }

    pub fn has(&self, name: &str) -> bool {
        self.entries.contains_key(&name.to_lowercase())
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (mut next, len) = *self.entries.get(&name.to_lowercase())?;
        if len >= self.cutoff {
            return Some(self.chain(next, len));
        }
        let mut out = vec![];
        while next < END && out.len() < len {
            let s = cut(&self.small, (next as usize) << 6, 64);
            if s.is_empty() {
                break;
            }
            out.extend_from_slice(s);
            next = self.mini.get(next as usize).copied().unwrap_or(END);
        }
        out.truncate(len);
        Some(out)
    }

    /// New office files with a password are packed into this kind of file.
    pub fn locked(&self) -> bool {
        self.has("EncryptedPackage")
    }
}

/// A picture of Windows with the head it would have in a file.
pub fn bitmap(bytes: &[u8]) -> Vec<u8> {
    let bits = u16_at(bytes, 14);
    let colours = match (bits, u32_at(bytes, 32) as usize) { (1..=8, 0) => 1 << bits, (1..=8, n) => n.min(256), _ => 0 };
    let start = (14 + u32_at(bytes, 0) as usize).saturating_add(colours * 4);
    let mut out = Vec::with_capacity(bytes.len() + 14);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(bytes.len() as u32).wrapping_add(14).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(start as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

/// The picture formats that old files hold, found by how they begin.
pub fn picture(record: &[u8]) -> Option<&[u8]> {
    let kind = u16_at(record, 2);
    // PNG, JPEG, TIFF and DIB; drawings of Windows can't be shown.
    if !matches!(kind, 0xF01D..=0xF02A) {
        return None;
    }
    let body = cut(record, 8, u32_at(record, 4) as usize);
    let begins: [&[u8]; 4] = [b"\x89PNG", b"\xff\xd8\xff", b"II*\0", b"BM"];
    (16..body.len().min(60)).find(|i| begins.iter().any(|b| body[*i..].starts_with(b))).map(|i| &body[i..])
}

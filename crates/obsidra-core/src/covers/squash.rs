//! Just enough of squashfs to take an icon out of an AppImage: a program with a packed folder tree
//! glued to its end. The program itself is never run.

use super::MOST;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::Path;

struct Image {
    file: File,
    /// Where the packed tree starts in the file.
    base: u64,
    packing: u16,
    block: u64,
    inodes: u64,
    folders: u64,
    fragments: u64,
}

enum Node {
    Folder { start: u64, offset: usize, size: usize },
    Plain { start: u64, size: u64, fragment: Option<(u32, usize)>, blocks: Vec<u32> },
    Link(String),
}

fn n(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(bytes.get(at..at.checked_add(len)?)?.iter().rev().fold(0, |n, &b| n << 8 | b as u64))
}

/// The length of the program in front, from its own table of contents.
fn elf_end(file: &File) -> Option<u64> {
    let mut head = [0; 64];
    file.read_exact_at(&mut head, 0).ok()?;
    if &head[..4] != b"\x7fELF" {
        return None;
    }
    let (table, size, count) = if head[4] == 2 { (n(&head, 0x28, 8)?, n(&head, 0x3A, 2)?, n(&head, 0x3C, 2)?) } else { (n(&head, 0x20, 4)?, n(&head, 0x2E, 2)?, n(&head, 0x30, 2)?) };
    table.checked_add(size * count)
}

pub fn app_icon(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let base = elf_end(&file)?;
    let image = Image::open(file, base)?;
    let root = image.root()?;
    image.read(root, ".DirIcon", 0)
}

/// The file that says what the app is called and does.
pub fn app_note(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let base = elf_end(&file)?;
    let image = Image::open(file, base)?;
    let root = image.root()?;
    let name = image.names(root)?.into_iter().find(|n| n.0.ends_with(b".desktop"))?.0;
    image.read(root, std::str::from_utf8(&name).ok()?, 0)
}

impl Image {
    fn open(file: File, base: u64) -> Option<Self> {
        let mut head = [0; 96];
        file.read_exact_at(&mut head, base).ok()?;
        let block = n(&head, 12, 4)?;
        let fine = &head[..4] == b"hsqs" && n(&head, 28, 2)? == 4 && (4096..=1 << 20).contains(&block);
        fine.then_some(Image { file, base, packing: n(&head, 20, 2)? as u16, block, inodes: n(&head, 64, 8)?, folders: n(&head, 72, 8)?, fragments: n(&head, 80, 8)? })
    }

    fn root(&self) -> Option<u64> {
        let mut at = [0; 8];
        self.file.read_exact_at(&mut at, self.base + 32).ok()?;
        Some(u64::from_le_bytes(at))
    }

    fn bytes(&self, at: u64, len: usize) -> Option<Vec<u8>> {
        let mut out = vec![0; len];
        self.file.read_exact_at(&mut out, self.base.checked_add(at)?).ok()?;
        Some(out)
    }

    fn unpack(&self, bytes: Vec<u8>, most: usize) -> Option<Vec<u8>> {
        let mut out = vec![];
        let take = most as u64;
        match self.packing {
            1 => flate2::read::ZlibDecoder::new(&bytes[..]).take(take).read_to_end(&mut out).ok()?,
            4 => lzma_rust2::XzReader::new_mem_limit(&bytes[..], false, 64 << 10).take(take).read_to_end(&mut out).ok()?,
            6 => zstd::Decoder::new(&bytes[..]).ok()?.take(take).read_to_end(&mut out).ok()?,
            _ => return None,
        };
        Some(out)
    }

    /// Tables are cut into blocks of 8 KB, each packed on its own.
    fn table(&self, mut at: u64, offset: usize, len: usize) -> Option<Vec<u8>> {
        let mut out = vec![];
        let end = offset.checked_add(len).filter(|e| *e < 4 << 20)?;
        while out.len() < end {
            let size = n(&self.bytes(at, 2)?, 0, 2)? as usize;
            let bytes = self.bytes(at + 2, size & 0x7FFF)?;
            at += 2 + bytes.len() as u64;
            let part = if size & 0x8000 != 0 { bytes } else { self.unpack(bytes, 8192)? };
            if part.is_empty() {
                return None;
            }
            out.extend(part);
        }
        Some(out[offset..end].to_vec())
    }

    fn node(&self, place: u64) -> Option<Node> {
        let (at, offset) = (self.inodes.checked_add(place >> 16)?, (place & 0xFFFF) as usize);
        let get = |from: usize, len: usize| self.table(at, offset + from, len);
        let kind = n(&get(0, 2)?, 0, 2)?;
        Some(match kind {
            1 => {
                let b = get(16, 16)?;
                Node::Folder { start: n(&b, 0, 4)?, size: n(&b, 8, 2)? as usize, offset: n(&b, 10, 2)? as usize }
            }
            8 => {
                let b = get(16, 24)?;
                Node::Folder { size: n(&b, 4, 4)? as usize, start: n(&b, 8, 4)?, offset: n(&b, 18, 2)? as usize }
            }
            2 | 9 => {
                let long = kind == 9;
                let b = get(16, if long { 40 } else { 16 })?;
                let (start, size, part, inside) = if long { (n(&b, 0, 8)?, n(&b, 8, 8)?, n(&b, 28, 4)?, n(&b, 32, 4)?) } else { (n(&b, 0, 4)?, n(&b, 12, 4)?, n(&b, 4, 4)?, n(&b, 8, 4)?) };
                if size > MOST {
                    return None;
                }
                let fragment = (part != 0xFFFF_FFFF).then_some((part as u32, inside as usize));
                let count = if fragment.is_some() { size / self.block } else { size.div_ceil(self.block) } as usize;
                let list = get(16 + b.len(), count * 4)?;
                Node::Plain { start, size, fragment, blocks: list.chunks(4).map(|c| u32::from_le_bytes(c.try_into().expect("four"))).collect() }
            }
            3 | 10 => {
                let size = n(&get(20, 4)?, 0, 4)?.min(4096) as usize;
                Node::Link(String::from_utf8(get(24, size)?).ok()?)
            }
            _ => return None,
        })
    }

    fn find(&self, folder: u64, wanted: &str) -> Option<u64> {
        self.names(folder)?.into_iter().find(|n| n.0 == wanted.as_bytes()).map(|n| n.1)
    }

    /// What is in a folder, and where each of them is described.
    fn names(&self, folder: u64) -> Option<Vec<(Vec<u8>, u64)>> {
        let Node::Folder { start, offset, size } = self.node(folder)? else { return None };
        let list = self.table(self.folders.checked_add(start)?, offset, size.checked_sub(3)?)?;
        let (mut at, mut out) = (0, vec![]);
        while at < list.len() {
            let (count, block) = (n(&list, at, 4)? + 1, n(&list, at + 4, 4)?);
            at += 12;
            for _ in 0..count.min(256) {
                let (offset, len) = (n(&list, at, 2)?, n(&list, at + 6, 2)? as usize + 1);
                out.push((list.get(at + 8..at + 8 + len)?.to_vec(), block << 16 | offset));
                at += 8 + len;
            }
        }
        Some(out)
    }

    fn read(&self, root: u64, path: &str, hops: u32) -> Option<Vec<u8>> {
        // Links in links, or a circle of them.
        if hops > 8 {
            return None;
        }
        let mut trail = vec![root];
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        for (i, part) in parts.iter().enumerate() {
            if *part == ".." {
                if trail.len() > 1 {
                    trail.pop();
                }
                continue;
            }
            let found = self.find(*trail.last()?, part)?;
            if let Node::Link(to) = self.node(found)? {
                let before = if to.starts_with('/') { String::new() } else { parts[..i].join("/") };
                return self.read(root, &[&before, to.as_str(), &parts[i + 1..].join("/")].join("/"), hops + 1);
            }
            trail.push(found);
        }
        match self.node(*trail.last()?)? {
            Node::Plain { start, size, fragment, blocks } => self.contents(start, size, fragment, &blocks),
            _ => None,
        }
    }

    fn contents(&self, mut at: u64, size: u64, fragment: Option<(u32, usize)>, blocks: &[u32]) -> Option<Vec<u8>> {
        const PLAIN: u32 = 1 << 24;
        let block = |at: u64, size: u32| {
            let len = (size & (PLAIN - 1)) as usize;
            let bytes = self.bytes(at, Some(len).filter(|l| *l as u64 <= self.block)?)?;
            if size & PLAIN != 0 { Some(bytes) } else { self.unpack(bytes, self.block as usize) }
        };
        let mut out: Vec<u8> = vec![];
        for &packed in blocks {
            let want = (size - out.len() as u64).min(self.block) as usize;
            if packed == 0 {
                out.resize(out.len() + want, 0);
                continue;
            }
            out.extend(block(at, packed)?.get(..want)?);
            at += (packed & (PLAIN - 1)) as u64;
        }
        if let Some((index, inside)) = fragment {
            let table = n(&self.bytes(self.fragments.checked_add(index as u64 / 512 * 8)?, 8)?, 0, 8)?;
            let entry = self.table(table, index as usize % 512 * 16, 16)?;
            let part = block(n(&entry, 0, 8)?, n(&entry, 8, 4)? as u32)?;
            out.extend(part.get(inside..inside.checked_add((size - out.len() as u64) as usize)?)?);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree with `.DirIcon -> art/icon.png`, written after the format's description.
    fn sample(packing: u16) -> Vec<u8> {
        let squeeze = |b: &[u8]| -> Vec<u8> {
            use std::io::Write;
            match packing {
                1 => { let mut e = flate2::write::ZlibEncoder::new(vec![], Default::default()); e.write_all(b).unwrap(); e.finish().unwrap() }
                _ => zstd::encode_all(b, 3).unwrap(),
            }
        };
        let meta = |b: &[u8]| -> Vec<u8> { let p = squeeze(b); [&(p.len() as u16).to_le_bytes()[..], &p].concat() };
        let picture: Vec<u8> = (0..5000u32).map(|i| (i / 7) as u8).collect();
        let first = squeeze(&picture[..4096]);
        let head = |kind: u16| [&kind.to_le_bytes()[..], &[0; 14]].concat();
        let le = |v: &[u32]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let mut inodes = vec![];
        // The picture: one block, and the end of it in a fragment.
        let icon = inodes.len();
        inodes.extend([head(2), le(&[96, 0, 0, 5000, first.len() as u32])].concat());
        let link = inodes.len();
        inodes.extend([head(3), le(&[1, 12]), b"art/icon.png".to_vec()].concat());
        let entry = |at: usize, name: &str| [&(at as u16).to_le_bytes()[..], &[0; 4], &(name.len() as u16 - 1).to_le_bytes(), name.as_bytes()].concat();
        let art_list = [le(&[0, 0, 1]), entry(icon, "icon.png")].concat();
        let folder = |size: usize, offset: usize| [head(1), le(&[0, 2]), (size as u16 + 3).to_le_bytes().to_vec(), (offset as u16).to_le_bytes().to_vec(), le(&[0])].concat();
        let art = inodes.len();
        inodes.extend(folder(art_list.len(), 0));
        let root_list = [le(&[1, 0, 1]), entry(link, ".DirIcon"), entry(art, "art")].concat();
        let root = inodes.len();
        inodes.extend(folder(root_list.len(), art_list.len()));
        let rest = squeeze(&picture[4096..]);
        let mut out = vec![0; 96];
        out.extend(&first);
        let fragment = out.len() as u64;
        out.extend(&rest);
        let inode_table = out.len() as u64;
        out.extend(meta(&inodes));
        let folder_table = out.len() as u64;
        out.extend(meta(&[art_list, root_list].concat()));
        let entries = out.len() as u64;
        out.extend(meta(&[&fragment.to_le_bytes()[..], &(rest.len() as u32).to_le_bytes(), &[0; 4]].concat()));
        let fragment_table = out.len() as u64;
        out.extend(entries.to_le_bytes());
        out[..4].copy_from_slice(b"hsqs");
        out[12..16].copy_from_slice(&4096u32.to_le_bytes());
        out[20..22].copy_from_slice(&packing.to_le_bytes());
        out[28..30].copy_from_slice(&4u16.to_le_bytes());
        out[32..40].copy_from_slice(&(root as u64).to_le_bytes());
        out[64..72].copy_from_slice(&inode_table.to_le_bytes());
        out[72..80].copy_from_slice(&folder_table.to_le_bytes());
        out[80..88].copy_from_slice(&fragment_table.to_le_bytes());
        let mut elf = vec![0; 64];
        elf[..5].copy_from_slice(b"\x7fELF\x02");
        elf[0x28] = 64;
        [elf, out].concat()
    }

    #[test]
    fn the_icon_comes_out() {
        let t = tempfile::NamedTempFile::new().unwrap();
        for packing in [1, 6] {
            let whole = sample(packing);
            std::fs::write(t.path(), &whole).unwrap();
            let icon = app_icon(t.path()).unwrap();
            assert!(icon.len() == 5000 && icon[4999] == (4999 / 7) as u8);
            // Damage may cost the icon, never more.
            for i in 64..whole.len() {
                let mut hurt = whole.clone();
                hurt[i] = !hurt[i];
                std::fs::write(t.path(), &hurt).unwrap();
                app_icon(t.path());
            }
        }
    }
}

//! What an archive is like as a whole.

use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Default)]
pub struct Details {
    pub files: u64,
    pub folders: u64,
    /// Of all files, unpacked.
    pub size: u64,
    /// Of the archive itself, all of its parts.
    pub packed: u64,
    /// How the files were packed, in the words of the format: "Deflate", "LZMA2".
    pub methods: Vec<String>,
    pub locked: bool,
    /// The files lie in one stream, so getting one out takes unpacking those before it.
    pub solid: bool,
    /// What whoever made it wrote about it.
    pub comment: String,
}

/// Fails with `Locked` when even the names are encrypted.
pub fn details(file: &Path) -> Result<Details> {
    let family = family(file)?;
    let index = index(file, &Cancel::default())?;
    let mut d = Details { packed: volumes(file).iter().filter_map(|p| Some(std::fs::metadata(p).ok()?.len())).sum(), ..Default::default() };
    for row in index.folders.values().flatten() {
        if row.is_dir() {
            d.folders += 1;
        } else {
            d.files += 1;
            d.size = d.size.saturating_add(row.size);
        }
    }
    let mut methods = BTreeSet::new();
    match family {
        Family::Packed => {
            let archive = open_packed(file)?;
            (d.locked, d.solid) = (archive.needs_password(), archive.is_solid());
            if salvage::is_zip(file) {
                methods.extend(archive.entries().iter().filter(|e| !e.is_dir && e.size > 0).map(|e| zip_method(e.method)));
                d.comment = comment(file).unwrap_or_default();
            } else if is_rar(file) {
                methods.insert(if archive.entries().iter().all(|e| e.method == 0) { t!("Not compressed").to_owned() } else { "RAR".into() });
            } else {
                // Its parts are read as one file only by the other library.
                let secret = password(file).map_or_else(sevenz_rust2::Password::empty, |p| sevenz_rust2::Password::from(p.as_str()));
                if let Ok(all) = sevenz_rust2::Archive::read_with_memory_limit(&mut BufReader::new(File::open(file)?), &secret, 1 << 20) {
                    let ids = all.blocks.iter().flat_map(|b| &b.coders).map(|c| c.encoder_method_id());
                    let names = ids.filter_map(sevenz_rust2::EncoderMethod::by_id).map(|m| m.name());
                    // Helpers of the compressor, and the lock, which has a line of its own.
                    methods.extend(names.filter(|n| !n.starts_with("BCJ") && !n.starts_with("AES") && *n != "DELTA").map(|n| if n == "COPY" { t!("Not compressed").into() } else { n.to_owned() }));
                    d.solid = all.is_solid;
                }
            }
        }
        Family::Tar(packing) | Family::Single(packing) => {
            d.solid = matches!(family, Family::Tar(_)) && !matches!(packing, Packing::None | Packing::Bsdtar | Packing::Deb);
            methods.extend(match packing {
                Packing::None => Some(t!("Not compressed")),
                Packing::Gz => Some("Deflate"),
                Packing::Bz2 => Some("bzip2"),
                Packing::Xz => Some("LZMA2"),
                Packing::Zst => Some("Zstandard"),
                Packing::Lz4 => Some("LZ4"),
                Packing::Lzip | Packing::Lzma => Some("LZMA"),
                Packing::Brotli => Some("Brotli"),
                Packing::Lzw => Some("LZW"),
                Packing::Bsdtar | Packing::Deb => None,
            }.map(str::to_owned));
        }
        Family::Outside => outside::list(file, &mut |m| {
            // "LZX:15" and "Deflate:Maximum": the name comes first.
            if let Some(name) = m.method.split([':', ' ']).next().filter(|n| !n.is_empty() && methods.len() < 6) {
                methods.insert(name.to_owned());
            }
            Ok(())
        })?,
    }
    d.methods = methods.into_iter().collect();
    Ok(d)
}

fn zip_method(n: u16) -> String {
    match n {
        0 => t!("Not compressed").into(),
        1..=6 => t!("Old methods of PKZIP").into(),
        8 => "Deflate".into(),
        9 => "Deflate64".into(),
        12 => "bzip2".into(),
        14 => "LZMA".into(),
        93 => "Zstandard".into(),
        95 => "XZ".into(),
        98 => "PPMd".into(),
        n => n.to_string(),
    }
}

/// The very last thing in a zip.
fn comment(file: &Path) -> Option<String> {
    let mut f = File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(22 + 65535))).ok()?;
    let mut tail = vec![];
    f.read_to_end(&mut tail).ok()?;
    let at = (0..tail.len().checked_sub(21)?).rev().find(|&at| tail[at..].starts_with(b"PK\x05\x06") && at + 22 + usize::from(u16::from_le_bytes([tail[at + 20], tail[at + 21]])) == tail.len())?;
    let text = &tail[at + 22..];
    Some(std::str::from_utf8(text).map_or_else(|_| String::from_utf8_lossy(text).into_owned(), str::to_owned).trim().replace('\0', ""))
}

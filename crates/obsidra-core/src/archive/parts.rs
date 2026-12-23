//! Any file cut into "name.001", "name.002" and so on, and put together again.

use crate::t;
use super::*;
use std::io::Write;

/// "film.mkv.001" and the like, by name only.
pub fn is_part(name: &str) -> bool {
    number(OsStr::new(name)).is_some()
}

/// The whole file's name and the part's number.
fn number(name: &OsStr) -> Option<(&OsStr, usize)> {
    let bytes = name.as_bytes();
    let (base, digits) = bytes.split_at_checked(bytes.len().checked_sub(4)?)?;
    let n = std::str::from_utf8(digits.strip_prefix(b".")?).ok().filter(|d| d.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()?;
    (!base.is_empty() && n > 0).then_some((OsStr::from_bytes(base), n))
}

/// Every part of the set that `part` belongs to, in order. A gap is an error; that the end is missing can't be told.
pub fn parts(part: &Path) -> Result<Vec<PathBuf>> {
    let (base, _) = part.file_name().and_then(number).context(t!("This is not a part of a split file"))?;
    let dir = part.parent().context(t!("This is not a part of a split file"))?;
    let mut found: Vec<(usize, PathBuf)> = vec![];
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if let Some((b, n)) = number(&entry.file_name()) && b == base {
            found.push((n, entry.path()));
        }
    }
    found.sort_unstable();
    if let Some(gap) = found.iter().zip(1..).find(|((n, _), want)| n != want).map(|(_, want)| want) {
        bail!(t!("Part {gap} of “{name}” is missing. Put all parts in one folder.", gap = format_args!("{gap:03}"), name = base.display()));
    }
    Ok(found.into_iter().map(|(_, path)| path).collect())
}

/// All files of the archive that `file` is, or is a part of: "a.7z.001" and on, "a.part1.rar" and on, "a.zip" with "a.z01".
pub fn volumes(file: &Path) -> Vec<PathBuf> {
    if let Ok(parts) = parts(file) {
        return parts;
    }
    let (Some(dir), name) = (file.parent(), file.file_name().unwrap_or_default().to_string_lossy().to_lowercase()) else { return vec![file.into()] };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (base, end) = name.rsplit_once('.').unwrap_or((&name, ""));
    let part = base.rsplit_once(".part").filter(|(_, n)| end == "rar" && digits(n)).map(|(b, _)| b);
    let also = |other: &str| match (part, end) {
        (Some(base), _) => other.strip_prefix(base).and_then(|r| r.strip_prefix(".part")).and_then(|r| r.strip_suffix(".rar")).is_some_and(digits),
        (_, "rar" | "zip") => other.strip_prefix(base).and_then(|r| r.strip_prefix(if end == "rar" { ".r" } else { ".z" })).is_some_and(|n| n.len() == 2 && digits(n)),
        _ => false,
    };
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| also(&e.file_name().to_string_lossy().to_lowercase())).map(|e| e.path()).filter(|p| p != file).collect();
    all.push(file.into());
    all.sort();
    all
}

fn copy(from: &Path, to: &mut dyn Write, meter: &Meter) -> Result<()> {
    let mut file = File::open(from).with_context(|| t!("Could not read {path}", path = from.display()))?;
    let mut buf = vec![0; 256 << 10];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n])?;
        meter.add(n as u64, || from.file_name().unwrap_or_default().to_string_lossy().into_owned())?;
    }
}

/// Cuts a file into parts of `size` bytes beside it. The file itself stays.
pub fn split(file: &Path, size: u64, cancel: &Cancel, tell: OnProgress) -> Result<Vec<PathBuf>> {
    let (dir, name) = (file.parent().context(t!("Pick a file"))?, file.file_name().context(t!("Pick a file"))?);
    let total = std::fs::metadata(file)?.len();
    if size == 0 || total <= size {
        bail!(t!("“{name}” is not bigger than one part", name = name.display()));
    }
    if total.div_ceil(size) > 999 {
        bail!(t!("That size makes more than 999 parts. Choose a bigger one."));
    }
    let scratch = Scratch::new(dir)?;
    let part = scratch.0.join("part");
    let mut out = create::out(&part, size, cancel)?;
    copy(file, &mut out, &Meter::new(total, cancel, tell))?;
    let count = out.finish()?;
    create::place_parts(&part, count, dir, name)
}

/// Puts the parts together into a new file beside them. The parts stay.
pub fn join(part: &Path, cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let parts = parts(part)?;
    let (dir, base) = (part.parent().context(t!("Pick a file"))?, part.file_name().and_then(number).context(t!("Pick a file"))?.0);
    let mut total = 0;
    for p in &parts {
        total += std::fs::metadata(p)?.len();
    }
    if total.saturating_add(extract::KEEP_FREE) > extract::free_space(dir)? {
        bail!(t!("There is not enough free space here for the whole file"));
    }
    let scratch = Scratch::new(dir)?;
    let whole = scratch.0.join("part");
    let mut out = create::out(&whole, u64::MAX, cancel)?;
    let meter = Meter::new(total, cancel, tell);
    for p in &parts {
        copy(p, &mut out, &meter)?;
    }
    out.finish()?;
    place(&create::nth(&whole, 1), dir, base)
}

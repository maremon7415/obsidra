//! Software packages: what they are, what they need, and which files they bring. Installing them is the work of the
//! system's own programs; nothing here runs anything out of one.

use super::words;
use crate::archive;
use crate::covers;
use crate::doc::{Read as Reading, Trouble};
use crate::{Cancel, t};
use std::collections::HashMap;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MOST_FILES: usize = 300_000;
const MOST_ICON: u64 = 4 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Debian,
    Rpm,
    Arch,
    Alpine,
    Android,
    #[default]
    AppImage,
    Flatpak,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Package {
    pub kind: Kind,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub about: String,
    pub arch: String,
    /// Bytes on the disk once it is installed.
    pub size: Option<u64>,
    pub needs: Vec<String>,
    pub maker: String,
    pub licence: String,
    pub home: String,
    /// Where a Flatpak comes from.
    pub source: String,
}

/// Names that end in what no other file does. An Arch package has two endings.
pub fn is_package(name: &str) -> bool {
    let name = name.to_lowercase();
    [".deb", ".rpm", ".apk", ".appimage", ".flatpakref"].iter().any(|e| name.ends_with(e)) || is_arch(&name)
}

pub fn is_arch(name: &str) -> bool {
    name.rsplit_once(".pkg.tar.").is_some_and(|(_, e)| matches!(e, "zst" | "xz" | "gz" | "bz2"))
}

pub fn read(path: &Path) -> Reading<Package> {
    let head = super::head(path, 32)?;
    if head.starts_with(b"!<arch>\n") {
        let mut control = String::new();
        let _ = archive::walk(path, true, &Cancel::default(), |name, _, from| {
            let found = name.file_name().is_some_and(|n| n == "control");
            if found {
                control = text(from);
            }
            !found
        });
        return debian(&control).ok_or(Trouble::Damaged);
    }
    if head.starts_with(b"\xed\xab\xee\xdb") {
        return Rpm::read(path).map(|r| r.about()).ok_or(Trouble::Damaged);
    }
    if head.starts_with(b"PK") {
        return android(path).ok_or(Trouble::Damaged);
    }
    if head.starts_with(b"\x7fELF") {
        return Ok(app_image(path));
    }
    if head.trim_ascii_start().starts_with(b"[") {
        return flatpak(&words(&super::head(path, 1 << 20)?, None)).ok_or(Trouble::Damaged);
    }
    let mut info = String::new();
    let mut seen = 0;
    let _ = archive::walk(path, true, &Cancel::default(), |name, _, from| {
        seen += 1;
        let found = name.file_name().is_some_and(|n| n == ".PKGINFO");
        if found {
            info = text(from);
        }
        // It is always among the first.
        !found && seen < 50
    });
    let kind = if path.to_string_lossy().to_lowercase().ends_with(".apk") { Kind::Alpine } else { Kind::Arch };
    arch(&info, kind).ok_or(Trouble::Damaged)
}

fn text(from: &mut dyn Read) -> String {
    let mut bytes = vec![];
    let _ = from.take(4 << 20).read_to_end(&mut bytes);
    words(&bytes, None)
}

fn debian(control: &str) -> Option<Package> {
    let mut fields: Vec<(String, String)> = vec![];
    for line in control.lines() {
        match (line.starts_with([' ', '\t']), line.split_once(':')) {
            (true, _) => if let Some((_, value)) = fields.last_mut() {
                value.push('\n');
                value.push_str(line.get(1..).filter(|l| *l != ".").unwrap_or_default());
            },
            (_, Some((name, value))) => fields.push((name.to_lowercase(), value.trim().to_owned())),
            _ => {}
        }
    }
    let mut take = |name: &str| fields.iter_mut().find(|f| f.0 == name).map(|f| std::mem::take(&mut f.1)).unwrap_or_default();
    let (summary, about) = { let d = take("description"); d.split_once('\n').map_or((d.clone(), String::new()), |(a, b)| (a.into(), b.trim_end().into())) };
    let needs = [take("pre-depends"), take("depends")].iter().flat_map(|d| d.split(',')).map(|d| d.trim().to_owned()).filter(|d| !d.is_empty()).collect();
    Some(Package {
        kind: Kind::Debian,
        name: Some(take("package")).filter(|n| !n.is_empty())?,
        version: take("version"),
        arch: take("architecture"),
        size: take("installed-size").parse::<u64>().ok().and_then(|k| k.checked_mul(1024)),
        maker: take("maintainer"),
        home: take("homepage"),
        licence: take("license"),
        summary, about: unwrap(&about), needs, source: String::new(),
    })
}

/// Lines that were broken at 80 letters flow again; those that stand in stay as they are.
fn unwrap(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut open = false;
    for line in text.lines() {
        let own = line.trim().is_empty() || line.starts_with([' ', '\t', '*', '-', '•']);
        if !out.is_empty() {
            out.push(if open && !own { ' ' } else { '\n' });
        }
        out.push_str(line.trim_end());
        open = !line.trim().is_empty();
    }
    out
}

fn arch(info: &str, kind: Kind) -> Option<Package> {
    let mut out = Package { kind, ..Package::default() };
    for (name, value) in info.lines().filter_map(|l| l.split_once('=')).map(|(n, v)| (n.trim(), v.trim())) {
        match name {
            "pkgname" => out.name = value.into(),
            "pkgver" => out.version = value.into(),
            "pkgdesc" => out.summary = value.into(),
            "arch" => out.arch = value.into(),
            "size" => out.size = value.parse().ok(),
            "packager" | "maintainer" => out.maker = value.into(),
            "license" => out.licence = [out.licence.as_str(), value].iter().filter(|l| !l.is_empty()).copied().collect::<Vec<_>>().join(", "),
            "url" => out.home = value.into(),
            "depend" if out.needs.len() < 5000 => out.needs.push(value.into()),
            _ => {}
        }
    }
    (!out.name.is_empty()).then_some(out)
}

/// "Name=…" lines of a desktop file or a Flatpak reference, without the translated ones.
fn ini(text: &str) -> HashMap<&str, &str> {
    text.lines().skip_while(|l| !l.starts_with('[')).skip(1).take_while(|l| !l.starts_with('[')).filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect()
}

fn flatpak(text: &str) -> Option<Package> {
    if !text.trim_start().starts_with("[Flatpak Ref]") {
        return None;
    }
    let of = ini(text);
    let get = |name: &str| of.get(name).map(|v| (*v).to_owned()).unwrap_or_default();
    let id = Some(get("Name")).filter(|n| !n.is_empty())?;
    // "Firefox from flathub"
    let name = Some(get("Title")).filter(|t| !t.is_empty()).map(|t| t.split(" from ").next().unwrap_or(&t).to_owned()).unwrap_or(id.clone());
    Some(Package { kind: Kind::Flatpak, name, version: get("Branch"), summary: get("Comment"), about: get("Description"), home: get("Homepage"), source: get("Url"), needs: vec![], ..Package::default() })
}

fn app_image(path: &Path) -> Package {
    let note = covers::squash::app_note(path).map(|b| words(&b, None)).unwrap_or_default();
    let of = ini(&note);
    let get = |name: &str| of.get(name).map(|v| (*v).to_owned()).unwrap_or_default();
    let name = Some(get("Name")).filter(|n| !n.is_empty()).unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    Package { kind: Kind::AppImage, name, version: get("X-AppImage-Version"), summary: get("Comment"), arch: get("X-AppImage-Arch"), size: std::fs::metadata(path).ok().map(|m| m.len()), ..Package::default() }
}

// ---- Android

fn android(path: &Path) -> Option<Package> {
    let mut zip = covers::open_zip(path)?;
    let manifest = covers::member(&mut zip, "AndroidManifest.xml")?;
    let of = attributes(&manifest)?;
    let get = |name: &str| of.get(name).cloned().unwrap_or_default();
    let sdk = Some(get("compileSdkVersionCodename")).filter(|v| !v.is_empty()).map(|v| format!("Android {v}"));
    Some(Package { kind: Kind::Android, name: Some(get("package")).filter(|n| !n.is_empty())?, version: get("versionName"), needs: sdk.into_iter().collect(), ..Package::default() })
}

fn number(bytes: &[u8], at: usize, len: usize) -> Option<usize> {
    Some(bytes.get(at..at.checked_add(len)?)?.iter().rev().fold(0, |n, b| n << 8 | *b as usize))
}

/// The attributes of the first element of Android's packed XML.
fn attributes(xml: &[u8]) -> Option<HashMap<String, String>> {
    let n = |at, len| number(xml, at, len);
    // The table of all texts comes first.
    let table = 8;
    (n(table, 2)? == 1).then_some(())?;
    let (count, wide, texts) = (n(table + 8, 4)?, n(table + 16, 4)? & 0x100 == 0, table + n(table + 20, 4)?);
    let text = |i: usize| -> Option<String> {
        let at = texts + if i < count { n(table + 28 + i * 4, 4)? } else { return None };
        if wide {
            let len = n(at, 2)?.min(4000);
            return Some(String::from_utf16_lossy(&(0..len).map_while(|k| n(at + 2 + k * 2, 2)).map(|u| u as u16).collect::<Vec<_>>()));
        }
        // Two lengths, each of one byte or two.
        let mut at = at + if n(at, 1)? & 0x80 != 0 { 2 } else { 1 };
        let mut len = n(at, 1)?;
        if len & 0x80 != 0 {
            len = (len & 0x7F) << 8 | n(at + 1, 1)?;
            at += 1;
        }
        Some(words(xml.get(at + 1..at + 1 + len)?, None))
    };
    let mut at = table + n(table + 4, 4)?;
    for _ in 0..1000 {
        let (kind, size) = (n(at, 2)?, n(at + 4, 4)?);
        if kind == 0x102 {
            let mut out = HashMap::new();
            let first = at + 16 + n(at + 24, 2)?;
            for i in 0..n(at + 28, 2)?.min(100) {
                let one = first + i * 20;
                let value = match n(one + 15, 1)? { 3 => text(n(one + 16, 4)?), _ => Some(n(one + 16, 4)?.to_string()) };
                if let (Some(name), Some(value)) = (text(n(one + 4, 4)?), value) {
                    out.insert(name, value);
                }
            }
            return Some(out);
        }
        at = at.checked_add(size.max(8))?;
    }
    None
}

// ---- RPM

struct Rpm {
    index: HashMap<usize, (usize, usize, usize)>,
    data: Vec<u8>,
    /// Where the packed files begin.
    payload: u64,
}

impl Rpm {
    fn read(path: &Path) -> Option<Rpm> {
        let mut file = BufReader::new(std::fs::File::open(path).ok()?);
        let mut at = 96;
        // The signature first, filled up to eight bytes, and then what counts.
        for last in [false, true] {
            file.seek(SeekFrom::Start(at)).ok()?;
            let mut head = [0; 16];
            file.read_exact(&mut head).ok()?;
            let big = |at: usize| u32::from_be_bytes(head[at..at + 4].try_into().expect("four")) as usize;
            let (count, size) = (big(8), big(12));
            if head[..3] != [0x8e, 0xad, 0xe8] || count > 100_000 || size > 256 << 20 {
                return None;
            }
            let end = at + 16 + count as u64 * 16 + size as u64;
            if last {
                let mut index = vec![0; count * 16];
                file.read_exact(&mut index).ok()?;
                let mut data = vec![];
                file.take(size as u64).read_to_end(&mut data).ok()?;
                let index = index.chunks(16).map(|e| {
                    let n = |at: usize| u32::from_be_bytes(e[at..at + 4].try_into().expect("four")) as usize;
                    (n(0), (n(4), n(8), n(12)))
                }).collect();
                return Some(Rpm { index, data, payload: end });
            }
            at = end.next_multiple_of(8);
        }
        None
    }

    fn texts(&self, tag: usize) -> Vec<String> {
        let Some(&(kind, at, count)) = self.index.get(&tag).filter(|e| matches!(e.0, 6 | 8 | 9)) else { return vec![] };
        let _ = kind;
        let rest = self.data.get(at..).unwrap_or_default();
        rest.split(|b| *b == 0).take(count.min(MOST_FILES)).map(|t| words(t, None)).collect()
    }

    fn text(&self, tag: usize) -> String {
        self.texts(tag).into_iter().next().unwrap_or_default()
    }

    fn numbers(&self, tag: usize) -> Vec<u64> {
        let Some(&(kind, at, count)) = self.index.get(&tag) else { return vec![] };
        let wide = match kind { 3 => 2, 4 => 4, 5 => 8, _ => return vec![] };
        self.data.get(at..).unwrap_or_default().chunks_exact(wide).take(count.min(MOST_FILES)).map(|c| c.iter().fold(0, |n, b| n << 8 | *b as u64)).collect()
    }

    fn about(&self) -> Package {
        let (names, versions) = (self.texts(1049), self.texts(1050));
        // "rpmlib(…)" is about the program that installs it.
        let mut needs: Vec<String> = names.iter().enumerate().filter(|(_, n)| !n.starts_with("rpmlib(") && !n.starts_with("config(")).map(|(i, n)| match versions.get(i) { Some(v) if !v.is_empty() => format!("{n} {v}"), _ => n.clone() }).collect();
        needs.sort();
        needs.dedup();
        let release = self.text(1002);
        Package {
            kind: Kind::Rpm,
            name: self.text(1000),
            version: if release.is_empty() { self.text(1001) } else { format!("{}-{release}", self.text(1001)) },
            summary: self.text(1004),
            about: unwrap(&self.text(1005)),
            arch: self.text(1022),
            size: self.numbers(5009).first().or(self.numbers(1009).first()).copied(),
            maker: [self.text(1011), self.text(1015)].into_iter().find(|m| !m.is_empty()).unwrap_or_default(),
            licence: self.text(1014),
            home: self.text(1020),
            needs, source: String::new(),
        }
    }

    fn files(&self) -> Vec<(PathBuf, u64)> {
        let (names, places, folders, modes) = (self.texts(1117), self.numbers(1116), self.texts(1118), self.numbers(1030));
        let sizes = Some(self.numbers(5008)).filter(|s| !s.is_empty()).unwrap_or_else(|| self.numbers(1028));
        names.iter().enumerate().filter(|(i, _)| modes.get(*i).is_none_or(|m| m & 0o170_000 != 0o040_000)).map(|(i, name)| {
            let folder = places.get(i).and_then(|p| folders.get(*p as usize)).map_or("", String::as_str);
            (PathBuf::from(format!("{folder}{name}").trim_start_matches('/')), sizes.get(i).copied().unwrap_or(0))
        }).collect()
    }

    /// The packed files are a "cpio": a head of hexadecimal numbers before each.
    fn walk(&self, path: &Path, stop: &Cancel, mut each: impl FnMut(PathBuf, u64, &mut dyn Read)) -> Option<()> {
        let mut file = std::fs::File::open(path).ok()?;
        file.seek(SeekFrom::Start(self.payload)).ok()?;
        let mut from = archive::decode_as(BufReader::with_capacity(256 << 10, file), &self.text(1125)).ok()?;
        while !stop.is_cancelled() {
            let mut head = [0; 110];
            from.read_exact(&mut head).ok()?;
            let n = |i: usize| u64::from_str_radix(std::str::from_utf8(head.get(6 + i * 8..14 + i * 8)?).ok()?, 16).ok();
            (&head[..5] == b"07070").then_some(())?;
            let (size, len) = (n(6)?, n(11).filter(|l| (1..8192).contains(l))?);
            let mut name = vec![0; ((110 + len).next_multiple_of(4) - 110) as usize];
            from.read_exact(&mut name).ok()?;
            let name = words(name[..len as usize - 1].split(|b| *b == 0).next()?, None);
            if name == "TRAILER!!!" {
                return Some(());
            }
            let mut inside = from.by_ref().take(size.next_multiple_of(4));
            each(PathBuf::from(name.trim_start_matches("./")), size, &mut (&mut inside).take(size));
            std::io::copy(&mut inside, &mut std::io::sink()).ok()?;
        }
        None
    }
}

// ---- files

/// How well a picture serves as the icon: those for menus, large but not huge.
fn worth(path: &Path, name: &str) -> u32 {
    let path = path.to_string_lossy();
    let path = path.trim_start_matches("./").trim_start_matches('/');
    let Some((stem, ending)) = path.rsplit_once('.').filter(|p| matches!(p.1, "png" | "svg" | "webp")) else { return 0 };
    let own = stem.rsplit('/').next().is_some_and(|s| s.eq_ignore_ascii_case(name) || s.to_lowercase().ends_with(&format!(".{}", name.to_lowercase())));
    let base = if let Some(rest) = path.strip_prefix("usr/share/icons/hicolor/").filter(|r| r.contains("/apps/")) {
        match rest.split('x').next().and_then(|n| n.parse::<u32>().ok()) {
            Some(n @ 32..=256) => 100 + n,
            Some(n) if n > 256 => 300,
            _ if ending == "svg" && !path.contains("symbolic") => 340,
            _ => 10,
        }
    } else if path.starts_with("usr/share/pixmaps/") {
        90
    } else if path.starts_with("res/") && path.contains("ic_launcher") && ending != "svg" {
        100 + ["ldpi", "mdpi", "-hdpi", "xhdpi", "xxhdpi", "xxxhdpi"].iter().rposition(|d| path.contains(d)).map_or(0, |i| i as u32) * 10 - u32::from(path.contains("ground")) * 60
    } else {
        return 0;
    };
    base + if own { 1000 } else { 0 }
}

/// The files a package brings, and its icon. This may have to unpack all of it.
pub fn contents(path: &Path, about: &Package, stop: &Cancel) -> (Vec<(PathBuf, u64)>, Option<Vec<u8>>) {
    let (mut files, mut icon, mut best) = (vec![], None, 0);
    let mut look = |name: &Path, size: u64, from: &mut dyn Read| {
        let worth = worth(name, &about.name);
        if worth > best && size <= MOST_ICON {
            let mut bytes = vec![];
            if from.take(MOST_ICON).read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                (icon, best) = (Some(bytes), worth);
            }
        }
    };
    match about.kind {
        Kind::AppImage => return (vec![], covers::cover_of_app(path)),
        Kind::Flatpak => {}
        Kind::Rpm => if let Some(rpm) = Rpm::read(path) {
            files = rpm.files();
            if files.iter().any(|f| worth(&f.0, &about.name) > 0) {
                rpm.walk(path, stop, |name, size, from| look(&name, size, from));
            }
        },
        Kind::Android => {
            files = archive::files(path).unwrap_or_default();
            let name = files.iter().max_by_key(|f| worth(&f.0, &about.name)).filter(|f| worth(&f.0, &about.name) > 0).map(|f| f.0.to_string_lossy().into_owned());
            icon = name.and_then(|n| covers::member(&mut covers::open_zip(path)?, &n));
        }
        Kind::Debian | Kind::Arch | Kind::Alpine => {
            let _ = archive::walk(path, false, stop, |name, size, from| {
                look(&name, size, from);
                let name = name.strip_prefix("./").map(Path::to_path_buf).unwrap_or(name);
                // What the package manager keeps for itself.
                if !name.to_string_lossy().starts_with('.') {
                    files.push((name, size));
                }
                files.len() < MOST_FILES
            });
        }
    }
    (files, icon)
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Debian => t!("Debian package"),
            Kind::Rpm => t!("RPM package"),
            Kind::Arch => t!("Arch package"),
            Kind::Alpine => t!("Alpine package"),
            Kind::Android => t!("Android app"),
            Kind::AppImage => t!("AppImage"),
            Kind::Flatpak => t!("Flatpak app"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const HEADERS: usize = 4 << 20;

    fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(vec![]);
        for (name, bytes) in files {
            let mut head = tar::Header::new_gnu();
            head.set_size(bytes.len() as u64);
            head.set_mode(0o644);
            tar.append_data(&mut head, name, *bytes).unwrap();
        }
        tar.into_inner().unwrap()
    }

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(vec![], Default::default());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    fn deb(control: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = b"!<arch>\n".to_vec();
        for (name, bytes) in [("debian-binary", b"2.0\n".to_vec()), ("control.tar.gz", gz(&tar(&[("./control", control.as_bytes())]))), ("data.tar.zst", zstd::encode_all(&tar(files)[..], 3).unwrap())] {
            out.extend(format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 100_644, bytes.len()).bytes());
            out.extend(&bytes);
            out.extend((bytes.len() % 2 == 1).then_some(b'\n'));
        }
        out
    }

    #[test]
    fn debian_packages() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.deb");
        let bytes = deb("Package: hello\nVersion: 1.2-3\nInstalled-Size: 280\nDepends: libc6 (>= 2.34), a | b\nMaintainer: Anna <a@x>\nDescription: says hello\n One line\n goes on.\n .\n  * a point\n", &[("./usr/bin/hello", b"x"), ("./usr/share/icons/hicolor/48x48/apps/other.png", b"no"), ("./usr/share/icons/hicolor/48x48/apps/hello.png", b"yes"), ("./usr/share/icons/hicolor/256x256/apps/other.png", b"no")]);
        std::fs::write(&path, &bytes).unwrap();
        let p = read(&path).unwrap();
        assert_eq!((p.name.as_str(), p.version.as_str(), p.size, p.needs.len(), p.summary.as_str()), ("hello", "1.2-3", Some(280 << 10), 2, "says hello"));
        assert_eq!(p.about, "One line goes on.\n\n * a point");
        let (files, icon) = contents(&path, &p, &Cancel::default());
        assert_eq!((files.len(), files[0].clone(), icon.as_deref()), (4, (PathBuf::from("usr/bin/hello"), 1), Some(&b"yes"[..])));
        // Large files don't stop it.
        let big = vec![7; HEADERS + 1000];
        std::fs::write(&path, deb("Package: b\n", &[("a", &big), ("b", b"x")])).unwrap();
        assert_eq!(contents(&path, &read(&path).unwrap(), &Cancel::default()).0.len(), 2);
        std::fs::write(&path, &bytes).unwrap();
        // The archive reader shows the same files, and leaves the package alone.
        let mut there: Vec<_> = archive::files(&path).unwrap().into_iter().map(|f| f.0).collect();
        there.sort();
        assert_eq!(there.len(), 4);
        assert!(archive::is_archive("a.deb") && !archive::may_change(&path));
        for cut in (0..bytes.len()).step_by(97) {
            std::fs::write(&path, &bytes[..cut]).unwrap();
            if let Ok(p) = read(&path) {
                contents(&path, &p, &Cancel::default());
            }
        }
    }

    #[test]
    fn packages_of_arch_and_alpine() {
        let t = tempfile::tempdir().unwrap();
        let info = b"# made by\npkgname = foo\npkgver = 1-1\npkgdesc = Does = things\nsize = 12\nlicense = MIT\nlicense = GPL\ndepend = glibc\ndepend = sh\n";
        let path = t.path().join("foo-1-1-any.pkg.tar.zst");
        std::fs::write(&path, zstd::encode_all(&tar(&[(".PKGINFO", info), ("usr/a", b"12")])[..], 3).unwrap()).unwrap();
        let p = read(&path).unwrap();
        assert_eq!((p.kind, p.summary.as_str(), p.licence.as_str(), p.needs.len()), (Kind::Arch, "Does = things", "MIT, GPL", 2));
        assert_eq!(contents(&path, &p, &Cancel::default()).0, [(PathBuf::from("usr/a"), 2)]);
        let path = t.path().join("foo.apk");
        std::fs::write(&path, gz(&tar(&[(".PKGINFO", info)]))).unwrap();
        assert_eq!(read(&path).unwrap().kind, Kind::Alpine);
        assert!(is_package("A.pkg.tar.xz") && is_package("x.AppImage") && !is_package("x.tar.zst"));
    }

    /// A head of an RPM with these entries.
    fn header(entries: &[(u32, u32, u32, Vec<u8>)]) -> Vec<u8> {
        let (mut index, mut data) = (vec![], vec![]);
        for (tag, kind, count, bytes) in entries {
            while *kind == 4 && data.len() % 4 != 0 {
                data.push(0);
            }
            index.extend([*tag, *kind, data.len() as u32, *count].iter().flat_map(|n| n.to_be_bytes()));
            data.extend(bytes);
        }
        [&[0x8e, 0xad, 0xe8, 1, 0, 0, 0, 0][..], &(entries.len() as u32).to_be_bytes(), &(data.len() as u32).to_be_bytes(), &index, &data].concat()
    }

    #[test]
    fn rpm_packages() {
        let text = |tag, s: &str| (tag, 6, 1, format!("{s}\0").into_bytes());
        let mut cpio = vec![];
        for (name, bytes) in [("./usr/share/pixmaps/foo.png", &b"icon!"[..]), ("TRAILER!!!", b"")] {
            let hex = |n: usize| format!("{n:08x}");
            cpio.extend(format!("070701{}{}{}{}{}{}{}{}{}{}{}{}{}", hex(1), hex(0o100_644), hex(0), hex(0), hex(1), hex(0), hex(bytes.len()), hex(0), hex(0), hex(0), hex(0), hex(name.len() + 1), hex(0)).bytes());
            cpio.extend(name.bytes().chain([0]));
            cpio.resize(cpio.len().next_multiple_of(4), 0);
            cpio.extend(bytes);
            cpio.resize(cpio.len().next_multiple_of(4), 0);
        }
        let head = header(&[text(1000, "foo"), text(1001, "2"), text(1002, "1.fc"), text(1125, "zstd"), (1009, 4, 1, 77u32.to_be_bytes().into()), (1049, 8, 2, b"rpmlib(x)\0libz\0".into()), (1050, 8, 2, b"\0>1\0".into()), (1117, 8, 1, b"foo.png\0".into()), (1118, 8, 1, b"/usr/share/pixmaps/\0".into()), (1116, 4, 1, 0u32.to_be_bytes().into()), (1028, 4, 1, 5u32.to_be_bytes().into())]);
        let signature = header(&[text(1, "abc")]);
        let mut file = b"\xed\xab\xee\xdb".to_vec();
        file.resize(96, 0);
        file.extend(&signature);
        file.resize(file.len().next_multiple_of(8), 0);
        file.extend(&head);
        file.extend(zstd::encode_all(&cpio[..], 3).unwrap());
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("foo.rpm");
        std::fs::write(&path, &file).unwrap();
        let p = read(&path).unwrap();
        assert_eq!((p.name.as_str(), p.version.as_str(), p.size, p.needs.as_slice()), ("foo", "2-1.fc", Some(77), &["libz >1".to_owned()][..]));
        assert_eq!(contents(&path, &p, &Cancel::default()), (vec![(PathBuf::from("usr/share/pixmaps/foo.png"), 5)], Some(b"icon!".to_vec())));
        for seed in 0..300usize {
            let mut bad = file.clone();
            (0..8).for_each(|k| { let at = 96 + (seed * 7919 + k * 613) % (bad.len() - 96); bad[at] = (seed * 37 + k) as u8 });
            std::fs::write(&path, &bad[..bad.len() - seed % 50]).unwrap();
            if let Ok(p) = read(&path) {
                contents(&path, &p, &Cancel::default());
            }
        }
    }

    #[test]
    fn other_packages() {
        let p = flatpak("[Flatpak Ref]\nTitle=Foo from flathub\nName=org.foo\nBranch=stable\nUrl=https://x\nIcon=https://x/i.png\n[Other]\nName=no\n").unwrap();
        assert_eq!((p.name.as_str(), p.version.as_str(), p.source.as_str()), ("Foo", "stable", "https://x"));
        assert!(flatpak("[Desktop Entry]\nName=x").is_none());
        // Android's packed XML: texts, then <manifest package="a.b" versionCode="7">.
        let texts = ["package", "versionCode", "a.b"];
        let le = |v: &[u32]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let (mut places, mut data) = (vec![], vec![]);
        for s in texts {
            places.push(data.len() as u32);
            data.extend([s.len() as u8, s.len() as u8]);
            data.extend(s.bytes().chain([0]));
        }
        data.resize(data.len().next_multiple_of(4), 0);
        let size = 28 + 12 + data.len() as u32;
        let table = [le(&[0x001C_0001, size, 3, 0, 0x100, 40, 0]), le(&places), data].concat();
        let element = [le(&[0x0010_0102, 36 + 40, 1, u32::MAX, u32::MAX, 0, 0x0014_0014, 2, 0]), le(&[u32::MAX, 0, 2, 0x0300_0008, 2]), le(&[u32::MAX, 1, u32::MAX, 0x1000_0008, 7])].concat();
        let xml = [le(&[0x0008_0003, 8 + table.len() as u32 + element.len() as u32]), table, element].concat();
        let of = attributes(&xml).unwrap();
        assert_eq!((of["package"].as_str(), of["versionCode"].as_str()), ("a.b", "7"));
        for cut in 0..xml.len() {
            attributes(&xml[..cut]);
        }
    }
}

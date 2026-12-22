//! What the properties window needs: sizes, permissions, checksums.

use super::{Control, Failure, Report, copy, sys};
use rayon::prelude::*;
use sha2::Digest;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Counted while the walk runs; read it from another thread at any time.
#[derive(Default)]
pub struct Usage {
    pub files: AtomicU64,
    pub folders: AtomicU64,
    pub bytes: AtomicU64,
    pub on_disk: AtomicU64,
    /// Folders that could not be opened.
    pub locked: AtomicU64,
}

pub fn measure(paths: &[PathBuf], usage: &Usage, ctl: &Control) {
    fn walk(path: &Path, usage: &Usage, ctl: &Control) {
        let Ok(st) = std::fs::symlink_metadata(path) else { return };
        if ctl.canceller().is_cancelled() {
            return;
        }
        usage.on_disk.fetch_add(st.blocks() * 512, Relaxed);
        if !st.is_dir() {
            usage.files.fetch_add(1, Relaxed);
            usage.bytes.fetch_add(st.len(), Relaxed);
            return;
        }
        usage.folders.fetch_add(1, Relaxed);
        match std::fs::read_dir(path) {
            Ok(dir) => dir.flatten().map(|e| e.path()).collect::<Vec<_>>().par_iter().with_min_len(16).for_each(|p| walk(p, usage, ctl)),
            Err(_) => _ = usage.locked.fetch_add(1, Relaxed),
        }
    }
    let go = || paths.par_iter().for_each(|p| walk(p, usage, ctl));
    // Not the shared pool: a huge folder must not hold up listings.
    match rayon::ThreadPoolBuilder::new().num_threads(4).build() {
        Ok(pool) => pool.install(go),
        Err(_) => go(),
    }
}

/// Sets and clears permission bits. Inside folders "execute" is only given to folders and to files that
/// already had it, so opening up a folder does not turn every document into a program.
pub fn set_mode(paths: &[PathBuf], set: u32, clear: u32, inside: bool, ctl: &Control) -> Report {
    let cx = copy::Cx::new(ctl);
    let mut report = Report::default();
    let one = |path: &Path, st: &std::fs::Metadata, top: bool| {
        if st.is_symlink() {
            return None;
        }
        let old = st.mode() & 0o7777;
        let set = if top || st.is_dir() || old & 0o111 != 0 { set } else { set & !0o111 };
        let new = old & !clear | set;
        let done = if new == old { Ok(()) } else { std::fs::set_permissions(path, PermissionsExt::from_mode(new)) };
        done.err().map(|e| Failure::new(path.into(), &e))
    };
    for path in paths {
        // A link has no permissions of its own: what was picked means its target.
        let path = &if path.is_symlink() { path.canonicalize().unwrap_or_else(|_| path.clone()) } else { path.clone() };
        let tree = if inside { copy::scan(path, &cx, true) } else { std::fs::symlink_metadata(path).map(|st| copy::Tree { files: vec![copy::Node { rel: PathBuf::new(), st }], ..Default::default() }) };
        match tree {
            Ok(tree) => {
                ctl.add_total(tree.count(), 0);
                // Children first: a folder may lose the right to be entered.
                for node in tree.files.iter().chain(tree.dirs.iter().rev()) {
                    if ctl.check().is_err() {
                        report.cancelled = true;
                        return report;
                    }
                    report.failed.extend(one(&copy::at(path, &node.rel), &node.st, node.rel.as_os_str().is_empty()));
                    ctl.advance(1, 0);
                }
                for (rel, e) in tree.failed {
                    report.failed.push(Failure::new(copy::at(path, &rel), &e));
                }
            }
            Err(e) => report.failed.push(Failure::new(path.clone(), &e)),
        }
    }
    report
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sums {
    pub md5: String,
    pub sha256: String,
    pub blake3: String,
}

/// All three in one read of the file.
pub fn checksums(path: &Path, ctl: &Control) -> io::Result<Sums> {
    let mut file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Only files have checksums."));
    }
    ctl.add_total(1, file.metadata()?.len());
    let (mut md5, mut sha256, mut blake3) = (md5::Md5::new(), sha2::Sha256::new(), blake3::Hasher::new());
    let mut buffer = vec![0; 1 << 20];
    loop {
        ctl.check()?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let data = &buffer[..n];
        rayon::join(|| md5.update(data), || rayon::join(|| sha256.update(data), || blake3.update(data)));
        ctl.advance(0, n as u64);
    }
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    Ok(Sums { md5: hex(&md5.finalize()), sha256: hex(&sha256.finalize()), blake3: blake3.finalize().to_string() })
}

/// The name of a user or group; the number when it has none.
pub fn owner_name(id: u32, group: bool) -> String {
    let mut buffer = vec![0 as libc::c_char; 16 << 10];
    let (at, len) = (buffer.as_mut_ptr(), buffer.len());
    // SAFETY: the structs and the buffer they point into live until the name is copied out.
    unsafe {
        let name = if group {
            let (mut entry, mut found) = (std::mem::zeroed::<libc::group>(), std::ptr::null_mut());
            libc::getgrgid_r(id, &mut entry, at, len, &mut found);
            if found.is_null() { std::ptr::null() } else { entry.gr_name }
        } else {
            let (mut entry, mut found) = (std::mem::zeroed::<libc::passwd>(), std::ptr::null_mut());
            libc::getpwuid_r(id, &mut entry, at, len, &mut found);
            if found.is_null() { std::ptr::null() } else { entry.pw_name }
        };
        if name.is_null() { id.to_string() } else { std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned() }
    }
}

/// Only the owner and root may change permissions.
pub fn may_change(uid: u32) -> bool {
    let me = sys::uid();
    me == 0 || me == uid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_sizes_and_modes() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        std::fs::create_dir(p("d")).unwrap();
        std::fs::write(p("d/doc"), "abc").unwrap();
        std::fs::write(p("d/tool"), "#!").unwrap();
        std::fs::set_permissions(p("d/tool"), PermissionsExt::from_mode(0o700)).unwrap();
        std::fs::set_permissions(p("d/doc"), PermissionsExt::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink("doc", p("d/link")).unwrap();
        let ctl = Control::default();

        let sums = checksums(&p("d/doc"), &ctl).unwrap();
        assert_eq!(sums.md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(sums.sha256, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(sums.blake3.starts_with("6437b3ac38465133"));

        let usage = Usage::default();
        measure(&[p("d")], &usage, &ctl);
        assert_eq!((usage.files.load(Relaxed), usage.folders.load(Relaxed), usage.bytes.load(Relaxed)), (3, 1, 3 + 2 + 3));

        assert!(set_mode(&[p("d")], 0o055, 0o007, true, &ctl).failed.is_empty());
        let mode = |n: &str| std::fs::metadata(p(n)).unwrap().mode() & 0o777;
        assert_eq!((mode("d"), mode("d/tool"), mode("d/doc")), (0o755, 0o755, 0o644));
        set_mode(&[p("d/link")], 0, 0o044, false, &ctl);
        assert_eq!(mode("d/doc"), 0o600);
        assert_eq!(owner_name(0, false), "root");
        assert_eq!(owner_name(4_000_000_000, true), "4000000000");
    }
}

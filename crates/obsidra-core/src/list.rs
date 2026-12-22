//! Reading a folder. Names come from one readdir pass, then the stats run on every core.

use crate::entry::{Entry, Kind};
use rayon::prelude::*;
use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::sync::Arc;

pub fn list_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let handle = std::fs::File::open(dir)?;
    let names = std::fs::read_dir(dir)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
    let dir: Arc<Path> = dir.into();
    let fd = handle.as_raw_fd();
    let one = |name: OsString| stat_at(fd, &dir, name);
    // A file deleted between the two passes is simply left out.
    Ok(if names.len() < 256 {
        names.into_iter().filter_map(one).collect()
    } else {
        names.into_par_iter().with_min_len(128).filter_map(one).collect()
    })
}

/// One path as an entry; None when it does not exist.
pub fn entry_for(path: &Path) -> Option<Entry> {
    let dir: Arc<Path> = path.parent()?.into();
    let name = path.file_name()?.to_owned();
    let mut entry = stat_at(libc::AT_FDCWD, &dir, path.as_os_str().to_owned())?;
    entry.name = name;
    Some(entry)
}

fn statx(fd: RawFd, name: &CString, flags: i32) -> Option<libc::statx> {
    let mut out = std::mem::MaybeUninit::<libc::statx>::zeroed();
    let mask = libc::STATX_BASIC_STATS | libc::STATX_BTIME;
    // SAFETY: `name` is NUL-terminated and `out` is a writable statx buffer.
    let ok = unsafe { libc::statx(fd, name.as_ptr(), flags | libc::AT_NO_AUTOMOUNT, mask, out.as_mut_ptr()) } == 0;
    // SAFETY: zeroed is a valid statx, and the kernel filled it in on success.
    ok.then(|| unsafe { out.assume_init() })
}

fn stat_at(fd: RawFd, dir: &Arc<Path>, name: OsString) -> Option<Entry> {
    let cname = CString::new(name.as_bytes()).ok()?;
    let own = statx(fd, &cname, libc::AT_SYMLINK_NOFOLLOW)?;
    let is_link = own.stx_mode as u32 & libc::S_IFMT == libc::S_IFLNK;
    let target = if is_link { statx(fd, &cname, 0) } else { None };
    let broken = is_link && target.is_none();
    let st = target.unwrap_or(own);
    let kind = match st.stx_mode as u32 & libc::S_IFMT {
        libc::S_IFDIR => Kind::Dir,
        libc::S_IFREG | libc::S_IFLNK => Kind::File,
        _ => Kind::Special,
    };
    Some(Entry {
        dir: dir.clone(),
        name: OsString::from_vec(cname.into_bytes()),
        kind,
        is_link,
        broken,
        size: if kind == Kind::Dir { 0 } else { st.stx_size },
        modified: st.stx_mtime.tv_sec,
        created: (st.stx_mask & libc::STATX_BTIME != 0).then_some(st.stx_btime.tv_sec),
        mode: st.stx_mode as u32,
        uid: st.stx_uid,
        gid: st.stx_gid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_links_and_odd_names() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a.txt"), "hey").unwrap();
        std::fs::create_dir(t.path().join("d")).unwrap();
        std::os::unix::fs::symlink("d", t.path().join("to-dir")).unwrap();
        std::os::unix::fs::symlink("gone", t.path().join("dead")).unwrap();
        std::fs::write(t.path().join(OsString::from_vec(vec![b'x', 0xff])), "").unwrap();
        let l = list_dir(t.path()).unwrap();
        assert_eq!(l.len(), 5);
        let get = |n: &str| l.iter().find(|e| e.name == n).unwrap();
        assert_eq!(get("a.txt").size, 3);
        assert!(get("to-dir").is_dir() && get("to-dir").is_link);
        assert!(get("dead").broken);
        assert!(entry_for(&t.path().join("d")).unwrap().is_dir());
        assert!(entry_for(&t.path().join("nope")).is_none());
    }
}

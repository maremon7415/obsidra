//! Which folders are on another computer. There every question takes a trip over the network, and one that went away
//! answers none of them, so its work must never stand in the way of the work on local disks.

use crate::ops::sys;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// NFS, the three of SMB, AFS, Coda, Ceph, 9p, and folders that are not mounted before someone goes in.
const KINDS: [u64; 9] = [0x6969, 0x517B, 0xFF53_4D42, 0xFE53_4D42, 0x5346_414F, 0x7375_7245, 0x00C3_6400, 0x0102_1997, 0x0187];
/// The desktop's own shares, sshfs and cloud drives, but also NTFS on a stick.
const FUSE: u64 = 0x6573_5546;

/// Asks the file system, which may take its time: not for the interface thread.
pub fn is_far(path: &Path) -> bool {
    sys::statfs(path).is_some_and(|fs| match fs.f_type as u64 & 0xFFFF_FFFF {
        // What is on a real disk has the number of that disk; the others are made up and begin with zero.
        FUSE => path.metadata().is_ok_and(|m| libc::major(m.dev()) == 0),
        kind => KINDS.contains(&kind),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_folders_are_near() {
        assert!(!super::is_far(std::env::temp_dir().as_path()) && !super::is_far("/proc".as_ref()) && !super::is_far("/nope".as_ref()));
    }
}

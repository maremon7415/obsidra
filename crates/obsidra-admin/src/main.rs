//! Does one job with files as root. Started by `pkexec`, after polkit asked for an administrator's
//! password, and only ever by the app: there is nothing here for people to run.
//!
//! # Threat model
//!
//! Who is trusted: root, the kernel, polkit, and the person who typed the password, for the job on their
//! screen. polkit remembers that password for a few minutes (`auth_admin_keep`), so during that time any
//! program of the same person's session can start this helper as well. That is the deal with every polkit
//! action of this kind, and the reason the list of jobs is closed: files only, never a command to run.
//!
//! Who is not trusted: every other user, every other program, and the contents of any folder that
//! somebody other than root can write to.
//!
//! What could go wrong, and what stops it:
//!
//! - *Swapped folders and links.* While we work in someone's folder, they can replace a part of the path
//!   by a link to `/etc`. So no path is ever used twice: `walk` opens it one name at a time, never through
//!   a link, unless that link is in a folder only root can change. After that everything happens relative
//!   to the open folder, and every step into a tree is an `openat` that refuses links.
//! - *Hard links.* A second name for someone else's file in a user's folder must not get that file a new
//!   owner. Files with several names there are left alone unless they belong to the folder's owner.
//! - *New ways to become root.* Set-user-id, set-group-id on files, and file capabilities are never
//!   created: not by copying, not by changing permissions, not by saving an edited file. What lands in
//!   a folder of root belongs to root and can not be changed by others.
//! - *Things that are not files.* Devices are never copied or opened. `/`, the system's own top folders,
//!   `/proc`, `/sys` and `/dev` are never deleted, moved or written to, and work stops at other drives
//!   mounted inside a folder.
//! - *Reading and writing for the user.* The user's side of `Read` and `Write` is opened with the user's
//!   own rights, so the kernel decides what they may reach.
//! - *Half a file.* Contents go into a new file next to the old one, which then takes its place at once.
//! - *What is handed to us.* The environment, inherited files, the working folder and limits are reset
//!   before anything else. The job comes on stdin, so it does not show up in the list of processes, and its
//!   length is limited. No program is started, ever.

#![deny(unsafe_op_in_unsafe_fn)]

mod walk;
mod work;

use obsidra_core::mark;
use obsidra_core::admin::{Event, Job, Say};
use obsidra_core::ops::{Answer, Choice, Control};
use std::io::{BufRead, Read, Write};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// A job names files; one with a hundred thousand of them still fits.
const LONGEST: u64 = 64 << 20;

/// The user this is done for.
pub struct User {
    pub uid: u32,
    pub gid: u32,
}

/// Leaves nothing of what the caller set up, and finds out who that is.
fn settle_in() -> Result<User, &'static str> {
    // SAFETY: no other thread is running yet; plain system calls with values, or with structs that live
    // until the call returns.
    unsafe {
        libc::close_range(3, libc::c_uint::MAX, 0);
        libc::umask(0o077);
        let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        libc::setrlimit(libc::RLIMIT_CORE, &none);
        let mut files: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut files);
        files.rlim_cur = files.rlim_max.min(8192);
        libc::setrlimit(libc::RLIMIT_NOFILE, &files);
        let all = libc::rlimit { rlim_cur: libc::RLIM_INFINITY, rlim_max: libc::RLIM_INFINITY };
        libc::setrlimit(libc::RLIMIT_FSIZE, &all);
    }
    let uid = std::env::var("PKEXEC_UID").ok().and_then(|u| u.parse::<u32>().ok());
    for (name, _) in std::env::vars_os().collect::<Vec<_>>() {
        // SAFETY: still the only thread.
        unsafe { std::env::remove_var(name) };
    }
    // SAFETY: as above.
    unsafe { std::env::set_var("PATH", "/usr/sbin:/usr/bin:/sbin:/bin") };
    std::env::set_current_dir("/").map_err(|_| mark!("The root folder can not be entered."))?;
    // SAFETY: always succeeds.
    let me = unsafe { libc::geteuid() };
    // Tests run it as themselves. A released helper is root or nothing.
    if cfg!(debug_assertions) && me != 0 {
        // SAFETY: always succeeds.
        return Ok(User { uid: me, gid: unsafe { libc::getegid() } });
    }
    let uid = uid.filter(|_| me == 0).ok_or(mark!("Obsidra starts this program when it needs it."))?;
    // SAFETY: the struct and the buffer it points into live until the number is copied out.
    let gid = unsafe {
        let mut buffer = vec![0 as libc::c_char; 16 << 10];
        let (mut entry, mut found) = (std::mem::zeroed::<libc::passwd>(), std::ptr::null_mut());
        libc::getpwuid_r(uid, &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found);
        if found.is_null() { None } else { Some(entry.pw_gid) }
    };
    Ok(User { uid, gid: gid.ok_or(mark!("The user who asked is not known here."))? })
}

static OUT: Mutex<()> = Mutex::new(());

/// False when nobody listens any more.
fn tell(event: &Event) -> bool {
    let _one = OUT.lock().unwrap_or_else(|e| e.into_inner());
    let mut line = serde_json::to_vec(event).expect("events are plain data");
    line.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&line).and_then(|()| out.flush()).is_ok()
}

fn read_line(input: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut line = vec![];
    let n = input.take(LONGEST).read_until(b'\n', &mut line).ok()?;
    (n > 0 && line.ends_with(b"\n")).then_some(line)
}

/// Listens to the app until it stops talking, which means: stop.
fn listen(ctl: Control) -> Receiver<Choice> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Some(Ok(say)) = read_line(&mut input).map(|l| serde_json::from_slice(&l)) {
            match say {
                Say::Pause(on) => ctl.pause(on),
                Say::Answer(choice) => _ = tx.send(choice),
            }
        }
        ctl.cancel();
        drop(tx);
        // Time to remove what is unfinished, but never a process that stays behind.
        std::thread::sleep(Duration::from_secs(20));
        std::process::exit(1);
    });
    rx
}

fn main() {
    let user = match settle_in() {
        Ok(user) => user,
        Err(why) => {
            eprintln!("obsidra-admin: {why}");
            std::process::exit(2);
        }
    };
    let Some(job) = read_line(&mut std::io::stdin().lock()).and_then(|l| serde_json::from_slice::<Job>(&l).ok()) else {
        tell(&Event::Refused(mark!("The request was not understood. The app and its helper may be of different versions.").into()));
        std::process::exit(2);
    };
    let ctl = Control::default();
    let answers = listen(ctl.clone());
    let watched = ctl.clone();
    std::thread::spawn(move || {
        let mut last = watched.progress();
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let now = watched.progress();
            if now != last && !tell(&Event::Progress(now.clone())) {
                watched.cancel();
            }
            last = now;
        }
    });
    let ask = |conflict: &obsidra_core::ops::Conflict| {
        tell(&Event::Ask(Box::new(conflict.clone())));
        answers.recv().unwrap_or(Choice { answer: Answer::Cancel, for_all: false })
    };
    let last = work::run(job, &user, &ctl, &ask, &|event| _ = tell(&event));
    std::process::exit(if tell(&last) { 0 } else { 1 });
}

//! Cloud drives through rclone: which ones are set up, and mounting them as folders.
//!
//! Accounts and their keys belong to rclone. Nothing here reads its settings file, and what it prints when it makes a
//! new drive is thrown away, since the key is part of it. The mounts themselves are the only state: every one lies in
//! a folder that only the user can enter, next to a socket on which its rclone answers questions.

use crate::{lang::tr, mark, t};
use crate::{Cancel, child};
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    /// rclone's word for it, such as "drive".
    pub kind: String,
}

impl Remote {
    /// "Google Drive" for "drive".
    pub fn service(&self) -> &str {
        match self.kind.as_str() {
            "drive" => "Google Drive",
            "onedrive" => "OneDrive",
            "dropbox" => "Dropbox",
            "webdav" => "WebDAV",
            "s3" => "S3 storage",
            "box" => "Box",
            "pcloud" => "pCloud",
            "mega" => "MEGA",
            "protondrive" => "Proton Drive",
            "iclouddrive" => "iCloud Drive",
            "b2" => "Backblaze B2",
            "google photos" => "Google Photos",
            "sftp" => "SSH (sftp)",
            "ftp" => "FTP",
            "smb" => t!("Windows share"),
            "crypt" => t!("Encrypted drive"),
            other => other,
        }
    }
}

fn rclone() -> Command {
    let mut command = Command::new("rclone");
    // Nobody is there to answer a question in a terminal.
    command.arg("--ask-password=false");
    command
}

fn ask(args: &[&str]) -> anyhow::Result<child::Said> {
    child::run(rclone().args(args), Duration::from_secs(20), 1 << 20, &Cancel::default(), |_| {}).context(t!("rclone did not answer"))
}

pub fn remotes() -> anyhow::Result<Vec<Remote>> {
    let said = ask(&["listremotes", "--long"])?;
    if !said.ok {
        bail!("{}", reason(&said.err));
    }
    Ok(parse_remotes(&String::from_utf8_lossy(&said.out)))
}

/// "My drive:   drive   What the user wrote about it"
fn parse_remotes(text: &str) -> Vec<Remote> {
    let mut all: Vec<Remote> = text
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            // The kind is one word but for this one.
            let kind = if rest.trim_start().starts_with("google photos") { "google photos" } else { rest.split_whitespace().next().unwrap_or_default() };
            // The name becomes the name of a folder.
            let safe = !name.is_empty() && name != "." && name != ".." && !name.contains('/');
            safe.then(|| Remote { name: name.into(), kind: kind.into() })
        })
        .collect();
    all.sort_by_key(|r| r.name.to_lowercase());
    all
}

/// Where rclone keeps its settings, to notice when they change.
pub fn settings_file() -> Option<PathBuf> {
    let said = ask(&["config", "file"]).ok()?;
    String::from_utf8_lossy(&said.out).lines().map(Path::new).find(|p| p.is_absolute()).map(Path::to_owned)
}

/// The last thing it said, without the date and its own marks.
fn reason(said: &str) -> String {
    let line = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(t!("it gave no reason"));
    let line = line.split_once("CRITICAL: ").or_else(|| line.split_once("ERROR : ")).or_else(|| line.split_once("Fatal error: ")).map_or(line, |l| l.1);
    plain(line)
}

/// What `mount` says when the key of a drive has run out.
pub const EXPIRED: &str = mark!("The sign-in is no longer valid.");

fn plain(why: &str) -> String {
    let low = why.to_lowercase();
    if low.contains("unable to decrypt configuration") || low.contains("password") && low.contains("config") {
        return t!("The settings of rclone are locked with a password. Name a command that gives it in RCLONE_PASSWORD_COMMAND.").into();
    }
    if ["invalid_grant", "token expired", "empty token", "couldn't fetch token", "unauthorized", "invalid_access_token", " 401"].iter().any(|w| low.contains(w)) {
        return tr(EXPIRED).into();
    }
    if ["no such host", "network is unreachable", "i/o timeout", "connection refused", "deadline exceeded"].iter().any(|w| low.contains(w)) {
        return t!("It can't be reached. Check the connection.").into();
    }
    t!("rclone says: {why}", why = why.trim())
}

/// The mounts of one session, all below one folder.
#[derive(Clone)]
pub struct Drives {
    base: PathBuf,
}

/// Why a drive is still there.
#[derive(Debug, PartialEq, Eq)]
pub enum Held {
    /// This many files are not in the cloud yet.
    Uploading(u64),
    /// Some program has a file or folder of it open.
    InUse,
    Failed(String),
}

impl Drives {
    /// `runtime`: a folder that only the user can enter, and that is gone after a restart.
    pub fn new(runtime: &Path) -> Self {
        Drives { base: runtime.join("obsidra/cloud") }
    }

    pub fn folder(&self, name: &str) -> PathBuf {
        self.base.join(name)
    }

    /// The name of a socket may be about 100 bytes long, that of a drive any length.
    fn socket(&self, name: &str) -> PathBuf {
        let mut hash = DefaultHasher::new();
        name.hash(&mut hash);
        self.base.with_file_name(format!("{:016x}", hash.finish()))
    }

    /// Whose folder this is, when it is the top of one of our mounts.
    pub fn name_of(&self, folder: &Path) -> Option<String> {
        folder.strip_prefix(&self.base).ok().filter(|n| n.components().count() == 1)?.to_str().map(str::to_owned)
    }

    /// Reads only the kernel's table, never a drive.
    pub fn mounted(&self) -> Vec<String> {
        self.table_mounts(&fs::read_to_string("/proc/self/mounts").unwrap_or_default())
    }

    fn table_mounts(&self, table: &str) -> Vec<String> {
        let at = |line: &str| Some(line.split(' ').nth(1)?.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\"));
        table.lines().filter_map(at).filter_map(|at| self.name_of(Path::new(&at))).collect()
    }

    /// Mounts it and looks into it once, so that what is wrong is known at once and in words. `gone` is called when the
    /// mount ends, for whatever reason.
    pub fn mount(&self, name: &str, cancel: &Cancel, gone: impl FnOnce() + Send + 'static) -> anyhow::Result<PathBuf> {
        let (folder, socket) = (self.folder(name), self.socket(name));
        if self.mounted().iter().any(|m| m == name) {
            if self.call(name, "rc/noop", &json!({}), Duration::from_secs(3), cancel).is_ok() {
                return Ok(folder);
            }
            // Its rclone died and left the folder behind.
            _ = fusermount(&folder, true);
        }
        self.prepare(&folder)?;
        _ = fs::remove_file(&socket);
        let log = socket.with_extension("log");
        let messages = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&log)?;
        let mut child = rclone()
            .args(["mount", &format!("{name}:")])
            .arg(&folder)
            .args(["--vfs-cache-mode", "writes", "--dir-cache-time", "1m", "--contimeout", "10s", "--timeout", "30s", "--low-level-retries", "3", "--log-level", "ERROR"])
            // The folder around the socket keeps everyone else out.
            .args(["--rc", "--rc-no-auth", "--rc-addr", &format!("unix://{}", socket.display())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(messages)
            .process_group(0)
            .spawn()
            .context(t!("rclone did not start"))?;
        let end = Instant::now() + Duration::from_secs(20);
        while !(self.mounted().iter().any(|m| m == name) && socket.exists()) {
            let stopped = child.try_wait()?.is_some();
            if stopped || cancel.is_cancelled() || Instant::now() > end {
                if !stopped {
                    _ = child.kill();
                    _ = child.wait();
                    _ = fusermount(&folder, true);
                }
                let said = fs::read_to_string(&log).unwrap_or_default();
                self.clear(name);
                if cancel.is_cancelled() {
                    bail!(t!("Cancelled"));
                }
                if said.contains("fusermount") {
                    bail!(t!("Mounting needs the package fuse3, which is not installed."));
                }
                bail!("{}", if stopped { reason(&said) } else { t!("rclone did not mount it in time.").into() });
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        // Not needed any more, and nothing it says later is kept.
        _ = fs::remove_file(&log);
        let (all, own) = (self.clone(), name.to_owned());
        std::thread::spawn(move || {
            _ = child.wait();
            // Another one may be there already.
            if !all.mounted().contains(&own) {
                all.clear(&own);
            }
            gone();
        });
        let look = json!({"fs": format!("{name}:"), "remote": "", "opt": {"dirsOnly": true, "noModTime": true, "noMimeType": true}});
        if let Err(e) = self.call(name, "operations/list", &look, Duration::from_secs(45), cancel) {
            _ = fusermount(&folder, true);
            return Err(e);
        }
        Ok(folder)
    }

    fn prepare(&self, folder: &Path) -> anyhow::Result<()> {
        let own = self.base.parent().expect("below the runtime folder");
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.base)?;
        let meta = fs::symlink_metadata(own)?;
        // SAFETY: only asks.
        if !meta.is_dir() || meta.uid() != unsafe { libc::getuid() } || meta.mode() & 0o077 != 0 {
            bail!(t!("The folder {folder} can be entered by others.", folder = own.display()));
        }
        match fs::DirBuilder::new().mode(0o700).create(folder) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Takes away what a mount leaves behind. Only an empty folder can go this way, never files.
    fn clear(&self, name: &str) {
        let socket = self.socket(name);
        _ = fs::remove_dir(self.folder(name));
        _ = fs::remove_file(socket.with_extension("log"));
        _ = fs::remove_file(socket);
    }

    /// How many files wait to be uploaded. None when its rclone does not answer.
    pub fn uploading(&self, name: &str) -> Option<u64> {
        let stats = self.call(name, "vfs/stats", &json!({}), Duration::from_secs(5), &Cancel::default()).ok()?;
        let count = |what: &str| stats["diskCache"][what].as_u64().unwrap_or(0);
        Some(count("uploadsInProgress") + count("uploadsQueued"))
    }

    /// Ends the mount when nothing is lost by it. `anyway`: what is not uploaded stays in rclone's cache, and goes up
    /// the next time the drive is mounted.
    pub fn unmount(&self, name: &str, anyway: bool) -> Result<(), Held> {
        // rclone hears of a file that was closed a moment after the program that wrote it, so one look is not enough.
        for wait in [0, 400] {
            std::thread::sleep(Duration::from_millis(if anyway { 0 } else { wait }));
            if !anyway && let Some(count @ 1..) = self.uploading(name) {
                return Err(Held::Uploading(count));
            }
        }
        match fusermount(&self.folder(name), anyway) {
            Ok(()) => Ok(()),
            Err(_) if !self.mounted().iter().any(|m| m == name) => Ok(()),
            Err(why) if why.contains("busy") => Err(Held::InUse),
            Err(why) => Err(Held::Failed(why)),
        }
    }

    /// Asks the rclone of a mount, over its socket.
    fn call(&self, name: &str, what: &str, args: &Value, limit: Duration, cancel: &Cancel) -> anyhow::Result<Value> {
        let mut to = UnixStream::connect(self.socket(name)).context(t!("rclone does not answer"))?;
        to.set_read_timeout(Some(Duration::from_millis(200)))?;
        to.set_write_timeout(Some(Duration::from_secs(2)))?;
        let args = args.to_string();
        write!(to, "POST /{what} HTTP/1.0\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{args}", args.len())?;
        let end = Instant::now() + limit;
        let (mut all, mut part) = (vec![], [0; 16 << 10]);
        loop {
            match to.read(&mut part) {
                Ok(0) => break,
                Ok(n) => all.extend_from_slice(&part[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(e) => return Err(e.into()),
            }
            if cancel.is_cancelled() {
                bail!(t!("Cancelled"));
            }
            if Instant::now() > end {
                bail!(t!("It did not answer in time."));
            }
            if all.len() > 64 << 20 {
                bail!(t!("It answered with more than expected."));
            }
        }
        answer(&all)
    }
}

fn answer(all: &[u8]) -> anyhow::Result<Value> {
    let head = all.windows(4).position(|w| w == b"\r\n\r\n").context(t!("rclone did not answer"))?;
    let ok = String::from_utf8_lossy(&all[..head]).split(' ').nth(1) == Some("200");
    let said: Value = serde_json::from_slice(&all[head + 4..]).unwrap_or_default();
    if !ok {
        bail!("{}", plain(said["error"].as_str().unwrap_or(t!("it gave no reason"))));
    }
    Ok(said)
}

fn fusermount(folder: &Path, lazy: bool) -> Result<(), String> {
    for program in ["fusermount3", "fusermount"] {
        let mut command = Command::new(program);
        command.env("LC_ALL", "C").arg(if lazy { "-uz" } else { "-u" }).arg("--").arg(folder);
        match child::run(&mut command, Duration::from_secs(10), 1 << 16, &Cancel::default(), |_| {}) {
            Ok(said) if said.ok => return Ok(()),
            Ok(said) => return Err(said.err.trim().into()),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(t!("the program fusermount3 is missing").into())
}

/// The services whose sign-in is one page in the browser.
pub const SIGN_IN: [&str; 3] = ["drive", "onedrive", "dropbox"];

/// Sets up a new drive. rclone opens the page of the service and waits there until the user is done; `link` gets the
/// address, for when no browser comes up. Without an end nothing is left behind.
pub fn create(name: &str, kind: &str, cancel: &Cancel, link: impl FnMut(&str)) -> anyhow::Result<()> {
    let name = name.trim();
    if !good_name(name) {
        bail!(t!("A name can have letters, digits, spaces and - _ . + @ in it."));
    }
    if remotes()?.iter().any(|r| r.name.eq_ignore_ascii_case(name)) {
        bail!(t!("There is a cloud drive with this name already."));
    }
    let mut args = vec!["config", "create", name, kind];
    if kind == "drive" {
        args.push("scope=drive");
    }
    let done = sign_in(&args, cancel, link);
    if done.is_err() {
        // It writes the entry first and signs in then.
        _ = remove(name);
    }
    done
}

/// rclone forgets the drive and its key. What is stored there stays.
pub fn remove(name: &str) -> anyhow::Result<()> {
    let said = ask(&["config", "delete", "--", name])?;
    if !said.ok {
        bail!("{}", reason(&said.err));
    }
    Ok(())
}

/// Signs in once more to a drive whose key has run out.
pub fn renew(name: &str, cancel: &Cancel, link: impl FnMut(&str)) -> anyhow::Result<()> {
    sign_in(&["config", "reconnect", &format!("{name}:"), "--auto-confirm"], cancel, link)
}

fn sign_in(args: &[&str], cancel: &Cancel, mut link: impl FnMut(&str)) -> anyhow::Result<()> {
    let hear = |line: &str| {
        if let Some(at) = line.find("http://127.0.0.1:").or_else(|| line.find("http://localhost:")) {
            link(line[at..].split_whitespace().next().unwrap_or_default());
        }
    };
    let said = child::run(rclone().args(args), Duration::from_secs(15 * 60), 1 << 20, cancel, hear);
    match said {
        Ok(said) if said.ok => Ok(()),
        Ok(said) => bail!("{}", reason(&said.err)),
        Err(e) if e.kind() == ErrorKind::Interrupted => bail!(t!("Cancelled")),
        Err(e) if e.kind() == ErrorKind::TimedOut => bail!(t!("Nobody signed in for 15 minutes.")),
        Err(e) => Err(e).context(t!("rclone did not start")),
    }
}

/// What rclone takes, less what would not do for a folder.
pub fn good_name(name: &str) -> bool {
    let ends = |c: char| c.is_alphanumeric() || "_.+@".contains(c);
    name.chars().any(char::is_alphanumeric) && name.starts_with(ends) && name.chars().all(|c| ends(c) || " -".contains(c)) && !name.ends_with(' ') && name.len() < 100
}

/// The page in the browser on which rclone sets up anything it knows. Newer versions bring one along.
pub fn has_page() -> bool {
    ask(&["gui", "--help"]).is_ok_and(|s| s.ok && String::from_utf8_lossy(&s.out).contains("--no-open-browser"))
}

/// Serves that page to this computer until cancelled.
pub fn page(cancel: &Cancel) -> anyhow::Result<()> {
    match child::run(rclone().arg("gui"), Duration::from_secs(60 * 60), 1 << 20, cancel, |_| {}) {
        Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => Ok(()),
        Ok(said) if said.ok => Ok(()),
        Ok(said) => bail!("{}", reason(&said.err)),
        Err(e) => Err(e).context(t!("rclone did not start")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists() {
        let text = "work:          drive   The big one\nHoliday photos: alias\nold pictures:  google photos\n..: memory\n";
        let all: Vec<_> = parse_remotes(text).into_iter().map(|r| (r.name, r.kind)).collect();
        assert_eq!(all, [("Holiday photos", "alias"), ("old pictures", "google photos"), ("work", "drive")].map(|(a, b)| (a.to_owned(), b.to_owned())));
        let drives = Drives::new(Path::new("/run/user/7"));
        let table = "a: /run/user/7/obsidra/cloud/My\\040drive fuse.rclone rw 0 0\nb: /mnt/x fuse.rclone rw 0 0\nc: /run/user/7/obsidra/cloud/x/y ext4 rw 0 0\n";
        assert_eq!(drives.table_mounts(table), ["My drive"]);
    }

    #[test]
    fn names_and_reasons() {
        assert!(good_name("Google Drive 2") && good_name("me@home"));
        assert!(["", "..", "-x", "a/b", "a:b", "x ", "a\nb"].iter().all(|n| !good_name(n)));
        assert_eq!(reason("2026/12/23 05:52:08 CRITICAL: Failed to create file system: no idea\n\n"), "rclone says: Failed to create file system: no idea");
        assert!(plain("oauth2: \"invalid_grant\" \"Token has been expired or revoked.\"") == EXPIRED);
        assert!(answer(b"HTTP/1.0 500 Error\r\nA: b\r\n\r\n{\"error\":\"dial tcp: lookup x: no such host\"}").unwrap_err().to_string().contains("can't be reached"));
        assert_eq!(answer(b"HTTP/1.0 200 OK\r\n\r\n{\"a\":1}").unwrap()["a"], 1);
    }
}

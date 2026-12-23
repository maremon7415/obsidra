//! Folders that Windows and other computers see on the network, through the shares that Samba lets a user make.
//!
//! In a debug build only the program that `OBSIDRA_NET` names is asked, so that no test touches the real shares.

use crate::t;
use crate::{Cancel, child};
use anyhow::{Result, bail};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub path: PathBuf,
    /// Without a password.
    pub guests: bool,
    pub writable: bool,
}

fn net(args: &[&str], path: Option<&Path>, rest: &[&str]) -> Result<Option<child::Said>> {
    let program = match std::env::var_os("OBSIDRA_NET") {
        Some(program) => program,
        None if cfg!(debug_assertions) => return Ok(None),
        None => "net".into(),
    };
    let mut command = Command::new(program);
    command.env("LC_ALL", "C").arg("usershare").args(args).args(path).args(rest);
    match child::run(&mut command, Duration::from_secs(10), 4 << 20, &Cancel::default(), |_| {}) {
        Ok(said) => Ok(Some(said)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == ErrorKind::TimedOut => bail!(t!("Samba did not answer.")),
        Err(e) => Err(e.into()),
    }
}

/// Whether the part that serves the files is there as well. `net` alone comes with the tools for clients.
fn has_server() -> bool {
    std::env::var_os("OBSIDRA_NET").is_some() || ["/usr/bin/smbd", "/usr/sbin/smbd", "/usr/local/sbin/smbd"].iter().any(|p| Path::new(p).exists())
}

/// The shares of this user. None when Samba is not installed.
pub fn list() -> Result<Option<Vec<Folder>>> {
    let Some(said) = net(&["info"], None, &[])? else { return Ok(None) };
    if !has_server() {
        return Ok(None);
    }
    if !said.ok {
        bail!("{}", plain(&said.err));
    }
    Ok(Some(parse(&String::from_utf8_lossy(&said.out))))
}

fn parse(text: &str) -> Vec<Folder> {
    let mut all: Vec<Folder> = vec![];
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            all.push(Folder { name: name.into(), path: PathBuf::new(), guests: false, writable: false });
        } else if let (Some(last), Some((key, value))) = (all.last_mut(), line.split_once('=')) {
            match key {
                "path" => last.path = value.into(),
                "guest_ok" => last.guests = value.eq_ignore_ascii_case("y"),
                // "Everyone:R," or names with F for all rights.
                "usershare_acl" => last.writable = value.split(',').any(|a| a.trim_end().ends_with(":F") || a.trim_end().ends_with(":f")),
                _ => {}
            }
        }
    }
    all.retain(|f| f.path.is_absolute());
    all
}

fn plain(why: &str) -> String {
    let low = why.to_lowercase();
    if low.contains("usershares are currently disabled") {
        return t!("Samba on this computer does not let users share folders. Whoever looks after it can allow that with “usershare max shares” in smb.conf.").into();
    }
    if low.contains("permission denied") || low.contains("do not have permission") {
        return t!("You are not allowed to share folders yet. Whoever looks after this computer can add you to the group for it, often called sambashare.").into();
    }
    if low.contains("maximum number") || low.contains("max shares") {
        return t!("You share as many folders as this computer allows.").into();
    }
    if low.contains("owner") {
        return t!("Only folders that belong to you can be shared.").into();
    }
    if low.contains("guest") {
        return t!("This computer does not allow shares without a password.").into();
    }
    let line = why.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(t!("it gave no reason"));
    t!("Samba says: {why}", why = line.trim_start_matches("net usershare add: ").trim_start_matches("net usershare: "))
}

/// What Samba takes as a name.
pub fn good_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 80 && name.trim() == name && !name.starts_with('-') && !["global", "homes", "printers", "ipc$", "print$"].contains(&name.to_lowercase().as_str()) && !name.chars().any(|c| c.is_control() || "%<>*?|/\\+=;:\",[]".contains(c))
}

/// A name for a folder that is not taken.
pub fn name_for(path: &Path, taken: &[Folder]) -> String {
    let name: String = path.file_name().unwrap_or_default().to_string_lossy().chars().filter(|c| good_name(&c.to_string()) || *c == ' ' || *c == '-').take(40).collect();
    let name = Some(name.trim().trim_start_matches('-').to_owned()).filter(|n| good_name(n)).unwrap_or_else(|| t!("Shared").into());
    let free = |n: &String| !taken.iter().any(|f| f.name.eq_ignore_ascii_case(n));
    std::iter::once(name.clone()).chain((2..).map(|n| format!("{name} {n}"))).find(free).expect("some number is free")
}

/// Makes the share, or changes the one with this name.
pub fn share(folder: &Folder) -> Result<()> {
    if !good_name(&folder.name) {
        bail!(t!("This name can't be used for a shared folder."));
    }
    // Samba would take over a name that is in use for another folder without a word.
    if let Some(all) = list()? && all.iter().any(|f| f.name.eq_ignore_ascii_case(&folder.name) && f.path != folder.path) {
        bail!(t!("You share another folder under this name already."));
    }
    let who = if folder.writable { "Everyone:F" } else { "Everyone:R" };
    done(net(&["add", &folder.name], Some(&folder.path), &["", who, if folder.guests { "guest_ok=y" } else { "guest_ok=n" }])?)
}

pub fn unshare(name: &str) -> Result<()> {
    done(net(&["delete", name], None, &[])?)
}

fn done(said: Option<child::Said>) -> Result<()> {
    match said {
        Some(said) if said.ok => Ok(()),
        Some(said) => bail!("{}", plain(if said.err.trim().is_empty() { std::str::from_utf8(&said.out).unwrap_or_default() } else { &said.err })),
        None => bail!(t!("Samba is not installed.")),
    }
}

/// The folder on the way to `path` whose permissions keep guests out, or keep them from writing.
pub fn closed_to_others(path: &Path, writable: bool) -> Option<PathBuf> {
    let need = |p: &Path| if p != path { 0o1 } else if writable { 0o7 } else { 0o5 };
    path.ancestors().find(|p| p.metadata().is_ok_and(|m| m.mode() & need(p) != need(p))).map(Path::to_owned)
}

/// Whether something answers where Samba would.
pub fn is_running() -> bool {
    TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, 445).into(), Duration::from_millis(400)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_net_prints() {
        let text = "[Holiday photos]\npath=/home/ada/Photos = 1\ncomment=\nusershare_acl=Everyone:R,\nguest_ok=y\n\n[work]\npath=/home/ada/work\ncomment=x\nusershare_acl=Everyone:F,NAS\\bob:R,\nguest_ok=n\n";
        let folder = |name: &str, path: &str, guests, writable| Folder { name: name.into(), path: path.into(), guests, writable };
        assert_eq!(parse(text), [folder("Holiday photos", "/home/ada/Photos = 1", true, false), folder("work", "/home/ada/work", false, true)]);
        assert!(parse("nonsense\n[x]\n").is_empty());
    }

    #[test]
    fn names() {
        assert!(good_name("Holiday photos") && good_name("Ürlaub-2"));
        assert!(["", " x", "a/b", "a:b", "global", "-rf", "a\nb", "a]b"].iter().all(|n| !good_name(n)));
        let taken = [Folder { name: "music".into(), path: "/m".into(), guests: false, writable: false }];
        assert_eq!(name_for(Path::new("/x/Music"), &taken), "Music 2");
        assert_eq!(name_for(Path::new("/x/a:b?-c d"), &[]), "ab-c d");
        assert_eq!(name_for(Path::new("/"), &[]), "Shared");
    }

    #[test]
    fn who_gets_in() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("a");
        std::fs::create_dir(&inner).unwrap();
        std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(0o711)).unwrap();
        std::fs::set_permissions(&inner, PermissionsExt::from_mode(0o711)).unwrap();
        assert_eq!(closed_to_others(&inner, false), Some(inner.clone()));
        std::fs::set_permissions(&inner, PermissionsExt::from_mode(0o755)).unwrap();
        assert_ne!(closed_to_others(&inner, false), Some(inner.clone()));
        assert_eq!(closed_to_others(&inner, true), Some(inner.clone()));
        std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(closed_to_others(&inner, false), Some(dir.path().into()));
    }
}

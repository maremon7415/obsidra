//! Switches the file window of other apps over to Obsidra, and back: one line in the user's portals.conf.
//!
//! xdg-desktop-portal reads the first file it finds in a folder, and up to version 1.18 only one file at all. So a
//! new file of the user's repeats what the desktop has set, or all its other portals would be lost. What was there
//! before is kept in our own folder: switching off puts exactly that back, unless someone else changed the file since.

use obsidra_core::t;
use anyhow::{Context, Result};
use crate::settings;
use gtk::glib;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const KEY: &str = "org.freedesktop.impl.portal.FileChooser";
const NAME: &str = "obsidra";
const GROUP: &str = "[preferred]";
const RECORD: &str = "portal.json";
const DIR: &str = "xdg-desktop-portal";
const HEAD: &str = "# Written by Obsidra for its FileChooser line below. The other lines repeat what this desktop had set already.";

#[derive(Serialize, Deserialize)]
struct Record {
    file: PathBuf,
    /// None when there was no file.
    before: Option<Vec<u8>>,
    wrote: Vec<u8>,
}

/// Lines with their endings, and whether each one is a key of the group.
fn lines(text: &[u8]) -> Vec<(&[u8], bool)> {
    let mut inside = false;
    text.split_inclusive(|b| *b == b'\n')
        .map(|line| {
            let word = line.trim_ascii();
            if word.starts_with(b"[") {
                inside = word == GROUP.as_bytes();
            }
            (line, inside && word.contains(&b'=') && !word.starts_with(b"[") && !word.starts_with(b"#"))
        })
        .collect()
}

fn value<'a>(line: &'a [u8], key: &str) -> Option<&'a str> {
    let (name, value) = std::str::from_utf8(line).ok()?.split_once('=')?;
    (name.trim() == key).then_some(value.trim())
}

/// As the portal reads it: the last one counts.
fn get<'a>(text: &'a [u8], key: &str) -> Option<&'a str> {
    lines(text).into_iter().filter(|l| l.1).filter_map(|l| value(l.0, key)).next_back()
}

fn is_ours(value: &str) -> bool {
    value.split(';').next().is_some_and(|v| v.trim() == NAME)
}

fn put(text: &[u8], line: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = vec![];
    let mut done = false;
    for (old, _) in lines(text) {
        out.extend(old);
        if !done && old.trim_ascii() == GROUP.as_bytes() {
            if !out.ends_with(b"\n") {
                out.push(b'\n');
            }
            out.extend(line);
            done = true;
        }
    }
    if !done {
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.push(b'\n');
        }
        out.extend([GROUP.as_bytes(), b"\n", line].concat());
    }
    out
}

fn without(text: &[u8], gone: impl Fn(&str) -> bool) -> Vec<u8> {
    lines(text).into_iter().filter(|(line, key)| !(*key && value(line, KEY).is_some_and(&gone))).flat_map(|l| l.0).copied().collect()
}

/// Our line, with who answered so far behind it: they step in when Obsidra is removed.
fn our_line(now: Option<&str>) -> Vec<u8> {
    let others: Vec<&str> = now.unwrap_or_default().split(';').map(str::trim).filter(|v| !["", "none", NAME].contains(v)).collect();
    format!("{KEY}={NAME};{}\n", others.iter().map(|o| format!("{o};")).collect::<String>()).into_bytes()
}

/// `old` is the user's file, `below` what counts without one.
fn switched_on(old: Option<&[u8]>, below: Option<&[u8]>) -> Vec<u8> {
    let now = |text: &[u8]| get(text, KEY).or_else(|| get(text, "default")).map(str::to_owned);
    let line = our_line(old.and_then(now).or_else(|| below.and_then(now)).as_deref());
    match old {
        Some(old) => put(&without(old, |_| true), &line),
        None => {
            let rest: Vec<u8> = lines(below.unwrap_or_default()).into_iter().filter(|l| l.1 && value(l.0, KEY).is_none()).flat_map(|l| [l.0.trim_ascii(), b"\n"].concat()).collect();
            [HEAD.as_bytes(), b"\n", GROUP.as_bytes(), b"\n", &rest, &line].concat()
        }
    }
}

/// None when there should be no file.
fn switched_off(now: &[u8], record: Option<&Record>) -> Option<Vec<u8>> {
    if let Some(record) = record.filter(|r| r.wrote == now) {
        return record.before.clone();
    }
    // Someone else wrote in it: theirs stays, only our line goes, and the one it took the place of comes back.
    let rest = without(now, is_ours);
    let before = record.and_then(|r| r.before.as_deref()).and_then(|b| get(b, KEY)).filter(|v| !is_ours(v) && get(&rest, KEY).is_none());
    Some(match before {
        Some(before) => put(&rest, format!("{KEY}={before}\n").as_bytes()),
        None => rest,
    })
}

/// "kde-portals.conf" for each name of the desktop, then the one for all.
fn names(desktop: &str) -> Vec<String> {
    let good = |d: &&str| !d.is_empty() && d.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    desktop.split(':').filter(good).map(|d| format!("{}-portals.conf", d.to_ascii_lowercase())).chain(["portals.conf".into()]).collect()
}

fn our_names() -> Vec<String> {
    names(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

/// The file in this folder that counts: one without a single choice does not.
fn found(folder: &Path) -> Option<(PathBuf, Vec<u8>)> {
    our_names().into_iter().map(|n| folder.join(n)).find_map(|p| std::fs::read(&p).ok().filter(|t| lines(t).iter().any(|l| l.1)).map(|t| (p, t)))
}

fn folder() -> PathBuf {
    glib::user_config_dir().join(DIR)
}

fn below() -> Option<Vec<u8>> {
    let mut all = glib::system_config_dirs();
    all.extend(["/etc".into(), glib::user_data_dir()]);
    all.extend(glib::system_data_dirs());
    all.push("/usr/share".into());
    all.iter().find_map(|d| found(&d.join(DIR))).map(|f| f.1)
}

fn record() -> Option<Record> {
    serde_json::from_slice(&std::fs::read(settings::config_dir().join(RECORD)).ok()?).ok()
}

/// Beside and renamed. A link stays a link, as people keep such files in a repository of their own.
fn write(file: &Path, text: &[u8]) -> Result<()> {
    let real = file.canonicalize().unwrap_or_else(|_| file.into());
    let folder = real.parent().context(t!("it has no folder"))?;
    std::fs::create_dir_all(folder)?;
    let part = folder.join(format!(".obsidra-{}.part", std::process::id()));
    let done = std::fs::write(&part, text).and_then(|()| {
        if let Ok(old) = real.metadata() {
            std::fs::set_permissions(&part, old.permissions())?;
        }
        std::fs::rename(&part, &real)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.with_context(|| t!("{file} can’t be written", file = real.display()))
}

/// Whether the packages put the two files in place that the portal needs to find us.
pub fn installed() -> bool {
    let mut all = vec![glib::user_data_dir()];
    all.extend(glib::system_data_dirs());
    let has = |file: &str| all.iter().any(|d| d.join(file).is_file());
    has("xdg-desktop-portal/portals/obsidra.portal") && has(&format!("dbus-1/services/{}.service", super::NAME))
}

pub fn is_on() -> bool {
    found(&folder()).is_some_and(|(_, text)| get(&text, KEY).is_some_and(is_ours))
}

pub fn switch_on() -> Result<()> {
    if is_on() {
        return Ok(());
    }
    // For this desktop only, as the lines below are its own.
    let old = found(&folder());
    let file = old.as_ref().map_or_else(|| folder().join(&our_names()[0]), |o| o.0.clone());
    // It may be there with nothing chosen in it.
    let before = match std::fs::read(&file) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| t!("{file} can’t be read", file = file.display())),
    };
    let below = below();
    let wrote = match (&old, &before) {
        // A file with only remarks keeps them, but hides what is below all the same.
        (None, Some(remarks)) => {
            let gap: &[u8] = if remarks.is_empty() || remarks.ends_with(b"\n") { b"" } else { b"\n" };
            [remarks, gap, &switched_on(None, below.as_deref())].concat()
        }
        _ => switched_on(before.as_deref(), below.as_deref()),
    };
    // First how to get back, then the change.
    let record = Record { file, before, wrote };
    settings::write_atomic(RECORD, &serde_json::to_vec(&record)?).context(t!("its way back can’t be saved"))?;
    write(&record.file, &record.wrote)
}

pub fn switch_off() -> Result<()> {
    let record = record();
    let mut files: Vec<PathBuf> = record.iter().map(|r| r.file.clone()).chain(our_names().into_iter().map(|n| folder().join(n))).collect();
    files.dedup();
    for file in files {
        let Ok(now) = std::fs::read(&file) else { continue };
        match switched_off(&now, record.as_ref().filter(|r| r.file == file)) {
            Some(text) if text != now => write(&file, &text)?,
            Some(_) => {}
            None => {
                std::fs::remove_file(&file).with_context(|| t!("{file} can’t be removed", file = file.display()))?;
                // Only goes when nothing else is in it.
                let _ = std::fs::remove_dir(folder());
            }
        }
    }
    let _ = std::fs::remove_file(settings::config_dir().join(RECORD));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KDE: &[u8] = b"[preferred]\ndefault=kde\norg.freedesktop.impl.portal.Settings=kde;gtk;\n";

    fn off(now: &[u8], before: Option<&[u8]>, wrote: &[u8]) -> Option<String> {
        switched_off(now, Some(&Record { file: "x".into(), before: before.map(Into::into), wrote: wrote.into() })).map(|t| String::from_utf8(t).unwrap())
    }

    #[test]
    fn a_new_file_repeats_the_desktops_choices() {
        let on = String::from_utf8(switched_on(None, Some(KDE))).unwrap();
        assert_eq!(on, format!("{HEAD}\n[preferred]\ndefault=kde\norg.freedesktop.impl.portal.Settings=kde;gtk;\n{KEY}=obsidra;kde;\n"));
        assert_eq!(off(on.as_bytes(), None, on.as_bytes()), None);
        assert!(String::from_utf8(switched_on(None, None)).unwrap().ends_with(&format!("[preferred]\n{KEY}=obsidra;\n")));
    }

    #[test]
    fn an_old_file_keeps_everything_else() {
        let old = format!("# mine\n[other]\n{KEY}=x\n[preferred]\n  {KEY} = gtk\ndefault=*\n#{KEY}=old");
        let on = String::from_utf8(switched_on(Some(old.as_bytes()), Some(KDE))).unwrap();
        assert_eq!(on, format!("# mine\n[other]\n{KEY}=x\n[preferred]\n{KEY}=obsidra;gtk;\ndefault=*\n#{KEY}=old"));
        assert_eq!(off(on.as_bytes(), Some(old.as_bytes()), on.as_bytes()).unwrap(), old);
        // Changed by someone else in the meantime: our line goes, the old one comes back, theirs stays.
        let theirs = on.replace("default=*", "default=wlr");
        assert_eq!(off(theirs.as_bytes(), Some(old.as_bytes()), on.as_bytes()).unwrap(), format!("# mine\n[other]\n{KEY}=x\n[preferred]\n{KEY}=gtk\ndefault=wlr\n#{KEY}=old"));
        // They chose another program: nothing of ours is left to remove.
        let chosen = on.replace("obsidra;gtk;", "kde");
        assert_eq!(off(chosen.as_bytes(), Some(old.as_bytes()), on.as_bytes()).unwrap(), chosen);
    }

    #[test]
    fn odd_files() {
        assert_eq!(switched_on(Some(b"[preferred]"), None), format!("[preferred]\n{KEY}=obsidra;\n").into_bytes());
        assert_eq!(switched_on(Some(b"[preferred]\ndefault=none\n\xff"), None), [format!("[preferred]\n{KEY}=obsidra;\ndefault=none\n").as_bytes(), b"\xff"].concat());
        assert_eq!(switched_off(b"[preferred]\ndefault=a\n", None).unwrap(), b"[preferred]\ndefault=a\n");
        assert_eq!(names("KDE:a/b::GNOME"), ["kde-portals.conf", "gnome-portals.conf", "portals.conf"]);
    }
}

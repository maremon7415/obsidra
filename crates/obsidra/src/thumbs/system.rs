//! The thumbnailers other programs installed: `/usr/share/thumbnailers/*.thumbnailer`.

use super::sandbox::Desk;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

type Known = HashMap<String, Arc<[OsString]>>;

static KNOWN: OnceLock<Known> = OnceLock::new();

fn all() -> &'static Known {
    KNOWN.get_or_init(|| {
        let mut known = Known::new();
        let dirs = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs());
        for dir in dirs {
            let Ok(files) = std::fs::read_dir(dir.join("thumbnailers")) else { continue };
            let mut files: Vec<PathBuf> = files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "thumbnailer")).collect();
            files.sort();
            for (exec, kinds) in files.iter().filter_map(|f| read(f)) {
                for kind in kinds {
                    known.entry(kind).or_insert_with(|| exec.clone());
                }
            }
        }
        known
    })
}

fn read(file: &Path) -> Option<(Arc<[OsString]>, Vec<String>)> {
    const GROUP: &str = "Thumbnailer Entry";
    let keys = glib::KeyFile::new();
    keys.load_from_file(file, glib::KeyFileFlags::NONE).ok()?;
    if let Ok(needs) = keys.string(GROUP, "TryExec") {
        glib::find_program_in_path(needs.as_str())?;
    }
    let mut exec = glib::shell_parse_argv(keys.string(GROUP, "Exec").ok()?).ok()?;
    let program = glib::find_program_in_path(exec.first()?)?;
    exec[0] = program.into();
    Some((exec.into(), keys.string_list(GROUP, "MimeType").ok()?.iter().map(|k| k.to_string()).collect()))
}

/// Reads the list on another thread, so that `may_show` has an answer when it is asked.
pub fn prepare() {
    if KNOWN.get().is_none() {
        std::thread::spawn(all);
    }
}

/// Whether some installed program draws files with this name. Yes while that is not known yet.
pub fn may_show(name: &str, ext: &str) -> bool {
    thread_local! {
        static ANSWERS: RefCell<HashMap<String, bool>> = RefCell::default();
    }
    let Some(known) = KNOWN.get() else { return true };
    if ext.is_empty() {
        return false;
    }
    if let Some(answer) = ANSWERS.with_borrow(|a| a.get(ext).copied()) {
        return answer;
    }
    let answer = known.contains_key(gio::content_type_guess(Some(name), None::<&[u8]>).0.as_str());
    ANSWERS.with_borrow_mut(|a| {
        if a.len() > 4096 {
            a.clear();
        }
        a.insert(ext.into(), answer);
    });
    answer
}

/// What the program for this kind of file made, or None when there is no such program.
pub fn draw(kind: &str, path: &Path, px: i32, desk: &Desk) -> Option<Option<PathBuf>> {
    let exec = all().get(kind)?;
    let args = fill(&exec[1..], path, &desk.at("system.png"), px);
    Some(desk.run(Path::new(&exec[0]), &args, path, &|| false).then(|| desk.made("system.png")).flatten())
}

fn fill(args: &[OsString], input: &Path, output: &Path, px: i32) -> Vec<OsString> {
    use gtk::prelude::FileExt;
    args.iter()
        .map(|arg| {
            let mut out = OsString::new();
            let mut rest = arg.to_string_lossy().into_owned();
            while let Some(at) = rest.find('%') {
                out.push(&rest[..at]);
                match rest[at + 1..].chars().next() {
                    Some('u') => out.push(gio::File::for_path(input).uri().as_str()),
                    Some('i') => out.push(input),
                    Some('o') => out.push(output),
                    Some('s') => out.push(px.to_string()),
                    Some('%') => out.push("%"),
                    _ => {}
                }
                rest = rest[at + 1..].chars().skip(1).collect();
            }
            out.push(rest);
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let args = ["-s", "%s", "--in=%u", "%i", "%o", "100%%", "%"].map(OsString::from);
        let made = fill(&args, Path::new("/a b"), Path::new("/o.png"), 256);
        assert_eq!(made, ["-s", "256", "--in=file:///a%20b", "/a b", "/o.png", "100%", ""]);
    }
}

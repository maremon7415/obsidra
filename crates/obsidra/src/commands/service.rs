//! KDE's service menus and Nautilus's scripts, read from where those programs keep them.

use super::exec::{self, Values};
use super::{Ask, Offer, Place, Run, Target};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::collections::HashSet;
use std::ffi::OsString;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MENUS: &str = "kio/servicemenus";
const MOST: usize = 200;

/// The menu files in use, and those that are not because nobody marked them as trusted.
pub fn menu_files() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let dirs = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs());
    let (mut seen, mut good, mut bad) = (HashSet::new(), vec![], vec![]);
    for dir in dirs {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir.join(MENUS)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "desktop")).collect();
        found.sort();
        for path in found {
            // The user's own file stands in for the system's of the same name.
            if seen.insert(path.file_name().map(OsString::from)) {
                if trusted(&path) { good.push(path) } else { bad.push(path) }
            }
        }
    }
    (good, bad)
}

/// KDE's rule: a menu file runs programs, so it has to be executable, or put there by the system.
fn trusted(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file() && (m.uid() == 0 || m.permissions().mode() & 0o111 != 0))
}

pub fn installed(program: &str) -> bool {
    glib::find_program_in_path(program).is_some()
}

struct Group<'a>(&'a glib::KeyFile, &'a str);

impl Group<'_> {
    fn get(&self, key: &str) -> Option<String> {
        self.0.string(self.1, key).or_else(|_| self.0.value(self.1, key)).ok().map(Into::into).filter(|s: &String| !s.is_empty())
    }

    fn local(&self, key: &str) -> Option<String> {
        self.0.locale_string(self.1, key, None).ok().map(Into::into).filter(|s: &String| !s.is_empty())
    }

    fn list(&self, key: &str) -> Vec<String> {
        self.get(key).unwrap_or_default().split([',', ';']).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
    }

    fn on(&self, key: &str) -> bool {
        self.get(key).is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }
}

fn fits(kind: &str, target: &Target) -> bool {
    match kind {
        "all/all" => true,
        "all/allfiles" | "application/octet-stream" => !target.is_dir,
        _ => match kind.strip_suffix("/*") {
            Some(family) => target.mime.split('/').next() == Some(family),
            None => target.mime == kind || gio::content_type_is_a(&target.mime, kind),
        },
    }
}

pub fn from_menu(path: &Path, targets: &[Target], ask: &Ask) -> Vec<Offer> {
    let file = glib::KeyFile::new();
    if file.load_from_file(path, glib::KeyFileFlags::NONE).is_err() {
        return vec![];
    }
    let main = Group(&file, "Desktop Entry");
    let mut kinds = main.list("X-KDE-ServiceTypes");
    kinds.append(&mut main.list("ServiceTypes"));
    if !kinds.iter().any(|k| k == "KonqPopupMenu/Plugin") || main.on("Hidden") || main.on("NoDisplay") {
        return vec![];
    }
    // Whether something runs would take a question over D-Bus each time a menu opens.
    if main.get("X-KDE-ShowIfRunning").is_some() || main.get("X-KDE-ShowIfDBusCall").is_some() {
        return vec![];
    }
    let mut wanted = main.list("MimeType");
    if wanted.is_empty() {
        wanted = kinds.into_iter().filter(|k| k != "KonqPopupMenu/Plugin" && k.contains('/')).collect();
    }
    let mut refused = main.list("ExcludeServiceTypes");
    refused.append(&mut main.list("X-KDE-ExcludeServiceTypes"));
    if !targets.iter().all(|t| wanted.iter().any(|k| fits(k, t)) && !refused.iter().any(|k| fits(k, t))) {
        return vec![];
    }
    let mut protocols = main.list("X-KDE-Protocols");
    protocols.append(&mut main.list("X-KDE-Protocol"));
    let (not, only): (Vec<_>, Vec<_>) = protocols.iter().map(String::as_str).partition(|p| p.starts_with('!'));
    if not.contains(&"!file") || !(only.is_empty() || only.contains(&"file")) {
        return vec![];
    }
    let number = |key| main.get(key).and_then(|n| n.trim().parse::<usize>().ok());
    let counts = main.list("X-KDE-RequiredNumberOfUrls");
    let n = targets.len();
    if !(counts.is_empty() || counts.contains(&n.to_string())) || number("X-KDE-MinNumberOfUrls").is_some_and(|m| n < m) || number("X-KDE-MaxNumberOfUrls").is_some_and(|m| n > m) {
        return vec![];
    }
    let writable = |p: &Path| gio::File::for_path(p).query_info("access::can-write", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).is_ok_and(|i| i.boolean("access::can-write"));
    if main.get("X-KDE-Require").is_some_and(|r| r == "Write") && !targets.iter().filter_map(|t| t.path.parent()).collect::<HashSet<_>>().into_iter().all(writable) {
        return vec![];
    }
    if main.get("TryExec").is_some_and(|t| !installed(&t)) {
        return vec![];
    }
    let menu: Vec<String> = main.local("X-KDE-Submenu").into_iter().collect();
    let top = main.get("X-KDE-Priority").is_some_and(|p| p == "TopLevel");
    main.list("Actions").iter().filter(|a| *a != "_SEPARATOR_").filter_map(|action| {
        let group = format!("Desktop Action {action}");
        let one = Group(&file, &group);
        // shortcut: programs for a terminal are left out; run them through open-terminal-here's choice if asked for.
        if one.on("Hidden") || one.on("NoDisplay") || one.on("Terminal") || one.get("TryExec").is_some_and(|t| !installed(&t)) {
            return None;
        }
        let name = one.local("Name")?;
        let values = Values { files: targets.iter().map(|t| t.path.clone()).collect(), name: name.clone(), icon: one.get("Icon").unwrap_or_default(), desktop: Some(path.into()) };
        let lines = values.foreign_lines(&one.get("Exec")?).ok()?;
        lines.first().and_then(|l| l[0].to_str()).filter(|p| installed(p))?;
        Some(Offer { name, key: String::new(), menu: menu.clone(), place: if top { Place::Top } else { Place::Actions }, run: Run { lines, env: Arc::default(), folder: ask.folder.clone(), output: false, own: false } })
    }).collect()
}

pub fn scripts_folder() -> PathBuf {
    glib::user_data_dir().join("nautilus/scripts")
}

/// Joins paths as Nautilus does, each on a line of its own.
fn joined(paths: &[PathBuf], uri: bool) -> OsString {
    let mut all = OsString::new();
    for path in paths {
        if uri { all.push(gio::File::for_path(path).uri().as_str()) } else { all.push(path) }
        all.push("\n");
    }
    all
}

pub fn scripts(top: &Path, ask: &Ask) -> Vec<Offer> {
    let uri = |p: &Path| OsString::from(gio::File::for_path(p).uri().as_str());
    let mut env: Vec<(&'static str, OsString)> = vec![
        ("NAUTILUS_SCRIPT_SELECTED_FILE_PATHS", joined(&ask.files, false)),
        ("NAUTILUS_SCRIPT_SELECTED_URIS", joined(&ask.files, true)),
        ("NAUTILUS_SCRIPT_CURRENT_URI", uri(&ask.folder)),
        ("NAUTILUS_SCRIPT_WINDOW_GEOMETRY", ask.geometry.clone().into()),
    ];
    if let Some((folder, files)) = &ask.other {
        env.push(("NAUTILUS_SCRIPT_NEXT_PANE_SELECTED_FILE_PATHS", joined(files, false)));
        env.push(("NAUTILUS_SCRIPT_NEXT_PANE_SELECTED_URIS", joined(files, true)));
        env.push(("NAUTILUS_SCRIPT_NEXT_PANE_CURRENT_URI", uri(folder)));
    }
    let names: Vec<OsString> = ask.files.iter().map(|f| if f.parent() == Some(&ask.folder) { exec::plain_name(f) } else { f.into() }).collect();
    let mut out = vec![];
    walk(top, &mut vec![], &mut |path, menu| {
        let mut line = vec![path.into()];
        line.extend(names.iter().cloned());
        out.push((path.file_name().unwrap_or_default().to_string_lossy().into_owned(), menu.to_vec(), line));
    });
    let env = Arc::new(env);
    out.into_iter().take(MOST).map(|(name, menu, line)| Offer { name, key: String::new(), menu, place: Place::Scripts, run: Run { lines: vec![line], env: env.clone(), folder: ask.folder.clone(), output: false, own: false } }).collect()
}

fn walk(dir: &Path, menu: &mut Vec<String>, found: &mut dyn FnMut(&Path, &[String])) {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort_by(|a, b| obsidra_core::sort::natural(a.as_os_str().as_encoded_bytes(), b.as_os_str().as_encoded_bytes()));
    for path in all {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Ok(meta) = path.metadata() else { continue };
        if name.starts_with('.') || name.ends_with('~') {
            continue;
        }
        if meta.is_dir() {
            // A link back up would never end.
            if menu.len() < 4 {
                menu.push(name);
                walk(&path, menu, found);
                menu.pop();
            }
        } else if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
            found(&path, menu);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(files: &[&Path], folder: &Path) -> Ask {
        Ask { files: files.iter().map(|p| p.to_path_buf()).collect(), dirs: vec![], look: false, folder: folder.into(), other: None, own: vec![], foreign: true, geometry: "1x1+0+0".into() }
    }

    fn target(path: &str, mime: &str) -> Target {
        Target { path: path.into(), mime: mime.into(), is_dir: mime == "inode/directory" }
    }

    #[test]
    fn menus_say_when_they_fit() {
        let t = std::env::temp_dir().join(format!("obsidra-menus-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let menu = |head: &str, action: &str, targets: &[Target]| -> Vec<String> {
            let path = t.join("m.desktop");
            std::fs::write(&path, format!("[Desktop Entry]\nType=Service\nX-KDE-ServiceTypes=KonqPopupMenu/Plugin\nActions=a;_SEPARATOR_;b\n{head}\n[Desktop Action a]\nName=A\nName[xx]=no\nExec=true %U\n{action}\n")).unwrap();
            from_menu(&path, targets, &ask(&[], &t)).into_iter().map(|o| o.name).collect()
        };
        let png = || target("/a.png", "image/png");
        let dir = || target("/d", "inode/directory");
        assert_eq!(menu("MimeType=image/*;", "", &[png()]), ["A"]);
        assert!(menu("MimeType=image/*;", "", &[png(), dir()]).is_empty());
        assert!(menu("MimeType=image/jpeg;", "", &[png()]).is_empty());
        assert_eq!(menu("MimeType=all/allfiles;", "", &[png()]), ["A"]);
        assert!(menu("MimeType=all/allfiles;", "", &[dir()]).is_empty());
        assert!(menu("MimeType=all/all;\nX-KDE-ExcludeServiceTypes=inode/directory", "", &[dir()]).is_empty());
        assert!(menu("MimeType=image/*;\nX-KDE-RequiredNumberOfUrls=2,3", "", &[png()]).is_empty());
        assert_eq!(menu("MimeType=image/*;\nX-KDE-RequiredNumberOfUrls=2,3", "", &[png(), png()]), ["A"]);
        assert!(menu("MimeType=image/*;\nX-KDE-Protocols=smb", "", &[png()]).is_empty());
        assert!(menu("MimeType=image/*;\nX-KDE-Protocol=!file", "", &[png()]).is_empty());
        assert!(menu("MimeType=image/*;\nTryExec=no-such-program", "", &[png()]).is_empty());
        assert!(menu("MimeType=image/*;", "TryExec=no-such-program", &[png()]).is_empty());
        assert!(menu("MimeType=image/*;\nX-KDE-ShowIfRunning=x", "", &[png()]).is_empty());
        assert!(menu("", "", &[png()]).is_empty());
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn only_trusted_files_run() {
        let t = std::env::temp_dir().join(format!("obsidra-scripts-{}", std::process::id()));
        std::fs::create_dir_all(t.join("sub")).unwrap();
        for (name, mode) in [("run", 0o755), ("text", 0o644), ("sub/deep", 0o700), (".hidden", 0o755)] {
            std::fs::write(t.join(name), "").unwrap();
            std::fs::set_permissions(t.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        }
        // Files of the administrator are trusted as they are, and that is who runs this in a container.
        let root = t.join("text").metadata().unwrap().uid() == 0;
        assert!(trusted(&t.join("run")) && trusted(&t.join("text")) == root);
        let found = scripts(&t, &ask(&[&t.join("-x y"), Path::new("/else/where")], &t));
        assert_eq!(found.iter().map(|o| (o.name.as_str(), o.menu.len())).collect::<Vec<_>>(), [("run", 0), ("deep", 1)]);
        assert_eq!(found[0].run.lines[0][1..], ["./-x y", "/else/where"]);
        assert_eq!(found[0].run.env[0].1, joined(&[t.join("-x y"), "/else/where".into()], false));
        std::fs::remove_dir_all(&t).unwrap();
    }
}

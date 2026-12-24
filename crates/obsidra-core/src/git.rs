//! What git says about the files of a folder.
//!
//! Showing a folder must never run code from it, and a repository's own config can name programs
//! that `git status` starts. All of those are switched off here.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// From least to most urgent: a folder shows the most urgent thing inside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ignored,
    New,
    Staged,
    Modified,
    Conflict,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Git {
    /// The branch, or the start of the commit when none is checked out.
    pub branch: String,
    /// Commits that are only here, and only at the other side. None when the branch follows no other.
    pub apart: Option<(u32, u32)>,
    /// By name in the folder that was asked about. Unchanged files are not listed.
    pub files: HashMap<OsString, Status>,
}

/// None when the folder is in no repository, git is missing, or it takes longer than two seconds.
pub fn status(dir: &Path) -> Option<Git> {
    let dir = dir.canonicalize().ok()?;
    let root = root(&dir)?;
    let off = off(root)?;
    let inside = dir.strip_prefix(root).ok()?;
    let out = run(root, &off, &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=normal", "--ignored=traditional", "--ignore-submodules=all", "--", dir.to_str()?])?;
    Some(parse(&out, inside))
}

/// The top folder of the repository that this lies in. Looks at the disk.
pub fn root(path: &Path) -> Option<&Path> {
    path.ancestors().find(|p| p.join(".git").symlink_metadata().is_ok())
}

/// Options that switch filters off. Those run on changed files, and their commands may come from the repository's config.
fn off(root: &Path) -> Option<Vec<OsString>> {
    let mut off: Vec<OsString> = vec![];
    let names = run(root, &[], &["config", "--includes", "--show-scope", "--name-only", "-z", "--list"])?;
    let mut parts = names.split(|&b| b == 0);
    while let (Some(scope), Some(key)) = (parts.next(), parts.next()) {
        if matches!(scope, b"local" | b"worktree") && key.starts_with(b"filter.") {
            let name = &key[..key.iter().rposition(|&b| b == b'.')?];
            // "-c" ends a name at its first "=", so a filter "a=b" could not be switched off.
            if name.contains(&b'=') {
                return None;
            }
            for value in [&b".clean="[..], b".process=", b".required=false"] {
                off.push("-c".into());
                off.push(OsStr::from_bytes(&[name, value].concat()).to_owned());
            }
        }
    }
    Some(off)
}

/// One line of what git answers.
fn ask(root: &Path, args: &[&str]) -> Option<String> {
    run(root, &[], args).map(|o| String::from_utf8_lossy(&o).trim().to_owned()).filter(|o| !o.is_empty())
}

/// The contents of a file at the last commit, as git names them. None when it is new.
pub fn last(path: &Path) -> Option<(PathBuf, String)> {
    let path = path.canonicalize().ok()?;
    let root = root(path.parent()?)?;
    let inside = path.strip_prefix(root).ok()?.to_str()?;
    let blob = ask(root, &["rev-parse", "--verify", "--quiet", &format!("HEAD:{inside}")])?;
    blob.bytes().all(|b| b.is_ascii_hexdigit()).then(|| (root.to_owned(), blob))
}

/// Who wrote a line as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub name: String,
    /// Seconds since 1970.
    pub when: i64,
    pub subject: String,
    pub commit: String,
}

/// `line` counts from 1. None when it is not in a commit yet.
pub fn author(path: &Path, line: u64) -> Option<Author> {
    let path = path.canonicalize().ok()?;
    let root = root(path.parent()?)?;
    let inside = path.strip_prefix(root).ok()?.to_str()?;
    let said = run(root, &off(root)?, &["blame", "--porcelain", "--no-textconv", "-L", &format!("{line},{line}"), "--", inside])?;
    let said = String::from_utf8_lossy(&said).into_owned();
    let of = |key: &str| said.lines().find_map(|l| l.strip_prefix(key)).unwrap_or_default().to_owned();
    let commit: String = said.split(' ').next()?.chars().take(8).collect();
    let when = of("author-time ").parse().ok()?;
    commit.bytes().any(|b| b != b'0').then(|| Author { name: of("author "), when, subject: of("summary "), commit })
}

/// Where the website of the repository shows this file or folder, for those that are known. `line` counts from 1.
pub fn web(path: &Path, line: Option<u64>) -> Option<String> {
    let path = path.canonicalize().ok()?;
    let root = root(&path)?;
    let inside = path.strip_prefix(root).ok()?;
    // The branch as the other side calls it. Without one, whatever is usual there.
    let follows = ask(root, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]);
    let remotes = ask(root, &["remote"])?;
    let remote = remotes.lines().filter(|r| follows.as_ref().is_some_and(|f| f.strip_prefix(r).is_some_and(|f| f.starts_with('/')))).max_by_key(|r| r.len()).or_else(|| remotes.lines().find(|r| *r == "origin")).or(remotes.lines().next())?;
    let branch = follows.as_ref().and_then(|f| f.strip_prefix(remote)?.strip_prefix('/')).unwrap_or("HEAD");
    let at = address(&ask(root, &["remote", "get-url", remote])?)?;
    link(&at, branch, inside, path.is_dir(), line)
}

/// "https://host/owner/name" for every way to write the address of a repository. Names and passwords are left out.
fn address(remote: &str) -> Option<String> {
    let (host, path) = match remote.split_once("://") {
        Some(("https" | "http" | "ssh" | "git" | "git+ssh", rest)) => {
            let (host, path) = rest.split_once('/')?;
            let host = host.rsplit('@').next()?;
            // The port is that of git, not of the website, unless it is one already.
            (if remote.starts_with("http") { host } else { host.split(':').next()? }, path)
        }
        Some(_) => return None,
        None => {
            let (host, path) = remote.split_once(':')?;
            (host.rsplit('@').next()?, path)
        }
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let fine = |c: char| c.is_ascii_alphanumeric() || "-._~/:".contains(c);
    (host.contains('.') && path.contains('/') && host.chars().chain(path.chars()).all(fine)).then(|| format!("https://{host}/{path}"))
}

fn link(at: &str, branch: &str, inside: &Path, folder: bool, line: Option<u64>) -> Option<String> {
    let host = at.strip_prefix("https://")?.split('/').next()?;
    let has = |name: &str| host.split(['.', '-', ':']).any(|p| p == name);
    let kind = if folder { "tree" } else { "blob" };
    let (middle, mark) = match () {
        _ if has("github") => (format!("{kind}/{branch}"), "L"),
        _ if has("gitlab") => (format!("-/{kind}/{branch}"), "L"),
        _ if has("codeberg") || has("gitea") || has("forgejo") => (if branch == "HEAD" { "src/HEAD".into() } else { format!("src/branch/{branch}") }, "L"),
        _ if has("bitbucket") => (format!("src/{branch}"), "lines-"),
        _ => return None,
    };
    let mut out = format!("{at}/{}", encoded(middle.as_bytes()));
    if !inside.as_os_str().is_empty() {
        out += &format!("/{}", encoded(inside.as_os_str().as_bytes()));
    }
    if let Some(line) = line.filter(|_| !folder) {
        out += &format!("#{mark}{line}");
    }
    Some(out)
}

fn encoded(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |out, b| if b.is_ascii_alphanumeric() || b"-._~/".contains(b) { out + char::from(*b).encode_utf8(&mut [0; 4]) } else { out + &format!("%{b:02X}") })
}

/// Adds new files and folders to the list of those that git leaves alone, at the top of the repository.
pub fn ignore(paths: &[PathBuf]) -> io::Result<()> {
    let first = paths.first().and_then(|p| p.parent()?.canonicalize().ok()).ok_or(ErrorKind::NotFound)?;
    let root = root(&first).ok_or(ErrorKind::NotFound)?;
    // Git reads no list that is a link, and a foreign repository's could point at any file of the person.
    let mut list = std::fs::File::options().read(true).append(true).create(true).custom_flags(libc::O_NOFOLLOW).open(root.join(".gitignore"))?;
    let mut old = vec![];
    list.read_to_end(&mut old)?;
    let mut add = vec![];
    if !old.is_empty() && !old.ends_with(b"\n") {
        add.push(b'\n');
    }
    for path in paths {
        let name = path.file_name().unwrap_or_default();
        let Ok(inside) = first.join(name).strip_prefix(root).map(Path::to_owned) else { continue };
        // A line can't hold a line break, and there is no way to write one.
        if inside.as_os_str().as_bytes().contains(&b'\n') {
            return Err(ErrorKind::InvalidFilename.into());
        }
        let mut line = vec![b'/'];
        for &b in inside.as_os_str().as_bytes() {
            if b"*?[]\\ ".contains(&b) {
                line.push(b'\\');
            }
            line.push(b);
        }
        if path.symlink_metadata()?.is_dir() {
            line.push(b'/');
        }
        if !old.split(|b| *b == b'\n').any(|l| l == line) {
            add.extend(line);
            add.push(b'\n');
        }
    }
    list.write_all(&add)
}

/// A git that runs nothing the repository names, except the filters that `config` has to switch off.
pub(crate) fn safe(root: &Path, config: &[OsString]) -> Command {
    let mut command = Command::new("git");
    command
        .args(["--no-optional-locks", "--literal-pathspecs", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"])
        .args(config)
        .arg("-C")
        .arg(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn run(root: &Path, config: &[OsString], args: &[&str]) -> Option<Vec<u8>> {
    let mut child = safe(root, config)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut from = child.stdout.take()?;
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![];
        let read = from.read_to_end(&mut out);
        let _ = send.send(read.map(|_| out));
    });
    let out = receive.recv_timeout(Duration::from_secs(2));
    if out.is_err() {
        let _ = child.kill();
    }
    let ended = child.wait().ok()?;
    out.ok()?.ok().filter(|_| ended.success())
}

fn parse(out: &[u8], inside: &Path) -> Git {
    let mut git = Git::default();
    let mut commit = String::new();
    let mut records = out.split(|&b| b == 0);
    while let Some(line) = records.next() {
        // The path comes last and may have spaces.
        let field = |n: usize| line.splitn(n + 1, |&b| b == b' ').nth(n);
        let (status, path) = match line.first() {
            Some(b'#') => {
                let text = String::from_utf8_lossy(line);
                if let Some(oid) = text.strip_prefix("# branch.oid ") {
                    commit = oid.chars().take(8).collect();
                } else if let Some(head) = text.strip_prefix("# branch.head ") {
                    git.branch = head.into();
                } else if let Some((ahead, behind)) = text.strip_prefix("# branch.ab +").and_then(|t| t.split_once(" -")) {
                    git.apart = ahead.parse().ok().zip(behind.parse().ok());
                }
                continue;
            }
            Some(b'1' | b'2') => {
                let Some(xy) = line.get(2..4) else { continue };
                let renamed = line[0] == b'2';
                if renamed {
                    // The old name follows as a record of its own.
                    records.next();
                }
                (if xy[1] == b'.' { Status::Staged } else { Status::Modified }, field(if renamed { 9 } else { 8 }))
            }
            Some(b'u') => (Status::Conflict, field(10)),
            Some(b'?') => (Status::New, field(1)),
            Some(b'!') => (Status::Ignored, field(1)),
            _ => continue,
        };
        let Some(path) = path.map(|p| Path::new(OsStr::from_bytes(p))) else { continue };
        let Some(name) = path.strip_prefix(inside).ok().and_then(|p| p.components().next()) else { continue };
        let own = path.components().count() == inside.components().count() + 1;
        // One ignored file does not make its folder ignored.
        if status == Status::Ignored && !own {
            continue;
        }
        let best = git.files.entry(name.as_os_str().to_owned()).or_insert(status);
        *best = status.max(*best);
    }
    if git.branch == "(detached)" {
        git.branch = commit;
    }
    git
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status();
        assert!(ok.unwrap().success(), "{args:?}");
    }

    #[test]
    fn hostile_repositories() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("in");
        fs::create_dir(&p).unwrap();
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        git(&p, &["init", "-q"]);
        fs::write(p.join("file"), "one").unwrap();
        git(&p, &["add", "."]);
        git(&p, &["commit", "-q", "-m", "one"]);
        // The name of the filter holds a "=".
        let ran = t.path().join("ran");
        git(&p, &["config", "filter.a=b.clean", &format!("touch '{}'; cat", ran.display())]);
        fs::write(p.join(".gitattributes"), "* filter=a=b\n").unwrap();
        fs::write(p.join("file"), "two").unwrap();
        status(&p);
        assert!(!ran.exists());
        // The list of what to ignore is a link to a file of the person.
        let mine = t.path().join("bashrc");
        fs::write(&mine, "mine\n").unwrap();
        std::os::unix::fs::symlink(&mine, p.join(".gitignore")).unwrap();
        assert!(ignore(&[p.join("file")]).is_err());
        assert_eq!(fs::read_to_string(&mine).unwrap(), "mine\n");
    }

    #[test]
    fn statuses_and_no_foreign_code() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        assert_eq!(status(p), None);
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        git(p, &["init", "-q", "-b", "trunk"]);
        fs::create_dir_all(p.join("src/deep")).unwrap();
        for f in ["same", "edited", "moved from", "src/deep/x", "src/y"] {
            fs::write(p.join(f), format!("content of {f}")).unwrap();
        }
        fs::write(p.join(".gitignore"), "*.log\nout/\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "one"]);
        fs::write(p.join("edited"), "other").unwrap();
        fs::write(p.join("src/deep/x"), "other").unwrap();
        fs::write(p.join("src/a b.txt"), "new").unwrap();
        fs::write(p.join("a.log"), "").unwrap();
        fs::write(p.join("src/b.log"), "").unwrap();
        fs::create_dir(p.join("out")).unwrap();
        fs::write(p.join("out/o"), "").unwrap();
        git(p, &["mv", "moved from", "moved to"]);

        // A hostile repository: each of these would leave a file behind.
        let trap = p.join(".git/trapped");
        let touch = format!("touch '{}'; cat", trap.display());
        git(p, &["config", "core.fsmonitor", &touch]);
        git(p, &["config", "filter.evil.clean", &touch]);
        git(p, &["config", "filter.evil.required", "true"]);
        fs::write(p.join(".git/info/attributes"), "* filter=evil\n").unwrap();

        let got = status(p).unwrap();
        assert!(!trap.exists(), "looking at a folder ran a program from it");
        assert_eq!((got.branch.as_str(), got.apart), ("trunk", None));
        let mut files: Vec<_> = got.files.iter().map(|(n, s)| (n.to_str().unwrap(), *s)).collect();
        files.sort();
        use Status::*;
        assert_eq!(files, [("a.log", Ignored), ("edited", Modified), ("moved to", Staged), ("out", Ignored), ("src", Modified)]);
        let src = status(&p.join("src")).unwrap();
        let mut files: Vec<_> = src.files.iter().map(|(n, s)| (n.to_str().unwrap(), *s)).collect();
        files.sort();
        assert_eq!(files, [("a b.txt", New), ("b.log", Ignored), ("deep", Modified)]);
    }

    #[test]
    fn what_was_and_who_did_it() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let (far, p) = (t.path().join("far"), t.path().join("here"));
        fs::create_dir(&far).unwrap();
        git(&far, &["init", "-q", "-b", "main"]);
        fs::write(far.join("a b.txt"), "one\ntwo\n").unwrap();
        git(&far, &["add", "."]);
        git(&far, &["commit", "-q", "-m", "Begin"]);
        git(t.path(), &["clone", "-q", "far", "here"]);
        git(&far, &["commit", "-q", "--allow-empty", "-m", "Far"]);
        fs::write(p.join("a b.txt"), "one\nnew\nmore\n").unwrap();
        for n in ["1", "2"] {
            git(&p, &["commit", "-q", "--allow-empty", "-m", n]);
        }
        git(&p, &["fetch", "-q"]);
        assert_eq!(status(&p).unwrap().apart, Some((2, 1)));

        let trap = p.join(".git/trapped");
        let touch = format!("touch '{}'; cat", trap.display());
        for key in ["core.fsmonitor", "filter.evil.clean", "diff.evil.textconv", "diff.evil.command"] {
            git(&p, &["config", key, &touch]);
        }
        fs::write(p.join(".git/info/attributes"), "* filter=evil diff=evil\n").unwrap();
        let file = p.join("a b.txt");
        let (root, blob) = last(&file).unwrap();
        assert_eq!((root, blob.len()), (p.canonicalize().unwrap(), 40));
        assert_eq!(last(&p.join("none")), None);
        let who = author(&file, 1).unwrap();
        assert_eq!((who.name.as_str(), who.subject.as_str()), ("t", "Begin"));
        assert_eq!(author(&file, 2), None);
        assert!(!trap.exists(), "asking about a file ran a program from its folder");

        assert_eq!(web(&file, None), None);
        git(&p, &["remote", "set-url", "origin", "git@github.com:me/it.git"]);
        assert_eq!(web(&file, Some(2)).unwrap(), "https://github.com/me/it/blob/main/a%20b.txt#L2");
        assert_eq!(web(&p, Some(2)).unwrap(), "https://github.com/me/it/tree/main");

        fs::write(p.join(".gitignore"), "*.log").unwrap();
        for f in ["n[1]*.txt", "#x", "!y "] {
            fs::write(p.join(f), "").unwrap();
        }
        fs::create_dir(p.join("sub")).unwrap();
        fs::write(p.join("sub/z"), "").unwrap();
        ignore(&["n[1]*.txt", "#x", "!y ", "sub"].map(|f| p.join(f))).unwrap();
        ignore(&[p.join("sub")]).unwrap();
        assert_eq!(fs::read_to_string(p.join(".gitignore")).unwrap(), "*.log\n/n\\[1\\]\\*.txt\n/#x\n/!y\\ \n/sub/\n");
        let new: Vec<_> = status(&p).unwrap().files.into_iter().filter(|f| f.1 == Status::New).map(|f| f.0).collect();
        assert_eq!(new, [".gitignore"]);
    }

    #[test]
    fn addresses_of_websites() {
        for (remote, at) in [
            ("https://me:secret@github.com/a/b.git", Some("https://github.com/a/b")),
            ("ssh://git@gitlab.example.org:2222/g/s/b.git", Some("https://gitlab.example.org/g/s/b")),
            ("git@codeberg.org:a/b", Some("https://codeberg.org/a/b")),
            ("https://git.example.org:8443/a/b/", Some("https://git.example.org:8443/a/b")),
            ("/srv/git/b.git", None),
            ("file:///srv/b.git", None),
            ("https://github.com/a/b\"><x", None),
        ] {
            assert_eq!(address(remote).as_deref(), at, "{remote}");
        }
        let of = |at: &str, line| link(at, "feature/x#1", Path::new("src/a.rs"), false, line);
        assert_eq!(of("https://gitlab.example.org/g/b", Some(3)).unwrap(), "https://gitlab.example.org/g/b/-/blob/feature/x%231/src/a.rs#L3");
        assert_eq!(of("https://codeberg.org/a/b", None).unwrap(), "https://codeberg.org/a/b/src/branch/feature/x%231/src/a.rs");
        assert_eq!(of("https://example.org/a/b", None), None);
    }

    #[test]
    fn conflicts_and_detached() {
        let out = b"# branch.oid 0123456789abcdef\0# branch.head (detached)\0u UU N... 100644 100644 100644 100644 1 2 3 a file\0";
        let got = parse(out, Path::new(""));
        assert_eq!((got.branch.as_str(), got.files[OsStr::new("a file")]), ("01234567", Status::Conflict));
    }
}

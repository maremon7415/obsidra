//! What git says about the files of a folder.
//!
//! Showing a folder must never run code from it, and a repository's own config can name programs
//! that `git status` starts. All of those are switched off here.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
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
    /// By name in the folder that was asked about. Unchanged files are not listed.
    pub files: HashMap<OsString, Status>,
}

/// None when the folder is in no repository, git is missing, or it takes longer than two seconds.
pub fn status(dir: &Path) -> Option<Git> {
    let dir = dir.canonicalize().ok()?;
    let root = dir.ancestors().find(|p| p.join(".git").symlink_metadata().is_ok())?;
    // Filters run on changed files, and their commands may come from the repository's config.
    let mut off: Vec<OsString> = vec![];
    let names = run(root, &[], &["config", "--includes", "--show-scope", "--name-only", "-z", "--list"])?;
    let mut parts = names.split(|&b| b == 0);
    while let (Some(scope), Some(key)) = (parts.next(), parts.next()) {
        if matches!(scope, b"local" | b"worktree") && key.starts_with(b"filter.") {
            let name = &key[..key.iter().rposition(|&b| b == b'.')?];
            for value in [&b".clean="[..], b".process=", b".required=false"] {
                off.push("-c".into());
                off.push(OsStr::from_bytes(&[name, value].concat()).to_owned());
            }
        }
    }
    let inside = dir.strip_prefix(root).ok()?;
    let out = run(root, &off, &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=normal", "--ignored=traditional", "--ignore-submodules=all", "--", dir.to_str()?])?;
    Some(parse(&out, inside))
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
        assert_eq!(got.branch, "trunk");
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
    fn conflicts_and_detached() {
        let out = b"# branch.oid 0123456789abcdef\0# branch.head (detached)\0u UU N... 100644 100644 100644 100644 1 2 3 a file\0";
        let got = parse(out, Path::new(""));
        assert_eq!((got.branch.as_str(), got.files[OsStr::new("a file")]), ("01234567", Status::Conflict));
    }
}

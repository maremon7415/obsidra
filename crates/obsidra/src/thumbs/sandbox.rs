//! Runs a program on one file that may be made to hurt it: with little memory and time, and, where
//! bubblewrap is installed, without the network, the home folder or anything else to reach.

use gtk::glib;
use std::ffi::OsString;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const TIME: Duration = Duration::from_secs(15);
const MEMORY: u64 = 2 << 30;
/// The largest file a program may write.
const OUTPUT: u64 = 256 << 20;
const SAID: &str = "said";

/// What every program needs to start, and nobody's own files.
const SEEN: [&str; 15] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib64", "/opt", "/nix/store", "/gnu/store", "/etc/fonts", "/etc/alternatives", "/etc/ld.so.cache", "/etc/ld.so.conf", "/etc/ld.so.conf.d", "/etc/libreoffice", "/var/cache/fontconfig",
];

/// Installed is not enough: some distributions forbid what it needs.
static BWRAP: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let bwrap = glib::find_program_in_path("bwrap")?;
    let works = Command::new(&bwrap).args(["--ro-bind", "/", "/", "--unshare-all", "true"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    works.is_ok_and(|s| s.success()).then_some(bwrap)
});

/// A folder of our own for what a program writes; it goes away with this value.
pub struct Desk {
    dir: PathBuf,
    /// For an office suite, which takes its time and its memory.
    pub patient: bool,
}

impl Desk {
    pub fn new() -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = glib::user_runtime_dir().join(format!("obsidra-work-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
        Some(Desk { dir, patient: false })
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// A file the program wrote, unless it left a link to somebody else's.
    pub fn made(&self, name: &str) -> Option<PathBuf> {
        Some(self.at(name)).filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
    }

    /// The beginning of what the last program printed.
    pub fn said(&self) -> String {
        let mut said = vec![];
        if let Some(file) = self.made(SAID) {
            let _ = std::fs::File::open(file).and_then(|f| std::io::Read::read_to_end(&mut std::io::Read::take(f, 1 << 20), &mut said));
        }
        String::from_utf8_lossy(&said).into_owned()
    }

    /// The program set up to see `inputs` and this folder at their real paths, and little else.
    fn command(&self, program: &Path, args: &[OsString], inputs: &[&Path]) -> Command {
        let mut command = match &*BWRAP {
            Some(bwrap) => {
                let mut c = Command::new(bwrap);
                c.args(["--unshare-all", "--die-with-parent", "--new-session", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
                for dir in SEEN {
                    c.args(["--ro-bind-try", dir, dir]);
                }
                c.arg("--bind").arg(&self.dir).arg(&self.dir);
                // A file that is there already may be a link, which nothing can be laid over.
                // Out of an AppImage the program needs the libraries beside it.
                let program_at = crate::bundle::DIR.as_deref().filter(|b| program.starts_with(b)).unwrap_or(program);
                for file in [program_at].into_iter().chain(inputs.iter().copied()).filter(|f| !SEEN.iter().any(|d| f.starts_with(d)) && !f.starts_with(&self.dir)) {
                    c.arg("--ro-bind").arg(file).arg(file);
                }
                c.arg("--chdir").arg(&self.dir).arg("--").arg(program);
                c
            }
            None => {
                let mut c = Command::new(program);
                c.current_dir(&self.dir);
                c
            }
        };
        command.args(args).env_clear().env("PATH", "/usr/local/bin:/usr/bin:/bin").env("HOME", &self.dir).env("XDG_RUNTIME_DIR", &self.dir).env("TMPDIR", &self.dir);
        for keep in ["LANG", "LC_ALL", "LC_CTYPE", "XDG_DATA_DIRS"] {
            if let Some(value) = std::env::var_os(keep) {
                command.env(keep, value);
            }
        }
        command.stderr(Stdio::null()).process_group(0);
        command
    }

    /// Starts a program that stays and answers through pipes. The thread that calls this has to outlive it.
    pub fn stay(&self, program: &Path, args: &[OsString], input: &Path) -> std::io::Result<Child> {
        let mut command = self.command(program, args, &[input]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        // The file is mapped, so it counts as memory too.
        bound(&mut command, MEMORY + input.metadata().map_or(0, |m| m.len()), None, 0, OUTPUT);
        command.spawn()
    }

    /// Whether the program ended well. It sees `input` and this folder at their real paths.
    pub fn run(&self, program: &Path, args: &[OsString], input: &Path, give_up: &dyn Fn() -> bool) -> bool {
        let mut command = self.command(program, args, &[input]);
        let Ok(said) = std::fs::File::create(self.at(SAID)) else { return false };
        command.stdin(Stdio::null()).stdout(said);
        let (time, memory) = if self.patient { (TIME * 6, MEMORY * 2) } else { (TIME, MEMORY) };
        bound(&mut command, memory, Some(time), 10, OUTPUT);
        let Ok(mut child) = command.spawn() else { return false };
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if started.elapsed() < time && !give_up() => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    end(&mut child);
                    return false;
                }
            }
        }
    }
}

impl Desk {
    /// Runs a program that hears `words`, reads `inputs` and pours what it makes into `out`. Gives its code, unless it had to be stopped.
    pub fn pour(&self, program: &Path, args: &[OsString], inputs: &[&Path], words: &[u8], out: std::fs::File, give_up: &dyn Fn() -> bool) -> Option<i32> {
        let size: u64 = inputs.iter().filter_map(|i| i.metadata().ok()).map(|m| m.len()).sum();
        // As slow as a drive in a drawer, and then some.
        let time = TIME * 4 + Duration::from_secs(size / (4 << 20));
        let mut command = self.command(program, args, inputs);
        command.stdin(Stdio::piped()).stdout(out);
        bound(&mut command, MEMORY + size * 2, Some(time), 5, u64::MAX);
        let mut child = command.spawn().ok()?;
        let heard = child.stdin.take().is_some_and(|mut i| std::io::Write::write_all(&mut i, words).is_ok());
        let started = Instant::now();
        while heard && started.elapsed() < time && !give_up() {
            match child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        end(&mut child);
        None
    }
}

/// Stops a program from here and everything it started.
pub fn end(child: &mut Child) {
    // SAFETY: the group is the child's own, and the child has not been waited for yet.
    unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
    let _ = child.wait();
}

fn bound(command: &mut Command, memory: u64, time: Option<Duration>, nice: i32, output: u64) {
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            let limit = |what, most: u64| libc::setrlimit(what, &libc::rlimit { rlim_cur: most, rlim_max: most });
            limit(libc::RLIMIT_AS, memory);
            match time {
                Some(time) => _ = limit(libc::RLIMIT_CPU, 2 * time.as_secs()),
                None => _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL),
            }
            limit(libc::RLIMIT_FSIZE, output);
            limit(libc::RLIMIT_CORE, 0);
            libc::setpriority(libc::PRIO_PROCESS, 0, nice);
            Ok(())
        });
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, input: &Path) -> (Desk, bool) {
        let desk = Desk::new().unwrap();
        let done = desk.run(Path::new("/bin/sh"), &["-c".into(), script.into(), "sh".into(), input.into()], input, &|| false);
        (desk, done)
    }

    #[test]
    fn a_program_sees_its_file_and_little_else() {
        let input = std::env::temp_dir().join(format!("obsidra-sandbox-{}", std::process::id()));
        std::fs::write(&input, "tea").unwrap();
        let (desk, done) = sh("cat \"$1\" > out; echo hi", &input);
        assert_eq!(desk.said(), "hi\n");
        assert!(done && std::fs::read(desk.made("out").unwrap()).unwrap() == b"tea");
        assert!(!sh("exit 3", &input).1);
        let (desk, _) = sh("ln -s \"$1\" out", &input);
        assert!(desk.made("out").is_none(), "a link is not a result");
        if BWRAP.is_some() {
            let real = std::env::var_os("HOME").unwrap();
            let look = format!("test ! -e '{}' && test -z \"$(ls /sys/class/net 2>/dev/null)\" && ! echo x 2>/dev/null > \"$1\"", Path::new(&real).join(".config").display());
            assert!(sh(&look, &input).1, "neither home nor network, and the file can't be changed");
        }
        let _ = std::fs::remove_file(&input);
    }

    #[test]
    fn a_greedy_program_is_stopped() {
        let start = Instant::now();
        let desk = Desk::new().unwrap();
        assert!(!desk.run(Path::new("/bin/sh"), &["-c".into(), "sleep 60 & sleep 60".into()], Path::new("/bin/sh"), &|| start.elapsed() > Duration::from_millis(300)));
        assert!((300..5000).contains(&start.elapsed().as_millis()));
        assert!(!sh("ulimit -v 9000000", Path::new("/bin/sh")).1, "the limit can't be raised");
    }
}

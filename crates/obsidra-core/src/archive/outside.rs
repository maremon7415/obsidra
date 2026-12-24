//! Kinds that only the installed 7-Zip reads: Windows images, squashfs, installers, disks of virtual machines and
//! more. It lists and unpacks; what it wrote is checked like everything else.

use crate::t;
use super::*;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

fn program() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND.get_or_init(|| ["7zz", "7z"].iter().find_map(|name| on_path(name))).as_deref()
}

pub(super) fn installed() -> bool {
    program().is_some()
}

fn command() -> Result<Command> {
    let mut c = Command::new(program().with_context(|| t!("Install 7-Zip (the program 7z or 7zz) to open this kind of archive"))?);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Text as UTF-8, names as they are and not as patterns, and no question about a password.
    c.args(["-sccUTF-8", "-scsUTF-8", "-spd", "-p", "-y"]);
    Ok(c)
}

/// What it said went wrong, in its own words.
fn why(said: &str) -> anyhow::Error {
    if said.contains("Wrong password") || said.contains("encrypted archive") {
        return anyhow::anyhow!(t!("Archives of this kind with a password can't be opened"));
    }
    let line = said.lines().map(str::trim).filter(|l| !l.is_empty()).find(|l| !l.starts_with("ERROR:") || !said.contains("Open ERROR")).unwrap_or_default();
    match line.trim_start_matches("Open ERROR:").trim_start_matches("ERROR:").trim() {
        "" => anyhow::anyhow!(t!("The archive is damaged or of a kind that can't be read")),
        what => anyhow::anyhow!(t!("The archive is damaged ({what})", what)),
    }
}

pub(super) struct Member {
    pub path: PathBuf,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub packed: u64,
    pub modified: i64,
    pub mode: Option<u32>,
    pub method: String,
}

/// "2024-05-27 10:00:01.25", in local time.
fn when(text: &str) -> Option<i64> {
    let n: Vec<i32> = text.split(['-', ' ', ':', '.']).take(6).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [year, month, day, hour, minute, second] = n[..] else { return None };
    // SAFETY: tm is plain numbers; mktime only reads and normalises it.
    Some(unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst) = (year.checked_sub(1900)?, month.checked_sub(1)?, day, hour, minute, second, -1);
        libc::mktime(&mut tm)
    })
}

/// "drwxr-x---" as a number.
fn mode(text: &str) -> Option<u32> {
    let bits = text.as_bytes().get(1..10)?;
    Some(bits.iter().fold(0, |m, &b| m << 1 | u32::from(!matches!(b, b'-' | b'S' | b'T'))))
}

pub(super) fn list(file: &Path, each: &mut dyn FnMut(Member) -> Result<()>) -> Result<()> {
    let mut child = command()?.args(["l", "-slt", "-ba", "--"]).arg(std::path::absolute(file)?).spawn()?;
    let mut lines = BufReader::new(child.stdout.take().expect("piped"));
    let errors = child.stderr.take().expect("piped");
    let said = std::thread::spawn(move || said(errors));
    // Stopped when this ends early, for too many members or a broken pipe.
    let mut child = Piped(child);
    let (mut now, mut any) = (None::<Member>, false);
    let mut line = vec![];
    loop {
        line.clear();
        let n = lines.by_ref().take(64 << 10).read_until(b'\n', &mut line)?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if n == 0 || text.is_empty() {
            if let Some(done) = now.take() {
                any = true;
                each(done)?;
            }
            if n == 0 {
                break;
            }
            continue;
        }
        let Some((key, value)) = text.split_once(" = ").or_else(|| text.strip_suffix(" =").map(|k| (k, ""))) else { continue };
        if key == "Path" && now.is_none() {
            now = clean(value.as_bytes()).map(|path| Member { path, dir: false, link: false, size: 0, packed: 0, modified: 0, mode: None, method: String::new() });
            continue;
        }
        let Some(m) = &mut now else { continue };
        match key {
            "Folder" => m.dir |= value == "+",
            "Size" => m.size = value.parse().unwrap_or(0),
            "Packed Size" => m.packed = value.parse().unwrap_or(0),
            "Modified" => m.modified = when(value).unwrap_or(0),
            "Mode" => (m.mode, m.link, m.dir) = (mode(value), value.starts_with('l'), m.dir || value.starts_with('d')),
            // "D" is a folder in Windows' words, "D_ drwxr-xr-x" with those of Unix behind it.
            "Attributes" => {
                m.dir |= value.starts_with('D');
                if let Some((_, unix)) = value.split_once(' ') {
                    (m.mode, m.link) = (mode(unix), unix.starts_with('l'));
                }
            }
            "Symbolic Link" => m.link |= !value.is_empty(),
            "Method" => m.method = value.into(),
            _ => {}
        }
    }
    let ended = child.0.wait()?;
    if !ended.success() && !any {
        return Err(why(&said.join().unwrap_or_default()));
    }
    Ok(())
}

fn said(from: impl Read) -> String {
    let mut text = vec![];
    let _ = from.take(256 << 10).read_to_end(&mut text);
    String::from_utf8_lossy(&text).into_owned()
}

/// Runs it over `file` until it is done, the disk is full or the person stops it. Hands back what it complained about.
fn watch(mut child: Child, meter: &Meter, dir: &Path, total: u64) -> Result<String> {
    let (mut out, errors) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let mut child = Piped(child);
    let percent = AtomicU64::new(0);
    std::thread::scope(|s| {
        s.spawn(|| {
            // " 12% 34 - name", with backspaces over it.
            let (mut buf, mut n) = ([0; 4096], 0u64);
            while let Ok(got @ 1..) = out.read(&mut buf) {
                for b in &buf[..got] {
                    match b {
                        b'0'..=b'9' => n = (n * 10 + u64::from(b - b'0')).min(1000),
                        b'%' => _ = percent.fetch_max(n.min(100), Relaxed),
                        _ => n = 0,
                    }
                }
            }
        });
        let said = s.spawn(|| said(errors));
        let mut seen = 0;
        let ended = loop {
            if let Some(ended) = child.0.try_wait()? {
                break ended;
            }
            let now = total / 100 * percent.load(Relaxed);
            let full = extract::free_space(dir)? < extract::KEEP_FREE;
            if full || meter.add(now.saturating_sub(seen), String::new).is_err() {
                let _ = child.0.kill();
                bail!(if full { anyhow::anyhow!(t!("There is not enough free space here for what is in this archive")) } else { Stopped.into() });
            }
            seen = seen.max(now);
            std::thread::sleep(Duration::from_millis(40));
        };
        let said = said.join().unwrap_or_default();
        let real: Vec<&str> = said.lines().filter(|l| !l.trim().is_empty() && !l.contains("Dangerous link")).collect();
        // Killed, by the system when memory runs out: it says nothing, and the last file is cut.
        let Some(code) = ended.code() else { bail!(t!("7-Zip was stopped before it was done")) };
        if code > 1 && (!real.is_empty() || said.trim().is_empty()) {
            return Err(why(&real.join("\n")));
        }
        Ok(said)
    })
}

/// Unpacks into the empty folder `root`. Links are taken away again and handed over, because only the caller
/// makes those that stay inside. Also hands over what was left out.
#[allow(clippy::type_complexity)]
pub(super) fn unpack_to(file: &Path, members: Option<&[&Path]>, root: &Path, meter: &Meter, total: u64) -> Result<(Vec<(PathBuf, PathBuf)>, Vec<String>)> {
    let mut c = command()?;
    c.args(["x", "-bso0", "-bse2", "-bsp1"]);
    let mut o = OsString::from("-o");
    o.push(root);
    c.arg(o);
    let wanted = root.with_extension("wanted");
    if let Some(members) = members {
        let mut list = File::create_new(&wanted)?;
        for m in members {
            list.write_all(m.as_os_str().as_bytes())?;
            list.write_all(b"\n")?;
        }
        let mut i = OsString::from("-i@");
        i.push(&wanted);
        c.arg(i);
    }
    let said = watch(c.arg("--").arg(std::path::absolute(file)?).spawn()?, meter, root, total)?;
    // "ERROR: Dangerous link path was ignored : name : target"
    let mut left_out: Vec<String> = said.lines().filter(|l| l.contains("Dangerous link")).filter_map(|l| l.split(" : ").nth(1)).map(Into::into).collect();
    let (mut links, mut todo) = (vec![], vec![root.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let (path, meta) = (entry.path(), entry.metadata()?);
            let inside = path.strip_prefix(root).expect("below root").to_path_buf();
            if meta.is_dir() {
                std::fs::set_permissions(&path, PermissionsExt::from_mode(meta.permissions().mode() & 0o777 | 0o700))?;
                todo.push(path);
            } else if meta.is_symlink() {
                links.push((inside, std::fs::read_link(&path)?));
                std::fs::remove_file(&path)?;
            } else if meta.is_file() {
                std::fs::set_permissions(&path, PermissionsExt::from_mode(meta.permissions().mode() & 0o777 | 0o600))?;
            } else {
                left_out.push(inside.to_string_lossy().into_owned());
                std::fs::remove_file(&path)?;
            }
        }
    }
    Ok((links, left_out))
}

pub(super) fn test(file: &Path, meter: &Meter, total: u64) -> Result<()> {
    let child = command()?.args(["t", "-bso0", "-bse2", "-bsp1", "--"]).arg(std::path::absolute(file)?).spawn()?;
    watch(child, meter, file.parent().unwrap_or(Path::new("/")), total).map(drop)
}

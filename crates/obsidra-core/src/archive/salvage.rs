//! What is still good in a damaged archive.

use super::extract::{Job, copy};
use super::*;

/// Unpacks again and again, each time without the members that failed. Members of a solid block need
/// those before them, so there nothing more comes after a few rounds.
pub(super) fn rounds(file: &Path, archive: &Packed, job: &Job, seen: &Mutex<HashMap<usize, bool>>, unpack: &dyn Fn() -> Result<()>) -> Result<()> {
    let alone = is_zip(file);
    let mut idle = 0;
    for _ in 0..1000 {
        let good = || seen.lock().unwrap().values().filter(|&&done| done).count();
        let before = good();
        match unpack() {
            Err(e) if e.is::<Damaged>() && !job.meter.cancel.is_cancelled() => {}
            done => {
                done?;
                break;
            }
        }
        idle = if good() == before { idle + 1 } else { 0 };
        if idle == 3 && !alone {
            break;
        }
    }
    let seen = seen.lock().unwrap();
    for e in archive.entries().iter().filter(|e| !e.is_dir) {
        let now = seen.get(&std::ptr::from_ref(e).addr());
        if now != Some(&true)
            && let Some(path) = job.target(archive.names.of(e).as_bytes())
        {
            job.is_damaged(&path);
            // Nothing came of it, and an empty file would only look like something.
            let full = job.root.join(&path);
            if now.is_some() && e.size > 0 && full.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == 0) {
                std::fs::remove_file(full)?;
            }
        }
    }
    Ok(())
}

pub(super) fn is_zip(file: &Path) -> bool {
    let mut head = [0; 4];
    File::open(file).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head == b"PK\x03\x04"
}

/// What `find` came to.
enum Next {
    Member,
    /// The list at the end of a zip.
    List,
    Nothing,
}

/// Goes on to the next member, past anything that is none. Also hands over the checksum that is noted behind
/// a member whose size was not known in time.
fn find(raw: &mut BufReader<Tracked>, cancel: &Cancel) -> Result<(Next, Option<u32>)> {
    let (mut last, mut crc) = (0u32, None);
    for (n, byte) in raw.by_ref().bytes().enumerate() {
        last = last << 8 | u32::from(byte?);
        match last {
            0x504B_0304 => return Ok((Next::Member, crc)),
            0x504B_0102 => return Ok((Next::List, crc)),
            // Right behind the data, "PK", 7, 8 and the checksum.
            _ if n == 7 && crc == Some(0) => crc = Some(last.swap_bytes()),
            0x504B_0708 if n == 3 => crc = Some(0),
            _ => {}
        }
        if n % (1 << 20) == 0 && cancel.is_cancelled() {
            return Err(cancelled().into());
        }
    }
    Ok((Next::Nothing, crc.filter(|&c| c != 0)))
}

/// Reads a zip without its list, from the note in front of each member.
pub(super) fn zip(file: &Path, job: &Job) -> Result<()> {
    let mut raw = BufReader::with_capacity(256 << 10, Tracked { file: File::open(file)?, at: job.meter.done.clone() });
    let mut next = find(&mut raw, job.meter.cancel)?.0;
    loop {
        match next {
            Next::Member => {}
            Next::List => return Ok(()),
            Next::Nothing => {
                job.is_damaged(Path::new(t!("Everything behind the damage")));
                return Ok(());
            }
        }
        let mut head = [0; 26];
        if raw.read_exact(&mut head).is_err() {
            next = Next::Nothing;
            continue;
        }
        let two = |at: usize| u16::from_le_bytes([head[at], head[at + 1]]);
        let four = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().expect("four"));
        let (flags, method, crc) = (two(2), two(4), four(10));
        let (mut packed, mut size) = (u64::from(four(14)), u64::from(four(18)));
        let (mut name, mut extra) = (vec![0; two(22).into()], vec![0; two(24).into()]);
        if raw.read_exact(&mut name).and_then(|()| raw.read_exact(&mut extra)).is_err() {
            next = Next::Nothing;
            continue;
        }
        let mut rest = &extra[..];
        while let [a, b, c, d, more @ ..] = rest {
            let (id, len) = (u16::from_le_bytes([*a, *b]), usize::from(u16::from_le_bytes([*c, *d])));
            let Some(body) = more.get(..len) else { break };
            if id == 1 && len >= 16 {
                let eight = |at: usize| u64::from_le_bytes(body[at..at + 8].try_into().expect("eight"));
                (size, packed) = (eight(0), eight(8));
            }
            rest = &more[len..];
        }
        // The sizes come only behind the data. Packed data knows its end by itself.
        let later = flags & 8 != 0;
        let begin = raw.stream_position()?;
        let folder = name.ends_with(b"/");
        let path = job.target(names::one(&name).as_bytes());
        let readable = flags & 1 == 0 && (method == 8 || (method == 0 && !later));
        if let Some(path) = path {
            if folder {
                job.folder(&path, None, None)?;
            } else if !readable {
                job.is_damaged(&path);
            } else if let Some(mut out) = job.file(&path, None)? {
                let mut body: Box<dyn Read> = if method == 0 { Box::new(raw.by_ref().take(packed)) } else { Box::new(flate2::bufread::DeflateDecoder::new(&mut raw)) };
                let mut sum = Sum { from: &mut *body, crc: flate2::Crc::new() };
                let done = copy(job, &mut sum, &mut out, &path, (!later).then_some(size));
                let got = sum.crc.sum();
                drop(body);
                if done.as_ref().is_err_and(|e| !e.is::<Damaged>()) {
                    return done;
                }
                let mut good = done.is_ok();
                if later {
                    let (found, noted) = find(&mut raw, job.meter.cancel)?;
                    next = found;
                    good &= noted == Some(got);
                } else {
                    good &= crc == got;
                }
                if !good {
                    job.is_damaged(&path);
                }
                if later {
                    continue;
                }
            }
        }
        if !later {
            raw.seek(SeekFrom::Start(begin.saturating_add(packed).min(i64::MAX as u64)))?;
        }
        next = find(&mut raw, job.meter.cancel)?.0;
    }
}

struct Sum<'a> {
    from: &'a mut dyn Read,
    crc: flate2::Crc,
}

impl Read for Sum<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(buf)?;
        self.crc.update(&buf[..n]);
        Ok(n)
    }
}

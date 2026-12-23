//! Runs another program with a time limit, a limit on what it may say, and a way to stop it.

use crate::t;
use crate::Cancel;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub struct Said {
    pub ok: bool,
    pub out: Vec<u8>,
    /// The end of its messages.
    pub err: String,
}

enum Part {
    Out(io::Result<Vec<u8>>),
    Err(String),
}

/// `hear` gets every line of its messages as it comes in.
pub fn run(command: &mut Command, limit: Duration, most: u64, cancel: &Cancel, mut hear: impl FnMut(&str)) -> io::Result<Said> {
    // A group of its own, so that what it starts stops with it.
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn()?;
    let (send, parts) = mpsc::channel();
    let (out, err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let tell = send.clone();
    std::thread::spawn(move || {
        let mut all = vec![];
        let read = out.take(most + 1).read_to_end(&mut all);
        _ = tell.send(Part::Out(read.map(|_| all)));
    });
    std::thread::spawn(move || {
        let mut from = BufReader::new(err);
        let mut line = vec![];
        while from.by_ref().take(16 << 10).read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            _ = send.send(Part::Err(String::from_utf8_lossy(&line).trim_end().to_owned()));
            line.clear();
        }
    });
    let end = Instant::now() + limit;
    let (mut out, mut err) = (vec![], String::new());
    let stopped = loop {
        match parts.recv_timeout(Duration::from_millis(50)) {
            Ok(Part::Out(Ok(all))) if all.len() as u64 > most => break Some(io::Error::other(t!("it said more than expected"))),
            Ok(Part::Out(all)) => out = all?,
            Ok(Part::Err(line)) => {
                hear(&line);
                if err.len() > 8 << 10 {
                    err.clear();
                }
                err += &line;
                err.push('\n');
            }
            // Both ends are closed: it is done, or will be at once.
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if cancel.is_cancelled() {
            break Some(io::ErrorKind::Interrupted.into());
        }
        if Instant::now() > end {
            break Some(io::ErrorKind::TimedOut.into());
        }
    };
    if stopped.is_some() {
        // SAFETY: the group is the child's own, and it has not been waited for, so its number is still taken.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    }
    let status = child.wait()?;
    match stopped {
        Some(why) => Err(why),
        None => Ok(Said { ok: status.success(), out, err }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, limit: u64, cancel: &Cancel) -> io::Result<Said> {
        run(Command::new("sh").args(["-c", script]), Duration::from_millis(limit), 1000, cancel, |_| {})
    }

    #[test]
    fn limits() {
        let said = sh("echo one; echo two >&2; exit 3", 5000, &Cancel::default()).unwrap();
        assert_eq!((said.ok, &said.out[..], said.err.as_str()), (false, &b"one\n"[..], "two\n"));
        let start = Instant::now();
        assert_eq!(sh("sleep 20 & sleep 20", 200, &Cancel::default()).err().unwrap().kind(), io::ErrorKind::TimedOut);
        let stop = Cancel::default();
        stop.cancel();
        assert_eq!(sh("sleep 20", 60_000, &stop).err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert!(sh("yes", 60_000, &Cancel::default()).is_err());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}

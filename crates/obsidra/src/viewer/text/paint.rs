//! Colours for the lines on the screen, found on a thread of their own. It keeps its own copy of the text and
//! is told of every change, so typing never waits for it.

use crate::viewer::syntax::{self, Language, State};
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::mpsc::{Receiver, Sender, channel};

pub enum Job {
    /// `gone` lines from `from` on are now `new`.
    Edit { from: usize, gone: usize, new: Vec<String> },
    Want(Range<usize>),
}

pub struct Painted {
    /// How many edits the thread knew of.
    pub version: u64,
    pub from: usize,
    pub lines: Vec<Vec<(u32, u32, u8)>>,
}

pub enum Said {
    /// None when it is plain text.
    Language(Option<&'static str>),
    Painted(Painted),
}

/// How it stands at the start of every so many lines is remembered.
const STEP: usize = 128;
/// Farther away than this, a guess comes first: from here on down, as if nothing were open.
const FAR: usize = 12 * STEP;

/// The thread ends when the sender is dropped.
pub fn start(name: String) -> (Sender<Job>, async_channel::Receiver<Said>) {
    let (jobs, inbox) = channel();
    let (outbox, said) = async_channel::unbounded();
    // Without a thread the text stays plain.
    let _ = std::thread::Builder::new().name("colours".into()).spawn(move || work(&name, &inbox, &outbox));
    (jobs, said)
}

fn work(name: &str, inbox: &Receiver<Job>, outbox: &async_channel::Sender<Said>) {
    let mut lines = vec![String::new()];
    let mut version = 0;
    let mut language: Option<Option<Language>> = None;
    let mut states: Vec<State> = vec![];
    let mut want: Option<Range<usize>> = None;
    let mut guessed = false;
    let mut todo = VecDeque::new();
    loop {
        if todo.is_empty() && want.is_none() {
            let Ok(job) = inbox.recv() else { return };
            todo.push_back(job);
        }
        todo.extend(inbox.try_iter());
        for job in todo.drain(..) {
            match job {
                Job::Edit { from, gone, new } => {
                    let from = from.min(lines.len());
                    lines.splice(from..(from + gone).min(lines.len()), new);
                    states.truncate(from / STEP + 1);
                    version += 1;
                }
                Job::Want(range) => {
                    want = Some(range);
                    guessed = false;
                }
            }
        }
        let Some(range) = want.take() else { continue };
        let language = *language.get_or_insert_with(|| {
            let found = syntax::find(name, lines.first().map_or("", String::as_str));
            let _ = outbox.send_blocking(Said::Language(found.map(|l| l.name.as_str())));
            found
        });
        let Some(language) = language else { continue };
        let range = range.start..range.end.min(lines.len());
        if range.is_empty() {
            continue;
        }
        if states.is_empty() {
            states.push(State::new(language));
        }
        let mut paint = |mut state: State, from: usize, lines: &mut [String]| {
            for line in &mut lines[from..range.start] {
                state.line(line);
            }
            let lines = lines[range.clone()].iter_mut().map(|l| state.line(l)).collect();
            outbox.send_blocking(Said::Painted(Painted { version, from: range.start, lines })).is_ok()
        };
        if !guessed && range.start > (states.len() - 1) * STEP + FAR {
            guessed = true;
            if !paint(State::new(language), range.start, &mut lines) {
                return;
            }
        }
        while (states.len() - 1) < range.start / STEP {
            let from = (states.len() - 1) * STEP;
            let mut state = states[states.len() - 1].clone();
            for line in &mut lines[from..from + STEP] {
                state.line(line);
            }
            states.push(state);
            todo.extend(inbox.try_iter());
            if !todo.is_empty() {
                want = Some(range.clone());
                break;
            }
        }
        if want.is_none() {
            let at = range.start / STEP;
            if !paint(states[at].clone(), at * STEP, &mut lines) {
                return;
            }
        }
    }
}

/// Lines as a text buffer counts them.
pub fn split(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(at) = rest.find(['\n', '\r', '\u{2029}']) {
        out.push(rest[..at].to_owned());
        let end = if rest[at..].starts_with("\r\n") { 2 } else { rest[at..].chars().next().map_or(1, char::len_utf8) };
        rest = &rest[at + end..];
    }
    out.push(rest.to_owned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(said: &async_channel::Receiver<Said>) -> Painted {
        loop {
            if let Said::Painted(p) = said.recv_blocking().unwrap() {
                return p;
            }
        }
    }

    #[test]
    fn colours_follow_the_edits() {
        let (jobs, said) = start("a.rs".into());
        let mut text = vec!["let a = 1;".to_owned(); 5000];
        text[10] = "/* open".into();
        jobs.send(Job::Edit { from: 0, gone: 1, new: text }).unwrap();
        jobs.send(Job::Want(4000..4002)).unwrap();
        // First as if nothing were open, then with the comment that began far above.
        assert_ne!(next(&said).lines[0], [(0, 10, syntax::COMMENT)]);
        let sure = next(&said);
        assert_eq!((sure.version, sure.from, &sure.lines[1][..]), (1, 4000, &[(0, 10, syntax::COMMENT)][..]));
        jobs.send(Job::Edit { from: 10, gone: 1, new: vec!["// one".into(), "x".into()] }).unwrap();
        jobs.send(Job::Want(10..12)).unwrap();
        let after = next(&said);
        assert_eq!((after.version, &after.lines[0][..]), (2, &[(0, 6, syntax::COMMENT)][..]));
        assert!(after.lines[1].is_empty());
        // More than there is.
        jobs.send(Job::Want(4990..9000)).unwrap();
        jobs.send(Job::Want(9000..9001)).unwrap();
        drop(jobs);
        while said.recv_blocking().is_ok() {}
    }

    #[test]
    fn lines_are_split_as_the_buffer_does() {
        assert_eq!(split("a\nb\r\nc\rd\u{2029}\n"), ["a", "b", "c", "d", "", ""]);
        assert_eq!(split(""), [""]);
    }
}

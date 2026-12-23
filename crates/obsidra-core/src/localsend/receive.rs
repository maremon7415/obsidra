//! Receiving: one offer at a time, and nothing is written before someone here said yes.

use crate::t;
use super::{API, Device, Event, Info, Shared, random, tidy, wire};
use crate::Cancel;
use crate::archive::{self, OnProgress, Progress, Scratch};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A list of that many files is no accident.
const MOST_FILES: usize = 20_000;
/// How long the sender may be silent between files.
const SILENCE: Duration = Duration::from_secs(30);
/// How long a device that got a no is not listened to.
const REST: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Slot {
    now: Option<Arc<Session>>,
    refused: Option<(IpAddr, Instant)>,
}

#[derive(Deserialize)]
struct Request {
    info: Info,
    files: BTreeMap<String, Wanted>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wanted {
    file_name: String,
    size: u64,
    sha256: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting,
    Coming,
    Here,
    Lost,
}

struct Item {
    name: PathBuf,
    size: u64,
    sha256: Option<String>,
    token: String,
    state: State,
}

struct Inner {
    files: HashMap<String, Item>,
    /// Made when the offer is accepted, and gone with everything in it when the session ends.
    scratch: Option<Scratch>,
    done: u64,
    current: String,
    heard: Instant,
    over: bool,
}

struct Session {
    id: String,
    from: IpAddr,
    total: u64,
    inner: Mutex<Inner>,
    /// Set when either side has had enough.
    cancel: Cancel,
}

/// Someone wants to send files here. Dropping it says no.
pub struct Offer {
    pub from: String,
    pub address: IpAddr,
    /// Name and size, made safe.
    pub files: Vec<(PathBuf, u64)>,
    into: PathBuf,
    session: Arc<Session>,
    answer: SyncSender<bool>,
}

#[derive(Debug)]
pub struct Received {
    /// The files and folders as they lie in the target now.
    pub items: Vec<PathBuf>,
    pub files: usize,
    pub expected: usize,
}

impl Offer {
    pub fn total(&self) -> u64 {
        self.session.total
    }

    /// Whether the sender gave up waiting.
    pub fn withdrawn(&self) -> bool {
        self.session.cancel.is_cancelled()
    }

    /// Says yes and waits until everything is here or the sender is gone. What arrived whole is kept either way,
    /// unless this side cancelled.
    pub fn accept(self, cancel: &Cancel, tell: OnProgress) -> Result<Received> {
        let session = &self.session;
        std::fs::create_dir_all(&self.into)?;
        let scratch = Scratch::new(&self.into)?;
        {
            let mut inner = session.inner.lock().unwrap();
            // The silence is counted from here, however long someone thought about it.
            (inner.scratch, inner.heard) = (Some(scratch), Instant::now());
        }
        if self.withdrawn() || self.answer.send(true).is_err() {
            bail!(t!("The sender gave up waiting."));
        }
        loop {
            if cancel.is_cancelled() {
                session.cancel.cancel();
                session.inner.lock().unwrap().over = true;
                bail!(t!("Cancelled"));
            }
            let inner = session.inner.lock().unwrap();
            let progress = Progress { done: inner.done.min(session.total), total: session.total, name: inner.current.clone() };
            if inner.over {
                break;
            }
            drop(inner);
            tell(progress);
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut inner = session.inner.lock().unwrap();
        let expected = inner.files.len();
        let files = inner.files.values().filter(|f| f.state == State::Here).count();
        let scratch = inner.scratch.take().context(t!("The files are gone"))?;
        // Half a file is worth nothing.
        for lost in inner.files.values().filter(|f| f.state == State::Coming || f.state == State::Lost) {
            let _ = std::fs::remove_file(scratch.0.join(&lost.name));
        }
        drop(inner);
        let mut items = vec![];
        if files > 0 {
            for entry in std::fs::read_dir(&scratch.0)? {
                let entry = entry?;
                items.push(archive::place(&entry.path(), &self.into, &entry.file_name())?);
            }
        }
        items.sort();
        Ok(Received { items, files, expected })
    }
}

/// A name from outside made into a path that stays inside, whatever it says.
pub(crate) fn safe(name: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in name.split(['/', '\\']).take(64) {
        let part: String = part.chars().map(|c| if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '_' } else { c }).collect();
        let part = part.trim();
        if part.is_empty() || part == "." || part == ".." {
            continue;
        }
        // Bytes count, and an ending is worth keeping.
        let mut part = part.to_owned();
        if part.len() > 200 {
            let ending = Path::new(&part).extension().and_then(OsStr::to_str).filter(|e| e.len() < 20).map(|e| format!(".{e}")).unwrap_or_default();
            part.truncate(part.floor_char_boundary(200 - ending.len()));
            part.push_str(&ending);
        }
        // A hidden file in Downloads would never be found.
        if out.as_os_str().is_empty() && part.starts_with('.') {
            part.replace_range(..1, "_");
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() { t!("File").into() } else { out }
}

/// Makes the names in one offer differ from each other, so that no file takes the place of another.
fn apart(names: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut taken = std::collections::HashSet::new();
    let mut folders: std::collections::HashSet<PathBuf> = names.iter().flat_map(|n| n.ancestors().skip(1)).map(Path::to_path_buf).collect();
    folders.remove(Path::new(""));
    names
        .into_iter()
        .map(|name| {
            let mut free = name.clone();
            let mut n = 2;
            while folders.contains(&free) || !taken.insert(free.clone()) {
                let ending = name.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
                free = name.with_file_name(format!("{} ({n}){ending}", name.file_stem().unwrap_or_default().to_string_lossy()));
                n += 1;
            }
            free
        })
        .collect()
}

fn query<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|p| p.split_once('=').filter(|(k, _)| *k == key)).map(|(_, v)| v)
}

/// Answers one request.
pub fn serve(shared: &Arc<Shared>, tcp: TcpStream, from: IpAddr) -> Result<()> {
    let mut stream = wire::accept(&shared.tls, tcp, &Cancel::default())?;
    let head = wire::read_head(&mut stream)?;
    let mut words = head.first.split(' ');
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    let route = path.split('?').next().unwrap_or_default().strip_prefix(API).unwrap_or_default();
    if head.expects {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let (status, body) = match (method, route) {
        ("GET", "/info") => (200, serde_json::to_vec(&shared.me.info(None))?),
        ("POST", "/register") => {
            let body = wire::Body::new(&mut stream, &head).whole(16 << 10)?;
            if let Some(device) = serde_json::from_slice::<Info>(&body).ok().and_then(|i| Device::new(&i, from))
                && device.fingerprint != shared.me.identity.fingerprint
            {
                (shared.tell)(Event::Found(device));
            }
            (200, serde_json::to_vec(&shared.me.info(None))?)
        }
        ("POST", "/prepare-upload") => prepare(shared, &mut stream, &head, from)?,
        ("POST", "/upload") => (upload(shared, &mut stream, &head, path, from), vec![]),
        ("POST", "/cancel") => {
            let slot = shared.session.lock().unwrap();
            // While we still think about it, the sender has no number to give.
            let ours = slot.now.as_ref().filter(|s| s.from == from && query(path, "sessionId").is_none_or(|id| id == s.id));
            if let Some(session) = ours {
                session.cancel.cancel();
                session.inner.lock().unwrap().over = true;
            }
            (200, vec![])
        }
        _ => (404, vec![]),
    };
    Ok(wire::reply(&mut stream, status, &body)?)
}

fn prepare(shared: &Arc<Shared>, stream: &mut wire::Server, head: &wire::Head, from: IpAddr) -> Result<(u16, Vec<u8>)> {
    if !shared.receiving.load(Relaxed) {
        return Ok((403, vec![]));
    }
    let body = wire::Body::new(stream, head).whole(16 << 20)?;
    let Ok(Request { info, files }) = serde_json::from_slice(&body) else { return Ok((400, vec![])) };
    if files.is_empty() || files.len() > MOST_FILES {
        return Ok((400, vec![]));
    }
    let Some(total) = files.values().try_fold(0u64, |sum, f| sum.checked_add(f.size)) else { return Ok((400, vec![])) };
    let names = apart(files.values().map(|f| safe(&f.file_name)).collect());
    let listed = names.iter().cloned().zip(files.values().map(|f| f.size)).collect();
    let mut items = HashMap::new();
    for ((id, file), name) in files.into_iter().zip(names) {
        let sha256 = file.sha256.filter(|s| s.len() == 64);
        items.insert(id, Item { name, size: file.size, sha256, token: random()?, state: State::Waiting });
    }
    let tokens: HashMap<String, String> = items.iter().map(|(id, f)| (id.clone(), f.token.clone())).collect();
    let inner = Inner { files: items, scratch: None, done: 0, current: String::new(), heard: Instant::now(), over: false };
    let session = Arc::new(Session { id: random()?, from, total, inner: Mutex::new(inner), cancel: Cancel::default() });
    {
        let mut slot = shared.session.lock().unwrap();
        if slot.refused.is_some_and(|(who, when)| who == from && when.elapsed() < REST) {
            return Ok((429, vec![]));
        }
        if slot.now.is_some() {
            return Ok((409, vec![]));
        }
        slot.now = Some(session.clone());
    }
    let (answer, answered) = sync_channel(1);
    let name = Some(tidy(&info.alias)).filter(|n| !n.is_empty()).unwrap_or_else(|| from.to_string());
    (shared.tell)(Event::Offered(Offer { from: name, address: from, files: listed, into: shared.into.clone(), session: session.clone(), answer }));
    if wait(shared, stream, &session, &answered) {
        session.inner.lock().unwrap().heard = Instant::now();
        let reply = serde_json::json!({ "sessionId": session.id, "files": tokens });
        return Ok((200, serde_json::to_vec(&reply)?));
    }
    let gone = session.cancel.is_cancelled();
    session.cancel.cancel();
    session.inner.lock().unwrap().over = true;
    let mut slot = shared.session.lock().unwrap();
    slot.now = None;
    if !gone {
        slot.refused = Some((from, Instant::now()));
    }
    Ok((403, vec![]))
}

/// Until there is an answer, or the sender hangs up.
fn wait(shared: &Shared, stream: &wire::Server, session: &Session, answered: &Receiver<bool>) -> bool {
    loop {
        match answered.recv_timeout(Duration::from_millis(300)) {
            Ok(yes) => return yes,
            Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // The request is complete, so whatever comes now can only be a goodbye.
        let quiet = matches!(stream.sock.tcp.peek(&mut [0]), Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
        if !quiet || shared.stop.load(Relaxed) {
            session.cancel.cancel();
        }
        if session.cancel.is_cancelled() {
            return false;
        }
    }
}

fn upload(shared: &Arc<Shared>, stream: &mut wire::Server, head: &wire::Head, path: &str, from: IpAddr) -> u16 {
    let (Some(session), Some(id), Some(token)) = (query(path, "sessionId"), query(path, "fileId"), query(path, "token")) else { return 400 };
    let Some(now) = shared.session.lock().unwrap().now.clone().filter(|s| s.id == session && s.from == from) else { return 403 };
    let id = unescaped(id);
    let (name, target, size, sha256) = {
        let mut inner = now.inner.lock().unwrap();
        let Some(dir) = inner.scratch.as_ref().map(|s| s.0.clone()).filter(|_| !inner.over) else { return 403 };
        let Some(item) = inner.files.get_mut(&id).filter(|i| i.token == token) else { return 403 };
        if item.state != State::Waiting {
            return 409;
        }
        item.state = State::Coming;
        let out = (item.name.clone(), dir.join(&item.name), item.size, item.sha256.clone());
        inner.current = item_name(&out.0);
        inner.heard = Instant::now();
        out
    };
    let status = match store(&now, wire::Body::new(stream, head), &target, size, sha256.as_deref()) {
        Ok(true) => 200,
        Ok(false) => 422,
        Err(_) => 500,
    };
    let mut inner = now.inner.lock().unwrap();
    if status != 200 {
        let _ = std::fs::remove_file(&target);
    }
    if let Some(item) = inner.files.get_mut(&id) {
        item.state = if status == 200 { State::Here } else { State::Lost };
    }
    inner.current = item_name(&name);
    inner.heard = Instant::now();
    if inner.files.values().all(|f| matches!(f.state, State::Here | State::Lost)) {
        inner.over = true;
        drop(inner);
        shared.session.lock().unwrap().now = None;
    }
    status
}

fn item_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Writes one file, which has to be exactly as long as it was said to be. False when its checksum is wrong.
fn store(session: &Session, mut body: impl Read, target: &Path, size: u64, sha256: Option<&str>) -> Result<bool> {
    std::fs::create_dir_all(target.parent().context(t!("No folder"))?)?;
    // Never follows or replaces anything: the folder is ours, and so is every name in it.
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(target)?;
    let (mut got, mut buf, mut sum) = (0u64, vec![0; 256 << 10], Sha256::new());
    loop {
        if session.cancel.is_cancelled() {
            bail!(t!("Cancelled"));
        }
        let n = body.read(&mut buf)?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > size {
            bail!(t!("The file is longer than it was said to be"));
        }
        out.write_all(&buf[..n])?;
        if sha256.is_some() {
            sum.update(&buf[..n]);
        }
        let mut inner = session.inner.lock().unwrap();
        inner.done += n as u64;
        inner.heard = Instant::now();
    }
    if got != size {
        bail!(t!("The file is shorter than it was said to be"));
    }
    let hex: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(sha256.is_none_or(|s| s.eq_ignore_ascii_case(&hex)))
}

fn unescaped(text: &str) -> String {
    let mut out = vec![];
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        let hex = |b: Option<u8>| b.and_then(|b| (b as char).to_digit(16));
        out.push(if b == b'%' && let (Some(a), Some(c)) = (hex(bytes.next()), hex(bytes.next())) { (a * 16 + c) as u8 } else { b });
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Ends a session whose sender went silent, or that was cancelled on either side.
pub fn expire(shared: &Shared) {
    let mut slot = shared.session.lock().unwrap();
    let Some(session) = slot.now.clone() else { return };
    let mut inner = session.inner.lock().unwrap();
    // Without a scratch folder it is still a question.
    if inner.scratch.is_some() && inner.heard.elapsed() > SILENCE {
        session.cancel.cancel();
        inner.over = true;
    }
    if inner.over {
        slot.now = None;
    }
}

pub fn close(shared: &Shared) {
    if let Some(session) = shared.session.lock().unwrap().now.take() {
        session.cancel.cancel();
        session.inner.lock().unwrap().over = true;
    }
}

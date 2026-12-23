//! Files for anyone nearby, on a small web page that needs no app on the other side.
//!
//! It listens only while a `Share` exists, answers only addresses of local networks, and only those who know the long
//! random part of the link. It reads what was picked and nothing else (`tree`), never runs anything, and takes files
//! only into one folder, after a yes for each offer. The connection is not encrypted: browsers would warn about a
//! certificate that nobody vouches for, and people would learn to click such warnings away.

mod tree;

use crate::{lang, mark, t, tn};
use crate::localsend::{own_addresses, random, safe, wire};
use crate::{Cancel, archive, format};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tree::{Tree, escaped, names};
use wire::{Body, Head, Patient};

/// Always the same when it is free, so that it can be allowed in a firewall.
pub const PORT: u16 = 8490;
const MOST_CONNECTIONS: usize = 96;
/// A browser opens six at a time for each page, and a finished one counts until the other side has closed it too.
const MOST_EACH: usize = 32;
const MOST_ROWS: usize = 5000;
const MOST_OFFERED: usize = 500;
/// How long someone may think about an offer.
const THINK: Duration = Duration::from_secs(120);

type Thumb = Box<dyn Fn(&Path) -> Option<Vec<u8>> + Send + Sync>;

pub struct Options {
    /// The one address to use; None for the network this computer is in.
    pub at: Option<Ipv4Addr>,
    /// Others may offer files, which go here.
    pub into: Option<PathBuf>,
    /// PNG of a small picture of a file.
    pub thumb: Thumb,
}

/// Someone who has the page open, or did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    /// "iPhone", from what the browser says.
    pub device: String,
    pub address: IpAddr,
    /// What is or was sent last, if anything.
    pub file: Option<String>,
    pub sent: u64,
    /// None when it is not known before, as for a zip.
    pub total: Option<u64>,
    pub running: usize,
    /// It comes from there to here.
    pub incoming: bool,
}

/// Files that someone would like to put here. Dropping it says no.
pub struct Offer {
    pub device: String,
    pub address: IpAddr,
    pub files: Vec<(String, u64)>,
    answer: SyncSender<bool>,
}

impl Offer {
    pub fn accept(self) {
        _ = self.answer.send(true);
    }
}

pub enum Event {
    /// `Share::visits` has news.
    Moved,
    Offered(Offer),
    /// This was put into the folder.
    Arrived(PathBuf),
}

struct Ticket {
    id: String,
    from: IpAddr,
    /// Taken out as they come in.
    files: Vec<Option<(String, u64)>>,
    into: PathBuf,
}

struct Shared {
    tree: Tree,
    token: String,
    thumb: Thumb,
    into: Mutex<Option<PathBuf>>,
    stop: Cancel,
    peers: Mutex<BTreeMap<IpAddr, usize>>,
    visits: Mutex<BTreeMap<IpAddr, Visit>>,
    tickets: Mutex<Vec<Ticket>>,
    asking: Mutex<Vec<IpAddr>>,
    told: AtomicU64,
    start: Instant,
    tell: Box<dyn Fn(Event) + Send + Sync>,
}

pub struct Share {
    shared: Arc<Shared>,
    link: String,
    port: u16,
}

impl Drop for Share {
    fn drop(&mut self) {
        self.shared.stop.cancel();
    }
}

/// The address others in the same network reach this computer at. Nothing is sent to find out.
fn own_address() -> Option<Ipv4Addr> {
    let route = || {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        // An address for examples that belongs to nobody: only the way there is looked up.
        socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
        match socket.local_addr().ok()?.ip() {
            IpAddr::V4(ip) if is_near(ip.into()) && !ip.is_loopback() => Some(ip),
            _ => None,
        }
    };
    route().or_else(|| own_addresses().into_iter().find(|ip| is_near((*ip).into())))
}

/// Home and office networks, not the internet.
fn is_near(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64),
        IpAddr::V6(ip) => ip.to_ipv4_mapped().is_some_and(|ip| is_near(ip.into())),
    }
}

impl Share {
    pub fn start(files: &[PathBuf], how: Options, tell: impl Fn(Event) + Send + Sync + 'static) -> Result<Self> {
        let tree = Tree::new(files);
        if tree.is_empty() {
            bail!(t!("There is nothing here that can be shared."));
        }
        let at = how.at.or_else(own_address).context(t!("This computer is in no network now, so nobody could open the link."))?;
        let server = TcpListener::bind((at, if at.is_loopback() { 0 } else { PORT })).or_else(|_| TcpListener::bind((at, 0))).context(t!("The network can't be used"))?;
        server.set_nonblocking(true)?;
        let port = server.local_addr()?.port();
        let token = random()?;
        let link = format!("http://{at}:{port}/{token}/");
        let shared = Arc::new(Shared {
            tree,
            token,
            thumb: how.thumb,
            into: Mutex::new(how.into),
            stop: Cancel::default(),
            peers: Mutex::default(),
            visits: Mutex::default(),
            tickets: Mutex::default(),
            asking: Mutex::default(),
            told: AtomicU64::new(0),
            start: Instant::now(),
            tell: Box::new(tell),
        });
        let own = shared.clone();
        std::thread::Builder::new().name("share".into()).spawn(move || own.listen(&server))?;
        Ok(Share { shared, link, port })
    }

    pub fn link(&self) -> &str {
        &self.link
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Where others may put files, or None when they may not.
    pub fn set_into(&self, into: Option<PathBuf>) {
        *lock(&self.shared.into) = into;
    }

    pub fn visits(&self) -> Vec<Visit> {
        lock(&self.shared.visits).values().cloned().collect()
    }
}

/// A thread that panicked leaves nothing half done in these.
fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counts a connection for as long as it lives.
struct Busy(Arc<Shared>, IpAddr);

impl Drop for Busy {
    fn drop(&mut self) {
        let mut peers = lock(&self.0.peers);
        if let Some(n) = peers.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                peers.remove(&self.1);
            }
        }
    }
}

type Stream = BufReader<Patient>;

/// Ends a slow request, however steadily it drips.
struct Until<'a>(&'a mut Stream, Instant);

impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() > self.1 { Err(io::ErrorKind::TimedOut.into()) } else { self.0.read(buf) }
    }
}

impl Shared {
    fn listen(self: Arc<Self>, server: &TcpListener) {
        while !self.stop.is_cancelled() {
            let Ok((tcp, from)) = server.accept() else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let from = from.ip();
            let free = {
                let mut peers = lock(&self.peers);
                let (all, own) = (peers.values().sum::<usize>(), peers.get(&from).copied().unwrap_or(0));
                let free = is_near(from) && all < MOST_CONNECTIONS && own < MOST_EACH;
                if free {
                    peers.insert(from, own + 1);
                }
                free
            };
            if !free {
                continue;
            }
            let busy = Busy(self.clone(), from);
            // A thread that can't start drops the connection, which is an answer too.
            _ = std::thread::Builder::new().name("share-visit".into()).spawn(move || _ = busy.0.clone().serve(tcp, from));
        }
    }

    fn serve(self: Arc<Self>, tcp: TcpStream, from: IpAddr) -> Result<()> {
        let patient = Patient::new(tcp, &self.stop)?;
        patient.wait_for(Duration::from_secs(10));
        let mut stream = BufReader::new(patient);
        let head = wire::read_head(&mut Until(&mut stream, Instant::now() + Duration::from_secs(15)))?;
        stream.get_ref().wait_for(Duration::from_secs(40));
        let mut words = head.first.split(' ');
        let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let Some(rest) = path.strip_prefix('/').and_then(|p| self.knows(p)) else { return plain(&mut stream, 404, t!("There is nothing here.")) };
        let device = device(&head.agent);
        match (method, rest.split_once('/').unwrap_or((rest, ""))) {
            ("GET" | "HEAD", (what @ ("" | "f" | "d" | "t" | "z"), place)) => self.give(&mut stream, &head, method == "HEAD", what, place, from, &device),
            ("POST", ("ask", _)) => self.asked(&mut stream, &head, from, &device),
            ("POST", ("put", place)) => self.put(&mut stream, &head, place, from, &device),
            ("GET" | "HEAD" | "POST", _) => plain(&mut stream, 404, t!("There is nothing here.")),
            _ => plain(&mut stream, 405, t!("This is only for looking and downloading.")),
        }
    }

    /// The part after the secret one. Takes as long for a wrong guess as for a near one.
    fn knows<'a>(&self, path: &'a str) -> Option<&'a str> {
        let (said, rest) = path.split_once('/')?;
        let same = said.len() == self.token.len() && said.bytes().zip(self.token.bytes()).fold(0, |all, (a, b)| all | (a ^ b)) == 0;
        same.then_some(rest)
    }

    #[allow(clippy::too_many_arguments)]
    fn give(&self, to: &mut Stream, head: &Head, only_head: bool, what: &str, place: &str, from: IpAddr, device: &str) -> Result<()> {
        let nothing = t!("This file is not here any more.");
        let Some(mut below) = names(place) else { return plain(to, 404, nothing) };
        if below.is_empty() {
            return match (what, self.tree.only_folder()) {
                ("z", _) => self.zip(to, None, &[], only_head, from, device),
                ("", Some(_)) => self.folder(to, 0, &[], only_head, from, device),
                ("", None) => self.page(to, t!("Shared files"), None, "z", self.tree.roots().into_iter().enumerate().map(|(i, item)| (i.to_string(), item)).collect(), only_head, from, device),
                _ => plain(to, 404, nothing),
            };
        }
        let Some(root) = below.remove(0).to_str().and_then(|r| r.parse::<usize>().ok()) else { return plain(to, 404, nothing) };
        if what == "z" {
            return self.zip(to, Some(root), &below, only_head, from, device);
        }
        let Ok((file, about, path)) = self.tree.open(root, &below) else { return plain(to, 404, nothing) };
        if about.is_dir() {
            return if what == "f" { self.folder(to, root, &below, only_head, from, device) } else { plain(to, 404, nothing) };
        }
        if what == "t" {
            // The mark of the file shows through an empty one; a missing one would draw a broken picture.
            let (kind, png) = (self.thumb)(&path).map_or(("image/svg+xml", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec()), |png| ("image/png", png));
            head_of(to, 200, kind, &[("Content-Length", &png.len().to_string()), ("Cache-Control", "private, max-age=600")])?;
            return finish(to, if only_head { &[] } else { &png });
        }
        let name = below.last().map(OsString::as_os_str).or(self.tree.name(root)).unwrap_or_default();
        self.file(to, head, only_head, what == "d", name, file, &about, from, device)
    }

    #[allow(clippy::too_many_arguments)]
    fn file(&self, to: &mut Stream, head: &Head, only_head: bool, save: bool, name: &OsStr, mut file: File, about: &Metadata, from: IpAddr, device: &str) -> Result<()> {
        let size = about.len();
        let range = match part(&head.range, size) {
            Ok(range) => range,
            Err(()) => {
                head_of(to, 416, "text/plain", &[("Content-Range", &format!("bytes */{size}")), ("Content-Length", "0")])?;
                return finish(to, &[]);
            }
        };
        let (start, end) = range.unwrap_or((0, size));
        // Only what a browser shows without running anything.
        let shown = shown_as(name).filter(|_| !save);
        let kind = shown.unwrap_or("application/octet-stream");
        let saved = format!("{}; filename*=UTF-8''{}", if shown.is_some() { "inline" } else { "attachment" }, escaped(name));
        let (length, within) = ((end - start).to_string(), format!("bytes {start}-{}/{size}", end.saturating_sub(1)));
        let mut more = vec![("Content-Length", length.as_str()), ("Accept-Ranges", "bytes"), ("Content-Disposition", &saved)];
        if range.is_some() {
            more.push(("Content-Range", &within));
        }
        head_of(to, if range.is_some() { 206 } else { 200 }, kind, &more)?;
        if only_head {
            return finish(to, &[]);
        }
        file.seek(SeekFrom::Start(start))?;
        let visit = self.visit(from, device, &name.to_string_lossy(), Some(size), false);
        let mut out = Counted { to: to.get_mut(), visit: &visit };
        // A file that shrinks meanwhile ends early, and the browser sees that it is not whole.
        io::copy(&mut file.take(end - start), &mut BufWriter::with_capacity(256 << 10, &mut out))?;
        drop(visit);
        finish(to, &[])
    }

    fn folder(&self, to: &mut Stream, root: usize, below: &[OsString], only_head: bool, from: IpAddr, device: &str) -> Result<()> {
        let nothing = t!("This folder is not here any more.");
        let Ok((folder, ..)) = self.tree.open(root, below) else { return plain(to, 404, nothing) };
        let Ok(items) = Tree::list(&folder, MOST_ROWS) else { return plain(to, 404, nothing) };
        let at = std::iter::once(root.to_string()).chain(below.iter().map(|n| escaped(n))).collect::<Vec<_>>().join("/");
        let title = below.last().map(OsString::as_os_str).or(self.tree.name(root)).unwrap_or_default().to_string_lossy().into_owned();
        let up = match at.rsplit_once('/') {
            Some((up, _)) => Some(format!("f/{up}")),
            None => self.tree.only_folder().is_none().then(String::new),
        };
        let items = items.into_iter().map(|item| (format!("{at}/{}", escaped(&item.name)), item)).collect();
        self.page(to, &title, up, &format!("z/{at}"), items, only_head, from, device)
    }

    #[allow(clippy::too_many_arguments)]
    fn page(&self, to: &mut Stream, title: &str, up: Option<String>, zip: &str, items: Vec<(String, tree::Item)>, only_head: bool, from: IpAddr, device: &str) -> Result<()> {
        let base = format!("/{}/", self.token);
        let nonce = random()?;
        let (title, speaks) = (html(title), lang::html());
        let mut page = format!("<!doctype html><html{speaks}><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\"><meta name=\"robots\" content=\"noindex\"><title>{title}</title><style nonce=\"{nonce}\">{}</style><main><header>", include_str!("share/page.css"));
        if let Some(up) = up {
            page += &format!("<a class=\"back\" href=\"{base}{up}\" aria-label=\"{}\">{BACK}</a>", html(t!("Back")));
        }
        let files = items.iter().filter(|(_, i)| i.about.is_file());
        let bytes = files.clone().map(|(_, i)| i.about.len()).sum::<u64>();
        let count = tn!("{n} item", "{n} items", n = items.len());
        let about = if files.count() == 0 { count } else { format!("{count}, {}", format::size(bytes)) };
        page += &format!("<div><h1>{title}</h1><p>{about}</p></div>");
        if items.is_empty() {
            page += &format!("</header><ul><li class=\"empty\">{}</li></ul>", html(t!("This folder is empty.")));
        } else {
            page += &format!("<a class=\"all\" href=\"{base}{zip}\" download>{}</a></header><ul>", html(t!("Download all")));
            for (at, item) in &items {
                let (name, folder) = (item.name.to_string_lossy(), item.about.is_dir());
                let picture = if !folder && has_picture(&item.name) { format!("<img src=\"{base}t/{at}\" loading=\"lazy\" alt=\"\">") } else { String::new() };
                let about = if folder { t!("Folder").into() } else { format::size(item.about.len()) };
                let (save, label) = if folder { ("z", t!("Download as a zip file")) } else { ("d", t!("Download")) };
                let label = html(label);
                page += &format!("<li><a href=\"{base}f/{at}\"><span class=\"pic\">{}{picture}</span><span><span class=\"name\">{}</span><span class=\"about\">{}</span></span></a><a class=\"save\" href=\"{base}{save}/{at}\" download aria-label=\"{label}\" title=\"{label}\">{SAVE}</a></li>", if folder { FOLDER } else { FILE }, html(&name), html(&about));
            }
            page += "</ul>";
            if items.len() == MOST_ROWS {
                page += &format!("<p>{}</p>", html(&t!("Only the first {count} are listed. The zip file has them all.", count = lang::number(MOST_ROWS as u64))));
            }
        }
        if lock(&self.into).is_some() {
            page += &format!("<section class=\"give\"><h2>{}</h2><p id=\"say\" role=\"status\">{}</p><progress id=\"bar\" value=\"0\" hidden></progress><input id=\"pick\" type=\"file\" multiple hidden><button id=\"go\">{}</button></section><script nonce=\"{nonce}\">const up=\"{base}\",words={};{}</script>", html(t!("Send files to this computer")), html(t!("Its owner is asked first.")), html(t!("Choose files")), words(), include_str!("share/page.js"));
        }
        page += &format!("<footer>{}</footer></main></html>", html(t!("Shared with Obsidra")));
        let policy = format!("default-src 'none'; img-src 'self'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'");
        head_of(to, 200, "text/html; charset=utf-8", &[("Content-Length", &page.len().to_string()), ("Cache-Control", "no-store"), ("Content-Security-Policy", &policy)])?;
        lock(&self.visits).entry(from).or_insert_with(|| Visit { device: device.into(), address: from, file: None, sent: 0, total: None, running: 0, incoming: false });
        (self.tell)(Event::Moved);
        finish(to, if only_head { b"" } else { page.as_bytes() })
    }

    /// Written while it is read, so that nothing has to be put on the disk first.
    fn zip(&self, to: &mut Stream, root: Option<usize>, below: &[OsString], only_head: bool, from: IpAddr, device: &str) -> Result<()> {
        let mut todo: Vec<(usize, Vec<OsString>, PathBuf)> = vec![];
        let title = match root {
            Some(root) => {
                let Ok((_, about, _)) = self.tree.open(root, below) else { return plain(to, 404, t!("This folder is not here any more.")) };
                let name = below.last().map(OsString::as_os_str).or(self.tree.name(root)).unwrap_or_default().to_owned();
                todo.push((root, below.to_vec(), if about.is_dir() { PathBuf::new() } else { name.clone().into() }));
                name
            }
            None => match self.tree.only_folder() {
                Some(name) => {
                    todo.push((0, vec![], PathBuf::new()));
                    name.to_owned()
                }
                None => {
                    todo.extend((0..).map_while(|i| Some((i, vec![], self.tree.name(i)?.into()))));
                    t!("Shared files").into()
                }
            },
        };
        let title = format!("{}.zip", title.to_string_lossy());
        head_of(to, 200, "application/zip", &[("Content-Disposition", &format!("attachment; filename*=UTF-8''{}", escaped(OsStr::new(&title)))), ("Transfer-Encoding", "chunked")])?;
        if only_head {
            return finish(to, &[]);
        }
        let visit = self.visit(from, device, &title, None, false);
        let out = Counted { to: Chunks(to.get_mut()), visit: &visit };
        let mut zip = zip::ZipWriter::new_stream(BufWriter::with_capacity(128 << 10, out));
        // Two that were picked in different folders may have the same name.
        let mut taken = std::collections::HashSet::new();
        // Packed a little: some phones can't open files in a zip that are stored without a length in front of them.
        let plain = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
        while let Some((root, below, path)) = todo.pop() {
            // What went away or can't be read is left out.
            let Ok((mut file, about, _)) = self.tree.open(root, &below) else { continue };
            let how = plain.last_modified_time(archive::dos_time(about.mtime())).unix_permissions(about.mode() & 0o755).large_file(about.len() >= 4 << 30);
            if about.is_dir() {
                if !path.as_os_str().is_empty() {
                    zip.add_directory(free(&path, &mut taken) + "/", how)?;
                }
                if below.len() < 128 {
                    let inside = Tree::list(&file, usize::MAX).unwrap_or_default().into_iter().rev();
                    todo.extend(inside.map(|item| (root, below.iter().cloned().chain([item.name.clone()]).collect(), path.join(&item.name))));
                }
            } else {
                zip.start_file(free(&path, &mut taken), how)?;
                // Growing over the limit of a small entry would spoil the whole file.
                io::copy(&mut (&mut file).take(about.len()), &mut zip)?;
            }
        }
        let mut out = zip.finish()?.into_inner();
        out.flush()?;
        let Ok(out) = out.into_inner() else { bail!(t!("The connection was lost")) };
        out.to.0.write_all(b"0\r\n\r\n")?;
        drop(visit);
        finish(to, &[])
    }

    fn visit<'a>(&'a self, from: IpAddr, device: &str, file: &str, total: Option<u64>, incoming: bool) -> Running<'a> {
        let mut visits = lock(&self.visits);
        let visit = visits.entry(from).or_insert_with(|| Visit { device: device.into(), address: from, file: None, sent: 0, total: None, running: 0, incoming });
        // A player asks for one film in many parts.
        if visit.file.as_deref() != Some(file) || visit.running == 0 {
            (visit.file, visit.sent, visit.total, visit.incoming) = (Some(file.into()), 0, total, incoming);
        }
        visit.running += 1;
        drop(visits);
        (self.tell)(Event::Moved);
        Running { shared: self, from }
    }

    fn asked(&self, to: &mut Stream, head: &Head, from: IpAddr, device: &str) -> Result<()> {
        #[derive(serde::Deserialize)]
        struct One {
            name: String,
            size: u64,
        }
        let Some(into) = lock(&self.into).clone() else { return refuse(to, 403) };
        let Ok(files) = Body::new(to, head).whole(256 << 10).and_then(|b| Ok(serde_json::from_slice::<Vec<One>>(&b)?)) else { return refuse(to, 400) };
        if files.is_empty() || files.len() > MOST_OFFERED {
            return refuse(to, 400);
        }
        let files: Vec<(String, u64)> = files.into_iter().map(|f| (tidy(&f.name), f.size)).collect();
        // One question at a time from each, and few in all.
        {
            let mut asking = lock(&self.asking);
            if asking.contains(&from) || asking.len() >= 3 {
                return refuse(to, 429);
            }
            asking.push(from);
        }
        let (answer, answered) = mpsc::sync_channel(1);
        (self.tell)(Event::Offered(Offer { device: device.into(), address: from, files: files.clone(), answer }));
        let end = Instant::now() + THINK;
        let yes = loop {
            match answered.recv_timeout(Duration::from_millis(200)) {
                Ok(yes) => break yes,
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < end && !self.stop.is_cancelled() => {}
                Err(_) => break false,
            }
        };
        lock(&self.asking).retain(|a| *a != from);
        if !yes {
            return refuse(to, 403);
        }
        let id = random()?;
        let mut tickets = lock(&self.tickets);
        if tickets.len() >= 100 {
            tickets.remove(0);
        }
        tickets.push(Ticket { id: id.clone(), from, files: files.into_iter().map(Some).collect(), into });
        drop(tickets);
        plain(to, 200, &id)
    }

    /// One file of an offer that got a yes. Each can come once.
    fn put(&self, to: &mut Stream, head: &Head, place: &str, from: IpAddr, device: &str) -> Result<()> {
        let taken = place.split_once('/').and_then(|(id, n)| {
            let mut tickets = lock(&self.tickets);
            let ticket = tickets.iter_mut().find(|t| t.id == id && t.from == from)?;
            Some((ticket.files.get_mut(n.parse::<usize>().ok()?)?.take()?, ticket.into.clone()))
        });
        let Some(((name, size), into)) = taken else { return refuse(to, 403) };
        if head.chunked || head.length != Some(size) {
            return refuse(to, 400);
        }
        let visit = self.visit(from, device, &name, Some(size), true);
        let kept = keep(&mut Body::new(to, head), &into, &name, size, &visit);
        drop(visit);
        match kept {
            Ok(path) => {
                (self.tell)(Event::Arrived(path));
                plain(to, 200, "")
            }
            Err(_) => refuse(to, 500),
        }
    }
}

/// Written beside and put in place when it is whole. Never replaces anything.
fn keep(body: &mut impl Read, into: &Path, name: &str, size: u64, visit: &Running) -> Result<PathBuf> {
    let scratch = archive::Scratch::new(into)?;
    let part = scratch.0.join("part");
    let mut out = File::create_new(&part)?;
    let got = io::copy(body, &mut Counted { to: &mut out, visit })?;
    if got != size {
        bail!(t!("The file did not arrive whole"));
    }
    out.sync_all()?;
    archive::place(&part, into, OsStr::new(name))
}

/// Only the name, whatever else a browser sends along.
fn tidy(name: &str) -> String {
    let name = safe(name).file_name().unwrap_or_default().to_string_lossy().trim_start_matches('.').to_owned();
    if name.is_empty() { t!("File").into() } else { name }
}

fn free(path: &Path, taken: &mut std::collections::HashSet<String>) -> String {
    let name = path.to_string_lossy().into_owned();
    if taken.insert(name.clone()) {
        return name;
    }
    let (stem, ending) = (path.file_stem().unwrap_or_default().to_string_lossy(), path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default());
    (2..).map(|n| path.with_file_name(format!("{stem} ({n}){ending}")).to_string_lossy().into_owned()).find(|n| taken.insert(n.clone())).expect("some number is free")
}

/// One download, for as long as it runs.
struct Running<'a> {
    shared: &'a Shared,
    from: IpAddr,
}

impl Running<'_> {
    fn moved(&self, bytes: u64) {
        if let Some(visit) = lock(&self.shared.visits).get_mut(&self.from) {
            visit.sent += bytes;
        }
        // Four times a second is enough to watch.
        let now = self.shared.start.elapsed().as_millis() as u64;
        if now >= self.shared.told.load(Relaxed) + 250 {
            self.shared.told.store(now, Relaxed);
            (self.shared.tell)(Event::Moved);
        }
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Some(visit) = lock(&self.shared.visits).get_mut(&self.from) {
            visit.running -= 1;
        }
        (self.shared.tell)(Event::Moved);
    }
}

struct Counted<'a, W> {
    to: W,
    visit: &'a Running<'a>,
}

impl<W: Write> Write for Counted<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.to.write(buf)?;
        self.visit.moved(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

struct Chunks<'a>(&'a mut Patient);

impl Write for Chunks<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !buf.is_empty() {
            write!(self.0, "{:x}\r\n", buf.len())?;
            self.0.write_all(buf)?;
            self.0.write_all(b"\r\n")?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn head_of(to: &mut Stream, status: u16, kind: &str, more: &[(&str, &str)]) -> io::Result<()> {
    let text = match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    };
    let mut head = format!("HTTP/1.1 {status} {text}\r\nContent-Type: {kind}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Robots-Tag: noindex\r\nCross-Origin-Resource-Policy: same-origin\r\n");
    if !more.iter().any(|m| m.0 == "Content-Security-Policy") {
        head += "Content-Security-Policy: default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; sandbox\r\n";
    }
    for (name, value) in more {
        head += &format!("{name}: {value}\r\n");
    }
    to.get_mut().write_all((head + "\r\n").as_bytes())
}

/// The rest of the answer, and a polite end.
fn finish(to: &mut Stream, body: &[u8]) -> Result<()> {
    to.get_mut().write_all(body)?;
    let tcp = &to.get_ref().tcp;
    tcp.shutdown(Shutdown::Write)?;
    // Closing while the other side still sends would throw our answer away before it is read.
    let (start, mut rest) = (Instant::now(), [0; 16 << 10]);
    while start.elapsed() < Duration::from_secs(2) && matches!((&*tcp).read(&mut rest), Ok(n) if n > 0) {}
    Ok(())
}

fn plain(to: &mut Stream, status: u16, text: &str) -> Result<()> {
    head_of(to, status, "text/plain; charset=utf-8", &[("Content-Length", &text.len().to_string()), ("Cache-Control", "no-store")])?;
    finish(to, text.as_bytes())
}

fn refuse(to: &mut Stream, status: u16) -> Result<()> {
    plain(to, status, "")
}

/// "bytes=5-" and its kin as start and end. None for the whole file, also when it asks for several parts.
fn part(range: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((from, to)) = range.strip_prefix("bytes=").filter(|r| !r.contains(',')).and_then(|r| r.split_once('-')) else { return Ok(None) };
    let number = |t: &str| if t.bytes().all(|b| b.is_ascii_digit()) { t.parse::<u64>().ok() } else { None };
    let (start, end) = match (from.trim(), to.trim()) {
        ("", last) => (size.saturating_sub(number(last).ok_or(())?), size),
        (first, "") => (number(first).ok_or(())?, size),
        (first, last) => (number(first).ok_or(())?, number(last).ok_or(())?.saturating_add(1).min(size)),
    };
    if start < end { Ok(Some((start, end))) } else { Err(()) }
}

fn ending(name: &OsStr) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn shown_as(name: &OsStr) -> Option<&'static str> {
    Some(match ending(name).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "txt" | "md" | "log" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

fn has_picture(name: &OsStr) -> bool {
    shown_as(name).is_some_and(|k| k.starts_with("image/") || k.starts_with("video/")) || ["pdf", "svg", "tif", "tiff", "bmp", "mkv", "avi", "jxl", "cr2", "nef", "arw", "dng"].contains(&ending(name).as_str())
}

fn html(text: &str) -> String {
    text.chars().fold(String::with_capacity(text.len()), |mut out, c| {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            c => out.push(c),
        }
        out
    })
}

/// What the script of the page says, as an object for it.
fn words() -> String {
    let all = serde_json::json!({
        "waiting": t!("Waiting for a yes on the computer…"),
        "no": t!("The computer said no."),
        "refused": t!("The files could not be offered."),
        "sending": t!("Sending {name}"),
        "partly": t!("Not everything arrived. Try again."),
        "lost": t!("The connection was lost. Try again."),
        "sent": t!("Sent."),
        "all": t!("All files are sent."),
        "gone": t!("The computer can't be reached any more."),
    });
    // Nothing in it may end the script.
    all.to_string().replace('<', "\\u003c")
}

/// In our words, never in those of the browser.
fn device(agent: &str) -> String {
    let known = [("iPhone", "iPhone"), ("iPad", "iPad"), ("Android", mark!("Android device")), ("CrOS", "Chromebook"), ("Windows", mark!("Windows computer")), ("Macintosh", "Mac"), ("Linux", mark!("Linux computer"))];
    known.iter().find(|(mark, _)| agent.contains(mark)).map_or(mark!("Device"), |(_, name)| name).into()
}

const BACK: &str = "<svg width=\"20\" height=\"20\" viewBox=\"0 0 16 16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\"><path d=\"M10.5 2.5 5 8l5.5 5.5\"/></svg>";
const SAVE: &str = "<svg width=\"20\" height=\"20\" viewBox=\"0 0 16 16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.4\"><path d=\"M8 1.5v9M4 6.5l4 4 4-4M2.5 13.5h11\"/></svg>";
const FOLDER: &str = "<svg width=\"30\" height=\"30\" viewBox=\"0 0 16 16\"><path fill=\"currentColor\" opacity=\".35\" d=\"M1 3h5.2l1.5 2H15v7l-2 2H1z\"/><path fill=\"currentColor\" d=\"M1 6h14v6l-2 2H1z\"/></svg>";
const FILE: &str = "<svg width=\"28\" height=\"28\" viewBox=\"0 0 16 16\"><path fill=\"currentColor\" opacity=\".25\" d=\"M3 1h7l3 3v11H3z\"/><path fill=\"currentColor\" d=\"M10 1v3h3zM5 7h6v1.2H5zM5 9.6h6v1.2H5z\"/></svg>";

#[cfg(test)]
mod tests;

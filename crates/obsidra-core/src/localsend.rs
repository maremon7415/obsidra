//! LocalSend, protocol version 2: files between devices on the same network, without a server.
//! Encrypted only, and with plain threads: there is never more than a handful of connections.

mod receive;
pub(crate) use receive::safe;
mod send;
pub(crate) mod wire;

use crate::t;
pub use receive::{Offer, Received};
pub use send::{Refusal, files_in, send};

use anyhow::{Context, Result, bail};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
const PORT: u16 = 53317;
const API: &str = "/api/localsend/v2";
/// More at once than any honest device opens.
const MOST_CONNECTIONS: usize = 32;

/// The certificate other devices know this one by.
#[derive(Debug)]
pub struct Identity {
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
    pub fingerprint: String,
}

fn fingerprint(cert: &[u8]) -> String {
    Sha256::digest(cert).iter().map(|b| format!("{b:02X}")).collect()
}

impl Identity {
    /// The saved one, or a new one that is saved for next time. Only its owner can read the file.
    pub fn load(file: &Path) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let of = |(cert, key): (Vec<u8>, Vec<u8>)| Identity { fingerprint: fingerprint(&cert), cert: cert.into(), key: key.into() };
        if let Some(saved) = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).map(of)
            && saved.server().is_ok()
        {
            return Ok(saved);
        }
        let key = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.distinguished_name.push(rcgen::DnType::CommonName, "LocalSend User");
        let pair = (params.self_signed(&key)?.der().to_vec(), key.serialize_der());
        let dir = file.parent().context(t!("The identity needs a folder"))?;
        std::fs::create_dir_all(dir)?;
        let part = dir.join(format!(".identity.{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&part);
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
        out.write_all(&serde_json::to_vec(&pair)?)?;
        std::fs::rename(part, file)?;
        Ok(of(pair))
    }
}

/// Where to meet other devices.
#[derive(Clone, Copy, Debug)]
pub struct Net {
    /// The one address to use, or 0.0.0.0 for every network the computer is in.
    pub at: Ipv4Addr,
    /// Where announcements go.
    pub meet: u16,
}

impl Default for Net {
    fn default() -> Self {
        Net { at: Ipv4Addr::UNSPECIFIED, meet: PORT }
    }
}

impl Net {
    /// `OBSIDRA_LOCALSEND=127.0.0.1:PORT` keeps a test off the real network.
    pub fn from_env() -> Self {
        let set = std::env::var("OBSIDRA_LOCALSEND").ok().and_then(|v| v.parse::<SocketAddrV4>().ok());
        set.map_or_else(Net::default, |a| Net { at: *a.ip(), meet: a.port() })
    }

    /// The addresses announcements leave from.
    fn from(&self) -> Vec<Ipv4Addr> {
        if self.at.is_unspecified() { own_addresses() } else { vec![self.at] }
    }
}

/// What devices tell about themselves.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Info {
    alias: String,
    version: String,
    device_model: Option<String>,
    device_type: Option<String>,
    fingerprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protocol: Option<String>,
    download: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    announce: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub model: String,
    /// "mobile", "desktop", "web", "headless", "server" or anything else.
    pub kind: String,
    pub fingerprint: String,
    pub at: SocketAddr,
}

/// What others write about themselves goes on the screen: one short line, nothing that turns text around.
fn tidy(text: &str) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let short: String = text.chars().filter(|c| !odd(*c)).take(60).collect();
    short.trim().to_owned()
}

impl Device {
    fn new(info: &Info, ip: IpAddr) -> Option<Self> {
        // Without encryption anyone on the network could read along, and pass for the other device.
        if info.protocol.as_deref() != Some("https") || info.fingerprint.len() != 64 || !info.fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let name = Some(tidy(&info.alias)).filter(|n| !n.is_empty()).unwrap_or_else(|| ip.to_string());
        let text = |t: &Option<String>| tidy(t.as_deref().unwrap_or_default());
        Some(Device { name, model: text(&info.device_model), kind: text(&info.device_type), fingerprint: info.fingerprint.to_uppercase(), at: SocketAddr::new(ip, info.port?) })
    }
}

/// What happens on the network. Comes from threads of the station.
pub enum Event {
    Found(Device),
    Offered(Offer),
}

/// This computer as others see it.
#[derive(Debug)]
pub struct Me {
    pub name: String,
    pub identity: Identity,
}

impl Me {
    fn info(&self, port: Option<u16>) -> Info {
        Info {
            alias: self.name.clone(),
            version: "2.0".into(),
            device_model: Some("Linux".into()),
            device_type: Some("desktop".into()),
            fingerprint: self.identity.fingerprint.clone(),
            port,
            protocol: port.map(|_| "https".into()),
            download: false,
            announce: None,
        }
    }
}

struct Shared {
    me: Arc<Me>,
    net: Net,
    port: u16,
    tls: Arc<rustls::ServerConfig>,
    receiving: AtomicBool,
    looking: AtomicBool,
    stop: AtomicBool,
    connections: AtomicUsize,
    /// Where received files go.
    into: PathBuf,
    session: Mutex<receive::Slot>,
    tell: Box<dyn Fn(Event) + Send + Sync>,
}

/// Listens for other devices until it is dropped.
pub struct Station(Arc<Shared>);

impl Drop for Station {
    fn drop(&mut self) {
        self.0.stop.store(true, Relaxed);
    }
}

impl Station {
    pub fn start(me: Arc<Me>, net: Net, into: PathBuf, tell: impl Fn(Event) + Send + Sync + 'static) -> Result<Self> {
        // The usual port may belong to LocalSend itself. Others learn the real one from the announcement.
        let usual = TcpListener::bind((net.at, if net.at.is_unspecified() { PORT } else { 0 }));
        let server = usual.or_else(|_| TcpListener::bind((net.at, 0))).context(t!("This computer's network can't be used"))?;
        server.set_nonblocking(true)?;
        let port = server.local_addr()?.port();
        let group = meeting(net).context(t!("Other devices can't be looked for"))?;
        let tls = Arc::new(me.identity.server()?);
        let shared = Arc::new(Shared {
            me,
            net,
            port,
            tls,
            receiving: AtomicBool::new(false),
            looking: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            into,
            session: Mutex::default(),
            tell: Box::new(tell),
        });
        let (a, b) = (shared.clone(), shared.clone());
        std::thread::Builder::new().name("localsend-listen".into()).spawn(move || a.listen(&server))?;
        std::thread::Builder::new().name("localsend-meet".into()).spawn(move || b.meet(&group))?;
        Ok(Station(shared))
    }

    /// Whether others may ask to send something here. Off at first.
    pub fn set_receiving(&self, on: bool) {
        if !self.0.receiving.swap(on, Relaxed) && on {
            let shared = self.0.clone();
            std::thread::spawn(move || shared.announce(true));
        }
    }

    /// Whether to keep asking who is there.
    pub fn set_looking(&self, on: bool) {
        self.0.looking.store(on, Relaxed);
    }

    pub fn me(&self) -> &Arc<Me> {
        &self.0.me
    }
}

/// Counts a thread for as long as it lives.
struct Busy(Arc<Shared>);

impl Busy {
    fn new(shared: &Arc<Shared>) -> Option<Self> {
        let free = shared.connections.try_update(Relaxed, Relaxed, |n| (n < MOST_CONNECTIONS).then_some(n + 1));
        free.is_ok().then(|| Busy(shared.clone()))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Relaxed);
    }
}

impl Shared {
    fn listen(self: &Arc<Self>, server: &TcpListener) {
        while !self.stop.load(Relaxed) {
            receive::expire(self);
            match server.accept() {
                Ok((tcp, from)) => {
                    let Some(busy) = Busy::new(self) else { continue };
                    // A thread that can't start drops the connection, which is an answer too.
                    let _ = std::thread::Builder::new().name("localsend".into()).spawn(move || {
                        let _ = receive::serve(&busy.0, tcp, from.ip());
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        receive::close(self);
    }

    fn meet(self: &Arc<Self>, group: &UdpSocket) {
        let mut buf = [0; 4096];
        let mut next: Option<(Instant, u32)> = None;
        while !self.stop.load(Relaxed) {
            if self.looking.load(Relaxed) {
                let (due, times) = next.unwrap_or((Instant::now(), 0));
                if Instant::now() >= due {
                    self.announce(true);
                    // Quick at first, since a radio that sleeps misses some.
                    next = Some((due + Duration::from_millis([500, 1500, 5000][times.min(2) as usize]), times + 1));
                }
            } else {
                next = None;
            }
            let Ok((length, from)) = group.recv_from(&mut buf) else { continue };
            let Ok(info) = serde_json::from_slice::<Info>(&buf[..length]) else { continue };
            if info.fingerprint.eq_ignore_ascii_case(&self.me.identity.fingerprint) {
                continue;
            }
            let Some(device) = Device::new(&info, from.ip()) else { continue };
            (self.tell)(Event::Found(device.clone()));
            if info.announce == Some(true) && self.receiving.load(Relaxed) && let Some(busy) = Busy::new(self) {
                std::thread::spawn(move || {
                    let shared = &busy.0;
                    let body = serde_json::to_vec(&shared.me.info(Some(shared.port))).unwrap_or_default();
                    if send::register(&shared.me, &device, &body).is_err() {
                        shared.announce(false);
                    }
                });
            }
        }
    }

    /// Says who is here, on every network. Failing on one of them is normal.
    fn announce(&self, ask: bool) {
        let info = Info { announce: Some(ask), ..self.me.info(Some(self.port)) };
        let text = serde_json::to_vec(&info).unwrap_or_default();
        for from in self.net.from() {
            let _ = UdpSocket::bind((from, 0)).and_then(|socket| {
                option(&socket, libc::IP_MULTICAST_IF, &libc::in_addr { s_addr: u32::from(from).to_be() })?;
                socket.send_to(&text, (GROUP, self.net.meet))
            });
        }
    }
}

fn option<T>(socket: &impl AsRawFd, name: i32, value: &T) -> std::io::Result<()> {
    let level = if name == libc::SO_REUSEADDR { libc::SOL_SOCKET } else { libc::IPPROTO_IP };
    // SAFETY: the pointer and the length describe `value`, which outlives the call.
    let done = unsafe { libc::setsockopt(socket.as_raw_fd(), level, name, std::ptr::from_ref(value).cast(), size_of::<T>() as u32) };
    if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// The socket announcements arrive at. LocalSend itself may listen at the same time.
fn meeting(net: Net) -> Result<UdpSocket> {
    // SAFETY: plain calls; the new descriptor is owned by the socket from the start.
    let socket = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            bail!(std::io::Error::last_os_error());
        }
        UdpSocket::from(OwnedFd::from_raw_fd(fd))
    };
    option(&socket, libc::SO_REUSEADDR, &1i32)?;
    let address = libc::sockaddr_in { sin_family: libc::AF_INET as u16, sin_port: net.meet.to_be(), sin_addr: libc::in_addr { s_addr: u32::from(GROUP).to_be() }, sin_zero: [0; 8] };
    // SAFETY: the pointer and the length describe `address`.
    if unsafe { libc::bind(socket.as_raw_fd(), std::ptr::from_ref(&address).cast(), size_of_val(&address) as u32) } != 0 {
        bail!(std::io::Error::last_os_error());
    }
    let joined = net.from().iter().filter(|at| socket.join_multicast_v4(&GROUP, at).is_ok()).count();
    if joined == 0 {
        bail!(t!("This computer is not connected to a network"));
    }
    socket.set_read_timeout(Some(Duration::from_millis(250)))?;
    Ok(socket)
}

/// The IPv4 address of every network that is up, without the computer itself.
pub(crate) fn own_addresses() -> Vec<Ipv4Addr> {
    let mut out = vec![];
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: the list is only read between the call that makes it and the one that frees it.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut at = list;
        while let Some(one) = at.as_ref() {
            let flags = one.ifa_flags as i32;
            if !one.ifa_addr.is_null() && i32::from((*one.ifa_addr).sa_family) == libc::AF_INET && flags & libc::IFF_UP != 0 && flags & libc::IFF_LOOPBACK == 0 && flags & libc::IFF_MULTICAST != 0 {
                let address = std::ptr::read_unaligned(one.ifa_addr.cast::<libc::sockaddr_in>());
                out.push(Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr)));
            }
            at = one.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}

pub(crate) fn random() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests;

//! Encrypted connections, and as much HTTP/1.1 as LocalSend needs.

use crate::t;
use super::{Identity, fingerprint};
use crate::Cancel;
use anyhow::{Context, Result, bail};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, ServerConfig, ServerConnection, SignatureScheme, StreamOwned};
use std::cell::Cell;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HEAD: usize = 16 << 10;

#[allow(deprecated)] // It is the one that builds everywhere without cmake.
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

impl Identity {
    pub(super) fn server(&self) -> Result<ServerConfig> {
        let config = ServerConfig::builder_with_provider(provider()).with_safe_default_protocol_versions()?.with_no_client_auth();
        Ok(config.with_single_cert(vec![self.cert.clone()], self.key.clone_key().into())?)
    }

    fn client(&self, expected: &str) -> Result<ClientConfig> {
        let only = Arc::new(Only { fingerprint: expected.into(), provider: provider() });
        let config = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions()?.dangerous().with_custom_certificate_verifier(only);
        Ok(config.with_client_auth_cert(vec![self.cert.clone()], self.key.clone_key().into())?)
    }
}

/// Nobody vouches for these certificates, so exactly the announced one is taken, and its owner has to prove
/// having the key like with any other.
#[derive(Debug)]
struct Only {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Only {
    fn verify_server_cert(&self, cert: &CertificateDer, _: &[CertificateDer], _: &ServerName, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if fingerprint(cert).eq_ignore_ascii_case(&self.fingerprint) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// A connection that gives up after a while without news, and at once when cancelled.
pub struct Patient {
    pub tcp: TcpStream,
    cancel: Cancel,
    patience: Cell<Duration>,
}

impl Patient {
    pub fn new(tcp: TcpStream, cancel: &Cancel) -> io::Result<Self> {
        // Sockets that an accepting one makes may or may not wait.
        tcp.set_nonblocking(false)?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(Duration::from_millis(200)))?;
        tcp.set_write_timeout(Some(Duration::from_millis(200)))?;
        Ok(Patient { tcp, cancel: cancel.clone(), patience: Cell::new(Duration::from_secs(20)) })
    }

    pub fn wait_for(&self, patience: Duration) {
        self.patience.set(patience);
    }

    fn keep_trying(&self, mut once: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            if self.cancel.is_cancelled() {
                return Err(io::Error::other(t!("Cancelled")));
            }
            match once() {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if start.elapsed() > self.patience.get() {
                        return Err(io::Error::new(ErrorKind::TimedOut, t!("The other device stopped answering")));
                    }
                }
                done => return done,
            }
        }
    }
}

impl Read for Patient {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.keep_trying(|| (&self.tcp).read(buf))
    }
}

impl Write for Patient {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.keep_trying(|| (&self.tcp).write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub type Client = StreamOwned<ClientConnection, Patient>;
pub type Server = StreamOwned<ServerConnection, Patient>;

pub fn connect(me: &Identity, to: SocketAddr, expected: &str, cancel: &Cancel) -> Result<Client> {
    let tcp = TcpStream::connect_timeout(&to, Duration::from_secs(6)).context(t!("The device can't be reached. Check that both are on the same network, and that no firewall is in between."))?;
    let name = ServerName::IpAddress(to.ip().into());
    let tls = ClientConnection::new(Arc::new(me.client(expected)?), name)?;
    let mut stream = StreamOwned::new(tls, Patient::new(tcp, cancel)?);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock).context(t!("The device did not prove to be the one that was picked"))?;
    }
    Ok(stream)
}

pub fn accept(config: &Arc<ServerConfig>, tcp: TcpStream, cancel: &Cancel) -> Result<Server> {
    Ok(StreamOwned::new(ServerConnection::new(config.clone())?, Patient::new(tcp, cancel)?))
}

/// The first line and what matters of the headers.
#[derive(Debug, Default, PartialEq)]
pub struct Head {
    pub first: String,
    pub length: Option<u64>,
    pub chunked: bool,
    pub expects: bool,
    /// These two are for browsers.
    pub agent: String,
    pub range: String,
}

pub fn read_head(from: &mut impl Read) -> Result<Head> {
    let mut raw = vec![];
    let mut byte = [0];
    // One at a time, so that nothing of the body is taken along. The bytes are decrypted already.
    while !raw.ends_with(b"\r\n\r\n") {
        if raw.len() >= HEAD || from.read(&mut byte)? == 0 {
            bail!(t!("The other device sent something that is not LocalSend"));
        }
        raw.push(byte[0]);
    }
    parse_head(std::str::from_utf8(&raw).context(t!("The other device sent something that is not LocalSend"))?)
}

fn parse_head(text: &str) -> Result<Head> {
    let mut lines = text.split("\r\n");
    let mut head = Head { first: lines.next().unwrap_or_default().into(), ..Head::default() };
    for line in lines.take_while(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':').context(t!("Bad header"))?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                // "+5" is a number for Rust, and two lengths are a trick.
                if head.length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    bail!(t!("Bad length"));
                }
                head.length = Some(value.parse()?);
            }
            "transfer-encoding" if value.eq_ignore_ascii_case("chunked") => head.chunked = true,
            "transfer-encoding" => bail!(t!("Unknown encoding")),
            "user-agent" => head.agent = value.into(),
            "range" => head.range = value.into(),
            "expect" => head.expects = value.eq_ignore_ascii_case("100-continue"),
            _ => {}
        }
    }
    Ok(head)
}

/// Exactly the body, however it is packed. An end that comes too early is an error.
pub struct Body<'a, R> {
    from: &'a mut R,
    left: u64,
    chunked: bool,
    done: bool,
}

impl<'a, R: Read> Body<'a, R> {
    pub fn new(from: &'a mut R, head: &Head) -> Self {
        Body { from, left: if head.chunked { 0 } else { head.length.unwrap_or(0) }, chunked: head.chunked, done: false }
    }

    fn line(&mut self) -> io::Result<String> {
        let (mut out, mut byte) = (vec![], [0]);
        while !out.ends_with(b"\r\n") {
            if out.len() > 1024 {
                return Err(ErrorKind::InvalidData.into());
            }
            self.from.read_exact(&mut byte)?;
            out.push(byte[0]);
        }
        out.truncate(out.len() - 2);
        String::from_utf8(out).map_err(|_| ErrorKind::InvalidData.into())
    }

    /// All of it, when it is not more than `most`.
    pub fn whole(mut self, most: u64) -> Result<Vec<u8>> {
        let mut out = vec![];
        (&mut self).take(most + 1).read_to_end(&mut out)?;
        if out.len() as u64 > most {
            bail!(t!("The other device sent too much"));
        }
        Ok(out)
    }
}

impl<R: Read> Read for Body<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.chunked && self.left == 0 && !self.done {
            let line = self.line()?;
            let size = line.split(';').next().unwrap_or_default().trim();
            self.left = Some(size).filter(|s| !s.starts_with('+')).and_then(|s| u64::from_str_radix(s, 16).ok()).ok_or(ErrorKind::InvalidData)?;
            if self.left == 0 {
                self.done = true;
                while !self.line()?.is_empty() {}
            }
        }
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let most = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let got = self.from.read(&mut buf[..most])?;
        if got == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        self.left -= got as u64;
        if self.chunked && self.left == 0 && !self.line()?.is_empty() {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(got)
    }
}

/// Sends the whole request but its body.
pub fn ask(to: &mut Client, path: &str, length: u64) -> io::Result<()> {
    let host = to.sock.tcp.peer_addr()?;
    write!(to, "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: {}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n", if path.contains("/upload?") { "application/octet-stream" } else { "application/json" })
}

pub fn answer(from: &mut Client, most: u64) -> Result<(u16, Vec<u8>)> {
    let head = loop {
        let head = read_head(from)?;
        if !head.first.starts_with("HTTP/1.1 100") {
            break head;
        }
    };
    let status = head.first.strip_prefix("HTTP/1.").and_then(|r| r.split(' ').nth(1)).and_then(|s| s.parse().ok()).context(t!("The other device sent something that is not LocalSend"))?;
    // A 204 never has a body.
    let body = if status == 204 { vec![] } else { Body::new(from, &head).whole(most)? };
    Ok((status, body))
}

pub fn reply(to: &mut Server, status: u16, body: &[u8]) -> io::Result<()> {
    let text = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    };
    write!(to, "HTTP/1.1 {status} {text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    to.write_all(body)?;
    to.conn.send_close_notify();
    to.flush()?;
    to.sock.tcp.shutdown(Shutdown::Write)?;
    // Closing while the other side still sends would throw our answer away before it is read.
    let start = Instant::now();
    let mut rest = [0; 16 << 10];
    while start.elapsed() < Duration::from_secs(2) && matches!((&to.sock.tcp).read(&mut rest), Ok(n) if n > 0) {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heads_and_bodies() {
        let head = parse_head("POST /x HTTP/1.1\r\nContent-Length: 5\r\nExpect: 100-continue\r\n\r\n").unwrap();
        assert_eq!(head, Head { first: "POST /x HTTP/1.1".into(), length: Some(5), expects: true, ..Head::default() });
        for bad in ["A\r\nContent-Length: +5\r\n\r\n", "A\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n", "A\r\nTransfer-Encoding: gzip\r\n\r\n", "A\r\nnonsense\r\n\r\n"] {
            assert!(parse_head(bad).is_err(), "{bad}");
        }
        assert!(read_head(&mut &vec![b'a'; HEAD * 2][..]).is_err());
        let body = |text: &str, chunked, length| Body::new(&mut text.as_bytes(), &Head { chunked, length, ..Head::default() }).whole(10).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(body("helloXX", false, Some(5)).unwrap(), "hello");
        assert_eq!(body("3\r\nhel\r\n2;x=1\r\nlo\r\n0\r\n\r\n", true, None).unwrap(), "hello");
        assert!(body("hel", false, Some(5)).is_err(), "cut short");
        assert!(body("3\r\nhelXX", true, None).is_err());
        assert!(body("+3\r\nhel\r\n0\r\n\r\n", true, None).is_err());
        assert!(body("12345678901", false, Some(11)).is_err(), "too much");
    }
}

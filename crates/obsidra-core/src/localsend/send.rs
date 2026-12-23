//! Sending files to a device that was found.

use crate::t;
use super::{API, Device, Me, wire};
use crate::Cancel;
use crate::archive::{OnProgress, Progress};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A clear no from the other side. Some of them have a way on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The device wants its PIN, or a better one than it got.
    Pin,
    Refused,
    Busy,
    TooMany,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Refusal::Pin => t!("The device asks for its PIN."),
            Refusal::Refused => t!("The files were not accepted on the other device."),
            Refusal::Busy => t!("The other device is busy with other files. Try again in a moment."),
            Refusal::TooMany => t!("The other device had too many attempts. Try again later."),
        })
    }
}

impl std::error::Error for Refusal {}

/// Every file to send with the name it gets on the other side. Folders keep their shape; links are left out,
/// since they could lead anywhere.
pub fn files_in(items: &[PathBuf]) -> Result<Vec<(PathBuf, String, u64)>> {
    fn walk(path: &Path, name: String, out: &mut Vec<(PathBuf, String, u64)>) -> Result<()> {
        let meta = path.symlink_metadata()?;
        if meta.is_dir() {
            let mut inside: Vec<_> = std::fs::read_dir(path)?.collect::<std::io::Result<_>>()?;
            inside.sort_by_key(|e| e.file_name());
            for entry in inside {
                walk(&entry.path(), format!("{name}/{}", entry.file_name().to_string_lossy()), out)?;
            }
        } else if meta.is_file() {
            out.push((path.into(), name, meta.len()));
        }
        Ok(())
    }
    let mut out = vec![];
    for item in items {
        // A link that was picked itself is meant.
        let real = item.canonicalize().with_context(|| t!("{path} can't be read", path = item.display()))?;
        walk(&real, item.file_name().context(t!("Pick files or folders"))?.to_string_lossy().into_owned(), &mut out)?;
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accepted {
    session_id: String,
    files: HashMap<String, String>,
}

/// Text that is safe in an address.
fn escaped(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn post(me: &Me, to: &Device, path: &str, body: &[u8], patience: Duration, cancel: &Cancel) -> Result<(u16, Vec<u8>)> {
    let mut stream = wire::connect(&me.identity, to.at, &to.fingerprint, cancel)?;
    wire::ask(&mut stream, path, body.len() as u64)?;
    stream.write_all(body)?;
    stream.flush()?;
    stream.sock.wait_for(patience);
    wire::answer(&mut stream, 16 << 20)
}

pub(super) fn register(me: &Me, to: &Device, info: &[u8]) -> Result<()> {
    let (status, _) = post(me, to, &format!("{API}/register"), info, Duration::from_secs(5), &Cancel::default())?;
    if status == 200 { Ok(()) } else { bail!(t!("Not registered")) }
}

fn refusal(status: u16) -> anyhow::Error {
    match status {
        401 => Refusal::Pin.into(),
        403 => Refusal::Refused.into(),
        409 => Refusal::Busy.into(),
        429 => Refusal::TooMany.into(),
        422 => anyhow::anyhow!(t!("The file arrived damaged. Try again.")),
        _ => anyhow::anyhow!(t!("The other device had a problem (error {status}).", status)),
    }
}

/// Asks the other device, waits for its answer and sends what it wants. Returns how many files arrived.
pub fn send(me: &Me, to: &Device, items: &[PathBuf], pin: Option<&str>, cancel: &Cancel, tell: OnProgress) -> Result<usize> {
    let files = files_in(items)?;
    if files.is_empty() {
        bail!(t!("There are no files in there to send"));
    }
    let listed: HashMap<String, serde_json::Value> = files
        .iter()
        .enumerate()
        .map(|(id, (_, name, size))| {
            let id = id.to_string();
            let about = serde_json::json!({ "id": id, "fileName": name, "size": size, "fileType": kind(name) });
            (id, about)
        })
        .collect();
    let body = serde_json::to_vec(&serde_json::json!({ "info": me.info(Some(to.at.port())), "files": listed }))?;
    let total = files.iter().map(|f| f.2).sum();
    tell(Progress { done: 0, total, name: t!("Waiting for {name}", name = to.name) });
    let pin = pin.map(|p| format!("?pin={}", escaped(p))).unwrap_or_default();
    // Someone has to find the phone and look at it.
    let (status, reply) = post(me, to, &format!("{API}/prepare-upload{pin}"), &body, Duration::from_secs(600), cancel)?;
    match status {
        200 => {}
        204 => return Ok(files.len()),
        other => return Err(refusal(other)),
    }
    let accepted: Accepted = serde_json::from_slice(&reply).context(t!("The other device sent something that is not LocalSend"))?;
    let session = escaped(&accepted.session_id);
    let (mut done, mut sent) = (0, 0);
    for (id, (path, name, size)) in files.iter().enumerate() {
        // The other side may have picked only some.
        let Some(token) = accepted.files.get(&id.to_string()) else { continue };
        let query = format!("{API}/upload?sessionId={session}&fileId={id}&token={}", escaped(token));
        let mut step = |n: u64| {
            done += n;
            tell(Progress { done, total, name: name.clone() });
        };
        if let Err(e) = upload(me, to, &query, path, *size, cancel, &mut step) {
            // Or the other device would wait for the rest.
            let _ = post(me, to, &format!("{API}/cancel?sessionId={session}"), &[], Duration::from_secs(3), &Cancel::default());
            return Err(if cancel.is_cancelled() { anyhow::anyhow!(t!("Cancelled")) } else { e.context(t!("“{name}” was not sent", name)) });
        }
        sent += 1;
    }
    Ok(sent)
}

fn upload(me: &Me, to: &Device, query: &str, path: &Path, size: u64, cancel: &Cancel, step: &mut dyn FnMut(u64)) -> Result<()> {
    let mut file = std::fs::File::open(path)?;
    let mut stream = wire::connect(&me.identity, to.at, &to.fingerprint, cancel)?;
    wire::ask(&mut stream, query, size)?;
    let (mut left, mut buf) = (size, vec![0; 256 << 10]);
    let mut broken = None;
    while left > 0 {
        let most = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let got = file.read(&mut buf[..most])?;
        if got == 0 {
            bail!(t!("The file became shorter while it was being sent"));
        }
        if let Err(e) = stream.write_all(&buf[..got]) {
            broken = Some(e);
            break;
        }
        left -= got as u64;
        step(got as u64);
    }
    stream.sock.wait_for(Duration::from_secs(60));
    if broken.is_none() {
        stream.flush()?;
    }
    // A device that hangs up in the middle has often said why.
    match (wire::answer(&mut stream, 1 << 20), broken) {
        (Ok((200 | 204, _)), None) => Ok(()),
        (Ok((status, _)), _) if status >= 300 => Err(refusal(status)),
        (_, Some(e)) => Err(e.into()),
        (Err(e), None) => Err(e),
        (Ok((status, _)), None) => Err(refusal(status)),
    }
}

/// Phones use this to sort pictures into the gallery.
fn kind(name: &str) -> &'static str {
    match Path::new(name).extension().unwrap_or_default().to_string_lossy().to_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    }
}

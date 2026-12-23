//! Certificates, requests for them, and keys. Of a private key only its kind is ever told.

use super::der::{self, Part};
use super::*;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

/// A file of all authorities a system trusts has some 150.
const MOST: usize = 2000;

pub fn read(bytes: &[u8]) -> Read<About> {
    let mut about = About::default();
    let text = String::from_utf8_lossy(bytes);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    if text.contains("-----BEGIN ") {
        about.text = true;
        let mut rest = &*text;
        while let Some(at) = rest.find("-----BEGIN ") {
            rest = &rest[at + 11..];
            let Some((label, body)) = rest.split_once("-----") else { break };
            let end = body.find("-----END").unwrap_or(body.len());
            // Lines such as "Proc-Type: 4,ENCRYPTED" stand before the data.
            let locked = body[..end].contains("ENCRYPTED") || label.contains("ENCRYPTED");
            let data: String = body[..end].lines().filter(|l| !l.contains(':')).collect();
            add(&mut about, label.trim(), &crate::kinds::base64(data.as_bytes()), locked, now);
            rest = &body[end..];
            if about.cards.len() >= MOST {
                break;
            }
        }
    } else if let Some(cards) = ssh(&text) {
        about.text = true;
        about.cards = cards;
    } else {
        let mut rest = bytes;
        let Some(top) = der::next(&mut rest).filter(|p| p.tag == 0x30) else { return Err(Trouble::Damaged) };
        // A certificate, a request and a bundle all begin alike; what is inside tells them apart.
        let label = if top.at(&[0]).is_some_and(|p| p.tag == 6) {
            "PKCS7"
        } else if top.at(&[0, 2]).is_some_and(|p| p.tag == 0x30) && top.at(&[0, 5]).is_some() {
            "CERTIFICATE"
        } else if top.at(&[0, 3]).is_some_and(|p| p.tag == 0xa0) {
            "CERTIFICATE REQUEST"
        } else if top.at(&[1]).is_some_and(|p| p.tag == 3) {
            "PUBLIC KEY"
        } else if top.at(&[0]).is_some_and(|p| p.tag == 2) {
            "PRIVATE KEY"
        } else {
            return Err(Trouble::Damaged);
        };
        add(&mut about, label, top.whole, false, now);
    }
    if about.cards.is_empty() {
        return Err(Trouble::Damaged);
    }
    let count = about.cards.len();
    if let [one] = &mut about.cards[..] {
        about.line = one.title.clone();
        about.title = one.facts.iter().find(|f| f.0 == t!("Issued to")).map(|f| match &f.1 { Value::Text(t) => t.lines().next().unwrap_or_default().to_owned(), _ => String::new() }).unwrap_or_default();
        one.title.clear();
    } else {
        about.line = tn!("{n} certificate or key", "{n} certificates and keys", n = count);
    }
    // Many are looked through as a table.
    if count > 12 {
        let mut table = Table::new(t!("Certificates"), &[t!("Issued to"), t!("Issued by"), t!("Valid until")], 0);
        for card in about.cards.drain(..) {
            let of = |name: &str| card.facts.iter().find(|f| f.0 == name).map(|f| f.1.clone()).unwrap_or(Value::Text(String::new()));
            let short = |v| if let Value::Text(t) = v { Value::Text(t.lines().next().unwrap_or_default().into()) } else { v };
            table.add(vec![short(of(t!("Issued to"))), short(of(t!("Issued by"))), of(t!("Valid until"))]);
        }
        about.tables.push(table);
    }
    Ok(about)
}

fn add(about: &mut About, label: &str, bytes: &[u8], locked: bool, now: i64) {
    let mut rest = bytes;
    let top = der::next(&mut rest);
    let card = match label {
        "CERTIFICATE" | "X509 CERTIFICATE" | "TRUSTED CERTIFICATE" => top.and_then(|t| certificate(t, now)),
        "CERTIFICATE REQUEST" | "NEW CERTIFICATE REQUEST" => top.and_then(request),
        "PKCS7" | "CMS" => {
            // The bundle holds a list of certificates behind the mark for "signed data".
            let list = top.and_then(|t| t.at(&[1, 0])).and_then(|s| s.kids().into_iter().find(|p| p.tag == 0xa0));
            let all = list.map(|l| l.kids()).unwrap_or_default();
            about.cards.extend(all.into_iter().take(MOST).filter_map(|c| certificate(c, now)));
            return;
        }
        "PUBLIC KEY" => top.map(|t| {
            let mut card = Card::new(t!("Public key"));
            card.text(t!("Key"), key(t));
            card.add("SHA-256", Value::Code(hex(&Sha256::digest(t.whole))));
            card
        }),
        "RSA PUBLIC KEY" => top.map(|t| {
            let mut card = Card::new(t!("Public key"));
            card.text(t!("Key"), format!("RSA, {}", bits(t.at(&[0]).map_or(0, |n| n.bits()))));
            card
        }),
        l if l.contains("PRIVATE KEY") => Some(private(l, top, bytes, locked)),
        _ => None,
    };
    about.cards.push(card.unwrap_or_else(|| {
        let mut card = Card::new(label.chars().take(80).collect::<String>());
        if matches!(label, "CERTIFICATE" | "CERTIFICATE REQUEST" | "PUBLIC KEY") {
            card.note = Some((Tone::Bad, t!("This part is damaged").into()));
        }
        card
    }));
}

fn private(label: &str, top: Option<Part>, bytes: &[u8], locked: bool) -> Card {
    let mut card = Card::new(t!("Private key"));
    let mut locked = locked;
    let kind = match (label, top) {
        ("OPENSSH PRIVATE KEY", _) => {
            // "openssh-key-v1", then how it is locked and the public half.
            let mut rest = bytes.strip_prefix(b"openssh-key-v1\0").unwrap_or_default();
            locked = piece(&mut rest).is_some_and(|c| c != b"none");
            let (_, _) = (piece(&mut rest), piece(&mut rest));
            rest = rest.get(4..).unwrap_or_default();
            piece(&mut rest).map(ssh_kind).unwrap_or_default()
        }
        ("RSA PRIVATE KEY", Some(t)) if !locked => format!("RSA, {}", bits(t.at(&[1]).map_or(0, |n| n.bits()))),
        ("RSA PRIVATE KEY", _) => "RSA".into(),
        ("EC PRIVATE KEY", Some(t)) if !locked => t.kids().iter().find(|p| p.tag == 0xa0).and_then(|p| p.at(&[0])).map_or("EC".into(), |p| format!("EC, {}", curve(&p.id()))),
        ("EC PRIVATE KEY", _) => "EC".into(),
        ("PRIVATE KEY", Some(t)) if !locked => {
            let inner = t.at(&[2]).filter(|p| p.tag == 4).and_then(|p| der::next(&mut { p.inside }));
            match t.at(&[1, 0]).map(|p| p.id()).as_deref() {
                Some("1.2.840.113549.1.1.1") => format!("RSA, {}", bits(inner.and_then(|p| p.at(&[1])).map_or(0, |n| n.bits()))),
                Some("1.2.840.10045.2.1") => format!("EC, {}", curve(&t.at(&[1, 1]).map(|p| p.id()).unwrap_or_default())),
                Some(id) => method(id),
                None => String::new(),
            }
        }
        _ => String::new(),
    };
    card.note = Some((Tone::Warning, t!("Whoever has this file can pass for its owner. The key itself is not shown.").into()));
    card.text(t!("Key"), kind);
    card.text(t!("Password"), if locked { t!("Needed to use it") } else { t!("None: anyone who can read the file can use it") });
    card
}

fn certificate(top: Part, now: i64) -> Option<Card> {
    let mut inner = top.at(&[0])?.kids();
    // The version stands first, unless it is the oldest.
    if inner.first()?.tag == 0xa0 {
        inner.remove(0);
    }
    let (serial, issuer, times, subject, public) = (inner.first()?, inner.get(2)?, inner.get(3)?, inner.get(4)?, inner.get(5)?);
    if serial.tag != 2 || issuer.tag != 0x30 || times.tag != 0x30 {
        return None;
    }
    let (from, to) = (times.at(&[0])?.time()?, times.at(&[1])?.time()?);
    let mut card = Card::new(t!("Certificate"));
    let days = (to - now).div_euclid(86_400);
    card.note = Some(if now < from {
        (Tone::Warning, t!("Not valid yet").into())
    } else if now > to {
        (Tone::Bad, t!("No longer valid").into())
    } else if days < 30 {
        (Tone::Warning, tn!("Valid for {n} more day", "Valid for {n} more days", n = days))
    } else {
        (Tone::Good, tn!("Valid for {n} more day", "Valid for {n} more days", n = days))
    });
    card.text(t!("Issued to"), names(subject));
    card.text(t!("Issued by"), if issuer.whole == subject.whole { t!("Itself (self-signed)").into() } else { names(issuer) });
    card.add(t!("Valid from"), Value::Time(from));
    card.add(t!("Valid until"), Value::Time(to));
    if let Some(list) = inner.iter().find(|p| p.tag == 0xa3).and_then(|p| p.at(&[0])) {
        extras(&mut card, list);
    }
    card.text(t!("Key"), key(*public));
    card.text(t!("Signed with"), top.at(&[1, 0]).map(|p| method(&p.id())).unwrap_or_default());
    card.add(t!("Serial number"), Value::Code(hex(serial.number())));
    card.add("SHA-256", Value::Code(hex(&Sha256::digest(top.whole))));
    card.add("SHA-1", Value::Code(hex(&Sha1::digest(top.whole))));
    Some(card)
}

fn request(top: Part) -> Option<Card> {
    let inner = top.at(&[0])?.kids();
    let mut card = Card::new(t!("Request for a certificate"));
    card.text(t!("For"), names(inner.get(1)?));
    // The wishes lie in an attribute of their own.
    for wish in inner.get(3).map(|p| p.kids()).unwrap_or_default() {
        if wish.at(&[0]).is_some_and(|p| p.id() == "1.2.840.113549.1.9.14") && let Some(list) = wish.at(&[1, 0]) {
            extras(&mut card, list);
        }
    }
    card.text(t!("Key"), key(*inner.get(2)?));
    card.text(t!("Signed with"), top.at(&[1, 0]).map(|p| method(&p.id())).unwrap_or_default());
    Some(card)
}

/// The extensions that people ask about.
fn extras(card: &mut Card, list: Part) {
    for one in list.kids().into_iter().take(100) {
        let all = one.kids();
        let (Some(id), Some(value)) = (all.first(), all.last()) else { continue };
        let Some(value) = der::next(&mut { value.inside }) else { continue };
        match id.id().as_str() {
            "2.5.29.17" => {
                let names: Vec<String> = value.kids().iter().take(1000).filter_map(|n| match n.tag {
                    0x81 | 0x82 | 0x86 => Some(n.text()),
                    0x87 => match n.inside.len() {
                        4 => Some(std::net::Ipv4Addr::from(<[u8; 4]>::try_from(n.inside).ok()?).to_string()),
                        16 => Some(std::net::Ipv6Addr::from(<[u8; 16]>::try_from(n.inside).ok()?).to_string()),
                        _ => None,
                    },
                    _ => None,
                }).collect();
                card.text(t!("Names it is good for"), names.join("\n"));
            }
            "2.5.29.19" => card.text(t!("May issue others"), if value.at(&[0]).is_some_and(|p| p.tag == 1 && p.inside != [0]) { t!("Yes, it is an authority") } else { t!("No") }),
            "2.5.29.37" => {
                let uses: Vec<String> = value.kids().iter().map(|p| match p.id().as_str() {
                    "1.3.6.1.5.5.7.3.1" => t!("Websites and servers").into(),
                    "1.3.6.1.5.5.7.3.2" => t!("Signing in").into(),
                    "1.3.6.1.5.5.7.3.3" => t!("Signing programs").into(),
                    "1.3.6.1.5.5.7.3.4" => t!("Email").into(),
                    "1.3.6.1.5.5.7.3.8" => t!("Signing the time").into(),
                    id => id.to_owned(),
                }).collect();
                card.text(t!("Meant for"), uses.join(", "));
            }
            _ => {}
        }
    }
}

/// "Example\nExample Ltd, Berlin, DE"
fn names(of: &Part) -> String {
    let (mut first, mut rest) = (String::new(), vec![]);
    for one in of.kids().iter().flat_map(|set| set.kids()).take(50) {
        let (Some(id), Some(value)) = (one.at(&[0]), one.at(&[1])) else { continue };
        let value = value.text();
        if id.id() == "2.5.4.3" && first.is_empty() { first = value } else { rest.push(value) }
    }
    let rest = rest.join(", ");
    if first.is_empty() || rest.is_empty() { first + &rest } else { format!("{first}\n{rest}") }
}

fn bits(n: usize) -> String {
    t!("{n} bits", n)
}

/// What kind a public key is of, with its strength.
fn key(info: Part) -> String {
    let id = info.at(&[0, 0]).map(|p| p.id()).unwrap_or_default();
    match id.as_str() {
        "1.2.840.113549.1.1.1" => {
            // The key lies in a row of bits, whose first byte tells how many of the last are not used.
            let size = info.at(&[1]).and_then(|p| der::next(&mut p.inside.get(1..)?)).and_then(|p| p.at(&[0])).map_or(0, |n| n.bits());
            format!("RSA, {}", bits(size))
        }
        "1.2.840.10045.2.1" => format!("EC, {}", curve(&info.at(&[0, 1]).map(|p| p.id()).unwrap_or_default())),
        id => method(id),
    }
}

fn curve(id: &str) -> String {
    match id {
        "1.2.840.10045.3.1.7" => "P-256",
        "1.3.132.0.34" => "P-384",
        "1.3.132.0.35" => "P-521",
        "1.3.132.0.10" => "secp256k1",
        id => id,
    }
    .into()
}

fn method(id: &str) -> String {
    match id {
        "1.2.840.113549.1.1.4" => "MD5, RSA",
        "1.2.840.113549.1.1.5" => "SHA-1, RSA",
        "1.2.840.113549.1.1.10" => "RSA-PSS",
        "1.2.840.113549.1.1.11" => "SHA-256, RSA",
        "1.2.840.113549.1.1.12" => "SHA-384, RSA",
        "1.2.840.113549.1.1.13" => "SHA-512, RSA",
        "1.2.840.10045.4.3.2" => "SHA-256, ECDSA",
        "1.2.840.10045.4.3.3" => "SHA-384, ECDSA",
        "1.2.840.10045.4.3.4" => "SHA-512, ECDSA",
        "1.2.840.10040.4.1" => "DSA",
        "1.3.101.110" => "X25519",
        "1.3.101.111" => "X448",
        "1.3.101.112" => "Ed25519",
        "1.3.101.113" => "Ed448",
        "2.16.840.1.101.3.4.3.17" => "ML-DSA-44",
        "2.16.840.1.101.3.4.3.18" => "ML-DSA-65",
        "2.16.840.1.101.3.4.3.19" => "ML-DSA-87",
        id => id,
    }
    .into()
}

/// A length of four bytes and what it counts.
fn piece<'a>(from: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, rest) = from.split_first_chunk::<4>()?;
    let len = u32::from_be_bytes(*len) as usize;
    let part = rest.get(..len)?;
    *from = &rest[len..];
    Some(part)
}

fn ssh_kind(blob: &[u8]) -> String {
    let mut rest = blob;
    let kind = String::from_utf8_lossy(piece(&mut rest).unwrap_or_default()).into_owned();
    match kind.as_str() {
        "ssh-rsa" => {
            let _ = piece(&mut rest);
            let n = Part { tag: 2, inside: piece(&mut rest).unwrap_or_default(), whole: &[] };
            format!("RSA, {}", bits(n.bits()))
        }
        "ssh-ed25519" => "Ed25519".into(),
        "sk-ssh-ed25519@openssh.com" => t!("{kind}, on a security key", kind = "Ed25519"),
        "sk-ecdsa-sha2-nistp256@openssh.com" => t!("{kind}, on a security key", kind = "ECDSA P-256"),
        "ecdsa-sha2-nistp256" => "ECDSA P-256".into(),
        "ecdsa-sha2-nistp384" => "ECDSA P-384".into(),
        "ecdsa-sha2-nistp521" => "ECDSA P-521".into(),
        "ssh-dss" => "DSA".into(),
        _ => kind,
    }
}

/// Lines of "ssh-ed25519 AAAA… who@where".
fn ssh(text: &str) -> Option<Vec<Card>> {
    let mut cards = vec![];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).take(MOST) {
        let mut words = line.split_whitespace();
        // Options may stand before the kind.
        let kind = words.find(|w| w.starts_with("ssh-") || w.starts_with("ecdsa-") || w.starts_with("sk-"))?;
        let blob = crate::kinds::base64(words.next()?.as_bytes());
        if piece(&mut { &blob[..] })? != kind.as_bytes() {
            return None;
        }
        let mut card = Card::new(t!("Public key for SSH"));
        card.text(t!("Key"), ssh_kind(&blob));
        card.text(t!("Note"), words.collect::<Vec<_>>().join(" "));
        card.add("SHA-256", Value::Code(format!("SHA256:{}", crate::kinds::to_base64(&Sha256::digest(&blob)).trim_end_matches('='))));
        cards.push(card);
    }
    (!cards.is_empty()).then_some(cards)
}

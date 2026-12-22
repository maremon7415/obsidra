//! Paths in JSON. File names are bytes, JSON is text, so everything unusual is written as `%XX`.

use serde::de::Error;
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub trait Wire: Sized {
    fn bytes(&self) -> &[u8];
    fn from_bytes(bytes: Vec<u8>) -> Self;
}

impl Wire for PathBuf {
    fn bytes(&self) -> &[u8] {
        self.as_os_str().as_bytes()
    }
    fn from_bytes(bytes: Vec<u8>) -> Self {
        OsString::from_vec(bytes).into()
    }
}

impl Wire for OsString {
    fn bytes(&self) -> &[u8] {
        self.as_bytes()
    }
    fn from_bytes(bytes: Vec<u8>) -> Self {
        OsString::from_vec(bytes)
    }
}

impl Wire for Arc<Path> {
    fn bytes(&self) -> &[u8] {
        self.as_os_str().as_bytes()
    }
    fn from_bytes(bytes: Vec<u8>) -> Self {
        PathBuf::from_bytes(bytes).into()
    }
}

pub(crate) fn encode(path: &[u8]) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
    }
    out
}

pub(crate) fn decode(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let hex = text.get(i + 1..i + 3).filter(|_| text[i] == b'%').and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(text[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    out
}

pub fn serialize<T: Wire, S: Serializer>(path: &T, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&encode(path.bytes()))
}

pub fn deserialize<'de, T: Wire, D: Deserializer<'de>>(d: D) -> Result<T, D::Error> {
    Ok(T::from_bytes(decode(String::deserialize(d)?.as_bytes())))
}

/// `#[serde(with = "wire::list")]` for a list of paths.
pub mod list {
    use super::*;

    pub fn serialize<S: Serializer>(paths: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(paths.len()))?;
        paths.iter().try_for_each(|p| seq.serialize_element(&encode(p.bytes())))?;
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<String>::deserialize(d)?.iter().map(|t| PathBuf::from_bytes(decode(t.as_bytes()))).collect())
    }
}

/// `#[serde(with = "wire::pairs")]` for old and new paths, as one flat list.
pub mod pairs {
    use super::*;

    pub fn serialize<S: Serializer>(pairs: &[(PathBuf, PathBuf)], s: S) -> Result<S::Ok, S::Error> {
        let flat: Vec<String> = pairs.iter().flat_map(|(a, b)| [encode(a.bytes()), encode(b.bytes())]).collect();
        flat.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(PathBuf, PathBuf)>, D::Error> {
        let flat = list::deserialize(d)?;
        if flat.len() % 2 != 0 {
            return Err(D::Error::custom("a path has no partner"));
        }
        Ok(flat.chunks(2).map(|c| (c[0].clone(), c[1].clone())).collect())
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::{Request, Step};
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    #[test]
    fn any_name_survives() {
        let odd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/a b/100%/\xff\n\".txt"));
        let there = serde_json::to_string(&Request::Rename(vec![(odd.clone(), "/x".into())])).unwrap();
        assert!(!there.contains('\n'));
        let Request::Rename(back) = serde_json::from_str(&there).unwrap() else { panic!() };
        assert_eq!(back, [(odd.clone(), "/x".into())]);
        let step = Step::Moved { from: odd.clone(), to: odd };
        assert_eq!(serde_json::from_str::<Step>(&serde_json::to_string(&step).unwrap()).unwrap(), step);
        assert!(serde_json::from_str::<Request>(r#"{"Rename":["/a"]}"#).is_err());
    }
}

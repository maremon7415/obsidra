//! Writes a PDF from front to back: things as they come, small ones packed together, and the table of places at the end.

use super::Refused;
use super::lock::{Lock, random};
use super::value::{Map, Value, name, numbers};
use crate::dict;
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;

/// Small things in one pack, by number and bytes.
const PACK: (usize, usize) = (200, 256 << 10);

#[derive(Clone, Copy)]
enum Place {
    Nowhere,
    At(u64),
    In(u32, u16),
}

pub struct Out<W: Write> {
    to: W,
    at: u64,
    /// More than this is no honest file.
    most: u64,
    places: Vec<Place>,
    pack: Vec<(u32, usize)>,
    packed: Vec<u8>,
    lock: Option<Lock>,
}

pub fn squeeze(data: &[u8]) -> Vec<u8> {
    let mut z = ZlibEncoder::new(vec![], Compression::new(6));
    z.write_all(data).and_then(|()| z.finish()).expect("memory takes everything")
}

impl<W: Write> Out<W> {
    pub fn new(to: W, most: u64, lock: Option<Lock>) -> Result<Self, Refused> {
        let mut out = Out { to, at: 0, most, places: vec![Place::Nowhere], pack: vec![], packed: vec![], lock };
        out.bytes(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n")?;
        Ok(out)
    }

    fn bytes(&mut self, bytes: &[u8]) -> Result<(), Refused> {
        self.at += bytes.len() as u64;
        if self.at > self.most {
            return Err(Refused::Endless);
        }
        self.to.write_all(bytes).map_err(|_| Refused::Room)
    }

    /// A number for something that is written later.
    pub fn claim(&mut self) -> u32 {
        self.places.push(Place::Nowhere);
        self.places.len() as u32 - 1
    }

    pub fn put(&mut self, id: u32, value: &Value) -> Result<(), Refused> {
        self.pack.push((id, self.packed.len()));
        value.write(&mut self.packed, &mut |_| None);
        self.packed.push(b'\n');
        if self.pack.len() >= PACK.0 || self.packed.len() >= PACK.1 { self.flush() } else { Ok(()) }
    }

    fn flush(&mut self) -> Result<(), Refused> {
        if self.pack.is_empty() {
            return Ok(());
        }
        let (pack, packed) = (std::mem::take(&mut self.pack), std::mem::take(&mut self.packed));
        let mut data: Vec<u8> = pack.iter().flat_map(|(id, at)| format!("{id} {at} ").into_bytes()).collect();
        let first = data.len();
        data.extend(packed);
        let own = self.claim();
        for (i, (id, _)) in pack.iter().enumerate() {
            self.places[*id as usize] = Place::In(own, i as u16);
        }
        let about = dict! { "Type": name("ObjStm"), "N": Value::Number(pack.len() as f64), "First": Value::Number(first as f64), "Filter": name("FlateDecode") };
        self.put_stream(own, about, &squeeze(&data))
    }

    /// Not packed.
    fn put_plain(&mut self, id: u32, value: &Value, open: bool) -> Result<(), Refused> {
        self.places[id as usize] = Place::At(self.at);
        let mut text = format!("{id} 0 obj\n").into_bytes();
        let lock = self.lock.as_ref().filter(|_| !open);
        let mut broken = false;
        value.write(&mut text, &mut |t| lock.map(|l| l.close(t).unwrap_or_else(|_| { broken = true; vec![] })));
        text.extend(b"\nendobj\n");
        if broken { Err(Refused::Room) } else { self.bytes(&text) }
    }

    /// `data` as the filters named in `about` made it.
    pub fn put_stream(&mut self, id: u32, about: Map, data: &[u8]) -> Result<(), Refused> {
        let locked = match &self.lock {
            Some(lock) => Some(lock.close(data).map_err(|_| Refused::Room)?),
            None => None,
        };
        self.stream(id, about, locked.as_deref().unwrap_or(data), false)
    }

    fn stream(&mut self, id: u32, mut about: Map, data: &[u8], open: bool) -> Result<(), Refused> {
        about.insert(b"Length".into(), Value::Number(data.len() as f64));
        self.places[id as usize] = Place::At(self.at);
        let mut head = format!("{id} 0 obj\n").into_bytes();
        let lock = self.lock.as_ref().filter(|_| !open);
        let mut broken = false;
        Value::Dict(about).write(&mut head, &mut |t| lock.map(|l| l.close(t).unwrap_or_else(|_| { broken = true; vec![] })));
        if broken {
            return Err(Refused::Room);
        }
        head.extend(b"\nstream\n");
        self.bytes(&head)?;
        self.bytes(data)?;
        self.bytes(b"\nendstream\nendobj\n")
    }

    pub fn finish(mut self, root: u32, catalog: &Value, info: Option<u32>) -> Result<(), Refused> {
        self.flush()?;
        // Some readers look for these two before they can unpack anything.
        self.put_plain(root, catalog, false)?;
        let id = random::<16>().map_err(|_| Refused::Room)?.to_vec();
        let mut about = dict! { "Type": name("XRef"), "Root": Value::At(root), "ID": Value::List(vec![Value::Text(id.clone()), Value::Text(id)]), "Filter": name("FlateDecode") };
        if let Some(info) = info {
            about.insert(b"Info".into(), Value::At(info));
        }
        if let Some(lock) = self.lock.as_ref().map(|l| Value::Dict(l.about().clone())) {
            let id = self.claim();
            self.put_plain(id, &lock, true)?;
            about.insert(b"Encrypt".into(), Value::At(id));
        }
        let own = self.claim();
        let at = self.at;
        self.places[own as usize] = Place::At(at);
        let mut table = Vec::with_capacity(self.places.len() * 11);
        for place in &self.places {
            let (kind, a, b) = match *place {
                Place::Nowhere => (0, 0, 0xFFFF),
                Place::At(at) => (1, at, 0),
                Place::In(pack, i) => (2, pack.into(), i),
            };
            table.push(kind);
            table.extend(a.to_be_bytes());
            table.extend(b.to_be_bytes());
        }
        about.insert(b"Size".into(), Value::Number(self.places.len() as f64));
        about.insert(b"W".into(), numbers([1.0, 8.0, 2.0]));
        self.stream(own, about, &squeeze(&table), true)?;
        self.bytes(format!("startxref\n{at}\n%%EOF\n").as_bytes())?;
        self.to.flush().map_err(|_| Refused::Room)
    }
}

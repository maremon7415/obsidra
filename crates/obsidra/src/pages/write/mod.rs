//! A new PDF out of the pages of others. Everything that the pages and the document need is copied over once, and nothing else:
//! what belonged only to a page that went is not in the file any more.

mod lock;
pub mod notes;
mod out;
pub mod value;

use super::pdf::{DEPTH, MOST, named};
use crate::dict;
use crate::thumbs::sandbox::Desk;
use anyhow::Context;
use hayro::hayro_syntax::object::{String as Said, Array, Dict, MaybeRef, Name, Object, ObjectIdentifier as Id, Stream};
use hayro::hayro_syntax::Pdf;
use lock::Lock;
use notes::{Edit, Fill};
use out::Out;
use obsidra_core::ops::Step;
use obsidra_core::{Cancel, archive, t};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use value::{Map, Value, name, numbers, words};

/// One page of the new file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Leaf {
    /// Which of the files.
    pub file: usize,
    pub page: usize,
    /// Quarters to the right, on top of what the page has.
    pub turn: u8,
    /// Which of the edits it has.
    pub edit: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    /// Each with its password. The first one goes on in the new file: its contents, its form and everything about it.
    pub files: Vec<(PathBuf, String)>,
    pub leaves: Vec<Leaf>,
    /// The files are equals: each gets this line in the contents.
    pub names: Vec<String>,
    pub edits: Vec<Edit>,
    /// Fields of the first file.
    pub fills: Vec<Fill>,
    /// What those look like, a page for each box.
    pub faces: Option<PathBuf>,
    /// Only to be looked at on the screen, so nobody has to allow it.
    pub screen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Broken = 2,
    Forbidden,
    /// A form that only one program in the world can fill in.
    Strange,
    Endless,
    Room,
}

impl Refused {
    pub fn from_code(code: Option<i32>) -> Self {
        [Self::Forbidden, Self::Strange, Self::Endless, Self::Room].into_iter().find(|r| code == Some(*r as i32)).unwrap_or(Self::Broken)
    }

    pub fn why(self) -> &'static str {
        match self {
            Refused::Broken => t!("Some of it can’t be read, and nothing should get lost."),
            Refused::Forbidden => t!("Its owner does not allow changes."),
            Refused::Strange => t!("It holds a form of a kind that only Adobe Reader understands."),
            Refused::Endless => t!("It would grow without end, so it is made to do harm."),
            Refused::Room => t!("It could not be written. Is there still room on the drive?"),
        }
    }
}

type Done<T> = Result<T, Refused>;

struct Source<'a> {
    pdf: &'a Pdf,
    /// What was copied, or is going to be.
    ids: HashMap<Id, u32>,
    /// Pages by their place in the file, and where they are now.
    leaves: Vec<Option<(u32, u8)>>,
    pages: HashMap<Id, usize>,
    /// Notes and fields of pages that went.
    gone: HashSet<Id>,
    /// Entries that are not as they were.
    over: HashMap<Id, Vec<(&'static str, Option<Value>)>>,
}

struct Maker<'a, W: Write> {
    out: Out<W>,
    files: Vec<Source<'a>>,
    next: VecDeque<(usize, Id, u32)>,
}

/// What stands behind a key of the trailer, which the reader keeps to itself.
fn behind(bytes: &[u8], key: &[u8]) -> Option<Id> {
    let mut found = None;
    for at in memchr_iter(bytes, key) {
        let rest = &bytes[at + key.len()..(at + key.len() + 40).min(bytes.len())];
        let mut parts = rest.split(|b| b.is_ascii_whitespace()).filter(|p| !p.is_empty());
        let mut number = || std::str::from_utf8(parts.next()?).ok()?.parse::<u32>().ok();
        if let (Some(id), Some(generation)) = (number(), number()) && parts.next().is_some_and(|p| p.first() == Some(&b'R')) {
            // The last one written counts.
            found = Some(Id::new(id, generation as i32));
        }
    }
    found
}

fn memchr_iter<'a>(bytes: &'a [u8], key: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let first = key[0];
    let mut at = 0;
    std::iter::from_fn(move || {
        while let Some(next) = bytes[at..].iter().position(|b| *b == first) {
            at += next + 1;
            if bytes[at - 1..].starts_with(key) {
                return Some(at - 1);
            }
        }
        None
    })
}

/// The rules of a file with a password: what its owner allows. None when it has none.
fn rules(pdf: &Pdf) -> Done<Option<i32>> {
    let bytes = pdf.data().as_ref();
    let Some(first) = memchr_iter(bytes, b"/Encrypt").find(|at| !bytes[at + 8..].starts_with(b"Metadata")) else { return Ok(None) };
    let rules = match behind(bytes, b"/Encrypt") {
        Some(id) => pdf.xref().get::<Dict>(id),
        None => hayro::hayro_syntax::object::FromBytes::from_bytes(bytes[first + 8..].trim_ascii_start()),
    };
    let allows = rules.filter(|r| r.contains_key(b"O".as_slice()) && r.contains_key(b"U".as_slice())).and_then(|r| r.get::<Object>(b"P".as_slice())?.into_number());
    // These words can also stand in a file without a password; then there are no rules behind them.
    Ok(allows.map(|n| n.as_i64() as i32))
}

/// What the owner of a file lets others do.
pub struct Allowed {
    /// Why its pages can’t be changed.
    pub pages: Option<Refused>,
    pub marks: bool,
    pub form: bool,
}

/// For the reader: whether this file can be changed, and if not, why.
pub fn allows(pdf: &Pdf) -> Allowed {
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id());
    if root.is_some_and(|r| r.get::<bool>(b"NeedsRendering".as_slice()) == Some(true)) {
        return Allowed { pages: Some(Refused::Strange), marks: false, form: false };
    }
    match rules(pdf) {
        Ok(rules) => {
            let may = |bits: i32| rules.is_none_or(|p| p & bits != 0);
            Allowed { pages: (!may(1 << 3)).then_some(Refused::Forbidden), marks: may(1 << 5), form: may(1 << 5 | 1 << 8) }
        }
        Err(why) => Allowed { pages: Some(why), marks: false, form: false },
    }
}

impl Plan {
    /// Makes the new file in a process of its own, for a thread that may wait. Over the first of its files, or as another one.
    pub fn save(&self, to: Option<&Path>, cancel: &Cancel) -> anyhow::Result<Vec<Step>> {
        let write = |part: &Path| -> anyhow::Result<()> {
            let desk = Desk::new().context(t!("There is no room to work in"))?;
            let out = std::fs::File::create_new(part)?;
            let files: Vec<&Path> = self.files.iter().map(|f| f.0.as_path()).chain(self.faces.as_deref()).collect();
            match desk.pour(&std::env::current_exe()?, &["--page-writer".into()], &files, &serde_json::to_vec(self)?, out, &|| cancel.is_cancelled()) {
                Some(0) => Ok(()),
                _ if cancel.is_cancelled() => anyhow::bail!(t!("Stopped.")),
                code => anyhow::bail!(Refused::from_code(code).why()),
            }
        };
        match to {
            None => archive::rewrite(&self.files[0].0, write),
            Some(to) => archive::write_new(to, write).map(|()| vec![]),
        }
    }
}

pub fn run() -> i32 {
    let made = std::thread::Builder::new().stack_size(128 << 20).spawn(|| {
        let plan: Plan = serde_json::from_reader(std::io::stdin().lock()).map_err(|_| Refused::Broken)?;
        make(&plan, std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock()))
    });
    match made.map(|t| t.join()) {
        Ok(Ok(Ok(()))) => 0,
        Ok(Ok(Err(why))) => why as i32,
        _ => Refused::Broken as i32,
    }
}

pub fn make(plan: &Plan, to: impl Write) -> Done<()> {
    let mut pdfs = vec![];
    let mut size = 0;
    let mut secret: Option<(&str, i32)> = None;
    let faces = plan.faces.clone().map(|f| (f, String::new()));
    for (path, password) in plan.files.iter().chain(&faces) {
        let bytes = super::worker::map(path).map_err(|_| Refused::Broken)?;
        size += AsRef::<[u8]>::as_ref(&*bytes).len() as u64;
        let pdf = Pdf::new_with_password(bytes, password).map_err(|_| Refused::Broken)?;
        // Pages that stay as they are, with marks or words on them, are less than a change.
        let same = plan.files.len() == 1 && plan.leaves.len() == pdf.pages().len() && plan.leaves.iter().enumerate().all(|(i, l)| (l.page, l.turn) == (i, 0));
        let allowed = allows(&pdf);
        let marked = plan.leaves.iter().any(|l| l.edit.is_some());
        let refused = match allowed.pages {
            Some(Refused::Forbidden) if plan.screen || (same && (allowed.marks || !marked) && (allowed.form || plan.fills.is_empty())) => None,
            why => why,
        };
        if let Some(why) = refused {
            return Err(why);
        }
        // One secret file among others makes all of it secret.
        if let Some(allows) = rules(&pdf)? && secret.is_none_or(|(p, _)| p.is_empty()) {
            secret = Some((password, allows));
        }
        pdfs.push(pdf);
    }
    let lock = secret.map(|(password, allows)| Lock::new(password, allows)).transpose().map_err(|_| Refused::Room)?;
    let source = |pdf: &'_ Pdf| {
        let pages = pdf.pages().iter().enumerate().filter_map(|(i, p)| Some((p.raw().obj_id()?, i))).collect();
        (vec![None; pdf.pages().len()], pages)
    };
    let mut files = vec![];
    for pdf in &pdfs {
        let (leaves, pages) = source(pdf);
        files.push(Source { pdf, ids: HashMap::new(), leaves, pages, gone: HashSet::new(), over: HashMap::new() });
    }
    // Unpacked streams stay packed, so an honest file hardly grows.
    Maker { out: Out::new(to, size * 4 + (64 << 20), lock)?, files, next: VecDeque::new() }.all(plan)
}

/// How a page is called: the style of its number, what stands before it, and the number.
type Label = (Option<Vec<u8>>, Vec<u8>, usize);

impl<'a, W: Write> Maker<'a, W> {
    fn all(mut self, plan: &Plan) -> Done<()> {
        if plan.leaves.is_empty() || self.files.is_empty() {
            return Err(Refused::Broken);
        }
        let mut ids = vec![];
        for leaf in &plan.leaves {
            let spot = self.files.get_mut(leaf.file).and_then(|f| f.leaves.get_mut(leaf.page)).filter(|s| s.is_none()).ok_or(Refused::Broken)?;
            let id = self.out.claim();
            *spot = Some((id, leaf.turn));
            ids.push(id);
        }
        for file in 0..self.files.len() {
            self.forget(file);
        }
        let edits: Vec<Option<&Edit>> = plan.leaves.iter().map(|l| l.edit.map(|e| plan.edits.get(e).ok_or(Refused::Broken)).transpose()).collect::<Done<_>>()?;
        for (leaf, edit) in plan.leaves.iter().zip(&edits) {
            if let Some(edit) = edit {
                self.drop_notes(leaf.file, leaf.page, edit);
            }
        }
        self.fill(&plan.fills, plan.faces.as_ref().map(|_| plan.files.len()))?;
        let joined = !plan.names.is_empty();
        let (root, tree) = (self.out.claim(), self.out.claim());
        let form = self.form(!plan.fills.is_empty())?;
        for ((leaf, id), edit) in plan.leaves.iter().zip(&ids).zip(&edits) {
            self.page(leaf, *id, tree, *edit)?;
        }
        let mut catalog = self.catalog(joined)?;
        catalog.insert(b"Type".into(), name("Catalog"));
        catalog.insert(b"Pages".into(), Value::At(tree));
        let count = Value::Number(ids.len() as f64);
        self.out.put(tree, &Value::Dict(dict! { "Type": name("Pages"), "Kids": Value::List(ids.iter().map(|i| Value::At(*i)).collect()), "Count": count }))?;
        if let Some(form) = form {
            catalog.insert(b"AcroForm".into(), form);
        }
        if let Some(contents) = if joined { self.contents_of_all(plan)? } else { self.contents()? } {
            catalog.insert(b"Outlines".into(), Value::At(contents));
        }
        if !joined && let Some(labels) = self.labels(plan) {
            catalog.insert(b"PageLabels".into(), labels);
        }
        let info = if joined { None } else { self.info()? };
        while let Some((file, id, to)) = self.next.pop_front() {
            self.copy(file, id, to)?;
        }
        self.out.finish(root, &Value::Dict(catalog), info)
    }

    fn root(&self, file: usize) -> Option<Dict<'a>> {
        let xref = self.files[file].pdf.xref();
        xref.get::<Dict>(xref.root_id())
    }

    fn get(&self, file: usize, id: Id) -> Option<Object<'a>> {
        self.files[file].pdf.xref().get::<Object>(id)
    }

    /// The number a thing has now; asks for it to be copied when it is new.
    fn at(&mut self, file: usize, id: Id) -> Value {
        let source = &mut self.files[file];
        if source.gone.contains(&id) {
            return Value::Null;
        }
        if let Some(page) = source.pages.get(&id) {
            return source.leaves[*page].map_or(Value::Null, |(id, _)| Value::At(id));
        }
        if let Some(known) = source.ids.get(&id) {
            return Value::At(*known);
        }
        let new = self.out.claim();
        source.ids.insert(id, new);
        self.next.push_back((file, id, new));
        Value::At(new)
    }

    fn part(&mut self, file: usize, part: MaybeRef<Object<'a>>, depth: usize) -> Done<Value> {
        match part {
            MaybeRef::Ref(at) => Ok(self.at(file, at.into())),
            MaybeRef::NotRef(object) => self.value(file, object, depth + 1),
        }
    }

    fn value(&mut self, file: usize, object: Object<'a>, depth: usize) -> Done<Value> {
        if depth > 200 {
            return Err(Refused::Broken);
        }
        Ok(match object {
            Object::Null(_) => Value::Null,
            Object::Boolean(b) => Value::Bool(b),
            Object::Number(n) => Value::Number(n.as_f64()),
            Object::String(s) => Value::Text(s.to_vec()),
            Object::Name(n) => Value::Name(n.to_vec()),
            Object::Array(list) => {
                let mut out = vec![];
                for part in list.raw_iter() {
                    // A page that went leaves a hole, for what comes after it has its place; notes and fields just go.
                    if part.as_obj_ref().is_some_and(|r| self.files[file].gone.contains(&r.into())) {
                        continue;
                    }
                    out.push(self.part(file, part, depth)?);
                }
                Value::List(out)
            }
            Object::Dict(d) => Value::Dict(self.map(file, &d, depth)?),
            Object::Stream(_) => return Err(Refused::Broken),
        })
    }

    fn map(&mut self, file: usize, dict: &Dict<'a>, depth: usize) -> Done<Map> {
        let mut out = Map::new();
        for (key, part) in dict.entries() {
            if file > 0 {
                // The order for reading aloud and the names of places are those of the first file.
                if matches!(&*key, b"StructParents" | b"StructParent") {
                    continue;
                }
                let place = &*key == b"Dest" || (&*key == b"D" && dict.get::<Name>(b"S".as_slice()).as_deref() == Some(b"GoTo"));
                if place && let Some(list) = self.place(file, dict.get::<Object>(&*key), 0) {
                    out.insert(key.to_vec(), self.value(file, Object::Array(list), depth + 1)?);
                    continue;
                }
            }
            out.insert(key.to_vec(), self.part(file, part, depth)?);
        }
        Ok(out)
    }

    fn copy(&mut self, file: usize, id: Id, to: u32) -> Done<()> {
        let Some(object) = self.get(file, id) else { return self.out.put(to, &Value::Null) };
        let over = self.files[file].over.remove(&id).unwrap_or_default();
        let lay = |mut map: Map| {
            for (key, value) in over {
                match value {
                    Some(value) => map.insert(key.into(), value),
                    None => map.remove(key.as_bytes()),
                };
            }
            map
        };
        match object {
            Object::Stream(stream) => {
                let data = stream.raw_data();
                let mut about = lay(self.map(file, stream.dict(), 0)?);
                if data.is_empty() && stream.dict().get::<Object>(b"Length".as_slice()).and_then(Object::into_f32).is_some_and(|n| n > 0.0) {
                    return Err(Refused::Broken);
                }
                open_filters(&mut about, &stream);
                self.out.put_stream(to, about, &data)
            }
            Object::Dict(dict) => {
                let kind = dict.get::<Name>(b"Type".as_slice());
                // What describes a page that went, goes with it; so do the branches of the old tree.
                let page = dict.get_ref(b"Pg".as_slice()).and_then(|r| self.files[file].pages.get(&r.into()).copied());
                if kind.as_deref() == Some(b"Pages") || page.is_some_and(|p| self.files[file].leaves[p].is_none()) {
                    return self.out.put(to, &Value::Null);
                }
                let map = lay(self.map(file, &dict, 0)?);
                self.out.put(to, &Value::Dict(map))
            }
            other => {
                let value = self.value(file, other, 0)?;
                self.out.put(to, &value)
            }
        }
    }

    // ---- pages

    fn page(&mut self, leaf: &Leaf, id: u32, tree: u32, edit: Option<&Edit>) -> Done<()> {
        let pdf = self.files[leaf.file].pdf;
        let page = &pdf.pages()[leaf.page];
        let raw = page.raw().clone();
        let mut map = self.map(leaf.file, &raw, 0)?;
        let over = raw.obj_id().and_then(|i| self.files[leaf.file].over.remove(&i)).unwrap_or_default();
        for (key, value) in over {
            match value {
                Some(value) => map.insert(key.into(), value),
                None => map.remove(key.as_bytes()),
            };
        }
        if let Some(edit) = edit {
            map.insert(b"Annots".into(), self.notes(leaf.file, page, id, edit)?);
        }
        map.insert(b"Type".into(), name("Page"));
        map.insert(b"Parent".into(), Value::At(tree));
        // What the branches above said about it, it says itself now.
        for (key, area) in [("MediaBox", page.media_box()), ("CropBox", page.crop_box())] {
            map.insert(key.into(), numbers([area.x0, area.y0, area.x1, area.y1]));
        }
        if !raw.contains_key(b"Resources".as_slice()) {
            let above = self.above(&raw, b"Resources");
            let resources = above.map(|part| self.part(leaf.file, part, 0)).transpose()?.unwrap_or(Value::Dict(Map::new()));
            map.insert(b"Resources".into(), resources);
        }
        let turned = page.rotation() as u8 + leaf.turn;
        map.remove(&b"Rotate"[..]);
        if !turned.is_multiple_of(4) {
            map.insert(b"Rotate".into(), Value::Number(f64::from(turned % 4) * 90.0));
        }
        self.out.put(id, &Value::Dict(map))
    }

    /// An entry from the branches above a page.
    fn above(&self, page: &Dict<'a>, key: &[u8]) -> Option<MaybeRef<Object<'a>>> {
        let mut branch = page.get::<Dict>(b"Parent".as_slice())?;
        for _ in 0..DEPTH * 2 {
            if let Some(found) = branch.get_raw::<Object>(key) {
                return Some(found);
            }
            branch = branch.get::<Dict>(b"Parent".as_slice())?;
        }
        None
    }

    /// Marks the notes of pages that go, and the fields that were only on those.
    fn forget(&mut self, file: usize) {
        let pdf = self.files[file].pdf;
        let mut gone = HashSet::new();
        for (page, _) in pdf.pages().iter().zip(&self.files[file].leaves).filter(|(_, l)| l.is_none()) {
            if let Some(notes) = page.raw().get::<Array>(b"Annots".as_slice()) {
                gone.extend(notes.raw_iter().filter_map(|n| n.as_obj_ref()).map(Id::from));
            }
        }
        // One note can lie on two pages.
        for (page, _) in pdf.pages().iter().zip(&self.files[file].leaves).filter(|(_, l)| l.is_some()) {
            if let Some(notes) = page.raw().get::<Array>(b"Annots".as_slice()).filter(|_| !gone.is_empty()) {
                notes.raw_iter().filter_map(|n| n.as_obj_ref()).for_each(|n| _ = gone.remove(&n.into()));
            }
        }
        self.files[file].gone = gone;
        if self.files[file].gone.is_empty() {
            return;
        }
        let mut seen = HashSet::new();
        for field in self.fields(file) {
            self.lives(file, field, &mut seen, 0);
        }
    }

    fn fields(&self, file: usize) -> Vec<Id> {
        let form = self.root(file).and_then(|r| r.get::<Dict>(b"AcroForm".as_slice()));
        form.and_then(|f| f.get::<Array>(b"Fields".as_slice())).map(|f| f.raw_iter().filter_map(|r| r.as_obj_ref()).map(Id::from).take(MOST * 5).collect()).unwrap_or_default()
    }

    fn lives(&mut self, file: usize, field: Id, seen: &mut HashSet<Id>, depth: usize) -> bool {
        if self.files[file].gone.contains(&field) {
            return false;
        }
        if depth > DEPTH || !seen.insert(field) {
            return true;
        }
        let kids: Vec<Id> = self.files[file].pdf.xref().get::<Dict>(field).and_then(|d| d.get::<Array>(b"Kids".as_slice())).map(|k| k.raw_iter().filter_map(|r| r.as_obj_ref()).map(Id::from).collect()).unwrap_or_default();
        if kids.is_empty() {
            return true;
        }
        let alive = kids.into_iter().filter(|k| self.lives(file, *k, seen, depth + 1)).count() > 0;
        if !alive {
            self.files[file].gone.insert(field);
        }
        alive
    }

    // ---- the document

    fn catalog(&mut self, joined: bool) -> Done<Map> {
        let mut out = Map::new();
        if !joined && let Some(root) = self.root(0) {
            for (key, part) in root.entries() {
                let skip = match &*key {
                    b"Pages" | b"Outlines" | b"PageLabels" | b"AcroForm" | b"OCProperties" | b"Perms" | b"Version" => true,
                    b"OpenAction" => match root.get::<Object>(b"OpenAction".as_slice()) {
                        Some(Object::Dict(d)) => self.is_lost(0, &d),
                        other => self.place(0, other, 0).is_some_and(|p| self.leads_nowhere(0, &p)),
                    },
                    _ => false,
                };
                if !skip {
                    out.insert(key.to_vec(), self.part(0, part, 0)?);
                }
            }
        }
        // Layers: each file says which of its own begin hidden.
        let mut all: [Vec<Value>; 4] = Default::default();
        let mut only = None;
        for file in 0..self.files.len() {
            let Some(layers) = self.root(file).and_then(|r| r.get::<Dict>(b"OCProperties".as_slice())) else { continue };
            let plain = layers.get::<Dict>(b"D".as_slice()).unwrap_or_default();
            for (list, from, key) in [(0, &layers, "OCGs"), (1, &plain, "OFF"), (2, &plain, "Order"), (3, &plain, "Locked")] {
                if let Some(found) = from.get::<Object>(key.as_bytes()) && let Value::List(found) = self.value(file, found, 0)? {
                    all[list].extend(found);
                }
            }
            // Those of one file go over as they are.
            only = Some(if only.is_none() { self.map(file, &layers, 0)? } else { Map::new() });
        }
        match only {
            Some(layers) if !layers.is_empty() => _ = out.insert(b"OCProperties".into(), Value::Dict(layers)),
            Some(_) => {
                let [groups, off, order, locked] = all.map(Value::List);
                out.insert(b"OCProperties".into(), Value::Dict(dict! { "OCGs": groups, "D": Value::Dict(dict! { "OFF": off, "Order": order, "Locked": locked }) }));
            }
            None => {}
        }
        Ok(out)
    }

    /// The form of the first file, with the fields that came along with other pages.
    fn form(&mut self, filled: bool) -> Done<Option<Value>> {
        let mut form: Option<Map> = None;
        let (mut fields, mut taken) = (vec![], HashSet::new());
        for file in 0..self.files.len() {
            let Some(own) = self.root(file).and_then(|r| r.get::<Dict>(b"AcroForm".as_slice())) else { continue };
            for field in self.fields(file) {
                if self.files[file].gone.contains(&field) {
                    continue;
                }
                let called = self.files[file].pdf.xref().get::<Dict>(field).and_then(|d| d.get::<Said>(b"T".as_slice())).map(|t| t.to_vec()).unwrap_or_default();
                // Two fields of one name are one field.
                let mut free = called.clone();
                let mut n = 2;
                while file > 0 && taken.contains(&free) {
                    free = [&called[..], &match called.starts_with(&[0xFE, 0xFF]) {
                        true => format!(" {n}").encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>(),
                        false => format!(" {n}").into_bytes(),
                    }].concat();
                    n += 1;
                }
                if free != called {
                    self.files[file].over.entry(field).or_default().push(("T", Some(Value::Text(free.clone()))));
                }
                taken.insert(free);
                fields.push(self.at(file, field));
            }
            let mut map = Map::new();
            for (key, part) in own.entries().filter(|(k, _)| &**k != b"Fields") {
                // Fonts are looked up here by name, so they have to be at hand.
                let part = if &*key == b"DR" { own.get::<Dict>(b"DR".as_slice()).map(|d| self.resources(file, &d)).transpose()?.map(Value::Dict) } else { None }.map_or_else(|| self.part(file, part, 0), Ok)?;
                map.insert(key.to_vec(), part);
            }
            match &mut form {
                None => form = Some(map),
                Some(form) => merge(form, map, 3),
            }
        }
        if fields.is_empty() {
            return Ok(None);
        }
        Ok(form.map(|mut form| {
            form.insert(b"Fields".into(), Value::List(fields));
            // It holds the same form once more, in another language, and would be the old one.
            if filled || self.files.len() > 1 || self.files[0].leaves.iter().any(Option::is_none) {
                form.remove(&b"XFA"[..]);
            }
            Value::Dict(form)
        }))
    }

    /// Two levels of a dictionary, with nothing behind references.
    fn resources(&mut self, file: usize, dict: &Dict<'a>) -> Done<Map> {
        let mut out = Map::new();
        for (key, part) in dict.entries() {
            let part = match dict.get::<Dict>(&*key) {
                Some(inner) => Value::Dict(self.map(file, &inner, 0)?),
                None => self.part(file, part, 0)?,
            };
            out.insert(key.to_vec(), part);
        }
        Ok(out)
    }

    fn info(&mut self) -> Done<Option<u32>> {
        let Some(id) = behind(self.files[0].pdf.data().as_ref(), b"/Info") else { return Ok(None) };
        let Some(Object::Dict(about)) = self.get(0, id) else { return Ok(None) };
        let map = self.map(0, &about, 0)?;
        let id = self.out.claim();
        self.out.put(id, &Value::Dict(map))?;
        Ok(Some(id))
    }

    // ---- places

    /// Where something leads, as the list with the page in front.
    fn place(&self, file: usize, to: Option<Object<'a>>, depth: usize) -> Option<Array<'a>> {
        if depth > 4 {
            return None;
        }
        match to? {
            Object::Array(list) => Some(list),
            Object::Dict(d) => self.place(file, d.get::<Object>(b"D".as_slice()), depth + 1),
            Object::Name(called) => self.place(file, self.root(file)?.get::<Dict>(b"Dests".as_slice())?.get::<Object>(&*called), depth + 1),
            Object::String(called) => {
                let names = self.root(file)?.get::<Dict>(b"Names".as_slice())?.get::<Dict>(b"Dests".as_slice())?;
                self.place(file, named(&names, called.as_bytes(), 0), depth + 1)
            }
            _ => None,
        }
    }

    fn leads_nowhere(&self, file: usize, place: &Array<'a>) -> bool {
        let page = place.raw_iter().next().and_then(|p| p.as_obj_ref()).and_then(|r| self.files[file].pages.get(&r.into()));
        page.is_some_and(|p| self.files[file].leaves[*p].is_none())
    }

    /// Whether a link or a line of the contents leads to a page that went.
    fn is_lost(&self, file: usize, of: &Dict<'a>) -> bool {
        let to = of.get::<Object>(b"Dest".as_slice()).or_else(|| {
            let action = of.get::<Dict>(b"A".as_slice()).unwrap_or_else(|| of.clone());
            action.get::<Name>(b"S".as_slice()).filter(|s| &**s == b"GoTo")?;
            action.get::<Object>(b"D".as_slice())
        });
        self.place(file, to, 0).is_some_and(|p| self.leads_nowhere(file, &p))
    }

    // ---- contents

    fn contents(&mut self) -> Done<Option<u32>> {
        let id = self.out.claim();
        let mut left = MOST * 5;
        let Some((first, last, count)) = self.branch(0, id, 0, &mut left)? else { return Ok(None) };
        let mut top = Map::new();
        if let Some(old) = self.root(0).and_then(|r| r.get::<Dict>(b"Outlines".as_slice())) {
            for (key, part) in old.entries().filter(|(k, _)| !matches!(&**k, b"First" | b"Last" | b"Count")) {
                top.insert(key.to_vec(), self.part(0, part, 0)?);
            }
        }
        top.extend(dict! { "First": Value::At(first), "Last": Value::At(last), "Count": Value::Number(count as f64) });
        self.out.put(id, &Value::Dict(top))?;
        Ok(Some(id))
    }

    /// The contents of a whole file below a line that stands already.
    fn branch(&mut self, file: usize, parent: u32, depth: usize, left: &mut usize) -> Done<Option<(u32, u32, usize)>> {
        let first = self.root(file).and_then(|r| r.get::<Dict>(b"Outlines".as_slice())).and_then(|o| o.get::<Dict>(b"First".as_slice()));
        match first {
            Some(first) => self.lines(file, first, parent, depth, left),
            None => Ok(None),
        }
    }

    /// Lines that lead to pages which went are left out, unless there is something below them.
    fn lines(&mut self, file: usize, first: Dict<'a>, parent: u32, depth: usize, left: &mut usize) -> Done<Option<(u32, u32, usize)>> {
        let (mut rows, mut count) = (vec![], 0);
        let mut next = Some(first);
        while let Some(line) = next {
            if *left == 0 || depth > DEPTH {
                break;
            }
            *left -= 1;
            next = line.get::<Dict>(b"Next".as_slice());
            let id = self.out.claim();
            let below = match line.get::<Dict>(b"First".as_slice()) {
                Some(first) => self.lines(file, first, id, depth + 1, left)?,
                None => None,
            };
            let lost = self.is_lost(file, &line);
            if lost && below.is_none() {
                continue;
            }
            let mut map = Map::new();
            for (key, part) in line.entries() {
                let skip = matches!(&*key, b"Parent" | b"Prev" | b"Next" | b"First" | b"Last" | b"Count" | b"SE") || (lost && matches!(&*key, b"Dest" | b"A"));
                if skip {
                    continue;
                }
                let place = if file > 0 && &*key == b"Dest" { self.place(file, line.get::<Object>(b"Dest".as_slice()), 0) } else { None };
                let value = match place {
                    Some(list) => self.value(file, Object::Array(list), 0)?,
                    None => self.part(file, part, 0)?,
                };
                map.insert(key.to_vec(), value);
            }
            map.insert(b"Parent".into(), Value::At(parent));
            count += 1;
            if let Some((first, last, inside)) = below {
                let closed = line.get::<Object>(b"Count".as_slice()).and_then(Object::into_f32).is_none_or(|n| n < 0.0);
                map.extend(dict! { "First": Value::At(first), "Last": Value::At(last), "Count": Value::Number(if closed { -(inside as f64) } else { inside as f64 }) });
                if !closed {
                    count += inside;
                }
            }
            rows.push((id, map));
        }
        self.chain(rows).map(|ends| ends.map(|(first, last)| (first, last, count)))
    }

    /// Writes lines one after the other.
    fn chain(&mut self, rows: Vec<(u32, Map)>) -> Done<Option<(u32, u32)>> {
        let ids: Vec<u32> = rows.iter().map(|r| r.0).collect();
        for (i, (id, mut map)) in rows.into_iter().enumerate() {
            if let Some(before) = i.checked_sub(1) {
                map.insert(b"Prev".into(), Value::At(ids[before]));
            }
            if let Some(after) = ids.get(i + 1) {
                map.insert(b"Next".into(), Value::At(*after));
            }
            self.out.put(id, &Value::Dict(map))?;
        }
        Ok(ids.first().copied().zip(ids.last().copied()))
    }

    /// A line for each file, and its own contents below.
    fn contents_of_all(&mut self, plan: &Plan) -> Done<Option<u32>> {
        let top = self.out.claim();
        let mut left = MOST * 5;
        let mut rows = vec![];
        for (file, title) in plan.names.iter().enumerate() {
            let Some(page) = plan.leaves.iter().find(|l| l.file == file).and_then(|l| self.files[file].leaves[l.page]) else { continue };
            let id = self.out.claim();
            let mut map = dict! { "Title": words(title), "Parent": Value::At(top), "Dest": Value::List(vec![Value::At(page.0), name("Fit")]) };
            if let Some((first, last, count)) = self.branch(file, id, 1, &mut left)? {
                map.extend(dict! { "First": Value::At(first), "Last": Value::At(last), "Count": Value::Number(-(count as f64)) });
            }
            rows.push((id, map));
        }
        let count = rows.len() as f64;
        let Some((first, last)) = self.chain(rows)? else { return Ok(None) };
        self.out.put(top, &Value::Dict(dict! { "Type": name("Outlines"), "First": Value::At(first), "Last": Value::At(last), "Count": Value::Number(count) }))?;
        Ok(Some(top))
    }

    // ---- what pages are called

    /// Pages keep the number that is printed on them; those that came in between count on.
    fn labels(&self, plan: &Plan) -> Option<Value> {
        let tree = self.root(0)?.get::<Dict>(b"PageLabels".as_slice())?;
        let mut runs = vec![];
        super::pdf::numbers(&tree, &mut runs, 0);
        runs.sort_by_key(|(from, _)| *from);
        let label = |page: usize| -> Label {
            let Some((from, how)) = runs.iter().rev().find(|(from, _)| *from <= page) else { return (Some(b"D".into()), vec![], page + 1) };
            let start = how.get::<i32>(b"St".as_slice()).unwrap_or(1).max(1) as usize;
            (how.get::<Name>(b"S".as_slice()).map(|s| s.to_vec()), how.get::<Said>(b"P".as_slice()).map(|p| p.to_vec()).unwrap_or_default(), start + page - from)
        };
        let mut out = vec![];
        let mut last: Option<Label> = None;
        for (at, leaf) in plan.leaves.iter().enumerate() {
            let on = last.clone().map(|(style, before, n)| (style, before, n + 1));
            let own = if leaf.file == 0 { label(leaf.page) } else { on.clone().unwrap_or((Some(b"D".into()), vec![], 1)) };
            if on.as_ref() != Some(&own) {
                let mut map = Map::new();
                if let Some(style) = &own.0 {
                    map.insert(b"S".into(), Value::Name(style.clone()));
                }
                if !own.1.is_empty() {
                    map.insert(b"P".into(), Value::Text(own.1.clone()));
                }
                map.insert(b"St".into(), Value::Number(own.2 as f64));
                out.extend([Value::Number(at as f64), Value::Dict(map)]);
            }
            last = Some(own);
        }
        Some(Value::Dict(dict! { "Nums": Value::List(out) }))
    }
}

/// Adds what is missing.
fn merge(into: &mut Map, from: Map, depth: usize) {
    for (key, value) in from {
        match (into.get_mut(&key), value) {
            (None, value) => _ = into.insert(key, value),
            (Some(Value::Dict(old)), Value::Dict(new)) if depth > 0 => merge(old, new, depth - 1),
            _ => {}
        }
    }
}

/// What is copied is not locked any more, so its list of filters must not say so.
fn open_filters(about: &mut Map, stream: &Stream) {
    let Some(filters) = stream.dict().get::<Array>(b"Filter".as_slice()) else {
        if matches!(about.get(&b"Filter"[..]), Some(Value::Name(n)) if n == b"Crypt") {
            about.remove(&b"Filter"[..]);
            about.remove(&b"DecodeParms"[..]);
        }
        return;
    };
    let Some(at) = filters.iter::<Name>().position(|n| &*n == b"Crypt") else { return };
    for key in ["Filter", "DecodeParms"] {
        if let Some(Value::List(list)) = about.get_mut(key.as_bytes()) && at < list.len() {
            list.remove(at);
        }
    }
}

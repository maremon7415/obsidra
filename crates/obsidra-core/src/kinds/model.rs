//! 3D models: the triangles of STL, OBJ, PLY, 3MF and glTF files, and in `solid` a picture of them. Up is always Z.

pub mod solid;

use crate::covers;
use crate::doc::{Read, Trouble};
use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

pub const ENDS: &[&str] = &["stl", "obj", "ply", "3mf", "glb", "gltf"];

const MOST: u64 = 1 << 30;
const TRIANGLES: usize = 12_000_000;

type Point = [f32; 3];

#[derive(Default)]
pub struct Model {
    points: Vec<Point>,
    faces: Vec<[u32; 3]>,
    /// For each corner of each face, as parts of 32767.
    normals: Vec<[[i16; 3]; 3]>,
    /// Width, depth and height.
    pub size: Point,
    /// Only some formats say what they measure in.
    pub unit: Option<&'static str>,
    middle: Point,
    /// Of a ball around all of it.
    reach: f32,
    /// The same with far fewer triangles, for while it moves.
    rough: Option<Box<Model>>,
}

impl Model {
    pub fn triangles(&self) -> usize {
        self.faces.len()
    }

    /// What to draw while it turns: a few pixels off where there are too many triangles for sixty pictures in a second.
    pub fn moving(&self, view: &solid::View) -> &Model {
        self.rough.as_deref().filter(|_| view.zoom < 2.5).unwrap_or(self)
    }
}

pub fn read(path: &Path) -> Read<Model> {
    let ending = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let all = super::head(path, MOST + 1)?;
    if all.is_empty() {
        return Err(Trouble::Empty);
    }
    if all.len() as u64 > MOST {
        return Err(Trouble::TooLarge);
    }
    let mut out = Model::default();
    let read = match ending.as_str() {
        "stl" => stl(&all, &mut out),
        "obj" => obj(&all, &mut out),
        "ply" => ply(&all, &mut out),
        "3mf" => { drop(all); threemf(path, &mut out) }
        _ => gltf(path, &all, &mut out),
    };
    read.ok_or(Trouble::Damaged)?;
    out.finish()
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(a: Point) -> Point {
    let len = dot(a, a).sqrt();
    if len > 0.0 { a.map(|v| v / len) } else { [0.0, 0.0, 1.0] }
}

impl Model {
    fn finish(mut self) -> Read<Model> {
        let points = &self.points;
        self.faces.retain(|f| f.iter().all(|i| points.get(*i as usize).is_some_and(|p| p.iter().all(|v| v.is_finite() && v.abs() < 1e15))) && f[0] != f[1] && f[1] != f[2] && f[0] != f[2]);
        if self.faces.is_empty() {
            return Err(Trouble::Empty);
        }
        let none = ([f32::MAX; 3], [f32::MIN; 3]);
        let join = |a: (Point, Point), b: (Point, Point)| (std::array::from_fn(|k| a.0[k].min(b.0[k])), std::array::from_fn(|k| a.1[k].max(b.1[k])));
        // Points that no face uses don't count.
        let (low, high) = self.faces.par_iter().fold(|| none, |b, f| f.iter().fold(b, |b, i| join(b, (points[*i as usize], points[*i as usize])))).reduce(|| none, join);
        self.size = sub(high, low);
        self.middle = std::array::from_fn(|k| low[k] + self.size[k] / 2.0);
        self.reach = (dot(self.size, self.size).sqrt() / 2.0).max(1e-12);
        self.weld();
        self.smooth();
        if self.faces.len() > 250_000 {
            self.rough = Some(Box::new(self.rougher()));
        }
        Ok(self)
    }

    /// All points in one small box become one.
    fn rougher(&self) -> Model {
        let side = self.reach / 90.0;
        let mut boxes: HashMap<[i16; 3], u32> = HashMap::new();
        let mut points: Vec<(Point, f32)> = vec![];
        let new: Vec<u32> = self.points.iter().map(|p| {
            let at = std::array::from_fn(|k| ((p[k] - self.middle[k]) / side) as i16);
            let i = *boxes.entry(at).or_insert_with(|| { points.push(([0.0; 3], 0.0)); points.len() as u32 - 1 });
            let sum = &mut points[i as usize];
            (0..3).for_each(|k| sum.0[k] += p[k] - self.middle[k]);
            sum.1 += 1.0;
            i
        }).collect();
        let kept = self.faces.iter().zip(&self.normals).map(|(f, n)| (f.map(|i| new[i as usize]), *n)).filter(|(f, _)| f[0] != f[1] && f[1] != f[2] && f[0] != f[2]);
        let (faces, normals) = kept.unzip();
        let points = points.iter().map(|(p, n)| std::array::from_fn(|k| p[k] / n + self.middle[k])).collect();
        Model { points, faces, normals, size: self.size, unit: self.unit, middle: self.middle, reach: self.reach, rough: None }
    }

    /// Corners at the same place become one point, so that light can flow over the edges between faces.
    fn weld(&mut self) {
        let mask = (self.points.len() * 2).next_power_of_two() - 1;
        let mut table = vec![u32::MAX; mask + 1];
        let mut points: Vec<Point> = vec![];
        let new: Vec<u32> = self.points.iter().map(|p| {
            // Zero has two signs.
            let bits = p.map(|v| (v + 0.0).to_bits());
            let mut at = bits.iter().fold(0u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29)) as usize & mask;
            loop {
                match table[at] {
                    u32::MAX => {
                        table[at] = points.len() as u32;
                        points.push(p.map(|v| v + 0.0));
                        return table[at];
                    }
                    i if points[i as usize].map(f32::to_bits) == bits => return i,
                    _ => at = (at + 1) & mask,
                }
            }
        }).collect();
        self.points = points;
        self.faces.par_iter_mut().for_each(|f| *f = f.map(|i| new[i as usize]));
        self.faces.retain(|f| f[0] != f[1] && f[1] != f[2] && f[0] != f[2]);
    }

    /// Round where faces meet at a small angle, sharp where they don't.
    fn smooth(&mut self) {
        const ROUND: f32 = 0.8;
        let (points, faces) = (&self.points, &self.faces);
        let flat: Vec<Point> = faces.par_iter().map(|f| {
            let [a, b, c] = f.map(|i| points[i as usize]);
            // Scaled first: the area of a tiny face would be nothing.
            let k = 1.0 / self.reach;
            cross(sub(b, a).map(|v| v * k), sub(c, a).map(|v| v * k))
        }).collect();
        let mut start = vec![0u32; points.len() + 1];
        faces.iter().flatten().for_each(|i| start[*i as usize + 1] += 1);
        (1..start.len()).for_each(|i| start[i] += start[i - 1]);
        let mut next = start.clone();
        let mut around = vec![0u32; faces.len() * 3];
        for (n, face) in faces.iter().enumerate() {
            for i in face {
                around[next[*i as usize] as usize] = n as u32;
                next[*i as usize] += 1;
            }
        }
        self.normals = faces.par_iter().enumerate().map(|(n, face)| {
            let own = unit(flat[n]);
            face.map(|i| {
                let near = &around[start[i as usize] as usize..start[i as usize + 1] as usize];
                // The tip of a cone with many thousand sides is no reason to wait.
                let sum = near.iter().take(64).fold(flat[n].map(|v| v * 1e-3), |sum, f| {
                    let one = flat[*f as usize];
                    if dot(unit(one), own) > ROUND { std::array::from_fn(|k| sum[k] + one[k]) } else { sum }
                });
                unit(sum).map(|v| (v * 32767.0) as i16)
            })
        }).collect();
    }

    fn face(&mut self, face: [u32; 3]) -> Option<()> {
        (self.faces.len() < TRIANGLES).then(|| self.faces.push(face))
    }

    /// A face with any number of corners.
    fn fan(&mut self, corners: &[u32]) -> Option<()> {
        corners.windows(2).skip(1).try_for_each(|w| self.face([corners[0], w[0], w[1]]))
    }
}

fn f32_at(bytes: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn lines(all: &[u8]) -> impl Iterator<Item = &str> {
    all.split(|b| *b == b'\n').filter_map(|l| std::str::from_utf8(l).ok())
}

// ---- STL

fn stl(all: &[u8], out: &mut Model) -> Option<()> {
    let count = u32_at(all, 80).unwrap_or(0) as usize;
    let whole = count.checked_mul(50).is_some_and(|n| n + 84 <= all.len());
    // Binary files may begin with "solid" as well, so the length decides.
    if !all.trim_ascii_start().starts_with(b"solid") || whole && count > 0 {
        let faces = all.get(84..)?.as_chunks::<50>().0;
        let faces = &faces[..faces.len().min(count)];
        if faces.len() > TRIANGLES {
            return None;
        }
        out.points = faces.par_iter().flat_map_iter(|f| (0..3).map(|c| std::array::from_fn(|k| f32_at(f, 12 + c * 12 + k * 4).unwrap_or(0.0)))).collect();
    } else {
        for line in lines(all) {
            if let Some(rest) = line.trim_start().strip_prefix("vertex") {
                let mut n = rest.split_ascii_whitespace().map_while(|v| v.parse().ok());
                out.points.push([n.next()?, n.next()?, n.next()?]);
            }
            if out.points.len() > TRIANGLES * 3 {
                return None;
            }
        }
    }
    out.faces = (0..out.points.len() as u32 / 3).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect();
    Some(())
}

// ---- OBJ

fn obj(all: &[u8], out: &mut Model) -> Option<()> {
    let mut corners = vec![];
    let mut words = 0;
    for line in lines(all) {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("v ") {
            let mut n = rest.split_ascii_whitespace().map_while(|v| v.parse::<f32>().ok());
            let (x, y, z) = (n.next()?, n.next()?, n.next()?);
            // Up is Y in nearly all of them.
            out.points.push([x, -z, y]);
        } else if let Some(rest) = line.strip_prefix("f ") {
            corners.clear();
            for corner in rest.split_ascii_whitespace() {
                let i: i64 = corner.split('/').next()?.parse().ok()?;
                let i = if i < 0 { out.points.len() as i64 + i } else { i - 1 };
                corners.push(u32::try_from(i).ok()?);
            }
            out.fan(&corners)?;
        } else if !line.is_empty() && !line.starts_with('#') {
            // What a compiler makes has the same ending.
            words += usize::from(!line.starts_with(|c: char| c.is_ascii_alphabetic()));
            if words > 1000 && out.points.is_empty() {
                return None;
            }
        }
    }
    Some(())
}

// ---- PLY

enum Field {
    One(usize, usize),
    /// How the length and how each entry is written.
    Many(usize, usize, usize),
}

/// Which type of number, and how many bytes it has.
const TYPES: [(&str, &str, usize); 8] = [("char", "int8", 1), ("uchar", "uint8", 1), ("short", "int16", 2), ("ushort", "uint16", 2), ("int", "int32", 4), ("uint", "uint32", 4), ("float", "float32", 4), ("double", "float64", 8)];

fn ply(all: &[u8], out: &mut Model) -> Option<()> {
    let end = memchr::memmem::find(all, b"end_header")?;
    let body = end + memchr::memchr(b'\n', &all[end..])? + 1;
    let head = std::str::from_utf8(all.get(..end)?).ok()?;
    let (mut binary, mut big) = (false, false);
    let mut parts: Vec<(&str, usize, Vec<Field>)> = vec![];
    let of = |name: &str| TYPES.iter().position(|t| t.0 == name || t.1 == name);
    for line in head.lines() {
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words[..] {
            ["format", how, _] => (binary, big) = (how != "ascii", how == "binary_big_endian"),
            ["element", name, count] => parts.push((name, count.parse().ok()?, vec![])),
            ["property", "list", count, entry, name] => { let f = Field::Many(of(count)?, of(entry)?, usize::from(name.starts_with("vert"))); parts.last_mut()?.2.push(f) }
            ["property", kind, name] => { let f = Field::One(of(kind)?, ["x", "y", "z"].iter().position(|n| *n == name).unwrap_or(3)); parts.last_mut()?.2.push(f) }
            _ => {}
        }
    }
    let mut at = body;
    let mut next = |kind: usize| -> Option<f64> {
        if !binary {
            at += all[at..].iter().position(|b| !b.is_ascii_whitespace())?;
            let len = all[at..].iter().position(u8::is_ascii_whitespace).unwrap_or(all.len() - at);
            at += len;
            return std::str::from_utf8(&all[at - len..at]).ok()?.parse().ok();
        }
        let len = TYPES[kind].2;
        let mut b = [0; 8];
        b[..len].copy_from_slice(all.get(at..at + len)?);
        at += len;
        if big {
            b[..len].reverse();
        }
        let whole = u64::from_le_bytes(b);
        Some(match kind { 0 => whole as i8 as f64, 2 => whole as i16 as f64, 4 => whole as i32 as f64, 6 => f64::from(f32::from_bits(whole as u32)), 7 => f64::from_bits(whole), _ => whole as f64 })
    };
    let mut corners = vec![];
    for (name, count, fields) in &parts {
        // Nothing would be read for these, however many there are said to be.
        if fields.is_empty() {
            continue;
        }
        for _ in 0..*count {
            let mut point = [0.0; 4];
            for field in fields {
                match *field {
                    Field::One(kind, place) => point[place] = next(kind)? as f32,
                    Field::Many(count, kind, wanted) => {
                        corners.clear();
                        for _ in 0..next(count)?.max(0.0) as usize {
                            let i = next(kind)?;
                            if corners.len() < 10_000 {
                                corners.push(i as u32);
                            }
                        }
                        if wanted == 1 && *name == "face" {
                            out.fan(&corners)?;
                        }
                    }
                }
            }
            if *name == "vertex" {
                out.points.push([point[0], point[1], point[2]]);
            }
        }
    }
    Some(())
}

// ---- 3MF

/// The value of an attribute, as it stands there: numbers and names have nothing to unpack.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    loop {
        let at = from + tag[from..].find(name)?;
        let before = tag[..at].ends_with([' ', '\t', '\n', '\r', ':']);
        from = at + name.len();
        if let Some(rest) = tag[from..].trim_start().strip_prefix('=').filter(|_| before) {
            let rest = rest.trim_start();
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            return rest[1..].split(quote).next();
        }
    }
}

type Matrix = [f32; 12];
const STAY: Matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

/// First `a`, then `b`; both hold three rows for the axes and one for the way.
fn both(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| { let (r, c) = (i / 3 * 3, i % 3); a[r] * b[c] + a[r + 1] * b[3 + c] + a[r + 2] * b[6 + c] + if r == 9 { b[9 + c] } else { 0.0 } })
}

fn moved(p: Point, m: &Matrix) -> Point {
    std::array::from_fn(|c| p[0] * m[c] + p[1] * m[3 + c] + p[2] * m[6 + c] + m[9 + c])
}

#[derive(Default)]
struct Part {
    points: Vec<Point>,
    faces: Vec<[u32; 3]>,
    /// Others that it is put together from: file, number and place.
    of: Vec<(String, String, Matrix)>,
}

fn threemf(path: &Path, out: &mut Model) -> Option<()> {
    let mut zip = covers::open_zip(path)?;
    let names: Vec<String> = zip.file_names().flatten().filter(|n| n.to_lowercase().ends_with(".model")).map(|n| n.into_owned()).collect();
    let root = names.iter().find(|n| n.eq_ignore_ascii_case("3D/3dmodel.model")).or(names.first())?.clone();
    let mut parts: HashMap<(String, String), Part> = HashMap::new();
    let mut items = vec![];
    let mut left = MOST;
    for name in names {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::Read::take(zip.by_name(&name).ok()?, left), &mut text).ok()?;
        left -= text.len() as u64;
        let main = name == root;
        let matrix = |tag: &str| {
            let mut m = STAY;
            if let Some(t) = attr(tag, "transform") {
                t.split_ascii_whitespace().zip(&mut m).for_each(|(v, m)| *m = v.parse().unwrap_or(0.0));
            }
            m
        };
        let place = |tag: &str| attr(tag, "path").map_or(name.clone(), |p| p.trim_start_matches('/').to_owned());
        let mut now: Option<((String, String), Part)> = None;
        for tag in text.split('<').skip(1) {
            let kind = tag.split(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '/')).next().unwrap_or("");
            let kind = kind.rsplit(':').next().unwrap_or(kind);
            let n = |name: &str| attr(tag, name).and_then(|v| v.parse::<f32>().ok());
            match (kind, &mut now) {
                ("model", _) if main => out.unit = match attr(tag, "unit").unwrap_or("millimeter") { "micron" => Some("µm"), "centimeter" => Some("cm"), "inch" => Some("in"), "foot" => Some("ft"), "meter" => Some("m"), _ => Some("mm") },
                ("object", _) => {
                    parts.extend(now.take());
                    now = Some(((name.clone(), attr(tag, "id")?.to_owned()), Part::default()));
                }
                ("vertex", Some((_, part))) => part.points.push([n("x")?, n("y")?, n("z")?]),
                ("triangle", Some((_, part))) => {
                    let i = |name: &str| attr(tag, name).and_then(|v| v.parse::<u32>().ok());
                    part.faces.push([i("v1")?, i("v2")?, i("v3")?]);
                }
                ("component", Some((_, part))) => part.of.push((place(tag), attr(tag, "objectid")?.to_owned(), matrix(tag))),
                ("item", _) if main => items.push((place(tag), attr(tag, "objectid")?.to_owned(), matrix(tag))),
                _ => {}
            }
        }
        parts.extend(now);
    }
    if items.is_empty() {
        items = parts.keys().map(|(f, i)| (f.clone(), i.clone(), STAY)).collect();
    }
    let mut steps = 100_000;
    while let Some((file, id, place)) = items.pop() {
        steps -= 1;
        let Some(part) = parts.get(&(file, id)) else { continue };
        if steps == 0 || out.points.len() + part.points.len() > TRIANGLES * 3 {
            return None;
        }
        let first = out.points.len() as u32;
        out.points.extend(part.points.iter().map(|p| moved(*p, &place)));
        for face in &part.faces {
            // A number past the end of its own part must not reach into the next.
            if face.iter().all(|i| (*i as usize) < part.points.len()) {
                out.face(face.map(|i| i + first))?;
            }
        }
        items.extend(part.of.iter().map(|(f, i, m)| (f.clone(), i.clone(), both(m, &place))));
    }
    Some(())
}

// ---- glTF

fn gltf(path: &Path, all: &[u8], out: &mut Model) -> Option<()> {
    let (json, inside) = if all.starts_with(b"glTF") {
        let len = u32_at(all, 12)? as usize;
        let from = 20usize.checked_add(len)?;
        (all.get(20..from)?, all.get(from + 8..).unwrap_or_default())
    } else {
        (all, &[][..])
    };
    let json: Value = serde_json::from_slice(json).ok()?;
    let list = |name: &str| json[name].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut left = MOST;
    let mut buffers: Vec<Vec<u8>> = vec![];
    for buffer in list("buffers") {
        let bytes = match buffer["uri"].as_str() {
            None => inside.to_vec(),
            Some(uri) if uri.starts_with("data:") => super::base64(uri.split_once(',')?.1.as_bytes()),
            Some(uri) => {
                // Only from beside the file, never from the network or from elsewhere on the disk.
                let name = String::from_utf8_lossy(&crate::wire::decode(uri.as_bytes())).into_owned();
                let name = Path::new(&name);
                name.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)).then_some(())?;
                super::head(&path.parent()?.join(name), left).ok()?
            }
        };
        left = left.checked_sub(bytes.len() as u64)?;
        buffers.push(bytes);
    }
    let n = |v: &Value, name: &str| v[name].as_u64().unwrap_or(0) as usize;
    // Where the numbers of an accessor lie: bytes, distance and count.
    let numbers = |i: &Value, wide: usize| -> Option<(&[u8], usize, usize)> {
        let one = list("accessors").get(i.as_u64()? as usize)?;
        let view = list("bufferViews").get(one["bufferView"].as_u64()? as usize)?;
        let bytes = buffers.get(n(view, "buffer"))?.get(n(view, "byteOffset").checked_add(n(one, "byteOffset"))?..)?;
        let (step, count) = (Some(n(view, "byteStride")).filter(|s| *s > 0).unwrap_or(wide), n(one, "count"));
        (count == 0 || (count - 1).checked_mul(step)?.checked_add(wide)? <= bytes.len()).then_some((bytes, step, count))
    };
    let nodes = list("nodes");
    let scene = &list("scenes").get(n(&json, "scene")).unwrap_or(&Value::Null)["nodes"];
    let mut stack: Vec<(usize, Matrix, u32)> = match scene.as_array() {
        Some(top) => top.iter().filter_map(|i| Some((i.as_u64()? as usize, [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0], 0))).collect(),
        None => vec![],
    };
    let mut steps = 200_000;
    while let Some((i, above, deep)) = stack.pop() {
        let Some(node) = nodes.get(i).filter(|_| deep < 200) else { continue };
        steps -= 1;
        if steps == 0 {
            return None;
        }
        let f = |name: &str| node[name].as_array().map(|a| a.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect::<Vec<f32>>());
        let own: Matrix = if let Some(m) = f("matrix").filter(|m| m.len() == 16) {
            std::array::from_fn(|i| m[i / 3 * 4 + i % 3])
        } else {
            let t = f("translation").filter(|t| t.len() == 3).unwrap_or(vec![0.0; 3]);
            let s = f("scale").filter(|s| s.len() == 3).unwrap_or(vec![1.0; 3]);
            let r = f("rotation").filter(|r| r.len() == 4).unwrap_or(vec![0.0, 0.0, 0.0, 1.0]);
            let (x, y, z, w) = (r[0], r[1], r[2], r[3]);
            let turn = [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w), 2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w), 2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)];
            std::array::from_fn(|i| if i < 9 { turn[i] * s[i / 3] } else { t[i - 9] })
        };
        let place = both(&own, &above);
        stack.extend(node["children"].as_array().into_iter().flatten().filter_map(|c| Some((c.as_u64()? as usize, place, deep + 1))));
        let Some(mesh) = node["mesh"].as_u64().and_then(|m| list("meshes").get(m as usize)) else { continue };
        for part in mesh["primitives"].as_array().into_iter().flatten() {
            let mode = part["mode"].as_u64().unwrap_or(4);
            // Packed meshes need a library that we don't have; lines and dots are no solids.
            if !(4..=6).contains(&mode) || part["extensions"]["KHR_draco_mesh_compression"].is_object() {
                continue;
            }
            let Some((bytes, step, count)) = numbers(&part["attributes"]["POSITION"], 12) else { continue };
            if out.points.len() + count > TRIANGLES * 3 {
                return None;
            }
            let first = out.points.len() as u32;
            out.points.extend((0..count).map(|i| moved(std::array::from_fn(|k| f32_at(bytes, i * step + k * 4).unwrap_or(0.0)), &place)));
            let corners: Vec<u32> = if part["indices"].is_null() {
                (0..count as u32).collect()
            } else {
                let wide = match list("accessors").get(n(part, "indices")).map(|a| n(a, "componentType")) { Some(5121) => 1, Some(5123) => 2, _ => 4 };
                let Some((bytes, step, count)) = numbers(&part["indices"], wide) else { continue };
                (0..count).map(|i| bytes[i * step..i * step + wide].iter().rev().fold(0, |n, b| n << 8 | u32::from(*b))).collect()
            };
            let corner = |i: usize| corners[i].checked_add(first).filter(|_| (corners[i] as usize) < count).unwrap_or(u32::MAX);
            let faces = if mode == 4 { corners.len() / 3 } else { corners.len().saturating_sub(2) };
            for i in 0..faces {
                out.face(match mode { 4 => [corner(i * 3), corner(i * 3 + 1), corner(i * 3 + 2)], 5 => [corner(i), corner(i + 1 + i % 2), corner(i + 2 - i % 2)], _ => [corner(0), corner(i + 1), corner(i + 2)] })?;
            }
        }
    }
    out.unit = Some("m");
    Some(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// The corners of a box of 2 × 3 × 4, and its twelve triangles.
    pub fn cube() -> (Vec<Point>, Vec<[u32; 3]>) {
        let points = (0..8).map(|i| [(i & 1) as f32 * 2.0, (i >> 1 & 1) as f32 * 3.0, (i >> 2) as f32 * 4.0]).collect();
        let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]].iter().flat_map(|f| [[f[0], f[1], f[2]], [f[0], f[2], f[3]]]).collect();
        (points, faces)
    }

    pub fn stl_of(points: &[Point], faces: &[[u32; 3]]) -> Vec<u8> {
        let mut out = vec![b's'; 80];
        out.extend((faces.len() as u32).to_le_bytes());
        for f in faces {
            out.extend([0; 12]);
            f.iter().flat_map(|i| points[*i as usize]).for_each(|v| out.extend(v.to_le_bytes()));
            out.extend([0; 2]);
        }
        out
    }

    fn try_read(name: &str, bytes: &[u8]) -> Read<Model> {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        read(&path)
    }

    fn check(name: &str, bytes: &[u8], size: Point) {
        let m = try_read(name, bytes).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!((m.triangles(), m.points.len(), m.size), (12, 8, size), "{name}");
        // Sharp edges stay sharp.
        assert!(m.normals.iter().flatten().all(|n| n.iter().filter(|v| v.abs() > 32000).count() == 1), "{name}");
        for cut in (0..bytes.len()).step_by(bytes.len() / 60 + 1) {
            let _ = try_read(name, &bytes[..cut]);
        }
        for seed in 0..80usize {
            let mut bad = bytes.to_vec();
            (0..6).for_each(|k| { let at = (seed * 7919 + k * 613) % bad.len(); bad[at] = (seed * 91 + k * 17) as u8 });
            if let Ok(m) = try_read(name, &bad) {
                solid::draw(&m, &solid::View::default(), 40, 30, [90, 140, 180]);
            }
        }
    }

    #[test]
    fn all_formats() {
        let (points, faces) = cube();
        check("a.stl", &stl_of(&points, &faces), [2.0, 3.0, 4.0]);
        let mut text = "solid a\n".to_owned();
        for f in &faces {
            text += "facet normal 0 0 0\n outer loop\n";
            f.iter().for_each(|i| { let p = points[*i as usize]; text += &format!("  vertex {} {:e} {}\n", p[0], p[1], p[2]) });
            text += " endloop\nendfacet\n";
        }
        check("b.STL", text.as_bytes(), [2.0, 3.0, 4.0]);
        let v: String = points.iter().map(|p| format!("v {} {} {}\n", p[0], p[1], p[2])).collect();
        check("c.obj", format!("# x\n{v}vn 0 0 1\nf 1/1/1 3/1/1 4//1 2\nf -4 -3 -1 -2\nf 1 2 6 5\nf 3 7 8 4\nf 1 5 7 3\nf 2 4 8 6\n").as_bytes(), [2.0, 4.0, 3.0]);
        let head = |how: &str| format!("ply\nformat {how} 1.0\ncomment x\nelement vertex 8\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nelement face 12\nproperty list uchar int vertex_indices\nend_header\n");
        let body: String = points.iter().map(|p| format!("{} {} {} 9\n", p[0], p[1], p[2])).chain(faces.iter().map(|f| format!("3 {} {} {}\n", f[0], f[1], f[2]))).collect();
        check("d.ply", (head("ascii") + &body).as_bytes(), [2.0, 3.0, 4.0]);
        let mut big = head("binary_big_endian").into_bytes();
        points.iter().for_each(|p| { p.iter().for_each(|v| big.extend(v.to_be_bytes())); big.push(9) });
        faces.iter().for_each(|f| { big.push(3); f.iter().for_each(|i| big.extend((*i as i32).to_be_bytes())) });
        check("e.ply", &big, [2.0, 3.0, 4.0]);
        let v: String = points.iter().map(|p| format!("<vertex x=\"{}\" y=\"{}\" z=\"{}\" />", p[0], p[1], p[2])).collect();
        let f: String = faces.iter().map(|f| format!("<triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>", f[0], f[1], f[2])).collect();
        let mut zip = zip_of(&[("3D/3dmodel.model", "<model unit=\"inch\"><resources><object id=\"2\"><components><component p:path=\"/3D/Objects/o.model\" objectid=\"1\" transform=\"0 1 0 1 0 0 0 0 1 5 5 5\"/></components></object></resources><build><item objectid=\"2\"/></build></model>"), ("3D/Objects/o.model", &format!("<model><object id=\"1\"><mesh><vertices>{v}</vertices><triangles>{f}</triangles></mesh></object></model>"))]);
        check("f.3mf", &zip, [3.0, 2.0, 4.0]);
        assert_eq!(try_read("f.3mf", &zip).unwrap().unit, Some("in"));
        // One that is made of itself.
        zip = zip_of(&[("3D/3dmodel.model", "<model><object id=\"2\"><components><component objectid=\"2\"/><component objectid=\"2\"/></components></object><build><item objectid=\"2\"/></build></model>")]);
        assert!(try_read("g.3mf", &zip).is_err());
        let mut data: Vec<u8> = points.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        data.extend(faces.iter().flatten().flat_map(|i| (*i as u16).to_le_bytes()));
        let mut json = r#"{"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"children":[1],"scale":[2,1,1]},{"mesh":0,"translation":[1,1,1]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"accessors":[{"bufferView":0,"componentType":5126,"count":8},{"bufferView":1,"componentType":5123,"count":36}],"bufferViews":[{"buffer":0,"byteLength":96},{"buffer":0,"byteOffset":96}],"buffers":[{"byteLength":168}]}"#.to_owned();
        while !json.len().is_multiple_of(4) {
            json.push(' ');
        }
        let glb = [&b"glTF\x02\0\0\0"[..], &0u32.to_le_bytes(), &(json.len() as u32).to_le_bytes(), b"JSON", json.as_bytes(), &(data.len() as u32).to_le_bytes(), b"BIN\0", &data].concat();
        check("h.glb", &glb, [4.0, 4.0, 3.0]);
        assert!(try_read("i.gltf", json.replace("\"byteLength\":168", "\"uri\":\"../../etc/passwd\"").as_bytes()).is_err());
        assert!(try_read("j.stl", b"solid nothing\nendsolid").is_err());
    }

    /// A sphere of 320,000 triangles.
    #[test]
    fn large_models_have_a_rough_copy() {
        let (across, down) = (400u32, 400u32);
        let points: Vec<Point> = (0..=down).flat_map(|v| (0..across).map(move |u| {
            let (a, b) = (u as f32 / across as f32 * std::f32::consts::TAU, v as f32 / down as f32 * std::f32::consts::PI);
            [a.cos() * b.sin() * 10.0, a.sin() * b.sin() * 10.0, b.cos() * 10.0]
        })).collect();
        let faces: Vec<[u32; 3]> = (0..down).flat_map(|v| (0..across).flat_map(move |u| {
            let (a, b) = (v * across + u, v * across + (u + 1) % across);
            [[a, b, b + across], [a, b + across, a + across]]
        })).collect();
        let m = try_read("a.stl", &stl_of(&points, &faces)).unwrap();
        let view = solid::View::default();
        let rough = m.moving(&view);
        assert!(rough.triangles() > 5000 && rough.triangles() < m.triangles() / 3, "{}", rough.triangles());
        // It covers nearly the same pixels.
        let (one, two) = (solid::draw(&m, &view, 200, 200, [255; 3]), solid::draw(rough, &view, 200, 200, [255; 3]));
        let other = one.chunks(4).zip(two.chunks(4)).filter(|(a, b)| a[3] != b[3]).count();
        assert!(other < 600, "{other}");
        assert_eq!(m.moving(&solid::View { zoom: 9.0, ..view }).triangles(), m.triangles());
    }

    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
}

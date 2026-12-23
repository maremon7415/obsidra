//! The process that reads PDF files and comics, spoken to as the app does: whole files, and broken ones.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct Worker {
    child: Child,
    ask: ChildStdin,
    out: BufReader<ChildStdout>,
}

impl Worker {
    fn new(kind: &str, file: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_obsidra")).arg("--page-worker").arg(kind).arg(file).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        Worker { ask: child.stdin.take().unwrap(), out: BufReader::new(child.stdout.take().unwrap()), child }
    }

    /// None when the process is gone.
    fn ask(&mut self, what: Value) -> Option<(Value, Vec<u8>)> {
        writeln!(self.ask, "{what}").ok()?;
        let mut line = String::new();
        self.out.read_line(&mut line).ok().filter(|n| *n > 0)?;
        let answer: Value = serde_json::from_str(&line).unwrap();
        let mut rgb = vec![];
        if let Some(p) = answer.get("Picture") {
            rgb.resize((p["w"].as_u64().unwrap() * p["h"].as_u64().unwrap() * 3) as usize, 0);
            self.out.read_exact(&mut rgb).ok()?;
        }
        Some((answer, rgb))
    }

    fn open(&mut self) -> Option<Value> {
        Some(self.ask(json!({"Open": {"password": ""}}))?.0["Opened"].clone())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Three pages, the last one on its side, with an outline, names for the pages, and a link from the first to the third.
fn pdf() -> Vec<u8> {
    let page = |n: usize, more: &str| format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 400]/Resources<</Font<</F 9 0 R>>>>/Contents {} 0 R{more}>>", 5 + n);
    let words = |t: &str| {
        let body = format!("1 0 0 rg 0 0 50 50 re f 0 g BT /F 20 Tf 40 300 Td ({t}) Tj ET");
        format!("<</Length {}>>stream\n{body}\nendstream", body.len())
    };
    let objects = [
        "<</Type/Catalog/Pages 2 0 R/Outlines 10 0 R/PageLabels<</Nums[0<</S/r>>2<</S/D>>]>>>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R 4 0 R 5 0 R]/Count 3>>".into(),
        page(1, "/Annots[<</Type/Annot/Subtype/Link/Rect[40 290 140 320]/Dest[5 0 R/XYZ 0 400 0]>>]"),
        page(2, ""),
        page(3, "/Rotate 90"),
        words("Hello tea"),
        words("More tea, and tea"),
        words("The end"),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".into(),
        "<</Type/Outlines/First 11 0 R/Last 11 0 R/Count 1>>".into(),
        "<</Title(Last part)/Parent 10 0 R/Dest[5 0 R/Fit]>>".into(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut places = vec![];
    for (i, o) in objects.iter().enumerate() {
        places.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let table = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    places.iter().for_each(|p| out.extend(format!("{p:010} 00000 n \n").bytes()));
    out.extend(format!("trailer<</Size {}/Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n", objects.len() + 1).bytes());
    out
}

fn draw(page: usize, w: u32, h: u32) -> Value {
    json!({"Draw": {"page": page, "turn": 0, "scale": 1.0, "put": {"x": 0, "y": 0, "w": w, "h": h}}})
}

#[test]
fn a_whole_file() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("a.pdf");
    std::fs::write(&file, pdf()).unwrap();
    let mut worker = Worker::new("pdf", &file);
    assert_eq!(worker.open().unwrap()["Ready"], json!([[300.0, 400.0], [300.0, 400.0], [400.0, 300.0]]));

    let more = worker.ask(json!("More")).unwrap().0["More"].clone();
    assert_eq!(more["labels"], json!(["i", "ii", "1"]));
    assert_eq!((&more["outline"][0]["title"], &more["outline"][0]["page"]), (&json!("Last part"), &json!(2)));

    let (_, rgb) = worker.ask(draw(0, 300, 400)).unwrap();
    let at = |x: usize, y: usize| <[u8; 3]>::try_from(&rgb[(y * 300 + x) * 3..][..3]).unwrap();
    assert_eq!((at(10, 390), at(200, 200)), ([255, 0, 0], [255; 3]), "red at the bottom left, white elsewhere");
    // Only that corner, and the same corner of the page turned to the right.
    let (_, part) = worker.ask(json!({"Draw": {"page": 0, "turn": 0, "scale": 2.0, "put": {"x": 0, "y": 780, "w": 20, "h": 20}}})).unwrap();
    assert!(part.chunks(3).all(|p| p == [255, 0, 0]));
    let (_, part) = worker.ask(json!({"Draw": {"page": 0, "turn": 1, "scale": 1.0, "put": {"x": 0, "y": 0, "w": 20, "h": 20}}})).unwrap();
    assert!(part.chunks(3).all(|p| p == [255, 0, 0]));

    let text = worker.ask(json!({"Text": {"page": 0, "turn": 0}})).unwrap().0["Text"].clone();
    assert_eq!(text["text"].as_str().unwrap().trim(), "Hello tea");
    assert_eq!(text["links"][0]["to"]["Page"]["page"], 2);
    let first: Vec<f64> = serde_json::from_value(text["boxes"][0].clone()).unwrap();
    assert!((first[0] - 40.0).abs() < 3.0 && first[1] > 75.0 && first[1] + first[3] < 110.0, "{first:?}");

    let found = worker.ask(json!({"Find": {"from": 0, "to": 3, "turn": 0, "words": "TEA"}})).unwrap().0["Found"].clone();
    assert_eq!(found.as_array().unwrap().iter().map(|p| p.as_array().unwrap().len()).collect::<Vec<_>>(), [1, 2, 0]);
    // Nonsense is answered too.
    assert_eq!(worker.ask(draw(99, 10, 10)).unwrap().0, "Failed");
}

#[test]
fn a_comic() {
    let t = tempfile::tempdir().unwrap();
    // One pixel each: a small BMP needs no tools.
    let picture = |w: u32, h: u32, blue: u8| {
        let row = (w * 3).div_ceil(4) * 4;
        let mut b = b"BM".to_vec();
        for n in [54 + row * h, 0, 54, 40, w, h] {
            b.extend(n.to_le_bytes());
        }
        b.extend([1, 0, 24, 0]);
        b.extend([0; 24]);
        b.extend([blue].repeat((row * h) as usize));
        b
    };
    let dir = t.path().join("c");
    std::fs::create_dir(&dir).unwrap();
    for (name, w, blue) in [("p10.bmp", 20, 9), ("p2.bmp", 10, 200), ("p1.bmp", 10, 100)] {
        std::fs::write(dir.join(name), picture(w, 20, blue)).unwrap();
    }
    std::fs::write(dir.join("about.txt"), "no page").unwrap();
    let file = t.path().join("c.cbt");
    assert!(Command::new("tar").arg("cf").arg(&file).arg("-C").arg(&dir).arg(".").status().unwrap().success());
    let mut worker = Worker::new("comic", &file);
    assert_eq!(worker.open().unwrap()["Ready"], json!([[500.0, 1000.0], [500.0, 1000.0], [1000.0, 1000.0]]), "2 comes before 10");
    let (_, rgb) = worker.ask(json!({"Draw": {"page": 1, "turn": 0, "scale": 0.05, "put": {"x": 0, "y": 0, "w": 25, "h": 50}}})).unwrap();
    assert!(rgb.iter().all(|b| *b == 200), "the second page");
}

/// Files cut short and with changed bytes: every question ends with an answer or with the end of the process, soon.
#[test]
fn damaged_files() {
    let t = tempfile::tempdir().unwrap();
    let good = pdf();
    let mut seed = 7u64;
    let mut next = move |most: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % most
    };
    let mut files = vec![vec![], b"%PDF-1.7".to_vec()];
    files.extend((1..12).map(|n| good[..good.len() * n / 12].to_vec()));
    for _ in 0..60 {
        let mut bad = good.clone();
        for _ in 0..1 + next(12) {
            let at = next(bad.len());
            bad[at] = if next(3) == 0 { b'9' } else { next(256) as u8 };
        }
        files.push(bad);
    }
    // Pages that are their own parent, and a page of a size that nobody has memory for.
    let text = String::from_utf8(good).unwrap();
    files.push(text.replace("/Kids[3 0 R 4 0 R 5 0 R]", "/Kids[2 0 R 2 0 R 2 0 R]").into());
    files.push(text.replace("[0 0 300 400]", "[0 0 9e9 9e9]").into());
    for (i, bytes) in files.into_iter().enumerate() {
        let file = t.path().join(format!("{i}.pdf"));
        std::fs::write(&file, bytes).unwrap();
        let mut worker = Worker::new("pdf", &file);
        let pid = worker.child.id();
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || {
            let pages = worker.open().and_then(|o| Some(o["Ready"].as_array()?.len())).unwrap_or(0);
            let _ = worker.ask(json!("More"));
            for page in 0..pages.min(4) {
                let _ = worker.ask(draw(page, 300, 400));
                let _ = worker.ask(json!({"Text": {"page": page, "turn": 1}}));
            }
            let _ = done.send(());
        });
        assert!(wait.recv_timeout(Duration::from_secs(20)).is_ok(), "file {i} keeps process {pid} busy");
    }
}

/// Lets the app write a new file and opens it again.
fn write(plan: Value, to: &Path) -> i32 {
    let out = std::fs::File::create(to).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_obsidra")).arg("--page-writer").stdin(Stdio::piped()).stdout(out).spawn().unwrap();
    child.stdin.take().unwrap().write_all(plan.to_string().as_bytes()).unwrap();
    child.wait().unwrap().code().unwrap()
}

fn leaf(file: usize, page: usize, turn: u8) -> Value {
    json!({"file": file, "page": page, "turn": turn})
}

#[test]
fn pages_in_a_new_order() {
    let t = tempfile::tempdir().unwrap();
    let (file, made) = (t.path().join("a.pdf"), t.path().join("b.pdf"));
    std::fs::write(&file, pdf()).unwrap();
    // The last page first, the first one turned, and the second one gone.
    assert_eq!(write(json!({"files": [[file, ""]], "leaves": [leaf(0, 2, 0), leaf(0, 0, 1)], "names": []}), &made), 0);
    let mut worker = Worker::new("pdf", &made);
    assert_eq!(worker.open().unwrap()["Ready"], json!([[400.0, 300.0], [400.0, 300.0]]));
    let more = worker.ask(json!("More")).unwrap().0["More"].clone();
    assert_eq!(more["labels"], json!(["1", "i"]), "pages keep their names");
    assert_eq!((&more["outline"][0]["title"], &more["outline"][0]["page"]), (&json!("Last part"), &json!(0)));
    let text = worker.ask(json!({"Text": {"page": 1, "turn": 0}})).unwrap().0["Text"].clone();
    assert_eq!((text["text"].as_str().unwrap().trim(), &text["links"][0]["to"]["Page"]["page"]), ("Hello tea", &json!(0)));
    assert!(!std::fs::read(&made).unwrap().windows(8).any(|w| w == b"More tea"), "a page that went is not in the file");

    // Without the last page its line in the contents goes too.
    assert_eq!(write(json!({"files": [[file, ""]], "leaves": [leaf(0, 0, 0)], "names": []}), &made), 0);
    let mut worker = Worker::new("pdf", &made);
    worker.open().unwrap();
    assert_eq!(worker.ask(json!("More")).unwrap().0["More"]["outline"], json!([]));

    // The same file twice, joined.
    assert_eq!(write(json!({"files": [[file, ""], [file, ""]], "leaves": [leaf(0, 0, 0), leaf(1, 0, 0), leaf(1, 2, 0)], "names": ["One", "Zwei ä"]}), &made), 0);
    let mut worker = Worker::new("pdf", &made);
    assert_eq!(worker.open().unwrap()["Ready"].as_array().unwrap().len(), 3);
    let outline = worker.ask(json!("More")).unwrap().0["More"]["outline"].clone();
    let lines: Vec<_> = outline.as_array().unwrap().iter().map(|l| (l["title"].as_str().unwrap(), l["depth"].as_u64().unwrap(), l["page"].as_u64())).collect();
    assert_eq!(lines, [("One", 0, Some(0)), ("Zwei ä", 0, Some(1)), ("Last part", 1, Some(2))]);
    // Nonsense is refused.
    assert_ne!(write(json!({"files": [[file, ""]], "leaves": [leaf(0, 9, 0)], "names": []}), &made), 0);
}

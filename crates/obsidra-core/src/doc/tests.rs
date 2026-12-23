//! Every reader on whole files, and on the same files with bytes flipped and ends cut off.

use super::*;
use std::io::{Read as _, Write as _};
use std::time::{Duration, Instant};

const SAMPLES: &[(&str, &[u8])] = &[
    ("harbour.docx", include_bytes!("samples/harbour.docx")),
    ("harbour.odt", include_bytes!("samples/harbour.odt")),
    ("harbour.rtf", include_bytes!("samples/harbour.rtf")),
    ("harbour.doc", include_bytes!("samples/harbour.doc")),
    ("harbour.epub", include_bytes!("samples/harbour.epub")),
    ("page.html", include_bytes!("samples/page.html")),
    ("tea.md", include_bytes!("samples/tea.md")),
    ("harbour.pptx", include_bytes!("samples/harbour.pptx")),
    ("harbour.odp", include_bytes!("samples/harbour.odp")),
    ("harbour.ppt", include_bytes!("samples/harbour.ppt")),
    ("sales.xlsx", include_bytes!("samples/sales.xlsx")),
    ("piers.ods", include_bytes!("samples/piers.ods")),
    ("piers.xls", include_bytes!("samples/piers.xls")),
    ("people.csv", include_bytes!("samples/people.csv")),
];

struct Dir(tempfile::TempDir);

impl Dir {
    fn put(&self, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = self.0.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

fn dir() -> Dir {
    Dir(tempfile::tempdir().unwrap())
}

fn sample(name: &str) -> &'static [u8] {
    SAMPLES.iter().find(|s| s.0 == name).unwrap().1
}

/// Reads it with everything that a window asks for. Says how much text there was.
fn all(path: &Path) -> Read<usize> {
    let ending = ending(path);
    if DOCUMENTS.contains(&&*ending) {
        let doc = read(path)?;
        (0..doc.pictures.len() as u32).for_each(|p| _ = doc.picture_bytes(p));
        doc.outline();
        let end = doc.paras.len() as u32;
        return Ok(doc.copy((0, 0), (end, 0)).len());
    }
    if DECKS.contains(&&*ending) {
        let deck = read_deck(path)?;
        return Ok(deck.doc.copy((0, 0), (deck.doc.paras.len() as u32, 0)).len());
    }
    if matches!(&*ending, "csv" | "tsv" | "tab") {
        let table = separated::Separated::open(path)?;
        return Ok((0..table.tall()).map(|r| table.row(r).concat().len()).sum());
    }
    let grid = grid::read_whole(path)?;
    let mut count = 0;
    for sheet in grid.sheets() {
        let body = sheet.body();
        for at in 0..body.tall().min(100_000) {
            if let Some(i) = body.find_row(at) {
                count += body.cells(i).iter().map(|c| grid.write(c).text.len() + grid.plain(c).len()).sum::<usize>();
            }
        }
    }
    Ok(count)
}

#[test]
fn whole_files() {
    let dir = dir();
    for (name, bytes) in SAMPLES {
        let count = all(&dir.put(name, bytes)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(count > 60, "{name}: {count}");
    }
}

#[test]
fn the_old_and_the_new_say_the_same() {
    let dir = dir();
    let doc = read(&dir.put("harbour.doc", sample("harbour.doc"))).unwrap();
    let find = |words: &str| doc.paras.iter().find(|p| p.text.contains(words)).unwrap_or_else(|| panic!("{words}"));
    assert_eq!((find("The harbour report").level, find("The harbour report").look.align), (1, Align::Centre));
    let mixed = find("bold ones");
    let at = |words: &str| mixed.look_at(mixed.text.find(words).unwrap());
    assert!(at("bold").bold && !at("Plain").bold && at("slanted").italic);
    assert_eq!(at("slanted").colour, Some([192, 0, 0]));
    assert_eq!(at("the harbour").link.as_deref(), Some("https://example.org/"));
    assert!(!mixed.text.contains("HYPERLINK"));
    assert_eq!(find("Second of it").marker.as_ref().unwrap().text, "2.");
    assert_eq!(find("Dots").look.tabs[0].leader, Some('.'));
    assert_eq!(doc.notes.len(), 1);
    let table = doc.blocks.iter().find_map(|b| if let Block::Table(t) = b { Some(t) } else { None }).unwrap();
    assert_eq!((table.rows.len(), table.rows[0].cells.len(), &table.columns[..]), (3, 3, &[150.0; 3][..]));
    assert_eq!(table.rows[0].cells[0].fill, Some([0xC0, 0xD8, 0xE8]));
    assert!((doc.sections[0].width - 595.3).abs() < 0.1 && doc.sections[0].heads[0].is_some());

    let deck = read_deck(&dir.put("harbour.ppt", sample("harbour.ppt"))).unwrap();
    assert_eq!((deck.width, deck.height, deck.slides.len()), (720.0, 540.0, 3));
    assert_eq!(deck.slides.iter().map(|s| &*s.title).collect::<Vec<_>>(), ["The harbour", "What we did", "Shapes"]);
    assert!(matches!(deck.slides[0].back, Fill::Gradient(..)));
    let cranes = deck.doc.paras.iter().find(|p| p.text.contains("cranes")).unwrap();
    assert_eq!((cranes.look_at(0).size, cranes.marker.as_ref().unwrap().text.as_str()), (24.0, "–"));
    assert!(deck.slides[1].shapes.iter().any(|s| s.picture.is_some()));

    let grid = grid::read_whole(&dir.put("piers.xls", sample("piers.xls"))).unwrap();
    let sheet = &grid.sheets()[0];
    let text = |row, column| grid.write(&sheet.body().get(row, column).unwrap()).text;
    assert_eq!((&*text(0, 0), &*text(2, 1), &*text(1, 2), &*text(4, 1)), ("Pier", "19", "1,234.50 kr", "57"));
}

/// Numbers without a pattern, the same in every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
        ((self.0 >> 33) as usize) % below.max(1)
    }

    fn harm(&mut self, bytes: &mut Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        match self.roll(6) {
            0 => bytes.truncate(self.roll(bytes.len())),
            1 => {
                // A number that is far too large.
                let at = self.roll(bytes.len());
                bytes[at..].iter_mut().take(4).for_each(|b| *b = 0xFF);
            }
            2 => {
                let (from, len) = (self.roll(bytes.len()), self.roll(300));
                let part = bytes[from..(from + len).min(bytes.len())].to_vec();
                let to = self.roll(bytes.len());
                bytes.splice(to..to, part);
            }
            3 => {
                // Digits in words, which only change what they say.
                let digits: Vec<usize> = bytes.iter().enumerate().filter(|b| b.1.is_ascii_digit()).map(|b| b.0).collect();
                for _ in 0..8 {
                    if let Some(at) = digits.get(self.roll(digits.len())) {
                        bytes[*at] = b"0987-"[self.roll(5)];
                    }
                }
            }
            _ => for _ in 0..1 + self.roll(12) {
                let at = self.roll(bytes.len());
                bytes[at] = self.roll(256) as u8;
            },
        }
    }
}

/// The parts of a packed file, one of them harmed, packed again, so that the harm gets to the reader.
fn repack(bytes: &[u8], dice: &mut Dice) -> Vec<u8> {
    let mut from = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut to = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let hit = dice.roll(from.len());
    for i in 0..from.len() {
        let mut file = from.by_index(i).unwrap();
        let mut body = vec![];
        file.read_to_end(&mut body).unwrap();
        if i == hit {
            dice.harm(&mut body);
        }
        to.start_file(file.name().unwrap().into_owned(), zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        to.write_all(&body).unwrap();
    }
    to.finish().unwrap().into_inner()
}

#[test]
fn damaged_files_never_stop_the_reader() {
    let rounds: usize = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(60);
    let dir = dir();
    std::thread::scope(|scope| {
        for (n, (name, bytes)) in SAMPLES.iter().enumerate() {
            let dir = &dir;
            scope.spawn(move || for round in 0..rounds {
                let mut dice = Dice((n * 1_000_003 + round * 7919) as u64 + 1);
                let packed = bytes.starts_with(b"PK") && round % 4 != 0;
                let mut harmed = if packed { repack(bytes, &mut dice) } else { bytes.to_vec() };
                if !packed {
                    (0..1 + dice.roll(4)).for_each(|_| dice.harm(&mut harmed));
                }
                let path = dir.put(name, &harmed);
                let start = Instant::now();
                let done = std::panic::catch_unwind(|| _ = all(&path));
                assert!(done.is_ok(), "{name} in round {round}");
                assert!(start.elapsed() < Duration::from_secs(20), "{name} in round {round} took {:?}", start.elapsed());
            });
        }
    });
}

#[test]
fn names_that_lie() {
    let dir = dir();
    for name in ["a.docx", "a.odt", "a.epub", "a.xlsx", "a.ods", "a.xls", "a.pptx", "a.odp", "a.ppt"] {
        for (_, bytes) in SAMPLES {
            let _ = all(&dir.put(name, bytes));
        }
        assert!(all(&dir.put(name, b"")).is_err());
        assert!(all(&dir.put(name, b"PK\x03\x04 nothing")).is_err());
    }
    assert_eq!(read(&dir.put("notes.doc", b"Only words\nand a second line")).unwrap().paras.len(), 2);
    assert!(read(Path::new("/nowhere/a.docx")).is_err());
}

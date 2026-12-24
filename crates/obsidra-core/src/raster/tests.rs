use super::*;
use std::process::Command;

/// The picture all samples show, with the parts that go wrong most easily: it is not square, no two rows are alike.
const WIDE: usize = 37;
const HIGH: usize = 23;

fn colour(x: usize, y: usize) -> [u8; 4] {
    [(x * 6) as u8, (y * 10) as u8, 200 - (x * 3 + y * 2) as u8, if x < 5 && y < 5 { 0 } else { 255 }]
}

fn sample(deep: usize) -> Vec<u8> {
    (0..HIGH).flat_map(|y| (0..WIDE).flat_map(move |x| colour(x, y).into_iter().take(deep))).collect()
}

fn from(name: &str, bytes: &[u8], want: Option<usize>) -> Option<Raster> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    match read(&path, want)? {
        Found::Pixels(r) => Some(r),
        Found::File { bytes, .. } => {
            let p = crate::retouch::Pixels::of_png(std::io::Cursor::new(bytes), 1)?;
            let bytes = (0..p.high).flat_map(|y| (0..p.wide).map(move |x| (x, y))).flat_map(|(x, y)| p.colour(x, y).unwrap()).collect();
            Some(Raster { wide: p.wide, high: p.high, deep: 4, bytes, full: (p.wide, p.high) })
        }
    }
}

/// How far the worst pixel is away from what it should be.
fn far(r: &Raster) -> u8 {
    assert_eq!((r.wide, r.high, r.bytes.len()), (WIDE, HIGH, WIDE * HIGH * r.deep));
    let mut most = 0;
    for y in 0..HIGH {
        for x in 0..WIDE {
            let (is, should) = (&r.bytes[(y * WIDE + x) * r.deep..][..r.deep], colour(x, y));
            if r.deep == 4 {
                most = most.max(is[3].abs_diff(should[3]));
            }
            if r.deep == 3 || should[3] > 0 {
                (0..3).for_each(|i| most = most.max(is[i].abs_diff(should[i])));
            }
        }
    }
    most
}

/// Cut off anywhere and with wrong bytes everywhere it may give a wrong picture or none, but has to come to an end.
fn hurt(name: &str, bytes: &[u8]) {
    let mut seed = 7u32;
    let mut any = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % n
    };
    let times = if std::env::var_os("OBSIDRA_HURT").is_some() { 400 } else { 60 };
    for i in 0..20 {
        from(name, &bytes[..bytes.len() * i / 20], None);
    }
    for i in 0..times {
        let mut bad = bytes.to_vec();
        for _ in 0..=any(4) {
            // The beginning says how large everything is.
            let at = if i % 2 == 0 { any(bad.len()) } else { any(bad.len().min(200)) };
            bad[at] = [0, 0xff, 0x7f, any(256) as u8][any(4)];
        }
        from(name, &bad, [None, Some(16)][i % 2]);
    }
}

fn magick(name: &str, options: &[&str], deep: usize) -> Option<Vec<u8>> {
    let dir = tempfile::tempdir().unwrap();
    let (raw, made) = (dir.path().join("in"), dir.path().join(name));
    std::fs::write(&raw, sample(deep)).unwrap();
    let kind = if deep == 4 { "rgba" } else { "rgb" };
    let done = Command::new("convert").args(["-size", &format!("{WIDE}x{HIGH}"), "-depth", "8"]).arg(format!("{kind}:{}", raw.display())).args(options).arg(&made).output();
    done.is_ok_and(|d| d.status.success()).then(|| std::fs::read(&made).unwrap())
}

#[test]
fn what_other_programs_write() {
    // Where the program for the samples is missing there is nothing to test.
    if Command::new("convert").arg("-version").output().is_err() {
        return;
    }
    for (name, options, deep, most) in [
        ("rle.psd", &["-compress", "RLE"][..], 3, 0),
        ("plain.psd", &["-compress", "None"], 3, 0),
        ("deep.psd", &["-depth", "16", "-compress", "None"], 3, 0),
        ("clear.psb", &["-compress", "RLE"], 4, 1),
        ("a.tga", &["-orient", "TopLeft", "-compress", "None"], 3, 0),
        ("rle.tga", &["-orient", "TopLeft", "-compress", "RLE"], 4, 0),
        ("a.ico", &[], 4, 0),
        ("few.ico", &["-colors", "16"], 3, 255),
        ("a.dds", &["-define", "dds:compression=none"], 3, 0),
        ("one.dds", &["-define", "dds:compression=dxt1"], 3, 40),
        ("five.dds", &["-define", "dds:compression=dxt5"], 4, 40),
        ("a.ppm", &[], 3, 0),
        ("a.pam", &[], 4, 0),
        ("text.ppm", &["-compress", "None"], 3, 0),
        ("deep.ppm", &["-depth", "16"], 3, 0),
        ("a.pfm", &["-set", "colorspace", "sRGB"], 3, 0),
        ("a.hdr", &["-colorspace", "RGB"], 3, 8),
        ("none.exr", &["-colorspace", "RGB", "-compress", "None"], 3, 1),
        ("rle.exr", &["-colorspace", "RGB", "-compress", "RLE"], 3, 1),
        ("zip.exr", &["-colorspace", "RGB", "-compress", "Zip"], 4, 1),
        ("piz.exr", &["-colorspace", "RGB", "-compress", "Piz"], 3, 1),
        ("pxr.exr", &["-colorspace", "RGB", "-compress", "Pxr24"], 3, 1),
        ("tiles.exr", &["-colorspace", "RGB", "-define", "exr:tile-geometry=16x16"], 3, 1),
    ] {
        let Some(bytes) = magick(name, options, deep) else { continue };
        let r = from(name, &bytes, None).unwrap_or_else(|| panic!("{name}"));
        // What the numbers of this one mean, every program says otherwise.
        if !name.ends_with("pfm") {
            assert!(far(&r) <= most, "{name}: {}", far(&r));
        }
        let small = from(name, &bytes, Some(18)).unwrap();
        // Icons are small already.
        assert!(name.ends_with("ico") || (small.wide, small.high, small.full) == (WIDE.div_ceil(2), HIGH.div_ceil(2), (WIDE, HIGH)), "{name}");
        hurt(name, &bytes);
    }
}

#[test]
fn simple_ones() {
    let whole = |head: &[u8], body: &[u8]| [head, body].concat();
    let deep: Vec<u8> = sample(4).iter().flat_map(|b| [*b, *b]).collect();
    let ff = whole(b"farbfeld\0\0\0\x25\0\0\0\x17", &deep);
    // QOI with every pixel in full.
    let mut qoi = b"qoif\0\0\0\x25\0\0\0\x17\x04\0".to_vec();
    sample(4).as_chunks::<4>().0.iter().for_each(|p| qoi.extend(whole(&[0xff], p)));
    qoi.extend([0, 0, 0, 0, 0, 0, 0, 1]);
    for (name, bytes) in [("a.ff", ff), ("a.qoi", qoi)] {
        assert_eq!(far(&from(name, &bytes, None).unwrap()), 0, "{name}");
        hurt(name, &bytes);
    }
    // One bit each, 0 is white, and rows begin with a new byte.
    let r = from("a.pbm", b"P4\n# a note\n10 2\n\x80\x00\x00\x40", None).unwrap();
    assert_eq!((r.bytes[0], r.bytes[3], r.bytes[(10 + 9) * 3], r.bytes[(10 + 8) * 3]), (0, 255, 0, 255));
}

fn png_of(deep: usize) -> Vec<u8> {
    let mut out = vec![];
    let mut e = png::Encoder::new(&mut out, WIDE as u32, HIGH as u32);
    e.set_color(if deep == 4 { png::ColorType::Rgba } else { png::ColorType::Rgb });
    e.write_header().unwrap().write_image_data(&sample(deep)).unwrap();
    out
}

fn jpeg_of(wide: usize, high: usize) -> Vec<u8> {
    let mut out = vec![];
    jpeg_encoder::Encoder::new(&mut out, 80).encode(&vec![90; wide * high * 3], wide as u16, high as u16, jpeg_encoder::ColorType::Rgb).unwrap();
    out
}

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    for (name, bytes) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zip, bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn pictures_inside_other_files() {
    let png = png_of(4);
    let list = br#"<image w="37" h="23"><stack><layer name="Ink &amp; wash" src="a"/><stack name="Sky"><layer name='Sun' visibility="hidden"/></stack></stack></image>"#;
    let ora = zip_of(&[("mimetype", b"image/openraster"), ("stack.xml", list), ("Thumbnails/thumbnail.png", &png_of(3)), ("mergedimage.png", &png)]);
    let blend = [&b"BLENDER-v300TEST"[..], &((WIDE * HIGH * 4 + 8) as u32).to_le_bytes(), &[0; 16], &(WIDE as u32).to_le_bytes(), &(HIGH as u32).to_le_bytes(), &sample(4).chunks(WIDE * 4).rev().collect::<Vec<_>>().concat()].concat();
    let affinity = [&[7; 5000][..], &png, &[9; 300]].concat();
    for (name, bytes) in [("a.ora", ora.clone()), ("a.kra", ora.clone()), ("a.blend", blend), ("a.afphoto", affinity)] {
        assert_eq!(far(&from(name, &bytes, None).unwrap()), 0, "{name}");
        hurt(name, &bytes);
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.ora"), ora).unwrap();
    let layer = |name: &str, depth, group, shown| Layer { name: name.into(), depth, group, shown };
    assert_eq!(layers(&dir.path().join("a.ora")), [layer("Ink & wash", 0, false, true), layer("Sky", 0, true, true), layer("Sun", 1, false, false)]);
}

/// A list of a TIFF, the numbers with the low end first.
fn tiff(entries: &[(u16, u32)], next: u32) -> Vec<u8> {
    let all = entries.iter().flat_map(|(tag, value)| [&tag.to_le_bytes()[..], &4u16.to_le_bytes(), &1u32.to_le_bytes(), &value.to_le_bytes()].concat());
    [&(entries.len() as u16).to_le_bytes()[..], &all.collect::<Vec<_>>(), &next.to_le_bytes()].concat()
}

#[test]
fn the_photo_in_a_camera_file() {
    let dir = tempfile::tempdir().unwrap();
    let found = |name: &str, bytes: &[u8], want| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        match read(&path, want) {
            Some(Found::File { bytes, lies, small }) => (bytes.len(), lies, small),
            _ => panic!("{name}"),
        }
    };
    let (large, small) = (jpeg_of(1600, 1200), jpeg_of(160, 120));
    // Two lists: which way up and a small one, then the large one in a list that hangs below.
    let first = tiff(&[(0x112, 6), (0x14a, 8 + 42), (0x111, 200), (0x117, small.len() as u32), (0x103, 6)][..3], 0);
    assert_eq!(first.len(), 42);
    let second = tiff(&[(0x201, 200 + small.len() as u32), (0x202, large.len() as u32)], 0);
    let mut nef = [&b"II*\0\x08\0\0\0"[..], &first, &second].concat();
    nef.resize(200, 0);
    nef.extend([&small[..], &large].concat());
    assert_eq!(found("a.nef", &nef, None), (large.len(), 6, false));
    hurt("a.nef", &nef);

    let boxed = |name: &[u8], body: &[u8]| [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat();
    let own = [&b"II*\0\x08\0\0\0"[..], &tiff(&[(0x112, 8)], 0)].concat();
    let cr3 = [boxed(b"ftyp", b"crx \0\0\0\x01crx isom"), boxed(b"moov", &boxed(b"uuid", &[&[3; 16][..], &boxed(b"CMT1", &own), &boxed(b"THMB", &[&[0; 16][..], &small].concat())].concat())), boxed(b"mdat", &[&large[..], &[5; 4000]].concat())].concat();
    assert_eq!(found("a.cr3", &cr3, None), (large.len(), 8, false));
    assert_eq!(found("a.cr3", &cr3, Some(128)).1, 8);
    hurt("a.cr3", &cr3);

    let mut raf = b"FUJIFILMCCD-RAW ".to_vec();
    raf.resize(84, 0);
    raf.extend([&120u32.to_be_bytes()[..], &(large.len() as u32).to_be_bytes(), &[0; 28], &large].concat());
    assert_eq!(found("a.raf", &raf, None), (large.len(), 1, false));
    // A camera nobody knows here.
    assert_eq!(found("a.x3f", &[&[1; 3000][..], &large, &[2; 500]].concat(), None), (large.len(), 1, false));
}

#[test]
fn the_small_one_in_a_photo() {
    let (large, small) = (jpeg_of(1500, 1000), jpeg_of(160, 120));
    let at = 8 + 18 + 30;
    let note = [&b"Exif\0\0II*\0\x08\0\0\0"[..], &tiff(&[(0x112, 3)], 8 + 18), &tiff(&[(0x201, at), (0x202, small.len() as u32)], 0), &small].concat();
    let photo = [&large[..2], b"\xff\xe1", &(note.len() as u16 + 2).to_be_bytes(), &note, &large[2..]].concat();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.jpg");
    std::fs::write(&path, &photo).unwrap();
    let found = preview::of(&path, 1000).unwrap();
    assert_eq!(found.inside(), (0, 6, 160, 107));
    assert_eq!((found.bytes, found.lies, found.full, found.size, found.sure), (small, 3, (1500, 1000), (160, 120), false));
    std::fs::write(&path, &large).unwrap();
    assert!(preview::of(&path, 1000).is_none());
    for i in 0..photo.len().min(700) {
        let mut hurt = photo.clone();
        hurt[i] = !hurt[i];
        std::fs::write(&path, &hurt).unwrap();
        preview::of(&path, 1000);
    }
}

#[test]
fn layers_laid_over_each_other() {
    let be = |all: &[u32]| all.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<u8>>();
    let head = |layers: &[u32]| [b"gimp xcf file\0".to_vec(), be(&[2, 1, 0]), be(&[17, 1]), vec![0], be(&[0, 0]), be(layers), be(&[0, 0])].concat();
    // Its name, how much of it is seen, where it is, and one tile as it is.
    let sheet = |at: u32, wide: u32, name: &[u8; 4], opacity: u32, x: u32, colour: [u8; 4]| {
        let list = [be(&[wide, 1, 1, 4]), name.to_vec(), be(&[6, 4, opacity, 15, 8, x, 0, 0, 0])].concat();
        let (tree, level) = (at + list.len() as u32 + 8, at + list.len() as u32 + 8 + 20);
        [list, be(&[tree, 0]), be(&[wide, 1, 4, level, 0]), be(&[wide, 1, level + 16, 0]), colour.repeat(wide as usize)].concat()
    };
    let start = head(&[0, 0]).len() as u32;
    let above = sheet(start, 1, b"top\0", 128, 1, [255, 0, 0, 255]);
    let below = sheet(start + above.len() as u32, 2, b"sea\0", 255, 0, [0, 0, 200, 255]);
    let file = [head(&[start, start + above.len() as u32]), above, below].concat();
    let r = from("a.xcf", &file, None).unwrap();
    assert_eq!((r.wide, r.high, r.deep), (2, 1, 3));
    assert_eq!(r.bytes[..3], [0, 0, 200]);
    assert!(r.bytes[3].abs_diff(128) < 3 && r.bytes[5].abs_diff(100) < 3, "{:?}", r.bytes);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.xcf"), &file).unwrap();
    assert_eq!(layers(&dir.path().join("a.xcf")).iter().map(|l| &l.name[..]).collect::<Vec<_>>(), ["top", "sea"]);
    hurt("a.xcf", &file);
}

/// Files of all kinds in the folder `OBSIDRA_PICTURES`: writes what was read as PNG to `OBSIDRA_OUT`, or damages them
/// first when there is an `OBSIDRA_HURT`.
#[test]
#[ignore = "for looking at"]
fn a_folder() {
    let (from, to) = (std::env::var("OBSIDRA_PICTURES").unwrap(), std::env::var("OBSIDRA_OUT").unwrap());
    let want = std::env::var("OBSIDRA_WANT").ok().map(|w| w.parse().unwrap());
    let mut all: Vec<_> = std::fs::read_dir(from).unwrap().flatten().map(|e| e.path()).filter(|p| knows(&end_of(p))).collect();
    all.sort();
    for path in all {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if std::env::var_os("OBSIDRA_HURT").is_some() {
            let bytes = std::fs::read(&path).unwrap();
            if (1..60_000).contains(&bytes.len()) {
                println!("{name}");
                let _ = std::panic::catch_unwind(|| hurt(&name, &bytes));
            }
            continue;
        }
        let start = std::time::Instant::now();
        let found = std::panic::catch_unwind(|| read(&path, want));
        let took = start.elapsed().as_millis();
        let out = Path::new(&to).join(format!("{name}.png"));
        match found {
            Err(_) => println!("PANIC {name}"),
            Ok(None) => println!("none  {name}"),
            Ok(Some(Found::File { bytes, lies, small })) => {
                println!("file  {name}: {} bytes, lies {lies}{}, {took} ms", bytes.len(), if small { ", small" } else { "" });
                std::fs::write(out, bytes).unwrap();
            }
            Ok(Some(Found::Pixels(r))) => {
                println!("ok    {name}: {}x{} of {:?}, {} deep, {took} ms, {} layers", r.wide, r.high, r.full, r.deep, layers(&path).len());
                let mut e = png::Encoder::new(File::create(out).unwrap(), r.wide as u32, r.high as u32);
                e.set_color(if r.deep == 4 { png::ColorType::Rgba } else { png::ColorType::Rgb });
                e.write_header().unwrap().write_image_data(&r.bytes).unwrap();
            }
        }
    }
}

#[test]
fn what_printers_ask_for() {
    let dir = tempfile::tempdir().unwrap();
    let dense = ["-density", "300", "-units", "PixelsPerInch"];
    for (name, options, deep, want) in [
        ("a.png", &[][..], 3, "Colours: RGB, 8 bits per channel|Resolution: 300 dpi"),
        ("b.png", &["-define", "png:bit-depth=16"], 4, "Colours: RGBA, 16 bits per channel|Resolution: 300 dpi"),
        ("a.jpg", &[], 3, "Colours: RGB, 8 bits per channel|Resolution: 300 dpi"),
        ("b.jpg", &["-colorspace", "CMYK"], 3, "Colours: CMYK, 8 bits per channel|Resolution: 300 dpi"),
        ("a.tif", &["-depth", "16"], 3, "Colours: RGB, 16 bits per channel|Resolution: 300 dpi"),
        ("a.psd", &[], 3, "Colours: RGB, 8 bits per channel|Resolution: 300 dpi"),
        ("a.webp", &[], 3, "Colours: RGB, 8 bits per channel"),
    ] {
        let Some(bytes) = magick(name, &[&dense[..], options].concat(), deep) else { return };
        let path = dir.path().join(name);
        let told = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            facts(&path).into_iter().map(|(n, v)| format!("{n}: {v}")).collect::<Vec<_>>().join("|")
        };
        assert_eq!(told(&bytes), want, "{name}");
        for cut in (0..bytes.len().min(400)).step_by(3) {
            told(&bytes[..cut]);
            let mut hurt = bytes.clone();
            hurt[cut] ^= 0xff;
            told(&hurt);
        }
    }
}

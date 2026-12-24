use super::*;

fn no_other(_: &Path) -> Result<Pixels> {
    bail!("not here")
}

/// Every pixel is its own place: red the column, green the row.
fn numbered(w: usize, h: usize, lies: u16) -> Pixels {
    let bytes = (0..w * h).flat_map(|i| [(i % w) as u8, (i / w) as u8, 0]).collect();
    Pixels::new(bytes, (w, h), w * 3, 3, lies).unwrap()
}

fn drawn(p: &Pixels, look: &Look) -> (usize, usize, Vec<(u8, u8)>) {
    let made = Made::new(p, look, None);
    let (w, h) = made.size();
    let mut out = vec![0; w * h * 4];
    made.rows(0, &mut out);
    (w, h, out.chunks(4).map(|p| (p[0], p[1])).collect())
}

#[test]
fn photos_that_lie_on_their_side() {
    // Three wide, two high as they are stored; the first row of what is seen, as EXIF tells it.
    let first = |lies| drawn(&numbered(3, 2, lies), &Look::default());
    let row = |lies| { let (w, _, all) = first(lies); all[..w].to_vec() };
    assert_eq!(row(1), [(0, 0), (1, 0), (2, 0)]);
    assert_eq!(row(2), [(2, 0), (1, 0), (0, 0)]);
    assert_eq!(row(3), [(2, 1), (1, 1), (0, 1)]);
    assert_eq!(row(4), [(0, 1), (1, 1), (2, 1)]);
    assert_eq!(row(5), [(0, 0), (0, 1)]);
    assert_eq!(row(6), [(0, 1), (0, 0)]);
    assert_eq!(row(7), [(2, 1), (2, 0)]);
    assert_eq!(row(8), [(2, 0), (2, 1)]);
    assert!(Pixels::new(vec![0; 17], (3, 2), 9, 3, 1).is_none());
}

#[test]
fn a_cut_stays_on_its_part() {
    let p = numbered(7, 4, 1);
    // Columns 1 to 3, rows 1 and 2.
    let mut look = Look { crop: Some(Area { x: -2.5, y: -1.0, w: 3.0, h: 2.0 }), ..Look::default() };
    assert_eq!(drawn(&p, &look), (3, 2, vec![(1, 1), (2, 1), (3, 1), (1, 2), (2, 2), (3, 2)]));
    look.turn(true);
    assert_eq!(drawn(&p, &look), (2, 3, vec![(1, 2), (1, 1), (2, 2), (2, 1), (3, 2), (3, 1)]));
    look.mirror();
    assert_eq!(drawn(&p, &look), (2, 3, vec![(1, 1), (1, 2), (2, 1), (2, 2), (3, 1), (3, 2)]));
    look.turn(false);
    look.mirror();
    // By any way around, these are the same pixels.
    let (_, _, mut all) = drawn(&p, &look);
    all.sort();
    assert_eq!(all, [(1, 1), (1, 2), (2, 1), (2, 2), (3, 1), (3, 2)]);
    for _ in 0..4 {
        look.turn(true);
    }
    let mut again = look;
    again.mirror();
    again.mirror();
    assert_eq!(again, look);
}

#[test]
fn a_straightened_picture_has_no_empty_corners() {
    for (w, h) in [(400.0, 300.0), (30.0, 900.0)] {
        for angle in [-45.0, -7.0, 0.4, 12.0, 45.0] {
            for crop in [None, Some(Area { x: -w / 2.0, y: -h / 2.0, w: w / 3.0, h: h / 2.0 })] {
                let look = Look { angle, crop, ..Look::default() };
                let a = look.area((w, h));
                assert!(look.holds((w, h), a) || a.w <= 1.0 || a.h <= 1.0, "{w} {h} {angle} {a:?}");
            }
        }
    }
    let white = Pixels::new(vec![255; 60 * 40 * 3], (60, 40), 180, 3, 1).unwrap();
    let (_, _, all) = drawn(&white, &Look { angle: 9.0, ..Look::default() });
    assert!(all.iter().all(|p| *p == (255, 255)));
}

#[test]
fn light_and_colour() {
    let of = |look: Look, c| toned(&look.tone().unwrap(), c).map(|v| (v * 100.0).round() as i32);
    assert!(Look::default().tone().is_none());
    assert!(of(Look { light: 0.5, ..Look::default() }, [0.4, 0.4, 0.4])[0] > 50);
    let grey = of(Look { colour: -1.0, ..Look::default() }, [0.9, 0.2, 0.1]);
    assert!(grey[0] == grey[1] && grey[1] == grey[2]);
    let more = of(Look { contrast: 1.0, ..Look::default() }, [0.9, 0.2, 0.46]);
    assert_eq!((more[0], more[1], more[2]), (100, 0, 46));
}

/// A photo that lies on its side, with a small picture of itself, a profile and something behind its end.
fn photo(file: &Path) {
    let source = Source { pixels: numbered(64, 48, 1), head: keep::Head::default(), quality: None };
    write(&source, &Look::default(), None, file, &Cancel::default()).unwrap();
    let plain = std::fs::read(file).unwrap();
    let exif = keep::tests::exif();
    let part = |marker: u8, body: &[u8]| [&[0xff, marker][..], &(body.len() as u16 + 2).to_be_bytes(), body].concat();
    let icc = [&b"ICC_PROFILE\0\x01\x01"[..], &[7; 16], b"RGB and so on"].concat();
    let all = [&plain[..2], &part(0xe1, &[b"Exif\0\0", &exif[..]].concat()), &part(0xe2, &icc), &part(0xe2, b"MPF\0secret"), &part(0xfe, b"said"), &plain[2..], b"secret film"].concat();
    std::fs::write(file, all).unwrap();
}

#[test]
fn what_is_cut_away_is_gone_and_the_rest_stays() {
    use std::os::unix::fs::PermissionsExt;
    let t = crate::ops::tests::dir();
    let file = t.path().join("a.jpg");
    photo(&file);
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o640)).unwrap();
    let before = std::fs::read(&file).unwrap();
    let source = read(&file, no_other).unwrap();
    // Orientation 6: what is stored 64 by 48 stands 48 by 64.
    assert_eq!((source.pixels.wide, source.pixels.high), (48, 64));
    let look = Look { crop: Some(Area { x: -24.0, y: -32.0, w: 20.0, h: 10.0 }), ..Look::default() };
    let steps = save(&file, &look, None, no_other, &Cancel::default()).unwrap();
    let after = std::fs::read(&file).unwrap();
    let has = |b: &[u8], what: &[u8]| memchr::memmem::find(b, what).is_some();
    assert!(has(&before, b"secret") && !has(&after, b"secret"));
    assert!(has(&after, b"RGB and so on") && has(&after, b"said") && has(&after, b"note"));
    let again = read(&file, no_other).unwrap();
    assert_eq!((again.pixels.wide, again.pixels.high), (20, 10));
    // Top left of what is seen is the bottom left of what is stored.
    let corner = again.pixels.at(0, 0);
    assert!(corner[0] < 8 && corner[1] > 40, "{corner:?}");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
    crate::ops::undo(&crate::ops::Undo { label: String::new(), steps }, &crate::ops::Control::default());
    assert_eq!(std::fs::read(&file).unwrap(), before);

    // The same as PNG, where the profile, the notes and every pixel stay.
    let png = t.path().join("a.png");
    save_as(&file, &png, &Look { quarters: 1, ..Look::default() }, None, no_other, &Cancel::default()).unwrap();
    let made = read(&png, no_other).unwrap();
    assert_eq!((made.pixels.wide, made.pixels.high), (64, 48));
    let old = read(&file, no_other).unwrap();
    assert_eq!(made.pixels.at(5, 7), old.pixels.at(7, 63 - 5));
    let bytes = std::fs::read(&png).unwrap();
    assert!(has(&bytes, b"iCCP") && has(&bytes, b"eXIf") && !has(&bytes, b"secret"));
    let twice = t.path().join("b.png");
    save_as(&png, &twice, &Look::default(), None, no_other, &Cancel::default()).unwrap();
    assert_eq!(read(&twice, no_other).unwrap().pixels.bytes, made.pixels.bytes);
    assert!(save_as(&png, &t.path().join("a.heic"), &Look::default(), None, no_other, &Cancel::default()).is_err());
    assert_eq!(std::fs::read_dir(t.path()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with(".obsidra")).count(), 0);
}

#[test]
fn damaged_files_are_refused() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("a.jpg");
    photo(&file);
    let whole = std::fs::read(&file).unwrap();
    for cut in (0..whole.len()).step_by(7) {
        std::fs::write(&file, &whole[..cut]).unwrap();
        let _ = read(&file, no_other);
    }
    let png = t.path().join("a.png");
    std::fs::write(&file, &whole).unwrap();
    save_as(&file, &png, &Look::default(), None, no_other, &Cancel::default()).unwrap();
    let whole = std::fs::read(&png).unwrap();
    for cut in (0..whole.len()).step_by(13) {
        std::fs::write(&png, &whole[..cut]).unwrap();
        assert!(read(&png, no_other).is_err());
    }
}

#[test]
fn a_square_stays_one() {
    for (x, angle) in [(-750.0, 0.0), (-748.5, 0.0), (-742.25, 0.0), (-300.3, 3.0), (-300.0, 3.0)] {
        let look = Look { angle, crop: Some(Area { x, y: x + 0.4, w: 594.0, h: 594.0 }), ..Look::default() };
        let area = look.area((2400.0, 1500.0));
        assert_eq!(area.w, area.h, "{x} {angle}");
        assert!(area.w >= 593.0 && area.x + 1200.0 >= 0.0 && area.y + 750.0 >= 0.0 && area.y + 750.0 + area.h <= 1500.0);
    }
}

#[test]
fn a_part_for_the_screen() {
    // Two by three, half of it to be seen, and the same lying on its side.
    let clear = Pixels::new([[200, 100, 50, 255], [0, 0, 0, 0], [10, 20, 30, 128], [40, 50, 60, 255], [9, 8, 7, 255], [1, 2, 3, 255]].concat(), (2, 3), 8, 4, 1).unwrap();
    assert_eq!(clear.for_screen((0, 0), (9, 9), 1), (2, 3, vec![50, 100, 200, 255, 0, 0, 0, 0, 15, 10, 5, 128, 60, 50, 40, 255, 7, 8, 9, 255, 3, 2, 1, 255]));
    assert_eq!(clear.for_screen((1, 1), (1, 1), 1), (1, 1, vec![60, 50, 40, 255]));
    let (w, h, small) = clear.for_screen((0, 0), (2, 3), 2);
    assert_eq!((w, h, &small[..4], &small[4..]), (1, 2, &[31, 40, 61, 159][..], &[5, 5, 5, 255][..]));
    let wide: Vec<u8> = (0..60).collect();
    let on_its_side = Pixels::new(wide.clone(), (5, 4), 15, 3, 6).unwrap();
    let upright: Vec<u8> = (0..5).flat_map(|x| (0..4).rev().flat_map(move |y| (0..3).map(move |c| (y * 15 + x * 3 + c) as u8))).collect();
    let upright = Pixels::new(upright, (4, 5), 12, 3, 1).unwrap();
    for (from, size, step) in [((0, 0), (4, 5), 1), ((1, 2), (2, 2), 1), ((0, 0), (4, 5), 2), ((0, 0), (4, 5), 3)] {
        assert_eq!(on_its_side.for_screen(from, size, step), upright.for_screen(from, size, step), "{from:?} {step}");
    }
}

#[test]
fn another_size() {
    let flat = Pixels::new(vec![77; 90 * 60 * 3], (90, 60), 270, 3, 1).unwrap();
    for (w, h) in [(45, 30), (31, 7), (1, 1), (200, 133)] {
        let made = flat.resized(w, h).unwrap();
        assert_eq!((made.wide, made.high, made.bytes.iter().all(|v| *v == 77)), (w, h, true));
    }
    // Black on the left, white on the right: it stays so, and an edge stays an edge. Clear parts lend no colour.
    let halves: Vec<u8> = (0..80 * 40).flat_map(|i| if i % 80 < 40 { [0, 0, 0, 255] } else { [255, 255, 255, 255] }).collect();
    let made = Pixels::new(halves, (80, 40), 320, 4, 6).unwrap().resized(10, 20).unwrap();
    assert_eq!((made.at(5, 2), made.at(5, 17)), (&[0, 0, 0, 255][..], &[255; 4][..]));
    let spot: Vec<u8> = (0..64).flat_map(|i| if i % 2 == 0 { [200, 10, 10, 255] } else { [0, 255, 0, 0] }).collect();
    let made = Pixels::new(spot, (8, 8), 32, 4, 1).unwrap().resized(2, 2).unwrap();
    let [r, g, b, a] = made.at(0, 0) else { unreachable!() };
    assert!(r.abs_diff(200) < 2 && g.abs_diff(10) < 2 && b.abs_diff(10) < 2 && (100..156).contains(a), "{:?}", made.at(0, 0));
    assert!(flat.resized(0, 5).is_none() && flat.resized(100_000, 100_000).is_none());
}

#[test]
fn a_copy_tells_nothing_about_anybody() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("a.jpg");
    photo(&file);
    let has = |f: &Path, what: &[u8]| memchr::memmem::find(&std::fs::read(f).unwrap(), what).is_some();
    for (keep, end) in [(true, "jpg"), (false, "jpg"), (true, "png"), (false, "png")] {
        let to = t.path().join(format!("{keep}.{end}"));
        copy(&file, &to, &Copy { size: &|(w, h)| (w / 2, h / 2), quality: 80, keep, painter: None }, no_other, &Cancel::default()).unwrap();
        assert_eq!((has(&to, b"note"), has(&to, b"Exif\0\0") || has(&to, b"eXIf")), (keep, keep), "{end}");
        // Without its profile the colours would be wrong.
        assert!(has(&to, if end == "jpg" { b"RGB and so on" } else { b"iCCP" }), "{end}");
        // It stands upright either way.
        let made = read(&to, no_other).unwrap().pixels;
        assert_eq!((made.wide, made.high), (24, 32));
    }
}

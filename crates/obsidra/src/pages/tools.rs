//! Other programs that draw pages, where they are installed: `pdftoppm` for what our own way can't draw, `ddjvu` for DjVu,
//! Ghostscript, MuPDF or libgxps for PostScript and XPS.

use obsidra_core::mark;
use super::{Kind, Opened, Picture, Put};
use crate::thumbs::sandbox::Desk;
use gtk::glib;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

type Gone<'a> = &'a dyn Fn() -> bool;

const MOST: usize = 50_000;

fn sizes(all: Vec<[f32; 2]>) -> Opened {
    if all.is_empty() { Opened::Broken } else { Opened::Ready(all) }
}

/// For a PDF that our own way can't open.
pub fn pdf_sizes(desk: &Desk, file: &Path, gone: Gone) -> Opened {
    let (Some(info), Some(_)) = (glib::find_program_in_path("pdfinfo"), glib::find_program_in_path("pdftoppm")) else { return Opened::Broken };
    if !desk.run(&info, &["-l".into(), MOST.to_string().into(), file.into()], file, gone) {
        return Opened::Broken;
    }
    // "Page    3 size: 595.28 x 841.89 pts (A4)", and "Page    3 rot:  90".
    let mut all: Vec<[f32; 2]> = vec![];
    for line in desk.said().lines().filter_map(|l| l.strip_prefix("Page ")) {
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            [_, "size:", w, "x", h, ..] => all.push([w, h].map(|n| n.parse::<f32>().ok().filter(|n| (1.0..20_000.0).contains(n)).unwrap_or(600.0))),
            [_, "rot:", "90" | "270"] => if let Some(last) = all.last_mut() { last.swap(0, 1) },
            _ => {}
        }
    }
    sizes(all)
}

pub fn djvu_sizes(desk: &Desk, file: &Path, gone: Gone) -> Opened {
    let (Some(tool), Some(_)) = (glib::find_program_in_path("djvused"), glib::find_program_in_path("ddjvu")) else {
        return Opened::Missing(mark!("Install djvulibre (djvulibre-bin on Debian and Ubuntu) to read DjVu files here.").into());
    };
    if !desk.run(&tool, &["-e".into(), "n".into(), file.into()], file, gone) {
        return Opened::Broken;
    }
    let Some(count) = desk.said().trim().parse::<usize>().ok().filter(|n| *n > 0) else { return Opened::Broken };
    let ask: String = (1..=count.min(MOST)).map(|n| format!("select {n}; size; ")).collect();
    let script = desk.at("sizes");
    if std::fs::write(&script, ask).is_err() || !desk.run(&tool, &["-f".into(), script.into(), file.into()], file, gone) {
        return Opened::Broken;
    }
    // "width=2550 height=3300", in dots; how many there are to an inch it does not say, and 300 is usual.
    let number = |line: &str, name: &str| line.split_whitespace().find_map(|p| p.strip_prefix(name)?.parse::<f32>().ok()).map(|n| (n * 0.24).clamp(1.0, 20_000.0));
    sizes(desk.said().lines().filter_map(|l| Some([number(l, "width=")?, number(l, "height=")?])).collect())
}

/// The first page as a picture.
pub fn djvu_first(desk: &Desk, file: &Path, px: i32) -> Result<Option<PathBuf>, ()> {
    let tool = glib::find_program_in_path("ddjvu").ok_or(())?;
    let args = ["-format=ppm".into(), "-page=1".into(), format!("-size={px}x{px}").into(), file.into(), desk.at("first.ppm").into()];
    Ok(desk.run(&tool, &args, file, &|| false).then(|| desk.made("first.ppm")).flatten())
}

/// Makes a PDF of PostScript or XPS, or of its first page only.
pub fn to_pdf(desk: &Desk, file: &Path, first: bool, gone: Gone) -> Result<PathBuf, Opened> {
    let made = desk.at("made.pdf");
    let ending = file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let done = if ending.ends_with("xps") {
        if let Some(tool) = glib::find_program_in_path("mutool") {
            let mut args = vec!["convert".into(), "-o".into(), made.into(), file.into()];
            args.extend(first.then(|| "1".into()));
            desk.run(&tool, &args, file, gone)
        } else if let Some(tool) = glib::find_program_in_path("xpstopdf") {
            let mut args: Vec<OsString> = if first { vec!["-l".into(), "1".into()] } else { vec![] };
            args.extend([file.into(), made.into()]);
            desk.run(&tool, &args, file, gone)
        } else {
            return Err(Opened::Missing(mark!("Install MuPDF’s tools (mupdf-tools) or libgxps to read XPS files here.").into()));
        }
    } else {
        let Some(tool) = glib::find_program_in_path("gs") else { return Err(Opened::Missing(mark!("Install Ghostscript to read PostScript files here.").into())) };
        let mut out = OsString::from("-sOutputFile=");
        out.push(&made);
        let mut args: Vec<OsString> = ["-q", "-dSAFER", "-dBATCH", "-dNOPAUSE", "-sDEVICE=pdfwrite"].map(Into::into).into();
        if ending == "eps" {
            args.push("-dEPSCrop".into());
        }
        args.extend(first.then(|| "-dLastPage=1".into()));
        args.extend([out, "-f".into(), file.into()]);
        desk.run(&tool, &args, file, gone)
    };
    desk.made("made.pdf").filter(|_| done).ok_or(Opened::Broken)
}

/// The part of the unturned page that `put` shows of the turned one. `w` and `h` are the unturned page.
fn unturned(put: Put, turn: u8, w: u32, h: u32) -> Put {
    let Put { x, y, w: pw, h: ph } = put;
    match turn % 4 {
        1 => Put { x: y, y: h.saturating_sub(x + pw), w: ph, h: pw },
        2 => Put { x: w.saturating_sub(x + pw), y: h.saturating_sub(y + ph), w: pw, h: ph },
        3 => Put { x: w.saturating_sub(y + ph), y: x, w: ph, h: pw },
        _ => put,
    }
}

fn turned(p: Picture, turn: u8) -> Picture {
    let turn = turn % 4;
    if turn == 0 {
        return p;
    }
    let (w, h) = (p.w as usize, p.h as usize);
    let (nw, nh) = if turn % 2 == 1 { (h, w) } else { (w, h) };
    let mut rgb = Vec::with_capacity(p.rgb.len());
    for y in 0..nh {
        for x in 0..nw {
            let (fx, fy) = match turn {
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            let at = (fy * w + fx) * 3;
            rgb.extend_from_slice(&p.rgb[at..at + 3]);
        }
    }
    Picture { w: nw as u32, h: nh as u32, rgb, poor: p.poor }
}

#[allow(clippy::too_many_arguments)] // One caller, and each is needed.
pub fn draw(desk: &Desk, file: &Path, kind: Kind, page: usize, turn: u8, scale: f32, put: Put, size: [f32; 2], gone: Gone) -> Option<Picture> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (w, h) = ((size[0] * scale).round().max(1.0) as u32, (size[1] * scale).round().max(1.0) as u32);
    let part = unturned(put, turn, w, h);
    let name = format!("page-{}", NEXT.fetch_add(1, Relaxed));
    let n = (page + 1).to_string();
    let (tool, args): (_, Vec<OsString>) = if kind == Kind::Djvu {
        // It counts from the bottom.
        let segment = format!("-segment={}x{}+{}+{}", part.w, part.h, part.x, h.saturating_sub(part.y + part.h));
        ("ddjvu", vec!["-format=ppm".into(), format!("-page={n}").into(), format!("-size={w}x{h}").into(), segment.into(), file.into(), desk.at(&format!("{name}.ppm")).into()])
    } else {
        let numbers = [("-x", part.x), ("-y", part.y), ("-W", part.w), ("-H", part.h), ("-scale-to-x", w), ("-scale-to-y", h)];
        let mut args: Vec<OsString> = vec!["-singlefile".into(), "-cropbox".into(), "-f".into(), n.into()];
        args.extend(numbers.into_iter().flat_map(|(k, v)| [k.into(), v.to_string().into()]));
        args.extend([file.into(), desk.at(&name).into()]);
        ("pdftoppm", args)
    };
    let done = desk.run(&glib::find_program_in_path(tool)?, &args, file, gone);
    let made = desk.made(&format!("{name}.ppm"));
    let bytes = made.as_ref().filter(|_| done).and_then(|f| std::fs::read(f).ok());
    if let Some(file) = made {
        let _ = std::fs::remove_file(file);
    }
    let bytes = bytes?;
    let (pw, ph, rgb) = ppm(&bytes)?;
    // Rounding may leave the last row or column out.
    let mut whole = vec![255; part.w as usize * part.h as usize * 3];
    for (to, from) in whole.chunks_exact_mut(part.w as usize * 3).zip(rgb.chunks_exact(pw * 3)).take(ph) {
        let n = to.len().min(from.len());
        to[..n].copy_from_slice(&from[..n]);
    }
    Some(turned(Picture { w: part.w, h: part.h, rgb: whole, poor: false }, turn))
}

fn ppm(bytes: &[u8]) -> Option<(usize, usize, &[u8])> {
    let mut rest = bytes.strip_prefix(b"P6")?;
    let mut number = || {
        rest = rest.trim_ascii_start();
        let end = rest.iter().position(|b| !b.is_ascii_digit())?;
        let n: usize = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
        rest = &rest[end..];
        Some(n)
    };
    let (w, h, most) = (number()?, number()?, number()?);
    let rgb = rest.get(1..)?;
    (w > 0 && h > 0 && most == 255 && rgb.len() >= w.checked_mul(h)?.checked_mul(3)?).then_some((w, h, rgb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_turned_pages() {
        // A page of 3 by 2 with a number in each pixel.
        let page = || Picture { w: 3, h: 2, rgb: (0..6).flat_map(|n| [n; 3]).collect(), poor: false };
        for turn in 0..4 {
            let all = turned(page(), turn);
            let part = unturned(Put { x: 1, y: 0, w: 1, h: 2 }, turn, 3, 2);
            let cut = (0..part.h).flat_map(|y| (0..part.w).map(move |x| (part.y + y) * 3 + part.x + x)).flat_map(|n| [n as u8; 3]).collect();
            let made = turned(Picture { w: part.w, h: part.h, rgb: cut, poor: false }, turn);
            let want: Vec<u8> = (0..2).map(|y| all.rgb[((y * all.w + 1) * 3) as usize]).collect();
            assert_eq!((made.w, made.h, made.rgb.chunks(3).map(|c| c[0]).collect::<Vec<_>>()), (1, 2, want), "turned {turn}");
        }
    }

    #[test]
    fn a_picture_that_lies() {
        assert_eq!(ppm(b"P6\n1 1\n255\nabc"), Some((1, 1, &b"abc"[..])));
        assert_eq!(ppm(b"P6 9999999999 9999999999 255 abc"), None);
        assert_eq!(ppm(b"P6 1"), None);
    }
}

//! What is special about a page of bytes: how a row is written and coloured, what the bytes at the cursor mean as
//! numbers and times, and the forms they are copied in.

use crate::settings;
use adw::prelude::*;
use gtk::{glib, pango};
use obsidra_core::t;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The colours of `syntax`: letters, signs that do something, and the rest. Zeros are faint.
const LETTER: u8 = 5;
const SIGN: u8 = 3;
const HIGH: u8 = 6;
const ZERO: u8 = 1;

/// Sixteen bytes as people read them, and which kind of byte stands where.
pub fn hex(row: &[u8], wide: usize) -> (String, Vec<(u32, u32, u8)>) {
    use std::fmt::Write;
    let mut out = String::with_capacity(wide * 4 + 4);
    let mut runs: Vec<(u32, u32, u8)> = vec![];
    let mut mark = |from: usize, to: usize, byte: u8| {
        let kind = match byte {
            0 => ZERO,
            0x20..=0x7e => LETTER,
            0x7f | 1..=0x1f => SIGN,
            _ => HIGH,
        };
        match runs.last_mut() {
            // Over the space in between, too.
            Some(last) if last.2 == kind && last.1 as usize + 2 >= from => last.1 = to as u32,
            _ => runs.push((from as u32, to as u32, kind)),
        }
    };
    for i in 0..wide {
        if i > 0 && i % 8 == 0 {
            out.push(' ');
        }
        match row.get(i) {
            Some(b) => {
                mark(out.len(), out.len() + 2, *b);
                let _ = write!(out, "{b:02x} ");
            }
            None => out.push_str("   "),
        }
    }
    out.push(' ');
    for b in row {
        let letter = if (0x20..0x7f).contains(b) { *b as char } else { '·' };
        mark(out.len(), out.len() + letter.len_utf8(), *b);
        out.push(letter);
    }
    (out, runs)
}

/// The column of a byte in the first half and in the second.
pub fn columns(i: usize, wide: usize) -> (usize, usize) {
    (i * 3 + i / 8, wide * 3 + (wide - 1) / 8 + 1 + i)
}

/// "0x1f40", "1f40h", "8000", and from where the cursor is: "+16", "-0x10". "end-16" counts from the end.
pub fn offset(text: &str, now: u64, len: u64) -> Option<u64> {
    let text = text.trim().to_lowercase().replace(['_', ' ', ','], "");
    let number = |t: &str| match (t.strip_prefix("0x"), t.strip_suffix('h')) {
        (Some(hex), _) | (_, Some(hex)) => u64::from_str_radix(hex, 16).ok(),
        // With such letters in it nothing else can be meant.
        _ => t.parse().ok().or_else(|| u64::from_str_radix(t, 16).ok()),
    };
    let (base, rest) = match text.strip_prefix("end") {
        Some("") => return Some(len),
        Some(rest) => (len, rest),
        None => (now, text.as_str()),
    };
    let to = match (rest.strip_prefix('+'), rest.strip_prefix(['-', '−'])) {
        (Some(by), _) => base.checked_add(number(by)?)?,
        (_, Some(by)) => base.saturating_sub(number(by)?),
        _ if base == len && text.starts_with("end") => return None,
        _ => number(rest)?,
    };
    Some(to.min(len))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Form {
    Hex,
    C,
    Text,
    Base64,
}

/// Bytes as they are pasted elsewhere.
pub fn written(bytes: &[u8], form: Form) -> String {
    use std::fmt::Write;
    match form {
        Form::Hex => {
            let mut out = String::with_capacity(bytes.len() * 3);
            for (i, b) in bytes.iter().enumerate() {
                let _ = write!(out, "{}{b:02x}", if i > 0 { " " } else { "" });
            }
            out
        }
        Form::C => {
            let mut out = format!("const unsigned char data[{}] = {{", bytes.len());
            for (i, b) in bytes.iter().enumerate() {
                let _ = write!(out, "{}0x{b:02x},", if i % 12 == 0 { "\n    " } else { " " });
            }
            out + "\n};\n"
        }
        Form::Text => String::from_utf8_lossy(bytes).replace('\0', "\u{2400}"),
        Form::Base64 => glib::base64_encode(bytes).into(),
    }
}

/// What the bytes from the cursor on may mean. Empty where there are too few.
fn values(bytes: &[u8], big: bool) -> Vec<(&'static str, String)> {
    fn first<const N: usize>(bytes: &[u8], big: bool) -> Option<[u8; N]> {
        let mut some: [u8; N] = bytes.get(..N)?.try_into().ok()?;
        // From here on the smallest part comes first.
        if big {
            some.reverse();
        }
        Some(some)
    }
    let show = |v: Option<String>| v.unwrap_or_default();
    let (two, four, eight) = (first::<2>(bytes, big), first::<4>(bytes, big), first::<8>(bytes, big));
    let time = |seconds: i64| {
        let when = glib::DateTime::from_unix_utc(seconds).ok()?;
        // Only times that a file could hold: most numbers are none.
        (when.year() < 3000 && when.year() > 1900).then(|| when.format("%Y-%m-%d %H:%M:%S").ok().map(Into::into)).flatten()
    };
    let real = |v: f64, short: String, long: String| if v == 0.0 || (1e-5..1e15).contains(&v.abs()) { short } else { long };
    let letter = bytes.utf8_chunks().next().and_then(|c| c.valid().chars().next()).filter(|c| !c.is_control());
    vec![
        (t!("Binary"), show(bytes.first().map(|b| format!("{b:08b}")))),
        (t!("Character"), show(letter.map(|c| format!("{c}  U+{:04X}", c as u32)))),
        ("int8", show(bytes.first().map(|b| (*b as i8).to_string()))),
        ("uint8", show(bytes.first().map(u8::to_string))),
        ("int16", show(two.map(|b| i16::from_le_bytes(b).to_string()))),
        ("uint16", show(two.map(|b| u16::from_le_bytes(b).to_string()))),
        ("int32", show(four.map(|b| i32::from_le_bytes(b).to_string()))),
        ("uint32", show(four.map(|b| u32::from_le_bytes(b).to_string()))),
        ("int64", show(eight.map(|b| i64::from_le_bytes(b).to_string()))),
        ("uint64", show(eight.map(|b| u64::from_le_bytes(b).to_string()))),
        ("float32", show(four.map(|b| f32::from_le_bytes(b)).map(|v| real(f64::from(v), v.to_string(), format!("{v:e}"))))),
        ("float64", show(eight.map(|b| f64::from_le_bytes(b)).map(|v| real(v, v.to_string(), format!("{v:e}"))))),
        (t!("Time, 32 bits"), show(four.and_then(|b| time(i64::from(u32::from_le_bytes(b)))))),
        (t!("Time, 64 bits"), show(eight.and_then(|b| time(i64::from_le_bytes(b))))),
    ]
}

/// The meaning of the bytes at the cursor, at the side of the page.
pub struct Values {
    pub widget: gtk::Box,
    place: gtk::Label,
    rows: Vec<(gtk::Button, gtk::Label)>,
    big: Cell<bool>,
    bytes: RefCell<Vec<u8>>,
}

impl Values {
    pub fn new(copied: impl Fn(&str) + 'static) -> Rc<Self> {
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).css_classes(["byte-values"]).build();
        let place = gtk::Label::builder().xalign(0.0).css_classes(["soft", "caption", "byte-place"]).ellipsize(pango::EllipsizeMode::End).build();
        let copied = Rc::new(copied);
        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let rows = values(&[], false).into_iter().map(|(name, _)| {
            let line = gtk::Box::builder().spacing(8).build();
            line.append(&gtk::Label::builder().label(name).xalign(0.0).width_chars(11).css_classes(["soft", "caption"]).build());
            let value = gtk::Label::builder().xalign(1.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).css_classes(["monospace"]).build();
            line.append(&value);
            let button = gtk::Button::builder().child(&line).css_classes(["flat", "byte-value"]).tooltip_text(t!("Copy")).focus_on_click(false).build();
            let copied = copied.clone();
            button.connect_clicked(glib::clone!(#[weak] value, move |b| {
                b.clipboard().set_text(&value.label());
                copied(&value.label());
            }));
            list.append(&button);
            (button, value)
        }).collect();
        let big = settings::get().editor.big_endian;
        let order = gtk::Box::builder().css_classes(["linked"]).homogeneous(true).build();
        let little = gtk::ToggleButton::builder().label(t!("Little-endian")).tooltip_text(t!("The smallest byte comes first, as on nearly every computer")).active(!big).focus_on_click(false).build();
        let large = gtk::ToggleButton::builder().label(t!("Big-endian")).tooltip_text(t!("The largest byte comes first, as in network data")).group(&little).active(big).focus_on_click(false).build();
        order.append(&little);
        order.append(&large);
        widget.append(&order);
        widget.append(&place);
        widget.append(&list);
        let all = Rc::new(Values { widget, place, rows, big: Cell::new(big), bytes: RefCell::default() });
        large.connect_toggled(glib::clone!(#[weak] all, move |b| {
            all.big.set(b.is_active());
            settings::update(|s| s.editor.big_endian = b.is_active());
            all.fill();
        }));
        all.fill();
        all
    }

    /// The bytes from the cursor on, and how many are selected.
    pub fn show(&self, at: u64, bytes: Vec<u8>, picked: u64) {
        self.place.set_label(&if picked > 1 {
            t!("Offset {at}, {picked} bytes selected", at = format!("{at} (0x{at:x})"), picked)
        } else {
            t!("Offset {at}", at = format!("{at} (0x{at:x})"))
        });
        if *self.bytes.borrow() != bytes {
            self.bytes.replace(bytes);
            self.fill();
        }
    }

    fn fill(&self) {
        for ((button, label), (name, value)) in self.rows.iter().zip(values(&self.bytes.borrow(), self.big.get())) {
            button.set_sensitive(!value.is_empty());
            button.update_property(&[gtk::accessible::Property::Label(&format!("{name}: {value}"))]);
            label.set_label(if value.is_empty() { "–" } else { &value });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_people_type() {
        let go = |t| offset(t, 100, 1000);
        assert_eq!([go("0x10"), go("10h"), go("16"), go("ff"), go("+16"), go("-0x10"), go("end-10"), go("END"), go("9999")], [16, 16, 16, 255, 116, 84, 990, 1000, 1000].map(Some));
        assert_eq!([go(""), go("xyz"), go("end5"), go("+"), go("0x")], [None; 5]);
    }

    #[test]
    fn numbers_and_times() {
        let of = |bytes: &[u8], big, name: &str| values(bytes, big).into_iter().find(|v| v.0 == name).unwrap().1;
        let bytes = 1_700_000_000u32.to_le_bytes();
        assert_eq!(of(&bytes, false, "Time, 32 bits"), "2023-11-14 22:13:20");
        assert_eq!(of(&bytes, false, "int64"), "");
        assert_eq!((of(b"\xff\xfe", false, "int16"), of(b"\xff\xfe", true, "int16")), ("-257".into(), "-2".into()));
        assert_eq!(of(&1.5f64.to_be_bytes(), true, "float64"), "1.5");
        assert_eq!(of("é".as_bytes(), false, "Character"), "é  U+00E9");
        for n in 0..16 {
            values(&vec![0xff; n], n % 2 == 0);
        }
    }

    #[test]
    fn rows_and_copies() {
        let (text, runs) = hex(b"A\0\n\xffBC", 16);
        assert!(text.starts_with("41 00 0a ff 42 43 ") && text.ends_with(" A···BC"));
        assert_eq!(text.chars().nth(columns(4, 16).1), Some('B'));
        assert_eq!(text.get(columns(9, 16).0..), text.get(9 * 3 + 1..));
        assert_eq!(&runs[..2], [(0, 2, LETTER), (3, 5, ZERO)]);
        assert_eq!(written(b"\x01\xab", Form::Hex), "01 ab");
        assert_eq!(written(b"\x01\xab", Form::C), "const unsigned char data[2] = {\n    0x01, 0xab,\n};\n");
        assert_eq!(written(b"hi\0", Form::Text), "hi\u{2400}");
    }
}

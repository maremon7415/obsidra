//! Showing a font that is not installed.

use gtk::prelude::*;
use gtk::{glib, pango};
use std::ffi::{CStr, CString, c_char, c_int, c_uchar, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcConfigCreate() -> *mut c_void;
    fn FcConfigDestroy(config: *mut c_void);
    fn FcConfigAppFontAddFile(config: *mut c_void, file: *const c_uchar) -> c_int;
    fn FcFreeTypeQuery(file: *const c_uchar, id: u32, blanks: *mut c_void, count: *mut c_int) -> *mut c_void;
    fn FcPatternGetString(pattern: *const c_void, object: *const c_char, n: c_int, out: *mut *mut c_uchar) -> c_int;
    fn FcPatternDestroy(pattern: *mut c_void);
}
#[link(name = "pangoft2-1.0")]
unsafe extern "C" {
    fn pango_fc_font_map_set_config(map: *mut pango::ffi::PangoFontMap, config: *mut c_void);
    fn pango_fc_font_map_get_type() -> glib::ffi::GType;
}

/// A list of fonts that holds one file. In the app's own list every font looked at would stay, and each
/// new one would make all text of the app be measured again.
struct Alone(*mut c_void);

// SAFETY: fontconfig counts the owners of a configuration atomically, and this one never changes once it is made.
unsafe impl Send for Alone {}

impl Drop for Alone {
    fn drop(&mut self) {
        // SAFETY: gives back the one reference that `open` took.
        unsafe { FcConfigDestroy(self.0) }
    }
}

pub struct Font {
    pub family: String,
    alone: Alone,
}

impl Font {
    /// Reads the whole file, so not for the interface thread.
    pub fn open(path: &Path) -> Option<Font> {
        // Fonts of web pages can't be drawn as they are. The copy goes away with the others that were opened.
        let copy = obsidra_core::font::unpacked(path).ok()?.map(|b| obsidra_core::archive::cache_file("font.ttf", &b)).transpose().ok()?;
        let file = CString::new(copy.as_deref().unwrap_or(path).as_os_str().as_bytes()).ok()?;
        // SAFETY: `file` outlives the calls, the pattern is freed once, and the family string is copied before that.
        unsafe {
            let mut count = 0;
            let pattern = FcFreeTypeQuery(file.as_ptr().cast(), 0, std::ptr::null_mut(), &mut count);
            if pattern.is_null() {
                return None;
            }
            let mut name = std::ptr::null_mut();
            let family = (FcPatternGetString(pattern, c"family".as_ptr(), 0, &mut name) == 0).then(|| CStr::from_ptr(name.cast()).to_string_lossy().into_owned());
            FcPatternDestroy(pattern);
            let family = family?;
            let config = FcConfigCreate();
            if config.is_null() {
                return None;
            }
            let alone = Alone(config);
            (FcConfigAppFontAddFile(config, file.as_ptr().cast()) != 0).then_some(Font { family, alone })
        }
    }

    /// Knows this font and no other.
    pub fn map(&self) -> Option<pango::FontMap> {
        let map = pangocairo::FontMap::new();
        let raw: *mut pango::ffi::PangoFontMap = glib::translate::ToGlibPtr::to_glib_none(&map).0;
        // SAFETY: the map is a fontconfig one, as checked, and takes a reference of its own.
        unsafe {
            if glib::gobject_ffi::g_type_check_instance_is_a(raw.cast(), pango_fc_font_map_get_type()) == 0 {
                return None;
            }
            pango_fc_font_map_set_config(raw, self.alone.0);
        }
        Some(map)
    }

    fn look(&self, size: i32) -> pango::FontDescription {
        let mut font = pango::FontDescription::new();
        font.set_family(&self.family);
        font.set_absolute_size((size * pango::SCALE) as f64);
        font
    }
}

/// The first characters of a font that stand by themselves: letters where it has them, those of its own script first.
pub fn letters(has: impl Fn(char) -> bool, most: usize) -> String {
    // SAFETY: only looks the number up in a table.
    let is_mark = |c: char| unsafe { glib::ffi::g_unichar_ismark(c.into()) != 0 };
    let all = |fits: fn(char) -> bool| ('\u{370}'..='\u{ffff}').chain('!'..'\u{370}').filter(move |c| fits(*c)).filter(|c| has(*c) && !is_mark(*c)).take(most).collect::<String>();
    Some(all(char::is_alphabetic)).filter(|a| !a.is_empty()).unwrap_or_else(|| all(|c| !c.is_control() && !c.is_whitespace()))
}

/// A font and what to write in it, in which sizes.
pub struct Sample {
    font: Font,
    lines: Vec<(i32, String)>,
}

impl Sample {
    /// Not for the interface thread either.
    pub fn of(path: &Path) -> Option<Sample> {
        let font = Font::open(path)?;
        // A font answers nothing once its map is gone.
        let map = font.map()?;
        let loaded = map.create_context().load_font(&font.look(20))?;
        let has = |c: char| loaded.has_char(c);
        let words = obsidra_core::font::words(has);
        let lines = if words == Some(obsidra_core::font::LATIN) || words.is_none() && has('a') && has('Q') {
            [(44, "Sphinx of black quartz"), (26, "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz"), (26, "0123456789 &?!@#%*()[]{}"), (18, "Sphinx of black quartz, judge my vow."), (13, "Sphinx of black quartz, judge my vow.")]
                .map(|(size, text)| (size, text.chars().filter(|c| *c == ' ' || has(*c)).collect()))
                .into()
        } else {
            // A font for another script, or for symbols, shows the characters it really has.
            let own = letters(has, 80);
            match words {
                Some((first, sentence)) => vec![(44, first.into()), (26, sentence.into()), (26, own), (18, sentence.into()), (13, sentence.into())],
                None => vec![(44, own.chars().take(12).collect()), (26, own.clone()), (18, own)],
            }
        };
        Some(Sample { font, lines })
    }

    pub fn widget(&self) -> gtk::Box {
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).css_classes(["font-sample"]).build();
        column.append(&gtk::Label::builder().label(&self.font.family).xalign(0.0).css_classes(["soft"]).build());
        let map = self.font.map();
        for (size, text) in &self.lines {
            let attributes = pango::AttrList::new();
            attributes.insert(pango::AttrFontDesc::new(&self.font.look(*size)));
            let line = gtk::Label::builder().attributes(&attributes).wrap(true).wrap_mode(pango::WrapMode::WordChar).xalign(0.0).build();
            line.set_font_map(map.as_ref());
            line.set_label(text);
            column.append(&line);
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_is_shown_with_the_characters_it_has() {
        let path = Path::new("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
        // Not every machine has it, and a font is too large to carry for this.
        if path.exists() {
            let sample = Sample::of(path).unwrap();
            assert_eq!((sample.font.family.as_str(), sample.lines.len(), sample.lines[0].1.as_str()), ("DejaVu Sans", 5, "Sphinx of black quartz"));
        }
        assert!(Sample::of(Path::new("/dev/null")).is_none());
    }
}

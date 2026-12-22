//! Showing a font that is not installed.

use gtk::prelude::*;
use gtk::{glib, pango};
use std::path::Path;

pub fn sample(family: &str) -> gtk::Box {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).css_classes(["font-sample"]).build();
    column.append(&gtk::Label::builder().label(family).xalign(0.0).css_classes(["soft"]).build());
    let look = |size: i32| {
        let mut font = pango::FontDescription::new();
        font.set_family(family);
        font.set_absolute_size((size * pango::SCALE) as f64);
        font
    };
    let context = column.pango_context();
    let has = |c: char| context.load_font(&look(20)).is_some_and(|f| f.has_char(c));
    let lines: Vec<(i32, String)> = if has('a') && has('Q') {
        [(44, "Sphinx of black quartz"), (26, "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz"), (26, "0123456789 &?!@#%*()[]{}"), (18, "Sphinx of black quartz, judge my vow."), (13, "Sphinx of black quartz, judge my vow.")].map(|(s, t)| (s, t.into())).into()
    } else {
        // A font for another script, or for symbols, shows the characters it really has.
        let own: String = ('\u{370}'..'\u{ffff}').chain('!'..'\u{370}').filter(|c| !c.is_control() && has(*c)).take(80).collect();
        let first: String = own.chars().filter(|c| c.is_alphanumeric()).take(12).collect();
        vec![(44, first), (26, own.clone()), (18, own)]
    };
    for (size, text) in lines {
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrFontDesc::new(&look(size)));
        column.append(&gtk::Label::builder().label(text).attributes(&attributes).wrap(true).wrap_mode(pango::WrapMode::WordChar).xalign(0.0).build());
    }
    column
}

/// Makes a font file usable in this process only, and answers its family name.
pub fn family(path: &Path, map: &impl IsA<pango::FontMap>) -> Option<String> {
    use std::ffi::{CStr, CString, c_char, c_int, c_uchar, c_void};
    use std::os::unix::ffi::OsStrExt;
    #[link(name = "fontconfig")]
    unsafe extern "C" {
        fn FcConfigAppFontAddFile(config: *mut c_void, file: *const c_uchar) -> c_int;
        fn FcFreeTypeQuery(file: *const c_uchar, id: u32, blanks: *mut c_void, count: *mut c_int) -> *mut c_void;
        fn FcPatternGetString(pattern: *const c_void, object: *const c_char, n: c_int, out: *mut *mut c_uchar) -> c_int;
        fn FcPatternDestroy(pattern: *mut c_void);
    }
    #[link(name = "pangoft2-1.0")]
    unsafe extern "C" {
        fn pango_fc_font_map_config_changed(map: *mut pango::ffi::PangoFontMap);
        fn pango_fc_font_map_get_type() -> glib::ffi::GType;
    }
    let file = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `file` outlives the calls, the pattern is freed once, the family string is copied before
    // that, and the font map is only touched after checking that it is a fontconfig one.
    unsafe {
        let mut count = 0;
        let pattern = FcFreeTypeQuery(file.as_ptr().cast(), 0, std::ptr::null_mut(), &mut count);
        if pattern.is_null() {
            return None;
        }
        let mut name = std::ptr::null_mut();
        let family = (FcPatternGetString(pattern, c"family".as_ptr(), 0, &mut name) == 0).then(|| CStr::from_ptr(name.cast()).to_string_lossy().into_owned());
        FcPatternDestroy(pattern);
        if FcConfigAppFontAddFile(std::ptr::null_mut(), file.as_ptr().cast()) == 0 {
            return None;
        }
        let raw: *mut pango::ffi::PangoFontMap = glib::translate::ToGlibPtr::to_glib_none(map.as_ref()).0;
        if glib::gobject_ffi::g_type_check_instance_is_a(raw.cast(), pango_fc_font_map_get_type()) != 0 {
            pango_fc_font_map_config_changed(raw);
        }
        family
    }
}

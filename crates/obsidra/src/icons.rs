//! Our own file icons, so the app looks the same on every distro. They are drawn from paths at
//! the exact pixel size and kept as textures: a thousand rows of one type share one image.
//!
//! The colours here belong to the drawings, like the ones in an SVG file would.

use obsidra_core::{lang::tr, mark, t};
use adw::prelude::*;
use gtk::{cairo, gdk, gio, glib, gsk};
use obsidra_core::{Entry, Kind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Home,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    Desktop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Folder(Option<Place>),
    /// A folder with nothing in it, for empty states.
    Hollow,
    Image,
    Vector,
    /// The colours of a design.
    Palette,
    Video,
    Audio,
    Subtitles,
    Archive,
    Package,
    Torrent,
    /// With the label of its language, a key of `LANGUAGES`; empty for one that has none.
    Code(&'static str),
    Script,
    Web,
    Notebook,
    Text,
    Markdown,
    Log,
    Config,
    Key,
    Document,
    Book,
    Pdf,
    Sheet,
    Slides,
    Database,
    Calendar,
    Contact,
    Mail,
    Font,
    Model,
    Disk,
    Machine,
    Program,
    Unknown,
    Link,
    Broken,
    Locked,
    Shared,
}

pub struct FileType {
    pub icon: Icon,
    /// "PNG image", as the desktop calls it.
    pub label: Rc<str>,
    mime: glib::GString,
}

/// The start of a file, enough to tell what it is.
const START: u64 = 4096;
const NO_IDEA: &str = "application/octet-stream";

type Drawn = (Icon, i32, [u8; 3], bool);
/// When it was modified and its size at that time, and what it was.
type Seen = (i64, u64, Rc<FileType>);

thread_local! {
    static DRAWN: RefCell<HashMap<Drawn, gdk::Texture>> = RefCell::default();
    static TYPES: RefCell<HashMap<String, Rc<FileType>>> = RefCell::default();
    /// Files whose names say nothing, by what they start with.
    static INSIDE: RefCell<HashMap<PathBuf, Seen>> = RefCell::default();
    static PLACES: HashMap<PathBuf, Place> = places();
    static FOLDER: Rc<FileType> = Rc::new(FileType { icon: Icon::Folder(None), label: t!("Folder").into(), mime: "inode/directory".into() });
}

fn places() -> HashMap<PathBuf, Place> {
    use glib::UserDirectory as D;
    let mut map = HashMap::new();
    for (dir, place) in [
        (D::Documents, Place::Documents),
        (D::Downloads, Place::Downloads),
        (D::Pictures, Place::Pictures),
        (D::Music, Place::Music),
        (D::Videos, Place::Videos),
        (D::Desktop, Place::Desktop),
    ] {
        if let Some(path) = glib::user_special_dir(dir) {
            map.insert(path, place);
        }
    }
    // Last: folders missing from user-dirs.dirs are reported as the home folder itself.
    map.insert(glib::home_dir(), Place::Home);
    map
}

pub fn folder(path: &Path) -> Icon {
    Icon::Folder(PLACES.with(|p| p.get(path).copied()))
}

pub fn of(entry: &Entry) -> Icon {
    if entry.is_dir() { folder(&entry.path()) } else { file_type(entry).icon }
}

/// Icon and type name. Nothing is read from the disk; `look_inside` does that for names that say nothing.
pub fn file_type(entry: &Entry) -> Rc<FileType> {
    let by_name = by_name(entry);
    if by_name.mime != NO_IDEA { by_name } else { inside(entry).unwrap_or(by_name) }
}

/// Whether an editor for text does something good with it: text, code, and folders full of them.
pub fn is_for_editors(entry: &Entry) -> bool {
    use Icon::*;
    let known = file_type(entry);
    entry.is_dir() || matches!(known.icon, Code(_) | Script | Web | Notebook | Text | Markdown | Log | Config | Subtitles | Unknown) || gio::content_type_is_a(&known.mime, "text/plain") || known.mime == "image/svg+xml"
}

/// What the file holds, as far as it is known by now.
pub fn mime(entry: &Entry) -> glib::GString {
    file_type(entry).mime.clone()
}

fn inside(entry: &Entry) -> Option<Rc<FileType>> {
    INSIDE.with_borrow(|all| all.get(&entry.path()).filter(|t| (t.0, t.1) == (entry.modified, entry.size)).map(|t| t.2.clone()))
}

/// Reads the start of those files whose names say nothing, and tells when that changed something.
pub fn look_inside(entries: &[Arc<Entry>], done: impl FnOnce() + 'static) {
    let asked: Vec<_> = entries.iter().filter(|e| e.kind == Kind::File && !e.broken && e.size > 0 && inside(e).is_none()).filter_map(|e| Some(by_name(e)).filter(|t| t.mime == NO_IDEA).map(|t| (e.clone(), t))).collect();
    if asked.is_empty() {
        return;
    }
    let keep = |entry: &Entry, what| INSIDE.with_borrow_mut(|all| all.insert(entry.path(), (entry.modified, entry.size, what)));
    if INSIDE.with_borrow(|all| all.len() > 8192) {
        INSIDE.take();
    }
    // Known as what the name says until then, so nobody asks twice.
    let asked: Vec<_> = asked.into_iter().map(|(e, known)| { keep(&e, known); e }).collect();
    glib::spawn_future_local(async move {
        let look = move || {
            let start = |e: &Arc<Entry>| {
                let mut start = vec![];
                std::fs::File::open(e.path()).ok()?.take(START).read_to_end(&mut start).ok()?;
                Some(gio::content_type_guess(None::<&std::path::Path>, Some(&start[..])).0).filter(|m| m != NO_IDEA)
            };
            asked.into_iter().filter_map(|e| start(&e).map(|m| (e, m))).collect::<Vec<_>>()
        };
        let found = gio::spawn_blocking(look).await.unwrap_or_default();
        if !found.is_empty() {
            found.into_iter().for_each(|(e, mime)| {
                let named = by_name(&e);
                // An ending that we know and the system doesn't says more than "text" or "Zip archive".
                let what = if named.icon == Icon::Unknown { let known = by_mime(&mime); described(mime, known) } else { FileType { icon: named.icon, label: named.label.clone(), mime } };
                keep(&e, Rc::new(what));
            });
            done();
        }
    });
}

fn by_name(entry: &Entry) -> Rc<FileType> {
    if entry.is_dir() {
        return FOLDER.with(Rc::clone);
    }
    let ext = entry.extension();
    let program = ext.is_empty() && entry.kind == Kind::File && entry.mode & 0o111 != 0;
    let key = match (entry.kind, ext.is_empty()) {
        (Kind::Special, _) => "|special".into(),
        _ if entry.broken => "|broken".into(),
        _ if program => "|program".into(),
        (_, true) => entry.display_name().into_owned(),
        _ => ext,
    };
    if let Some(known) = TYPES.with_borrow(|t| t.get(&key).cloned()) {
        return known;
    }
    let made = Rc::new(match key.as_str() {
        "|special" => FileType { icon: Icon::Unknown, label: t!("Device or pipe").into(), mime: "inode/blockdevice".into() },
        "|broken" => FileType { icon: Icon::Unknown, label: t!("Broken link").into(), mime: "inode/symlink".into() },
        "|program" => FileType { icon: Icon::Program, label: t!("Program").into(), mime: "application/x-executable".into() },
        _ => guess(&entry.name.to_string_lossy(), &key),
    });
    TYPES.with_borrow_mut(|t| {
        // Names without an extension are keys of their own; don't let them pile up.
        if t.len() > 4096 {
            t.clear();
        }
        t.insert(key, made.clone());
    });
    made
}

fn guess(name: &str, ext: &str) -> FileType {
    let (mime, _) = gio::content_type_guess(Some(name), None::<&[u8]>);
    let known = if obsidra_core::kinds::package::is_arch(name) { Some(Icon::Package) } else { by_extension(ext) };
    if known == Some(Icon::Palette) {
        return FileType { icon: Icon::Palette, label: t!("Colour palette").into(), mime };
    }
    if mime == NO_IDEA {
        let label = if name.len() > ext.len() { t!("{ending} file", ending = ext.to_uppercase()) } else { t!("File").into() };
        return FileType { icon: known.unwrap_or(Icon::Unknown), label: label.into(), mime };
    }
    described(mime, known)
}

fn described(mime: glib::GString, known: Option<Icon>) -> FileType {
    // The system takes "ts" for a translation of a Qt program.
    let text = if known == Some(Icon::Code("TS")) { t!("TypeScript source code").into() } else { describe(&mime) };
    let mut letters = text.chars();
    let label = letters.next().map_or_else(String::new, |c| c.to_uppercase().chain(letters).collect());
    let icon = known.unwrap_or_else(|| match mime.split('/').next().unwrap_or_default() {
        "image" => Icon::Image,
        "video" => Icon::Video,
        "audio" => Icon::Audio,
        "font" => Icon::Font,
        "model" => Icon::Model,
        "message" => Icon::Mail,
        "text" => Icon::Text,
        _ if gio::content_type_is_a(&mime, "text/plain") => Icon::Code(""),
        _ => Icon::Unknown,
    });
    FileType { icon, label: label.into(), mime }
}

/// What the desktop calls a type of file: "PNG image". Its own list knows few languages, so ours helps where it stays English.
pub fn describe(mime: &str) -> String {
    let text = gio::content_type_get_description(mime).to_string();
    if obsidra_core::lang::now().is_none() {
        return text;
    }
    const WHOLE: [&str; 7] = [mark!("Plain text document"), mark!("Folder"), mark!("Unknown"), mark!("Desktop entry"), mark!("Application log"), mark!("Electronic book document"), mark!("Raw CD image")];
    if WHOLE.contains(&text.as_str()) {
        return tr(&text).into();
    }
    match text.rsplit_once(' ') {
        Some((name, "image")) => t!("{name} image", name),
        Some((name, "video")) => t!("{name} video", name),
        Some((name, "audio")) => t!("{name} audio", name),
        Some((name, "document")) => t!("{name} document", name),
        Some((name, "spreadsheet")) => t!("{name} spreadsheet", name),
        Some((name, "presentation")) => t!("{name} presentation", name),
        Some((name, "archive")) => t!("{name} archive", name),
        Some((name, "package")) => t!("{name} package", name),
        Some((name, "script")) => t!("{name} script", name),
        Some((name, "program")) => t!("{name} program", name),
        Some((name, "font")) => t!("{name} font", name),
        Some((name, "database")) => t!("{name} database", name),
        Some((name, "code")) if name.ends_with(" source") => t!("{name} source code", name = name.trim_end_matches(" source")),
        _ => text,
    }
}

/// The same for a file whose contents were looked at too. An ending that only we know says more than those.
pub fn describe_file(entry: &Entry, mime: &str) -> String {
    let named = by_name(entry);
    if (named.mime == NO_IDEA && named.icon != Icon::Unknown) || named.icon == Icon::Palette { named.label.to_string() } else { describe(mime) }
}

/// The icon for a file that is only known by its name.
pub fn named(name: &str) -> Icon {
    let last = name.rsplit('/').next().unwrap_or(name);
    guess(last, &Path::new(last).extension().map_or(last.into(), |e| e.to_string_lossy().to_lowercase())).icon
}

/// Endings, the label on the sheet, what of it fits at small sizes, and the colour.
type Language = (&'static [&'static str], &'static str, &'static str, [u8; 3]);
const LANGUAGES: &[Language] = &[
    (&["rs"], "RS", "RS", [206, 112, 72]),
    (&["py", "pyw", "pyi"], "PY", "PY", [74, 134, 190]),
    (&["js", "mjs", "cjs", "jsx"], "JS", "JS", [206, 166, 42]),
    (&["ts", "tsx", "cts"], "TS", "TS", [60, 124, 204]),
    (&["go"], "GO", "GO", [46, 164, 190]),
    (&["c"], "C", "C", [100, 128, 180]),
    (&["h", "hh", "hpp", "hxx"], "H", "H", [140, 122, 188]),
    (&["cc", "cpp", "cxx"], "C++", "C+", [76, 112, 190]),
    (&["cs"], "C#", "C#", [128, 92, 176]),
    (&["java"], "JAVA", "JA", [204, 96, 66]),
    (&["kt", "kts"], "KT", "KT", [160, 100, 212]),
    (&["rb"], "RB", "RB", [196, 66, 66]),
    (&["php"], "PHP", "PH", [118, 124, 184]),
    (&["lua"], "LUA", "LU", [82, 96, 190]),
    (&["swift"], "SW", "SW", [226, 106, 62]),
    (&["zig"], "ZIG", "ZG", [218, 150, 44]),
    (&["dart"], "DART", "DA", [40, 152, 178]),
    (&["ex", "exs"], "EX", "EX", [132, 88, 156]),
    (&["hs"], "HS", "HS", [132, 104, 172]),
    (&["nix"], "NIX", "NX", [94, 138, 200]),
    (&["css"], "CSS", "CS", [66, 120, 206]),
    (&["scss", "sass", "less"], "SCSS", "SC", [198, 98, 146]),
    (&["vue", "svelte"], "VUE", "VU", [70, 168, 122]),
    (&["json", "jsonc", "json5"], "{}", "{}", [176, 142, 70]),
    (&["xml", "xsl", "xsd"], "XML", "XM", [96, 156, 98]),
    (&["yaml", "yml"], "YAML", "YA", [190, 88, 104]),
    (&["toml"], "TOML", "TO", [156, 104, 72]),
    (&["sql"], "SQL", "SQ", [66, 150, 150]),
    (&["qml"], "QML", "QM", [88, 164, 80]),
];

/// Types that are known by the start of a file.
fn by_mime(mime: &str) -> Option<Icon> {
    by_extension(match mime {
        "application/zip" | "application/x-tar" | "application/gzip" | "application/x-xz" | "application/x-bzip2" | "application/zstd" | "application/x-7z-compressed" | "application/vnd.rar" => "zip",
        "application/vnd.debian.binary-package" | "application/x-rpm" => "deb",
        "application/pdf" | "application/postscript" => "pdf",
        "application/vnd.sqlite3" | "application/x-sqlite3" => "db",
        "application/x-shellscript" | "text/x-shellscript" => "sh",
        "application/x-executable" | "application/x-sharedlib" | "application/x-pie-executable" => "bin",
        "application/epub+zip" => "epub",
        "application/msword" | "application/rtf" | "application/vnd.openxmlformats-officedocument.wordprocessingml.document" | "application/vnd.oasis.opendocument.text" => "docx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" | "application/vnd.oasis.opendocument.spreadsheet" => "xlsx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" | "application/vnd.oasis.opendocument.presentation" => "pptx",
        "application/x-cd-image" | "application/vnd.efi.iso" => "iso",
        "application/x-bittorrent" => "torrent",
        "image/svg+xml" => "svg",
        "text/html" => "html",
        "text/calendar" => "ics",
        "text/vcard" => "vcf",
        _ => return None,
    })
}

fn by_extension(ext: &str) -> Option<Icon> {
    if let Some(language) = LANGUAGES.iter().find(|l| l.0.contains(&ext)) {
        return Some(Icon::Code(language.1));
    }
    Some(match ext {
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz" | "tbz2" | "xz" | "txz" | "zst" | "tzst" | "lz" | "tlz" | "lz4" | "tlz4" | "lzma" | "br" | "tbr" | "z" | "taz" | "cab" | "jar" | "xar" | "lha" | "lzh" | "arj" | "cpio" | "wim" | "esd" | "swm" => Icon::Archive,
        "deb" | "rpm" | "apk" | "flatpak" | "flatpakref" | "snap" | "appimage" | "msi" | "pkg" | "xpi" => Icon::Package,
        "torrent" | "magnet" => Icon::Torrent,
        "Makefile" | "Dockerfile" | "PKGBUILD" | "Containerfile" | "Justfile" | "asm" | "s" | "r" | "jl" | "ml" | "clj" | "erl" | "vim" | "patch" | "diff" | "gradle" | "cmake" => Icon::Code(""),
        "sh" | "bash" | "fish" | "zsh" | "ps1" | "bat" | "cmd" | "pl" | "awk" => Icon::Script,
        "run" | "exe" | "desktop" | "bin" | "so" | "dll" | "o" | "ko" | "wasm" | "pyc" => Icon::Program,
        "html" | "htm" | "xhtml" | "mht" | "url" | "webloc" => Icon::Web,
        "ipynb" => Icon::Notebook,
        "md" | "markdown" | "mdx" => Icon::Markdown,
        "log" => Icon::Log,
        "txt" | "rst" | "org" | "nfo" | "LICENSE" | "README" => Icon::Text,
        "ini" | "conf" | "cfg" | "env" | "properties" | "service" | "rules" | "lock" | ".env" | ".gitignore" | ".gitconfig" | ".gitattributes" | ".editorconfig" | ".bashrc" | ".zshrc" | ".profile" | ".bash_profile"
        | ".vimrc" | ".npmrc" | ".dockerignore" => Icon::Config,
        "pem" | "crt" | "cer" | "der" | "key" | "pub" | "p12" | "pfx" | "gpg" | "pgp" | "asc" | "sig" | "kdbx" | "keystore" | "jks" => Icon::Key,
        "doc" | "docx" | "odt" | "rtf" | "pages" | "tex" => Icon::Document,
        "epub" | "mobi" | "azw" | "azw3" | "fb2" | "cbz" | "cbr" | "cb7" => Icon::Book,
        "pdf" | "ps" | "djvu" => Icon::Pdf,
        "xls" | "xlsx" | "ods" | "csv" | "tsv" | "numbers" => Icon::Sheet,
        "db" | "sqlite" | "sqlite3" | "db3" | "parquet" | "mdb" | "accdb" | "dbf" => Icon::Database,
        "ppt" | "pptx" | "odp" => Icon::Slides,
        "ics" | "ical" => Icon::Calendar,
        "vcf" | "vcard" => Icon::Contact,
        "eml" | "msg" | "mbox" => Icon::Mail,
        "ttf" | "otf" | "woff" | "woff2" | "ttc" | "otc" => Icon::Font,
        "stl" | "obj" | "3mf" | "gltf" | "glb" | "fbx" | "dae" | "blend" | "ply" | "step" | "stp" | "iges" | "igs" | "dwg" | "dxf" | "skp" | "scad" | "usdz" | "fcstd" => Icon::Model,
        "iso" | "img" | "dmg" | "cue" | "nrg" | "squashfs" | "sfs" | "udf" => Icon::Disk,
        "qcow2" | "vdi" | "vmdk" | "vhd" | "vhdx" | "ova" | "ovf" | "vbox" => Icon::Machine,
        "srt" | "vtt" | "ass" | "ssa" | "sub" => Icon::Subtitles,
        "ts2" | "mts" | "mkv" | "mp4" | "webm" | "mov" | "avi" | "m4v" | "flv" | "wmv" | "mpg" | "mpeg" | "ogv" | "m2ts" => Icon::Video,
        "svg" | "svgz" | "ai" | "eps" | "cdr" | "odg" | "afdesign" | "sketch" | "xd" => Icon::Vector,
        "xcf" | "psd" | "psb" | "kra" | "krz" | "ora" | "procreate" | "afphoto" | "afpub" | "af" | "qoi" | "ff" | "pam" | "pfm" | "icns" | "exr" | "hdr" | "dds" | "tga" => Icon::Image,
        "gpl" | "aco" | "kpl" | "soc" | "sketchpalette" => Icon::Palette,
        _ => return None,
    })
}

thread_local! {
    /// The icons of other programs: the desktop's own theme. The display's theme knows only ours.
    static OUTSIDE: gtk::IconTheme = {
        let theme = gtk::IconTheme::new();
        if let Some(settings) = gtk::Settings::default() {
            settings.bind_property("gtk-icon-theme-name", &theme, "theme-name").sync_create().build();
        }
        theme
    };
}

/// Our symbolic icons first, for GTK's own widgets too, and nothing from the disk: any other theme would win
/// over the resources, however it is called.
pub fn only_ours(display: &gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    let ours = format!("{}/icons", crate::RESOURCES);
    // Up to version 4.18 GTK has its icons also as small PNGs, which win over any drawing. All that it shows is among ours.
    let stubborn = gio::resources_get_info("/org/gtk/libgtk/icons/16x16/actions/list-add-symbolic.symbolic.png", gio::ResourceLookupFlags::NONE).is_ok();
    let rest = if stubborn { vec![] } else { theme.resource_path() };
    let paths: Vec<&str> = std::iter::once(ours.as_str()).chain(rest.iter().map(|p| p.as_str()).filter(|p| *p != ours)).collect();
    theme.set_resource_path(&paths);
    theme.set_search_path(&[]);
}

/// The file of an icon in the desktop's theme.
pub fn outside_file(name: &str) -> Option<PathBuf> {
    OUTSIDE.with(|t| t.has_icon(name).then(|| t.lookup_icon(name, &[], 256, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty())))?.file()?.path()
}

/// The icon of another program.
pub fn outside(icon: Option<&gio::Icon>, px: i32) -> gtk::Image {
    let image = gtk::Image::builder().pixel_size(px).build();
    match icon.filter(|i| OUTSIDE.with(|t| t.has_gicon(*i))) {
        Some(icon) => image.set_paintable(Some(&OUTSIDE.with(|t| t.lookup_by_gicon(icon, px, image.scale_factor().max(2), image.direction(), gtk::IconLookupFlags::empty())))),
        None => image.set_icon_name(Some("application-x-executable-symbolic")),
    }
    image
}

/// What a drive or a place says it looks like, in our drawing. A picture that lies on the drive itself stays.
pub fn drive(icon: gio::Icon, network: bool) -> gio::Icon {
    let Some(themed) = icon.downcast_ref::<gio::ThemedIcon>() else { return icon };
    let ours = gtk::IconTheme::for_display(&gdk::Display::default().expect("a display"));
    let known = themed.names().into_iter().find(|n| n.ends_with("-symbolic") && ours.has_icon(n));
    gio::ThemedIcon::new(known.as_deref().unwrap_or(if network { "folder-remote-symbolic" } else { "drive-harddisk-symbolic" })).upcast()
}

/// The icon as a widget, drawn anew when the colours or the screen change.
pub fn image(icon: Icon, px: i32) -> gtk::Image {
    let image = gtk::Image::builder().pixel_size(px).build();
    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    let draw = move |image: &gtk::Image| {
        let accent = image.style_context().lookup_color("accent_bg_color").unwrap_or(gdk::RGBA::WHITE);
        image.set_paintable(Some(&texture(icon, px * image.scale_factor(), &accent, adw::StyleManager::default().is_dark())));
    };
    draw(&image);
    image.connect_map(draw);
    image.connect_scale_factor_notify(draw);
    adw::StyleManager::default().connect_closure("notify::dark", false, glib::closure_local!(#[watch] image, move |_: adw::StyleManager, _: glib::ParamSpec| draw(image)));
    image
}

/// The icon at `px` real pixels, tinted with the accent.
pub fn texture(icon: Icon, px: i32, accent: &gdk::RGBA, dark: bool) -> gdk::Texture {
    let tint = [accent.red(), accent.green(), accent.blue()].map(|c| (c * 255.0) as u8);
    let key = (icon, px, tint, dark);
    if let Some(t) = DRAWN.with_borrow(|d| d.get(&key).cloned()) {
        return t;
    }
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, px, px).expect("a small image");
    {
        let cr = cairo::Context::new(&surface).expect("a fresh surface");
        cr.scale(px as f64 / 64.0, px as f64 / 64.0);
        draw(&cr, icon, px, tint.map(|c| c as f64 / 255.0), dark);
    }
    let stride = surface.stride() as usize;
    let bytes = glib::Bytes::from(&*surface.data().expect("nothing else draws on it"));
    let made: gdk::Texture = gdk::MemoryTexture::new(px, px, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, stride).upcast();
    DRAWN.with_borrow_mut(|d| {
        // Zooming and changing the accent leave old sizes behind.
        if d.len() > 256 {
            d.clear();
        }
        d.insert(key, made.clone());
    });
    made
}

type Rgb = [f64; 3];
const WHITE: Rgb = [1.0, 1.0, 1.0];
const BLACK: Rgb = [0.0, 0.0, 0.0];

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn path(cr: &cairo::Context, d: &str) {
    cr.new_path();
    gsk::Path::parse(d).expect("our own path").to_cairo(cr);
}

fn ink(cr: &cairo::Context, c: Rgb, a: f64) {
    cr.set_source_rgba(c[0], c[1], c[2], a);
}

/// Fills the current path from `top` to `bottom`.
fn shade(cr: &cairo::Context, y: (f64, f64), top: Rgb, bottom: Rgb) {
    let g = cairo::LinearGradient::new(0.0, y.0, 0.0, y.1);
    g.add_color_stop_rgb(0.0, top[0], top[1], top[2]);
    g.add_color_stop_rgb(1.0, bottom[0], bottom[1], bottom[2]);
    cr.set_source(&g).expect("a gradient");
    let _ = cr.fill_preserve();
}

enum Glyph {
    Fill(&'static str),
    Line(&'static str),
}
use Glyph::{Fill, Line};

/// Drawn in a 24 by 24 box.
fn glyph(cr: &cairo::Context, shapes: &[Glyph], center: (f64, f64), scale: f64, weight: f64, color: Rgb, alpha: f64) {
    let _ = cr.save();
    cr.translate(center.0 - 12.0 * scale, center.1 - 12.0 * scale);
    cr.scale(scale, scale);
    cr.set_line_width(weight);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    ink(cr, color, alpha);
    for shape in shapes {
        match shape {
            Fill(d) => {
                path(cr, d);
                let _ = cr.fill();
            }
            Line(d) => {
                path(cr, d);
                let _ = cr.stroke();
            }
        }
    }
    let _ = cr.restore();
}

fn draw(cr: &cairo::Context, icon: Icon, px: i32, accent: Rgb, dark: bool) {
    let small = px <= 26;
    let hue = |r: u8, g: u8, b: u8| [r, g, b].map(|c| c as f64 / 255.0);
    let (color, shapes): (Rgb, &[Glyph]) = match icon {
        Icon::Folder(place) => return draw_folder(cr, place, small, accent),
        Icon::Hollow => return draw_hollow(cr, accent, dark),
        Icon::Link => return draw_badge(cr, accent, &[Line("M8 16 L16 8 M9 8 H16 V15")]),
        Icon::Broken => return draw_badge(cr, hue(208, 82, 66), &[Line("M8 8 L16 16 M16 8 L8 16")]),
        Icon::Locked => return draw_badge(cr, hue(104, 113, 122), &[Fill("M7 11 H17 V18 H7 Z"), Line("M9 11 V8.5 A3 3 0 0 1 15 8.5 V11")]),
        Icon::Shared => return draw_badge(cr, accent, &[Fill("M9.5 5 H14.5 V10 H9.5 Z M4.5 14 H9.5 V19 H4.5 Z M14.5 14 H19.5 V19 H14.5 Z"), Line("M12 10 V12 M7 14 V12 H17 V14")]),
        Icon::Image => (hue(76, 175, 150), &[Fill("M2 19 L9 8.5 L13.5 15 L16 11.5 L22 19 Z"), Fill("M18.5 4 A2.3 2.3 0 1 1 18.4 4 Z")]),
        Icon::Video => (hue(150, 108, 196), &[Fill("M7 4 L20 12 L7 20 Z"), Line("M7 4 L20 12 L7 20 Z")]),
        Icon::Audio => (hue(222, 106, 134), &[Line("M3 10.5 V13.5 M7.5 7 V17 M12 3.5 V20.5 M16.5 8 V16 M21 10.5 V13.5")]),
        Icon::Archive => (hue(204, 150, 62), &[Fill("M12 2 H16 V5.5 H12 Z M8 5.5 H12 V9 H8 Z M12 9 H16 V12.5 H12 Z"), Line("M8.5 15 H15.5 V21 H8.5 Z")]),
        Icon::Code(label) => return draw_code(cr, label, small, dark),
        Icon::Vector => (hue(226, 140, 48), &[Line("M5 18 C5 10 11 5 19 5 M5 5 H12 M19 12 V19"), Fill("M2.5 15.5 H7.5 V20.5 H2.5 Z M16.5 2.5 H21.5 V7.5 H16.5 Z")]),
        Icon::Palette => (hue(214, 104, 92), &[Line("M12 3 A9 9 0 1 0 12 21 C13.6 21 14.2 19.9 14 18.7 C13.6 16.7 14.6 15.4 16.6 15.4 H18.2 C20 15.4 21 14.2 21 12 C21 7 17 3 12 3 Z"), Fill("M7.6 10.6 A1.6 1.6 0 1 1 7.5 10.6 Z M12 6.2 A1.6 1.6 0 1 1 11.9 6.2 Z M16.6 9.4 A1.6 1.6 0 1 1 16.5 9.4 Z")]),
        Icon::Subtitles => (hue(120, 118, 206), &[Line("M2.5 4.5 H21.5 V19.5 H2.5 Z M6 11.5 H10 M13 11.5 H18 M6 15.5 H13 M16 15.5 H18")]),
        Icon::Package => (hue(192, 112, 66), &[Line("M3 8.5 L6 3.5 H18 L21 8.5 V20.5 H3 Z M3 8.5 H21"), Fill("M9.5 8.5 H14.5 V15 L12 13 L9.5 15 Z")]),
        Icon::Torrent => (hue(82, 164, 88), &[Line("M12 3 V14 M7 9.5 L12 14.5 L17 9.5 M3 15 V20.5 H21 V15")]),
        Icon::Script => (hue(78, 160, 120), &[Line("M4 6 L10 12 L4 18 M13 18.5 H21")]),
        Icon::Web => (hue(62, 146, 208), &[Line("M21 12 A9 9 0 1 1 3 12 A9 9 0 1 1 21 12 Z M3 12 H21 M12 3 C7 8 7 16 12 21 M12 3 C17 8 17 16 12 21")]),
        Icon::Notebook => (hue(228, 128, 56), &[Line("M6 3 H20 V21 H6 Z M3 7.5 H8.5 M3 12 H8.5 M3 16.5 H8.5 M12 8 H16.5 M12 12 H16.5")]),
        Icon::Markdown => (hue(98, 124, 158), &[Line("M2.5 17.5 V6.5 L7 12 L11.5 6.5 V17.5 M18 6.5 V17 M14.5 13.5 L18 17.2 L21.5 13.5")]),
        Icon::Log => (hue(150, 128, 100), &[Line("M9 5.5 H21 M9 12 H21 M9 18.5 H16"), Fill("M2.5 3.5 H6 V7.5 H2.5 Z M2.5 10 H6 V14 H2.5 Z M2.5 16.5 H6 V20.5 H2.5 Z")]),
        Icon::Config => (hue(104, 142, 150), &[Line("M3 6 H12 M18 6 H21 M3 12 H5 M11 12 H21 M3 18 H12 M18 18 H21"), Fill("M13 3 H17.5 V9 H13 Z M6 9 H10.5 V15 H6 Z M13 15 H17.5 V21 H13 Z")]),
        Icon::Key => (hue(204, 164, 48), &[Line("M12.5 8 A4.8 4.8 0 1 1 2.9 8 A4.8 4.8 0 1 1 12.5 8 Z M11.2 11.4 L20.5 20.5 M17 17 L20 14 M13.5 13.6 L16 11.2")]),
        Icon::Book => (hue(172, 112, 78), &[Line("M12 6.5 L9 4 H2.5 V18 H9 L12 20.5 L15 18 H21.5 V4 H15 Z M12 6.5 V20.5")]),
        Icon::Database => (hue(58, 152, 136), &[Line("M3.5 6 A8.5 3.2 0 0 1 20.5 6 A8.5 3.2 0 0 1 3.5 6 Z M3.5 6 V18 A8.5 3.2 0 0 0 20.5 18 V6 M3.5 12 A8.5 3.2 0 0 0 20.5 12")]),
        Icon::Calendar => (hue(212, 88, 92), &[Line("M3 5 H21 V20.5 H3 Z M3 10 H21 M8 2.5 V6.5 M16 2.5 V6.5"), Fill("M13.5 13 H18 V17.5 H13.5 Z")]),
        Icon::Contact => (hue(88, 146, 204), &[Fill("M16.3 7.5 A4.3 4.3 0 1 1 7.7 7.5 A4.3 4.3 0 1 1 16.3 7.5 Z M3.5 20.5 V17.5 L7 14 H17 L20.5 17.5 V20.5 Z")]),
        Icon::Mail => (hue(74, 150, 196), &[Line("M2.5 5 H21.5 V19 H2.5 Z M2.5 5.5 L12 13 L21.5 5.5")]),
        Icon::Model => (hue(118, 128, 212), &[Line("M12 2.5 L20.5 7 V17 L12 21.5 L3.5 17 V7 Z M3.5 7 L12 11.5 L20.5 7 M12 11.5 V21.5")]),
        Icon::Machine => (hue(82, 116, 188), &[Line("M2.5 4 H21.5 V16.5 H2.5 Z M8 20.5 H16"), Fill("M6 7 H13 V13 H6 Z")]),
        Icon::Text => (hue(128, 141, 152), &[Line("M3 6 H21 M3 12 H21 M3 18 H13")]),
        Icon::Document => (hue(72, 128, 210), &[Fill("M3 4 H12 V11 H3 Z"), Line("M16 5 H21 M16 10 H21 M4 15 H21 M4 20 H15")]),
        Icon::Pdf => (hue(216, 84, 72), &[Line("M3.5 20 C9 17 12.5 10 12 4.5 C11.8 2.5 9.8 3 10.3 5.5 C11.3 11 15 15.5 20.5 16 C22 16.2 21.8 14 19.5 14 C13 14 8 16 3.5 20 Z")]),
        Icon::Sheet => (hue(74, 160, 96), &[Line("M3 4.5 H21 V19.5 H3 Z M3 9.5 H21 M3 14.5 H21 M9.5 4.5 V19.5")]),
        Icon::Slides => (hue(224, 122, 62), &[Line("M3 4 H21 V15.5 H3 Z M12 15.5 V20 M7.5 20.5 H16.5"), Fill("M7 12 V9.5 H9.5 V12 Z M11 12 V7 H13.5 V12 Z M15 12 V8.5 H17.5 V12 Z")]),
        Icon::Font => (hue(178, 112, 176), &[Line("M4 20 L12 3.5 L20 20 M7.2 14 H16.8")]),
        Icon::Disk => (hue(108, 132, 168), &[Line("M12 3 A9 9 0 1 1 11.9 3 Z M12 9.5 A2.5 2.5 0 1 1 11.9 9.5 Z")]),
        Icon::Program => (hue(92, 150, 170), &[Line("M7 3.5 H17 L22 12 L17 20.5 H7 L2 12 Z M15.3 12 A3.3 3.3 0 1 1 8.7 12 A3.3 3.3 0 1 1 15.3 12 Z")]),
        Icon::Unknown => (hue(128, 141, 152), &[]),
    };
    draw_sheet(cr, color, shapes, small, dark);
}

/// A folder cut like obsidian: the tab falls away to the right in one facet, the front rises in the other.
fn draw_folder(cr: &cairo::Context, place: Option<Place>, small: bool, accent: Rgb) {
    path(cr, "M4 15 Q4 10 9 10 H23 Q25 10 26.5 11.5 L32 17 H55 Q60 17 60 22 V49 Q60 54 55 54 H9 Q4 54 4 49 Z");
    shade(cr, (10.0, 40.0), mix(accent, BLACK, 0.22), mix(accent, BLACK, 0.42));
    path(cr, "M4 33 Q4 29 8 29 H27 Q29 29 30.4 27.6 L34.6 23.4 Q36 22 38 22 H56 Q60 22 60 26 V49 Q60 54 55 54 H9 Q4 54 4 49 Z");
    shade(cr, (22.0, 54.0), mix(accent, WHITE, 0.30), mix(accent, WHITE, 0.02));
    // Light on the cut edge.
    let _ = cr.save();
    cr.clip();
    path(cr, "M4 33 Q4 29 8 29 H27 Q29 29 30.4 27.6 L34.6 23.4 Q36 22 38 22 H56 Q60 22 60 26");
    cr.set_line_width(if small { 4.0 } else { 1.8 });
    ink(cr, WHITE, 0.38);
    let _ = cr.stroke();
    let _ = cr.restore();
    let shapes: &[Glyph] = match place {
        None => return,
        Some(Place::Home) => &[Fill("M12 3 L22 12 H19 V21 H14 V15 H10 V21 H5 V12 H2 Z")],
        Some(Place::Documents) => &[Line("M4 6 H20 M4 12 H20 M4 18 H13")],
        Some(Place::Downloads) => &[Line("M12 3 V15 M6.5 10 L12 15.5 L17.5 10 M4 20.5 H20")],
        Some(Place::Pictures) => &[Fill("M2 20 L9 8.5 L13.5 15.5 L16 12 L22 20 Z"), Fill("M18 3.5 A2.5 2.5 0 1 1 17.9 3.5 Z")],
        Some(Place::Music) => &[Fill("M7 14.5 A3.2 3.2 0 1 1 6.9 14.5 Z M17.5 12.5 A3.2 3.2 0 1 1 17.4 12.5 Z"), Line("M9.6 17.5 V5.5 L20.1 3.5 V15.5")],
        Some(Place::Videos) => &[Fill("M6.5 3.5 L20.5 12 L6.5 20.5 Z")],
        Some(Place::Desktop) => &[Line("M3 4 H21 V16 H3 Z M8 20.5 H16")],
    };
    glyph(cr, shapes, (32.0, 41.0), if small { 0.95 } else { 0.72 }, if small { 3.4 } else { 2.4 }, mix(accent, BLACK, 0.55), 0.9);
}

fn draw_hollow(cr: &cairo::Context, accent: Rgb, dark: bool) {
    let line = if dark { mix(accent, WHITE, 0.25) } else { accent };
    cr.set_line_width(1.6);
    cr.set_line_join(cairo::LineJoin::Round);
    path(cr, "M5 16 Q5 11 10 11 H23 Q25 11 26.5 12.5 L32 18 H54 Q59 18 59 23 V48 Q59 53 54 53 H10 Q5 53 5 48 Z");
    ink(cr, accent, 0.10);
    let _ = cr.fill_preserve();
    ink(cr, line, 0.55);
    let _ = cr.stroke();
    path(cr, "M5 34 Q5 30 9 30 H27 Q29 30 30.4 28.6 L34.6 24.4 Q36 23 38 23 H55 Q59 23 59 27");
    ink(cr, line, 0.9);
    let _ = cr.stroke();
}

/// The letters of the labels, in a 4 by 6 box, cut like everything else here.
fn letter(c: char) -> &'static str {
    match c {
        'A' => "M0 6 L2 0 L4 6 M0.8 4 H3.2",
        'C' => "M4 1 L3 0 H1 L0 1 V5 L1 6 H3 L4 5",
        'B' => "M0 0 H3 L4 1 V2 L3 3 L4 4 V5 L3 6 H0 Z M0 3 H3",
        'D' => "M0 0 H2.6 L4 1.4 V4.6 L2.6 6 H0 Z",
        'E' => "M4 0 H0 V6 H4 M0 3 H3",
        'G' => "M4 1 L3 0 H1 L0 1 V5 L1 6 H3 L4 5 V3.2 H2.4",
        'H' => "M0 0 V6 M4 0 V6 M0 3 H4",
        'I' => "M2 0 V6",
        'J' => "M4 0 V5 L3 6 H1 L0 5",
        'K' => "M0 0 V6 M4 0 L0 3.6 M1.4 2.4 L4 6",
        'L' => "M0 0 V6 H4",
        'M' => "M0 6 V0 L2 3 L4 0 V6",
        'N' => "M0 6 V0 L4 6 V0",
        'O' => "M1 0 H3 L4 1 V5 L3 6 H1 L0 5 V1 Z",
        'P' => "M0 6 V0 H3 L4 1 V2.4 L3 3.4 H0",
        'Q' => "M1 0 H3 L4 1 V5 L3 6 H1 L0 5 V1 Z M2.4 4.2 L4.4 6.6",
        'R' => "M0 6 V0 H3 L4 1 V2.4 L3 3.4 H0 M2 3.4 L4 6",
        'S' => "M4 1 L3 0 H1 L0 1 V2 L1 3 H3 L4 4 V5 L3 6 H1 L0 5",
        'T' => "M0 0 H4 M2 0 V6",
        'U' => "M0 0 V5 L1 6 H3 L4 5 V0",
        'V' => "M0 0 L2 6 L4 0",
        'W' => "M0 0 L1 6 L2 2.4 L3 6 L4 0",
        'X' => "M0 0 L4 6 M4 0 L0 6",
        'Y' => "M0 0 L2 3 L4 0 M2 3 V6",
        'Z' => "M0 0 H4 L0 6 H4",
        '+' => "M0 3 H4 M2 1 V5",
        '#' => "M1.5 0.4 L0.9 5.6 M3.1 0.4 L2.5 5.6 M0 2 H4 M0 4 H4",
        '{' => "M3.4 0 H2.4 L1.6 0.8 V2.2 L0.6 3 L1.6 3.8 V5.2 L2.4 6 H3.4",
        '}' => "M0.6 0 H1.6 L2.4 0.8 V2.2 L3.4 3 L2.4 3.8 V5.2 L1.6 6 H0.6",
        _ => "",
    }
}

/// The name of the language in the corner of a page of code, `w` by `h` pixels.
pub fn stamp(cr: &cairo::Context, name: &str, w: f64, h: f64) {
    let Icon::Code(label) = named(name) else { return };
    let Some(&(_, text, _, color)) = LANGUAGES.iter().find(|l| l.1 == label) else { return };
    // The letters are 4 by 6 units with 1.6 between them, in a field with 3 around them.
    let unit = h * 0.0125;
    let (wide, high) = ((text.len() as f64 * 5.6 - 1.6 + 6.0) * unit, 12.0 * unit);
    let _ = cr.save();
    cr.translate(w - wide, h - high);
    ink(cr, color.map(|c| c as f64 / 255.0), 1.0);
    cr.rectangle(0.0, 0.0, wide, high);
    let _ = cr.fill();
    ink(cr, WHITE, 1.0);
    cr.scale(unit, unit);
    cr.translate(3.0, 3.0);
    cr.set_line_width(1.25);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    for c in text.chars() {
        path(cr, letter(c));
        let _ = cr.stroke();
        cr.translate(5.6, 0.0);
    }
    let _ = cr.restore();
}

/// Source code: lines of it and the name of the language; only the name where there is no room.
fn draw_code(cr: &cairo::Context, label: &'static str, small: bool, dark: bool) {
    let known = LANGUAGES.iter().find(|l| l.1 == label);
    let color = known.map_or([86, 142, 214], |l| l.3).map(|c| c as f64 / 255.0);
    let brackets = &[Line("M7.5 6.5 L2 12 L7.5 17.5 M16.5 6.5 L22 12 L16.5 17.5 M13.7 4.5 L10.3 19.5")];
    let Some(language) = known else { return draw_sheet(cr, color, brackets, small, dark) };
    draw_sheet(cr, color, &[], small, dark);
    let color = if dark { mix(color, WHITE, 0.18) } else { mix(color, BLACK, 0.08) };
    let _ = cr.save();
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let (text, size, x, y, weight) = if small {
        let n = language.2.len() as f64;
        (language.2, 3.1, 32.0 - (n * 5.6 - 1.6) * 1.55, 28.0, 4.4)
    } else {
        ink(cr, color, 0.4);
        cr.set_line_width(2.2);
        path(cr, "M19 25 H27 M31 25 H40 M23 31 H36 M40 31 H44 M23 37 H31");
        let _ = cr.stroke();
        (language.1, if language.1.len() > 3 { 1.2 } else { 1.6 }, 19.0, 45.0, 2.4)
    };
    ink(cr, color, 1.0);
    cr.set_line_width(weight);
    for (i, c) in text.chars().enumerate() {
        let _ = cr.save();
        cr.translate(x + i as f64 * 5.6 * size, y);
        cr.scale(size, size);
        path(cr, letter(c));
        let _ = cr.restore();
        let _ = cr.stroke();
    }
    let _ = cr.restore();
}

fn draw_sheet(cr: &cairo::Context, color: Rgb, shapes: &[Glyph], small: bool, dark: bool) {
    let (top, bottom, edge) = if dark { ([0.235, 0.263, 0.298], [0.169, 0.192, 0.224], WHITE) } else { (WHITE, [0.933, 0.949, 0.945], BLACK) };
    let tint = if small { 0.22 } else { 0.05 };
    path(cr, "M11 9 Q11 4 16 4 H40 L53 17 V55 Q53 60 48 60 H16 Q11 60 11 55 Z");
    shade(cr, (4.0, 60.0), mix(top, color, tint), mix(bottom, color, tint));
    ink(cr, if small { color } else { edge }, if small { 0.6 } else { 0.15 });
    let _ = cr.save();
    cr.clip_preserve();
    cr.set_line_width(if small { 5.0 } else { 2.4 });
    let _ = cr.stroke();
    let _ = cr.restore();
    // The chipped corner carries the colour of the type.
    path(cr, "M40 4 L53 17 H44 Q40 17 40 13 Z");
    ink(cr, color, 1.0);
    let _ = cr.fill();
    let ink_color = if dark { mix(color, WHITE, 0.18) } else { mix(color, BLACK, 0.08) };
    if small {
        glyph(cr, shapes, (32.0, 38.0), 1.18, 3.6, ink_color, 1.0);
    } else {
        glyph(cr, shapes, (32.0, 38.0), 0.98, 2.1, ink_color, 1.0);
    }
}

fn draw_badge(cr: &cairo::Context, color: Rgb, shapes: &[Glyph]) {
    cr.arc(32.0, 32.0, 30.0, 0.0, std::f64::consts::TAU);
    ink(cr, color, 1.0);
    let _ = cr.fill();
    glyph(cr, shapes, (32.0, 32.0), 2.1, 3.0, WHITE, 1.0);
}

/// Every kind there is, for the sheet of all icons and the test.
#[cfg(debug_assertions)]
pub fn every() -> Vec<Icon> {
    use Icon::*;
    let places = [Place::Home, Place::Documents, Place::Downloads, Place::Pictures, Place::Music, Place::Videos, Place::Desktop];
    let mut all = vec![Folder(None)];
    all.extend(places.map(|p| Folder(Some(p))));
    all.extend([
        Hollow, Image, Vector, Palette, Video, Audio, Subtitles, Archive, Package, Torrent, Script, Web, Notebook, Text, Markdown, Log, Config, Key, Document, Book, Pdf, Sheet, Slides, Database, Calendar, Contact, Mail, Font, Model, Disk,
        Machine, Program, Unknown, Link, Broken, Locked, Shared, Code(""),
    ]);
    all.extend(LANGUAGES.iter().map(|l| Code(l.1)));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_draws() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 64, 64).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        for icon in every() {
            for px in [16, 64] {
                draw(&cr, icon, px, WHITE, px == 16);
                cr.status().unwrap();
            }
        }
        for c in LANGUAGES.iter().flat_map(|l| l.1.chars().chain(l.2.chars())) {
            assert_ne!(letter(c), "", "no letter {c}");
        }
    }

    #[test]
    fn names_give_kinds() {
        for (name, icon) in [("a.RS", Icon::Code("RS")), (".env", Icon::Config), ("x.tar.gz", Icon::Archive), ("page.html", Icon::Web), ("k.pem", Icon::Key), ("a.svg", Icon::Vector), ("a.gpl", Icon::Palette), ("a.tar.lz", Icon::Archive), ("Makefile", Icon::Code(""))] {
            assert_eq!(named(name), icon, "{name}");
        }
    }

    /// Asked for by GTK and libadwaita themselves (entries, spin buttons, menus, tabs, dialogs, the emoji and file
    /// choosers), or by drives and saved commands, so nothing in our own source mentions them.
    const TOOLKIT: &str = "\
        adw-adaptive-preview-symbolic adw-application-exit-symbolic adw-avatar-default-symbolic \
        adw-entry-apply-symbolic adw-entry-edit-symbolic adw-expander-arrow-symbolic adw-external-link-symbolic \
        adw-mail-send-symbolic adw-rotate-acw-symbolic adw-rotate-cw-symbolic adw-screenshot-symbolic \
        adw-sidebar-symbolic adw-tab-counter-symbolic adw-tab-icon-missing-symbolic adw-tab-new-symbolic \
        adw-tab-overflow-symbolic adw-tab-unpin-symbolic audio-volume-high-symbolic audio-volume-low-symbolic \
        audio-volume-medium-symbolic audio-volume-muted-symbolic bookmark-new-symbolic bullet-symbolic \
        camera-photo-symbolic caps-lock-symbolic changes-allow-symbolic check-symbolic color-select-symbolic \
        dash-symbolic dialog-error-symbolic dialog-information-symbolic dialog-password-symbolic \
        display-brightness-symbolic document-save-as-symbolic drive-harddisk-solidstate-symbolic \
        drive-harddisk-usb-symbolic drive-optical-symbolic drive-removable-media-symbolic edit-clear-symbolic \
        edit-clear-symbolic-rtl edit-redo-symbolic-rtl edit-undo-symbolic-rtl emblem-documents-symbolic \
        emblem-important-symbolic emblem-synchronizing-symbolic emoji-activities-symbolic emoji-body-symbolic \
        emoji-flags-symbolic emoji-food-symbolic emoji-nature-symbolic emoji-objects-symbolic emoji-people-symbolic \
        emoji-recent-symbolic emoji-symbols-symbolic emoji-travel-symbolic face-smile-big-symbolic \
        face-smile-symbolic find-location-symbolic folder-projects-symbolic font-x-generic-symbolic \
        gesture-pinch-symbolic gesture-rotate-anticlockwise-symbolic gesture-rotate-clockwise-symbolic \
        gesture-stretch-symbolic gesture-swipe-left-symbolic gesture-swipe-right-symbolic \
        gesture-two-finger-swipe-left-symbolic gesture-two-finger-swipe-right-symbolic go-next-symbolic-rtl \
        go-previous-symbolic-rtl hc-bullet-symbolic hc-check-symbolic hc-dash-symbolic image-missing \
        info-outline-symbolic media-flash-symbolic media-playlist-repeat-symbolic multimedia-player-symbolic \
        network-workgroup-symbolic orientation-landscape-inverse-symbolic orientation-landscape-symbolic \
        orientation-portrait-inverse-symbolic orientation-portrait-symbolic pan-end-symbolic-rtl pan-start-symbolic \
        pan-start-symbolic-rtl printer-symbolic process-working-symbolic switch-off-symbolic switch-on-symbolic \
        user-bookmarks-symbolic value-decrease-symbolic value-increase-symbolic view-conceal-symbolic \
        view-list-bullet-symbolic view-more-symbolic view-sidebar-end-symbolic view-sidebar-start-symbolic \
        view-sort-ascending-symbolic widget-split-views-symbolic window-maximize-symbolic window-minimize-symbolic \
        window-restore-symbolic zoom-fit-best-symbolic";

    #[test]
    fn every_name_has_a_drawing_and_every_drawing_a_use() {
        fn names_in(dir: &Path, found: &mut std::collections::BTreeSet<String>) {
            for file in std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()) {
                if file.is_dir() {
                    names_in(&file, found);
                } else if file.extension().is_some_and(|e| e == "rs" || e == "css") && !file.ends_with("src/icons.rs") {
                    let text = std::fs::read_to_string(&file).unwrap();
                    // The word before each "-symbolic"; a name put together at run time leaves none.
                    found.extend(text.match_indices("-symbolic").map(|(at, end)| {
                        let start = text[..at].rfind(|c: char| !c.is_ascii_alphanumeric() && c != '-').map_or(0, |i| i + 1);
                        text[start..at + end.len()].to_owned()
                    }).filter(|n| !n.starts_with('-')));
                }
            }
        }
        let home = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut used = std::collections::BTreeSet::new();
        names_in(&home.join("src"), &mut used);
        names_in(&home.join("style"), &mut used);
        used.insert("application-x-executable-symbolic".into());
        used.extend(TOOLKIT.split_whitespace().map(Into::into));
        let ours = std::fs::read_dir(home.join("icons")).unwrap().filter_map(|f| Some(f.unwrap().file_name().to_str()?.strip_suffix(".svg")?.to_owned())).collect::<std::collections::BTreeSet<_>>();
        let missing: Vec<_> = used.difference(&ours).collect();
        assert!(missing.is_empty(), "draw these in icons/drawings.txt and run icons/build.py: {missing:?}");
        let unused: Vec<_> = ours.difference(&used).collect();
        assert!(unused.is_empty(), "nothing uses these icons: {unused:?}");
        let list = std::fs::read_to_string(home.join("resources.gresource.xml")).unwrap();
        let unlisted: Vec<_> = ours.iter().filter(|n| !list.contains(&format!("/{n}.svg\""))).collect();
        assert!(unlisted.is_empty(), "run icons/build.py, these are not in the resources: {unlisted:?}");
    }
}

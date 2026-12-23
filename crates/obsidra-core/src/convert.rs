//! Converting pictures, sound, video, documents and archives with whatever programs are installed.
//! A program never sees the real name of a file: it gets links and results in a hidden folder of our own.

use crate::{Cancel, list, mark, meta, ops, raster, rename, t};
use crate::archive::{self, Format, Level, OnProgress, Progress, Scratch};
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Picture,
    Sound,
    Video,
    Text,
    Sheet,
    Slides,
    Pdf,
    Archive,
}

const ENDINGS: [(Kind, &[&str]); 7] = [
    (Kind::Picture, &["png", "jpg", "jpeg", "jpe", "webp", "avif", "heic", "heif", "tif", "tiff", "gif", "bmp", "jxl", "ico", "jp2", "svg", "tga", "ppm", "psd"]),
    (Kind::Sound, &["mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "wav", "wma", "aiff", "aif"]),
    (Kind::Video, &["mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "mts", "m2ts", "3gp", "ogv"]),
    (Kind::Text, &["odt", "doc", "docx", "rtf", "txt", "html", "htm"]),
    (Kind::Sheet, &["ods", "xls", "xlsx", "csv"]),
    (Kind::Slides, &["odp", "ppt", "pptx"]),
    (Kind::Pdf, &["pdf"]),
];

/// By name only.
pub fn kind(name: &str) -> Option<Kind> {
    if archive::is_archive(name) {
        return Some(Kind::Archive);
    }
    let ending = Path::new(name).extension()?.to_str()?.to_lowercase();
    let ours = || (raster::knows(&ending) && !ending.starts_with("blend")).then_some(Kind::Picture);
    ENDINGS.iter().find(|(_, all)| all.contains(&ending.as_str())).map(|(k, _)| *k).or_else(ours)
}

/// The programs that do the work, and what this copy of them can write.
#[derive(Debug, Default)]
pub struct Tools {
    pub magick: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub office: Option<PathBuf>,
    pub pdftoppm: Option<PathBuf>,
    pub jpegtran: Option<PathBuf>,
    /// Lowercase, as ImageMagick lists them.
    pictures: HashSet<String>,
    encoders: HashSet<String>,
}

pub fn program(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

impl Tools {
    /// Asks the programs once and remembers. Takes a moment the first time, so not for the interface thread.
    pub fn get() -> &'static Tools {
        static FOUND: OnceLock<Tools> = OnceLock::new();
        FOUND.get_or_init(|| {
            let said = |program: &Option<PathBuf>, args: &[&str]| {
                let out = program.as_ref().and_then(|p| Command::new(p).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok());
                out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
            };
            let magick = program("magick").or_else(|| program("convert"));
            let ffmpeg = program("ffmpeg");
            let (formats, encoders) = rayon::join(|| said(&magick, &["-list", "format"]), || said(&ffmpeg, &["-hide_banner", "-encoders"]));
            let pictures = writable(&formats);
            let encoders = encoders.lines().filter_map(|l| l.split_whitespace().nth(1)).map(Into::into).collect();
            Tools { magick, ffmpeg, office: program("soffice").or_else(|| program("libreoffice")), pdftoppm: program("pdftoppm"), jpegtran: program("jpegtran"), pictures, encoders }
        })
    }

    /// Whether ImageMagick writes this format.
    pub(crate) fn paints(&self, name: &str) -> bool {
        self.magick.is_some() && self.pictures.contains(name)
    }

    fn encodes(&self, name: &str) -> bool {
        self.encoders.contains(name)
    }
}

/// The formats marked "w" in `magick -list format`.
fn writable(list: &str) -> HashSet<String> {
    let row = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let mode = words.iter().take(3).find(|w| w.len() == 3 && w.bytes().all(|b| b"r-w+".contains(&b)))?;
        (mode.as_bytes()[1] == b'w').then(|| words[0].trim_end_matches('*').to_lowercase())
    };
    list.lines().filter_map(row).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub ending: &'static str,
    pub about: &'static str,
    /// Whether there is a choice between small and good.
    pub quality: bool,
    /// Whether the result is a sound taken out of a video.
    pub only_sound: bool,
    archive: Option<Format>,
}

const fn to(ending: &'static str, about: &'static str, quality: bool) -> Target {
    Target { ending, about, quality, only_sound: false, archive: None }
}

const fn packed(ending: &'static str, about: &'static str, format: Format) -> Target {
    Target { ending, about, quality: false, only_sound: false, archive: Some(format) }
}

const PICTURES: [Target; 11] = [
    to("jpg", mark!("Photos, opens anywhere"), true),
    to("png", mark!("Exact, for screenshots"), false),
    to("webp", mark!("Small, for the web"), true),
    to("avif", mark!("Smallest, newer apps"), true),
    to("heic", mark!("Apple devices"), true),
    to("jxl", mark!("Small, few apps yet"), true),
    to("tiff", mark!("Print and scans"), false),
    to("gif", mark!("Few colours"), false),
    to("bmp", mark!("Very old apps"), false),
    to("ico", mark!("Website icons"), false),
    to("pdf", mark!("As a document"), true),
];
const SOUNDS: [Target; 6] = [
    to("mp3", mark!("Plays anywhere"), true),
    to("m4a", mark!("Apple devices"), true),
    to("ogg", mark!("Free and good"), true),
    to("opus", mark!("Smallest"), true),
    to("flac", mark!("Exact, half the size"), false),
    to("wav", mark!("Exact, for editing"), false),
];
const VIDEOS: [Target; 4] = [to("mp4", mark!("Plays anywhere"), true), to("webm", mark!("For the web"), true), to("mkv", mark!("Holds everything"), true), to("gif", mark!("Short loops"), false)];
const TEXTS: [Target; 5] = [to("pdf", mark!("Looks the same anywhere"), false), to("docx", mark!("Microsoft Word"), false), to("odt", mark!("LibreOffice"), false), to("html", mark!("Web page"), false), to("txt", mark!("Only the words"), false)];
const SHEETS: [Target; 4] = [to("pdf", mark!("Looks the same anywhere"), false), to("xlsx", mark!("Microsoft Excel"), false), to("ods", mark!("LibreOffice"), false), to("csv", mark!("First sheet only"), false)];
const SLIDES: [Target; 3] = [to("pdf", mark!("Looks the same anywhere"), false), to("pptx", mark!("PowerPoint"), false), to("odp", mark!("LibreOffice"), false)];
const PAGES: [Target; 2] = [to("png", mark!("A picture of each page"), true), to("jpg", mark!("Smaller pictures"), true)];
const ARCHIVES: [Target; 7] = [
    packed("zip", mark!("Opens anywhere"), Format::Zip),
    packed("7z", mark!("Smallest files"), Format::SevenZ),
    packed("tar.gz", mark!("Classic Linux"), Format::TarGz),
    packed("tar.xz", mark!("Small, slower"), Format::TarXz),
    packed("tar.zst", mark!("Fastest"), Format::TarZst),
    packed("tar.bz2", mark!("Older Linux"), Format::TarBz2),
    packed("tar", mark!("Not compressed"), Format::Tar),
];

/// The encoders a sound or video needs: picture first.
fn codecs(ending: &str) -> &'static [&'static str] {
    match ending {
        "mp3" => &["libmp3lame"],
        "m4a" => &["aac"],
        "ogg" => &["libvorbis"],
        "opus" => &["libopus"],
        "flac" => &["flac"],
        "wav" => &["pcm_s16le"],
        "mp4" | "mkv" => &["libx264", "aac"],
        "webm" => &["libvpx-vp9", "libopus"],
        _ => &["gif"],
    }
}

/// What one kind of file can become here.
fn targets_of(kind: Kind, tools: &Tools) -> Vec<Target> {
    let has = |all: &[Target], can: &dyn Fn(&str) -> bool| -> Vec<Target> { all.iter().filter(|t| can(t.ending)).copied().collect() };
    let plays = |ending: &str| codecs(ending).iter().all(|c| tools.encodes(c));
    let office = |all: &[Target]| if tools.office.is_some() { all.to_vec() } else { vec![] };
    match kind {
        Kind::Picture => has(&PICTURES, &|e| {
            let magick = tools.pictures.contains(if e == "jpg" { "jpeg" } else { e });
            // Without ImageMagick ffmpeg does the usual ones, and without that the app itself does two.
            magick || matches!(e, "jpg" | "png") || (tools.ffmpeg.is_some() && (matches!(e, "tiff" | "gif" | "bmp") || e == "webp" && tools.encodes("libwebp")))
        }),
        Kind::Sound => has(&SOUNDS, &plays),
        Kind::Video => {
            let sounds = has(&SOUNDS, &plays).into_iter().map(|t| Target { only_sound: true, ..t });
            has(&VIDEOS, &plays).into_iter().chain(sounds).collect()
        }
        Kind::Text => office(&TEXTS),
        Kind::Sheet => office(&SHEETS),
        Kind::Slides => office(&SLIDES),
        Kind::Pdf => if tools.pdftoppm.is_some() { PAGES.to_vec() } else { vec![] },
        Kind::Archive => ARCHIVES.to_vec(),
    }
}

/// What all of these kinds can become.
pub fn targets(kinds: &[Kind], tools: &Tools) -> Vec<Target> {
    let mut kinds = kinds.iter();
    let mut out = kinds.next().map(|k| targets_of(*k, tools)).unwrap_or_default();
    for kind in kinds {
        let these = targets_of(*kind, tools);
        out.retain(|t| these.iter().any(|o| o.ending == t.ending));
    }
    out
}

/// A sentence about the package that would add formats, when one is missing.
pub fn missing(kinds: &[Kind], tools: &Tools) -> Option<&'static str> {
    let any = |all: &[Kind]| kinds.iter().any(|k| all.contains(k));
    let picture = |e: &str| tools.pictures.contains(e);
    if any(&[Kind::Sound, Kind::Video]) && tools.ffmpeg.is_none() {
        Some(t!("Install ffmpeg to convert sound and video."))
    } else if any(&[Kind::Text, Kind::Sheet, Kind::Slides]) && tools.office.is_none() {
        Some(t!("Install LibreOffice to convert documents."))
    } else if any(&[Kind::Pdf]) && tools.pdftoppm.is_none() {
        Some(t!("Install poppler (poppler-utils on Debian and Ubuntu) to turn PDF pages into pictures."))
    } else if any(&[Kind::Picture]) && tools.magick.is_none() {
        Some(t!("Install ImageMagick for more formats, such as WebP, AVIF and PDF."))
    } else if any(&[Kind::Picture]) && (!picture("avif") || !picture("heic")) {
        Some(t!("Install libheif, and an ImageMagick built with it, for AVIF and HEIC."))
    } else if any(&[Kind::Picture]) && !picture("jxl") {
        Some(t!("Install libjxl for JPEG XL."))
    } else {
        None
    }
}

/// Reads a picture and writes it as PNG or JPEG, whichever the name of the second file ends in, without any program.
/// The number is the quality.
pub type Painter = fn(&Path, &Path, &How, u32, &Cancel) -> Result<()>;

/// The size of a picture that is made from another one. Only `Percent` ever makes one larger.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Fit {
    #[default]
    Same,
    Longest(u32),
    Width(u32),
    Height(u32),
    Percent(u32),
}

impl Fit {
    pub fn of(self, (w, h): (usize, usize)) -> (usize, usize) {
        let by = match self {
            Fit::Same => 1.0,
            Fit::Longest(n) => (f64::from(n) / w.max(h) as f64).min(1.0),
            Fit::Width(n) => (f64::from(n) / w as f64).min(1.0),
            Fit::Height(n) => (f64::from(n) / h as f64).min(1.0),
            Fit::Percent(n) => f64::from(n) / 100.0,
        };
        let one = |n: usize| ((n as f64 * by).round() as usize).max(1);
        (one(w), one(h))
    }

    /// The same for ImageMagick.
    fn asked(self) -> Option<String> {
        Some(match self {
            Fit::Same => return None,
            Fit::Longest(n) => format!("{n}x{n}>"),
            Fit::Width(n) => format!("{n}x>"),
            Fit::Height(n) => format!("x{n}>"),
            Fit::Percent(n) => format!("{n}%"),
        })
    }
}

#[derive(Clone, Debug)]
pub struct How {
    pub target: Target,
    pub quality: Level,
    pub size: Fit,
    /// Camera, date, place, artist and title.
    pub keep_metadata: bool,
    /// Words in the corner of a picture.
    pub words: String,
    /// A template as in `rename::Rule`, and the number of this file. Empty: the name it has.
    pub names: String,
    pub number: u64,
    /// A folder beside the file for what is made.
    pub folder: Option<String>,
    pub painter: Painter,
}

/// The name of the result, before anything is done about it being taken.
pub fn result_name(from: &Path, ending: &str) -> OsString {
    let mut name = match kind(&from.file_name().unwrap_or_default().to_string_lossy()) {
        Some(Kind::Archive) => archive::stem(from),
        _ => from.file_stem().unwrap_or(OsStr::new(t!("Result"))).to_owned(),
    };
    name.push(".");
    name.push(ending);
    name
}

impl How {
    /// The name of what is made from this file. Reads the file when the template asks for something in it.
    pub fn name_for(&self, from: &Path) -> OsString {
        if self.names.is_empty() {
            return result_name(from, self.target.ending);
        }
        let Some(entry) = list::entry_for(from).map(Arc::new) else { return result_name(from, self.target.ending) };
        if rename::WORDS.iter().any(|w| self.names.contains(w)) {
            meta::learn(std::slice::from_ref(&entry), meta::Need::MEDIA, None, &Cancel::default());
        }
        let mut name = rename::filled(&entry, &self.names, self.number);
        name.push(".");
        name.push(self.target.ending);
        name
    }
}

/// Converts one file into a new one beside it and returns that. A name that is taken becomes "name (2)".
/// A PDF of several pages becomes a folder of pictures.
pub fn convert(from: &Path, how: &How, cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let name = from.file_name().context(t!("Pick a file"))?.to_string_lossy().into_owned();
    let kind = kind(&name).context(t!("This kind of file can't be converted"))?;
    let dir = from.parent().context(t!("Pick a file"))?;
    let result = how.name_for(from);
    let place = match &how.folder {
        Some(name) => {
            if let Some(why) = ops::names::problem(OsStr::new(name)) {
                bail!(why);
            }
            let place = dir.join(name);
            std::fs::create_dir_all(&place)?;
            place
        }
        None => dir.to_owned(),
    };
    if let Some(why) = ops::names::problem(&result) {
        bail!(why);
    }
    if let Some(format) = how.target.archive {
        let options = archive::Options { format, ..Default::default() };
        let done = archive::convert(from, &place.join(result), &options, cancel, tell)?;
        return done.items.into_iter().next().context(t!("Nothing came out"));
    }
    if !std::fs::metadata(from)?.is_file() {
        bail!(t!("Only files can be converted"));
    }
    let scratch = Scratch::new(dir)?;
    // The ending is one of ours, so this name holds no surprises for any program.
    let ending = Path::new(&name).extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let input = scratch.0.join(format!("in.{ending}"));
    std::os::unix::fs::symlink(std::path::absolute(from)?, &input)?;
    let out = scratch.0.join("out");
    std::fs::create_dir(&out)?;
    let output = out.join(format!("out.{}", how.target.ending));
    let job = Job { kind, input: &input, output: &output, how, tools: Tools::get(), cancel, tell, name: &name, scratch: &scratch.0 };
    tell(Progress { name: name.clone(), ..Progress::default() });
    let done = match kind {
        Kind::Picture => job.picture(),
        Kind::Sound | Kind::Video => job.media(),
        Kind::Pdf => job.pages(),
        _ => job.document(),
    };
    if cancel.is_cancelled() {
        bail!(t!("Cancelled"));
    }
    done?;
    let mut made: Vec<PathBuf> = std::fs::read_dir(&out)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>()?;
    match &made[..] {
        [] => bail!(t!("The program that converts it made no file")),
        [one] if std::fs::metadata(one)?.len() == 0 => bail!(t!("The program that converts it made an empty file")),
        [one] => archive::place(one, &place, &result),
        _ if kind != Kind::Pdf => bail!(t!("The program that converts it made several files instead of one")),
        _ => {
            made.sort();
            let digits = made.len().to_string().len();
            for (at, page) in made.iter().enumerate() {
                std::fs::rename(page, out.join(t!("Page {number}.{ending}", number = format_args!("{:0digits$}", at + 1), ending = how.target.ending)))?;
            }
            archive::place(&out, &place, from.file_stem().unwrap_or(OsStr::new(t!("Pages"))))
        }
    }
}

struct Job<'a> {
    kind: Kind,
    input: &'a Path,
    output: &'a Path,
    how: &'a How,
    tools: &'a Tools,
    cancel: &'a Cancel,
    tell: OnProgress<'a>,
    name: &'a str,
    scratch: &'a Path,
}

impl Job<'_> {
    /// One of three values, from small to good.
    fn pick<T: Copy>(&self, values: [T; 3]) -> T {
        // Level runs from fast (big) to small.
        values[match self.how.quality {
            Level::Small => 0,
            Level::Normal => 1,
            Level::Fast => 2,
        }]
    }

    fn picture_quality(&self) -> u32 {
        self.pick(match self.how.target.ending {
            "avif" => [40, 55, 75],
            "heic" => [40, 55, 78],
            "webp" => [55, 78, 92],
            _ => [62, 84, 95],
        })
    }

    /// By what is built in, which also reads what other programs don't.
    fn painted(&self, from: &Path, to: &Path) -> Result<()> {
        (self.how.painter)(from, to, self.how, self.picture_quality(), self.cancel)
    }

    fn picture(&self) -> Result<()> {
        let to = self.how.target.ending;
        let coder = if to == "jpg" { "jpeg" } else { to };
        let magick = self.tools.magick.as_ref().filter(|_| self.tools.pictures.contains(coder));
        let ending = self.input.extension().unwrap_or_default().to_string_lossy();
        let ours = raster::knows(&ending) && !matches!(&*ending, "ico" | "ppm" | "tga");
        if matches!(to, "jpg" | "png") {
            // Twice as many bits for each colour are only kept by the other program.
            let fine = to == "png" && self.how.words.is_empty() && !ours && raster::is_fine(self.input);
            if magick.is_none() || !fine {
                let done = self.painted(self.input, self.output);
                if done.is_ok() || self.cancel.is_cancelled() || (magick.is_none() && self.tools.ffmpeg.is_none()) {
                    return done;
                }
                let _ = std::fs::remove_file(self.output);
            }
        } else if ours || !self.how.words.is_empty() {
            // It has its size and its words already when the other program gets it.
            let middle = self.scratch.join("middle.png");
            self.painted(self.input, &middle)?;
            let how = How { size: Fit::Same, words: String::new(), ..self.how.clone() };
            return Job { input: &middle, how: &how, ..*self }.picture();
        }
        let Some(magick) = magick else { return self.picture_by_ffmpeg() };
        let mut source = self.input.as_os_str().to_owned();
        // Others would become one file for each frame or layer.
        if !matches!(to, "gif" | "webp" | "tiff" | "pdf") {
            source.push("[0]");
        }
        let mut args: Vec<OsString> = vec![source, "-auto-orient".into()];
        let mut add = |more: &[&str]| args.extend(more.iter().map(OsString::from));
        if let Some(size) = self.how.size.asked() {
            add(&["-resize", &size]);
        }
        if to == "ico" {
            add(&["-resize", "256x256>"]);
        }
        if matches!(to, "jpg" | "bmp" | "pdf") {
            add(&["-background", "white", "-alpha", "remove", "-alpha", "off"]);
        }
        if !self.how.keep_metadata {
            // The colour profile is not about anyone, and colours are wrong without it.
            add(&["+profile", "!icc,*", "+set", "comment", "-define", "png:exclude-chunks=date,time,tEXt,zTXt,iTXt,eXIf"]);
        }
        if self.how.target.quality {
            add(&["-quality", &self.picture_quality().to_string()]);
        }
        let mut output = OsString::from(format!("{coder}:"));
        output.push(self.output);
        args.push(output);
        let mut command = Command::new(magick);
        command.args(args);
        self.run(command, "ImageMagick", &mut |_| {})
    }

    fn picture_by_ffmpeg(&self) -> Result<()> {
        let mut command = self.ffmpeg()?;
        let scale = match self.how.size {
            Fit::Same => None,
            Fit::Longest(n) => Some(format!("scale='min({n},iw)':'min({n},ih)':force_original_aspect_ratio=decrease")),
            Fit::Width(n) => Some(format!("scale='min({n},iw)':-1")),
            Fit::Height(n) => Some(format!("scale=-1:'min({n},ih)'")),
            Fit::Percent(n) => Some(format!("scale=iw*{n}/100:-1")),
        };
        if let Some(scale) = scale {
            command.args(["-vf", &scale]);
        }
        command.args(["-frames:v", "1"]);
        match self.how.target.ending {
            "jpg" => _ = command.args(["-q:v", &self.pick([10, 4, 2]).to_string()]),
            "webp" => _ = command.args(["-quality", &self.picture_quality().to_string()]),
            _ => {}
        }
        command.arg(self.output);
        self.run(command, "ffmpeg", &mut |_| {})
    }

    fn ffmpeg(&self) -> Result<Command> {
        let mut command = Command::new(self.tools.ffmpeg.as_ref().context(t!("Install ffmpeg to convert this file"))?);
        // Playlists that pass for a video must not fetch anything.
        command.args(["-nostdin", "-hide_banner", "-v", "error", "-protocol_whitelist", "file", "-i"]).arg(self.input);
        if !self.how.keep_metadata {
            command.args(["-map_metadata", "-1", "-map_chapters", "-1"]);
        }
        Ok(command)
    }

    fn media(&self) -> Result<()> {
        let to = self.how.target.ending;
        let only_sound = SOUNDS.iter().any(|t| t.ending == to);
        // A cover the new kind can't hold is no reason to fail.
        let cover = self.kind == Kind::Sound && self.how.keep_metadata && matches!(to, "mp3" | "m4a" | "flac");
        let length = self.length();
        for cover in if cover { &[true, false][..] } else { &[false] } {
            let mut command = self.ffmpeg()?;
            let mut add = |more: &[&str]| _ = command.args(more);
            if only_sound {
                add(&["-map", "0:a:0"]);
                add(if *cover { &["-map", "0:v:0?", "-c:v", "copy", "-disposition:v", "attached_pic"] } else { &["-vn"] });
                add(&["-c:a", codecs(to)[0]]);
                match to {
                    "mp3" => add(&["-q:a", self.pick(["6", "3", "0"])]),
                    "m4a" => add(&["-b:a", self.pick(["112k", "176k", "256k"])]),
                    "ogg" => add(&["-q:a", self.pick(["3", "5", "8"])]),
                    "opus" => add(&["-b:a", self.pick(["64k", "112k", "192k"])]),
                    _ => {}
                }
            } else if to == "gif" {
                add(&["-filter_complex", "[0:v:0]fps=12,scale='min(640,iw)':-1:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse", "-an"]);
            } else {
                add(&["-map", "0:v:0", "-map", "0:a:0?", "-c:v", codecs(to)[0], "-c:a", codecs(to)[1]]);
                if to == "webm" {
                    add(&["-crf", self.pick(["40", "33", "26"]), "-b:v", "0", "-row-mt", "1", "-cpu-used", "3", "-b:a", "128k"]);
                } else {
                    // Odd sizes have no place in the usual kind of H.264.
                    add(&["-crf", self.pick(["28", "23", "18"]), "-pix_fmt", "yuv420p", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-b:a", "176k"]);
                }
                if to == "mp4" {
                    add(&["-movflags", "+faststart"]);
                }
            }
            add(&["-progress", "pipe:1", "-nostats"]);
            command.arg(self.output);
            let total = (length * 1000.0) as u64;
            let mut follow = |line: &str| {
                if let Some(at) = line.strip_prefix("out_time_us=").and_then(|t| t.parse::<u64>().ok()) {
                    (self.tell)(Progress { done: (at / 1000).min(total), total, name: self.name.into() });
                }
            };
            match self.run(command, "ffmpeg", &mut follow) {
                Err(_) if *cover && !self.cancel.is_cancelled() => _ = std::fs::remove_file(self.output),
                done => return done,
            }
        }
        unreachable!("the last try returns")
    }

    /// In seconds; 0 when nothing can tell.
    fn length(&self) -> f64 {
        let asked = Command::new("ffprobe").args(["-v", "error", "-protocol_whitelist", "file", "-show_entries", "format=duration", "-of", "csv=p=0"]).arg(self.input).stdin(Stdio::null()).stderr(Stdio::null()).output();
        asked.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0.0)
    }

    fn pages(&self) -> Result<()> {
        let mut command = Command::new(self.tools.pdftoppm.as_ref().context(t!("Install poppler to turn PDF pages into pictures"))?);
        command.args(["-progress", "-r", self.pick(["96", "150", "300"])]);
        if self.how.target.ending == "png" {
            command.arg("-png");
        } else {
            command.args(["-jpeg", "-jpegopt", &format!("quality={}", self.picture_quality())]);
        }
        if let Fit::Longest(side) = self.how.size {
            command.args(["-scale-to", &side.to_string()]);
        }
        command.arg(self.input).arg(self.output.with_file_name("page"));
        self.run(command, "pdftoppm", &mut |line| {
            // "3 12 page-03.png"
            let mut words = line.split(' ').map(str::parse::<u64>);
            if let (Some(Ok(at)), Some(Ok(of))) = (words.next(), words.next()) {
                (self.tell)(Progress { done: at, total: of, name: self.name.into() });
            }
        })
    }

    fn document(&self) -> Result<()> {
        let mut command = Command::new(self.tools.office.as_ref().context(t!("Install LibreOffice to convert documents"))?);
        // A profile of its own: the person's LibreOffice may be open, and would take the job and lose it.
        let mut profile = OsString::from("-env:UserInstallation=file://");
        profile.push(uri(&self.scratch.join("profile")));
        let to = if self.how.target.ending == "txt" { "txt:Text (encoded):UTF8" } else { self.how.target.ending };
        command.arg(profile).args(["--headless", "--norestore", "--convert-to", to, "--outdir"]).arg(self.output.parent().expect("made here")).arg(self.input);
        self.run(command, "LibreOffice", &mut |_| {})
    }

    /// Runs to the end or until cancelled, with every process it starts. `line` gets what it prints.
    fn run(&self, mut command: Command, program: &str, line: &mut dyn FnMut(&str)) -> Result<()> {
        // SAFETY: prctl is a plain system call, which is allowed between fork and exec.
        unsafe {
            command.pre_exec(|| {
                // A long conversion must not go on by itself when Obsidra is closed.
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            })
        };
        let mut child = command.process_group(0).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().with_context(|| t!("{program} did not start", program))?;
        let (tx, rx) = std::sync::mpsc::channel();
        let pipe = |from: Box<dyn Read + Send>, tx: std::sync::mpsc::Sender<String>| {
            std::thread::spawn(move || {
                let mut from = BufReader::new(from);
                let mut buf = vec![];
                // Not every program speaks UTF-8, and one could print a line without an end.
                while (&mut from).take(64 << 10).read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                    let _ = tx.send(String::from_utf8_lossy(&buf).trim_end().to_owned());
                    buf.clear();
                }
            })
        };
        let readers = [pipe(Box::new(child.stdout.take().expect("piped")), tx.clone()), pipe(Box::new(child.stderr.take().expect("piped")), tx)];
        let mut said: Vec<String> = vec![];
        let mut hear = |text: String, said: &mut Vec<String>| {
            line(&text);
            // Progress is "key=value"; the rest may be the reason of a failure.
            let is_key = text.split_once('=').is_some_and(|(k, _)| k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit()));
            if !text.trim().is_empty() && !is_key {
                said.push(text);
                if said.len() > 20 {
                    said.remove(0);
                }
            }
        };
        let status = loop {
            if self.cancel.is_cancelled() {
                // SAFETY: the group is the child's own, and the child has not been waited for, so its number is still taken.
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                child.wait()?;
                bail!(t!("Cancelled"));
            }
            if let Ok(text) = rx.recv_timeout(Duration::from_millis(60)) {
                hear(text, &mut said);
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
        };
        for reader in readers {
            let _ = reader.join();
        }
        while let Ok(text) = rx.try_recv() {
            hear(text, &mut said);
        }
        if !status.success() {
            // Paths of our hidden folder mean nothing to anyone.
            let folder = format!("{}/", self.scratch.display());
            let why = said.last().map(|l| l.replace(&folder, "")).unwrap_or_else(|| t!("it gave no reason").into());
            bail!(t!("{program} could not convert it: {why}", program, why));
        }
        Ok(())
    }
}

/// The path part of a file address.
fn uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().iter().map(|&b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retouch;

    fn painter(from: &Path, to: &Path, how: &How, quality: u32, cancel: &Cancel) -> Result<()> {
        let how = retouch::Copy { size: &|old| how.size.of(old), quality: quality as u8, keep: how.keep_metadata, painter: None };
        retouch::copy(from, to, &how, |_| bail!("not here"), cancel)
    }

    fn measured(file: &Path) -> (usize, usize) {
        let size = imagesize::size(file).unwrap();
        (size.width, size.height)
    }

    fn how(kind: Kind, ending: &str) -> How {
        let target = *targets_of(kind, Tools::get()).iter().find(|t| t.ending == ending).unwrap();
        How { target, quality: Level::Normal, size: Fit::Same, keep_metadata: true, words: String::new(), names: String::new(), number: 1, folder: None, painter }
    }

    fn go(from: &Path, how: &How) -> Result<PathBuf> {
        convert(from, how, &Cancel::default(), &|_| {})
    }

    #[test]
    fn only_what_the_programs_can_write() {
        let list = "   Format  Module    Mode  Description\n------\n      3FR  DNG       r--   Raw\n     AVIF  HEIC      rw+   AV1\n     JPEG* JPEG      rw-   Joint\n       AI            rw-   No module\n           meta-information";
        let mut found: Vec<_> = writable(list).into_iter().collect();
        found.sort();
        assert_eq!(found, ["ai", "avif", "jpeg"]);
        let bare = Tools::default();
        let endings = |kinds: &[Kind], tools: &Tools| targets(kinds, tools).iter().map(|t| t.ending).collect::<Vec<_>>();
        assert_eq!(endings(&[Kind::Picture], &bare), ["jpg", "png"]);
        assert!(endings(&[Kind::Sound], &bare).is_empty() && missing(&[Kind::Sound], &bare).unwrap().contains("ffmpeg"));
        assert!(missing(&[Kind::Archive], &bare).is_none());
        let ffmpeg = Tools { ffmpeg: Some("ffmpeg".into()), encoders: ["libmp3lame", "flac", "gif", "libwebp"].map(String::from).into(), ..Tools::default() };
        // A video and a song can both become a song.
        assert_eq!(endings(&[Kind::Video, Kind::Sound], &ffmpeg), ["mp3", "flac"]);
        assert_eq!(endings(&[Kind::Picture, Kind::Video], &ffmpeg), ["gif"]);
        assert!(endings(&[Kind::Archive, Kind::Sound], &ffmpeg).is_empty());
        assert_eq!((kind("A.JPG"), kind("a.tar.gz"), kind("a"), kind(".png")), (Some(Kind::Picture), Some(Kind::Archive), None, None));
        assert_eq!(result_name(Path::new("/x/a.tar.gz"), "zip"), "a.zip");
        assert_eq!(result_name(Path::new("/x/b.c.png"), "jpg"), "b.c.jpg");
    }

    #[test]
    fn pictures() {
        let tools = Tools::get();
        let Some(magick) = &tools.magick else { return };
        let t = tempfile::tempdir().unwrap();
        // A name that would mean something to the program if it ever saw it.
        let from = t.path().join("-size @x%d:[1].png");
        assert!(Command::new(magick).args(["-size", "300x200", "gradient:red-blue", "-set", "comment", "secret place"]).arg(format!("png:{}", t.path().join("p").display())).status().unwrap().success());
        std::fs::rename(t.path().join("p"), &from).unwrap();
        let small = How { size: Fit::Longest(100), keep_metadata: false, ..how(Kind::Picture, "jpg") };
        let made = go(&from, &small).unwrap();
        assert_eq!(made, t.path().join("-size @x%d:[1].jpg"));
        let bytes = std::fs::read(&made).unwrap();
        assert!(bytes.starts_with(b"\xff\xd8") && !bytes.windows(6).any(|w| w == b"secret"));
        assert_eq!(measured(&made), (100, 67));
        // Never over something that is there.
        assert_eq!(go(&from, &small).unwrap(), t.path().join("-size @x%d:[1] (2).jpg"));
        std::fs::write(t.path().join("bad.png"), "no picture").unwrap();
        let why = go(&t.path().join("bad.png"), &small).unwrap_err().to_string();
        assert!(why.starts_with("ImageMagick could not convert it") && !why.contains(".obsidra"), "{why}");
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 4);
    }

    #[test]
    fn many_at_once() {
        let t = tempfile::tempdir().unwrap();
        let from = t.path().join("trip.png");
        let mut encoder = png::Encoder::new(std::fs::File::create(&from).unwrap(), 60, 40);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&[90; 60 * 40 * 3]).unwrap();
        let web = How { size: Fit::Percent(50), names: "{name}-{nn}-{width}".into(), number: 7, folder: Some("web".into()), ..how(Kind::Picture, "jpg") };
        let made = go(&from, &web).unwrap();
        assert_eq!((made.clone(), measured(&made)), (t.path().join("web/trip-07-60.jpg"), (30, 20)));
        assert_eq!(go(&from, &web).unwrap(), t.path().join("web/trip-07-60 (2).jpg"));
        for bad in ["../up", "", ".."] {
            assert!(go(&from, &How { folder: Some(bad.into()), ..web.clone() }).is_err(), "{bad}");
        }
        assert!(go(&from, &How { names: "a/b".into(), ..web.clone() }).is_err());
        let sizes = [Fit::Same, Fit::Longest(30), Fit::Width(30), Fit::Height(10), Fit::Width(500), Fit::Percent(200)].map(|f| f.of((60, 40)));
        assert_eq!(sizes, [(60, 40), (30, 20), (30, 20), (15, 10), (60, 40), (120, 80)]);
        assert_eq!((kind("a.kra"), kind("a.NEF"), kind("a.blend")), (Some(Kind::Picture), Some(Kind::Picture), None));
    }

    #[test]
    fn sound_video_and_cancel() {
        let tools = Tools::get();
        let Some(ffmpeg) = tools.ffmpeg.as_ref().filter(|_| tools.encodes("libx264") && tools.encodes("libmp3lame")) else { return };
        let t = tempfile::tempdir().unwrap();
        let film = t.path().join("film.mkv");
        let made = Command::new(ffmpeg).args(["-v", "error", "-f", "lavfi", "-i", "testsrc=d=2:s=161x121", "-f", "lavfi", "-i", "sine=d=2", "-metadata", "title=Mine", "-preset", "ultrafast"]).arg(&film).status().unwrap();
        assert!(made.success());
        let last = std::sync::Mutex::new(Progress::default());
        let mp4 = convert(&film, &how(Kind::Video, "mp4"), &Cancel::default(), &|p| *last.lock().unwrap() = p).unwrap();
        assert_eq!(&std::fs::read(&mp4).unwrap()[4..8], b"ftyp");
        assert!(last.lock().unwrap().total >= 1900, "{last:?}");
        assert!(go(&film, &how(Kind::Video, "mp3")).unwrap().ends_with("film.mp3"));
        assert!(go(&film, &how(Kind::Video, "gif")).is_ok());
        let song = t.path().join("film.mp3");
        assert!(go(&song, &how(Kind::Sound, "m4a")).is_ok() && go(&song, &how(Kind::Sound, "wav")).is_ok());
        let before = std::fs::read_dir(t.path()).unwrap().count();
        let stop = Cancel::default();
        stop.cancel();
        assert_eq!(convert(&film, &how(Kind::Video, "webm"), &stop, &|_| {}).unwrap_err().to_string(), "Cancelled");
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), before);
    }

    #[test]
    fn pdf_pages() {
        let tools = Tools::get();
        let (Some(magick), Some(_)) = (tools.magick.as_ref().filter(|_| tools.pictures.contains("pdf")), &tools.pdftoppm) else { return };
        let t = tempfile::tempdir().unwrap();
        let pdf = t.path().join("doc.pdf");
        assert!(Command::new(magick).args(["-size", "200x100", "xc:red", "xc:blue"]).arg(&pdf).status().unwrap().success());
        let made = go(&pdf, &how(Kind::Pdf, "png")).unwrap();
        assert_eq!(made, t.path().join("doc"));
        assert!(made.join("Page 1.png").exists() && made.join("Page 2.png").exists());
    }
}

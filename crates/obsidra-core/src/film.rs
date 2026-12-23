//! Single pictures and parts of films, taken out by ffmpeg. Times are in microseconds from the start.

use crate::archive::{self, OnProgress, Progress, Scratch};
use crate::convert::program;
use crate::{Cancel, child, t};
use anyhow::{Context, Result, bail};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

static FFMPEG: LazyLock<Option<PathBuf>> = LazyLock::new(|| program("ffmpeg"));

/// Whether anything here works. Looks through the folders of programs once.
pub fn can() -> bool {
    FFMPEG.is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub from: i64,
    pub to: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Everything as it is, which takes a moment and loses nothing. It can only begin at a whole picture of the film;
    /// most players skip to the wanted one.
    Copy,
    /// The pictures are made anew, so that it begins exactly there everywhere.
    Exact,
    /// The sound alone, as it is.
    Sound,
    /// A moving picture without sound, for pages and messages.
    Gif,
}

fn seconds(time: i64) -> String {
    format!("{:.6}", time.max(0) as f64 / 1e6)
}

/// "1.02.03": a time that can be part of a file's name.
fn spelled(time: i64) -> String {
    crate::meta::length((time.max(0) / 1_000_000) as u32).replace(':', ".")
}

/// ffmpeg, about to read `film` from `at` on.
fn reading(film: &Path, at: i64, more: &[&str]) -> Result<Command> {
    let mut command = Command::new(FFMPEG.as_ref().context(t!("Install ffmpeg to take parts out of films"))?);
    // Playlists that pass for a film must not fetch anything.
    command.args(["-nostdin", "-hide_banner", "-v", "error", "-protocol_whitelist", "file"]).args(more).args(["-ss", &seconds(at), "-i"]);
    // A name could look like an option or an address.
    let mut input = OsString::from("file:");
    input.push(std::path::absolute(film)?);
    command.arg(input);
    Ok(command)
}

/// A small picture of about that moment, as rows of red, green, blue and alpha. Only whole pictures of the film are
/// looked at, so it takes the same moment anywhere in it.
pub fn glimpse(film: &Path, at: i64, (w, h): (i32, i32), cancel: &Cancel) -> Option<Vec<u8>> {
    let mut command = reading(film, at, &["-threads", "2", "-skip_frame", "nokey", "-noaccurate_seek"]).ok()?;
    command.args(["-an", "-sn", "-dn", "-frames:v", "1", "-vf", &format!("scale={w}:{h}:flags=fast_bilinear"), "-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
    let size = w as usize * h as usize * 4;
    let said = child::run(&mut command, Duration::from_secs(5), size as u64, cancel, |_| {}).ok()?;
    (said.out.len() == size).then_some(said.out)
}

/// Writes the picture of that moment beside the film, or into `dir`, and says where.
pub fn picture(film: &Path, at: i64, dir: &Path, cancel: &Cancel) -> Result<PathBuf> {
    let scratch = Scratch::new(dir)?;
    let out = scratch.0.join("out.png");
    let mut command = reading(film, at, &[])?;
    command.args(["-an", "-sn", "-dn", "-frames:v", "1", "-c:v", "png"]).arg(&out);
    finish(&mut command, cancel, &mut |_| {})?;
    archive::place(&out, dir, &picture_name(film, at))
}

/// "Holiday 1.02.03.450.png"
pub fn picture_name(film: &Path, at: i64) -> OsString {
    let mut name = film.file_stem().unwrap_or(OsStr::new("film")).to_owned();
    name.push(format!(" {}.{:03}.png", spelled(at), at.max(0) / 1000 % 1000));
    name
}

/// Moves a finished picture beside the film under that name, or a free one like it.
pub fn place_picture(made: &Path, film: &Path, at: i64, dir: &Path) -> Result<PathBuf> {
    archive::place(made, dir, &picture_name(film, at))
}

fn finish(command: &mut Command, cancel: &Cancel, hear: &mut dyn FnMut(&str)) -> Result<()> {
    let done = child::run(command, Duration::from_secs(24 * 3600), 1 << 20, cancel, hear);
    if cancel.is_cancelled() {
        bail!(t!("Cancelled"));
    }
    let said = done?;
    if !said.ok {
        // Progress is "key=value"; the last other line is the reason.
        let why = said.err.lines().rev().find(|l| !l.trim().is_empty() && !l.split_once('=').is_some_and(|(k, _)| k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())));
        bail!("{}", why.unwrap_or(t!("it gave no reason")));
    }
    Ok(())
}

/// What a sound track is called when it stands alone.
fn sound_ending(film: &Path, cancel: &Cancel) -> &'static str {
    let asked = program("ffprobe").and_then(|ffprobe| {
        let mut command = Command::new(ffprobe);
        let mut input = OsString::from("file:");
        input.push(std::path::absolute(film).ok()?);
        command.args(["-v", "error", "-protocol_whitelist", "file", "-select_streams", "a:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"]).arg(input);
        child::run(&mut command, Duration::from_secs(20), 4096, cancel, |_| {}).ok()
    });
    match asked.map(|a| String::from_utf8_lossy(&a.out).trim().to_owned()).as_deref() {
        Some("aac" | "alac") => "m4a",
        Some("mp3") => "mp3",
        Some("opus") => "opus",
        Some("vorbis") => "ogg",
        Some("flac") => "flac",
        Some("ac3") => "ac3",
        Some("pcm_s16le" | "pcm_s24le" | "pcm_s32le" | "pcm_f32le") => "wav",
        // Holds everything.
        _ => "mka",
    }
}

/// Writes a part of the film, or all of it, into `dir` and says where. The film itself is only read.
pub fn take(film: &Path, part: Option<Part>, way: Way, dir: &Path, cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let own = film.extension().and_then(OsStr::to_str).unwrap_or("mkv").to_lowercase();
    let ending = match way {
        Way::Copy => own.as_str(),
        // Those hold what is written here; anything else is better off in a file that holds everything.
        Way::Exact => if matches!(own.as_str(), "mp4" | "m4v" | "mov" | "mkv") { &own } else { "mkv" },
        Way::Sound => sound_ending(film, cancel),
        Way::Gif => "gif",
    };
    let scratch = Scratch::new(dir)?;
    let out = scratch.0.join(format!("out.{ending}"));
    let mut command = reading(film, part.map_or(0, |p| p.from), &["-progress", "pipe:2", "-nostats"])?;
    if let Some(part) = part {
        command.args(["-t", &seconds(part.to - part.from)]);
    }
    let mut add = |more: &[&str]| _ = command.args(more);
    let all: &[&str] = &["-map", "0:V?", "-map", "0:a?", "-map", "0:s?", "-c", "copy", "-avoid_negative_ts", "make_zero"];
    match way {
        Way::Copy => add(all),
        Way::Exact => {
            add(all);
            // The sound can begin at any place as it is.
            add(&["-c:v", "libx264", "-crf", "17", "-preset", "veryfast"]);
        }
        Way::Sound => add(&["-map", "0:a:0", "-vn", "-c", "copy"]),
        Way::Gif => add(&["-filter_complex", "[0:v:0]fps=15,scale='min(720,iw)':-1:flags=lanczos,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle", "-an"]),
    }
    if matches!(ending, "mp4" | "m4v" | "mov" | "m4a") {
        add(&["-movflags", "+faststart"]);
    }
    command.arg(&out);
    let total = part.map_or(0, |p| (p.to - p.from).max(0) as u64);
    finish(&mut command, cancel, &mut |line| {
        if let Some(at) = line.strip_prefix("out_time_us=").and_then(|t| t.parse::<u64>().ok()) {
            tell(Progress { done: at.min(total), total, name: String::new() });
        }
    })?;
    if out.metadata().map_or(0, |m| m.len()) == 0 {
        bail!(t!("Nothing came out"));
    }
    let mut name = film.file_stem().unwrap_or(OsStr::new("film")).to_owned();
    if let Some(part) = part {
        name.push(format!(" {}-{}", spelled(part.from), spelled(part.to)));
    }
    name.push(format!(".{ending}"));
    archive::place(&out, dir, &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i64 = 1_000_000;

    #[test]
    fn names() {
        assert_eq!(picture_name(Path::new("/x/A b.mkv"), 3_723_450_000), "A b 1.02.03.450.png");
        assert_eq!(picture_name(Path::new("/x/a.mkv"), -5), "a 0.00.000.png");
    }

    #[test]
    fn parts() {
        let Some(ffmpeg) = &*FFMPEG else { return };
        let dir = tempfile::tempdir().unwrap();
        // A name that would mean something to the program if it ever saw it alone.
        let film = dir.path().join("-i http:x.mp4");
        let made = Command::new(ffmpeg).args(["-v", "error", "-f", "lavfi", "-i", "testsrc=d=6:s=320x180:r=25", "-f", "lavfi", "-i", "sine=d=6", "-g", "25", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-f", "mp4"]).arg(dir.path().join("made")).status();
        if !made.is_ok_and(|s| s.success()) {
            return;
        }
        std::fs::rename(dir.path().join("made"), &film).unwrap();
        let go = Cancel::default();
        let long = |file: &Path| {
            let out = Command::new("ffprobe").args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"]).arg(format!("file:{}", file.display())).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap()
        };

        assert_eq!(glimpse(&film, 3 * SECOND, (64, 36), &go).unwrap().len(), 64 * 36 * 4);
        let still = picture(&film, 2 * SECOND + 40_000, dir.path(), &go).unwrap();
        assert_eq!(still.file_name().unwrap(), "-i http:x 0.02.040.png");
        assert!(std::fs::read(&still).unwrap().starts_with(b"\x89PNG"));

        let part = Some(Part { from: 2 * SECOND, to: 4 * SECOND });
        for (way, name) in [(Way::Copy, "-i http:x 0.02-0.04.mp4"), (Way::Exact, "-i http:x 0.02-0.04 (2).mp4"), (Way::Sound, "-i http:x 0.02-0.04.m4a"), (Way::Gif, "-i http:x 0.02-0.04.gif")] {
            let last = std::sync::atomic::AtomicU64::new(0);
            let made = take(&film, part, way, dir.path(), &go, &|p| last.store(p.done, std::sync::atomic::Ordering::Relaxed)).unwrap();
            assert_eq!(made.file_name().unwrap(), name);
            assert!((long(&made) - 2.0).abs() < 0.15, "{name}: {}", long(&made));
            assert!(last.into_inner() > 0, "{name}");
        }
        assert!((long(&take(&film, None, Way::Sound, dir.path(), &go, &|_| {}).unwrap()) - 6.0).abs() < 0.15);

        // Nothing is left behind, whether it failed or was stopped.
        let before = std::fs::read_dir(dir.path()).unwrap().count();
        let stop = Cancel::default();
        stop.cancel();
        assert!(take(&film, part, Way::Copy, dir.path(), &stop, &|_| {}).is_err());
        assert!(take(&still, None, Way::Sound, dir.path(), &go, &|_| {}).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), before);
    }
}

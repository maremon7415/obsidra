//! Packs a folder, lists, tests and unpacks it, beside the tools for the command line that are installed.
//! cargo run --release -p obsidra-core --example archive_bench -- FOLDER [folder to work in] [zip,7z,tar.gz,tar.xz,tar.zst]

use obsidra_core::Cancel;
use obsidra_core::archive::{self, Format, OnProgress, Options};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const QUIET: OnProgress = &|_| {};

/// Seconds of a shell line, or None when it fails or the program is missing.
fn tool(line: &str, dir: &Path) -> Option<Duration> {
    let t = Instant::now();
    let ok = Command::new("sh").args(["-c", line]).current_dir(dir).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    ok.then(|| t.elapsed())
}

fn row(what: &str, ours: Duration, theirs: &[(&str, Option<Duration>)]) {
    print!("  {what:<8} obsidra {:>7.2} s", ours.as_secs_f32());
    for (name, time) in theirs {
        print!("   {name} {}", time.map_or("missing".into(), |t| format!("{:.2} s", t.as_secs_f32())));
    }
    println!();
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let source = PathBuf::from(args.next().expect("a folder to pack")).canonicalize().unwrap();
    let base = args.next().map_or_else(std::env::temp_dir, PathBuf::from).join(format!("obsidra-bench-{}", std::process::id()));
    let only = args.next().map(|o| o.into_string().unwrap());
    std::fs::create_dir_all(&base).unwrap();
    let (cancel, from) = (Cancel::default(), source.parent().unwrap().display().to_string());
    let name = source.file_name().unwrap().to_str().unwrap().to_owned();
    for format in [Format::Zip, Format::SevenZ, Format::TarGz, Format::TarXz, Format::TarZst] {
        let ext = format.extension();
        if only.as_ref().is_some_and(|o| !o.split(',').any(|o| o == ext)) {
            continue;
        }
        let (mine, theirs) = (base.join(format!("mine.{ext}")), format!("theirs.{ext}"));
        let t = Instant::now();
        archive::create(&mine, std::slice::from_ref(&source), &Options { format, ..Options::default() }, &cancel, QUIET).unwrap();
        let took = t.elapsed();
        let pack = match format {
            Format::Zip => vec![("7z", format!("cd '{from}' && 7z a -mx5 $OLDPWD/{theirs} '{name}'")), ("zip", format!("cd '{from}' && zip -qr $OLDPWD/z.zip '{name}'"))],
            Format::SevenZ => vec![("7z", format!("cd '{from}' && 7z a -mx5 $OLDPWD/{theirs} '{name}'"))],
            Format::TarGz => vec![("tar", format!("tar czf {theirs} -C '{from}' '{name}'")), ("pigz", format!("pigz --version && tar cf - -C '{from}' '{name}' | pigz > p.gz"))],
            Format::TarXz => vec![("tar -T0", format!("tar cf - -C '{from}' '{name}' | xz -T0 > {theirs}"))],
            _ => vec![("tar -T0", format!("tar cf - -C '{from}' '{name}' | zstd -9 -T0 > {theirs}"))],
        };
        let pack: Vec<_> = pack.iter().map(|(n, line)| (*n, tool(&format!("set -e; {line}"), &base))).collect();
        let size = |p: &Path| p.metadata().map_or(0, |m| m.len()) / 1_000_000;
        println!("{ext}: {} MB, theirs {} MB", size(&mine), size(&base.join(&theirs)));
        row("create", took, &pack);
        let t = Instant::now();
        archive::entries(&mine, Path::new("")).unwrap();
        let list = if matches!(format, Format::Zip | Format::SevenZ) { "7z l mine" } else { "tar tf mine" };
        row("list", t.elapsed(), &[("theirs", tool(&format!("{list}.{ext}"), &base))]);
        let t = Instant::now();
        archive::test(&mine, &cancel, QUIET).unwrap();
        row("test", t.elapsed(), &[("7z", tool(&format!("7z t mine.{ext}"), &base))]);
        let out = |n: &str| {
            let dir = base.join(n);
            std::fs::create_dir(&dir).unwrap();
            dir
        };
        let mine_out = out("mine");
        let t = Instant::now();
        archive::extract(&mine, None, &mine_out, &cancel, QUIET).unwrap();
        let took = t.elapsed();
        let unpack = if matches!(format, Format::Zip | Format::SevenZ) { format!("7z x ../mine.{ext}") } else { format!("tar xf ../mine.{ext}") };
        let mut theirs = vec![(if unpack.starts_with('7') { "7z" } else { "tar" }, tool(&unpack, &out("theirs")))];
        if format == Format::Zip {
            theirs.push(("unzip", tool("unzip -q ../mine.zip", &out("more"))));
        }
        row("extract", took, &theirs);
        assert!(tool(&format!("diff -r --no-dereference '{}' '{}'", source.display(), mine_out.join(&name).display()), &base).is_some(), "what came out differs");
        for used in ["mine", "theirs", "more"] {
            let _ = std::fs::remove_dir_all(base.join(used));
        }
        for file in std::fs::read_dir(&base).unwrap().flatten() {
            let _ = std::fs::remove_file(file.path());
        }
    }
    std::fs::remove_dir_all(base).unwrap();
}

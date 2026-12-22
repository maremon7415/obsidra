use obsidra_core::*;
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = std::time::Instant::now();
    match a[1].as_str() {
        "x" => {
            let f = Path::new(&a[2]);
            println!("{:?}", archive::entries(f, Path::new("")).map(|e| e.len()).map_err(|e| e.to_string()));
            if a.len() > 4 { println!("bad {:?}", archive::unlock(f, "nope").map_err(|e| e.to_string())); archive::unlock(f, &a[4]).unwrap(); }
            let r = archive::extract(f, None, Path::new(&a[3]), &Cancel::default(), &|_| {}).unwrap();
            println!("{:?} skipped {:?}", r.items, r.skipped);
        }
        "s" => { let n = std::sync::atomic::AtomicUsize::new(0); let first = std::sync::OnceLock::new();
            search::run(Path::new(&a[2]), &a[3], a.len() > 4, &Cancel::default(), &|b| { first.get_or_init(|| t.elapsed()); n.fetch_add(b.len(), std::sync::atomic::Ordering::Relaxed); }).unwrap(); println!("{n:?} first {first:?}"); }
        "u" => { let u = usage::scan(Path::new(&a[2]), &Cancel::default(), &|_| {}).unwrap(); println!("{} unreadable {}", u.root.label(), u.unreadable); }
        "d" => { let g = dupes::find(Path::new(&a[2]), &Cancel::default(), &|_| {}).unwrap(); println!("{} groups, {}", g.len(), format::size(g.iter().map(|g| g.wasted()).sum())); }
        "g" => println!("{:?}", git::status(Path::new(&a[2])).map(|g| (g.branch, g.files.len()))),
        "c" => { use archive::*; let f = match a[2].rsplit('.').next().unwrap() { "zip" => Format::Zip, "7z" => Format::SevenZ, "gz" => Format::TarGz, "xz" => Format::TarXz, _ => Format::TarZst };
            println!("{:?}", create(Path::new(&a[2]), &[a[3].clone().into()], &Options { format: f, level: Level::Normal, password: a.get(4).cloned() }, &Cancel::default(), &|_| {}).unwrap()); }
        _ => {}
    }
    println!("{:?}", t.elapsed());
}

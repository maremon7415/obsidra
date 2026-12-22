//! Copies 10,000 small files with the engine and with `cp -r`.
//! cargo run --release -p obsidra-core --example copy_bench -- [folder to work in]

use obsidra_core::ops::{Control, Request, run};
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

fn main() {
    let base = std::env::args_os().nth(1).map_or_else(std::env::temp_dir, PathBuf::from).join(format!("obsidra-bench-{}", std::process::id()));
    let src = base.join("src");
    for d in 0..100 {
        let dir = src.join(format!("d{d}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            std::fs::write(dir.join(format!("f{f}.txt")), vec![b'x'; 200 + f * 90]).unwrap();
        }
    }
    let ask = |_: &_| unreachable!("the target is empty");
    for round in 0..3 {
        let to = |who: &str| {
            let dir = base.join(format!("{who}{round}"));
            std::fs::create_dir(&dir).unwrap();
            dir
        };
        let cp = to("cp");
        let t = Instant::now();
        assert!(Command::new("cp").arg("-r").arg(&src).arg(&cp).status().unwrap().success());
        let cp = t.elapsed();
        let ours = to("ours");
        let t = Instant::now();
        let report = run(&Request::Copy { sources: vec![src.clone()], to: ours }, &Control::default(), &ask);
        assert!(report.failed.is_empty(), "{report:?}");
        println!("cp -r {cp:>9.1?}   obsidra {:>9.1?}", t.elapsed());
    }
    std::fs::remove_dir_all(base).unwrap();
}

//! cargo run --release -p obsidra-core --example list_bench -- /some/folder
fn main() {
    let dir = std::env::args().nth(1).expect("a folder");
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let mut l: Vec<_> = obsidra_core::list::list_dir(dir.as_ref()).unwrap().into_iter().map(std::sync::Arc::new).collect();
        let read = t.elapsed();
        obsidra_core::sort::sort(&mut l, Default::default());
        println!("{} entries: read {read:?}, read + sort {:?}", l.len(), t.elapsed());
    }
}

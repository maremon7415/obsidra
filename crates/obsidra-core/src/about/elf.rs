//! Programs and libraries of Linux and its relatives.

use super::*;
use memchr::memmem;
use std::collections::HashSet;

/// Reads numbers of either size and order. What is missing counts as 0.
struct Bytes<'a> {
    all: &'a [u8],
    big: bool,
    wide: bool,
}

impl Bytes<'_> {
    fn number(&self, at: usize, len: usize) -> u64 {
        let Some(part) = at.checked_add(len).and_then(|end| self.all.get(at..end)) else { return 0 };
        let add = |n: u64, b: &u8| n << 8 | u64::from(*b);
        if self.big { part.iter().fold(0, add) } else { part.iter().rev().fold(0, add) }
    }

    /// As wide as an address; `narrow` and `wide` say where it stands in each kind.
    fn word(&self, narrow: usize, wide: usize) -> u64 {
        if self.wide { self.number(wide, 8) } else { self.number(narrow, 4) }
    }
}

struct Section {
    name: String,
    kind: u64,
    flags: u64,
    address: u64,
    at: u64,
    size: u64,
    link: usize,
    info: usize,
}

/// A name in a table of names.
fn name(names: &[u8], at: u64) -> String {
    let part = names.get(at as usize..).unwrap_or_default();
    let part = &part[..part.len().min(512)];
    String::from_utf8_lossy(&part[..memchr::memchr(0, part).unwrap_or(part.len())]).into_owned()
}

pub fn read(source: &Source, path: &Path) -> Read<About> {
    let head = source.at(0, 64);
    let (wide, big) = (head.get(4) == Some(&2), head.get(5) == Some(&2));
    let of = |all| Bytes { all, big, wide };
    if head.len() < 52 {
        return Err(Trouble::Damaged);
    }
    let h = of(&head);
    let (kind, machine) = (h.number(16, 2), h.number(18, 2));
    let (parts_at, sections_at) = (h.word(28, 32), h.word(32, 40));
    let base = if wide { 54 } else { 42 };
    let size = |i: usize| h.number(base + 2 * i, 2);
    let (part_size, part_count, section_size, mut section_count, mut names_in) = (size(0), size(1), size(2), size(3), size(4));

    // More sections than fit into the field are counted in the first of them.
    let first = source.at(sections_at, if sections_at > 0 { section_size } else { 0 });
    if section_count == 0 && sections_at > 0 {
        section_count = of(&first).word(20, 32);
    }
    if names_in == 0xffff {
        names_in = of(&first).number(if wide { 40 } else { 24 }, 4);
    }
    let table = if section_size >= 40 { source.at(sections_at, section_size.saturating_mul(section_count.min(200_000))) } else { vec![] };
    let mut sections: Vec<Section> = table
        .chunks_exact(section_size.max(1) as usize)
        .map(|s| {
            let s = of(s);
            Section {
                name: s.number(0, 4).to_string(),
                kind: s.number(4, 4),
                flags: s.word(8, 8),
                address: s.word(12, 16),
                at: s.word(16, 24),
                size: s.word(20, 32),
                link: s.number(if wide { 40 } else { 24 }, 4) as usize,
                info: s.number(if wide { 44 } else { 28 }, 4) as usize,
            }
        })
        .collect();
    let names = sections.get(names_in as usize).map(|s| source.at(s.at, s.size.min(LARGEST_SMALL))).unwrap_or_default();
    sections.iter_mut().for_each(|s| s.name = name(&names, s.name.parse().unwrap_or(0)));

    // The parts that are loaded, which are there even when the sections were taken out.
    let table = if part_size >= 32 { source.at(parts_at, part_size.saturating_mul(part_count)) } else { vec![] };
    let mut loaded = vec![];
    let (mut dynamic, mut starter, mut notes, mut stack, mut locked) = (None, String::new(), vec![], None, false);
    for p in table.chunks_exact(part_size.max(1) as usize) {
        let p = of(p);
        let (at, address, size) = (p.word(4, 8), p.word(8, 16), p.word(16, 32));
        match p.number(0, 4) {
            1 => loaded.push((address, at, size)),
            2 => dynamic = Some((at, size)),
            3 => starter = name(&source.at(at, size.min(4096)), 0),
            4 if notes.len() < 16 => notes.push(source.at(at, size.min(64 << 10))),
            0x6474_e551 => stack = Some(p.number(if wide { 4 } else { 24 }, 4)),
            0x6474_e552 => locked = true,
            _ => {}
        }
    }
    let place = |address: u64| loaded.iter().find(|l| address >= l.0 && address - l.0 < l.2).map(|l| l.1.saturating_add(address - l.0));

    let entry = if wide { 16 } else { 8 };
    let table = dynamic.map(|(at, size)| source.at(at, size.min(4 << 20))).unwrap_or_default();
    let told: Vec<(u64, u64)> = table.chunks_exact(entry).map(|e| (of(e).number(0, entry / 2), of(e).number(entry / 2, entry / 2))).take_while(|e| e.0 != 0).collect();
    let one = |tag| told.iter().find(|t| t.0 == tag).map(|t| t.1);
    let names = one(5).and_then(place).map(|at| source.at(at, one(10).unwrap_or(0).min(LARGEST_SMALL))).unwrap_or_default();
    let named = |tag| told.iter().filter(move |t| t.0 == tag).map(|t| name(&names, t.1)).collect::<Vec<_>>();
    let mut needed = named(1);
    needed.truncate(1000);
    let (flags, flags_1) = (one(30).unwrap_or(0), one(0x6fff_fffb).unwrap_or(0));
    let at_once = one(24).is_some() || flags & 8 != 0 || flags_1 & 1 != 0;
    let pie = kind == 3 && (flags_1 & 0x0800_0000 != 0 || !starter.is_empty() && one(14).is_none());

    let mut about = About { program: true, ..About::default() };
    let what = match kind {
        1 if sections.iter().any(|s| s.name == ".modinfo") => t!("Module of the kernel"),
        1 => t!("Compiled code that is not linked yet"),
        2 => t!("Program"),
        3 if pie => t!("Program"),
        3 => t!("Shared library"),
        4 => t!("Memory of a program that crashed"),
        _ => t!("Compiled file"),
    };
    about.line = format!("{what} · {} · {}", self::machine(machine), if wide { t!("64-bit") } else { t!("32-bit") });

    let mut card = Card::new("");
    card.text(t!("Made for"), format!("{}, {}, {}", self::machine(machine), if wide { t!("64-bit") } else { t!("32-bit") }, if big { "big-endian" } else { "little-endian" }));
    card.text(t!("System"), system(head[7]));
    card.text(t!("Name as a library"), named(14).join(", "));
    card.add(t!("Started by"), Value::Code(starter.clone()));
    card.add(t!("Looks for libraries in"), Value::Code(named(29).into_iter().chain(named(15)).collect::<Vec<_>>().join("\n")));
    let stripped = !sections.iter().any(|s| s.kind == 2);
    let debug = sections.iter().any(|s| s.name.starts_with(".debug_") || s.name.starts_with(".zdebug_"));
    if kind != 4 {
        card.text(t!("Names of functions"), if stripped { t!("Taken out (stripped)") } else { t!("Included") });
        card.text(t!("Data for debuggers"), if debug { t!("Included") } else { t!("None") });
    }
    if kind == 2 || kind == 3 {
        card.text(t!("Linked"), if dynamic.is_none() || needed.is_empty() && starter.is_empty() { t!("Needs no libraries (static)") } else { t!("Uses shared libraries") });
    }
    if let Some(s) = sections.iter().find(|s| s.name == ".comment") {
        let all = source.at(s.at, s.size.min(64 << 10));
        let mut seen = HashSet::new();
        let made: Vec<_> = all.split(|b| *b == 0).map(|p| String::from_utf8_lossy(p).trim().to_owned()).filter(|p| !p.is_empty() && seen.insert(p.clone())).take(6).collect();
        card.text(t!("Made with"), made.join("\n"));
    }
    let mut build = false;
    for note in &notes {
        each_note(note, &of, &mut |from, kind, data| match (from, kind) {
            (b"GNU", 3) if !std::mem::replace(&mut build, true) => card.add(t!("Build ID"), Value::Code(data.iter().map(|b| format!("{b:02x}")).collect())),
            (b"GNU", 1) => {
                let d = of(data);
                card.text(t!("Oldest Linux it runs on"), format!("{}.{}.{}", d.number(4, 4), d.number(8, 4), d.number(12, 4)));
            }
            _ => {}
        });
    }
    about.cards.push(card);

    if kind == 2 || kind == 3 {
        let mut safe = Card::new(t!("Protection"));
        let yes = |on, name: &str| if on { name.to_owned() } else { t!("No").into() };
        if kind == 2 || pie {
            safe.text(t!("Lies anywhere in memory (PIE)"), yes(pie, t!("Yes")));
        }
        safe.text(t!("Tables are locked (RELRO)"), if locked && at_once { t!("Yes, all of them").into() } else { yes(locked, t!("Some of them")) });
        safe.text(t!("Data can’t be run (NX)"), yes(stack.is_some_and(|f| f & 1 == 0), t!("Yes")));
        about.cards.push(safe);
    }

    let mut table = Table::new(t!("Libraries"), &[t!("Library"), t!("Found at")], 1);
    // Only where its own kind of program could run.
    let here = kind != 1 && machine == this_machine() && wide == cfg!(target_pointer_width = "64");
    let ways: Vec<String> = named(29).into_iter().chain(named(15)).collect();
    let cache = if here { std::fs::read("/etc/ld.so.cache").unwrap_or_default() } else { vec![] };
    let mut missing = vec![];
    for library in &needed {
        let found = here.then(|| find(library, &ways, path, &cache));
        if found == Some(None) {
            missing.push(library.clone());
        }
        table.add(vec![Value::Code(library.clone()), match found { Some(Some(at)) => Value::Code(at), Some(None) => Value::Text(t!("Not on this computer").into()), None => Value::Text("–".into()) }]);
    }
    if !missing.is_empty() {
        about.cards[0].note = Some((Tone::Warning, tn!("{n} library that it needs is not on this computer: {names}", "{n} libraries that it needs are not on this computer: {names}", n = missing.len(), names = missing.join(", "))));
    }
    about.tables.push(table);

    let mut table = Table::new(t!("Sections"), &[t!("Name"), t!("Size"), t!("Address"), t!("What for")], 0);
    for s in sections.iter().skip(1) {
        if !table.add(vec![Value::Code(s.name.clone()), Value::Size(s.size), Value::Address(s.address), Value::Text(purpose(s).into())]) {
            break;
        }
    }
    about.tables.push(table);

    // All names when they are there, else those that other programs may use.
    if let Some(all) = sections.iter().find(|s| s.kind == 2).or_else(|| sections.iter().find(|s| s.kind == 11)) {
        about.tables.push(symbols(source, all, &sections, wide, big));
    }
    about.tables.retain(|t| !t.rows.is_empty());
    Ok(about)
}

fn symbols(source: &Source, all: &Section, sections: &[Section], wide: bool, big: bool) -> Table {
    let mut table = Table::new(t!("Symbols"), &[t!("Name"), t!("Kind"), t!("Size"), t!("Address"), t!("Reach")], 0);
    let names = sections.get(all.link).map(|s| source.at(s.at, s.size.min(256 << 20))).unwrap_or_default();
    let long = if wide { 24 } else { 16 };
    let bytes = source.at(all.at, all.size.min(256 << 20));
    for (i, s) in bytes.chunks_exact(long).enumerate().skip(1) {
        let s = Bytes { all: s, big, wide };
        let name = name(&names, s.number(0, 4));
        let (info, section) = if wide { (s.number(4, 1), s.number(6, 2)) } else { (s.number(12, 1), s.number(14, 2)) };
        let kind = match info & 15 {
            1 => t!("Data"),
            2 => t!("Function"),
            // Sections and files are not what anyone looks for.
            3 | 4 => continue,
            6 => t!("Data of a thread"),
            10 => t!("Function that is chosen at the start"),
            _ => "",
        };
        if name.is_empty() {
            continue;
        }
        let reach = match (section, info >> 4) {
            (0, 2) => t!("From elsewhere, may be missing"),
            (0, _) => t!("From elsewhere"),
            (_, 0) => t!("Only inside"),
            _ if i < all.info => t!("Only inside"),
            (_, 2) => t!("For others, can be replaced"),
            _ => t!("For others"),
        };
        if !table.add(vec![Value::Code(name), Value::Text(kind.into()), Value::Size(s.word(8, 16)), Value::Address(s.word(4, 8)), Value::Text(reach.into())]) {
            break;
        }
    }
    table
}

type Note<'a, 't> = dyn FnMut(&[u8], u64, &'a [u8]) + 't;

fn each_note<'a>(all: &'a [u8], of: &impl Fn(&'a [u8]) -> Bytes<'a>, tell: &mut Note<'a, '_>) {
    let mut at = 0;
    while at + 12 <= all.len() {
        let b = of(all);
        let (name, data, kind) = (b.number(at, 4) as usize, b.number(at + 4, 4) as usize, b.number(at + 8, 4));
        let from = at + 12;
        let start = from + name.next_multiple_of(4);
        let (Some(name), Some(part)) = (all.get(from..from + name), all.get(start..start + data)) else { return };
        tell(name.strip_suffix(b"\0").unwrap_or(name), kind, part);
        at = start + data.next_multiple_of(4);
    }
}

/// Where the system would find a library: the ways that the program names, then what the system has listed, then the
/// usual folders.
fn find(library: &str, ways: &[String], program: &Path, cache: &[u8]) -> Option<String> {
    if library.contains('/') {
        return Path::new(library).exists().then(|| library.to_owned());
    }
    let beside = program.parent().unwrap_or(Path::new("/")).to_string_lossy();
    let own = ways.iter().flat_map(|w| w.split(':')).map(|w| w.replace("$ORIGIN", &beside).replace("${ORIGIN}", &beside));
    let there = |dir: String| Some(format!("{}/{library}", dir.trim_end_matches('/'))).filter(|p| Path::new(p).exists());
    if let Some(found) = own.filter(|w| w.starts_with('/')).find_map(there) {
        return Some(found);
    }
    let end = format!("/{library}\0");
    let listed = memmem::find_iter(cache, end.as_bytes()).filter_map(|at| {
        let start = memchr::memrchr(0, &cache[..at]).map_or(0, |n| n + 1);
        std::str::from_utf8(&cache[start..at + end.len() - 1]).ok().filter(|p| p.starts_with('/') && Path::new(p).exists() && is_wide(p))
    });
    let mut listed = listed.map(str::to_owned);
    listed.next().or_else(|| ["/lib64", "/usr/lib64", "/lib", "/usr/lib"].into_iter().map(String::from).find_map(there))
}

/// Libraries of 32 bits are listed as well.
fn is_wide(path: &str) -> bool {
    use std::io::Read as _;
    let mut head = [0; 5];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head[4] == if cfg!(target_pointer_width = "64") { 2 } else { 1 }
}

fn this_machine() -> u64 {
    match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        "riscv64" => 243,
        "x86" => 3,
        "arm" => 40,
        "powerpc64" => 21,
        "s390x" => 22,
        "loongarch64" => 258,
        _ => 0,
    }
}

fn machine(n: u64) -> String {
    match n {
        3 => "x86",
        8 => "MIPS",
        20 => "PowerPC",
        21 => "PowerPC 64",
        22 => "IBM Z",
        40 => "ARM",
        43 => "SPARC 64",
        50 => "Itanium",
        62 => "x86-64",
        83 => "AVR",
        94 => "Xtensa",
        183 => "ARM64",
        190 => "NVIDIA CUDA",
        224 => "AMD GPU",
        243 => "RISC-V",
        247 => "BPF",
        258 => "LoongArch",
        _ => return t!("Processor {n}", n),
    }
    .into()
}

fn system(n: u8) -> &'static str {
    match n {
        2 => "NetBSD",
        3 => "Linux",
        6 => "Solaris",
        9 => "FreeBSD",
        12 => "OpenBSD",
        // Most files for Linux say nothing.
        _ => "",
    }
}

fn purpose(s: &Section) -> &'static str {
    match s.name.as_str() {
        ".text" => t!("The code"),
        ".rodata" => t!("Data that never changes"),
        ".data" => t!("Data with a value at the start"),
        ".bss" => t!("Data that starts empty; takes no room in the file"),
        ".symtab" | ".dynsym" => t!("Names of functions and data"),
        ".strtab" | ".dynstr" | ".shstrtab" => t!("Letters of the names"),
        ".dynamic" => t!("What the starter has to know"),
        ".interp" => t!("The program that starts it"),
        ".comment" => t!("What it was made with"),
        n if n.starts_with(".debug_") || n.starts_with(".zdebug_") => t!("For debuggers"),
        n if n.starts_with(".rel") => t!("Places to fill in at the start"),
        n if n.starts_with(".note") => t!("Notes"),
        _ if s.flags & 4 != 0 => t!("Code"),
        _ => "",
    }
}

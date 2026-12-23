use super::*;
use std::process::Command;

fn about(name: &str, bytes: &[u8]) -> Read<About> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    read(&path)
}

fn fact<'a>(card: &'a Card, name: &str) -> &'a str {
    card.facts.iter().find(|f| f.0 == name).map_or("", |f| match &f.1 { Value::Text(t) | Value::Code(t) => t, _ => "?" })
}

/// None where the tool is not installed.
fn made(dir: &Path, tool: &str, args: &[&str]) -> Option<()> {
    let out = Command::new(tool).args(args).current_dir(dir).output().ok()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Some(())
}

/// Damaged and random files are told apart from good ones without a panic or a wait.
fn survives(name: &str, good: &[u8]) {
    let mut seed = 7u32;
    let mut dice = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 8) as usize
    };
    for _ in 0..300 {
        let mut bad = good.to_vec();
        for _ in 0..1 + dice() % 8 {
            let at = dice() % bad.len().min(if dice() % 2 == 0 { 400 } else { usize::MAX });
            bad[at] = [0, 0xff, 0x80, dice() as u8][dice() % 4];
        }
        bad.truncate(if dice() % 3 == 0 { 1 + dice() % bad.len() } else { bad.len() });
        let _ = about(name, &bad);
    }
}

#[test]
fn programs() {
    let us = std::env::current_exe().unwrap();
    let a = read(&us).unwrap();
    assert!(a.line.starts_with("Program · "), "{}", a.line);
    assert!(fact(&a.cards[0], "Started by").contains("/ld-") || cfg!(target_env = "musl"));
    assert_eq!(fact(&a.cards[0], "Names of functions"), "Included");
    let libraries = &a.tables[0];
    assert!(libraries.rows.iter().any(|r| matches!((&r[0], &r[1]), (Value::Code(n), Value::Code(at)) if n.starts_with("libc.so") && at.starts_with('/'))), "{:?}", libraries.rows);
    let symbols = a.tables.iter().find(|t| t.name == "Symbols").unwrap();
    assert!(symbols.rows.iter().any(|r| r[0] == Value::Code("main".into())));

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.c"), "int kept = 5; static int own(void) { return 1; } int add(int a) { return a + own() + kept; }").unwrap();
    if made(dir.path(), "gcc", &["-shared", "-fPIC", "-Wl,-soname,liba.so.1,-z,relro,-z,now", "-o", "liba.so.1.2", "a.c"]).is_none() {
        return;
    }
    let lib = dir.path().join("liba.so.1.2");
    let a = read(&lib).unwrap();
    assert!(a.line.starts_with("Shared library · "), "{}", a.line);
    assert_eq!((fact(&a.cards[0], "Name as a library"), fact(&a.cards[1], "Tables are locked (RELRO)"), fact(&a.cards[1], "Data can’t be run (NX)")), ("liba.so.1", "Yes, all of them", "Yes"));
    let symbols = a.tables.iter().find(|t| t.name == "Symbols").unwrap();
    let reach = |name: &str| symbols.rows.iter().find(|r| r[0] == Value::Code(name.into())).map(|r| r[4].clone());
    assert_eq!((reach("add"), reach("own")), (Some(Value::Text("For others".into())), Some(Value::Text("Only inside".into()))));
    let bytes = std::fs::read(&lib).unwrap();
    survives("liba.so", &bytes);

    made(dir.path(), "strip", &["liba.so.1.2"]);
    let a = read(&lib).unwrap();
    assert_eq!(fact(&a.cards[0], "Names of functions"), "Taken out (stripped)");
    assert!(a.tables.iter().any(|t| t.name == "Symbols"));

    // A program whose library is gone.
    std::fs::write(dir.path().join("m.c"), "int add(int); int main(void) { return add(1); }").unwrap();
    made(dir.path(), "gcc", &["-o", "m", "m.c", "./liba.so.1.2"]);
    std::fs::remove_file(&lib).unwrap();
    let a = read(&dir.path().join("m")).unwrap();
    assert!(a.cards[0].note.as_ref().is_some_and(|n| n.0 == Tone::Warning && n.1.contains("liba.so.1")), "{:?}", a.cards[0].note);
}

#[test]
fn certificates() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path();
    let new = ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "k.pem", "-out", "c.pem", "-days", "90", "-subj", "/CN=example.org/O=Example Ltd/C=DE", "-addext", "subjectAltName=DNS:example.org,DNS:*.example.org,IP:10.0.0.1"];
    if made(at, "openssl", &new).is_none() {
        return;
    }
    let a = read(&at.join("c.pem")).unwrap();
    let card = &a.cards[0];
    assert_eq!((a.title.as_str(), a.line.as_str(), a.text), ("example.org", "Certificate", true));
    assert_eq!((fact(card, "Issued to"), fact(card, "Issued by"), fact(card, "Key")), ("example.org\nExample Ltd, DE", "Itself (self-signed)", "RSA, 2048 bits"));
    assert_eq!((fact(card, "Names it is good for"), fact(card, "Signed with")), ("example.org\n*.example.org\n10.0.0.1", "SHA-256, RSA"));
    assert!(matches!(&card.note, Some((Tone::Good, t)) if t.contains("89") || t.contains("90")), "{:?}", card.note);
    let print = Command::new("openssl").args(["x509", "-in", "c.pem", "-noout", "-fingerprint", "-sha256"]).current_dir(at).output().unwrap();
    assert!(String::from_utf8_lossy(&print.stdout).to_lowercase().contains(fact(card, "SHA-256")));

    // Nothing of the key itself is told.
    let a = read(&at.join("k.pem")).unwrap();
    assert_eq!((fact(&a.cards[0], "Key"), a.cards[0].facts.len()), ("RSA, 2048 bits", 2));
    made(at, "openssl", &["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "e.pem"]);
    assert_eq!(fact(&read(&at.join("e.pem")).unwrap().cards[0], "Key"), "EC, P-256");
    made(at, "openssl", &["pkey", "-in", "e.pem", "-aes256", "-passout", "pass:x", "-out", "l.pem"]);
    assert_eq!(fact(&read(&at.join("l.pem")).unwrap().cards[0], "Password"), "Needed to use it");
    made(at, "openssl", &["pkey", "-in", "e.pem", "-pubout", "-outform", "DER", "-out", "p.der"]);
    assert_eq!(fact(&read(&at.join("p.der")).unwrap().cards[0], "Key"), "EC, P-256");

    made(at, "openssl", &["req", "-new", "-key", "e.pem", "-subj", "/CN=wish", "-addext", "subjectAltName=DNS:wish.org", "-outform", "DER", "-out", "r.csr"]);
    let a = read(&at.join("r.csr")).unwrap();
    assert_eq!((a.line.as_str(), fact(&a.cards[0], "For"), fact(&a.cards[0], "Names it is good for")), ("Request for a certificate", "wish", "wish.org"));
    made(at, "openssl", &["crl2pkcs7", "-nocrl", "-certfile", "c.pem", "-certfile", "c.pem", "-outform", "DER", "-out", "b.p7b"]);
    assert_eq!(read(&at.join("b.p7b")).unwrap().cards.len(), 2);
    made(at, "openssl", &["x509", "-in", "c.pem", "-outform", "DER", "-out", "c.der"]);
    assert_eq!(read(&at.join("c.der")).unwrap().title, "example.org");
    survives("c.der", &std::fs::read(at.join("c.der")).unwrap());
    survives("c.pem", &std::fs::read(at.join("c.pem")).unwrap());
    assert!(about("x.pem", b"hello").is_err());
}

#[test]
fn keys_for_ssh() {
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me@home";
    let a = about("id.pub", key.as_bytes()).unwrap();
    assert_eq!((fact(&a.cards[0], "Key"), fact(&a.cards[0], "Note")), ("Ed25519", "me@home"));
    assert!(fact(&a.cards[0], "SHA-256").starts_with("SHA256:"));
    assert!(about("x.pub", b"ssh-rsa !!").is_err());
}

#[test]
fn modules_of_others() {
    // (module (import "env" "log" (func (type 0))) (memory 1) (func (type 0)) (export "run" (func 1)))
    let wasm = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x02\x0b\x01\x03env\x03log\0\0\x03\x02\x01\0\x05\x03\x01\0\x01\x07\x07\x01\x03run\0\x01\x0a\x04\x01\x02\0\x0b";
    let a = about("m.wasm", wasm).unwrap();
    let names: Vec<_> = a.tables.iter().map(|t| (t.name.as_str(), t.rows.len())).collect();
    assert_eq!(names, [("Exports", 1), ("Imports", 1), ("Sections", 6)]);
    assert_eq!(a.tables[1].rows[0], [Value::Code("env".into()), Value::Code("log".into()), Value::Text("Function".into())]);
    survives("m.wasm", wasm);

    let mut pyc = vec![0xcb, 0x0d, b'\r', b'\n', 0, 0, 0, 0];
    pyc.extend([0, 0, 0, 0x60, 5, 0, 0, 0, 0xe3]);
    let a = about("m.cpython-312.pyc", &pyc).unwrap();
    assert_eq!((fact(&a.cards[0], "Version"), &a.cards[0].facts[2].1), ("Python 3.12", &Value::Size(5)));
    assert!(about("m.pyc", b"abc").is_err());
}

#[test]
fn tables_of_data() {
    let hex: String = include_str!("table.hex").split_whitespace().collect();
    let bytes: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
    let a = about("t.parquet", &bytes).unwrap();
    assert!(a.line.starts_with("3 rows"), "{}", a.line);
    let columns: Vec<_> = a.tables[0].rows.iter().map(|r| (r[0].clone(), r[1].clone())).collect();
    let is = |n: &str, k: &str| (Value::Code(n.into()), Value::Text(k.into()));
    assert_eq!(columns, [is("id", "Whole number, 64-bit"), is("name", "Text"), is("at", "Date and time"), is("place", "Group"), is("place.x", "Number, 64-bit"), is("place.y", "Yes or no"), is("last", "Date")]);
    assert_eq!(a.tables[0].rows[1][4], Value::Text("Snappy".into()));
    survives("t.parquet", &bytes);
}

#[test]
fn subtitles_as_a_table() {
    let a = about("a.srt", "1\n00:00:01,500 --> 00:00:03,000\nHello\n\n2\n01:00:00,000 --> 01:00:02,000\nBye\n".as_bytes()).unwrap();
    assert_eq!((a.line.as_str(), a.tables[0].rows.len()), ("2 lines · 0:00:01.500 – 1:00:02.000", 2));
    let ass = "[Events]\nFormat: Layer, Start, End\nDialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,{\\an8}Hi, you\\Nthere\n";
    assert_eq!(about("a.ass", ass.as_bytes()).unwrap().tables[0].rows[0], [Value::Moment(1000), Value::Moment(3500), Value::Text("2.5".into()), Value::Text("Hi, you\nthere".into())]);
    assert!(about("a.srt", b"nothing").is_err());
}

//! Two stations on this computer alone. Nothing here leaves it.

use super::*;
use crate::Cancel;
use std::sync::mpsc::{Receiver, channel};

struct Side {
    station: Station,
    events: Receiver<Event>,
    into: tempfile::TempDir,
}

/// Every test meets at a port of its own.
fn side(name: &str, meet: u16) -> Side {
    let into = tempfile::tempdir().unwrap();
    let identity = Identity::load(&into.path().join("config/identity")).unwrap();
    let (tx, events) = channel();
    let me = Arc::new(Me { name: name.into(), identity });
    let station = Station::start(me, Net { at: Ipv4Addr::LOCALHOST, meet }, into.path().join("Downloads"), move |e| _ = tx.send(e)).unwrap();
    Side { station, events, into }
}

impl Side {
    fn found(&self) -> Device {
        loop {
            if let Event::Found(d) = self.events.recv_timeout(Duration::from_secs(10)).expect("someone is found") {
                return d;
            }
        }
    }

    fn offered(&self) -> Offer {
        loop {
            if let Event::Offered(o) = self.events.recv_timeout(Duration::from_secs(10)).expect("an offer") {
                return o;
            }
        }
    }

    fn device(&self) -> Device {
        Device::new(&self.station.me().info(Some(self.station.0.port)), Ipv4Addr::LOCALHOST.into()).unwrap()
    }

    fn downloads(&self) -> PathBuf {
        self.into.path().join("Downloads")
    }
}

fn quiet(_: crate::archive::Progress) {}

#[test]
fn an_identity_stays_and_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("a/identity");
    let first = Identity::load(&file).unwrap().fingerprint;
    assert_eq!(first.len(), 64);
    assert_eq!(Identity::load(&file).unwrap().fingerprint, first);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    std::fs::write(&file, "broken").unwrap();
    assert_ne!(Identity::load(&file).unwrap().fingerprint, first);
}

#[test]
fn finds_and_sends_a_folder() {
    let (a, b) = (side("Desk", 41801), side("Lap\u{202e}top", 41801));
    b.station.set_receiving(true);
    a.station.set_looking(true);
    let to = a.found();
    assert_eq!((to.name.as_str(), to.at.port(), &to.fingerprint), ("Laptop", b.station.0.port, &b.station.me().identity.fingerprint));
    let t = tempfile::tempdir().unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7) as u8).collect();
    std::fs::create_dir_all(t.path().join("Trip/Days")).unwrap();
    std::fs::write(t.path().join("Trip/Days/one & 100%.bin"), &big).unwrap();
    std::fs::write(t.path().join("Trip/empty"), "").unwrap();
    std::os::unix::fs::symlink("/etc/passwd", t.path().join("Trip/link")).unwrap();
    std::fs::write(t.path().join("a.txt"), "hello").unwrap();
    // Something of the same name is there already.
    std::fs::create_dir_all(b.downloads()).unwrap();
    std::fs::write(b.downloads().join("a.txt"), "mine").unwrap();
    let items = [t.path().join("Trip"), t.path().join("a.txt")];
    let me = a.station.me().clone();
    let sending = std::thread::spawn(move || send(&me, &to, &items, None, &Cancel::default(), &quiet));
    let offer = b.offered();
    assert_eq!((offer.from.as_str(), offer.total(), offer.files.len()), ("Desk", 3_000_005, 3));
    let got = offer.accept(&Cancel::default(), &quiet).unwrap();
    assert_eq!(sending.join().unwrap().unwrap(), 3);
    assert_eq!((got.files, got.expected), (3, 3));
    assert_eq!(got.items, [b.downloads().join("Trip"), b.downloads().join("a (2).txt")]);
    assert_eq!(std::fs::read(b.downloads().join("Trip/Days/one & 100%.bin")).unwrap(), big);
    assert_eq!(std::fs::read_to_string(b.downloads().join("a.txt")).unwrap(), "mine");
    assert!(!b.downloads().join("Trip/link").exists());
    assert_eq!(std::fs::read_dir(b.downloads()).unwrap().count(), 3, "no scratch folder is left");
}

#[test]
fn no_means_no() {
    let (a, b) = (side("Desk", 41802), side("Laptop", 41802));
    let t = tempfile::tempdir().unwrap();
    let file = [t.path().join("a.txt")];
    std::fs::write(&file[0], "hello").unwrap();
    let to = b.device();
    let me = a.station.me();
    let go = |to: &Device| send(me, to, &file, None, &Cancel::default(), &quiet).unwrap_err();
    // Off until turned on: nobody is even asked.
    assert_eq!(go(&to).downcast_ref(), Some(&Refusal::Refused));
    assert!(b.events.try_recv().is_err());
    b.station.set_receiving(true);
    // Someone else at that address.
    let other = Device { fingerprint: "0".repeat(64), ..to.clone() };
    assert!(format!("{:#}", go(&other)).contains("did not prove"));
    assert!(b.events.try_recv().is_err());
    std::thread::scope(|s| {
        let first = s.spawn(|| go(&to));
        let offer = b.offered();
        assert_eq!(go(&to).downcast_ref(), Some(&Refusal::Busy));
        drop(offer);
        assert_eq!(first.join().unwrap().downcast_ref(), Some(&Refusal::Refused));
        assert_eq!(go(&to).downcast_ref(), Some(&Refusal::TooMany), "no nagging");
    });
    assert!(!b.downloads().exists());
}

#[test]
fn cancelled_on_either_side() {
    let (a, b) = (side("Desk", 41803), side("Laptop", 41803));
    b.station.set_receiving(true);
    let t = tempfile::tempdir().unwrap();
    let file = [t.path().join("big")];
    std::fs::File::create(&file[0]).unwrap().set_len(4 << 30).unwrap();
    let (me, to) = (a.station.me(), b.device());
    let (stop_sending, stop) = (Cancel::default(), Cancel::default());
    std::thread::scope(|s| {
        // The sender gives up before there is an answer.
        let sending = s.spawn(|| send(me, &to, &file, None, &stop_sending, &quiet));
        let offer = b.offered();
        stop_sending.cancel();
        assert!(sending.join().unwrap().is_err());
        std::thread::sleep(Duration::from_millis(900));
        assert!(offer.withdrawn());
        drop(offer);
        // The receiver stops in the middle.
        let sending = s.spawn(|| send(me, &to, &file, None, &Cancel::default(), &quiet));
        let offer = b.offered();
        let halfway = |p: crate::archive::Progress| if p.done > 0 { stop.cancel() };
        assert!(offer.accept(&stop, &halfway).is_err());
        assert!(sending.join().unwrap().is_err());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(std::fs::read_dir(b.downloads()).unwrap().count(), 0);
    });
}

/// A sender that lies.
fn raw(me: &Me, to: &Device, path: &str, body: &[u8]) -> (u16, String) {
    let mut stream = wire::connect(&me.identity, to.at, &to.fingerprint, &Cancel::default()).unwrap();
    wire::ask(&mut stream, path, body.len() as u64).unwrap();
    stream.write_all(body).unwrap();
    let (status, body) = wire::answer(&mut stream, 1 << 20).unwrap();
    (status, String::from_utf8(body).unwrap())
}

#[test]
fn a_sender_that_lies_gets_nowhere() {
    let (a, b) = (side("Desk", 41804), side("Laptop", 41804));
    b.station.set_receiving(true);
    let (me, to) = (&**a.station.me(), b.device());
    let file = |name: &str, size: u64, sum: &str| serde_json::json!({ "id": "x", "fileName": name, "size": size, "fileType": "a/b", "sha256": sum });
    let sum: String = Sha256::digest(b"good").iter().map(|b| format!("{b:02x}")).collect();
    let body = serde_json::json!({ "info": { "alias": "Evil" }, "files": {
        "1": file("../../../out.txt", 4, &sum), "2": file("/etc/x", 4, &"0".repeat(64)), "3": file("out.txt", 2, ""), "4": file("..", 9, ""),
    }});
    assert_eq!(raw(me, &to, &format!("{API}/prepare-upload"), b"{}").0, 400);
    assert_eq!(raw(me, &to, "/other", b"").0, 404);
    std::thread::scope(|s| {
        let asked = s.spawn(|| raw(me, &to, &format!("{API}/prepare-upload"), &serde_json::to_vec(&body).unwrap()));
        let offer = b.offered();
        let names: Vec<_> = offer.files.iter().map(|f| f.0.to_str().unwrap()).collect();
        assert_eq!(names, ["out.txt", "etc/x", "out (2).txt", "File"]);
        let receiving = s.spawn(move || offer.accept(&Cancel::default(), &quiet));
        let (status, reply) = asked.join().unwrap();
        assert_eq!(status, 200);
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        let session = reply["sessionId"].as_str().unwrap();
        let up = |id: &str, token: &str, body: &[u8]| raw(me, &to, &format!("{API}/upload?sessionId={session}&fileId={id}&token={token}"), body).0;
        let token = |id: &str| reply["files"][id].as_str().unwrap();
        assert_eq!(up("1", token("2"), b"good"), 403, "the token of another file");
        assert_eq!(raw(me, &to, &format!("{API}/upload?sessionId=0&fileId=1&token={}", token("1")), b"good").0, 403);
        assert_eq!(raw(me, &to, &format!("{API}/upload"), b"good").0, 400);
        assert_eq!(up("1", token("1"), b"good"), 200);
        assert_eq!(up("1", token("1"), b"evil"), 409, "only once");
        assert_eq!(up("2", token("2"), b"good"), 422, "wrong checksum");
        assert_eq!(up("3", token("3"), b"far too long"), 500);
        assert_eq!(up("4", token("4"), b"short"), 500);
        let got = receiving.join().unwrap().unwrap();
        assert_eq!((got.files, got.expected), (1, 4));
        assert_eq!(std::fs::read_to_string(b.downloads().join("out.txt")).unwrap(), "good");
        assert!(!b.into.path().join("out.txt").exists());
    });
}

#[test]
fn names_stay_inside() {
    let safe = |n: &str| receive::safe(n).to_str().unwrap().to_owned();
    assert_eq!(safe("a/b.txt"), "a/b.txt");
    assert_eq!(safe("C:\\Users\\..\\x"), "C:/Users/x");
    assert_eq!(safe("/../.bashrc"), "_bashrc");
    assert_eq!(safe("a\n\0b\u{202e}gpj.exe"), "a__b_gpj.exe");
    assert_eq!(safe("///"), "File");
    let long = safe(&format!("{}.jpeg", "ü".repeat(300)));
    assert!(long.len() <= 200 && long.ends_with("ü.jpeg"));
}

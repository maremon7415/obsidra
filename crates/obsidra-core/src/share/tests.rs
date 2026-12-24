use super::*;
use std::fs;
use std::os::unix::fs::symlink;

struct Try {
    share: Share,
    events: Mutex<mpsc::Receiver<Event>>,
}

fn begin(files: &[PathBuf], into: Option<PathBuf>) -> Try {
    let (tx, events) = mpsc::channel();
    let tx = Mutex::new(tx);
    let how = Options { at: Some(Ipv4Addr::LOCALHOST), into, thumb: Box::new(|p: &Path| p.ends_with("a.png").then(|| b"small".to_vec())) };
    Try { share: Share::start(files, how, move |e| _ = tx.lock().unwrap().send(e)).unwrap(), events: Mutex::new(events) }
}

impl Try {
    fn raw(&self, text: &[u8]) -> (u16, String, Vec<u8>) {
        let mut tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, self.share.port())).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        tcp.write_all(text).unwrap();
        let mut all = vec![];
        _ = tcp.read_to_end(&mut all);
        let Some(at) = all.windows(4).position(|w| w == b"\r\n\r\n") else { return (0, String::new(), all) };
        let head = String::from_utf8(all[..at].to_vec()).unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), head, all[at + 4..].to_vec())
    }

    /// `path` comes after the secret part.
    fn get(&self, path: &str, more: &str) -> (u16, String, Vec<u8>) {
        self.raw(format!("GET /{}/{path} HTTP/1.1\r\nHost: x\r\n{more}\r\n", self.share.shared.token).as_bytes())
    }

    fn text(&self, path: &str) -> (u16, String) {
        let (status, _, body) = self.get(path, "");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    fn post(&self, path: &str, body: &[u8]) -> (u16, String) {
        let mut all = format!("POST /{}/{path} HTTP/1.1\r\nContent-Length: {}\r\n\r\n", self.share.shared.token, body.len()).into_bytes();
        all.extend(body);
        let (status, _, body) = self.raw(&all);
        (status, String::from_utf8(body).unwrap())
    }
}

fn sample() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join("Holiday & <b>");
    fs::create_dir_all(share.join("in ner/deep")).unwrap();
    fs::write(share.join("a.png"), "0123456789").unwrap();
    fs::write(share.join("in ner/deep/ü?#.txt"), "deep").unwrap();
    fs::write(share.join(".env"), "SECRET").unwrap();
    fs::write(dir.path().join("private"), "SECRET").unwrap();
    symlink("../private", share.join("link")).unwrap();
    symlink("..", share.join("up")).unwrap();
    symlink(dir.path(), share.join("in ner/out")).unwrap();
    (dir, share)
}

#[test]
fn pages_and_files() {
    let (_dir, folder) = sample();
    let t = begin(std::slice::from_ref(&folder), None);
    let (status, page) = t.text("");
    assert_eq!(status, 200);
    assert!(page.contains("Holiday &amp; &lt;b&gt;</h1>") && page.contains("f/0/in%20ner") && page.contains("t/0/a.png"), "{page}");
    assert!(!page.contains("SECRET") && !page.contains(".env") && !page.contains("link") && !page.contains("id=\"pick\""));
    assert!(t.text("f/0/in%20ner").1.contains("deep"));
    assert_eq!(t.text("f/0/in%20ner/deep/%C3%BC%3F%23.txt"), (200, "deep".into()));
    let (_, head, _) = t.get("d/0/a.png", "");
    assert!(head.contains("attachment; filename*=UTF-8''a.png") && head.contains("nosniff"));
    assert_eq!(t.text("t/0/a.png"), (200, "small".into()));
    let (status, head, body) = t.get("f/0/a.png", "Range: bytes=2-4\r\nUser-Agent: Mozilla (iPhone; x)\r\n");
    assert_eq!((status, &body[..]), (206, &b"234"[..]));
    assert!(head.contains("Content-Range: bytes 2-4/10") && head.contains("image/png"));
    assert_eq!(t.get("f/0/a.png", "Range: bytes=-3\r\n").2, b"789");
    assert_eq!(t.get("f/0/a.png", "Range: bytes=50-\r\n").0, 416);
    let visit = &t.share.visits()[0];
    assert_eq!((visit.address, visit.file.as_deref()), (Ipv4Addr::LOCALHOST.into(), Some("a.png")));
    drop(folder);
}

#[test]
fn nothing_outside() {
    let (dir, folder) = sample();
    let t = begin(&[folder, dir.path().join("private")], None);
    assert!(t.text("f/0/a.png").0 == 200 && t.text("f/1").0 == 200);
    for bad in [
        "f/0/../private", "f/0/%2e%2e/private", "f/0/..%2fprivate", "f/0/%2E%2E%2Fprivate", "f/0//private", "f/0/link", "f/0/up", "f/0/up/private", "f/0/in%20ner/out/private", "f/0/.env", "f/0/%2eenv", "f/2",
        "f/-1", "f/0/a.png/x", "f/0/a.png%00", "f/0/%", "f/0/%zz", "f/%2fetc%2fpasswd", "d/0/link", "t/0/link", "z/0/up", "z/0/link", "x/0", "f/0/..", "d/0/in%20ner", "../f/0/a.png",
    ] {
        let (status, body) = t.text(bad);
        assert!(status == 404 && !body.contains("SECRET"), "{bad}: {status}");
    }
    let token = t.share.shared.token.clone();
    for path in ["/".into(), "/x/".into(), format!("/{}/", &token[1..]), format!("/{}{}/", &token[..31], if token.ends_with('0') { 1 } else { 0 }), format!("/{token}"), "http://x/".into(), String::new()] {
        assert_eq!(t.raw(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes()).0, 404, "{path}");
    }
    assert_eq!(t.raw(format!("DELETE /{token}/f/0/a.png HTTP/1.1\r\n\r\n").as_bytes()).0, 405);
    assert_eq!(t.post("ask", b"[{\"name\":\"x\",\"size\":1}]").0, 403, "nobody may put files here");
    // What is swapped for a link later leads nowhere either.
    fs::remove_file(dir.path().join("private")).unwrap();
    symlink("/etc/passwd", dir.path().join("private")).unwrap();
    assert_eq!(t.text("f/1").0, 404);
}

#[test]
fn zips() {
    let (dir, folder) = sample();
    fs::create_dir(dir.path().join("other")).unwrap();
    fs::write(dir.path().join("other/private"), "twin").unwrap();
    let t = begin(&[folder, dir.path().join("private"), dir.path().join("other/private")], None);
    let (status, head, body) = t.get("z", "");
    assert!(status == 200 && head.contains("Shared%20files.zip"));
    let (mut whole, mut rest) = (vec![], &body[..]);
    loop {
        let end = rest.windows(2).position(|w| w == b"\r\n").unwrap();
        let size = usize::from_str_radix(std::str::from_utf8(&rest[..end]).unwrap(), 16).unwrap();
        if size == 0 {
            break;
        }
        whole.extend(&rest[end + 2..end + 2 + size]);
        rest = &rest[end + 4 + size..];
    }
    let mut zip = zip::ZipArchive::new(io::Cursor::new(whole)).unwrap();
    let mut names: Vec<_> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["Holiday & <b>/", "Holiday & <b>/a.png", "Holiday & <b>/in ner/", "Holiday & <b>/in ner/deep/", "Holiday & <b>/in ner/deep/ü?#.txt", "private", "private (2)"]);
    let mut text = String::new();
    zip.by_name("Holiday & <b>/in ner/deep/ü?#.txt").unwrap().read_to_string(&mut text).unwrap();
    assert_eq!(text, "deep");
}

#[test]
fn files_come_in_after_a_yes() {
    let (dir, folder) = sample();
    let into = dir.path().join("got");
    fs::create_dir(&into).unwrap();
    fs::write(into.join("x.txt"), "old").unwrap();
    let t = begin(&[folder], Some(into.clone()));
    assert!(t.text("").1.contains("id=\"pick\""));
    let ask = |yes: bool| {
        std::thread::scope(|s| {
            let asked = s.spawn(|| t.post("ask", b"[{\"name\":\"../../x.txt\",\"size\":3},{\"name\":\".hidden\",\"size\":2}]"));
            let offer = loop {
                if let Event::Offered(offer) = t.events.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap() {
                    break offer;
                }
            };
            assert_eq!(offer.files, [("x.txt".to_owned(), 3), ("_hidden".to_owned(), 2)]);
            if yes { offer.accept() } else { drop(offer) }
            asked.join().unwrap()
        })
    };
    assert_eq!(ask(false).0, 403);
    let (status, ticket) = ask(true);
    assert_eq!(status, 200);
    assert_eq!(t.post(&format!("put/{ticket}/0"), b"longer").0, 400);
    assert_eq!(t.post(&format!("put/{ticket}/0"), b"new").0, 403, "each only once");
    assert_eq!(t.post(&format!("put/{ticket}/1"), b"hi").0, 200);
    assert_eq!(t.post(&format!("put/{ticket}/2"), b"hi").0, 403);
    assert_eq!(t.post("put/nonsense/0", b"hi").0, 403);
    let (_, ticket) = ask(true);
    assert_eq!(t.post(&format!("put/{ticket}/0"), b"new").0, 200);
    assert_eq!((fs::read(into.join("x.txt")).unwrap(), fs::read(into.join("x (2).txt")).unwrap()), (b"old".to_vec(), b"new".to_vec()));
    assert_eq!(fs::read_dir(&into).unwrap().count(), 3, "nothing unfinished is left");
    for bad in [&b"[]"[..], b"{", b"[{\"name\":1}]"] {
        assert_eq!(t.post("ask", bad).0, 400);
    }
}

#[test]
fn limits_and_the_end() {
    let (_dir, folder) = sample();
    let t = begin(&[folder], None);
    let port = t.share.port();
    let idle: Vec<_> = (0..MOST_EACH).map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(t.text("").0, 0, "one address can't take every place");
    drop(idle);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(t.text("").0, 200);
    drop(t);
    std::thread::sleep(Duration::from_millis(300));
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    assert!(is_near("192.168.1.4".parse().unwrap()) && is_near("172.16.0.1".parse().unwrap()) && !is_near("8.8.8.8".parse().unwrap()) && !is_near("2001:db8::1".parse().unwrap()));
}

#[test]
fn ranges() {
    assert_eq!(part("", 10), Ok(None));
    assert_eq!(part("bytes=0-", 10), Ok(Some((0, 10))));
    assert_eq!(part("bytes=5-99", 10), Ok(Some((5, 10))));
    assert_eq!(part("bytes=-99", 10), Ok(Some((0, 10))));
    assert_eq!(part("bytes=0-1,4-5", 10), Ok(None));
    for bad in ["bytes=7-3", "bytes=+1-3", "bytes=-", "bytes=-0", "bytes=10-", "bytes=99999999999999999999-"] {
        assert_eq!(part(bad, 10), Err(()), "{bad}");
    }
}

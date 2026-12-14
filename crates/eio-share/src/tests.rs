//! End-to-end tests over 127.0.0.1 (never 0.0.0.0, so no firewall prompt).

use super::*;
use std::io::Cursor;
use std::net::TcpListener;

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn raw_request(port: u16, request: &[u8]) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    // The server may reject early and close; ignore write errors then.
    let _ = s.write_all(request);
    let _ = s.flush();
    let mut data = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset || e.kind() == io::ErrorKind::ConnectionAborted => break,
            Err(e) => panic!("read: {e}"),
        }
    }
    parse_response(&data, !request.starts_with(b"HEAD"))
}

fn parse_response(mut data: &[u8], check_length: bool) -> Resp {
    // Skip interim responses (100 Continue).
    while data.starts_with(b"HTTP/1.1 1") {
        let end = data.windows(4).position(|w| w == b"\r\n\r\n").expect("interim head");
        data = &data[end + 4..];
    }
    let end = data.windows(4).position(|w| w == b"\r\n\r\n").expect("response head");
    let head = String::from_utf8(data[..end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line.split(' ').nth(1).unwrap().parse().unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let raw = &data[end + 4..];
    let chunked = headers.iter().any(|(k, v)| k == "transfer-encoding" && v == "chunked");
    let body = if chunked { dechunk(raw) } else { raw.to_vec() };
    let resp = Resp { status, headers, body };
    if let (true, Some(len)) = (check_length, resp.header("content-length")) {
        assert_eq!(resp.body.len(), len.parse::<usize>().unwrap(), "content-length mismatch");
    }
    resp
}

fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let eol = raw.windows(2).position(|w| w == b"\r\n").expect("chunk size line");
        let size = usize::from_str_radix(std::str::from_utf8(&raw[..eol]).unwrap().trim(), 16).unwrap();
        raw = &raw[eol + 2..];
        if size == 0 {
            assert_eq!(raw, b"\r\n", "chunked trailer");
            return out;
        }
        out.extend_from_slice(&raw[..size]);
        assert_eq!(&raw[size..size + 2], b"\r\n");
        raw = &raw[size + 2..];
    }
}

fn get(port: u16, path: &str, extra: &[(&str, &str)]) -> Resp {
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (k, v) in extra {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    raw_request(port, req.as_bytes())
}

fn multipart(port: u16, path: &str, files: &[(&str, &[u8])], extra: &[(&str, &str)]) -> Resp {
    let boundary = "----WebKitFormBoundaryX3fz9QeAbc";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhello\r\n").as_bytes());
    for (name, data) in files {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\n",
        body.len()
    )
    .into_bytes();
    for (k, v) in extra {
        req.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    req.extend_from_slice(b"\r\n");
    req.extend_from_slice(&body);
    raw_request(port, &req)
}

fn token_of(server: &ShareServer) -> String {
    server.shared.token.clone()
}

fn events(server: &ShareServer) -> Vec<ShareEvent> {
    // Events are sent before/after the response; give the handler threads a moment.
    thread::sleep(Duration::from_millis(150));
    server.events().try_iter().collect()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    photo: PathBuf,
    notes: PathBuf,
    album: PathBuf,
    odd: PathBuf,
    photo_bytes: Vec<u8>,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let photo = tmp.path().join("ფოტო.jpg");
    let photo_bytes: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(&photo, &photo_bytes).unwrap();
    let notes = tmp.path().join("notes.txt");
    std::fs::write(&notes, "hello notes ".repeat(1000)).unwrap();
    let album = tmp.path().join("album");
    std::fs::create_dir_all(album.join("sub")).unwrap();
    std::fs::create_dir_all(album.join("empty")).unwrap();
    std::fs::write(album.join("a.txt"), b"aaa").unwrap();
    std::fs::write(album.join("sub").join("b 😀.txt"), b"bbbb").unwrap();
    let odd = tmp.path().join("R&D 'x' <i>.txt".replace(['<', '>'], "_"));
    std::fs::write(&odd, b"odd").unwrap();
    Fixture { _tmp: tmp, photo, notes, album, odd, photo_bytes }
}

/// Servers share the preferred port range, so end-to-end tests run one at a time
/// (otherwise "port is free after stop()" could see another test's server).
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn start_local(opts: ShareOptions) -> ShareServer {
    ShareServer::start_on(opts, IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("start")
}

#[test]
fn page_download_range_and_404() {
    let _serial = serial();
    let fx = fixture();
    let server = start_local(ShareOptions {
        files: vec![fx.photo.clone(), fx.notes.clone(), fx.album.clone(), fx.odd.clone()],
        device_name: "Test-PC".into(),
        ..Default::default()
    });
    let port = server.port();
    let tok = token_of(&server);
    assert_eq!(tok.len(), 32);
    assert_eq!(server.url(), format!("http://127.0.0.1:{port}/s/{tok}/"));
    assert_eq!(server.addresses(), vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);

    // Page.
    let page = get(port, &format!("/s/{tok}/"), &[]);
    assert_eq!(page.status, 200);
    assert!(page.header("content-type").unwrap().starts_with("text/html"));
    let html = String::from_utf8(page.body.clone()).unwrap();
    assert!(html.contains("Test-PC"));
    assert!(html.contains("ფოტო.jpg"));
    assert!(html.contains("album"));
    assert!(html.contains("R&amp;D &#39;x&#39; _i_.txt"), "file names must be escaped");
    assert!(html.contains("href=\"all.zip\""));
    assert!(!html.contains("id=\"pick\""), "no upload UI when not receiving");
    assert!(!html.contains("http://") && !html.contains("https://"), "no external URLs");

    // Without trailing slash -> redirect.
    let r = get(port, &format!("/s/{tok}"), &[]);
    assert_eq!(r.status, 301);
    assert_eq!(r.header("location"), Some(format!("/s/{tok}/").as_str()));

    // Full download of the Georgian-named file.
    let href = format!("/s/{tok}/f/0/{}", names::pct_encode("ფოტო.jpg"));
    let r = get(port, &href, &[]);
    assert_eq!(r.status, 200);
    assert_eq!(r.body, fx.photo_bytes);
    assert_eq!(r.header("content-type"), Some("image/jpeg"));
    assert_eq!(r.header("content-length"), Some("300000"));
    assert_eq!(r.header("accept-ranges"), Some("bytes"));
    assert_eq!(
        r.header("content-disposition"),
        Some("attachment; filename=\"____.jpg\"; filename*=UTF-8''%E1%83%A4%E1%83%9D%E1%83%A2%E1%83%9D.jpg")
    );

    // Range.
    let r = get(port, &href, &[("Range", "bytes=100-199")]);
    assert_eq!(r.status, 206);
    assert_eq!(r.header("content-range"), Some("bytes 100-199/300000"));
    assert_eq!(r.header("content-length"), Some("100"));
    assert_eq!(r.body, fx.photo_bytes[100..200]);
    let r = get(port, &href, &[("Range", "bytes=-10")]);
    assert_eq!(r.status, 206);
    assert_eq!(r.body, fx.photo_bytes[300_000 - 10..]);
    let r = get(port, &href, &[("Range", "bytes=999999-")]);
    assert_eq!(r.status, 416);
    assert_eq!(r.header("content-range"), Some("bytes */300000"));

    // HEAD.
    let r = raw_request(
        port,
        format!("HEAD {href} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-length"), Some("300000"));
    assert!(r.body.is_empty(), "HEAD must not send a body");

    // Keep-alive: two requests on one connection.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let notes_href = format!("/s/{tok}/f/1/notes.txt");
    s.write_all(format!("GET {notes_href} HTTP/1.1\r\nHost: x\r\nRange: bytes=0-4\r\n\r\nGET {notes_href} HTTP/1.1\r\nHost: x\r\nRange: bytes=6-10\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let text = String::from_utf8_lossy(&all);
    assert_eq!(text.matches("206 Partial Content").count(), 2);
    assert!(text.contains("\r\n\r\nhello"));
    assert!(text.ends_with("\r\n\r\nnotes"));

    // Wrong / missing token and unknown paths: empty 404.
    for path in [
        "/".to_string(),
        "/s/".to_string(),
        "/s/00000000000000000000000000000000/".to_string(),
        format!("/s/{tok}x/"),
        format!("/s/{}/", &tok[..31]),
        format!("/s/{tok}/f/99/x"),
        format!("/s/{tok}/nope"),
        format!("/s/{tok}/upload"),
        "/favicon.ico".to_string(),
    ] {
        let r = get(port, &path, &[]);
        assert_eq!(r.status, 404, "{path}");
        assert!(r.body.is_empty(), "{path}");
    }
    // Uploads are refused when receiving is off.
    let r = multipart(port, &format!("/s/{tok}/upload"), &[("x.txt", b"x")], &[]);
    assert_eq!(r.status, 404);

    let ev = events(&server);
    assert!(ev.contains(&ShareEvent::Visited { from: IpAddr::V4(Ipv4Addr::LOCALHOST) }));
    assert!(ev.contains(&ShareEvent::Downloaded {
        name: "ფოტო.jpg".into(),
        from: IpAddr::V4(Ipv4Addr::LOCALHOST)
    }));
}

#[test]
fn download_all_and_folder_zip() {
    let _serial = serial();
    let fx = fixture();
    let server = start_local(ShareOptions {
        files: vec![fx.photo.clone(), fx.notes.clone(), fx.album.clone()],
        device_name: "Test-PC".into(),
        ..Default::default()
    });
    let port = server.port();
    let tok = token_of(&server);

    let r = get(port, &format!("/s/{tok}/all.zip"), &[]);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("application/zip"));
    assert_eq!(r.header("transfer-encoding"), Some("chunked"));
    assert!(r.header("content-disposition").unwrap().contains("Test-PC%20files.zip"));
    let mut zip = zip::ZipArchive::new(Cursor::new(r.body)).expect("valid zip");
    let mut names: Vec<String> = (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "album/",
            "album/a.txt",
            "album/empty/",
            "album/sub/",
            "album/sub/b 😀.txt",
            "notes.txt",
            "ფოტო.jpg"
        ]
    );
    let mut content = Vec::new();
    zip.by_name("ფოტო.jpg").unwrap().read_to_end(&mut content).unwrap();
    assert_eq!(content, fx.photo_bytes);
    let mut s = String::new();
    zip.by_name("notes.txt").unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(s, "hello notes ".repeat(1000));
    let mut s = String::new();
    zip.by_name("album/sub/b 😀.txt").unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(s, "bbbb");

    // A shared folder is offered as its own ZIP.
    let r = get(port, &format!("/s/{tok}/f/2/album.zip"), &[]);
    assert_eq!(r.status, 200);
    assert!(r.header("content-disposition").unwrap().contains("album.zip"));
    let mut zip = zip::ZipArchive::new(Cursor::new(r.body)).expect("valid zip");
    let mut s = String::new();
    zip.by_name("album/a.txt").unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(s, "aaa");

    // HTTP/1.0 client: no chunking, body ends at close.
    let r = raw_request(port, format!("GET /s/{tok}/f/2/album.zip HTTP/1.0\r\n\r\n").as_bytes());
    assert_eq!(r.status, 200);
    assert!(r.header("transfer-encoding").is_none());
    assert!(zip::ZipArchive::new(Cursor::new(r.body)).is_ok());

    let ev = events(&server);
    assert!(ev.iter().any(|e| matches!(e, ShareEvent::Downloaded { name, .. } if name == "Test-PC files.zip")));
}

#[test]
fn upload_sanitized_unique_and_oversize() {
    let _serial = serial();
    let fx = fixture();
    let inbox = tempfile::tempdir().unwrap();
    std::fs::write(inbox.path().join("photo.jpg"), b"existing").unwrap();
    let server = start_local(ShareOptions {
        files: vec![fx.notes.clone()],
        receive_dir: Some(inbox.path().to_path_buf()),
        max_upload: 200_000,
        device_name: "Test-PC".into(),
        ..Default::default()
    });
    let port = server.port();
    let tok = token_of(&server);
    let up = format!("/s/{tok}/upload");

    let page = String::from_utf8(get(port, &format!("/s/{tok}/"), &[]).body).unwrap();
    assert!(page.contains("id=\"pick\"") && page.contains("multiple"));

    // Payload containing things that look like boundaries.
    let mut tricky: Vec<u8> = (0..150_000u32).map(|i| (i % 256) as u8).collect();
    tricky.extend_from_slice(b"\r\n--\r\n------WebKitFormBoundary\r\n--");
    tricky.extend_from_slice(&[b'\r'; 70_000]);
    tricky.truncate(199_000);

    let r = multipart(
        port,
        &up,
        &[("photo.jpg", &tricky), ("..\\..\\evil/CON.txt", b"con"), ("a:b?.txt", b"ab")],
        &[],
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let r2 = multipart(port, &up, &[("photo.jpg", b"third")], &[("Expect", "100-continue")]);
    assert_eq!(r2.status, 200);
    assert!(String::from_utf8_lossy(&r2.body).contains("photo (3).jpg"));

    assert_eq!(std::fs::read(inbox.path().join("photo.jpg")).unwrap(), b"existing", "never overwrite");
    assert_eq!(std::fs::read(inbox.path().join("photo (2).jpg")).unwrap(), tricky);
    assert_eq!(std::fs::read(inbox.path().join("photo (3).jpg")).unwrap(), b"third");
    assert_eq!(std::fs::read(inbox.path().join("_CON.txt")).unwrap(), b"con");
    assert_eq!(std::fs::read(inbox.path().join("a_b_.txt")).unwrap(), b"ab");

    // Oversize: rejected, nothing (not even a .part) left behind.
    let before: Vec<_> = std::fs::read_dir(inbox.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    let big = vec![7u8; 300_000];
    let r = multipart(port, &up, &[("big.bin", &big)], &[]);
    assert_eq!(r.status, 413);
    // Announced size (as the page sends it) is refused before reading the body.
    let r = multipart(port, &up, &[("big2.bin", &big)], &[("X-File-Size", "300000")]);
    assert_eq!(r.status, 413);
    let after: Vec<_> = std::fs::read_dir(inbox.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(before.len(), after.len(), "{after:?}");
    assert!(!inbox.path().join("big.bin").exists());
    assert!(!inbox.path().join("big.bin.part").exists());

    // Not multipart.
    let r = raw_request(
        port,
        format!("POST {up} HTTP/1.1\r\nHost: x\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi").as_bytes(),
    );
    assert_eq!(r.status, 415);

    let ev = events(&server);
    let from = IpAddr::V4(Ipv4Addr::LOCALHOST);
    assert!(ev.contains(&ShareEvent::Receiving { name: "_CON.txt".into(), from }));
    assert!(ev.contains(&ShareEvent::Received { path: inbox.path().join("photo (2).jpg"), from }));
    assert!(ev.iter().any(|e| matches!(e, ShareEvent::Failed { message } if message.contains("big.bin"))));
}

#[test]
fn stop_frees_port_and_reports_stopped() {
    let _serial = serial();
    let fx = fixture();
    let mut server = start_local(ShareOptions { files: vec![fx.notes.clone()], ..Default::default() });
    let port = server.port();
    assert!(server.is_running());
    assert_eq!(get(port, &format!("/s/{}/", token_of(&server)), &[]).status, 200);
    server.stop();
    assert!(!server.is_running());
    let rebound = TcpListener::bind(("127.0.0.1", port));
    assert!(rebound.is_ok(), "port {port} still busy after stop()");
    drop(rebound);
    let ev: Vec<_> = server.events().try_iter().collect();
    assert_eq!(ev.iter().filter(|e| **e == ShareEvent::Stopped).count(), 1);
    server.stop(); // idempotent
    drop(server);
}

#[test]
fn drop_stops_and_idle_timeout() {
    let _serial = serial();
    let fx = fixture();
    let server = start_local(ShareOptions { files: vec![fx.notes.clone()], ..Default::default() });
    let port = server.port();
    drop(server);
    assert!(TcpListener::bind(("127.0.0.1", port)).is_ok());

    let server = start_local(ShareOptions {
        files: vec![fx.notes.clone()],
        idle_timeout: Some(Duration::from_millis(300)),
        ..Default::default()
    });
    let ev = server.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(ev, ShareEvent::Stopped);
    assert!(!server.is_running());
}

#[test]
fn qr_and_addresses() {
    let _serial = serial();
    let fx = fixture();
    let mut server = start_local(ShareOptions { files: vec![fx.notes.clone()], ..Default::default() });
    let (w, modules) = server.qr();
    assert!(w >= 21);
    assert_eq!(modules.len(), w * w);
    assert!(modules.iter().any(|d| *d) && modules.iter().any(|d| !*d));
    // Finder pattern: top-left 7x7 has a dark border.
    assert!(modules[0] && modules[6] && modules[6 * w] && !modules[w + 1]);

    server.set_address("192.168.1.50".parse().unwrap());
    assert!(server.url().starts_with(&format!("http://192.168.1.50:{}/s/", server.port())));
}

#[test]
fn nothing_to_share_is_an_error() {
    let r = ShareServer::start_on(
        ShareOptions { files: vec![PathBuf::from("Z:\\definitely\\missing")], ..Default::default() },
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    );
    assert!(r.is_err());
}

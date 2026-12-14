//! Share files with phones over the local network (QR code + browser).
//!
//! An AirDrop alternative for Windows: [`ShareServer::start`] runs a small HTTP server
//! on a background thread, [`ShareServer::url`] / [`ShareServer::qr`] give the address
//! to show as a QR code, and any phone, tablet or computer on the same network opens a
//! self-contained web page to download the shared files and (optionally) upload files
//! to the PC. Nothing needs to be installed on the phone.
//!
//! Every URL lives under a random 128-bit token (`/s/<token>/...`); anything else gets
//! an empty 404. The session ends on [`ShareServer::stop`], on drop, or after the
//! optional idle timeout.

mod http;
mod names;
mod net;
mod page;
mod upload;
mod zipstream;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use http::Request;
use names::{content_disposition, http_date, human_size, mime_for, pct_encode};

pub use names::sanitize_upload_name;

/// Default per-file upload cap: 4 GiB.
pub const DEFAULT_MAX_UPLOAD: u64 = 4 << 30;

/// Ports tried first (in order) before falling back to any free port.
pub const PREFERRED_PORTS: std::ops::RangeInclusive<u16> = 53317..=53327;

const MAX_CONNECTIONS: usize = 64;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(120);
const ACCEPT_POLL: Duration = Duration::from_millis(25);

/// What to share and how.
#[derive(Debug, Clone)]
pub struct ShareOptions {
    /// Files and/or folders offered for download (folders are offered as ZIPs).
    pub files: Vec<PathBuf>,
    /// Where uploads from the phone are saved. `None` disables receiving.
    pub receive_dir: Option<PathBuf>,
    /// Stop automatically after this long without any request or transfer progress.
    pub idle_timeout: Option<Duration>,
    /// Per-file upload cap in bytes. `0` means [`DEFAULT_MAX_UPLOAD`].
    pub max_upload: u64,
    /// Shown as the page title on the phone (see [`default_device_name`]).
    pub device_name: String,
}

impl Default for ShareOptions {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            receive_dir: None,
            idle_timeout: None,
            max_upload: DEFAULT_MAX_UPLOAD,
            device_name: default_device_name(),
        }
    }
}

/// Things that happen during a session, delivered via [`ShareServer::events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareEvent {
    /// The share page was opened.
    Visited { from: IpAddr },
    /// A file, folder ZIP or "Download all" ZIP was sent completely.
    Downloaded { name: String, from: IpAddr },
    /// An upload started (sanitized file name).
    Receiving { name: String, from: IpAddr },
    /// An upload finished and was saved at `path`.
    Received { path: PathBuf, from: IpAddr },
    /// Something went wrong (upload too large, disk full, I/O error, ...).
    Failed { message: String },
    /// The server stopped (via `stop()`, drop, or idle timeout). Sent once.
    Stopped,
}

/// The computer's name (DNS host name, e.g. `Ioseb-PC`).
pub fn default_device_name() -> String {
    net::device_name()
}

#[derive(Debug)]
struct Item {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

struct Shared {
    token: String,
    items: Vec<Item>,
    receive_dir: Option<PathBuf>,
    max_upload: u64,
    device_name: String,
    events: Sender<ShareEvent>,
    stop: AtomicBool,
    started: Instant,
    /// Milliseconds since `started` of the last request / transfer progress.
    last_activity: AtomicU64,
    connections: Mutex<HashMap<u64, TcpStream>>,
    next_conn: AtomicU64,
    open_conns: AtomicUsize,
    /// (item index, peer) pairs already reported as downloaded via range requests.
    range_reported: Mutex<HashSet<(usize, IpAddr)>>,
}

impl Shared {
    fn touch(&self) {
        let ms = self.started.elapsed().as_millis() as u64;
        self.last_activity.store(ms, Ordering::Relaxed);
    }

    fn idle_for(&self) -> Duration {
        let now = self.started.elapsed().as_millis() as u64;
        Duration::from_millis(now.saturating_sub(self.last_activity.load(Ordering::Relaxed)))
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn emit(&self, e: ShareEvent) {
        let _ = self.events.send(e);
    }

    fn check(&self) -> io::Result<()> {
        if self.stopped() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "share stopped"))
        } else {
            self.touch();
            Ok(())
        }
    }
}

/// A running share session. Stops on [`ShareServer::stop`] or drop.
pub struct ShareServer {
    shared: Arc<Shared>,
    port: u16,
    ip: IpAddr,
    addresses: Vec<IpAddr>,
    events: Receiver<ShareEvent>,
    thread: Option<JoinHandle<()>>,
}

impl ShareServer {
    /// Starts serving on `0.0.0.0` (all interfaces). Tries ports 53317–53327, then any
    /// free port. Missing paths in `opts.files` are skipped (with a `Failed` event).
    pub fn start(opts: ShareOptions) -> io::Result<Self> {
        Self::start_on(opts, IpAddr::V4(Ipv4Addr::UNSPECIFIED))
    }

    fn start_on(opts: ShareOptions, bind: IpAddr) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();

        let mut items = Vec::new();
        for path in &opts.files {
            match std::fs::metadata(path) {
                Ok(meta) => items.push(Item {
                    path: path.clone(),
                    name: display_name(path),
                    is_dir: meta.is_dir(),
                }),
                Err(e) => {
                    let _ = tx.send(ShareEvent::Failed { message: format!("{}: {e}", path.display()) });
                }
            }
        }
        if let Some(dir) = &opts.receive_dir {
            if !dir.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("receive folder does not exist: {}", dir.display()),
                ));
            }
        }
        if items.is_empty() && opts.receive_dir.is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "nothing to share"));
        }

        let listener = bind_listener(bind)?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        let addresses = if bind.is_loopback() { vec![bind] } else { net::lan_addresses() };
        let ip = addresses.first().copied().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

        let device_name = if opts.device_name.trim().is_empty() {
            default_device_name()
        } else {
            opts.device_name.trim().to_string()
        };
        let shared = Arc::new(Shared {
            token: new_token()?,
            items,
            receive_dir: opts.receive_dir,
            max_upload: if opts.max_upload == 0 { DEFAULT_MAX_UPLOAD } else { opts.max_upload },
            device_name,
            events: tx,
            stop: AtomicBool::new(false),
            started: Instant::now(),
            last_activity: AtomicU64::new(0),
            connections: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(0),
            open_conns: AtomicUsize::new(0),
            range_reported: Mutex::new(HashSet::new()),
        });

        let sh = shared.clone();
        let idle = opts.idle_timeout;
        let thread = thread::Builder::new()
            .name("eio-share-accept".into())
            .spawn(move || accept_loop(listener, sh, idle))?;

        Ok(Self { shared, port, ip, addresses, events: rx, thread: Some(thread) })
    }

    /// `http://<ip>:<port>/s/<token>/`
    pub fn url(&self) -> String {
        let host = match self.ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        };
        format!("http://{host}:{}/s/{}/", self.port, self.shared.token)
    }

    /// Candidate LAN addresses, best first. Empty when no usable network was found
    /// (then `url()` falls back to 127.0.0.1).
    pub fn addresses(&self) -> Vec<IpAddr> {
        self.addresses.clone()
    }

    /// Chooses the address used in `url()` / `qr()`.
    pub fn set_address(&mut self, ip: IpAddr) {
        self.ip = ip;
    }

    /// QR code for `url()`: (width, row-major modules, `true` = dark). No quiet zone
    /// is included; draw at least 4 light modules around it.
    pub fn qr(&self) -> (usize, Vec<bool>) {
        match qrcode::QrCode::with_error_correction_level(self.url(), qrcode::EcLevel::M) {
            Ok(code) => {
                let w = code.width();
                let dark = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
                (w, dark)
            }
            Err(_) => (0, Vec::new()),
        }
    }

    pub fn events(&self) -> &Receiver<ShareEvent> {
        &self.events
    }

    /// The TCP port being served.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// False once stopped (explicitly or by the idle timeout).
    pub fn is_running(&self) -> bool {
        !self.shared.stopped() && self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Stops the server: closes the listening port (synchronously) and aborts running
    /// transfers. Idempotent; also called on drop.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ShareServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn display_name(path: &Path) -> String {
    if let Some(n) = path.file_name() {
        return n.to_string_lossy().into_owned();
    }
    // A drive root like `D:\`.
    let s = path.to_string_lossy();
    let s = s.trim_end_matches(['\\', '/']).replace(':', "");
    if s.is_empty() { "files".into() } else { names::sanitize_upload_name(&s) }
}

fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn bind_listener(ip: IpAddr) -> io::Result<TcpListener> {
    for port in PREFERRED_PORTS {
        if let Ok(l) = TcpListener::bind(SocketAddr::new(ip, port)) {
            return Ok(l);
        }
    }
    TcpListener::bind(SocketAddr::new(ip, 0))
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>, idle: Option<Duration>) {
    shared.touch();
    loop {
        if shared.stopped() {
            break;
        }
        if let Some(limit) = idle {
            if shared.idle_for() >= limit {
                shared.stop.store(true, Ordering::SeqCst);
                break;
            }
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                let _ = stream.set_nonblocking(false);
                if shared.open_conns.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    let mut s = stream;
                    let _ = http::respond(&mut s, false, 503, None, &[], b"", false);
                    continue;
                }
                let id = shared.next_conn.fetch_add(1, Ordering::Relaxed);
                if let Ok(clone) = stream.try_clone() {
                    shared.connections.lock().unwrap().insert(id, clone);
                }
                shared.open_conns.fetch_add(1, Ordering::SeqCst);
                let sh = shared.clone();
                let spawned = thread::Builder::new().name("eio-share-conn".into()).spawn(move || {
                    serve_connection(stream, peer.ip(), &sh);
                    sh.connections.lock().unwrap().remove(&id);
                    sh.open_conns.fetch_sub(1, Ordering::SeqCst);
                });
                if spawned.is_err() {
                    shared.connections.lock().unwrap().remove(&id);
                    shared.open_conns.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(_) => thread::sleep(ACCEPT_POLL),
        }
    }
    // Free the port first, then abort live connections so transfers end promptly.
    drop(listener);
    for (_, s) in shared.connections.lock().unwrap().drain() {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    shared.emit(ShareEvent::Stopped);
}

fn serve_connection(stream: TcpStream, peer: IpAddr, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_nodelay(true);
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::with_capacity(64 * 1024, read_half);
    let mut writer = stream;
    loop {
        if shared.stopped() {
            break;
        }
        let req = match http::read_request(&mut reader) {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(e) => {
                if e.kind() == io::ErrorKind::InvalidData {
                    let _ = http::respond(&mut writer, false, 400, None, &[], b"", false);
                }
                break;
            }
        };
        shared.touch();
        match handle(&req, &mut reader, &mut writer, peer, shared) {
            Ok(true) if req.wants_keep_alive() => continue,
            _ => break,
        }
    }
    let _ = writer.flush();
    // Lingering close: stop sending, then briefly swallow whatever the client is still
    // uploading (e.g. after a 413) so the OS does not reset the connection before the
    // client has read our response.
    let _ = writer.shutdown(std::net::Shutdown::Write);
    if !shared.stopped() {
        let deadline = Instant::now() + Duration::from_secs(2);
        let _ = reader.get_ref().set_read_timeout(Some(Duration::from_millis(250)));
        let mut drained = 0usize;
        let mut buf = [0u8; 16 * 1024];
        while Instant::now() < deadline && drained < 32 * 1024 * 1024 && !shared.stopped() {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => drained += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {}
                Err(_) => break,
            }
        }
    }
    let _ = writer.shutdown(std::net::Shutdown::Both);
}

/// Handles one request. `Ok(true)` = the connection can be reused.
fn handle(
    req: &Request,
    reader: &mut BufReader<TcpStream>,
    w: &mut TcpStream,
    peer: IpAddr,
    shared: &Shared,
) -> io::Result<bool> {
    let head = req.is_head();
    let keep = req.wants_keep_alive() && !req.has_body();

    // Route: /s/<token>[/rest]
    let rest = req
        .path
        .strip_prefix("/s/")
        .and_then(|r| {
            let (tok, rest) = match r.find('/') {
                Some(i) => (&r[..i], &r[i..]),
                None => (r, ""),
            };
            token_eq(tok, &shared.token).then_some(rest)
        });
    let Some(rest) = rest else {
        return not_found(w, head);
    };

    let is_get = req.method == "GET" || head;
    match rest {
        "" if is_get => {
            let loc = format!("/s/{}/", shared.token);
            http::respond(w, head, 301, None, &[("Location", loc)], b"", keep)?;
            Ok(keep)
        }
        "/" | "/index.html" if is_get => {
            let body = render_page(shared);
            http::respond(
                w,
                head,
                200,
                Some("text/html; charset=utf-8"),
                &[("Content-Security-Policy", page::CSP.to_string())],
                body.as_bytes(),
                keep,
            )?;
            if !head {
                shared.emit(ShareEvent::Visited { from: peer });
            }
            Ok(keep)
        }
        "/all.zip" if is_get && !shared.items.is_empty() => {
            let roots = shared
                .items
                .iter()
                .map(|it| zipstream::Root { path: it.path.clone(), name: it.name.clone(), is_dir: it.is_dir })
                .collect();
            let name = all_zip_name(&shared.device_name);
            send_zip(req, w, zipstream::unique_roots(roots), &name, peer, shared)
        }
        "/upload" if req.method == "POST" => receive_upload(req, reader, w, peer, shared),
        _ if is_get && rest.starts_with("/f/") => {
            let mut seg = rest[3..].splitn(2, '/');
            let idx: Option<usize> = seg.next().and_then(|s| s.parse().ok());
            let Some(item) = idx.and_then(|i| shared.items.get(i).map(|it| (i, it))) else {
                return not_found(w, head);
            };
            let (i, item) = item;
            if item.is_dir {
                let roots = vec![zipstream::Root { path: item.path.clone(), name: item.name.clone(), is_dir: true }];
                send_zip(req, w, roots, &format!("{}.zip", item.name), peer, shared)
            } else {
                send_file(req, w, i, item, peer, shared)
            }
        }
        _ => not_found(w, head),
    }
}

fn not_found(w: &mut TcpStream, head: bool) -> io::Result<bool> {
    http::respond(w, head, 404, None, &[], b"", false)?;
    Ok(false)
}

/// Constant-time token comparison.
fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn all_zip_name(device: &str) -> String {
    let base = names::sanitize_upload_name(device);
    format!("{base} files.zip")
}

fn render_page(shared: &Shared) -> String {
    let items: Vec<page::PageItem> = shared
        .items
        .iter()
        .enumerate()
        .map(|(i, it)| {
            if it.is_dir {
                let (files, bytes, truncated) = zipstream::dir_stats(&it.path, 20_000);
                let plus = if truncated { "+" } else { "" };
                page::PageItem {
                    name: it.name.clone(),
                    href: format!("f/{i}/{}", pct_encode(&format!("{}.zip", it.name))),
                    detail: format!(
                        "Folder \u{b7} {files}{plus} {} \u{b7} {}{plus} \u{b7} ZIP",
                        if files == 1 { "file" } else { "files" },
                        human_size(bytes)
                    ),
                    is_dir: true,
                }
            } else {
                let size = std::fs::metadata(&it.path).map(|m| m.len()).unwrap_or(0);
                page::PageItem {
                    name: it.name.clone(),
                    href: format!("f/{i}/{}", pct_encode(&it.name)),
                    detail: human_size(size),
                    is_dir: false,
                }
            }
        })
        .collect();
    let all_href = (shared.items.len() > 1).then(|| "all.zip".to_string());
    page::render(&page::Page {
        device: &shared.device_name,
        items: &items,
        all_href,
        receiving: shared.receive_dir.is_some(),
        max_upload: shared.max_upload,
    })
}

fn send_file(
    req: &Request,
    w: &mut TcpStream,
    idx: usize,
    item: &Item,
    peer: IpAddr,
    shared: &Shared,
) -> io::Result<bool> {
    let head = req.is_head();
    let keep = req.wants_keep_alive() && !req.has_body();
    let mut file = match File::open(&item.path) {
        Ok(f) => f,
        Err(e) => {
            shared.emit(ShareEvent::Failed { message: format!("{}: {e}", item.name) });
            return not_found(w, head);
        }
    };
    let meta = file.metadata()?;
    let size = meta.len();
    let mtime = meta.modified().ok();
    let etag = format!(
        "\"{:x}-{:x}\"",
        size,
        mtime.map(names::unix_secs).unwrap_or(0)
    );
    let last_modified = mtime.map(http_date);

    // If-Range: only honour Range when the validator still matches.
    let range_ok = match req.header("if-range") {
        None => true,
        Some(v) => v == etag || last_modified.as_deref() == Some(v),
    };
    let range = if range_ok { req.header("range").and_then(|r| http::parse_range(r, size)) } else { None };

    let mut headers: Vec<(&str, String)> = vec![
        ("Content-Type", mime_for(&item.name).to_string()),
        ("Content-Disposition", content_disposition(&item.name)),
        ("Accept-Ranges", "bytes".to_string()),
        ("ETag", etag),
    ];
    if let Some(lm) = last_modified {
        headers.push(("Last-Modified", lm));
    }

    let (status, start, len) = match range {
        Some(Err(())) => {
            headers.push(("Content-Range", format!("bytes */{size}")));
            http::respond(w, head, 416, None, &headers[2..], b"", keep)?;
            return Ok(keep);
        }
        Some(Ok((s, e))) => {
            headers.push(("Content-Range", format!("bytes {s}-{e}/{size}")));
            (206, s, e - s + 1)
        }
        None => (200, 0, size),
    };
    headers.push(("Content-Length", len.to_string()));
    http::write_head(w, status, &headers, keep)?;
    if head {
        w.flush()?;
        return Ok(keep);
    }

    file.seek(SeekFrom::Start(start))?;
    let mut remaining = len;
    let mut buf = vec![0u8; 256 * 1024];
    while remaining > 0 {
        shared.check()?;
        let want = buf.len().min(remaining.min(usize::MAX as u64) as usize);
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            // File shrank underneath us: the response cannot be completed.
            return Ok(false);
        }
        w.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    w.flush()?;

    let complete = status == 200 || start + len == size;
    let report = if status == 200 {
        true
    } else {
        complete && shared.range_reported.lock().unwrap().insert((idx, peer))
    };
    if report {
        shared.emit(ShareEvent::Downloaded { name: item.name.clone(), from: peer });
    }
    Ok(keep)
}

fn send_zip(
    req: &Request,
    w: &mut TcpStream,
    roots: Vec<zipstream::Root>,
    zip_name: &str,
    peer: IpAddr,
    shared: &Shared,
) -> io::Result<bool> {
    let head = req.is_head();
    let chunked = req.http11;
    let keep = chunked && req.wants_keep_alive() && !req.has_body();
    let mut headers: Vec<(&str, String)> = vec![
        ("Content-Type", "application/zip".to_string()),
        ("Content-Disposition", content_disposition(zip_name)),
    ];
    if chunked {
        headers.push(("Transfer-Encoding", "chunked".to_string()));
    }
    http::write_head(w, 200, &headers, keep)?;
    if head {
        w.flush()?;
        return Ok(keep);
    }
    let out = io::BufWriter::with_capacity(256 * 1024, http::ChunkedWriter::new(&mut *w, chunked));
    let check = || shared.check();
    let out = zipstream::write_zip(out, &roots, &check)?;
    let cw = out.into_inner().map_err(|e| e.into_error())?;
    cw.finish()?;
    shared.emit(ShareEvent::Downloaded { name: zip_name.to_string(), from: peer });
    Ok(keep)
}

struct UploadHooks<'a> {
    shared: &'a Shared,
    peer: IpAddr,
}

impl upload::Hooks for UploadHooks<'_> {
    fn receiving(&self, name: &str) {
        self.shared.emit(ShareEvent::Receiving { name: name.to_string(), from: self.peer });
    }
    fn received(&self, path: &Path) {
        self.shared.emit(ShareEvent::Received { path: path.to_path_buf(), from: self.peer });
    }
    fn progress(&self) {
        self.shared.touch();
    }
    fn stopped(&self) -> bool {
        self.shared.stopped()
    }
}

fn receive_upload(
    req: &Request,
    reader: &mut BufReader<TcpStream>,
    w: &mut TcpStream,
    peer: IpAddr,
    shared: &Shared,
) -> io::Result<bool> {
    let Some(dir) = shared.receive_dir.as_deref() else {
        return not_found(w, false);
    };
    let fail = |w: &mut TcpStream, status: u16, msg: &str| -> io::Result<bool> {
        let body = format!("{{\"ok\":false,\"error\":\"{msg}\"}}");
        http::respond(w, false, status, Some("application/json"), &[], body.as_bytes(), false)?;
        Ok(false)
    };

    let Some(boundary) = req.header("content-type").and_then(upload::boundary_of) else {
        return fail(w, 415, "expected multipart/form-data");
    };
    if req.has_chunked_body() {
        return fail(w, 411, "content-length required");
    }
    let Some(len) = req.content_length() else {
        return fail(w, 411, "content-length required");
    };
    // The page announces the file size so oversized files are refused before any upload.
    if let Some(sz) = req.header("x-file-size").and_then(|v| v.trim().parse::<u64>().ok()) {
        if sz > shared.max_upload {
            shared.emit(ShareEvent::Failed {
                message: format!("Upload from {peer} refused: larger than {}", human_size(shared.max_upload)),
            });
            return fail(w, 413, "file too large");
        }
    }
    if let Some(free) = net::free_space(dir) {
        if len > free {
            shared.emit(ShareEvent::Failed {
                message: format!("Upload from {peer} refused: not enough free space in {}", dir.display()),
            });
            return fail(w, 507, "not enough disk space");
        }
    }
    if req.header("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        w.flush()?;
    }

    let mut body = http::BodyReader::new(reader, len);
    let hooks = UploadHooks { shared, peer };
    let result = upload::receive(&mut body, &boundary, dir, shared.max_upload, &hooks);
    match result {
        Ok(paths) => {
            // Drain a small epilogue so the connection can be reused.
            let mut rest = body.take(64 * 1024);
            let drained = io::copy(&mut rest, &mut io::sink()).is_ok();
            let keep = drained && req.wants_keep_alive() && rest.into_inner().remaining() == 0;
            let names: Vec<String> = paths
                .iter()
                .filter_map(|p| p.file_name())
                .map(|n| json_str(&n.to_string_lossy()))
                .collect();
            let body = format!("{{\"ok\":true,\"files\":[{}]}}", names.join(","));
            http::respond(w, false, 200, Some("application/json"), &[], body.as_bytes(), keep)?;
            Ok(keep)
        }
        Err(upload::UploadError::TooLarge(name)) => {
            shared.emit(ShareEvent::Failed {
                message: format!("\"{name}\" from {peer} is larger than {}", human_size(shared.max_upload)),
            });
            fail(w, 413, "file too large")
        }
        Err(upload::UploadError::Malformed(m)) => {
            shared.emit(ShareEvent::Failed { message: format!("Upload from {peer} failed: {m}") });
            fail(w, 400, "malformed upload")
        }
        Err(upload::UploadError::Stopped) => Ok(false),
        Err(upload::UploadError::Io(e)) => {
            shared.emit(ShareEvent::Failed { message: format!("Upload from {peer} failed: {e}") });
            // The client may be gone already; try to answer anyway.
            let _ = fail(w, 500, "upload failed");
            Ok(false)
        }
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests;

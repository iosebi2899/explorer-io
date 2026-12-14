//! A deliberately small HTTP/1.1 server core on `std::net`.
//!
//! Why not `tiny_http`: it drains unread request bodies into a buffer the size of the
//! remaining body (a rejected 10 GB upload would try to allocate 10 GB), and its shutdown
//! wakes the accept thread by connecting to the bound address, which fails for `0.0.0.0`
//! on Windows and keeps the port open. Owning the loop lets us close a connection after
//! rejecting an upload, abort transfers on `stop()`, and release the port deterministically.

use std::io::{self, BufRead, Read, Write};

/// Limits for the request head.
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 100;

/// A parsed request head. Header names are lower-cased.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub http11: bool,
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn content_length(&self) -> Option<u64> {
        self.header("content-length").and_then(|v| v.trim().parse().ok())
    }

    /// True when the request carries a body of unknown length (chunked upload).
    pub fn has_chunked_body(&self) -> bool {
        self.header("transfer-encoding")
            .map(|v| !v.trim().eq_ignore_ascii_case("identity"))
            .unwrap_or(false)
    }

    /// True when the request body is non-empty (so we must read or close).
    pub fn has_body(&self) -> bool {
        self.has_chunked_body() || self.content_length().unwrap_or(0) > 0
    }

    pub fn wants_keep_alive(&self) -> bool {
        let conn = self.header("connection").map(|v| v.to_ascii_lowercase());
        match conn {
            Some(c) if c.contains("close") => false,
            Some(c) if c.contains("keep-alive") => true,
            _ => self.http11,
        }
    }

    pub fn is_head(&self) -> bool {
        self.method == "HEAD"
    }
}

/// Reads one request head. `Ok(None)` means the peer closed the connection cleanly
/// before sending anything (normal end of a keep-alive connection).
pub fn read_request<R: BufRead>(r: &mut R) -> io::Result<Option<Request>> {
    let mut total = 0usize;
    let mut line = Vec::new();

    // Request line (skip stray empty lines some clients send between requests).
    let request_line = loop {
        line.clear();
        let n = read_line(r, &mut line, MAX_HEAD_BYTES - total)?;
        if n == 0 {
            return Ok(None);
        }
        total += n;
        let text = trim_crlf(&line);
        if !text.is_empty() {
            break String::from_utf8_lossy(text).into_owned();
        }
        if total >= MAX_HEAD_BYTES {
            return Err(bad("request head too large"));
        }
    };

    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().ok_or_else(|| bad("empty request line"))?.to_string();
    let target = parts.next().ok_or_else(|| bad("missing request target"))?;
    let version = parts.next().unwrap_or("HTTP/1.0");
    if !version.starts_with("HTTP/1.") {
        return Err(bad("unsupported HTTP version"));
    }
    let http11 = version != "HTTP/1.0";
    // Strip query string and fragment; accept absolute-form targets.
    let mut path = target.split(['?', '#']).next().unwrap_or("").to_string();
    if let Some(rest) = path.strip_prefix("http://") {
        path = rest.find('/').map(|i| rest[i..].to_string()).unwrap_or_else(|| "/".into());
    }

    let mut headers = Vec::new();
    loop {
        line.clear();
        let n = read_line(r, &mut line, MAX_HEAD_BYTES.saturating_sub(total))?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated request head"));
        }
        total += n;
        let text = trim_crlf(&line);
        if text.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(bad("too many headers"));
        }
        let text = String::from_utf8_lossy(text);
        if let Some((k, v)) = text.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }

    Ok(Some(Request { method, path, http11, headers }))
}

/// Reads up to and including `\n`, refusing to go past `limit` bytes.
fn read_line<R: BufRead>(r: &mut R, out: &mut Vec<u8>, limit: usize) -> io::Result<usize> {
    let mut n = 0;
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return Ok(n);
        }
        let (take, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        if n + take > limit {
            return Err(bad("request head too large"));
        }
        out.extend_from_slice(&buf[..take]);
        r.consume(take);
        n += take;
        if done {
            return Ok(n);
        }
    }
}

fn trim_crlf(b: &[u8]) -> &[u8] {
    let mut b = b;
    while let [rest @ .., b'\r' | b'\n'] = b {
        b = rest;
    }
    b
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

pub fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        206 => "Partial Content",
        301 => "Moved Permanently",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        507 => "Insufficient Storage",
        _ => "Unknown",
    }
}

/// Writes a status line plus headers. Common hardening headers are always added.
pub fn write_head<W: Write>(
    w: &mut W,
    status: u16,
    headers: &[(&str, String)],
    keep_alive: bool,
) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", status, reason(status));
    for (k, v) in headers {
        head.push_str(k);
        head.push_str(": ");
        // Header values never contain CR/LF (we build them ourselves), but be safe.
        head.extend(v.chars().filter(|c| *c != '\r' && *c != '\n'));
        head.push_str("\r\n");
    }
    head.push_str("Cache-Control: no-store\r\n");
    head.push_str("X-Content-Type-Options: nosniff\r\n");
    head.push_str("Referrer-Policy: no-referrer\r\n");
    head.push_str(if keep_alive { "Connection: keep-alive\r\n" } else { "Connection: close\r\n" });
    head.push_str("\r\n");
    w.write_all(head.as_bytes())
}

/// Writes a complete response with a small in-memory body.
pub fn respond<W: Write>(
    w: &mut W,
    req_is_head: bool,
    status: u16,
    content_type: Option<&str>,
    extra: &[(&str, String)],
    body: &[u8],
    keep_alive: bool,
) -> io::Result<()> {
    let mut headers: Vec<(&str, String)> = Vec::with_capacity(extra.len() + 2);
    if let Some(ct) = content_type {
        headers.push(("Content-Type", ct.to_string()));
    }
    headers.push(("Content-Length", body.len().to_string()));
    headers.extend(extra.iter().cloned());
    write_head(w, status, &headers, keep_alive)?;
    if !req_is_head {
        w.write_all(body)?;
    }
    w.flush()
}

/// Reader limited to the declared Content-Length of a request body.
pub struct BodyReader<'a, R: Read> {
    inner: &'a mut R,
    remaining: u64,
}

impl<'a, R: Read> BodyReader<'a, R> {
    pub fn new(inner: &'a mut R, len: u64) -> Self {
        Self { inner, remaining: len }
    }

    pub fn remaining(&self) -> u64 {
        self.remaining
    }
}

impl<R: Read> Read for BodyReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let max = buf.len().min(self.remaining.min(usize::MAX as u64) as usize);
        let n = self.inner.read(&mut buf[..max])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "request body truncated"));
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// `Transfer-Encoding: chunked` writer (or a plain pass-through for HTTP/1.0 clients,
/// where the body is delimited by closing the connection).
pub struct ChunkedWriter<W: Write> {
    inner: W,
    chunked: bool,
}

impl<W: Write> ChunkedWriter<W> {
    pub fn new(inner: W, chunked: bool) -> Self {
        Self { inner, chunked }
    }

    /// Writes the terminating chunk and flushes.
    pub fn finish(mut self) -> io::Result<W> {
        if self.chunked {
            self.inner.write_all(b"0\r\n\r\n")?;
        }
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for ChunkedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.chunked {
            self.inner.write_all(format!("{:x}\r\n", buf.len()).as_bytes())?;
            self.inner.write_all(buf)?;
            self.inner.write_all(b"\r\n")?;
        } else {
            self.inner.write_all(buf)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Parses a single `Range: bytes=...` value against a resource of `size` bytes.
///
/// * `None` – no usable range (multi-range or unknown unit): serve the whole file.
/// * `Some(Err(()))` – unsatisfiable: answer 416.
/// * `Some(Ok((start, end)))` – inclusive byte range.
pub fn parse_range(value: &str, size: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = value.trim().strip_prefix("bytes=")?.trim();
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // Suffix range: last N bytes.
        let n: u64 = b.parse().ok()?;
        if n == 0 || size == 0 {
            return Some(Err(()));
        }
        let n = n.min(size);
        return Some(Ok((size - n, size - 1)));
    }
    let start: u64 = a.parse().ok()?;
    if start >= size {
        return Some(Err(()));
    }
    let end = if b.is_empty() {
        size - 1
    } else {
        let e: u64 = b.parse().ok()?;
        if e < start {
            return None;
        }
        e.min(size - 1)
    };
    Some(Ok((start, end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-9", 100), Some(Ok((0, 9))));
        assert_eq!(parse_range("bytes=90-", 100), Some(Ok((90, 99))));
        assert_eq!(parse_range("bytes=-10", 100), Some(Ok((90, 99))));
        assert_eq!(parse_range("bytes=-1000", 100), Some(Ok((0, 99))));
        assert_eq!(parse_range("bytes=50-1000", 100), Some(Ok((50, 99))));
        assert_eq!(parse_range("bytes=100-", 100), Some(Err(())));
        assert_eq!(parse_range("bytes=0-1,5-6", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
    }

    #[test]
    fn head_parsing() {
        let raw = b"GET /s/abc/f/0/x?y=1 HTTP/1.1\r\nHost: a\r\nRange: bytes=0-1\r\n\r\nrest";
        let mut r = io::BufReader::new(&raw[..]);
        let req = read_request(&mut r).unwrap().unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/s/abc/f/0/x");
        assert!(req.http11);
        assert_eq!(req.header("range"), Some("bytes=0-1"));
        let mut rest = String::new();
        r.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "rest");
    }
}

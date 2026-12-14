//! Streaming `multipart/form-data` receiver.
//!
//! The body is scanned in 64 KiB chunks for the `\r\n--<boundary>` delimiter; everything
//! before it is written straight to `<name>.part` in the receive folder, so memory use is
//! constant regardless of file size. Finished parts are renamed to a unique final name
//! (never overwriting: hard-link-then-delete where supported, otherwise check-then-rename).

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::names::{numbered, pct_decode, sanitize_upload_name};

const CHUNK: usize = 64 * 1024;
const MAX_PART_HEADERS: usize = 16 * 1024;

/// Why an upload stopped.
#[derive(Debug)]
pub enum UploadError {
    /// A file exceeded the per-file cap (name of the offending file).
    TooLarge(String),
    /// Malformed multipart body.
    Malformed(&'static str),
    /// The server is stopping.
    Stopped,
    Io(io::Error),
}

impl From<io::Error> for UploadError {
    fn from(e: io::Error) -> Self {
        UploadError::Io(e)
    }
}

/// Callbacks into the server (events, activity, stop flag).
pub trait Hooks {
    fn receiving(&self, name: &str);
    fn received(&self, path: &Path);
    fn progress(&self);
    fn stopped(&self) -> bool;
}

/// Extracts the boundary from a `multipart/form-data; boundary=...` content type.
pub fn boundary_of(content_type: &str) -> Option<String> {
    let mut parts = content_type.split(';');
    let mime = parts.next()?.trim();
    if !mime.eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    for p in parts {
        let (k, v) = match p.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        if k.trim().eq_ignore_ascii_case("boundary") {
            let v = v.trim().trim_matches('"');
            if !v.is_empty() && v.len() <= 200 {
                return Some(v.to_string());
            }
        }
    }
    None
}

struct Scanner<R: Read> {
    src: R,
    buf: Vec<u8>,
    tmp: Box<[u8]>,
    delim: Vec<u8>,
}

impl<R: Read> Scanner<R> {
    fn fill(&mut self) -> io::Result<usize> {
        let n = self.src.read(&mut self.tmp)?;
        self.buf.extend_from_slice(&self.tmp[..n]);
        Ok(n)
    }

    /// Ensures at least `n` buffered bytes; false on end of input.
    fn need(&mut self, n: usize) -> io::Result<bool> {
        while self.buf.len() < n {
            if self.fill()? == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Streams bytes up to the next delimiter into `sink`, consuming the delimiter.
    fn copy_to_delim(
        &mut self,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), UploadError>,
    ) -> Result<(), UploadError> {
        let dl = self.delim.len();
        loop {
            if let Some(pos) = find(&self.buf, &self.delim) {
                sink(&self.buf[..pos])?;
                self.buf.drain(..pos + dl);
                return Ok(());
            }
            if self.buf.len() >= dl {
                let keep_from = self.buf.len() - (dl - 1);
                sink(&self.buf[..keep_from])?;
                self.buf.drain(..keep_from);
            }
            if self.fill()? == 0 {
                return Err(UploadError::Malformed("body ended inside a part"));
            }
        }
    }

    /// Reads part headers up to the blank line.
    fn headers(&mut self) -> Result<String, UploadError> {
        loop {
            if let Some(pos) = find(&self.buf, b"\r\n\r\n") {
                let text = String::from_utf8_lossy(&self.buf[..pos]).into_owned();
                self.buf.drain(..pos + 4);
                return Ok(text);
            }
            if self.buf.len() > MAX_PART_HEADERS {
                return Err(UploadError::Malformed("part headers too large"));
            }
            if self.fill()? == 0 {
                return Err(UploadError::Malformed("body ended inside part headers"));
            }
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let last_start = hay.len() - needle.len();
    let mut i = 0;
    while i <= last_start {
        i += hay[i..=last_start].iter().position(|&b| b == first)?;
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Parses `filename` / `filename*` from a part's Content-Disposition header.
fn part_filename(headers: &str) -> Option<String> {
    let cd = headers.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("content-disposition").then(|| v.trim().to_string())
    })?;
    let mut plain = None;
    let mut extended = None;
    for (k, v) in params(&cd) {
        if k.eq_ignore_ascii_case("filename*") {
            // RFC 5987: charset'lang'pct-encoded
            let mut it = v.splitn(3, '\'');
            let (cs, _lang, val) = (it.next(), it.next(), it.next());
            if let (Some(cs), Some(val)) = (cs, val) {
                if cs.eq_ignore_ascii_case("utf-8") {
                    extended = Some(pct_decode(val));
                }
            }
        } else if k.eq_ignore_ascii_case("filename") {
            plain = Some(v);
        }
    }
    extended.or(plain).map(|name| {
        // Chrome/Firefox escape `"`, CR and LF in filename="..." as %22, %0D, %0A.
        if name.contains("%22") || name.contains("%0A") || name.contains("%0D") {
            name.replace("%22", "\"").replace("%0A", "\n").replace("%0D", "\r")
        } else {
            name
        }
    })
}

/// Splits `form-data; name="a"; filename="b;c.txt"` into (key, unquoted value) pairs.
fn params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    // Skip the disposition type.
    while i < chars.len() && chars[i] != ';' {
        i += 1;
    }
    while i < chars.len() {
        i += 1; // past ';'
        let mut key = String::new();
        while i < chars.len() && chars[i] != '=' && chars[i] != ';' {
            key.push(chars[i]);
            i += 1;
        }
        let key = key.trim().to_string();
        let mut val = String::new();
        if i < chars.len() && chars[i] == '=' {
            i += 1;
            while i < chars.len() && chars[i] == ' ' {
                i += 1;
            }
            if i < chars.len() && chars[i] == '"' {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    val.push(chars[i]);
                    i += 1;
                }
                i += 1; // closing quote
                while i < chars.len() && chars[i] != ';' {
                    i += 1;
                }
            } else {
                while i < chars.len() && chars[i] != ';' {
                    val.push(chars[i]);
                    i += 1;
                }
                val = val.trim().to_string();
            }
        }
        if !key.is_empty() {
            out.push((key, val));
        }
    }
    out
}

/// Creates `<dir>/<name>.part` (or a numbered variant) exclusively.
fn create_part(dir: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    let mut n = 1;
    loop {
        let p = dir.join(format!("{}.part", numbered(name, n)));
        match OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(f) => return Ok((p, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 10_000 => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Moves a finished `.part` file to the first free `name`, `name (2)`, ... Never overwrites.
fn finalize(part: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let target = dir.join(numbered(name, n));
        n += 1;
        if target.exists() {
            continue;
        }
        // A hard link fails atomically if the target appeared meanwhile.
        match fs::hard_link(part, &target) {
            Ok(()) => {
                let _ = fs::remove_file(part);
                return Ok(target);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                // FAT/exFAT and network shares may not support hard links.
                if target.exists() {
                    continue;
                }
                fs::rename(part, &target)?;
                return Ok(target);
            }
        }
    }
}

/// Receives every file part of a multipart body into `dir`.
/// Returns the final paths. On error, any partial `.part` file is removed.
pub fn receive<R: Read>(
    body: R,
    boundary: &str,
    dir: &Path,
    max_file: u64,
    hooks: &dyn Hooks,
) -> Result<Vec<PathBuf>, UploadError> {
    let mut delim = b"\r\n--".to_vec();
    delim.extend_from_slice(boundary.as_bytes());
    let mut sc = Scanner {
        src: body,
        // Pretend a CRLF precedes the first boundary so one delimiter pattern fits all.
        buf: b"\r\n".to_vec(),
        tmp: vec![0u8; CHUNK].into_boxed_slice(),
        delim,
    };

    // Preamble (normally empty).
    let mut preamble = 0usize;
    sc.copy_to_delim(&mut |b| {
        preamble += b.len();
        if preamble > CHUNK {
            Err(UploadError::Malformed("no multipart boundary"))
        } else {
            Ok(())
        }
    })?;

    let mut saved = Vec::new();
    loop {
        if !sc.need(2)? {
            return Err(UploadError::Malformed("body ended after boundary"));
        }
        if sc.buf.starts_with(b"--") {
            break; // closing delimiter
        }
        // Optional transport padding, then CRLF.
        while !sc.buf.starts_with(b"\r\n") {
            if sc.buf.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
                sc.buf.remove(0);
                if !sc.need(2)? {
                    return Err(UploadError::Malformed("body ended after boundary"));
                }
            } else {
                return Err(UploadError::Malformed("bad boundary line"));
            }
        }
        sc.buf.drain(..2);

        let headers = sc.headers()?;
        let raw_name = match part_filename(&headers) {
            Some(n) => n,
            None => {
                // A plain form field: skip it (bounded).
                let mut seen = 0usize;
                sc.copy_to_delim(&mut |b| {
                    seen += b.len();
                    if seen > 1024 * 1024 {
                        Err(UploadError::Malformed("form field too large"))
                    } else {
                        Ok(())
                    }
                })?;
                continue;
            }
        };
        if raw_name.is_empty() {
            // `<input type=file>` with nothing selected sends an empty filename.
            sc.copy_to_delim(&mut |_| Ok(()))?;
            continue;
        }

        let name = sanitize_upload_name(&raw_name);
        hooks.receiving(&name);
        let (part_path, file) = create_part(dir, &name)?;
        let mut out = BufWriter::with_capacity(256 * 1024, file);
        let mut written: u64 = 0;
        let result = sc.copy_to_delim(&mut |b| {
            if hooks.stopped() {
                return Err(UploadError::Stopped);
            }
            written += b.len() as u64;
            if written > max_file {
                return Err(UploadError::TooLarge(name.clone()));
            }
            out.write_all(b)?;
            hooks.progress();
            Ok(())
        });
        let result = result.and_then(|()| {
            let f = out.into_inner().map_err(|e| UploadError::Io(e.into_error()))?;
            f.sync_all().ok();
            drop(f);
            Ok(())
        });
        if let Err(e) = result {
            let _ = fs::remove_file(&part_path);
            return Err(e);
        }
        match finalize(&part_path, dir, &name) {
            Ok(path) => {
                hooks.received(&path);
                saved.push(path);
            }
            Err(e) => {
                let _ = fs::remove_file(&part_path);
                return Err(e.into());
            }
        }
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary() {
        assert_eq!(
            boundary_of("multipart/form-data; boundary=----WebKitFormBoundaryabc").as_deref(),
            Some("----WebKitFormBoundaryabc")
        );
        assert_eq!(boundary_of("multipart/form-data; boundary=\"q b\"").as_deref(), Some("q b"));
        assert_eq!(boundary_of("application/json"), None);
    }

    #[test]
    fn filenames() {
        let h = "Content-Disposition: form-data; name=\"file\"; filename=\"ფოტო.jpg\"\r\nContent-Type: image/jpeg";
        assert_eq!(part_filename(h).as_deref(), Some("ფოტო.jpg"));
        let h = "content-disposition: form-data; name=\"f\"; filename=\"a;b %22c%22.txt\"";
        assert_eq!(part_filename(h).as_deref(), Some("a;b \"c\".txt"));
        let h = "Content-Disposition: form-data; name=\"f\"; filename=\"x\"; filename*=UTF-8''%F0%9F%98%80.png";
        assert_eq!(part_filename(h).as_deref(), Some("😀.png"));
        let h = "Content-Disposition: form-data; name=\"field\"";
        assert_eq!(part_filename(h), None);
    }

    #[test]
    fn finds() {
        assert_eq!(find(b"abc\r\n--xyz", b"\r\n--xyz"), Some(3));
        assert_eq!(find(b"\r\r\n-\r\n--x", b"\r\n--x"), Some(4));
        assert_eq!(find(b"ab", b"abc"), None);
    }
}

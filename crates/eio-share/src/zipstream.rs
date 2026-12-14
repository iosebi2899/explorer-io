//! ZIP archives streamed straight into the HTTP response (no temp files).
//!
//! `zip::ZipWriter::new_stream` writes local headers with data descriptors, so it only
//! needs `Write`. Already-compressed media is stored; everything else gets fast deflate.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use crate::names::{civil, is_precompressed, numbered, unix_secs};

const MAX_DEPTH: usize = 64;

/// One top-level entry of an archive.
pub struct Root {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

fn zip_time(meta: &fs::Metadata) -> DateTime {
    meta.modified()
        .ok()
        .and_then(|t| {
            let (y, mo, d, h, mi, s, _) = civil(unix_secs(t));
            DateTime::from_date_and_time(y.clamp(1980, 2107) as u16, mo as u8, d as u8, h as u8, mi as u8, s as u8).ok()
        })
        .unwrap_or_default()
}

fn zerr(e: zip::result::ZipError) -> io::Error {
    match e {
        zip::result::ZipError::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

/// Makes top-level names unique within the archive (case-insensitively, like Windows).
pub fn unique_roots(items: Vec<Root>) -> Vec<Root> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .map(|mut r| {
            let mut n = 1;
            loop {
                let candidate = numbered(&r.name, n);
                if seen.insert(candidate.to_lowercase()) {
                    r.name = candidate;
                    break r;
                }
                n += 1;
            }
        })
        .collect()
}

/// Writes a ZIP of `roots` to `out`. `check` is called for every chunk and may abort
/// (e.g. when the server stops). Files that vanish or cannot be opened are skipped.
pub fn write_zip<W: Write>(
    out: W,
    roots: &[Root],
    check: &dyn Fn() -> io::Result<()>,
) -> io::Result<W> {
    let mut zw = ZipWriter::new_stream(out);
    for root in roots {
        if root.is_dir {
            add_dir(&mut zw, &root.path, &root.name, 0, check)?;
        } else {
            add_file(&mut zw, &root.path, &root.name, check)?;
        }
    }
    let inner = zw.finish().map_err(zerr)?;
    Ok(inner.into_inner())
}

fn add_file<W: Write>(
    zw: &mut ZipWriter<zip::write::StreamWriter<W>>,
    path: &Path,
    name: &str,
    check: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(_) => return Ok(()),
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(_) => return Ok(()),
    };
    let method = if is_precompressed(name) { CompressionMethod::Stored } else { CompressionMethod::Deflated };
    let mut opts = SimpleFileOptions::default()
        .compression_method(method)
        .last_modified_time(zip_time(&meta))
        .large_file(meta.len() >= 0xFFFF_0000);
    if method == CompressionMethod::Deflated {
        opts = opts.compression_level(Some(1));
    }
    zw.start_file(name, opts).map_err(zerr)?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        check()?;
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        zw.write_all(&buf[..n])?;
    }
    Ok(())
}

fn add_dir<W: Write>(
    zw: &mut ZipWriter<zip::write::StreamWriter<W>>,
    dir: &Path,
    prefix: &str,
    depth: usize,
    check: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    check()?;
    let meta = match fs::metadata(dir) {
        Ok(m) => m,
        Err(_) => return Ok(()),
    };
    let opts = SimpleFileOptions::default().last_modified_time(zip_time(&meta));
    zw.add_directory(format!("{prefix}/"), opts).map_err(zerr)?;
    if depth >= MAX_DEPTH {
        return Ok(());
    }
    let mut entries: Vec<(String, PathBuf, bool)> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let ft = e.file_type().ok()?;
                // Skip symlinks and junctions: avoids loops and escaping the shared folder.
                if ft.is_symlink() {
                    return None;
                }
                Some((e.file_name().to_string_lossy().into_owned(), e.path(), ft.is_dir()))
            })
            .collect(),
        Err(_) => return Ok(()),
    };
    entries.sort_by_key(|(n, _, _)| n.to_lowercase());
    for (name, path, is_dir) in entries {
        let entry = format!("{prefix}/{name}");
        if is_dir {
            add_dir(zw, &path, &entry, depth + 1, check)?;
        } else {
            add_file(zw, &path, &entry, check)?;
        }
    }
    Ok(())
}

/// (file count, total bytes) of a folder tree, giving up after `limit` entries.
pub fn dir_stats(dir: &Path, limit: usize) -> (u64, u64, bool) {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > limit {
                return (files, bytes, true);
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((e.path(), depth + 1));
                }
            } else {
                files += 1;
                bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (files, bytes, false)
}

//! Generic split volumes (`name.ext.001`, `.002`, ...) as produced by 7-Zip / WinRAR "split to volumes".

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::util::{copy_progress, CopyErr, BUF_SIZE};
use crate::{ArcError, Progress};

pub(crate) trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// If the file name ends in `.NNN` (3+ digits), returns (base path without the suffix, digit width).
pub(crate) fn split_suffix(path: &Path) -> Option<(PathBuf, usize)> {
    let name = path.file_name()?.to_str()?;
    let dot = name.rfind('.')?;
    let suf = &name[dot + 1..];
    if suf.len() >= 3 && suf.bytes().all(|b| b.is_ascii_digit()) && dot > 0 {
        Some((path.with_file_name(&name[..dot]), suf.len()))
    } else {
        None
    }
}

fn part_name(base: &Path, n: usize, width: usize) -> PathBuf {
    let name = base.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    base.with_file_name(format!("{name}.{n:0width$}"))
}

/// All existing parts of a split archive, starting at `.001`.
pub(crate) fn split_parts(path: &Path) -> Option<Vec<PathBuf>> {
    let (base, width) = split_suffix(path)?;
    let mut parts = Vec::new();
    for n in 1.. {
        let p = part_name(&base, n, width);
        if !p.is_file() {
            break;
        }
        parts.push(p);
    }
    Some(parts)
}

/// Read + Seek over the concatenation of several files.
pub(crate) struct MultiReader {
    parts: Vec<File>,
    starts: Vec<u64>,
    total: u64,
    pos: u64,
}

impl MultiReader {
    pub fn open(paths: &[PathBuf]) -> io::Result<Self> {
        let mut parts = Vec::with_capacity(paths.len());
        let mut starts = Vec::with_capacity(paths.len());
        let mut total = 0u64;
        for p in paths {
            let f = File::open(p)?;
            let len = f.metadata()?.len();
            starts.push(total);
            total += len;
            parts.push(f);
        }
        Ok(Self { parts, starts, total, pos: 0 })
    }

    fn part_at(&self, pos: u64) -> usize {
        match self.starts.binary_search(&pos) {
            Ok(i) => {
                // Skip empty parts that share a start offset.
                let mut i = i;
                while i + 1 < self.starts.len() && self.starts[i + 1] == pos {
                    i += 1;
                }
                i
            }
            Err(i) => i.saturating_sub(1),
        }
    }
}

impl Read for MultiReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total || self.parts.is_empty() {
            return Ok(0);
        }
        let i = self.part_at(self.pos);
        let off = self.pos - self.starts[i];
        let f = &mut self.parts[i];
        f.seek(SeekFrom::Start(off))?;
        let n = f.read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for MultiReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new = match pos {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.total as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if new < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}

/// Opened archive source (single file or joined volumes).
pub(crate) struct Source {
    pub reader: Box<dyn ReadSeek>,
    pub multi: bool,
    pub len: u64,
}

pub(crate) fn open_source(path: &Path) -> Result<Source, ArcError> {
    if let Some(parts) = split_parts(path) {
        if parts.is_empty() {
            return Err(ArcError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                format!("first volume of '{}' not found", path.display()),
            )));
        }
        let r = MultiReader::open(&parts)?;
        let len = r.total;
        return Ok(Source { reader: Box::new(BufReader::with_capacity(64 * 1024, r)), multi: parts.len() > 1, len });
    }
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    Ok(Source { reader: Box::new(BufReader::with_capacity(64 * 1024, f)), multi: false, len })
}

/// `x.zip.001` -> `x.zip`; anything else unchanged.
pub(crate) fn volume_base(dest: &Path) -> PathBuf {
    match split_suffix(dest) {
        Some((base, _)) => base,
        None => dest.to_path_buf(),
    }
}

/// Split `src` into `base.001`, `base.002`, ... of at most `size` bytes each.
/// Stale higher-numbered parts from an earlier archive with the same name are removed.
pub(crate) fn split_file(src: &Path, base: &Path, size: u64, progress: &Progress) -> Result<Vec<PathBuf>, ArcError> {
    let size = size.max(1);
    let mut input = BufReader::with_capacity(BUF_SIZE, File::open(src)?);
    let total = fs::metadata(src)?.len();
    let mut written = Vec::new();
    let result = (|| -> Result<(), ArcError> {
        let mut remaining = total;
        let mut n = 1;
        loop {
            let p = part_name(base, n, 3);
            let mut w = BufWriter::with_capacity(BUF_SIZE, File::create(&p)?);
            written.push(p);
            let chunk = remaining.min(size);
            let mut take = (&mut input).take(chunk);
            match copy_progress(&mut take, &mut w, progress, false) {
                Ok(_) => {}
                Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
                Err(CopyErr::Read(e)) | Err(CopyErr::Write(e)) => return Err(ArcError::Io(e)),
            }
            w.flush()?;
            remaining -= chunk;
            if remaining == 0 {
                break;
            }
            n += 1;
        }
        // Remove stale following parts.
        let mut k = n + 1;
        loop {
            let p = part_name(base, k, 3);
            if !p.exists() {
                break;
            }
            let _ = fs::remove_file(&p);
            k += 1;
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(written),
        Err(e) => {
            for p in &written {
                let _ = fs::remove_file(p);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multireader_reads_across_parts() {
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let src = dir.path().join("blob.bin");
        fs::write(&src, &data).unwrap();
        let base = dir.path().join("blob.bin.zip");
        let parts = split_file(&src, &base, 3000, &Progress::new()).unwrap();
        assert_eq!(parts.len(), 4);
        let all = split_parts(&parts[2]).unwrap();
        assert_eq!(all.len(), 4);
        let mut r = MultiReader::open(&all).unwrap();
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
        r.seek(SeekFrom::Start(2990)).unwrap();
        let mut b = [0u8; 20];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &data[2990..3010]);
        r.seek(SeekFrom::End(-5)).unwrap();
        let mut b = [0u8; 5];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &data[9995..]);
    }
}

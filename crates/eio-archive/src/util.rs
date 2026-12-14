//! Shared helpers: path normalisation and sanitising, progress-aware copying,
//! source collection, temp paths, time conversion.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{ArcEntry, ArcError, ExtractReport, Overwrite, Progress};

// ---------------------------------------------------------------------------
// Cancellation carried through io::Error
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct CancelMarker;

impl std::fmt::Display for CancelMarker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("operation cancelled")
    }
}
impl std::error::Error for CancelMarker {}

pub(crate) fn cancelled_io() -> io::Error {
    io::Error::other(CancelMarker)
}

pub(crate) fn is_cancel_io(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<CancelMarker>())
}

/// Convert an I/O error coming from a decoder into an [`ArcError`].
pub(crate) fn io_err(e: io::Error) -> ArcError {
    if is_cancel_io(&e) {
        return ArcError::Cancelled;
    }
    match e.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => ArcError::Corrupt(e.to_string()),
        _ => ArcError::Io(e),
    }
}

/// Error from a decoder/parser: OS errors stay I/O errors, everything else means bad data.
pub(crate) fn data_err(e: io::Error) -> ArcError {
    if is_cancel_io(&e) {
        return ArcError::Cancelled;
    }
    if e.raw_os_error().is_some() || matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) {
        return ArcError::Io(e);
    }
    ArcError::Corrupt(e.to_string())
}

// ---------------------------------------------------------------------------
// Progress-aware readers / copy
// ---------------------------------------------------------------------------

/// Reader that adds every byte read to `progress.done` and fails with a cancel
/// marker once the operation was cancelled.
pub(crate) struct ProgressReader<'a, R> {
    pub inner: R,
    pub progress: &'a Progress,
    pub count: bool,
}

impl<'a, R> ProgressReader<'a, R> {
    pub fn new(inner: R, progress: &'a Progress, count: bool) -> Self {
        Self { inner, progress, count }
    }
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.is_cancelled() {
            return Err(cancelled_io());
        }
        let n = self.inner.read(buf)?;
        if self.count {
            self.progress.add_done(n as u64);
        }
        Ok(n)
    }
}

impl<R: Seek> Seek for ProgressReader<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// Lazily opened source file (avoids holding thousands of handles open in solid 7z mode).
pub(crate) struct LazyFile {
    path: PathBuf,
    file: Option<File>,
    done: bool,
}

impl LazyFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, file: None, done: false }
    }
}

impl Read for LazyFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if self.file.is_none() {
            self.file = Some(File::open(&self.path)?);
        }
        let n = self.file.as_mut().expect("opened above").read(buf)?;
        if n == 0 {
            self.done = true;
            self.file = None;
        }
        Ok(n)
    }
}

pub(crate) enum CopyErr {
    Read(io::Error),
    Write(io::Error),
    Cancelled,
}

pub(crate) const BUF_SIZE: usize = 256 * 1024;

/// Copy with cancellation checks; optionally counts bytes into the progress.
pub(crate) fn copy_progress(
    r: &mut dyn Read,
    w: &mut dyn Write,
    progress: &Progress,
    count: bool,
) -> Result<u64, CopyErr> {
    let mut buf = vec![0u8; BUF_SIZE];
    let mut total = 0u64;
    loop {
        if progress.is_cancelled() {
            return Err(CopyErr::Cancelled);
        }
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if is_cancel_io(&e) => return Err(CopyErr::Cancelled),
            Err(e) => return Err(CopyErr::Read(e)),
        };
        w.write_all(&buf[..n]).map_err(|e| {
            if is_cancel_io(&e) {
                CopyErr::Cancelled
            } else {
                CopyErr::Write(e)
            }
        })?;
        total += n as u64;
        if count {
            progress.add_done(n as u64);
        }
    }
    Ok(total)
}

/// Reads and discards a stream (used by `test`). Read errors are returned as io errors.
pub(crate) fn drain(r: &mut dyn Read, progress: &Progress, count: bool) -> Result<u64, CopyErr> {
    copy_progress(r, &mut io::sink(), progress, count)
}

// ---------------------------------------------------------------------------
// Entry path handling
// ---------------------------------------------------------------------------

/// Normalise an entry name for display/selection: `/` separators, no leading or
/// trailing slash, no empty or `.` components.
pub(crate) fn normalize(name: &str) -> String {
    name.replace('\\', "/")
        .split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .collect::<Vec<_>>()
        .join("/")
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validate an archive path for extraction. Rejects `..`, absolute paths, drive
/// letters and `:` (alternate data streams); replaces characters Windows cannot store.
pub(crate) fn sanitize(raw: &str) -> Result<Vec<String>, String> {
    let s = raw.replace('\\', "/");
    if s.starts_with('/') {
        return Err("absolute path rejected".into());
    }
    let mut out = Vec::new();
    for comp in s.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return Err("path traversal ('..') rejected".into());
        }
        if comp.contains(':') {
            return Err(if out.is_empty() && comp.len() >= 2 && comp.as_bytes()[1] == b':' {
                "drive letter path rejected".into()
            } else {
                "':' in file name rejected".into()
            });
        }
        let mut c: String = comp
            .chars()
            .map(|ch| match ch {
                '<' | '>' | '"' | '|' | '?' | '*' => '_',
                c if (c as u32) < 0x20 => '_',
                c => c,
            })
            .collect();
        while c.ends_with('.') || c.ends_with(' ') {
            c.pop();
        }
        if c.is_empty() {
            c.push('_');
        }
        let stem = c.split('.').next().unwrap_or("").to_ascii_uppercase();
        if RESERVED.contains(&stem.as_str()) {
            c.insert(0, '_');
        }
        out.push(c);
    }
    if out.is_empty() {
        return Err("empty path".into());
    }
    Ok(out)
}

/// Add synthesized directory entries for every implied parent folder.
pub(crate) fn finalize_entries(entries: Vec<ArcEntry>) -> Vec<ArcEntry> {
    let mut dirs: HashSet<String> = entries.iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    let mut extra = Vec::new();
    for e in entries {
        if e.path.is_empty() {
            continue;
        }
        if e.is_dir {
            if !seen_dirs.insert(e.path.clone()) {
                continue;
            }
        } else if !seen_files.insert(e.path.clone()) {
            // Duplicate names (e.g. appended zips): keep the last one's metadata.
            if let Some(prev) = out.iter_mut().find(|x: &&mut ArcEntry| !x.is_dir && x.path == e.path) {
                *prev = e;
            }
            continue;
        }
        let mut p = e.path.as_str();
        while let Some(i) = p.rfind('/') {
            p = &p[..i];
            if dirs.insert(p.to_string()) {
                extra.push(ArcEntry {
                    path: p.to_string(),
                    is_dir: true,
                    size: 0,
                    packed: 0,
                    modified: None,
                    encrypted: false,
                    crc: None,
                });
            }
        }
        out.push(e);
    }
    out.extend(extra);
    out
}

/// Entry/selection logic shared by all extractors.
pub(crate) struct Selector {
    only: Option<Vec<String>>,
    exclude: Vec<String>,
    strip: Option<String>,
}

/// `path` equals `item` or lies below it (`item` empty = everything).
pub(crate) fn under(path: &str, item: &str) -> bool {
    item.is_empty() || path == item || (path.len() > item.len() && path.starts_with(item) && path.as_bytes()[item.len()] == b'/')
}

impl Selector {
    pub fn new(only: Option<&[String]>, strip: Option<&str>) -> Self {
        Self {
            only: only.map(|v| v.iter().map(|s| normalize(s)).collect()),
            exclude: Vec::new(),
            strip: strip.map(normalize).filter(|s| !s.is_empty()),
        }
    }

    pub fn all() -> Self {
        Self { only: None, exclude: Vec::new(), strip: None }
    }

    pub fn excluding(exclude: Vec<String>) -> Self {
        Self { only: None, exclude: exclude.iter().map(|s| normalize(s)).collect(), strip: None }
    }

    /// Output-relative path for an (already normalised) entry path, or None if not selected.
    pub fn map(&self, norm: &str) -> Option<String> {
        if let Some(only) = &self.only {
            if !only.iter().any(|o| under(norm, o)) {
                return None;
            }
        }
        if self.exclude.iter().any(|x| under(norm, x)) {
            return None;
        }
        match &self.strip {
            None => Some(norm.to_string()),
            Some(prefix) => {
                if norm.len() > prefix.len() && under(norm, prefix) {
                    Some(norm[prefix.len() + 1..].to_string())
                } else {
                    None
                }
            }
        }
    }
}

pub(crate) enum Plan {
    Ignore,
    Dir(PathBuf),
    File(PathBuf),
}

pub(crate) enum EntryErr {
    Cancelled,
    /// Reading from the archive failed (corrupt data / wrong password).
    Read(io::Error),
}

/// Writes extracted entries under `dest`, enforcing selection, sanitising and overwrite rules.
pub(crate) struct Extractor<'a> {
    dest: PathBuf,
    sel: Selector,
    overwrite: Overwrite,
    pub progress: &'a Progress,
    /// Whether written bytes count into `progress.done` (false when the source reader counts).
    pub count_bytes: bool,
    pub report: ExtractReport,
    dir_times: Vec<(PathBuf, SystemTime)>,
}

impl<'a> Extractor<'a> {
    pub fn new(dest: &Path, sel: Selector, overwrite: Overwrite, progress: &'a Progress) -> Result<Self, ArcError> {
        fs::create_dir_all(dest)?;
        Ok(Self {
            dest: dest.to_path_buf(),
            sel,
            overwrite,
            progress,
            count_bytes: true,
            report: ExtractReport::default(),
            dir_times: Vec::new(),
        })
    }

    /// Would this entry be extracted (ignoring overwrite rules)? Used to compute totals.
    pub fn wants(&self, raw: &str) -> bool {
        self.sel.map(&normalize(raw)).is_some_and(|r| !r.is_empty())
    }

    pub fn plan(&mut self, raw: &str, is_dir: bool) -> Plan {
        let norm = normalize(raw);
        let Some(rel) = self.sel.map(&norm) else { return Plan::Ignore };
        if rel.is_empty() {
            return Plan::Ignore;
        }
        // Check the raw name too: normalising drops a leading '/', but absolute names are rejected.
        let comps = match sanitize(raw).and_then(|_| sanitize(&rel)) {
            Ok(c) => c,
            Err(why) => {
                self.report.errors.push(format!("{raw}: {why}"));
                self.report.skipped += 1;
                return Plan::Ignore;
            }
        };
        let mut p = self.dest.clone();
        for c in &comps {
            p.push(c);
        }
        if is_dir {
            return Plan::Dir(p);
        }
        if p.is_dir() {
            self.report.errors.push(format!("{rel}: a folder with this name already exists"));
            self.report.skipped += 1;
            return Plan::Ignore;
        }
        if p.exists() {
            match self.overwrite {
                Overwrite::Always => {}
                Overwrite::Skip => {
                    self.report.skipped += 1;
                    return Plan::Ignore;
                }
                Overwrite::RenameNew => p = unique_sibling(&p),
            }
        }
        Plan::File(p)
    }

    pub fn make_dir(&mut self, p: &Path, mtime: Option<SystemTime>) {
        if let Err(e) = fs::create_dir_all(p) {
            self.report.errors.push(format!("{}: {e}", p.display()));
            return;
        }
        if let Some(t) = mtime {
            self.dir_times.push((p.to_path_buf(), t));
        }
    }

    /// Write one file. Disk errors are recorded in the report; read errors and
    /// cancellation are returned to the caller (the partial file is removed).
    pub fn write_file(&mut self, p: &Path, r: &mut dyn Read, mtime: Option<SystemTime>) -> Result<(), EntryErr> {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.progress.set_current(&name);
        if let Some(parent) = p.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                self.report.errors.push(format!("{}: {e}", parent.display()));
                return Ok(());
            }
        }
        if p.exists() {
            remove_file_force(p);
        }
        let file = match File::create(p) {
            Ok(f) => f,
            Err(e) => {
                self.report.errors.push(format!("{}: {e}", p.display()));
                return Ok(());
            }
        };
        let mut w = io::BufWriter::with_capacity(BUF_SIZE, file);
        let res = copy_progress(r, &mut w, self.progress, self.count_bytes);
        let res = match res {
            Ok(n) => w.flush().map(|_| n).map_err(CopyErr::Write),
            Err(e) => Err(e),
        };
        drop(w);
        match res {
            Ok(n) => {
                if let Some(t) = mtime {
                    set_mtime(p, t);
                }
                self.report.files += 1;
                self.report.bytes += n;
                self.progress.inc_files();
                Ok(())
            }
            Err(CopyErr::Write(e)) => {
                let _ = fs::remove_file(p);
                self.report.errors.push(format!("{}: {e}", p.display()));
                Ok(())
            }
            Err(CopyErr::Read(e)) => {
                let _ = fs::remove_file(p);
                Err(EntryErr::Read(e))
            }
            Err(CopyErr::Cancelled) => {
                let _ = fs::remove_file(p);
                Err(EntryErr::Cancelled)
            }
        }
    }

    /// Record a file that was written by an external tool (RAR).
    pub fn note_external_file(&mut self, size: u64) {
        self.report.files += 1;
        self.report.bytes += size;
        if self.count_bytes {
            self.progress.add_done(size);
        }
        self.progress.inc_files();
    }

    pub fn finish(mut self) -> ExtractReport {
        // Deepest first so setting a child's time does not bump the parent afterwards.
        self.dir_times.sort_by_key(|(p, _)| std::cmp::Reverse(p.components().count()));
        for (p, t) in &self.dir_times {
            set_mtime(p, *t);
        }
        self.report
    }
}

/// Set a file's or folder's modification time (best effort).
pub(crate) fn set_mtime(p: &Path, t: SystemTime) {
    let mut o = fs::OpenOptions::new();
    o.write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS is required to open directories.
        o.custom_flags(0x0200_0000);
    }
    if let Ok(f) = o.open(p) {
        let _ = f.set_modified(t);
    }
}

pub(crate) fn remove_file_force(p: &Path) {
    if let Ok(meta) = fs::metadata(p) {
        let mut perm = meta.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = fs::set_permissions(p, perm);
        }
    }
    let _ = fs::remove_file(p);
}

/// `name.ext` -> `name (2).ext`, `name (3).ext` ... first one that does not exist.
pub(crate) fn unique_sibling(p: &Path) -> PathBuf {
    let parent = p.parent().map(Path::to_path_buf).unwrap_or_default();
    let fname = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = match fname.rfind('.') {
        Some(i) if i > 0 => (fname[..i].to_string(), fname[i..].to_string()),
        _ => (fname.clone(), String::new()),
    };
    for n in 2.. {
        let cand = parent.join(format!("{stem} ({n}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    unreachable!()
}

// ---------------------------------------------------------------------------
// Source collection for create/add
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct SrcItem {
    pub abs: PathBuf,
    /// Archive path, `/` separated, no trailing slash.
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<SystemTime>,
}

pub(crate) fn collect_items(sources: &[PathBuf], prefix: &str, progress: &Progress) -> Result<Vec<SrcItem>, ArcError> {
    let prefix = normalize(prefix);
    let mut out = Vec::new();
    for src in sources {
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| ArcError::Other(format!("cannot archive '{}': no file name", src.display())))?;
        let name = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        walk(src, name, &mut out, progress)?;
    }
    let mut seen = HashSet::new();
    for it in &out {
        if !seen.insert(it.name.to_lowercase()) && !it.is_dir {
            return Err(ArcError::Other(format!("duplicate name in archive: {}", it.name)));
        }
    }
    Ok(out)
}

fn walk(path: &Path, name: String, out: &mut Vec<SrcItem>, progress: &Progress) -> Result<(), ArcError> {
    if progress.is_cancelled() {
        return Err(ArcError::Cancelled);
    }
    let lmeta = fs::symlink_metadata(path)?;
    let meta = fs::metadata(path).unwrap_or(lmeta.clone());
    let mtime = meta.modified().ok();
    if meta.is_dir() {
        out.push(SrcItem { abs: path.to_path_buf(), name: name.clone(), is_dir: true, size: 0, mtime });
        if lmeta.file_type().is_symlink() {
            return Ok(()); // never recurse into directory links (cycles)
        }
        let mut children: Vec<_> = fs::read_dir(path)?.filter_map(Result::ok).collect();
        children.sort_by_key(|e| e.file_name());
        for c in children {
            let cname = format!("{name}/{}", c.file_name().to_string_lossy());
            walk(&c.path(), cname, out, progress)?;
        }
    } else {
        out.push(SrcItem { abs: path.to_path_buf(), name, is_dir: false, size: meta.len(), mtime });
    }
    Ok(())
}

pub(crate) fn remove_sources(sources: &[PathBuf]) -> Result<(), ArcError> {
    for s in sources {
        let meta = fs::symlink_metadata(s)?;
        if meta.is_dir() {
            fs::remove_dir_all(s)?;
        } else {
            remove_file_force(s);
            if s.exists() {
                fs::remove_file(s)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Temp paths
// ---------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn unique_token() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}-{:x}-{}", std::process::id(), nanos, COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// A path next to `dest` for writing a temporary archive.
pub(crate) fn temp_beside(dest: &Path) -> PathBuf {
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "archive".into());
    dest.with_file_name(format!(".{name}.{}.eio-tmp", unique_token()))
}

/// Deletes a file or directory on drop unless disarmed.
pub(crate) struct TempGuard {
    path: Option<PathBuf>,
}

impl TempGuard {
    pub fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }
    pub fn path(&self) -> &Path {
        self.path.as_deref().expect("guard armed")
    }
    pub fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

pub(crate) fn temp_work_dir() -> Result<TempGuard, ArcError> {
    let p = std::env::temp_dir().join("explorer-io").join(format!("work-{}", unique_token()));
    fs::create_dir_all(&p)?;
    Ok(TempGuard::new(p))
}

// ---------------------------------------------------------------------------
// Time conversion
// ---------------------------------------------------------------------------

const FILETIME_UNIX_DIFF: u64 = 116_444_736_000_000_000; // 100ns ticks 1601 -> 1970

pub(crate) fn filetime_to_system(ft: u64) -> Option<SystemTime> {
    if ft == 0 {
        return None;
    }
    if ft >= FILETIME_UNIX_DIFF {
        let d = ft - FILETIME_UNIX_DIFF;
        UNIX_EPOCH.checked_add(Duration::new(d / 10_000_000, ((d % 10_000_000) * 100) as u32))
    } else {
        let d = FILETIME_UNIX_DIFF - ft;
        UNIX_EPOCH.checked_sub(Duration::new(d / 10_000_000, ((d % 10_000_000) * 100) as u32))
    }
}

pub(crate) fn system_to_filetime(t: SystemTime) -> u64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => FILETIME_UNIX_DIFF.saturating_add((d.as_nanos() / 100).min(u64::MAX as u128) as u64),
        Err(e) => FILETIME_UNIX_DIFF.saturating_sub((e.duration().as_nanos() / 100).min(u64::MAX as u128) as u64),
    }
}

pub(crate) fn unix_to_system(secs: i64) -> Option<SystemTime> {
    if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
    }
}

pub(crate) fn system_to_unix(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs().min(i64::MAX as u64) as i64,
        Err(e) => -(e.duration().as_secs().min(i64::MAX as u64) as i64),
    }
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Broken-down civil time (year, month, day, hour, minute, second).
pub(crate) type Civil = (i64, u32, u32, u32, u32, u32);

fn civil_utc_to_system(c: Civil) -> Option<SystemTime> {
    let (y, mo, d, h, mi, s) = c;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let secs = days_from_civil(y, mo, d) * 86_400 + (h * 3600 + mi * 60 + s) as i64;
    unix_to_system(secs)
}

fn system_to_civil_utc(t: SystemTime) -> Civil {
    let secs = system_to_unix(t);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let (y, m, d) = civil_from_days(days);
    (y, m, d, rem / 3600, (rem / 60) % 60, rem % 60)
}

#[cfg(windows)]
mod win {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    #[allow(non_snake_case, clippy::upper_case_acronyms)]
    pub struct SYSTEMTIME {
        pub wYear: u16,
        pub wMonth: u16,
        pub wDayOfWeek: u16,
        pub wDay: u16,
        pub wHour: u16,
        pub wMinute: u16,
        pub wSecond: u16,
        pub wMilliseconds: u16,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn TzSpecificLocalTimeToSystemTime(
            tz: *const core::ffi::c_void,
            local: *const SYSTEMTIME,
            utc: *mut SYSTEMTIME,
        ) -> i32;
        pub fn SystemTimeToTzSpecificLocalTime(
            tz: *const core::ffi::c_void,
            utc: *const SYSTEMTIME,
            local: *mut SYSTEMTIME,
        ) -> i32;
    }
}

/// Local wall-clock time (as stored in ZIP/RAR DOS timestamps) to an absolute time.
pub(crate) fn local_to_system(c: Civil) -> Option<SystemTime> {
    #[cfg(windows)]
    {
        let (y, mo, d, h, mi, s) = c;
        if !(1601..=30827).contains(&y) {
            return None;
        }
        let local = win::SYSTEMTIME {
            wYear: y as u16,
            wMonth: mo as u16,
            wDayOfWeek: 0,
            wDay: d as u16,
            wHour: h as u16,
            wMinute: mi as u16,
            wSecond: s.min(59) as u16,
            wMilliseconds: 0,
        };
        let mut utc = win::SYSTEMTIME::default();
        // SAFETY: both pointers reference valid, properly aligned SYSTEMTIME values.
        let ok = unsafe { win::TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut utc) };
        if ok != 0 {
            return civil_utc_to_system((
                utc.wYear as i64,
                utc.wMonth as u32,
                utc.wDay as u32,
                utc.wHour as u32,
                utc.wMinute as u32,
                utc.wSecond as u32,
            ));
        }
        civil_utc_to_system(c)
    }
    #[cfg(not(windows))]
    {
        civil_utc_to_system(c)
    }
}

/// Absolute time to local wall-clock time (for DOS timestamps).
pub(crate) fn system_to_local(t: SystemTime) -> Civil {
    let c = system_to_civil_utc(t);
    #[cfg(windows)]
    {
        let (y, mo, d, h, mi, s) = c;
        if (1601..=30827).contains(&y) {
            let utc = win::SYSTEMTIME {
                wYear: y as u16,
                wMonth: mo as u16,
                wDayOfWeek: 0,
                wDay: d as u16,
                wHour: h as u16,
                wMinute: mi as u16,
                wSecond: s as u16,
                wMilliseconds: 0,
            };
            let mut local = win::SYSTEMTIME::default();
            // SAFETY: both pointers reference valid, properly aligned SYSTEMTIME values.
            let ok = unsafe { win::SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) };
            if ok != 0 {
                return (
                    local.wYear as i64,
                    local.wMonth as u32,
                    local.wDay as u32,
                    local.wHour as u32,
                    local.wMinute as u32,
                    local.wSecond as u32,
                );
            }
        }
    }
    c
}

/// Decode an MS-DOS date/time pair (local time).
pub(crate) fn dos_to_system(date: u16, time: u16) -> Option<SystemTime> {
    let y = 1980 + (date >> 9) as i64;
    let mo = ((date >> 5) & 0xF) as u32;
    let d = (date & 0x1F) as u32;
    let h = (time >> 11) as u32;
    let mi = ((time >> 5) & 0x3F) as u32;
    let s = ((time & 0x1F) * 2) as u32;
    local_to_system((y, mo, d, h, mi, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rules() {
        assert!(sanitize("../x").is_err());
        assert!(sanitize("a/../../x").is_err());
        assert!(sanitize("/etc/passwd").is_err());
        assert!(sanitize("\\windows\\x").is_err());
        assert!(sanitize("C:/x").is_err());
        assert!(sanitize("c:x").is_err());
        assert!(sanitize("a/b:ads").is_err());
        assert_eq!(sanitize("a/./b\\c.txt").unwrap(), vec!["a", "b", "c.txt"]);
        assert_eq!(sanitize("x?y.txt").unwrap(), vec!["x_y.txt"]);
        assert_eq!(sanitize("con.txt").unwrap(), vec!["_con.txt"]);
    }

    #[test]
    fn civil_roundtrip() {
        for days in [-1000i64, 0, 1, 10_957, 19_000, 50_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn selector() {
        let only = vec!["a/b".to_string()];
        let s = Selector::new(Some(&only), Some("a"));
        assert_eq!(s.map("a/b/c.txt").as_deref(), Some("b/c.txt"));
        assert_eq!(s.map("a/bc.txt"), None);
        assert_eq!(s.map("x/b"), None);
    }
}

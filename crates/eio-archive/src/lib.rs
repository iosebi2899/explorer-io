//! Archive support for explorer-io (WinRAR-like features), UI-agnostic and meant to be
//! called from background threads. Long operations report through a shared [`Progress`]
//! handle that the UI polls and can cancel.
//!
//! # Formats and capabilities
//!
//! | Format            | List | Extract | Test | Create | Add | Delete | Password            |
//! |-------------------|------|---------|------|--------|-----|--------|---------------------|
//! | ZIP               | yes  | yes     | yes  | yes    | yes (in place) | yes | AES-256 create; AES + ZipCrypto read |
//! | 7-Zip (.7z)       | yes  | yes     | yes  | yes    | yes (rewrite)  | yes (rewrite) | AES-256 create/read, header (name) encryption |
//! | RAR (1.5 - 5.x)   | yes  | yes     | yes  | **no** | no  | no     | read (incl. encrypted headers) |
//! | TAR               | yes  | yes     | yes  | yes    | yes (rewrite)  | yes (rewrite) | no |
//! | TAR.GZ / TAR.BZ2 / TAR.XZ / TAR.ZST | yes | yes | yes | yes | yes (rewrite) | yes (rewrite) | no |
//! | GZ / BZ2 / XZ / ZST (single file) | yes | yes | yes | yes (one file) | no | no | no |
//!
//! * ZIP compression: store / deflate when creating; reading also handles deflate64,
//!   bzip2, zstd, lzma, xz and ppmd. 7z: LZMA2 (COPY at level 0) when creating, solid or not;
//!   reading handles LZMA, LZMA2, BZIP2, PPMD, DEFLATE, ZSTD, BCJ/BCJ2/delta filters.
//! * Split volumes (`name.zip.001`, `name.7z.001`, any `*.NNN`) are joined transparently
//!   for list/extract/test; [`CreateOptions::volume_size`] writes the archive and splits it.
//!   RAR multi-volume sets (`.partN.rar`, `.rNN`) are handled by UnRAR itself.
//! * Extraction refuses unsafe paths (`..`, absolute paths, drive letters, `:` streams) and
//!   never writes outside the destination; modification times are restored.
//! * Unicode file names round-trip in ZIP (UTF-8 flag), 7z, and TAR.
//!
//! # Not supported
//! * **Creating or modifying RAR archives is not possible**: the RAR format's compressor is
//!   proprietary. RAR is read / extract / test only.
//! * Self-extracting archives (SFX) and recovery records / repair are not implemented.
//! * Modifying (add/delete) split multi-volume archives is not supported.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

mod rarfmt;
mod sevenz;
mod tarfmt;
mod util;
mod volume;
mod zipfmt;

// The bundled UnRAR sources call registry / crypto / token APIs from advapi32, which
// `unrar_sys` does not link on its own (LNK2019 for RegOpenKeyExW, CryptGenRandom, ...).
#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {}

use util::{collect_items, normalize, temp_beside, temp_work_dir, Extractor, Selector, SrcItem, TempGuard};

// ---------------------------------------------------------------------------
// Format
// ---------------------------------------------------------------------------

/// Archive / compression format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Zip,
    SevenZ,
    Rar,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    Gz,
    Bz2,
    Xz,
    Zst,
}

impl Format {
    /// Every known format.
    pub const ALL: &'static [Format] = &[
        Format::Zip,
        Format::SevenZ,
        Format::Rar,
        Format::Tar,
        Format::TarGz,
        Format::TarBz2,
        Format::TarXz,
        Format::TarZst,
        Format::Gz,
        Format::Bz2,
        Format::Xz,
        Format::Zst,
    ];

    /// Formats that [`create`] can write (everything except RAR).
    pub const CREATABLE: &'static [Format] = &[
        Format::Zip,
        Format::SevenZ,
        Format::Tar,
        Format::TarGz,
        Format::TarBz2,
        Format::TarXz,
        Format::TarZst,
        Format::Gz,
        Format::Bz2,
        Format::Xz,
        Format::Zst,
    ];

    /// File extension without leading dot ("zip", "7z", "tar.gz", ...).
    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::Rar => "rar",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarBz2 => "tar.bz2",
            Format::TarXz => "tar.xz",
            Format::TarZst => "tar.zst",
            Format::Gz => "gz",
            Format::Bz2 => "bz2",
            Format::Xz => "xz",
            Format::Zst => "zst",
        }
    }

    /// Human readable name.
    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => "ZIP",
            Format::SevenZ => "7-Zip",
            Format::Rar => "RAR",
            Format::Tar => "TAR",
            Format::TarGz => "TAR.GZ",
            Format::TarBz2 => "TAR.BZ2",
            Format::TarXz => "TAR.XZ",
            Format::TarZst => "TAR.ZST",
            Format::Gz => "GZip",
            Format::Bz2 => "BZip2",
            Format::Xz => "XZ",
            Format::Zst => "Zstandard",
        }
    }

    /// Whether [`create`] can write this format (false only for RAR).
    pub fn can_create(self) -> bool {
        self != Format::Rar
    }

    /// Whether passwords are supported (ZIP and 7z for create/read, RAR for read).
    pub fn supports_password(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ | Format::Rar)
    }

    /// Single compressed stream holding exactly one file (gz, bz2, xz, zst).
    pub fn is_single_stream(self) -> bool {
        matches!(self, Format::Gz | Format::Bz2 | Format::Xz | Format::Zst)
    }

    /// TAR, optionally compressed.
    pub fn is_tar(self) -> bool {
        matches!(self, Format::Tar | Format::TarGz | Format::TarBz2 | Format::TarXz | Format::TarZst)
    }

    /// Whether entries can be added / deleted.
    pub fn can_modify(self) -> bool {
        self.can_create() && !self.is_single_stream()
    }
}

/// Lower-cased name with a generic split suffix (`.001`) removed.
fn base_name_lower(path: &Path) -> Option<String> {
    let p = volume::volume_base(path);
    Some(p.file_name()?.to_string_lossy().to_lowercase())
}

/// (format, length of the matched extension incl. dot)
fn match_ext(n: &str) -> Option<(Format, usize)> {
    const TABLE: &[(&str, Format)] = &[
        (".tar.gz", Format::TarGz),
        (".tgz", Format::TarGz),
        (".tar.bz2", Format::TarBz2),
        (".tbz2", Format::TarBz2),
        (".tbz", Format::TarBz2),
        (".tar.xz", Format::TarXz),
        (".txz", Format::TarXz),
        (".tar.zst", Format::TarZst),
        (".tzst", Format::TarZst),
        (".tar", Format::Tar),
        (".zip", Format::Zip),
        (".zipx", Format::Zip),
        (".7z", Format::SevenZ),
        (".rar", Format::Rar),
        (".gz", Format::Gz),
        (".bz2", Format::Bz2),
        (".xz", Format::Xz),
        (".zst", Format::Zst),
    ];
    for (ext, f) in TABLE {
        if n.len() > ext.len() && n.ends_with(ext) {
            return Some((*f, ext.len()));
        }
    }
    // Old style RAR volumes: name.r00 .. name.r99
    let b = n.as_bytes();
    if b.len() > 4 && b[b.len() - 4] == b'.' && b[b.len() - 3] == b'r' && b[b.len() - 2].is_ascii_digit() && b[b.len() - 1].is_ascii_digit() {
        return Some((Format::Rar, 4));
    }
    None
}

/// Detect the format from the file name only (no I/O).
pub fn detect_by_name(path: &Path) -> Option<Format> {
    match_ext(&base_name_lower(path)?).map(|(f, _)| f)
}

/// Detect by file name (incl. double extensions like .tar.gz/.tgz/.tbz2/.txz, and split parts
/// .zip.001/.7z.001/.part1.rar) and fall back to magic bytes.
pub fn detect(path: &Path) -> Option<Format> {
    if let Some(f) = detect_by_name(path) {
        return Some(f);
    }
    sniff(path)
}

/// Cheap, name-based check (no file I/O), suitable for decorating large folder listings.
/// Use [`detect`] for content sniffing of files with unusual names.
pub fn is_archive(path: &Path) -> bool {
    detect_by_name(path).is_some()
}

fn sniff(path: &Path) -> Option<Format> {
    use std::io::Read;
    let first = match volume::split_parts(path) {
        Some(parts) => parts.into_iter().next()?,
        None => path.to_path_buf(),
    };
    let mut f = fs::File::open(&first).ok()?;
    let mut head = Vec::with_capacity(600);
    (&mut f).take(600).read_to_end(&mut head).ok()?;
    let starts = |m: &[u8]| head.len() >= m.len() && &head[..m.len()] == m;
    let is_tar = |h: &[u8]| h.len() >= 262 && &h[257..262] == b"ustar";
    let peek = |fmt: Format| -> Option<Vec<u8>> {
        let f = fs::File::open(&first).ok()?;
        let mut r = tarfmt::decoder(fmt, Box::new(std::io::BufReader::new(f))).ok()?;
        let mut buf = Vec::with_capacity(512);
        (&mut r).take(512).read_to_end(&mut buf).ok()?;
        Some(buf)
    };
    if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") || starts(b"PK\x07\x08") {
        return Some(Format::Zip);
    }
    if starts(b"7z\xBC\xAF\x27\x1C") {
        return Some(Format::SevenZ);
    }
    if starts(b"Rar!\x1A\x07") {
        return Some(Format::Rar);
    }
    if is_tar(&head) {
        return Some(Format::Tar);
    }
    let comp = if starts(&[0x1F, 0x8B]) {
        Some((Format::Gz, Format::TarGz))
    } else if starts(b"BZh") {
        Some((Format::Bz2, Format::TarBz2))
    } else if starts(&[0xFD, b'7', b'z', b'X', b'Z', 0]) {
        Some((Format::Xz, Format::TarXz))
    } else if starts(&[0x28, 0xB5, 0x2F, 0xFD]) {
        Some((Format::Zst, Format::TarZst))
    } else {
        None
    };
    let (single, tar) = comp?;
    match peek(single) {
        Some(buf) if is_tar(&buf) => Some(tar),
        _ => Some(single),
    }
}

/// File name without archive extension(s) and volume suffixes: `x.tar.gz` -> `x`,
/// `x.zip.001` -> `x`, `x.part1.rar` -> `x`.
pub fn archive_stem(path: &Path) -> String {
    let base = volume::volume_base(path);
    let name = base.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lower = name.to_lowercase();
    let mut stem = match match_ext(&lower) {
        Some((_, len)) => name[..name.len() - len].to_string(),
        None => match name.rfind('.') {
            Some(i) if i > 0 => name[..i].to_string(),
            _ => name.clone(),
        },
    };
    // name.part01.rar
    let ls = stem.to_lowercase();
    if let Some(i) = ls.rfind(".part") {
        if i > 0 && ls[i + 5..].bytes().all(|b| b.is_ascii_digit()) && ls.len() > i + 5 {
            stem.truncate(i);
        }
    }
    if stem.is_empty() {
        "archive".into()
    } else {
        stem
    }
}

// ---------------------------------------------------------------------------
// Public data types
// ---------------------------------------------------------------------------

/// One entry of an archive listing.
#[derive(Debug, Clone, PartialEq)]
pub struct ArcEntry {
    /// '/'-separated, relative, no leading or trailing '/'.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// Compressed size; 0 if unknown (solid blocks, RAR, streams).
    pub packed: u64,
    pub modified: Option<std::time::SystemTime>,
    pub encrypted: bool,
    pub crc: Option<u32>,
}

impl ArcEntry {
    /// Last path component.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
    /// Parent folder path ("" for top level).
    pub fn parent(&self) -> &str {
        match self.path.rfind('/') {
            Some(i) => &self.path[..i],
            None => "",
        }
    }
}

/// Result of [`list`].
#[derive(Debug, Clone)]
pub struct ArchiveInfo {
    pub format: Format,
    /// Includes synthesized parent directory entries for every implied folder.
    pub entries: Vec<ArcEntry>,
    pub comment: Option<String>,
    /// Any entry encrypted or headers encrypted.
    pub encrypted: bool,
    /// Whether the archive's names are encrypted (7z header encryption, RAR -hp).
    pub headers_encrypted: bool,
    pub solid: bool,
    pub multi_volume: bool,
}

impl ArchiveInfo {
    /// Sum of uncompressed sizes of all files.
    pub fn total_size(&self) -> u64 {
        self.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum()
    }
    /// Direct children of folder `dir` ("" = root).
    pub fn children<'a>(&'a self, dir: &'a str) -> impl Iterator<Item = &'a ArcEntry> + 'a {
        let dir = dir.trim_matches('/');
        self.entries.iter().filter(move |e| e.parent() == dir)
    }
}

/// Errors returned by all operations.
#[derive(thiserror::Error, Debug)]
pub enum ArcError {
    #[error("a password is required")]
    PasswordRequired,
    #[error("wrong password")]
    WrongPassword,
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("archive is corrupt: {0}")]
    Corrupt(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

#[derive(Default)]
struct ProgressInner {
    cancel: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    files: AtomicU64,
    current: Mutex<String>,
}

/// Shared progress/cancel handle, polled by the UI each frame (cheap clones).
#[derive(Clone, Default)]
pub struct Progress {
    inner: Arc<ProgressInner>,
}

impl std::fmt::Debug for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Progress")
            .field("done", &self.done_bytes())
            .field("total", &self.total_bytes())
            .field("files", &self.files_done())
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }
    /// Request cancellation; the running operation returns [`ArcError::Cancelled`] soon after.
    pub fn cancel(&self) {
        self.inner.cancel.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancel.load(Ordering::Relaxed)
    }
    pub fn done_bytes(&self) -> u64 {
        self.inner.done.load(Ordering::Relaxed)
    }
    pub fn total_bytes(&self) -> u64 {
        self.inner.total.load(Ordering::Relaxed)
    }
    /// 0.0 ..= 1.0 (0 while the total is unknown).
    pub fn fraction(&self) -> f32 {
        let t = self.total_bytes();
        if t == 0 {
            0.0
        } else {
            (self.done_bytes() as f64 / t as f64).clamp(0.0, 1.0) as f32
        }
    }
    /// Name of the file currently being processed.
    pub fn current(&self) -> String {
        self.inner.current.lock().map(|s| s.clone()).unwrap_or_default()
    }
    pub fn files_done(&self) -> u64 {
        self.inner.files.load(Ordering::Relaxed)
    }

    // --- updaters (used by the operations; public so callers can drive their own phases) ---

    /// Start a new phase: resets done/files counters and sets the total.
    pub fn begin(&self, total: u64) {
        self.inner.done.store(0, Ordering::Relaxed);
        self.inner.files.store(0, Ordering::Relaxed);
        self.inner.total.store(total, Ordering::Relaxed);
    }
    pub fn set_total(&self, total: u64) {
        self.inner.total.store(total, Ordering::Relaxed);
    }
    pub fn add_done(&self, n: u64) {
        self.inner.done.fetch_add(n, Ordering::Relaxed);
    }
    pub fn inc_files(&self) {
        self.inner.files.fetch_add(1, Ordering::Relaxed);
    }
    pub fn set_current(&self, name: &str) {
        if let Ok(mut c) = self.inner.current.lock() {
            c.clear();
            c.push_str(name);
        }
    }
}

/// What to do when an extracted file already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Overwrite {
    #[default]
    Always,
    Skip,
    /// Write the new file as `name (2).ext`.
    RenameNew,
}

/// Options for [`extract`].
#[derive(Debug, Clone, Default)]
pub struct ExtractOptions<'a> {
    pub password: Option<&'a str>,
    pub overwrite: Overwrite,
    /// Only these entries (exact entry paths; a directory path selects everything under it). None = all.
    pub only: Option<&'a [String]>,
    /// Strip this prefix from entry paths when writing (used when extracting a sub-folder
    /// currently browsed in the UI). None = keep full paths. Entries outside the prefix are skipped.
    pub strip_prefix: Option<&'a str>,
}

/// Outcome of [`extract`]. Per-file problems (unsafe names, disk errors) are collected in `errors`.
#[derive(Debug, Clone, Default)]
pub struct ExtractReport {
    pub files: u64,
    pub bytes: u64,
    pub skipped: u64,
    pub errors: Vec<String>,
}

/// Options for [`create`] / [`convert`].
#[derive(Debug, Clone)]
pub struct CreateOptions {
    pub format: Format,
    /// 0 = store ... 9 = ultra; mapped to each codec's range.
    pub level: u32,
    /// zip: AES-256; 7z: AES-256. Ignored (error) for other formats.
    pub password: Option<String>,
    /// 7z header encryption (file names hidden without the password).
    pub encrypt_names: bool,
    /// Split output into name.ext.001, .002 ... (generic byte split like 7-Zip).
    pub volume_size: Option<u64>,
    /// ZIP archive comment.
    pub comment: Option<String>,
    /// 7z solid block.
    pub solid: bool,
    /// Move into archive (originals deleted only after full success).
    pub delete_sources: bool,
}

impl CreateOptions {
    pub fn new(format: Format) -> Self {
        Self {
            format,
            level: 5,
            password: None,
            encrypt_names: false,
            volume_size: None,
            comment: None,
            solid: format == Format::SevenZ,
            delete_sources: false,
        }
    }
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self::new(Format::Zip)
    }
}

/// Result of [`test`].
#[derive(Debug, Clone, Default)]
pub struct TestReport {
    /// Number of file entries checked.
    pub entries: u64,
    /// One line per bad entry.
    pub errors: Vec<String>,
}

impl TestReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Guard: panics -> Corrupt, any error after cancel -> Cancelled
// ---------------------------------------------------------------------------

fn guard<T>(progress: Option<&Progress>, f: impl FnOnce() -> Result<T, ArcError>) -> Result<T, ArcError> {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| {
        let msg = p
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        Err(ArcError::Corrupt(format!("internal error while reading archive: {msg}")))
    });
    match r {
        Err(_) if progress.is_some_and(Progress::is_cancelled) => Err(ArcError::Cancelled),
        r => r,
    }
}

fn require_format(path: &Path) -> Result<Format, ArcError> {
    if !path.exists() && volume::split_parts(path).is_none_or(|p| p.is_empty()) {
        return Err(ArcError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("'{}' not found", path.display()),
        )));
    }
    detect(path).ok_or_else(|| ArcError::Unsupported(format!("'{}' is not a recognised archive", path.display())))
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

/// List the archive's entries (with synthesized parent folders).
pub fn list(path: &Path, password: Option<&str>) -> Result<ArchiveInfo, ArcError> {
    guard(None, || {
        let fmt = require_format(path)?;
        let password = password.filter(|p| !p.is_empty());
        let mut info = match fmt {
            Format::Zip => zipfmt::list(path)?,
            Format::SevenZ => sevenz::list(path, password)?,
            Format::Rar => rarfmt::list(path, password)?,
            _ => tarfmt::list(path, fmt)?,
        };
        info.entries = util::finalize_entries(std::mem::take(&mut info.entries));
        info.encrypted = info.encrypted || info.headers_encrypted || info.entries.iter().any(|e| e.encrypted);
        Ok(info)
    })
}

fn extract_with(
    path: &Path,
    dest: &Path,
    password: Option<&str>,
    overwrite: Overwrite,
    sel: Selector,
    progress: &Progress,
) -> Result<ExtractReport, ArcError> {
    let fmt = require_format(path)?;
    let password = password.filter(|p| !p.is_empty());
    progress.begin(0);
    let mut ex = Extractor::new(dest, sel, overwrite, progress)?;
    match fmt {
        Format::Zip => zipfmt::extract(path, &mut ex, password)?,
        Format::SevenZ => sevenz::extract(path, &mut ex, password)?,
        Format::Rar => rarfmt::extract(path, &mut ex, password)?,
        _ => tarfmt::extract(path, fmt, &mut ex)?,
    }
    if progress.is_cancelled() {
        return Err(ArcError::Cancelled);
    }
    Ok(ex.finish())
}

/// Extract (all or selected) entries into `dest`.
pub fn extract(path: &Path, dest: &Path, opts: &ExtractOptions, progress: &Progress) -> Result<ExtractReport, ArcError> {
    guard(Some(progress), || {
        let sel = Selector::new(opts.only, opts.strip_prefix);
        extract_with(path, dest, opts.password, opts.overwrite, sel, progress)
    })
}

/// WinRAR "Extract to <name>\" smart rule: if the archive's top level is exactly one folder,
/// returns `parent` (contents land in that folder); otherwise `parent/<archive stem>`, with
/// " (2)" etc. appended if that path already exists and is not an empty folder.
pub fn smart_destination(path: &Path, info: &ArchiveInfo, parent: &Path) -> PathBuf {
    let mut top: Vec<&ArcEntry> = Vec::new();
    for e in &info.entries {
        if !e.path.contains('/') && !top.iter().any(|t| t.path == e.path) {
            top.push(e);
        }
    }
    if top.len() == 1 && top[0].is_dir {
        return parent.to_path_buf();
    }
    let stem = archive_stem(path);
    let usable = |p: &Path| -> bool {
        match fs::metadata(p) {
            Err(_) => true,
            Ok(m) => m.is_dir() && fs::read_dir(p).map(|mut d| d.next().is_none()).unwrap_or(false),
        }
    };
    let first = parent.join(&stem);
    if usable(&first) {
        return first;
    }
    for n in 2.. {
        let cand = parent.join(format!("{stem} ({n})"));
        if usable(&cand) {
            return cand;
        }
    }
    unreachable!()
}

fn check_create_opts(opts: &CreateOptions) -> Result<(), ArcError> {
    if !opts.format.can_create() {
        return Err(ArcError::Unsupported(
            "RAR archives cannot be created (the RAR compression format is proprietary)".into(),
        ));
    }
    if opts.password.as_deref().is_some_and(|p| !p.is_empty()) && !matches!(opts.format, Format::Zip | Format::SevenZ) {
        return Err(ArcError::Unsupported(format!("{} does not support passwords", opts.format.label())));
    }
    Ok(())
}

/// Write `items` as a new archive at `dest` (temp file + rename; optional volume split).
fn create_from_items(dest: &Path, items: &[SrcItem], opts: &CreateOptions, progress: &Progress) -> Result<(), ArcError> {
    check_create_opts(opts)?;
    if opts.format.is_single_stream() && (items.len() != 1 || items[0].is_dir) {
        return Err(ArcError::Unsupported(format!(
            "{} compresses exactly one file; choose a single file or use an archive format",
            opts.format.label()
        )));
    }
    progress.begin(items.iter().map(|i| i.size).sum());
    let final_dest = if opts.volume_size.is_some() { volume::volume_base(dest) } else { dest.to_path_buf() };
    if let Some(parent) = final_dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut tmp = TempGuard::new(temp_beside(&final_dest));
    match opts.format {
        Format::Zip => zipfmt::write(tmp.path(), items, opts, progress)?,
        Format::SevenZ => sevenz::write(tmp.path(), items, opts, progress)?,
        f => tarfmt::write(tmp.path(), f, items, opts.level, progress)?,
    }
    if progress.is_cancelled() {
        return Err(ArcError::Cancelled);
    }
    match opts.volume_size {
        Some(size) => {
            volume::split_file(tmp.path(), &final_dest, size, progress)?;
        }
        None => {
            fs::rename(tmp.path(), &final_dest)?;
            tmp.disarm();
        }
    }
    Ok(())
}

/// Create a new archive at `dest` from files and folders (folders recursively; each source is
/// stored under its own name at the archive root). Single-stream formats (Gz/Bz2/Xz/Zst) require
/// exactly one file source. With `volume_size`, writes `dest.001`, `dest.002`, ...
pub fn create(dest: &Path, sources: &[PathBuf], opts: &CreateOptions, progress: &Progress) -> Result<(), ArcError> {
    guard(Some(progress), || {
        check_create_opts(opts)?;
        if sources.is_empty() {
            return Err(ArcError::Other("nothing to archive".into()));
        }
        let items = collect_items(sources, "", progress)?;
        create_from_items(dest, &items, opts, progress)?;
        if opts.delete_sources {
            util::remove_sources(sources)?;
        }
        Ok(())
    })
}

fn check_modifiable(archive: &Path) -> Result<Format, ArcError> {
    let fmt = require_format(archive)?;
    if fmt == Format::Rar {
        return Err(ArcError::Unsupported("RAR archives cannot be modified (proprietary format)".into()));
    }
    if fmt.is_single_stream() {
        return Err(ArcError::Unsupported(format!("{} holds a single file and cannot be modified", fmt.label())));
    }
    if volume::split_suffix(archive).is_some() {
        return Err(ArcError::Unsupported("modifying split (multi-volume) archives is not supported".into()));
    }
    Ok(fmt)
}

/// Rewrite a 7z/tar-family archive: extract everything except `exclude` to a temp folder,
/// add `extra` items and write a fresh archive over the original (atomic rename).
fn rewrite_generic(
    archive: &Path,
    fmt: Format,
    password: Option<&str>,
    exclude: Vec<String>,
    extra: Vec<SrcItem>,
    level: u32,
    progress: &Progress,
) -> Result<(), ArcError> {
    let info = list(archive, password)?;
    let headers_encrypted = info.headers_encrypted;
    let work = temp_work_dir()?;
    let mut exclude = exclude;
    // Files being replaced by new ones.
    exclude.extend(extra.iter().filter(|i| !i.is_dir).map(|i| i.name.clone()));
    let report = extract_with(archive, work.path(), password, Overwrite::Always, Selector::excluding(exclude), progress)?;
    if let Some(e) = report.errors.first() {
        return Err(ArcError::Corrupt(format!("cannot rewrite archive, an entry could not be read: {e}")));
    }
    let mut children: Vec<PathBuf> = fs::read_dir(work.path())?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();
    let mut items = collect_items(&children, "", progress)?;
    let existing: std::collections::HashSet<String> = items.iter().map(|i| i.name.clone()).collect();
    items.extend(extra.into_iter().filter(|i| !(i.is_dir && existing.contains(&i.name))));
    let opts = CreateOptions {
        format: fmt,
        level,
        password: password.map(str::to_string),
        encrypt_names: headers_encrypted && password.is_some(),
        volume_size: None,
        comment: None,
        solid: info.solid,
        delete_sources: false,
    };
    create_from_items(archive, &items, &opts, progress)
}

/// Add files/folders into an existing archive under `dir_in_archive` ("" = root).
/// ZIP: appended in place (or rewritten when names collide); others: rewritten to a temp file
/// then atomically replaced. A given password is used to read encrypted content and to encrypt
/// what is written (ZIP: the new entries; 7z: the rewritten archive). RAR: Unsupported.
pub fn add(
    archive: &Path,
    sources: &[PathBuf],
    dir_in_archive: &str,
    password: Option<&str>,
    level: u32,
    progress: &Progress,
) -> Result<(), ArcError> {
    guard(Some(progress), || {
        let fmt = check_modifiable(archive)?;
        let password = password.filter(|p| !p.is_empty());
        let prefix = normalize(dir_in_archive);
        if !prefix.is_empty() {
            util::sanitize(&prefix).map_err(|e| ArcError::Other(format!("invalid folder '{dir_in_archive}': {e}")))?;
        }
        if sources.is_empty() {
            return Ok(());
        }
        let mut items = collect_items(sources, &prefix, progress)?;
        // Make sure the target folder chain exists as entries.
        let mut dirs = Vec::new();
        let mut acc = String::new();
        for comp in prefix.split('/').filter(|c| !c.is_empty()) {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(comp);
            dirs.push(SrcItem { abs: PathBuf::new(), name: acc.clone(), is_dir: true, size: 0, mtime: None });
        }
        dirs.extend(items);
        items = dirs;
        match fmt {
            Format::Zip => zipfmt::add(archive, &items, password, level, progress),
            _ => rewrite_generic(archive, fmt, password, Vec::new(), items, level, progress),
        }
    })
}

/// Remove entries (and everything under a directory entry). Rewrite + replace. Rar: Unsupported.
pub fn delete(archive: &Path, entries: &[String], password: Option<&str>, progress: &Progress) -> Result<(), ArcError> {
    guard(Some(progress), || {
        let fmt = check_modifiable(archive)?;
        let password = password.filter(|p| !p.is_empty());
        let entries: Vec<String> = entries.iter().map(|e| normalize(e)).filter(|e| !e.is_empty()).collect();
        if entries.is_empty() {
            return Ok(());
        }
        match fmt {
            Format::Zip => zipfmt::delete(archive, &entries, progress),
            _ => rewrite_generic(archive, fmt, password, entries, Vec::new(), 5, progress),
        }
    })
}

/// Integrity test: decompress everything, verify CRCs, report bad entries.
pub fn test(path: &Path, password: Option<&str>, progress: &Progress) -> Result<TestReport, ArcError> {
    guard(Some(progress), || {
        let fmt = require_format(path)?;
        let password = password.filter(|p| !p.is_empty());
        progress.begin(0);
        let r = match fmt {
            Format::Zip => zipfmt::test(path, password, progress)?,
            Format::SevenZ => sevenz::test(path, password, progress)?,
            Format::Rar => rarfmt::test(path, password, progress)?,
            _ => tarfmt::test(path, fmt, progress)?,
        };
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        Ok(r)
    })
}

/// Convert to another creatable format (extract to temp, create). Keeps the original.
pub fn convert(
    src: &Path,
    dest: &Path,
    password_in: Option<&str>,
    opts: &CreateOptions,
    progress: &Progress,
) -> Result<(), ArcError> {
    guard(Some(progress), || {
        check_create_opts(opts)?;
        let work = temp_work_dir()?;
        let report = extract_with(src, work.path(), password_in, Overwrite::Always, Selector::all(), progress)?;
        if let Some(e) = report.errors.first() {
            return Err(ArcError::Corrupt(format!("conversion aborted, an entry could not be extracted: {e}")));
        }
        let mut children: Vec<PathBuf> = fs::read_dir(work.path())?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        children.sort();
        let items = collect_items(&children, "", progress)?;
        create_from_items(dest, &items, opts, progress)
    })
}

/// Extract a single entry to `temp_dir()/explorer-io/<unique>/` and return its path
/// (for "open file inside archive" / quick look). Directories are extracted recursively.
pub fn extract_to_temp(path: &Path, entry: &str, password: Option<&str>) -> Result<PathBuf, ArcError> {
    let progress = Progress::new();
    guard(None, || {
        let entry = normalize(entry);
        if entry.is_empty() {
            return Err(ArcError::Other("no entry given".into()));
        }
        let comps = util::sanitize(&entry).map_err(|e| ArcError::Other(format!("{entry}: {e}")))?;
        let base = std::env::temp_dir().join("explorer-io").join(util::unique_token());
        let parent = entry.rfind('/').map(|i| entry[..i].to_string());
        let only = vec![entry.clone()];
        let sel = Selector::new(Some(&only), parent.as_deref());
        let res = extract_with(path, &base, password, Overwrite::Always, sel, &progress);
        let report = match res {
            Ok(r) => r,
            Err(e) => {
                let _ = fs::remove_dir_all(&base);
                return Err(e);
            }
        };
        let out = base.join(comps.last().expect("sanitize returns at least one component"));
        if !out.exists() {
            let _ = fs::remove_dir_all(&base);
            return Err(match report.errors.into_iter().next() {
                Some(e) => ArcError::Corrupt(e),
                None => ArcError::Other(format!("'{entry}' not found in archive")),
            });
        }
        Ok(out)
    })
}

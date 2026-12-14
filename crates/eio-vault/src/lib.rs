//! Password-locked (AES-256-GCM, Argon2id) folders for explorer-io.
//!
//! A locked folder `D` keeps its name and place, but its contents are replaced
//! by encrypted data:
//!
//! * `D\.eio-vault` - JSON header (hidden + system): format version, Argon2id
//!   parameters and salt, the AES-256-GCM-wrapped data key and its nonce, and,
//!   in the clear for display, the total plaintext size and file count.
//! * `D\.eio-vault-data\` (hidden + system) - one encrypted blob per file with a
//!   random hex name, plus `manifest`, an encrypted blob listing the relative
//!   paths of every file and directory (empty ones included), sizes,
//!   modified/created times and attributes. File names exist only inside the
//!   encrypted manifest.
//!
//! Keys: a random 32-byte data key encrypts everything; it is wrapped with a
//! key-encryption key derived from the password with Argon2id (64 MiB, t=3,
//! p=1, 16-byte salt by default). Changing the password only rewraps the data
//! key. File contents are encrypted with a STREAM construction in 1 MiB chunks
//! (see the `crypto` module), so huge files never sit in memory and
//! truncation or reordering is detected.
//!
//! # Crash safety
//!
//! **Lock** encrypts every file into the data directory (each blob fsynced),
//! writes the manifest, and writes the header *last* through a temporary file
//! and a rename. Only then are the plaintext files and their (now empty)
//! subfolders deleted. If the process dies before the header exists, the folder
//! is untouched apart from a leftover data directory that the next lock removes.
//! If it dies after the header exists, the folder is locked; any plaintext that
//! was not yet deleted is simply overwritten on unlock.
//!
//! **Unlock** checks the password first (a wrong password changes nothing),
//! then decrypts every file to a temporary name next to its destination,
//! verifying every GCM tag. Only when every file decrypted cleanly are the
//! temporaries renamed into place, times and attributes restored, and finally
//! the header and data directory removed. A crash at any point leaves the
//! header and all blobs intact, so unlocking again completes the job.
//!
//! # Plaintext deletion
//!
//! Plaintext files are removed with a normal delete. They are not overwritten:
//! on SSDs (wear levelling, TRIM) and on copy-on-write or journaling file
//! systems an overwrite can't guarantee that the old blocks are gone, so it
//! would only give a false sense of security. Previous copies may also survive
//! in shadow copies, backups, the recycle bin or cloud sync history.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

mod crypto;
mod fsx;

#[cfg(test)]
mod tests;

use crypto::{Key, KdfParams};

/// Header file name inside a locked folder.
pub const HEADER_NAME: &str = ".eio-vault";
/// Data directory name inside a locked folder.
pub const DATA_DIR_NAME: &str = ".eio-vault-data";
const HEADER_TMP_NAME: &str = ".eio-vault.tmp";
const MANIFEST_NAME: &str = "manifest";
const MANIFEST_AAD: &[u8] = b"eio-vault/manifest/v1";
const PART_SUFFIX: &str = ".eio-part";
const FORMAT_VERSION: u32 = 1;

/// Errors returned by the vault operations.
#[derive(Debug)]
pub enum Error {
    WrongPassword,
    AlreadyLocked,
    NotLocked,
    /// The folder can't be locked; the string is a user-facing reason.
    Refused(String),
    Cancelled,
    /// The vault data is damaged or was tampered with.
    Corrupt(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::WrongPassword => f.write_str("The password is incorrect."),
            Error::AlreadyLocked => f.write_str("This folder is already locked."),
            Error::NotLocked => f.write_str("This folder is not locked."),
            Error::Refused(why) => f.write_str(why),
            Error::Cancelled => f.write_str("The operation was cancelled."),
            Error::Corrupt(what) => write!(f, "The locked folder is damaged: {what}."),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// Progress report for [`lock`] and [`unlock`].
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Relative path of the item being processed.
    pub current: String,
}

// ---------------------------------------------------------------------------
// On-disk structures
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug)]
struct Header {
    format: u32,
    kdf: KdfHeader,
    cipher: String,
    /// Hex nonce used to wrap the data key.
    key_nonce: String,
    /// Hex AES-256-GCM ciphertext + tag of the data key.
    wrapped_key: String,
    /// Total plaintext bytes (clear text, for display only).
    total_size: u64,
    /// Number of files (clear text, for display only).
    file_count: u64,
}

#[derive(Serialize, Deserialize, Debug)]
struct KdfHeader {
    algorithm: String,
    #[serde(flatten)]
    params: KdfParams,
    /// Hex salt.
    salt: String,
}

#[derive(Serialize, Deserialize, Debug)]
struct Manifest {
    format: u32,
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct Entry {
    /// Path components relative to the locked folder.
    path: Vec<String>,
    dir: bool,
    size: u64,
    /// Blob name in the data directory (files only).
    blob: Option<String>,
    /// Nanoseconds since the Unix epoch.
    modified: Option<i64>,
    created: Option<i64>,
    /// Windows attribute bits (readonly, hidden, system, archive, not-indexed).
    attrs: u32,
}

impl Entry {
    fn rel(&self) -> String {
        self.path.join("\\")
    }
    fn full(&self, root: &Path) -> PathBuf {
        let mut p = root.to_path_buf();
        p.extend(&self.path);
        p
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Whether `dir` is a locked folder (cheap: the header file exists).
pub fn is_locked(dir: &Path) -> bool {
    dir.join(HEADER_NAME).is_file()
}

/// Total plaintext bytes of a locked folder, from its header.
pub fn locked_size(dir: &Path) -> Option<u64> {
    read_header(dir).ok().map(|h| h.total_size)
}

/// Number of files in a locked folder, from its header.
pub fn locked_count(dir: &Path) -> Option<u64> {
    read_header(dir).ok().map(|h| h.file_count)
}

/// Returns `Ok(())` if `password` opens the locked folder, else
/// `Err(WrongPassword)`. Changes nothing.
pub fn check_password(dir: &Path, password: &str) -> Result<(), Error> {
    let header = read_header(dir)?;
    open_key(&header, password).map(drop)
}

/// Changes the password of a locked folder. Only the data key is rewrapped
/// (with a fresh salt and the current Argon2 parameters); file data is not
/// touched. The header is replaced atomically via a temp file and rename.
pub fn change_password(dir: &Path, old: &str, new: &str) -> Result<(), Error> {
    if new.is_empty() {
        return Err(Error::Refused("The new password can't be empty.".into()));
    }
    let mut header = read_header(dir)?;
    let key = open_key(&header, old)?;
    rewrap(&mut header, &key, new)?;
    write_header(dir, &header)
}

/// Encrypts the contents of `dir` with `password`.
///
/// `progress` is called as data is encrypted. Setting `cancel` stops the
/// operation before the header is written: the partial data directory is
/// deleted, the plaintext is left exactly as it was, and `Err(Cancelled)` is
/// returned. Once the header has been written the folder is locked and
/// cancellation is ignored while the plaintext is removed.
///
/// Refuses drive roots, the user profile root and Windows system folders (and
/// their ancestors), folders containing a locked folder or a link/junction,
/// and folders with a file that is open in another program or can't be
/// accessed. An empty password is refused.
pub fn lock(dir: &Path, password: &str, progress: &dyn Fn(Progress), cancel: &AtomicBool) -> Result<(), Error> {
    if password.is_empty() {
        return Err(Error::Refused("The password can't be empty.".into()));
    }
    if is_locked(dir) {
        return Err(Error::AlreadyLocked);
    }
    let root = check_lockable(dir)?;
    let data_dir = root.join(DATA_DIR_NAME);
    let header_tmp = root.join(HEADER_TMP_NAME);

    // Leftovers from an interrupted lock (no header => never committed).
    if data_dir.exists() {
        let _ = fsx::clear_attrs(&data_dir);
        fs::remove_dir_all(&data_dir)?;
    }
    if header_tmp.exists() {
        let _ = fsx::clear_attrs(&header_tmp);
        fs::remove_file(&header_tmp)?;
    }

    let mut entries = scan(&root)?;
    for e in entries.iter().filter(|e| !e.dir) {
        if let Err(err) = fsx::check_exclusive(&e.full(&root)) {
            return Err(Error::Refused(open_failure_message(&e.rel(), &err)));
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }

    let total: u64 = entries.iter().filter(|e| !e.dir).map(|e| e.size).sum();
    let data_key = crypto::random_key()?;

    fs::create_dir(&data_dir)?;
    let committed = (|| -> Result<Header, Error> {
        let mut done = 0u64;
        progress(Progress { done_bytes: 0, total_bytes: total, current: String::new() });
        for e in entries.iter_mut().filter(|e| !e.dir) {
            let blob = new_blob_name(&data_dir)?;
            let rel = e.rel();
            progress(Progress { done_bytes: done, total_bytes: total, current: rel.clone() });
            let src = fsx::open_read_exclusive_writes(&e.full(&root)).map_err(|err| match err.kind() {
                io::ErrorKind::NotFound => Error::Io(err),
                _ => Error::Refused(open_failure_message(&rel, &err)),
            })?;
            let mut out = OpenOptions::new().write(true).create_new(true).open(data_dir.join(&blob))?;
            let n = crypto::encrypt_stream(&data_key, blob.as_bytes(), BufReader::new(src), &mut out, |k| {
                done += k as u64;
                progress(Progress { done_bytes: done, total_bytes: total, current: rel.clone() });
                if cancel.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
            })?;
            out.sync_all()?;
            e.size = n;
            e.blob = Some(blob);
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }

        let manifest = Manifest { format: FORMAT_VERSION, entries: entries.clone() };
        let json = Zeroizing::new(serde_json::to_vec(&manifest).map_err(io::Error::other)?);
        let blob = crypto::encrypt_bytes(&data_key, MANIFEST_AAD, &json)?;
        let mut f = File::create(data_dir.join(MANIFEST_NAME))?;
        f.write_all(&blob)?;
        f.sync_all()?;
        drop(f);

        let file_count = entries.iter().filter(|e| !e.dir).count() as u64;
        let total_size = entries.iter().filter(|e| !e.dir).map(|e| e.size).sum();
        let mut header = Header {
            format: FORMAT_VERSION,
            kdf: KdfHeader {
                algorithm: "argon2id".into(),
                params: KdfParams::current(),
                salt: String::new(),
            },
            cipher: "aes-256-gcm".into(),
            key_nonce: String::new(),
            wrapped_key: String::new(),
            total_size,
            file_count,
        };
        rewrap(&mut header, &data_key, password)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        // Commit point.
        write_header(&root, &header)?;
        Ok(header)
    })();

    if let Err(e) = committed {
        let _ = fs::remove_dir_all(&data_dir);
        let _ = fs::remove_file(&header_tmp);
        return Err(e);
    }

    let _ = fsx::mark_hidden_system(&data_dir);
    progress(Progress { done_bytes: total, total_bytes: total, current: String::new() });

    // Remove plaintext: files first, then directories deepest first.
    let mut failed: Vec<String> = Vec::new();
    for e in entries.iter().filter(|e| !e.dir) {
        let p = e.full(&root);
        let _ = fsx::clear_readonly(&p);
        if let Err(err) = fs::remove_file(&p) {
            if err.kind() != io::ErrorKind::NotFound {
                failed.push(e.rel());
            }
        }
    }
    for e in entries.iter().rev().filter(|e| e.dir) {
        let p = e.full(&root);
        let _ = fsx::clear_attrs(&p);
        if let Err(err) = fs::remove_dir(&p) {
            if err.kind() != io::ErrorKind::NotFound {
                failed.push(e.rel());
            }
        }
    }
    if let Some(first) = failed.first() {
        return Err(Error::Io(io::Error::other(format!(
            "The folder was locked, but {} unencrypted item(s) could not be removed (first: \"{first}\"). \
             They will be replaced when the folder is unlocked.",
            failed.len()
        ))));
    }
    Ok(())
}

/// Decrypts a locked folder with `password` and restores its contents.
///
/// A wrong password is reported before anything is changed. Every file is
/// decrypted and verified into a temporary file first; if any file fails
/// verification the temporaries are removed and `Err(Corrupt)` is returned
/// with the folder still locked.
///
/// Cancellation is honoured only during that first (decrypt + verify) phase,
/// which is the bulk of the work: temporaries are removed and `Err(Cancelled)`
/// is returned. Once renaming into place has begun, the operation always runs
/// to completion so the folder is never left half unlocked.
pub fn unlock(dir: &Path, password: &str, progress: &dyn Fn(Progress), cancel: &AtomicBool) -> Result<(), Error> {
    let header = read_header(dir)?;
    let key = open_key(&header, password)?;
    let root = fs::canonicalize(dir)?;
    let data_dir = root.join(DATA_DIR_NAME);
    let manifest = read_manifest(&data_dir, &key)?;
    validate_manifest(&manifest, &data_dir)?;

    let total: u64 = manifest.entries.iter().filter(|e| !e.dir).map(|e| e.size).sum();

    // Phase 1: create directories, decrypt + verify every file to a temp name.
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let mut parts: Vec<(PathBuf, &Entry)> = Vec::new();
    let phase1 = (|| -> Result<(), Error> {
        for e in manifest.entries.iter().filter(|e| e.dir) {
            let p = e.full(&root);
            match fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => {
                    return Err(Error::Refused(format!(
                        "\"{}\" exists and is not a folder; move it away and try again.",
                        e.rel()
                    )))
                }
                Err(_) => {
                    fs::create_dir(&p)?;
                    created_dirs.push(p);
                }
            }
        }
        let mut done = 0u64;
        progress(Progress { done_bytes: 0, total_bytes: total, current: String::new() });
        for e in manifest.entries.iter().filter(|e| !e.dir) {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let rel = e.rel();
            let dest = e.full(&root);
            if dest.is_dir() {
                return Err(Error::Refused(format!(
                    "\"{rel}\" exists as a folder; move it away and try again."
                )));
            }
            let blob = e.blob.as_deref().unwrap_or_default();
            let part = dest.with_file_name(format!(".{blob}{PART_SUFFIX}"));
            progress(Progress { done_bytes: done, total_bytes: total, current: rel.clone() });
            let src_path = data_dir.join(blob);
            let src = File::open(&src_path)?;
            let len = src.metadata()?.len();
            let mut out = File::create(&part)?;
            parts.push((part, e));
            let n = crypto::decrypt_stream(&key, blob.as_bytes(), BufReader::new(src), len, &mut out, |k| {
                done += k as u64;
                progress(Progress { done_bytes: done, total_bytes: total, current: rel.clone() });
                if cancel.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
            })
            .map_err(|err| match err {
                Error::Corrupt(_) => Error::Corrupt(format!("\"{rel}\" failed verification")),
                other => other,
            })?;
            if n != e.size {
                return Err(Error::Corrupt(format!("\"{rel}\" has the wrong size")));
            }
            out.sync_all()?;
        }
        Ok(())
    })();

    if let Err(e) = phase1 {
        for (part, _) in &parts {
            let _ = fs::remove_file(part);
        }
        for d in created_dirs.iter().rev() {
            let _ = fs::remove_dir(d);
        }
        return Err(e);
    }

    // Phase 2: rename into place. Not cancellable.
    for (i, (part, e)) in parts.iter().enumerate() {
        let dest = e.full(&root);
        if dest.exists() {
            let _ = fsx::clear_readonly(&dest);
        }
        if let Err(err) = fs::rename(part, &dest) {
            // Header and blobs are still intact, so unlocking again can finish.
            for (p, _) in &parts[i..] {
                let _ = fs::remove_file(p);
            }
            return Err(Error::Io(io::Error::new(
                err.kind(),
                format!("Could not restore \"{}\": {err}. Unlock again to finish.", e.rel()),
            )));
        }
    }
    for (_, e) in &parts {
        let p = e.full(&root);
        let _ = fsx::set_times(&p, e.modified, e.created);
        let _ = fsx::set_attrs(&p, e.attrs);
    }
    for e in manifest.entries.iter().rev().filter(|e| e.dir) {
        let p = e.full(&root);
        let _ = fsx::set_times(&p, e.modified, e.created);
        let _ = fsx::set_attrs(&p, e.attrs);
    }

    // Remove the vault: header first (folder now counts as unlocked), then data.
    let header_path = root.join(HEADER_NAME);
    let _ = fsx::clear_attrs(&header_path);
    fs::remove_file(&header_path)?;
    let _ = fsx::clear_attrs(&data_dir);
    let _ = fs::remove_dir_all(&data_dir);
    progress(Progress { done_bytes: total, total_bytes: total, current: String::new() });
    Ok(())
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

fn read_header(dir: &Path) -> Result<Header, Error> {
    let bytes = match fs::read(dir.join(HEADER_NAME)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Error::NotLocked),
        Err(e) => return Err(e.into()),
    };
    let h: Header =
        serde_json::from_slice(&bytes).map_err(|_| Error::Corrupt("the header can't be read".into()))?;
    if h.format != FORMAT_VERSION {
        return Err(Error::Corrupt(format!("unsupported format version {}", h.format)));
    }
    if h.kdf.algorithm != "argon2id" || h.cipher != "aes-256-gcm" {
        return Err(Error::Corrupt("unsupported algorithm".into()));
    }
    Ok(h)
}

/// Atomically writes the header (temp file, fsync, rename) and hides it.
fn write_header(root: &Path, header: &Header) -> Result<(), Error> {
    let json = serde_json::to_vec_pretty(header).map_err(io::Error::other)?;
    let tmp = root.join(HEADER_TMP_NAME);
    let dest = root.join(HEADER_NAME);
    if tmp.exists() {
        let _ = fsx::clear_attrs(&tmp);
    }
    let mut f = OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
    f.write_all(&json)?;
    f.sync_all()?;
    drop(f);
    if dest.exists() {
        // A hidden/system/readonly destination can make the replace fail.
        let _ = fsx::clear_attrs(&dest);
    }
    if let Err(e) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        if dest.exists() {
            let _ = fsx::mark_hidden_system(&dest);
        }
        return Err(e.into());
    }
    let _ = fsx::mark_hidden_system(&dest);
    Ok(())
}

fn open_key(header: &Header, password: &str) -> Result<Key, Error> {
    let bad = |what: &str| Error::Corrupt(format!("the header's {what} is invalid"));
    let salt = hex::decode(&header.kdf.salt).map_err(|_| bad("salt"))?;
    let nonce = hex::decode(&header.key_nonce).map_err(|_| bad("key nonce"))?;
    let wrapped = hex::decode(&header.wrapped_key).map_err(|_| bad("key"))?;
    if salt.len() < 8 {
        return Err(bad("salt"));
    }
    let kek = crypto::derive_kek(password, header.kdf.params, &salt)?;
    crypto::unwrap_key(&kek, &nonce, &wrapped).ok_or(Error::WrongPassword)
}

/// Wraps `key` under `password` with a fresh salt, nonce and current params.
fn rewrap(header: &mut Header, key: &Key, password: &str) -> Result<(), Error> {
    let mut salt = [0u8; crypto::SALT_LEN];
    crypto::random(&mut salt)?;
    let params = KdfParams::current();
    let kek = crypto::derive_kek(password, params, &salt)?;
    let (nonce, wrapped) = crypto::wrap_key(&kek, key)?;
    header.kdf.params = params;
    header.kdf.salt = hex::encode(salt);
    header.key_nonce = hex::encode(nonce);
    header.wrapped_key = hex::encode(wrapped);
    Ok(())
}

fn read_manifest(data_dir: &Path, key: &Key) -> Result<Manifest, Error> {
    let blob = match fs::read(data_dir.join(MANIFEST_NAME)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(Error::Corrupt("the file list is missing".into()))
        }
        Err(e) => return Err(e.into()),
    };
    let json = crypto::decrypt_bytes(key, MANIFEST_AAD, &blob)
        .map_err(|_| Error::Corrupt("the file list failed verification".into()))?;
    let m: Manifest =
        serde_json::from_slice(&json).map_err(|_| Error::Corrupt("the file list can't be read".into()))?;
    if m.format != FORMAT_VERSION {
        return Err(Error::Corrupt(format!("unsupported file list version {}", m.format)));
    }
    Ok(m)
}

fn valid_component(c: &str) -> bool {
    !c.is_empty()
        && c != "."
        && c != ".."
        && !c.chars().any(|ch| matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (ch as u32) < 32)
}

fn valid_blob_name(b: &str) -> bool {
    b.len() == 32 && b.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Defence in depth: the manifest is authenticated, but never let it address
/// anything outside the folder or the vault files themselves.
fn validate_manifest(m: &Manifest, data_dir: &Path) -> Result<(), Error> {
    let bad = |why: &str| Error::Corrupt(format!("the file list is invalid ({why})"));
    let mut seen_paths = HashSet::new();
    let mut seen_blobs = HashSet::new();
    let mut dirs: HashSet<&[String]> = HashSet::new();
    for e in &m.entries {
        if e.path.is_empty() || !e.path.iter().all(|c| valid_component(c)) {
            return Err(bad("bad path"));
        }
        let top = e.path[0].to_ascii_lowercase();
        if top == HEADER_NAME || top == DATA_DIR_NAME || top == HEADER_TMP_NAME {
            return Err(bad("reserved name"));
        }
        let lower: Vec<String> = e.path.iter().map(|c| c.to_lowercase()).collect();
        if !seen_paths.insert(lower) {
            return Err(bad("duplicate path"));
        }
        // Parents must be listed before children.
        if e.path.len() > 1 && !dirs.contains(&e.path[..e.path.len() - 1]) {
            return Err(bad("missing parent folder"));
        }
        if e.dir {
            if e.blob.is_some() {
                return Err(bad("folder with data"));
            }
            dirs.insert(&e.path[..]);
        } else {
            let Some(b) = e.blob.as_deref() else { return Err(bad("file without data")) };
            if !valid_blob_name(b) || !seen_blobs.insert(b) {
                return Err(bad("bad data name"));
            }
            if !data_dir.join(b).is_file() {
                return Err(Error::Corrupt(format!("the data of \"{}\" is missing", e.rel())));
            }
        }
    }
    Ok(())
}

fn new_blob_name(data_dir: &Path) -> io::Result<String> {
    loop {
        let mut b = [0u8; 16];
        crypto::random(&mut b)?;
        let name = hex::encode(b);
        if !data_dir.join(&name).exists() {
            return Ok(name);
        }
    }
}

fn open_failure_message(rel: &str, err: &io::Error) -> String {
    match err.raw_os_error() {
        Some(32) | Some(33) => format!("\"{rel}\" is open in another program. Close it and try again."),
        Some(5) => format!("Access to \"{rel}\" is denied."),
        _ => format!("\"{rel}\" can't be read: {err}"),
    }
}

/// Canonicalizes `dir` and refuses folders that must never be locked.
fn check_lockable(dir: &Path) -> Result<PathBuf, Error> {
    let root = fs::canonicalize(dir)?;
    let meta = fs::symlink_metadata(&root)?;
    if !meta.is_dir() {
        return Err(Error::Refused("Only folders can be locked.".into()));
    }
    if root.parent().is_none() {
        return Err(Error::Refused("A drive root can't be locked.".into()));
    }
    if fsx::attrs(&meta) & fsx::ATTR_REPARSE_POINT != 0 {
        return Err(Error::Refused("Links and junctions can't be locked.".into()));
    }
    let profile = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    if let Some(p) = profile.and_then(|p| fs::canonicalize(p).ok()) {
        if p.starts_with(&root) {
            return Err(Error::Refused("Your user profile folder can't be locked.".into()));
        }
    }
    for var in ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"] {
        if let Some(p) = std::env::var_os(var).and_then(|p| fs::canonicalize(p).ok()) {
            if root.starts_with(&p) || p.starts_with(&root) {
                return Err(Error::Refused("Windows and program folders can't be locked.".into()));
            }
        }
    }
    Ok(root)
}

/// Lists every file and directory below `root` (parents before children),
/// refusing links, nested locked folders and non-Unicode names.
fn scan(root: &Path) -> Result<Vec<Entry>, Error> {
    let mut out = Vec::new();
    scan_dir(root, &mut Vec::new(), &mut out)?;
    Ok(out)
}

fn scan_dir(dir: &Path, rel: &mut Vec<String>, out: &mut Vec<Entry>) -> Result<(), Error> {
    let mut items: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    items.sort_by_key(|d| d.file_name());
    for item in items {
        let os_name = item.file_name();
        let Some(name) = os_name.to_str().map(str::to_owned) else {
            return Err(Error::Refused(format!(
                "\"{}\" has a name that isn't supported.",
                os_name.to_string_lossy()
            )));
        };
        if rel.is_empty() && (name == HEADER_NAME || name == DATA_DIR_NAME || name == HEADER_TMP_NAME) {
            continue;
        }
        let path = item.path();
        let meta = fs::symlink_metadata(&path)?;
        let a = fsx::attrs(&meta);
        rel.push(name);
        let shown = rel.join("\\");
        if meta.file_type().is_symlink() || a & fsx::ATTR_REPARSE_POINT != 0 {
            return Err(Error::Refused(format!(
                "\"{shown}\" is a link or junction; folders containing links can't be locked."
            )));
        }
        let entry = Entry {
            path: rel.clone(),
            dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            blob: None,
            modified: meta.modified().ok().map(fsx::time_to_nanos),
            created: meta.created().ok().map(fsx::time_to_nanos),
            attrs: a & fsx::ATTR_KEEP,
        };
        if meta.is_dir() {
            if path.join(HEADER_NAME).exists() {
                return Err(Error::Refused(format!(
                    "\"{shown}\" is a locked folder; unlock it before locking this folder."
                )));
            }
            out.push(entry);
            scan_dir(&path, rel, out)?;
        } else {
            out.push(entry);
        }
        rel.pop();
    }
    Ok(())
}

//! Key derivation, key wrapping and the chunked (STREAM) file encryption.
//!
//! Blob layout (every encrypted file and the manifest):
//!
//! ```text
//! magic "EIOVBLB1" (8 bytes) | nonce prefix (7 random bytes) | chunk 0 | chunk 1 | ... | chunk n
//! ```
//!
//! Each chunk is up to 1 MiB of plaintext encrypted with AES-256-GCM, followed by
//! its 16-byte tag. The 12-byte nonce of chunk `i` is
//! `prefix (7) || i as u32 big-endian (4) || last flag (1)`, so reordering,
//! dropping or truncating chunks fails authentication. Every non-final chunk is
//! exactly 1 MiB + 16 bytes; the final chunk holds the rest (1 byte to 1 MiB),
//! or nothing but a tag for an empty file. The blob's name is passed as
//! associated data, so blobs can't be swapped between manifest entries.

use std::io::{self, Read, Write};

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::Error;

pub const KEY_LEN: usize = 32;
pub const SALT_LEN: usize = 16;
pub const KEY_NONCE_LEN: usize = 12;
pub const CHUNK: usize = 1 << 20;
const TAG_LEN: usize = 16;
const PREFIX_LEN: usize = 7;
const BLOB_MAGIC: &[u8; 8] = b"EIOVBLB1";
const BLOB_HEADER_LEN: u64 = (BLOB_MAGIC.len() + PREFIX_LEN) as u64;
const KEY_WRAP_AAD: &[u8] = b"eio-vault/data-key/v1";

pub type Key = Zeroizing<[u8; KEY_LEN]>;

/// Fills `buf` from the operating system's CSPRNG.
pub fn random(buf: &mut [u8]) -> io::Result<()> {
    getrandom::getrandom(buf)
        .map_err(|e| io::Error::other(format!("the system random number generator failed: {e}")))
}

pub fn random_key() -> io::Result<Key> {
    let mut k = Zeroizing::new([0u8; KEY_LEN]);
    random(&mut k[..])?;
    Ok(k)
}

/// Argon2id parameters, stored in the header so they can be raised later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Memory cost in KiB.
    pub m_kib: u32,
    /// Iterations.
    pub t: u32,
    /// Parallelism.
    pub p: u32,
}

impl KdfParams {
    /// Parameters used for newly written headers.
    pub fn current() -> Self {
        if cfg!(test) {
            // Tests only: keep Argon2 fast.
            KdfParams { m_kib: 256, t: 1, p: 1 }
        } else {
            KdfParams { m_kib: 64 * 1024, t: 3, p: 1 }
        }
    }
}

/// Derives the key-encryption key from the password with Argon2id.
pub fn derive_kek(password: &str, params: KdfParams, salt: &[u8]) -> Result<Key, Error> {
    // Bounds keep a tampered header from making us allocate absurd memory.
    if params.m_kib > 4 * 1024 * 1024 || params.t == 0 || params.t > 64 || params.p == 0 || params.p > 64 {
        return Err(Error::Corrupt("unsupported key-derivation parameters".into()));
    }
    let p = argon2::Params::new(params.m_kib, params.t, params.p, Some(KEY_LEN))
        .map_err(|e| Error::Corrupt(format!("invalid key-derivation parameters ({e})")))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, p);
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    a.hash_password_into(password.as_bytes(), salt, &mut out[..])
        .map_err(|e| Error::Corrupt(format!("key derivation failed ({e})")))?;
    Ok(out)
}

fn cipher(key: &[u8; KEY_LEN]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
}

/// Encrypts the data key under the KEK. Returns (nonce, ciphertext||tag).
pub fn wrap_key(kek: &Key, data_key: &Key) -> io::Result<([u8; KEY_NONCE_LEN], Vec<u8>)> {
    let mut nonce = [0u8; KEY_NONCE_LEN];
    random(&mut nonce)?;
    let mut buf = data_key.to_vec();
    let tag = cipher(kek)
        .encrypt_in_place_detached(Nonce::from_slice(&nonce), KEY_WRAP_AAD, &mut buf)
        .map_err(|_| io::Error::other("key wrapping failed"))?;
    buf.extend_from_slice(&tag);
    Ok((nonce, buf))
}

/// Decrypts the data key. `None` means the KEK (i.e. the password) is wrong
/// or the wrapped key was altered; the two are indistinguishable by design.
pub fn unwrap_key(kek: &Key, nonce: &[u8], wrapped: &[u8]) -> Option<Key> {
    if nonce.len() != KEY_NONCE_LEN || wrapped.len() != KEY_LEN + TAG_LEN {
        return None;
    }
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    out.copy_from_slice(&wrapped[..KEY_LEN]);
    let tag = Tag::from_slice(&wrapped[KEY_LEN..]);
    cipher(kek)
        .decrypt_in_place_detached(Nonce::from_slice(nonce), KEY_WRAP_AAD, &mut out[..], tag)
        .ok()?;
    Some(out)
}

fn chunk_nonce(prefix: &[u8; PREFIX_LEN], counter: u32, last: bool) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..PREFIX_LEN].copy_from_slice(prefix);
    n[PREFIX_LEN..PREFIX_LEN + 4].copy_from_slice(&counter.to_be_bytes());
    n[11] = last as u8;
    n
}

/// Reads until `buf` is full or EOF; returns the number of bytes read.
fn read_full<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Encrypts `r` into `w` as a blob. `on_chunk` is called with the number of
/// plaintext bytes after every chunk and may abort (e.g. with `Cancelled`).
/// Returns the number of plaintext bytes.
pub fn encrypt_stream<R: Read, W: Write>(
    key: &Key,
    aad: &[u8],
    mut r: R,
    mut w: W,
    mut on_chunk: impl FnMut(usize) -> Result<(), Error>,
) -> Result<u64, Error> {
    let c = cipher(key);
    let mut prefix = [0u8; PREFIX_LEN];
    random(&mut prefix)?;
    w.write_all(BLOB_MAGIC)?;
    w.write_all(&prefix)?;

    let mut cur = Zeroizing::new(vec![0u8; CHUNK + TAG_LEN]);
    let mut next = Zeroizing::new(vec![0u8; CHUNK + TAG_LEN]);
    let mut cur_len = read_full(&mut r, &mut cur[..CHUNK])?;
    let mut counter: u32 = 0;
    let mut total: u64 = 0;
    loop {
        // Look ahead one chunk to learn whether this one is the last.
        let (next_len, last) = if cur_len < CHUNK {
            (0, true)
        } else {
            let n = read_full(&mut r, &mut next[..CHUNK])?;
            (n, n == 0)
        };
        let nonce = chunk_nonce(&prefix, counter, last);
        let tag = c
            .encrypt_in_place_detached(Nonce::from_slice(&nonce), aad, &mut cur[..cur_len])
            .map_err(|_| io::Error::other("encryption failed"))?;
        cur[cur_len..cur_len + TAG_LEN].copy_from_slice(&tag);
        w.write_all(&cur[..cur_len + TAG_LEN])?;
        total += cur_len as u64;
        on_chunk(cur_len)?;
        if last {
            break;
        }
        std::mem::swap(&mut cur, &mut next);
        cur_len = next_len;
        counter = counter
            .checked_add(1)
            .ok_or_else(|| io::Error::other("file too large to encrypt"))?;
    }
    w.flush()?;
    Ok(total)
}

/// Decrypts a blob of `len` bytes from `r` into `w`, verifying every chunk.
/// Authentication failures and malformed blobs return `Error::Corrupt`.
/// Plaintext of a failing chunk is never written.
pub fn decrypt_stream<R: Read, W: Write>(
    key: &Key,
    aad: &[u8],
    mut r: R,
    len: u64,
    mut w: W,
    mut on_chunk: impl FnMut(usize) -> Result<(), Error>,
) -> Result<u64, Error> {
    let bad = || Error::Corrupt("data failed verification".into());
    if len < BLOB_HEADER_LEN + TAG_LEN as u64 {
        return Err(bad());
    }
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic)?;
    if &magic != BLOB_MAGIC {
        return Err(bad());
    }
    let mut prefix = [0u8; PREFIX_LEN];
    r.read_exact(&mut prefix)?;

    let c = cipher(key);
    let mut buf = Zeroizing::new(vec![0u8; CHUNK + TAG_LEN]);
    let mut remaining = len - BLOB_HEADER_LEN;
    let mut counter: u32 = 0;
    let mut total: u64 = 0;
    loop {
        let n = remaining.min((CHUNK + TAG_LEN) as u64) as usize;
        if n < TAG_LEN {
            return Err(bad());
        }
        let got = read_full(&mut r, &mut buf[..n])?;
        if got != n {
            return Err(bad());
        }
        let last = n as u64 == remaining;
        let nonce = chunk_nonce(&prefix, counter, last);
        let (data, tag) = buf[..n].split_at_mut(n - TAG_LEN);
        c.decrypt_in_place_detached(Nonce::from_slice(&nonce), aad, data, Tag::from_slice(tag))
            .map_err(|_| bad())?;
        w.write_all(data)?;
        total += data.len() as u64;
        on_chunk(data.len())?;
        remaining -= n as u64;
        if last {
            break;
        }
        counter = counter.checked_add(1).ok_or_else(bad)?;
    }
    w.flush()?;
    Ok(total)
}

/// Encrypts a small in-memory buffer (the manifest) as a blob.
pub fn encrypt_bytes(key: &Key, aad: &[u8], data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(data.len() + 64);
    encrypt_stream(key, aad, data, &mut out, |_| Ok(()))?;
    Ok(out)
}

/// Decrypts a blob produced by [`encrypt_bytes`].
pub fn decrypt_bytes(key: &Key, aad: &[u8], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    let mut out = Zeroizing::new(Vec::with_capacity(blob.len()));
    decrypt_stream(key, aad, blob, blob.len() as u64, &mut *out, |_| Ok(()))?;
    Ok(out)
}

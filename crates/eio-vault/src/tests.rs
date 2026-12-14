use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

/// relative path -> (is_dir, contents, modified nanos, readonly)
type Snapshot = BTreeMap<String, (bool, Vec<u8>, Option<i64>, bool)>;

fn snapshot(root: &Path) -> Snapshot {
    fn walk(dir: &Path, prefix: &str, out: &mut Snapshot) {
        for item in fs::read_dir(dir).unwrap() {
            let item = item.unwrap();
            let name = item.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name } else { format!("{prefix}\\{name}") };
            let meta = fs::metadata(item.path()).unwrap();
            let readonly = meta.permissions().readonly();
            if meta.is_dir() {
                out.insert(rel.clone(), (true, Vec::new(), None, readonly));
                walk(&item.path(), &rel, out);
            } else {
                let m = meta.modified().ok().map(fsx::time_to_nanos);
                out.insert(rel, (false, fs::read(item.path()).unwrap(), m, readonly));
            }
        }
    }
    let mut out = Snapshot::new();
    walk(root, "", &mut out);
    out
}

fn big_data(n: usize) -> Vec<u8> {
    let mut x: u32 = 0x1234_5678;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

/// Builds the test tree inside a fresh temp dir; returns (tempdir, folder).
fn make_tree() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().join("Secret");
    fs::create_dir_all(d.join("a").join("b").join("c")).unwrap();
    fs::create_dir_all(d.join("empty")).unwrap();
    fs::create_dir_all(d.join("საქაღალდე")).unwrap();
    fs::write(d.join("hello.txt"), b"hello world").unwrap();
    fs::write(d.join("zero.bin"), b"").unwrap();
    fs::write(d.join("a").join("b").join("c").join("deep.txt"), b"deep").unwrap();
    fs::write(d.join("a").join("big.bin"), big_data(3 * 1024 * 1024 + 512 * 1024)).unwrap();
    fs::write(d.join("a").join("exact.bin"), big_data(crypto::CHUNK)).unwrap();
    fs::write(d.join("ფაილი.txt"), "გამარჯობა".as_bytes()).unwrap();
    fs::write(d.join("საქაღალდე").join("შიგნით.txt"), b"inside").unwrap();
    let ro = d.join("readonly.txt");
    fs::write(&ro, b"do not touch").unwrap();
    let mut p = fs::metadata(&ro).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&ro, p).unwrap();
    (tmp, d)
}

/// Clears readonly flags so the temp dir can be removed.
fn cleanup(d: &Path) {
    if d.join("readonly.txt").exists() {
        let _ = fsx::clear_readonly(&d.join("readonly.txt"));
    }
}

fn no_progress(_: Progress) {}

fn data_blobs(d: &Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(d.join(DATA_DIR_NAME))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap() != MANIFEST_NAME)
        .collect()
}

#[test]
fn round_trip() {
    let (_tmp, d) = make_tree();
    let before = snapshot(&d);
    let never = AtomicBool::new(false);

    assert!(!is_locked(&d));
    assert_eq!(locked_count(&d), None);
    lock(&d, "pässwörd", &no_progress, &never).unwrap();
    assert!(is_locked(&d));

    // Only the vault files remain; no plaintext names on disk.
    let mut left: Vec<String> =
        fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec![HEADER_NAME.to_string(), DATA_DIR_NAME.to_string()]);
    let files = before.values().filter(|v| !v.0).count() as u64;
    let bytes: u64 = before.values().filter(|v| !v.0).map(|v| v.1.len() as u64).sum();
    assert_eq!(locked_count(&d), Some(files));
    assert_eq!(locked_size(&d), Some(bytes));
    assert_eq!(data_blobs(&d).len() as u64, files);
    assert!(matches!(lock(&d, "x", &no_progress, &never), Err(Error::AlreadyLocked)));

    let last = std::cell::Cell::new(0u64);
    let prog = |p: Progress| {
        assert!(p.done_bytes <= p.total_bytes);
        last.set(p.done_bytes);
    };
    unlock(&d, "pässwörd", &prog, &never).unwrap();
    assert_eq!(last.get(), bytes);
    assert!(!is_locked(&d));
    assert!(!d.join(DATA_DIR_NAME).exists());
    assert_eq!(snapshot(&d), before);
    assert!(matches!(unlock(&d, "pässwörd", &no_progress, &never), Err(Error::NotLocked)));
    cleanup(&d);
}

#[test]
fn wrong_password_changes_nothing() {
    let (_tmp, d) = make_tree();
    let never = AtomicBool::new(false);
    lock(&d, "right", &no_progress, &never).unwrap();
    let locked = snapshot(&d);

    assert!(matches!(check_password(&d, "wrong"), Err(Error::WrongPassword)));
    check_password(&d, "right").unwrap();
    assert!(matches!(unlock(&d, "wrong", &no_progress, &never), Err(Error::WrongPassword)));
    assert!(matches!(change_password(&d, "wrong", "new"), Err(Error::WrongPassword)));
    assert_eq!(snapshot(&d), locked);
    assert!(is_locked(&d));

    unlock(&d, "right", &no_progress, &never).unwrap();
    cleanup(&d);
}

#[test]
fn change_password_then_unlock() {
    let (_tmp, d) = make_tree();
    let before = snapshot(&d);
    let never = AtomicBool::new(false);
    lock(&d, "old", &no_progress, &never).unwrap();
    change_password(&d, "old", "new").unwrap();
    assert!(is_locked(&d));
    assert!(matches!(check_password(&d, "old"), Err(Error::WrongPassword)));
    check_password(&d, "new").unwrap();
    assert_eq!(locked_count(&d), Some(before.values().filter(|v| !v.0).count() as u64));
    unlock(&d, "new", &no_progress, &never).unwrap();
    assert_eq!(snapshot(&d), before);
    cleanup(&d);
}

#[test]
fn tampered_blob_is_corrupt_and_nothing_restored() {
    let (_tmp, d) = make_tree();
    let never = AtomicBool::new(false);
    lock(&d, "pw", &no_progress, &never).unwrap();
    let locked = snapshot(&d);

    // Flip a byte in the middle of the largest blob.
    let mut blobs = data_blobs(&d);
    blobs.sort_by_key(|p| fs::metadata(p).unwrap().len());
    let victim = blobs.last().unwrap().clone();
    let mut bytes = fs::read(&victim).unwrap();
    let i = bytes.len() / 2;
    bytes[i] ^= 0x40;
    fs::write(&victim, &bytes).unwrap();
    let tampered = snapshot(&d);
    assert_ne!(tampered, locked);

    assert!(matches!(unlock(&d, "pw", &no_progress, &never), Err(Error::Corrupt(_))));
    assert_eq!(snapshot(&d), tampered, "a failed unlock must leave the folder as it was");
    assert!(is_locked(&d));

    // Truncating a blob at a chunk boundary is detected too.
    bytes[i] ^= 0x40;
    let chunk_end = 8 + 7 + crypto::CHUNK + 16;
    fs::write(&victim, &bytes[..chunk_end]).unwrap();
    assert!(matches!(unlock(&d, "pw", &no_progress, &never), Err(Error::Corrupt(_))));
    assert!(is_locked(&d));
}

#[test]
fn cancel_during_lock_leaves_folder_as_before() {
    let (_tmp, d) = make_tree();
    let before = snapshot(&d);
    let cancel = AtomicBool::new(false);
    let prog = |p: Progress| {
        if p.done_bytes > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    assert!(matches!(lock(&d, "pw", &prog, &cancel), Err(Error::Cancelled)));
    assert!(!is_locked(&d));
    assert!(!d.join(DATA_DIR_NAME).exists());
    assert_eq!(snapshot(&d), before);

    // And locking afterwards still works.
    let never = AtomicBool::new(false);
    lock(&d, "pw", &no_progress, &never).unwrap();
    unlock(&d, "pw", &no_progress, &never).unwrap();
    assert_eq!(snapshot(&d), before);
    cleanup(&d);
}

#[test]
fn cancel_during_unlock_leaves_folder_locked() {
    let (_tmp, d) = make_tree();
    let before = snapshot(&d);
    let never = AtomicBool::new(false);
    lock(&d, "pw", &no_progress, &never).unwrap();
    let locked = snapshot(&d);
    let cancel = AtomicBool::new(false);
    let prog = |p: Progress| {
        if p.done_bytes > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    assert!(matches!(unlock(&d, "pw", &prog, &cancel), Err(Error::Cancelled)));
    assert_eq!(snapshot(&d), locked);
    unlock(&d, "pw", &no_progress, &never).unwrap();
    assert_eq!(snapshot(&d), before);
    cleanup(&d);
}

#[test]
fn leftover_data_dir_is_cleaned_and_ignored() {
    let (_tmp, d) = make_tree();
    let before = snapshot(&d);
    fs::create_dir(d.join(DATA_DIR_NAME)).unwrap();
    fs::write(d.join(DATA_DIR_NAME).join("junk"), b"junk").unwrap();
    let never = AtomicBool::new(false);
    lock(&d, "pw", &no_progress, &never).unwrap();
    unlock(&d, "pw", &no_progress, &never).unwrap();
    assert_eq!(snapshot(&d), before);
    cleanup(&d);
}

#[test]
fn refuses_nested_locked_folder_and_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let outer = tmp.path().join("outer");
    let inner = outer.join("inner");
    fs::create_dir_all(&inner).unwrap();
    fs::write(inner.join("x.txt"), b"x").unwrap();
    let never = AtomicBool::new(false);
    lock(&inner, "pw", &no_progress, &never).unwrap();
    assert!(matches!(lock(&outer, "pw", &no_progress, &never), Err(Error::Refused(_))));
    assert!(!is_locked(&outer));

    let root = Path::new(if cfg!(windows) { "C:\\" } else { "/" });
    assert!(matches!(lock(root, "pw", &no_progress, &never), Err(Error::Refused(_))));
    if let Some(p) = std::env::var_os("USERPROFILE") {
        assert!(matches!(lock(Path::new(&p), "pw", &no_progress, &never), Err(Error::Refused(_))));
    }
    if let Some(p) = std::env::var_os("SystemRoot") {
        assert!(matches!(lock(Path::new(&p), "pw", &no_progress, &never), Err(Error::Refused(_))));
    }
    assert!(matches!(lock(&outer, "", &no_progress, &never), Err(Error::Refused(_))));
}

#[cfg(windows)]
#[test]
fn refuses_open_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_tmp, d) = make_tree();
    let before = snapshot(&d);
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(d.join("hello.txt")).unwrap();
    let never = AtomicBool::new(false);
    match lock(&d, "pw", &no_progress, &never) {
        Err(Error::Refused(msg)) => assert!(msg.contains("hello.txt"), "{msg}"),
        other => panic!("expected Refused, got {other:?}"),
    }
    drop(held);
    assert_eq!(snapshot(&d), before);
    assert!(!is_locked(&d));
    cleanup(&d);
}

#[test]
fn stream_round_trip_sizes() {
    let key = crypto::random_key().unwrap();
    for n in [0, 1, crypto::CHUNK - 1, crypto::CHUNK, crypto::CHUNK + 1, 2 * crypto::CHUNK] {
        let data = big_data(n);
        let blob = crypto::encrypt_bytes(&key, b"aad", &data).unwrap();
        assert_eq!(&crypto::decrypt_bytes(&key, b"aad", &blob).unwrap()[..], &data[..]);
        assert!(crypto::decrypt_bytes(&key, b"other", &blob).is_err());
    }
}

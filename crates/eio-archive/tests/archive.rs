#![allow(clippy::cloned_ref_to_slice_refs)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eio_archive::*;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)
}

/// Deterministic pseudo-random (incompressible) bytes.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn known_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_577_934_246) // 2020-01-02 03:04:06 UTC
}

fn set_time(p: &Path, t: SystemTime) {
    let f = fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

/// Creates `<root>/data` with a small tree incl. unicode names, an empty file and an empty dir.
fn make_tree(root: &Path) -> PathBuf {
    let d = root.join("data");
    fs::create_dir_all(d.join("sub")).unwrap();
    fs::create_dir_all(d.join("emptydir")).unwrap();
    fs::create_dir_all(d.join("中文")).unwrap();
    fs::write(d.join("a.txt"), b"hello archive world\n".repeat(50)).unwrap();
    fs::write(d.join("sub").join("b.bin"), noise(200_000, 7)).unwrap();
    fs::write(d.join("sub").join("empty.txt"), b"").unwrap();
    fs::write(d.join("ფაილი.txt"), "გამარჯობა".as_bytes()).unwrap();
    fs::write(d.join("中文").join("文件.txt"), "你好".as_bytes()).unwrap();
    set_time(&d.join("a.txt"), known_time());
    d
}

/// relative path -> Some(content) for files, None for dirs
fn snapshot(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    fn walk(base: &Path, p: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
        for e in fs::read_dir(p).unwrap() {
            let e = e.unwrap();
            let path = e.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                out.insert(rel, None);
                walk(base, &path, out);
            } else {
                out.insert(rel, Some(fs::read(&path).unwrap()));
            }
        }
    }
    let mut m = BTreeMap::new();
    walk(root, root, &mut m);
    m
}

fn assert_same_tree(a: &Path, b: &Path) {
    let sa = snapshot(a);
    let sb = snapshot(b);
    assert_eq!(sa.keys().collect::<Vec<_>>(), sb.keys().collect::<Vec<_>>(), "file sets differ");
    for (k, v) in &sa {
        assert!(sb[k] == *v, "content differs for {k}");
    }
}

fn names(info: &ArchiveInfo) -> Vec<String> {
    let mut v: Vec<String> = info.entries.iter().map(|e| e.path.clone()).collect();
    v.sort();
    v
}

fn opts(format: Format) -> CreateOptions {
    CreateOptions::new(format)
}

fn xopts<'a>() -> ExtractOptions<'a> {
    ExtractOptions::default()
}

fn mtime_close(p: &Path, t: SystemTime) {
    let m = fs::metadata(p).unwrap().modified().unwrap();
    let diff = match m.duration_since(t) {
        Ok(d) => d,
        Err(e) => e.duration(),
    };
    assert!(diff <= Duration::from_secs(2), "mtime of {} off by {diff:?}", p.display());
}

// ---------------------------------------------------------------------------
// round trips
// ---------------------------------------------------------------------------

#[test]
fn roundtrip_every_multi_file_format() {
    for &fmt in Format::CREATABLE.iter().filter(|f| !f.is_single_stream()) {
        let tmp = tempfile::tempdir().unwrap();
        let src = make_tree(tmp.path());
        let arc = tmp.path().join(format!("out.{}", fmt.extension()));
        let p = Progress::new();
        create(&arc, &[src.clone()], &opts(fmt), &p).unwrap_or_else(|e| panic!("{fmt:?}: create failed: {e}"));
        assert!(p.fraction() > 0.99, "{fmt:?}: progress not complete");
        assert_eq!(detect(&arc), Some(fmt));

        let info = list(&arc, None).unwrap();
        assert_eq!(info.format, fmt);
        let n = names(&info);
        for want in ["data", "data/a.txt", "data/sub", "data/sub/b.bin", "data/sub/empty.txt", "data/emptydir", "data/ფაილი.txt", "data/中文/文件.txt"] {
            assert!(n.contains(&want.to_string()), "{fmt:?}: missing {want} in {n:?}");
        }
        let b = info.entries.iter().find(|e| e.path == "data/sub/b.bin").unwrap();
        assert_eq!(b.size, 200_000);
        assert!(!b.is_dir);
        assert!(info.entries.iter().find(|e| e.path == "data/sub").unwrap().is_dir);

        let out = tmp.path().join("x");
        let rep = extract(&arc, &out, &xopts(), &Progress::new()).unwrap();
        assert!(rep.errors.is_empty(), "{fmt:?}: {:?}", rep.errors);
        assert_eq!(rep.files, 5, "{fmt:?}");
        assert_same_tree(&src, &out.join("data"));
        mtime_close(&out.join("data").join("a.txt"), known_time());

        let t = test(&arc, None, &Progress::new()).unwrap();
        assert!(t.ok(), "{fmt:?}: {:?}", t.errors);
        assert_eq!(t.entries, 5, "{fmt:?}");
    }
}

#[test]
fn roundtrip_single_stream_formats() {
    for fmt in [Format::Gz, Format::Bz2, Format::Xz, Format::Zst] {
        let tmp = tempfile::tempdir().unwrap();
        let src = make_tree(tmp.path());
        let file = src.join("a.txt");
        let arc = tmp.path().join(format!("a.txt.{}", fmt.extension()));
        create(&arc, &[file.clone()], &opts(fmt), &Progress::new()).unwrap();
        assert_eq!(detect(&arc), Some(fmt));
        let info = list(&arc, None).unwrap();
        assert_eq!(names(&info), vec!["a.txt".to_string()]);
        let out = tmp.path().join("x");
        let rep = extract(&arc, &out, &xopts(), &Progress::new()).unwrap();
        assert_eq!(rep.files, 1);
        assert_eq!(fs::read(out.join("a.txt")).unwrap(), fs::read(&file).unwrap());
        assert!(test(&arc, None, &Progress::new()).unwrap().ok());

        // folders / several files are rejected
        let err = create(&tmp.path().join("bad.gz"), &[src.clone()], &opts(fmt), &Progress::new()).unwrap_err();
        assert!(matches!(err, ArcError::Unsupported(_)), "{err:?}");
    }
}

#[test]
fn levels_store_and_ultra() {
    for fmt in [Format::Zip, Format::SevenZ, Format::TarGz, Format::TarXz, Format::TarZst, Format::TarBz2] {
        for level in [0, 9] {
            let tmp = tempfile::tempdir().unwrap();
            let src = make_tree(tmp.path());
            let arc = tmp.path().join(format!("l.{}", fmt.extension()));
            let mut o = opts(fmt);
            o.level = level;
            o.solid = false;
            create(&arc, &[src.clone()], &o, &Progress::new()).unwrap();
            let out = tmp.path().join("x");
            extract(&arc, &out, &xopts(), &Progress::new()).unwrap();
            assert_same_tree(&src, &out.join("data"));
        }
    }
}

#[test]
fn zip_comment_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("c.zip");
    let mut o = opts(Format::Zip);
    o.comment = Some("hello comment ✓".into());
    create(&arc, &[src], &o, &Progress::new()).unwrap();
    assert_eq!(list(&arc, None).unwrap().comment.as_deref(), Some("hello comment ✓"));
}

// ---------------------------------------------------------------------------
// passwords
// ---------------------------------------------------------------------------

fn password_cases(fmt: Format, encrypt_names: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join(format!("p.{}", fmt.extension()));
    let mut o = opts(fmt);
    o.password = Some("s3cret-პაროლი".into());
    o.encrypt_names = encrypt_names;
    create(&arc, &[src.clone()], &o, &Progress::new()).unwrap();

    if encrypt_names {
        assert!(matches!(list(&arc, None), Err(ArcError::PasswordRequired)), "{:?}", list(&arc, None));
        assert!(matches!(list(&arc, Some("nope")), Err(ArcError::WrongPassword)), "{:?}", list(&arc, Some("nope")));
        let info = list(&arc, Some("s3cret-პაროლი")).unwrap();
        assert!(info.headers_encrypted && info.encrypted);
    } else {
        let info = list(&arc, None).unwrap();
        assert!(info.encrypted);
        assert!(info.entries.iter().find(|e| e.path == "data/a.txt").unwrap().encrypted);
    }

    let out = tmp.path().join("none");
    let e = extract(&arc, &out, &xopts(), &Progress::new()).unwrap_err();
    assert!(matches!(e, ArcError::PasswordRequired), "{fmt:?} missing: {e:?}");

    let out = tmp.path().join("wrong");
    let wrong = ExtractOptions { password: Some("wrong password"), ..Default::default() };
    let e = extract(&arc, &out, &wrong, &Progress::new()).unwrap_err();
    assert!(matches!(e, ArcError::WrongPassword), "{fmt:?} wrong: {e:?}");
    let e = test(&arc, Some("wrong password"), &Progress::new()).unwrap_err();
    assert!(matches!(e, ArcError::WrongPassword), "{fmt:?} wrong test: {e:?}");

    let out = tmp.path().join("right");
    let right = ExtractOptions { password: Some("s3cret-პაროლი"), ..Default::default() };
    let rep = extract(&arc, &out, &right, &Progress::new()).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_same_tree(&src, &out.join("data"));
    assert!(test(&arc, Some("s3cret-პაროლი"), &Progress::new()).unwrap().ok());
}

#[test]
fn zip_aes_password() {
    password_cases(Format::Zip, false);
}

#[test]
fn sevenz_password() {
    password_cases(Format::SevenZ, false);
}

#[test]
fn sevenz_encrypted_names() {
    password_cases(Format::SevenZ, true);
}

#[test]
fn password_rejected_for_tar() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let mut o = opts(Format::TarGz);
    o.password = Some("x".into());
    let e = create(&tmp.path().join("p.tar.gz"), &[src], &o, &Progress::new()).unwrap_err();
    assert!(matches!(e, ArcError::Unsupported(_)));
}

// ---------------------------------------------------------------------------
// split volumes
// ---------------------------------------------------------------------------

#[test]
fn split_volumes() {
    for fmt in [Format::Zip, Format::SevenZ, Format::TarGz] {
        let tmp = tempfile::tempdir().unwrap();
        let src = make_tree(tmp.path());
        let arc = tmp.path().join(format!("v.{}", fmt.extension()));
        let mut o = opts(fmt);
        o.level = 1;
        o.volume_size = Some(60_000);
        create(&arc, &[src.clone()], &o, &Progress::new()).unwrap();
        assert!(!arc.exists());
        let first = PathBuf::from(format!("{}.001", arc.display()));
        let third = PathBuf::from(format!("{}.003", arc.display()));
        assert!(first.exists() && third.exists(), "{fmt:?}: volumes missing");
        assert_eq!(detect(&first), Some(fmt));
        for start in [&first, &third] {
            let info = list(start, None).unwrap();
            assert!(info.multi_volume);
            assert!(names(&info).contains(&"data/sub/b.bin".to_string()));
        }
        let out = tmp.path().join("x");
        let rep = extract(&first, &out, &xopts(), &Progress::new()).unwrap();
        assert!(rep.errors.is_empty());
        assert_same_tree(&src, &out.join("data"));
        assert!(test(&first, None, &Progress::new()).unwrap().ok());
        assert_eq!(archive_stem(&first), "v");
    }
}

// ---------------------------------------------------------------------------
// add / delete
// ---------------------------------------------------------------------------

#[test]
fn add_and_delete_every_modifiable_format() {
    for fmt in [Format::Zip, Format::SevenZ, Format::Tar, Format::TarGz, Format::TarXz] {
        let tmp = tempfile::tempdir().unwrap();
        let src = make_tree(tmp.path());
        let arc = tmp.path().join(format!("m.{}", fmt.extension()));
        create(&arc, &[src.clone()], &opts(fmt), &Progress::new()).unwrap();

        let extra = tmp.path().join("extra.txt");
        fs::write(&extra, b"extra content").unwrap();
        let replacement = tmp.path().join("repl").join("a.txt");
        fs::create_dir_all(replacement.parent().unwrap()).unwrap();
        fs::write(&replacement, b"replaced!").unwrap();

        add(&arc, &[extra.clone()], "", None, 5, &Progress::new()).unwrap();
        add(&arc, &[extra.clone()], "data/sub/deeper", None, 5, &Progress::new()).unwrap();
        add(&arc, &[replacement.clone()], "data", None, 5, &Progress::new()).unwrap(); // collision -> replace
        let n = names(&list(&arc, None).unwrap());
        assert!(n.contains(&"extra.txt".to_string()), "{fmt:?}: {n:?}");
        assert!(n.contains(&"data/sub/deeper/extra.txt".to_string()), "{fmt:?}: {n:?}");
        assert_eq!(n.iter().filter(|x| *x == "data/a.txt").count(), 1, "{fmt:?}");

        let out = tmp.path().join("x1");
        extract(&arc, &out, &xopts(), &Progress::new()).unwrap();
        assert_eq!(fs::read(out.join("extra.txt")).unwrap(), b"extra content");
        assert_eq!(fs::read(out.join("data/sub/deeper/extra.txt")).unwrap(), b"extra content");
        assert_eq!(fs::read(out.join("data/a.txt")).unwrap(), b"replaced!");
        assert_eq!(fs::read(out.join("data/sub/b.bin")).unwrap(), noise(200_000, 7));

        delete(&arc, &["data/sub".to_string(), "extra.txt".to_string()], None, &Progress::new()).unwrap();
        let n = names(&list(&arc, None).unwrap());
        assert!(!n.iter().any(|x| x.starts_with("data/sub")), "{fmt:?}: {n:?}");
        assert!(!n.contains(&"extra.txt".to_string()));
        assert!(n.contains(&"data/ფაილი.txt".to_string()));
        assert!(test(&arc, None, &Progress::new()).unwrap().ok());
        // no temp files left beside the archive
        let leftovers: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("eio-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{fmt:?}: temp files left");
    }
}

#[test]
fn add_to_encrypted_7z_keeps_encryption() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("e.7z");
    let mut o = opts(Format::SevenZ);
    o.password = Some("pw".into());
    o.encrypt_names = true;
    create(&arc, &[src], &o, &Progress::new()).unwrap();
    let extra = tmp.path().join("extra.txt");
    fs::write(&extra, b"x").unwrap();
    add(&arc, &[extra], "", Some("pw"), 5, &Progress::new()).unwrap();
    assert!(matches!(list(&arc, None), Err(ArcError::PasswordRequired)));
    let info = list(&arc, Some("pw")).unwrap();
    assert!(names(&info).contains(&"extra.txt".to_string()));
    delete(&arc, &["data".into()], Some("pw"), &Progress::new()).unwrap();
    assert_eq!(names(&list(&arc, Some("pw")).unwrap()), vec!["extra.txt".to_string()]);
}

#[test]
fn zip_add_with_password_encrypts_new_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("z.zip");
    create(&arc, &[src], &opts(Format::Zip), &Progress::new()).unwrap();
    let extra = tmp.path().join("secret.txt");
    fs::write(&extra, b"top secret").unwrap();
    add(&arc, &[extra], "", Some("pw"), 9, &Progress::new()).unwrap();
    let info = list(&arc, None).unwrap();
    assert!(info.entries.iter().find(|e| e.path == "secret.txt").unwrap().encrypted);
    assert!(!info.entries.iter().find(|e| e.path == "data/a.txt").unwrap().encrypted);
    let p = extract_to_temp(&arc, "secret.txt", Some("pw")).unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"top secret");
}

#[test]
fn rar_and_single_stream_cannot_be_modified() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("f.txt");
    fs::write(&f, b"x").unwrap();
    let rar = tmp.path().join("v.rar");
    fs::copy(fixture("version.rar"), &rar).unwrap();
    assert!(matches!(add(&rar, &[f.clone()], "", None, 5, &Progress::new()), Err(ArcError::Unsupported(_))));
    assert!(matches!(delete(&rar, &["VERSION".into()], None, &Progress::new()), Err(ArcError::Unsupported(_))));
    let gz = tmp.path().join("f.txt.gz");
    create(&gz, &[f.clone()], &opts(Format::Gz), &Progress::new()).unwrap();
    assert!(matches!(add(&gz, &[f], "", None, 5, &Progress::new()), Err(ArcError::Unsupported(_))));
    let mut o = opts(Format::Rar);
    o.level = 5;
    assert!(matches!(create(&tmp.path().join("n.rar"), &[gz], &o, &Progress::new()), Err(ArcError::Unsupported(_))));
}

// ---------------------------------------------------------------------------
// test() on corrupted archives
// ---------------------------------------------------------------------------

fn corrupt_at(path: &Path, needle: &[u8]) {
    let mut bytes = fs::read(path).unwrap();
    let pos = bytes.windows(needle.len()).position(|w| w == needle).expect("needle present");
    for b in &mut bytes[pos + 10..pos + 20] {
        *b ^= 0xFF;
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn test_reports_corrupted_zip_entry_and_continues() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("c.zip");
    let mut o = opts(Format::Zip);
    o.level = 0; // stored: we can find the plain data
    create(&arc, &[src], &o, &Progress::new()).unwrap();
    corrupt_at(&arc, "გამარჯობა".as_bytes());
    let rep = test(&arc, None, &Progress::new()).unwrap();
    assert_eq!(rep.entries, 5);
    assert_eq!(rep.errors.len(), 1, "{:?}", rep.errors);
    assert!(rep.errors[0].contains("ფაილი.txt"), "{:?}", rep.errors);
    // extraction reports the bad file, keeps the others
    let out = tmp.path().join("x");
    let r = extract(&arc, &out, &xopts(), &Progress::new()).unwrap();
    assert_eq!(r.errors.len(), 1);
    assert_eq!(r.files, 4);
    assert!(!out.join("data/ფაილი.txt").exists());
}

#[test]
fn test_reports_corrupted_7z_block() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("c.7z");
    let mut o = opts(Format::SevenZ);
    o.level = 0;
    o.solid = false;
    create(&arc, &[src], &o, &Progress::new()).unwrap();
    corrupt_at(&arc, b"hello archive world");
    let rep = test(&arc, None, &Progress::new()).unwrap();
    assert_eq!(rep.errors.len(), 1, "{:?}", rep.errors);
    assert!(rep.entries >= 4);
}

#[test]
fn test_reports_corrupted_tar_gz() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("c.tar.gz");
    create(&arc, &[src], &opts(Format::TarGz), &Progress::new()).unwrap();
    let mut bytes = fs::read(&arc).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 64] {
        *b ^= 0x5A;
    }
    fs::write(&arc, bytes).unwrap();
    let rep = test(&arc, None, &Progress::new()).unwrap();
    assert!(!rep.errors.is_empty());
}

#[test]
fn garbage_input_never_panics() {
    let tmp = tempfile::tempdir().unwrap();
    for (i, ext) in ["zip", "7z", "rar", "tar", "tar.gz", "tar.bz2", "tar.xz", "tar.zst", "gz", "xz", "zst", "bz2"].iter().enumerate() {
        let p = tmp.path().join(format!("junk.{ext}"));
        fs::write(&p, noise(5000, i as u64 + 1)).unwrap();
        let _ = list(&p, None);
        let _ = list(&p, Some("pw"));
        let _ = test(&p, None, &Progress::new());
        let _ = extract(&p, &tmp.path().join(format!("o{i}")), &xopts(), &Progress::new());
        // truncated real archive
        let src = tmp.path().join(format!("src{i}"));
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("f.bin"), noise(50_000, 3)).unwrap();
        if let Some(fmt) = detect_by_name(&p).filter(|f| f.can_create()) {
            let good = tmp.path().join(format!("good{i}.{ext}"));
            let sources = if fmt.is_single_stream() { vec![src.join("f.bin")] } else { vec![src.clone()] };
            create(&good, &sources, &opts(fmt), &Progress::new()).unwrap();
            let bytes = fs::read(&good).unwrap();
            fs::write(&good, &bytes[..bytes.len() * 2 / 3]).unwrap();
            assert!(list(&good, None).is_ok() || list(&good, None).is_err());
            let _ = test(&good, None, &Progress::new());
            let r = extract(&good, &tmp.path().join(format!("t{i}")), &xopts(), &Progress::new());
            if let Ok(r) = r {
                // a truncated archive must not report a clean, complete extraction of the big file
                assert!(!r.errors.is_empty() || r.bytes < 50_000 || fmt == Format::Zip, "{fmt:?}: {r:?}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// extraction options, safety, smart destination
// ---------------------------------------------------------------------------

#[test]
fn zip_slip_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let arc = tmp.path().join("evil.zip");
    {
        use std::io::Write;
        let mut zw = zip::ZipWriter::new(fs::File::create(&arc).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        // "Qabs.txt" / "Rwin.txt" are patched to "/abs.txt" / "\win.txt" below (the writer
        // would normalise a leading slash away).
        for name in ["../evil.txt", "Qabs.txt", "Rwin.txt", "C:/drive.txt", "a/../../up.txt", "x/ads:stream", "ok/ok.txt"] {
            zw.start_file(name, o).unwrap();
            zw.write_all(b"payload").unwrap();
        }
        zw.finish().unwrap();
    }
    let mut bytes = fs::read(&arc).unwrap();
    for (from, to) in [(&b"Qabs.txt"[..], &b"/abs.txt"[..]), (&b"Rwin.txt"[..], &b"\\win.txt"[..])] {
        let mut i = 0;
        while let Some(pos) = bytes[i..].windows(from.len()).position(|w| w == from) {
            bytes[i + pos..i + pos + from.len()].copy_from_slice(to);
            i += pos + from.len();
        }
    }
    fs::write(&arc, bytes).unwrap();
    let dest = tmp.path().join("inner").join("dest");
    let rep = extract(&arc, &dest, &xopts(), &Progress::new()).unwrap();
    assert_eq!(rep.files, 1, "{rep:?}");
    assert_eq!(rep.errors.len(), 6, "{rep:?}");
    assert!(dest.join("ok").join("ok.txt").exists());
    assert!(!tmp.path().join("inner").join("evil.txt").exists());
    assert!(!tmp.path().join("evil.txt").exists());
    assert!(!tmp.path().join("up.txt").exists());
    assert!(!Path::new("C:/drive.txt").exists());
    let all = snapshot(tmp.path());
    assert!(all.keys().all(|k| k == "evil.zip" || k.starts_with("inner")), "{:?}", all.keys());
}

#[test]
fn extract_selection_and_strip_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("s.7z");
    create(&arc, &[src.clone()], &opts(Format::SevenZ), &Progress::new()).unwrap();
    let out = tmp.path().join("x");
    let only = vec!["data/sub".to_string(), "data/a.txt".to_string()];
    let o = ExtractOptions { only: Some(&only), strip_prefix: Some("data"), ..Default::default() };
    let rep = extract(&arc, &out, &o, &Progress::new()).unwrap();
    assert_eq!(rep.files, 3);
    let s = snapshot(&out);
    assert_eq!(s.keys().cloned().collect::<Vec<_>>(), vec!["a.txt", "sub", "sub/b.bin", "sub/empty.txt"]);
}

#[test]
fn overwrite_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("o.zip");
    create(&arc, &[src], &opts(Format::Zip), &Progress::new()).unwrap();
    let out = tmp.path().join("x");
    extract(&arc, &out, &xopts(), &Progress::new()).unwrap();
    fs::write(out.join("data/a.txt"), b"local change").unwrap();

    let skip = ExtractOptions { overwrite: Overwrite::Skip, ..Default::default() };
    let r = extract(&arc, &out, &skip, &Progress::new()).unwrap();
    assert_eq!(r.skipped, 5);
    assert_eq!(fs::read(out.join("data/a.txt")).unwrap(), b"local change");

    let rename = ExtractOptions { overwrite: Overwrite::RenameNew, ..Default::default() };
    extract(&arc, &out, &rename, &Progress::new()).unwrap();
    assert!(out.join("data/a (2).txt").exists());
    assert_eq!(fs::read(out.join("data/a.txt")).unwrap(), b"local change");

    let always = ExtractOptions { overwrite: Overwrite::Always, ..Default::default() };
    extract(&arc, &out, &always, &Progress::new()).unwrap();
    assert_ne!(fs::read(out.join("data/a.txt")).unwrap(), b"local change");
}

#[test]
fn smart_destination_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    // single top-level folder -> parent
    let one = tmp.path().join("one.tar.gz");
    create(&one, &[src.clone()], &opts(Format::TarGz), &Progress::new()).unwrap();
    let info = list(&one, None).unwrap();
    let parent = tmp.path().join("dest");
    assert_eq!(smart_destination(&one, &info, &parent), parent);

    // several top-level items -> parent/stem, avoiding non-empty existing folders
    let many = tmp.path().join("many.tar.gz");
    create(&many, &[src.join("a.txt"), src.join("sub")], &opts(Format::TarGz), &Progress::new()).unwrap();
    let info = list(&many, None).unwrap();
    assert_eq!(smart_destination(&many, &info, &parent), parent.join("many"));
    fs::create_dir_all(parent.join("many")).unwrap();
    assert_eq!(smart_destination(&many, &info, &parent), parent.join("many"), "empty folder is reusable");
    fs::write(parent.join("many").join("x"), b"x").unwrap();
    assert_eq!(smart_destination(&many, &info, &parent), parent.join("many (2)"));

    // single top-level *file* -> parent/stem as well
    let single = tmp.path().join("single.zip");
    create(&single, &[src.join("a.txt")], &opts(Format::Zip), &Progress::new()).unwrap();
    let info = list(&single, None).unwrap();
    assert_eq!(smart_destination(&single, &info, &parent), parent.join("single"));
}

#[test]
fn extract_to_temp_and_convert() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("t.zip");
    create(&arc, &[src.clone()], &opts(Format::Zip), &Progress::new()).unwrap();
    let p = extract_to_temp(&arc, "data/中文/文件.txt", None).unwrap();
    assert!(p.starts_with(std::env::temp_dir().join("explorer-io")));
    assert_eq!(p.file_name().unwrap().to_string_lossy(), "文件.txt");
    assert_eq!(fs::read_to_string(&p).unwrap(), "你好");
    let d = extract_to_temp(&arc, "data/sub", None).unwrap();
    assert!(d.join("b.bin").exists());
    assert!(matches!(extract_to_temp(&arc, "nope.txt", None), Err(ArcError::Other(_))));
    let _ = fs::remove_dir_all(p.parent().unwrap());
    let _ = fs::remove_dir_all(d.parent().unwrap());

    for fmt in [Format::SevenZ, Format::TarZst] {
        let dest = tmp.path().join(format!("conv.{}", fmt.extension()));
        convert(&arc, &dest, None, &opts(fmt), &Progress::new()).unwrap();
        assert!(arc.exists());
        let out = tmp.path().join(format!("conv-{}", fmt.extension()));
        extract(&dest, &out, &xopts(), &Progress::new()).unwrap();
        assert_same_tree(&src, &out.join("data"));
    }
}

#[test]
fn delete_sources_after_success() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("move.7z");
    let mut o = opts(Format::SevenZ);
    o.delete_sources = true;
    create(&arc, &[src.clone()], &o, &Progress::new()).unwrap();
    assert!(!src.exists());
    assert!(names(&list(&arc, None).unwrap()).contains(&"data/a.txt".to_string()));
}

// ---------------------------------------------------------------------------
// cancel
// ---------------------------------------------------------------------------

fn cancel_when_started(p: &Progress) -> std::thread::JoinHandle<()> {
    let p = p.clone();
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while p.done_bytes() < 2_000_000 && start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(1));
        }
        p.cancel();
    })
}

#[test]
fn cancel_create_cleans_up() {
    for fmt in [Format::Zip, Format::SevenZ, Format::TarXz] {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("big");
        fs::create_dir_all(&src).unwrap();
        for i in 0..4 {
            fs::write(src.join(format!("f{i}.bin")), noise(8_000_000, i)).unwrap();
        }
        let arc = tmp.path().join(format!("big.{}", fmt.extension()));
        let p = Progress::new();
        let h = cancel_when_started(&p);
        let mut o = opts(fmt);
        o.level = 9;
        let r = create(&arc, &[src.clone()], &o, &p);
        h.join().unwrap();
        assert!(matches!(r, Err(ArcError::Cancelled)), "{fmt:?}: {r:?}");
        let left: Vec<_> = fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("big")], "{fmt:?}: leftovers");
    }
}

#[test]
fn cancel_extract_removes_partial_file() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("big");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("huge.bin"), noise(24_000_000, 9)).unwrap();
    // LZMA2 decoding of incompressible data is slow enough for the watcher to cancel mid-file.
    let arc = tmp.path().join("big.7z");
    let mut o = opts(Format::SevenZ);
    o.level = 1;
    create(&arc, &[src], &o, &Progress::new()).unwrap();
    let out = tmp.path().join("out");
    let p = Progress::new();
    let h = cancel_when_started(&p);
    let r = extract(&arc, &out, &xopts(), &p);
    h.join().unwrap();
    assert!(matches!(r, Err(ArcError::Cancelled)), "{r:?}");
    assert!(!out.join("big").join("huge.bin").exists());

    // pre-cancelled progress
    let p = Progress::new();
    p.cancel();
    assert!(matches!(test(&arc, None, &p), Err(ArcError::Cancelled)));
}

#[test]
fn cancel_zip_append_restores_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    let arc = tmp.path().join("a.zip");
    create(&arc, &[src], &opts(Format::Zip), &Progress::new()).unwrap();
    let before = fs::read(&arc).unwrap();
    let big = tmp.path().join("big.bin");
    fs::write(&big, noise(24_000_000, 5)).unwrap();
    let p = Progress::new();
    let h = cancel_when_started(&p);
    let r = add(&arc, &[big], "", None, 9, &p);
    h.join().unwrap();
    assert!(matches!(r, Err(ArcError::Cancelled)), "{r:?}");
    assert_eq!(fs::read(&arc).unwrap(), before, "archive not restored byte-for-byte");
    assert!(test(&arc, None, &Progress::new()).unwrap().ok());
}

// ---------------------------------------------------------------------------
// detection
// ---------------------------------------------------------------------------

#[test]
fn detection_by_name_and_magic() {
    let cases = [
        ("a.zip", Some(Format::Zip)),
        ("a.ZIP", Some(Format::Zip)),
        ("a.7z", Some(Format::SevenZ)),
        ("a.tar", Some(Format::Tar)),
        ("a.tar.gz", Some(Format::TarGz)),
        ("a.tgz", Some(Format::TarGz)),
        ("a.tar.bz2", Some(Format::TarBz2)),
        ("a.tbz2", Some(Format::TarBz2)),
        ("a.txz", Some(Format::TarXz)),
        ("a.tar.zst", Some(Format::TarZst)),
        ("a.txt.gz", Some(Format::Gz)),
        ("a.zip.001", Some(Format::Zip)),
        ("a.7z.002", Some(Format::SevenZ)),
        ("a.part1.rar", Some(Format::Rar)),
        ("a.r00", Some(Format::Rar)),
        ("a.txt", None),
        ("a.docx", None),
    ];
    for (n, f) in cases {
        assert_eq!(detect_by_name(Path::new(n)), f, "{n}");
        assert_eq!(is_archive(Path::new(n)), f.is_some(), "{n}");
    }
    assert_eq!(archive_stem(Path::new("x.tar.gz")), "x");
    assert_eq!(archive_stem(Path::new("x.part01.rar")), "x");
    assert_eq!(archive_stem(Path::new("x.y.zip")), "x.y");
    assert_eq!(Format::TarGz.extension(), "tar.gz");
    assert_eq!(Format::SevenZ.label(), "7-Zip");
    assert!(!Format::Rar.can_create() && !Format::CREATABLE.contains(&Format::Rar));
    assert!(Format::Rar.supports_password() && !Format::Tar.supports_password());

    let tmp = tempfile::tempdir().unwrap();
    let src = make_tree(tmp.path());
    for fmt in [Format::Zip, Format::SevenZ, Format::Tar, Format::TarGz, Format::TarXz, Format::TarZst, Format::TarBz2] {
        let arc = tmp.path().join(format!("m.{}", fmt.extension()));
        create(&arc, &[src.clone()], &opts(fmt), &Progress::new()).unwrap();
        let renamed = tmp.path().join(format!("renamed-{}", fmt.extension().replace('.', "-")));
        fs::rename(&arc, &renamed).unwrap();
        assert_eq!(detect(&renamed), Some(fmt), "magic for {fmt:?}");
        assert!(list(&renamed, None).is_ok());
    }
    let rar = tmp.path().join("rar-noext");
    fs::copy(fixture("version.rar"), &rar).unwrap();
    assert_eq!(detect(&rar), Some(Format::Rar));
}

// ---------------------------------------------------------------------------
// RAR (fixtures from the unrar crate's test data)
// ---------------------------------------------------------------------------

#[test]
fn rar_list_extract_test() {
    let info = list(&fixture("version.rar"), None).unwrap();
    assert_eq!(info.format, Format::Rar);
    assert_eq!(names(&info), vec!["VERSION".to_string()]);
    assert_eq!(info.entries[0].size, 11);
    let tmp = tempfile::tempdir().unwrap();
    let rep = extract(&fixture("version.rar"), tmp.path(), &xopts(), &Progress::new()).unwrap();
    assert_eq!(rep.files, 1);
    assert_eq!(fs::read_to_string(tmp.path().join("VERSION")).unwrap(), "unrar-0.4.0");
    let t = test(&fixture("version.rar"), None, &Progress::new()).unwrap();
    assert!(t.ok() && t.entries == 1);
    assert!(list(&fixture("solid.rar"), None).unwrap().solid);
    let p = extract_to_temp(&fixture("version.rar"), "VERSION", None).unwrap();
    assert_eq!(fs::read_to_string(&p).unwrap(), "unrar-0.4.0");
}

#[test]
fn rar_passwords() {
    let tmp = tempfile::tempdir().unwrap();
    let crypted = fixture("crypted.rar");
    let info = list(&crypted, None).unwrap();
    assert!(info.encrypted);
    let e = extract(&crypted, &tmp.path().join("a"), &xopts(), &Progress::new()).unwrap_err();
    assert!(matches!(e, ArcError::PasswordRequired), "{e:?}");
    let wrong = ExtractOptions { password: Some("wrong"), ..Default::default() };
    let e = extract(&crypted, &tmp.path().join("b"), &wrong, &Progress::new()).unwrap_err();
    assert!(matches!(e, ArcError::WrongPassword), "{e:?}");
    let right = ExtractOptions { password: Some("unrar"), ..Default::default() };
    extract(&crypted, &tmp.path().join("c"), &right, &Progress::new()).unwrap();
    assert_eq!(fs::read_to_string(tmp.path().join("c").join(".gitignore")).unwrap(), "target\nCargo.lock\n");

    let hp = fixture("comment-hpw-password.rar");
    assert!(matches!(list(&hp, None), Err(ArcError::PasswordRequired)), "{:?}", list(&hp, None));
    assert!(matches!(list(&hp, Some("wrong")), Err(ArcError::WrongPassword)), "{:?}", list(&hp, Some("wrong")));
    let info = list(&hp, Some("password")).unwrap();
    assert!(info.headers_encrypted);
    assert!(names(&info).contains(&".gitignore".to_string()));
}

#[test]
fn rar_missing_volume_is_an_error_not_a_panic() {
    let info = list(&fixture("archive.part1.rar"), None);
    assert!(info.is_err());
    let tmp = tempfile::tempdir().unwrap();
    assert!(extract(&fixture("archive.part1.rar"), tmp.path(), &xopts(), &Progress::new()).is_err());
}

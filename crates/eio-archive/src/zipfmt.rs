//! ZIP support (zip crate): list, extract, test, create, in-place append, delete.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::SystemTime;

use zip::extra_fields::ExtraField;
use zip::read::ZipFile;
use zip::result::ZipError;
use zip::write::FullFileOptions;
use zip::{AesMode, CompressionMethod, DateTime, ZipArchive, ZipReadOptions, ZipWriter};

use crate::util::{
    copy_progress, drain, filetime_to_system, io_err, local_to_system, normalize, system_to_filetime,
    system_to_local, temp_beside, under, unix_to_system, CopyErr, EntryErr, Extractor, Plan, SrcItem, TempGuard,
    BUF_SIZE,
};
use crate::volume::{open_source, ReadSeek};
use crate::{ArcEntry, ArcError, ArchiveInfo, CreateOptions, Format, Progress, TestReport};

pub(crate) fn map_zip(e: ZipError) -> ArcError {
    match e {
        ZipError::Io(e) => io_err(e),
        ZipError::InvalidArchive(m) => ArcError::Corrupt(m.into_owned()),
        ZipError::UnsupportedArchive(m) if m == ZipError::PASSWORD_REQUIRED => ArcError::PasswordRequired,
        ZipError::UnsupportedArchive(m) => ArcError::Unsupported(m.to_string()),
        ZipError::InvalidPassword => ArcError::WrongPassword,
        ZipError::CompressionMethodNotSupported(id) => {
            ArcError::Unsupported(format!("ZIP compression method {id} is not supported"))
        }
        ZipError::FileNotFound => ArcError::Other("entry not found in archive".into()),
        other => ArcError::Other(other.to_string()),
    }
}

type Za = ZipArchive<Box<dyn ReadSeek>>;

fn open(path: &Path) -> Result<(Za, bool), ArcError> {
    let src = open_source(path)?;
    let za = ZipArchive::new(src.reader).map_err(map_zip)?;
    Ok((za, src.multi))
}

fn dos_dt(dt: DateTime) -> Option<SystemTime> {
    local_to_system((
        dt.year() as i64,
        dt.month() as u32,
        dt.day() as u32,
        dt.hour() as u32,
        dt.minute() as u32,
        dt.second() as u32,
    ))
}

fn file_mtime<R: Read>(f: &ZipFile<'_, R>) -> Option<SystemTime> {
    for ef in f.extra_data_fields() {
        match ef {
            ExtraField::Ntfs(n) => {
                if let Some(t) = filetime_to_system(n.mtime()) {
                    return Some(t);
                }
            }
            ExtraField::ExtendedTimestamp(ts) => {
                if let Some(m) = ts.mod_time() {
                    return unix_to_system(m as i64);
                }
            }
            _ => {}
        }
    }
    f.last_modified().and_then(dos_dt)
}

struct Meta {
    raw: String,
    is_dir: bool,
    is_symlink: bool,
    size: u64,
    packed: u64,
    encrypted: bool,
    crc: u32,
    modified: Option<SystemTime>,
}

fn meta(za: &Za, i: usize) -> Result<Meta, ArcError> {
    let f = za.by_index_data(i).map_err(map_zip)?;
    let raw = match f.name() {
        Ok(n) => n.into_owned(),
        Err(_) => String::from_utf8_lossy(f.name_raw()).into_owned(),
    };
    Ok(Meta {
        is_dir: f.is_dir() || raw.ends_with('/') || raw.ends_with('\\'),
        is_symlink: f.is_symlink(),
        size: f.size(),
        packed: f.compressed_size(),
        encrypted: f.encrypted(),
        crc: f.crc32(),
        modified: f.last_modified().and_then(dos_dt),
        raw,
    })
}

pub(crate) fn list(path: &Path) -> Result<ArchiveInfo, ArcError> {
    let (za, multi) = open(path)?;
    let comment = String::from_utf8_lossy(za.comment()).trim_end_matches('\0').trim().to_string();
    let mut entries = Vec::with_capacity(za.len());
    for i in 0..za.len() {
        let m = meta(&za, i)?;
        entries.push(ArcEntry {
            path: normalize(&m.raw),
            is_dir: m.is_dir,
            size: if m.is_dir { 0 } else { m.size },
            packed: m.packed,
            modified: m.modified,
            encrypted: m.encrypted,
            crc: (!m.is_dir).then_some(m.crc),
        });
    }
    Ok(ArchiveInfo {
        format: Format::Zip,
        entries,
        comment: (!comment.is_empty()).then_some(comment),
        encrypted: false,
        headers_encrypted: false,
        solid: false,
        multi_volume: multi,
    })
}

fn is_aes(za: &mut Za, i: usize) -> bool {
    za.get_aes_verification_key_and_salt(i).ok().flatten().is_some()
}

/// A read error on a ZipCrypto entry with a password is most likely a wrong password
/// (its header check only rejects 255 of 256 wrong passwords).
fn read_error(e: io::Error, encrypted: bool, aes: bool, password: Option<&str>) -> ArcError {
    let e = io_err(e);
    if encrypted && password.is_some() && matches!(e, ArcError::Corrupt(_)) && !aes {
        return ArcError::WrongPassword;
    }
    e
}

pub(crate) fn extract(path: &Path, ex: &mut Extractor, password: Option<&str>) -> Result<(), ArcError> {
    let (mut za, _) = open(path)?;
    let mut total = 0;
    for i in 0..za.len() {
        let m = meta(&za, i)?;
        if !m.is_dir && ex.wants(&m.raw) {
            total += m.size;
        }
    }
    ex.progress.set_total(total);
    for i in 0..za.len() {
        if ex.progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let m = meta(&za, i)?;
        match ex.plan(&m.raw, m.is_dir) {
            Plan::Ignore => {}
            Plan::Dir(p) => ex.make_dir(&p, m.modified),
            Plan::File(p) => {
                if m.is_symlink {
                    ex.report.errors.push(format!("{}: symbolic link not extracted", m.raw));
                    ex.report.skipped += 1;
                    continue;
                }
                let aes = is_aes(&mut za, i);
                let opts = ZipReadOptions::new().password(password.map(str::as_bytes));
                let mut f = match za.by_index_with_options(i, opts) {
                    Ok(f) => f,
                    Err(e) => match map_zip(e) {
                        e @ (ArcError::PasswordRequired | ArcError::WrongPassword | ArcError::Cancelled) => return Err(e),
                        e => {
                            ex.report.errors.push(format!("{}: {e}", m.raw));
                            continue;
                        }
                    },
                };
                let mtime = file_mtime(&f);
                match ex.write_file(&p, &mut f, mtime) {
                    Ok(()) => {}
                    Err(EntryErr::Cancelled) => return Err(ArcError::Cancelled),
                    Err(EntryErr::Read(e)) => match read_error(e, m.encrypted, aes, password) {
                        e @ (ArcError::WrongPassword | ArcError::Cancelled) => return Err(e),
                        e => ex.report.errors.push(format!("{}: {e}", m.raw)),
                    },
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn test(path: &Path, password: Option<&str>, progress: &Progress) -> Result<TestReport, ArcError> {
    let (mut za, _) = open(path)?;
    let mut total = 0;
    for i in 0..za.len() {
        let m = meta(&za, i)?;
        if !m.is_dir {
            total += m.size;
        }
    }
    progress.set_total(total);
    let mut rep = TestReport::default();
    for i in 0..za.len() {
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let m = meta(&za, i)?;
        if m.is_dir {
            continue;
        }
        rep.entries += 1;
        progress.set_current(&m.raw);
        let aes = is_aes(&mut za, i);
        let opts = ZipReadOptions::new().password(password.map(str::as_bytes));
        let mut f = match za.by_index_with_options(i, opts) {
            Ok(f) => f,
            Err(e) => match map_zip(e) {
                e @ (ArcError::PasswordRequired | ArcError::WrongPassword | ArcError::Cancelled) => return Err(e),
                e => {
                    rep.errors.push(format!("{}: {e}", m.raw));
                    continue;
                }
            },
        };
        match drain(&mut f, progress, true) {
            Ok(_) => progress.inc_files(),
            Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
            Err(CopyErr::Read(e)) | Err(CopyErr::Write(e)) => match read_error(e, m.encrypted, aes, password) {
                e @ (ArcError::WrongPassword | ArcError::Cancelled) => return Err(e),
                e => rep.errors.push(format!("{}: {e}", m.raw)),
            },
        }
    }
    Ok(rep)
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

fn file_options<'k>(it: &SrcItem, password: Option<&'k str>, level: u32) -> Result<FullFileOptions<'k, 'static>, ArcError> {
    let mut o: FullFileOptions<'k, 'static> = FullFileOptions::default();
    o = if level == 0 || it.is_dir {
        o.compression_method(CompressionMethod::Stored).compression_level(None)
    } else {
        o.compression_method(CompressionMethod::Deflated).compression_level(Some(level.clamp(1, 9) as i64))
    };
    o = o.large_file(it.size > 0xF000_0000);
    if let Some(t) = it.mtime {
        let (y, mo, d, h, mi, s) = system_to_local(t);
        if (1980..=2107).contains(&y) {
            if let Ok(dt) = DateTime::from_date_and_time(y as u16, mo as u8, d as u8, h as u8, mi as u8, s as u8) {
                o = o.last_modified_time(dt);
            }
        }
        let ft = system_to_filetime(t);
        o = o.with_ntfs_times(ft, ft, ft).map_err(map_zip)?;
    }
    if let Some(pw) = password {
        if !it.is_dir {
            o = o.with_aes_encryption(AesMode::Aes256, pw);
        }
    }
    Ok(o)
}

fn write_items<W: Write + Seek>(
    zw: &mut ZipWriter<W>,
    items: &[SrcItem],
    password: Option<&str>,
    level: u32,
    progress: &Progress,
) -> Result<(), ArcError> {
    for it in items {
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        progress.set_current(&it.name);
        let opts = file_options(it, password, level)?;
        if it.is_dir {
            zw.add_directory(format!("{}/", it.name), opts).map_err(map_zip)?;
            continue;
        }
        let mut src = File::open(&it.abs)?;
        zw.start_file(it.name.as_str(), opts).map_err(map_zip)?;
        match copy_progress(&mut src, zw, progress, true) {
            Ok(_) => progress.inc_files(),
            Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
            Err(CopyErr::Read(e)) => return Err(ArcError::Io(e)),
            Err(CopyErr::Write(e)) => return Err(io_err(e)),
        }
    }
    Ok(())
}

pub(crate) fn write(out: &Path, items: &[SrcItem], opts: &CreateOptions, progress: &Progress) -> Result<(), ArcError> {
    let f = File::create(out)?;
    let mut zw = ZipWriter::new(BufWriter::with_capacity(BUF_SIZE, f));
    if let Some(c) = opts.comment.as_deref().filter(|c| !c.is_empty()) {
        zw.set_comment(c.to_string()).map_err(map_zip)?;
    }
    let pw = opts.password.as_deref().filter(|p| !p.is_empty());
    write_items(&mut zw, items, pw, opts.level, progress)?;
    let mut w = zw.finish().map_err(map_zip)?;
    w.flush()?;
    Ok(())
}

pub(crate) fn add(
    archive: &Path,
    items: &[SrcItem],
    password: Option<&str>,
    level: u32,
    progress: &Progress,
) -> Result<(), ArcError> {
    let (files, dirs, cd_start) = {
        let f = File::open(archive)?;
        let za = ZipArchive::new(BufReader::new(f)).map_err(map_zip)?;
        let mut files = std::collections::HashSet::new();
        let mut dirs = std::collections::HashSet::new();
        for i in 0..za.len() {
            let f = za.by_index_data(i).map_err(map_zip)?;
            let raw = match f.name() {
                Ok(n) => n.into_owned(),
                Err(_) => String::from_utf8_lossy(f.name_raw()).into_owned(),
            };
            let n = normalize(&raw);
            if f.is_dir() {
                dirs.insert(n);
            } else {
                files.insert(n);
            }
        }
        (files, dirs, za.central_directory_start())
    };
    let new_items: Vec<SrcItem> = items.iter().filter(|i| !(i.is_dir && dirs.contains(&i.name))).cloned().collect();
    let collisions: Vec<String> = new_items.iter().filter(|i| files.contains(&i.name)).map(|i| i.name.clone()).collect();
    progress.begin(new_items.iter().map(|i| i.size).sum());
    if collisions.is_empty() {
        append_in_place(archive, &new_items, password, level, progress, cd_start)
    } else {
        rewrite(archive, &collisions, &new_items, password, level, progress)
    }
}

fn append_in_place(
    archive: &Path,
    items: &[SrcItem],
    password: Option<&str>,
    level: u32,
    progress: &Progress,
    cd_start: u64,
) -> Result<(), ArcError> {
    // Save the central directory so a failed / cancelled append can be rolled back exactly.
    let mut tail = Vec::new();
    {
        let mut f = File::open(archive)?;
        f.seek(SeekFrom::Start(cd_start))?;
        f.read_to_end(&mut tail)?;
    }
    let restore = |tail: &[u8]| -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).open(archive)?;
        f.set_len(cd_start)?;
        f.seek(SeekFrom::Start(cd_start))?;
        f.write_all(tail)?;
        f.flush()
    };
    let file = OpenOptions::new().read(true).write(true).open(archive)?;
    let mut zw = ZipWriter::new_append(file).map_err(map_zip)?;
    match write_items(&mut zw, items, password, level, progress) {
        Ok(()) => match zw.finish() {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = restore(&tail);
                Err(map_zip(e))
            }
        },
        Err(e) => {
            drop(zw);
            restore(&tail)?;
            Err(e)
        }
    }
}

/// Copy all entries except `exclude` (raw, no recompression) into a new archive, then add `items`.
fn rewrite(
    archive: &Path,
    exclude: &[String],
    items: &[SrcItem],
    password: Option<&str>,
    level: u32,
    progress: &Progress,
) -> Result<(), ArcError> {
    let mut tmp = TempGuard::new(temp_beside(archive));
    {
        let (mut za, _) = open(archive)?;
        let mut keep = Vec::new();
        let mut total = items.iter().map(|i| i.size).sum::<u64>();
        for i in 0..za.len() {
            let m = meta(&za, i)?;
            let n = normalize(&m.raw);
            if !exclude.iter().any(|x| under(&n, x)) {
                keep.push(i);
                total += m.packed;
            }
        }
        progress.begin(total);
        let mut zw = ZipWriter::new(BufWriter::with_capacity(BUF_SIZE, File::create(tmp.path())?));
        if !za.comment().is_empty() {
            zw.set_raw_comment(za.comment().to_vec().into_boxed_slice()).map_err(map_zip)?;
        }
        for i in keep {
            if progress.is_cancelled() {
                return Err(ArcError::Cancelled);
            }
            let f = za.by_index_raw(i).map_err(map_zip)?;
            let c = f.compressed_size();
            zw.raw_copy_file(f).map_err(map_zip)?;
            progress.add_done(c);
        }
        write_items(&mut zw, items, password, level, progress)?;
        let mut w = zw.finish().map_err(map_zip)?;
        w.flush()?;
    }
    fs::rename(tmp.path(), archive)?;
    tmp.disarm();
    Ok(())
}

pub(crate) fn delete(archive: &Path, entries: &[String], progress: &Progress) -> Result<(), ArcError> {
    rewrite(archive, entries, &[], None, 0, progress)
}

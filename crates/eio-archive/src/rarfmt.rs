//! RAR support through the UnRAR library (`unrar` crate): list, extract, test. No creation.

use std::path::{Path, PathBuf};

use unrar::error::{Code, UnrarError, When};
use unrar::{Archive, VolumeInfo};

use crate::util::{dos_to_system, normalize, Extractor, Plan};
use crate::{ArcEntry, ArcError, ArchiveInfo, Format, Progress, TestReport};

fn map_rar(e: &UnrarError, pw_given: bool, encrypted: bool) -> ArcError {
    match e.code {
        Code::MissingPassword => ArcError::PasswordRequired,
        Code::BadPassword => ArcError::WrongPassword,
        Code::BadData if encrypted && pw_given => ArcError::WrongPassword,
        Code::BadData if encrypted => ArcError::PasswordRequired,
        Code::BadData | Code::BadArchive => ArcError::Corrupt(e.to_string()),
        Code::UnknownFormat => ArcError::Unsupported(e.to_string()),
        Code::EOpen if e.when == When::Process => ArcError::Corrupt("next volume is missing".into()),
        Code::EOpen => ArcError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, e.to_string())),
        Code::ERead | Code::EWrite | Code::ECreate | Code::EClose => ArcError::Io(std::io::Error::other(e.to_string())),
        _ => ArcError::Other(format!("RAR: {e}")),
    }
}

fn path_string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// UnRAR wants the first volume of a multi-volume set.
fn first_volume(path: &Path) -> PathBuf {
    let a = Archive::new(path);
    if a.is_multipart() {
        if let Some(first) = a.first_part_option() {
            if first.exists() {
                return first;
            }
        }
    }
    path.to_path_buf()
}

fn make<'a>(path: &'a Path, pw: Option<&'a str>) -> Archive<'a> {
    match pw {
        Some(pw) => Archive::with_password(path, pw.as_bytes()),
        None => Archive::new(path),
    }
}

fn dos_time(t: u32) -> Option<std::time::SystemTime> {
    if t == 0 {
        None
    } else {
        dos_to_system((t >> 16) as u16, (t & 0xFFFF) as u16)
    }
}

pub(crate) fn list(path: &Path, pw: Option<&str>) -> Result<ArchiveInfo, ArcError> {
    let path = first_volume(path);
    let arc = make(&path, pw).open_for_listing().map_err(|e| map_rar(&e, pw.is_some(), false))?;
    let solid = arc.is_solid();
    let headers_encrypted = arc.has_encrypted_headers();
    let multi = arc.volume_info() != VolumeInfo::None;
    let mut entries = Vec::new();
    for h in arc {
        let h = h.map_err(|e| map_rar(&e, pw.is_some(), headers_encrypted))?;
        let raw = path_string(&h.filename);
        let is_dir = h.is_directory();
        entries.push(ArcEntry {
            path: normalize(&raw),
            is_dir,
            size: if is_dir { 0 } else { h.unpacked_size },
            packed: 0,
            modified: dos_time(h.file_time),
            encrypted: h.is_encrypted(),
            crc: (!is_dir).then_some(h.file_crc),
        });
    }
    Ok(ArchiveInfo {
        format: Format::Rar,
        entries,
        comment: None,
        encrypted: headers_encrypted,
        headers_encrypted,
        solid,
        multi_volume: multi,
    })
}

pub(crate) fn extract(path: &Path, ex: &mut Extractor, pw: Option<&str>) -> Result<(), ArcError> {
    let path = first_volume(path);
    // Totals from a listing pass (cheap: headers only).
    let info = list(&path, pw)?;
    let total: u64 = info.entries.iter().filter(|e| !e.is_dir && ex.wants(&e.path)).map(|e| e.size).sum();
    ex.progress.set_total(total);

    let mut arc = make(&path, pw).open_for_processing().map_err(|e| map_rar(&e, pw.is_some(), false))?;
    loop {
        if ex.progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let header = arc.read_header().map_err(|e| map_rar(&e, pw.is_some(), info.headers_encrypted))?;
        let Some(h) = header else { break };
        let entry = h.entry();
        let raw = path_string(&entry.filename);
        let is_dir = entry.is_directory();
        let encrypted = entry.is_encrypted();
        let size = entry.unpacked_size;
        let mtime = dos_time(entry.file_time);
        match ex.plan(&raw, is_dir) {
            Plan::Ignore => {
                arc = h.skip().map_err(|e| map_rar(&e, pw.is_some(), encrypted))?;
            }
            Plan::Dir(p) => {
                ex.make_dir(&p, mtime);
                arc = h.skip().map_err(|e| map_rar(&e, pw.is_some(), encrypted))?;
            }
            Plan::File(p) => {
                ex.progress.set_current(&raw);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if p.exists() {
                    crate::util::remove_file_force(&p);
                }
                match h.extract_to(&p) {
                    Ok(next) => {
                        ex.note_external_file(size);
                        arc = next;
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&p);
                        let err = map_rar(&e, pw.is_some(), encrypted);
                        return Err(match err {
                            ArcError::PasswordRequired | ArcError::WrongPassword => err,
                            other => ArcError::Corrupt(format!("{raw}: {other}")),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn test(path: &Path, pw: Option<&str>, progress: &Progress) -> Result<TestReport, ArcError> {
    let path = first_volume(path);
    let info = list(&path, pw)?;
    progress.set_total(info.total_size());
    let mut rep = TestReport::default();
    let mut arc = make(&path, pw).open_for_processing().map_err(|e| map_rar(&e, pw.is_some(), false))?;
    loop {
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let header = match arc.read_header() {
            Ok(h) => h,
            Err(e) => {
                let err = map_rar(&e, pw.is_some(), info.headers_encrypted);
                if matches!(err, ArcError::PasswordRequired | ArcError::WrongPassword) {
                    return Err(err);
                }
                rep.errors.push(format!("archive headers: {err}"));
                break;
            }
        };
        let Some(h) = header else { break };
        let entry = h.entry();
        let raw = path_string(&entry.filename);
        let encrypted = entry.is_encrypted();
        let size = entry.unpacked_size;
        if entry.is_directory() {
            arc = h.skip().map_err(|e| map_rar(&e, pw.is_some(), encrypted))?;
            continue;
        }
        rep.entries += 1;
        progress.set_current(&raw);
        match h.test() {
            Ok(next) => {
                progress.add_done(size);
                progress.inc_files();
                arc = next;
            }
            Err(e) => {
                let err = map_rar(&e, pw.is_some(), encrypted);
                if matches!(err, ArcError::PasswordRequired | ArcError::WrongPassword) {
                    return Err(err);
                }
                // UnRAR's handle cannot continue after a failed entry: report and stop.
                rep.errors.push(format!("{}: {err}", normalize(&raw)));
                break;
            }
        }
    }
    Ok(rep)
}

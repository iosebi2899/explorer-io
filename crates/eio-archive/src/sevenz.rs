//! 7z support (sevenz-rust2): list, extract, test, create (AES-256, header encryption, solid).

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{
    Archive, ArchiveEntry, ArchiveWriter, BlockDecoder, EncoderConfiguration, EncoderMethod, Error as SzError, NtTime,
    Password, SourceReader,
};

use crate::util::{
    drain, filetime_to_system, is_cancel_io, system_to_filetime, CopyErr, EntryErr, Extractor, LazyFile, Plan, SrcItem,
    BUF_SIZE,
};
use crate::volume::{open_source, ReadSeek};
use crate::{ArcEntry, ArcError, ArchiveInfo, CreateOptions, Format, Progress, TestReport};

const CANCEL_MSG: &str = "eio: cancelled";
const ABORT_MSG: &str = "eio: aborted";

fn map_io(e: io::Error, msg: &str) -> ArcError {
    if is_cancel_io(&e) {
        return ArcError::Cancelled;
    }
    if e.raw_os_error().is_some() || matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) {
        return ArcError::Io(e);
    }
    if msg.is_empty() {
        ArcError::Corrupt(e.to_string())
    } else {
        ArcError::Corrupt(format!("{msg}: {e}"))
    }
}

/// Map a 7z error. `pw_given && encrypted` turns data errors into WrongPassword
/// (AES-CBC has no password check; a wrong key shows up as garbage / CRC errors).
fn map_sz(e: SzError, pw_given: bool, encrypted: bool) -> ArcError {
    match e {
        SzError::PasswordRequired => ArcError::PasswordRequired,
        SzError::MaybeBadPassword(e) if is_cancel_io(&e) => ArcError::Cancelled,
        SzError::MaybeBadPassword(_) if pw_given => ArcError::WrongPassword,
        SzError::MaybeBadPassword(_) => ArcError::PasswordRequired,
        SzError::Io(e, _) | SzError::FileOpen(e, _) if is_cancel_io(&e) => ArcError::Cancelled,
        SzError::Other(m) if m == CANCEL_MSG => ArcError::Cancelled,
        SzError::FileOpen(e, name) => ArcError::Io(io::Error::new(e.kind(), format!("{name}: {e}"))),
        _ if encrypted && pw_given => ArcError::WrongPassword,
        _ if encrypted => ArcError::PasswordRequired,
        SzError::Io(e, msg) => map_io(e, &msg),
        SzError::Unsupported(m) => ArcError::Unsupported(m.into_owned()),
        SzError::UnsupportedCompressionMethod(m) => ArcError::Unsupported(format!("7z method {m}")),
        SzError::BadSignature(_) => ArcError::Corrupt("not a 7z archive (bad signature)".into()),
        SzError::MaxMemLimited { .. } => ArcError::Unsupported(format!("{e}")),
        other => ArcError::Corrupt(format!("{other}")),
    }
}

fn password_of(pw: Option<&str>) -> Password {
    pw.map(Password::from).unwrap_or_else(Password::empty)
}

struct Opened {
    archive: Archive,
    src: Box<dyn ReadSeek>,
    multi: bool,
}

fn open(path: &Path, pw: Option<&str>) -> Result<Opened, ArcError> {
    let mut src = open_source(path)?;
    let password = password_of(pw);
    match Archive::read(&mut src.reader, &password) {
        Ok(archive) => Ok(Opened { archive, src: src.reader, multi: src.multi }),
        Err(e) => {
            if pw.is_some() && !matches!(e, SzError::PasswordRequired) && headers_need_password(path) {
                return Err(ArcError::WrongPassword);
            }
            Err(map_sz(e, false, false))
        }
    }
}

fn headers_need_password(path: &Path) -> bool {
    match open_source(path) {
        Ok(mut s) => matches!(Archive::read(&mut s.reader, &Password::empty()), Err(SzError::PasswordRequired)),
        Err(_) => false,
    }
}

fn mtime(e: &ArchiveEntry) -> Option<SystemTime> {
    if e.has_last_modified_date {
        filetime_to_system(u64::from(e.last_modified_date))
    } else {
        None
    }
}

pub(crate) fn list(path: &Path, pw: Option<&str>) -> Result<ArchiveInfo, ArcError> {
    let o = open(path, pw)?;
    let headers_encrypted = pw.is_some() && headers_need_password(path);
    let a = &o.archive;
    let mut entries = Vec::with_capacity(a.files.len());
    for (i, f) in a.files.iter().enumerate() {
        if f.is_anti_item {
            continue;
        }
        entries.push(ArcEntry {
            path: crate::util::normalize(f.name()),
            is_dir: f.is_directory,
            size: f.size,
            packed: f.compressed_size,
            modified: mtime(f),
            encrypted: a.is_file_encrypted(i),
            crc: (f.has_crc && !f.is_directory).then_some(f.crc as u32),
        });
    }
    Ok(ArchiveInfo {
        format: Format::SevenZ,
        entries,
        comment: None,
        encrypted: headers_encrypted,
        headers_encrypted,
        solid: a.is_solid,
        multi_volume: o.multi,
    })
}

/// Map an error raised while reading one entry's data.
fn entry_read_error(e: io::Error, pw_given: bool, encrypted: bool) -> ArcError {
    if is_cancel_io(&e) {
        return ArcError::Cancelled;
    }
    if encrypted {
        return if pw_given { ArcError::WrongPassword } else { ArcError::PasswordRequired };
    }
    map_io(e, "")
}

fn thread_count() -> u32 {
    1
}

pub(crate) fn extract(path: &Path, ex: &mut Extractor, pw: Option<&str>) -> Result<(), ArcError> {
    let Opened { archive, mut src, .. } = open(path, pw)?;
    let password = password_of(pw);
    let total: u64 = archive
        .files
        .iter()
        .filter(|f| !f.is_directory && ex.wants(f.name()))
        .map(|f| f.size)
        .sum();
    ex.progress.set_total(total);

    // Entries without data stream outside any block (folders, empty files).
    for (i, f) in archive.files.iter().enumerate() {
        if archive.stream_map.file_block_index[i].is_some() || f.is_anti_item {
            continue;
        }
        match ex.plan(f.name(), f.is_directory) {
            Plan::Ignore => {}
            Plan::Dir(p) => ex.make_dir(&p, mtime(f)),
            Plan::File(p) => match ex.write_file(&p, &mut io::empty(), mtime(f)) {
                Ok(()) => {}
                Err(EntryErr::Cancelled) => return Err(ArcError::Cancelled),
                Err(EntryErr::Read(e)) => return Err(ArcError::Io(e)),
            },
        }
    }

    for block in 0..archive.blocks.len() {
        if ex.progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let first = archive.stream_map.block_first_file_index[block];
        let encrypted = archive.is_file_encrypted(first);
        let dec = BlockDecoder::new(thread_count(), block, &archive, &password, &mut src);
        if !dec.entries().iter().any(|e| ex.wants(e.name())) {
            continue;
        }
        let mut fatal: Option<ArcError> = None;
        let mut current = String::new();
        let res = dec.for_each_entries(&mut |entry: &ArchiveEntry, reader: &mut dyn Read| {
            current = entry.name().to_string();
            if entry.is_anti_item {
                return Ok(true);
            }
            match ex.plan(entry.name(), entry.is_directory) {
                Plan::Ignore => Ok(true),
                Plan::Dir(p) => {
                    ex.make_dir(&p, mtime(entry));
                    Ok(true)
                }
                Plan::File(p) => match ex.write_file(&p, reader, mtime(entry)) {
                    Ok(()) => Ok(true),
                    Err(EntryErr::Cancelled) => {
                        fatal = Some(ArcError::Cancelled);
                        Err(SzError::Other(CANCEL_MSG.into()))
                    }
                    Err(EntryErr::Read(e)) => {
                        fatal = Some(entry_read_error(e, pw.is_some(), encrypted));
                        Err(SzError::Other(ABORT_MSG.into()))
                    }
                },
            }
        });
        if let Err(e) = res {
            let err = fatal.take().unwrap_or_else(|| map_sz(e, pw.is_some(), encrypted));
            match err {
                ArcError::Cancelled | ArcError::WrongPassword | ArcError::PasswordRequired => return Err(err),
                other => {
                    let what = if current.is_empty() { format!("block {block}") } else { current.clone() };
                    ex.report.errors.push(format!("{what}: {other}"));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn test(path: &Path, pw: Option<&str>, progress: &Progress) -> Result<TestReport, ArcError> {
    let Opened { archive, mut src, .. } = open(path, pw)?;
    let password = password_of(pw);
    progress.set_total(archive.files.iter().filter(|f| !f.is_directory).map(|f| f.size).sum());
    // Entries without a block (empty files) are counted here; the rest while decoding.
    let mut rep = TestReport {
        entries: archive
            .files
            .iter()
            .enumerate()
            .filter(|(i, f)| !f.is_directory && !f.is_anti_item && archive.stream_map.file_block_index[*i].is_none())
            .count() as u64,
        errors: Vec::new(),
    };
    for block in 0..archive.blocks.len() {
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let first = archive.stream_map.block_first_file_index[block];
        let encrypted = archive.is_file_encrypted(first);
        let dec = BlockDecoder::new(thread_count(), block, &archive, &password, &mut src);
        let mut fatal: Option<ArcError> = None;
        let mut current = String::new();
        let res = dec.for_each_entries(&mut |entry: &ArchiveEntry, reader: &mut dyn Read| {
            current = entry.name().to_string();
            if entry.is_directory || entry.is_anti_item {
                return Ok(true);
            }
            rep.entries += 1;
            progress.set_current(entry.name());
            match drain(reader, progress, true) {
                Ok(_) => {
                    progress.inc_files();
                    Ok(true)
                }
                Err(CopyErr::Cancelled) => {
                    fatal = Some(ArcError::Cancelled);
                    Err(SzError::Other(CANCEL_MSG.into()))
                }
                Err(CopyErr::Read(e)) | Err(CopyErr::Write(e)) => {
                    fatal = Some(entry_read_error(e, pw.is_some(), encrypted));
                    Err(SzError::Other(ABORT_MSG.into()))
                }
            }
        });
        if let Err(e) = res {
            let err = fatal.take().unwrap_or_else(|| map_sz(e, pw.is_some(), encrypted));
            match err {
                ArcError::Cancelled | ArcError::WrongPassword | ArcError::PasswordRequired => return Err(err),
                other => {
                    let what = if current.is_empty() { format!("block {block}") } else { current.clone() };
                    rep.errors.push(format!("{what}: {other}"));
                }
            }
        }
    }
    Ok(rep)
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// Source reader that reports progress, current name and completed files.
struct ItemReader<'a> {
    inner: LazyFile,
    name: String,
    progress: &'a Progress,
    started: bool,
    finished: bool,
}

impl Read for ItemReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.is_cancelled() {
            return Err(crate::util::cancelled_io());
        }
        if !self.started {
            self.started = true;
            self.progress.set_current(&self.name);
        }
        let n = self.inner.read(buf)?;
        if n == 0 && !buf.is_empty() && !self.finished {
            self.finished = true;
            self.progress.inc_files();
        }
        self.progress.add_done(n as u64);
        Ok(n)
    }
}

fn make_entry(it: &SrcItem) -> ArchiveEntry {
    let mut e = if it.is_dir { ArchiveEntry::new_directory(&it.name) } else { ArchiveEntry::new_file(&it.name) };
    if let Some(t) = it.mtime {
        e.last_modified_date = NtTime::from(system_to_filetime(t));
        e.has_last_modified_date = true;
    }
    if it.is_dir {
        e.has_windows_attributes = true;
        e.windows_attributes = 0x10;
    }
    e
}

pub(crate) fn write(out: &Path, items: &[SrcItem], opts: &CreateOptions, progress: &Progress) -> Result<(), ArcError> {
    let map_w = |e: SzError| map_sz(e, false, false);
    let f = File::create(out)?;
    let mut w = ArchiveWriter::new(BufWriter::with_capacity(BUF_SIZE, f)).map_err(map_w)?;
    let pw = opts.password.as_deref().filter(|p| !p.is_empty());
    let mut methods: Vec<EncoderConfiguration> = Vec::new();
    if let Some(pw) = pw {
        methods.push(AesEncoderOptions::new(Password::from(pw)).into());
    }
    methods.push(if opts.level == 0 {
        EncoderConfiguration::new(EncoderMethod::COPY)
    } else {
        Lzma2Options::from_level(opts.level.min(9)).into()
    });
    w.set_content_methods(methods);
    w.set_encrypt_header(opts.encrypt_names && pw.is_some());

    for it in items.iter().filter(|i| i.is_dir || i.size == 0) {
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        if !it.is_dir {
            progress.inc_files();
        }
        w.push_archive_entry::<File>(make_entry(it), None).map_err(map_w)?;
    }
    let files: Vec<&SrcItem> = items.iter().filter(|i| !i.is_dir && i.size > 0).collect();
    let reader = |it: &SrcItem| ItemReader {
        inner: LazyFile::new(it.abs.clone()),
        name: it.name.clone(),
        progress,
        started: false,
        finished: false,
    };
    if opts.solid {
        if !files.is_empty() {
            let entries: Vec<ArchiveEntry> = files.iter().map(|i| make_entry(i)).collect();
            let readers: Vec<SourceReader<ItemReader>> = files.iter().map(|i| SourceReader::new(reader(i))).collect();
            w.push_archive_entries(entries, readers).map_err(map_w)?;
        }
    } else {
        for it in files {
            if progress.is_cancelled() {
                return Err(ArcError::Cancelled);
            }
            w.push_archive_entry(make_entry(it), Some(reader(it))).map_err(map_w)?;
        }
    }
    if progress.is_cancelled() {
        return Err(ArcError::Cancelled);
    }
    let mut out = w.finish()?;
    out.flush()?;
    Ok(())
}

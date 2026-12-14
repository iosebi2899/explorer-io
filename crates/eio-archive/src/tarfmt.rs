//! TAR (plain, .gz, .bz2, .xz, .zst) and single-stream .gz/.bz2/.xz/.zst support.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::SystemTime;

use tar::EntryType;

use crate::util::{
    copy_progress, data_err, drain, normalize, system_to_unix, unix_to_system, CopyErr, EntryErr, Extractor, Plan,
    ProgressReader, SrcItem, BUF_SIZE,
};
use crate::volume::open_source;
use crate::{archive_stem, ArcEntry, ArcError, ArchiveInfo, Format, Progress, TestReport};

/// Wrap a raw stream in the decompressor for `fmt` (identity for plain TAR).
pub(crate) fn decoder<'a>(fmt: Format, r: Box<dyn Read + 'a>) -> io::Result<Box<dyn Read + 'a>> {
    Ok(match fmt {
        Format::TarGz | Format::Gz => Box::new(flate2::read::MultiGzDecoder::new(io::BufReader::with_capacity(BUF_SIZE, r))),
        Format::TarBz2 | Format::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(io::BufReader::with_capacity(BUF_SIZE, r))),
        Format::TarXz | Format::Xz => Box::new(liblzma::read::XzDecoder::new_multi_decoder(io::BufReader::with_capacity(BUF_SIZE, r))),
        Format::TarZst | Format::Zst => Box::new(zstd::stream::read::Decoder::new(r)?),
        _ => r,
    })
}

const ZSTD_LEVELS: [i32; 10] = [1, 1, 2, 3, 5, 7, 9, 12, 17, 19];

enum Enc<W: Write> {
    Plain(W),
    Gz(flate2::write::GzEncoder<W>),
    Bz(bzip2::write::BzEncoder<W>),
    Xz(liblzma::write::XzEncoder<W>),
    Zst(zstd::stream::write::Encoder<'static, W>),
}

impl<W: Write> Enc<W> {
    fn new(fmt: Format, w: W, level: u32, single: Option<&SrcItem>) -> io::Result<Self> {
        let level = level.min(9);
        Ok(match fmt {
            Format::TarGz | Format::Gz => {
                let mut b = flate2::GzBuilder::new();
                if let Some(it) = single {
                    if let Some(n) = Path::new(&it.name).file_name() {
                        b = b.filename(n.to_string_lossy().into_owned().replace('\0', "_"));
                    }
                    if let Some(t) = it.mtime {
                        b = b.mtime(system_to_unix(t).clamp(0, u32::MAX as i64) as u32);
                    }
                }
                Enc::Gz(b.write(w, flate2::Compression::new(level)))
            }
            Format::TarBz2 | Format::Bz2 => Enc::Bz(bzip2::write::BzEncoder::new(w, bzip2::Compression::new(level.max(1)))),
            Format::TarXz | Format::Xz => Enc::Xz(liblzma::write::XzEncoder::new(w, level)),
            Format::TarZst | Format::Zst => {
                let mut e = zstd::stream::write::Encoder::new(w, ZSTD_LEVELS[level as usize])?;
                e.include_checksum(true)?;
                Enc::Zst(e)
            }
            _ => Enc::Plain(w),
        })
    }

    fn finish(self) -> io::Result<W> {
        match self {
            Enc::Plain(w) => Ok(w),
            Enc::Gz(e) => e.finish(),
            Enc::Bz(e) => e.finish(),
            Enc::Xz(e) => e.finish(),
            Enc::Zst(e) => e.finish(),
        }
    }
}

impl<W: Write> Write for Enc<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Enc::Plain(w) => w.write(buf),
            Enc::Gz(e) => e.write(buf),
            Enc::Bz(e) => e.write(buf),
            Enc::Xz(e) => e.write(buf),
            Enc::Zst(e) => e.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Enc::Plain(w) => w.flush(),
            Enc::Gz(e) => e.flush(),
            Enc::Bz(e) => e.flush(),
            Enc::Xz(e) => e.flush(),
            Enc::Zst(e) => e.flush(),
        }
    }
}

/// Name of the single file inside a .gz/.bz2/.xz/.zst: the archive name minus the extension.
fn single_name(path: &Path) -> String {
    archive_stem(path)
}

/// gzip header mtime and trailer ISIZE (size mod 2^32 of the last member).
fn gz_meta(path: &Path) -> (Option<SystemTime>, u64) {
    let mut mtime = None;
    let mut size = 0;
    if let Ok(mut f) = File::open(path) {
        let mut head = [0u8; 10];
        if f.read_exact(&mut head).is_ok() && head[0] == 0x1F && head[1] == 0x8B {
            let t = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
            if t != 0 {
                mtime = unix_to_system(t as i64);
            }
        }
        let mut tail = [0u8; 4];
        if f.seek(SeekFrom::End(-4)).is_ok() && f.read_exact(&mut tail).is_ok() {
            size = u32::from_le_bytes(tail) as u64;
        }
    }
    (mtime, size)
}

enum Kind {
    File,
    Dir,
    Link,
    Other,
}

fn kind(t: EntryType) -> Kind {
    match t {
        EntryType::Regular | EntryType::Continuous | EntryType::GNUSparse => Kind::File,
        EntryType::Directory => Kind::Dir,
        EntryType::Symlink | EntryType::Link => Kind::Link,
        _ => Kind::Other,
    }
}

fn entry_name<R: Read>(e: &tar::Entry<'_, R>) -> String {
    String::from_utf8_lossy(&e.path_bytes()).into_owned()
}

fn entry_mtime<R: Read>(e: &tar::Entry<'_, R>) -> Option<SystemTime> {
    e.header().mtime().ok().filter(|&m| m != 0).and_then(|m| unix_to_system(m.min(i64::MAX as u64) as i64))
}

pub(crate) fn list(path: &Path, fmt: Format) -> Result<ArchiveInfo, ArcError> {
    let src = open_source(path)?;
    let multi = src.multi;
    let mut entries = Vec::new();
    if fmt.is_single_stream() {
        let (mtime, size) = if fmt == Format::Gz && !multi { gz_meta(path) } else { (None, 0) };
        entries.push(ArcEntry {
            path: normalize(&single_name(path)),
            is_dir: false,
            size,
            packed: src.len,
            modified: mtime.or_else(|| std::fs::metadata(path).and_then(|m| m.modified()).ok()),
            encrypted: false,
            crc: None,
        });
    } else {
        let r = decoder(fmt, Box::new(src.reader)).map_err(data_err)?;
        let mut ar = tar::Archive::new(r);
        for e in ar.entries().map_err(data_err)? {
            let e = e.map_err(data_err)?;
            let (is_dir, size) = match kind(e.header().entry_type()) {
                Kind::File => (false, e.size()),
                Kind::Dir => (true, 0),
                Kind::Link => (false, 0),
                Kind::Other => continue,
            };
            entries.push(ArcEntry {
                path: normalize(&entry_name(&e)),
                is_dir,
                size,
                packed: 0,
                modified: entry_mtime(&e),
                encrypted: false,
                crc: None,
            });
        }
    }
    Ok(ArchiveInfo {
        format: fmt,
        entries,
        comment: None,
        encrypted: false,
        headers_encrypted: false,
        solid: fmt != Format::Tar,
        multi_volume: multi,
    })
}

pub(crate) fn extract(path: &Path, fmt: Format, ex: &mut Extractor) -> Result<(), ArcError> {
    let src = open_source(path)?;
    // Progress is measured on the compressed input.
    ex.progress.set_total(src.len);
    ex.count_bytes = false;
    let progress = ex.progress;
    let counted = ProgressReader::new(src.reader, progress, true);
    let mut r = decoder(fmt, Box::new(counted)).map_err(data_err)?;
    if fmt.is_single_stream() {
        let name = single_name(path);
        let mtime = if fmt == Format::Gz { gz_meta(path).0 } else { None }
            .or_else(|| std::fs::metadata(path).and_then(|m| m.modified()).ok());
        if let Plan::File(p) = ex.plan(&name, false) {
            match ex.write_file(&p, &mut r, mtime) {
                Ok(()) => {}
                Err(EntryErr::Cancelled) => return Err(ArcError::Cancelled),
                Err(EntryErr::Read(e)) => return Err(data_err(e)),
            }
        }
        return Ok(());
    }
    let mut ar = tar::Archive::new(r);
    for e in ar.entries().map_err(data_err)? {
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let mut e = e.map_err(data_err)?;
        let name = entry_name(&e);
        let mtime = entry_mtime(&e);
        match kind(e.header().entry_type()) {
            Kind::Other => {}
            Kind::Dir => {
                if let Plan::Dir(p) = ex.plan(&name, true) {
                    ex.make_dir(&p, mtime);
                }
            }
            Kind::Link => {
                if !matches!(ex.plan(&name, false), Plan::Ignore) {
                    ex.report.errors.push(format!("{name}: link not extracted"));
                    ex.report.skipped += 1;
                }
            }
            Kind::File => match ex.plan(&name, false) {
                Plan::File(p) => match ex.write_file(&p, &mut e, mtime) {
                    Ok(()) => {}
                    Err(EntryErr::Cancelled) => return Err(ArcError::Cancelled),
                    Err(EntryErr::Read(err)) => return Err(data_err(err)),
                },
                Plan::Dir(_) | Plan::Ignore => {}
            },
        }
    }
    // TAR stops at its end marker; read the rest so the compressed stream's checksum is verified.
    let mut rest = ar.into_inner();
    match drain(&mut rest, progress, false) {
        Ok(_) => {}
        Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
        Err(CopyErr::Read(e)) | Err(CopyErr::Write(e)) => ex.report.errors.push(format!("archive: {}", data_err(e))),
    }
    Ok(())
}

pub(crate) fn test(path: &Path, fmt: Format, progress: &Progress) -> Result<TestReport, ArcError> {
    let src = open_source(path)?;
    progress.set_total(src.len);
    let counted = ProgressReader::new(src.reader, progress, true);
    let mut r = decoder(fmt, Box::new(counted)).map_err(data_err)?;
    let mut rep = TestReport::default();
    if fmt.is_single_stream() {
        rep.entries = 1;
        let name = single_name(path);
        progress.set_current(&name);
        match drain(&mut r, progress, false) {
            Ok(_) => progress.inc_files(),
            Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
            Err(CopyErr::Read(e)) | Err(CopyErr::Write(e)) => rep.errors.push(format!("{name}: {}", data_err(e))),
        }
        return Ok(rep);
    }
    let mut ar = tar::Archive::new(r);
    let entries = match ar.entries() {
        Ok(e) => e,
        Err(e) => {
            rep.errors.push(format!("archive: {}", data_err(e)));
            return Ok(rep);
        }
    };
    let mut broken = false;
    for e in entries {
        if progress.is_cancelled() {
            return Err(ArcError::Cancelled);
        }
        let mut e = match e {
            Ok(e) => e,
            Err(err) => {
                match data_err(err) {
                    ArcError::Cancelled => return Err(ArcError::Cancelled),
                    other => rep.errors.push(format!("archive: {other}")),
                }
                broken = true;
                break;
            }
        };
        if !matches!(kind(e.header().entry_type()), Kind::File) {
            continue;
        }
        rep.entries += 1;
        let name = entry_name(&e);
        progress.set_current(&name);
        match drain(&mut e, progress, false) {
            Ok(_) => progress.inc_files(),
            Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
            Err(CopyErr::Read(err)) | Err(CopyErr::Write(err)) => {
                match data_err(err) {
                    ArcError::Cancelled => return Err(ArcError::Cancelled),
                    other => rep.errors.push(format!("{}: {other}", normalize(&name))),
                }
                // The stream cannot be resynchronised after a data error.
                broken = true;
                break;
            }
        }
    }
    if !broken {
        // Verify the compressed stream to its end (checksum trailer).
        let mut rest = ar.into_inner();
        match drain(&mut rest, progress, false) {
            Ok(_) => {}
            Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
            Err(CopyErr::Read(e)) | Err(CopyErr::Write(e)) => rep.errors.push(format!("archive: {}", data_err(e))),
        }
    }
    Ok(rep)
}

pub(crate) fn write(out: &Path, fmt: Format, items: &[SrcItem], level: u32, progress: &Progress) -> Result<(), ArcError> {
    let w = BufWriter::with_capacity(BUF_SIZE, File::create(out)?);
    let single = if fmt.is_single_stream() { items.first() } else { None };
    let mut enc = Enc::new(fmt, w, level, single)?;
    if let Some(it) = single {
        progress.set_current(&it.name);
        let mut src = File::open(&it.abs)?;
        match copy_progress(&mut src, &mut enc, progress, true) {
            Ok(_) => progress.inc_files(),
            Err(CopyErr::Cancelled) => return Err(ArcError::Cancelled),
            Err(CopyErr::Read(e)) | Err(CopyErr::Write(e)) => return Err(ArcError::Io(e)),
        }
    } else {
        let mut b = tar::Builder::new(&mut enc);
        for it in items {
            if progress.is_cancelled() {
                return Err(ArcError::Cancelled);
            }
            progress.set_current(&it.name);
            let mut h = tar::Header::new_gnu();
            h.set_mtime(it.mtime.map(system_to_unix).unwrap_or(0).max(0) as u64);
            if it.is_dir {
                h.set_entry_type(EntryType::Directory);
                h.set_size(0);
                h.set_mode(0o755);
                b.append_data(&mut h, format!("{}/", it.name), io::empty()).map_err(crate::util::io_err)?;
            } else {
                h.set_entry_type(EntryType::Regular);
                h.set_size(it.size);
                h.set_mode(0o644);
                let f = File::open(&it.abs)?;
                let r = ProgressReader::new(f.take(it.size), progress, true);
                b.append_data(&mut h, &it.name, r).map_err(crate::util::io_err)?;
                progress.inc_files();
            }
        }
        b.into_inner()?;
    }
    let mut w = enc.finish()?;
    w.flush()?;
    Ok(())
}

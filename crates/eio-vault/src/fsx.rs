//! Small filesystem helpers: Windows attributes, timestamps and share checks.

use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const ATTR_READONLY: u32 = 0x1;
pub const ATTR_HIDDEN: u32 = 0x2;
pub const ATTR_SYSTEM: u32 = 0x4;
pub const ATTR_ARCHIVE: u32 = 0x20;
pub const ATTR_REPARSE_POINT: u32 = 0x400;
pub const ATTR_NOT_CONTENT_INDEXED: u32 = 0x2000;
/// Attributes recorded in the manifest and restored on unlock.
pub const ATTR_KEEP: u32 = ATTR_READONLY | ATTR_HIDDEN | ATTR_SYSTEM | ATTR_ARCHIVE | ATTR_NOT_CONTENT_INDEXED;

#[cfg(windows)]
mod win {
    pub const GENERIC_READ: u32 = 0x8000_0000;
    pub const DELETE: u32 = 0x0001_0000;
    pub const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    pub const FILE_SHARE_READ: u32 = 0x1;
    pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
}

/// Raw attribute bits (0 on non-Windows, except a readonly flag).
pub fn attrs(meta: &Metadata) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
    }
    #[cfg(not(windows))]
    {
        if meta.permissions().readonly() {
            ATTR_READONLY
        } else {
            0
        }
    }
}

/// Sets the attribute bits of `path` (only the bits in [`ATTR_KEEP`] matter).
pub fn set_attrs(path: &Path, attrs: u32) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let a = attrs & ATTR_KEEP;
        let a = if a == 0 { win::FILE_ATTRIBUTE_NORMAL } else { a };
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(wide.as_ptr(), a) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let mut perm = fs::metadata(path)?.permissions();
        perm.set_readonly(attrs & ATTR_READONLY != 0);
        fs::set_permissions(path, perm)
    }
}

/// Clears the readonly flag if set, so the item can be deleted or replaced.
pub fn clear_readonly(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    let a = attrs(&meta);
    if a & ATTR_READONLY != 0 {
        set_attrs(path, a & !ATTR_READONLY)?;
    }
    Ok(())
}

/// Clears every keepable attribute (readonly, hidden, system...).
pub fn clear_attrs(path: &Path) -> io::Result<()> {
    set_attrs(path, 0)
}

pub fn mark_hidden_system(path: &Path) -> io::Result<()> {
    set_attrs(path, ATTR_HIDDEN | ATTR_SYSTEM)
}

/// Opens a file for reading while denying writers (Windows), so its contents
/// can't change under the encryptor.
pub fn open_read_exclusive_writes(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(win::FILE_SHARE_READ);
    }
    o.open(path)
}

/// Checks that nobody else has the file open and that we may delete it.
pub fn check_exclusive(path: &Path) -> io::Result<()> {
    let mut o = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.access_mode(win::GENERIC_READ | win::DELETE).share_mode(0);
    }
    #[cfg(not(windows))]
    {
        o.read(true);
    }
    o.open(path).map(drop)
}

/// Time as signed nanoseconds relative to the Unix epoch.
pub fn time_to_nanos(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_nanos()).map(|n| -n).unwrap_or(i64::MIN),
    }
}

pub fn nanos_to_time(n: i64) -> SystemTime {
    if n >= 0 {
        UNIX_EPOCH + Duration::from_nanos(n as u64)
    } else {
        UNIX_EPOCH - Duration::from_nanos(n.unsigned_abs())
    }
}

/// Restores modified/created times on a file or directory.
pub fn set_times(path: &Path, modified: Option<i64>, created: Option<i64>) -> io::Result<()> {
    if modified.is_none() && created.is_none() {
        return Ok(());
    }
    let mut times = FileTimes::new();
    if let Some(m) = modified {
        times = times.set_modified(nanos_to_time(m));
    }
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        if let Some(c) = created {
            times = times.set_created(nanos_to_time(c));
        }
        OpenOptions::new()
            .access_mode(win::FILE_WRITE_ATTRIBUTES)
            .custom_flags(win::FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?
    };
    #[cfg(not(windows))]
    let f = {
        let _ = created;
        File::open(path)?
    };
    f.set_times(times)
}

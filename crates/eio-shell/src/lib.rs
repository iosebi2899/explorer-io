//! Thin, safe wrappers over the Windows shell APIs used by explorer-io.
//!
//! Everything that touches COM or Win32 lives here so the rest of the
//! application can stay plain Rust.

pub mod clipboard;
pub mod dnd;
pub mod hook;
pub mod menu;
pub mod ops;
mod pidl;
pub mod setup;
pub mod video;

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{FILETIME, HWND, SIZE, SYSTEMTIME};
use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, STGM_READ,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, IShellLinkW, SHCreateItemFromParsingName, SHGetFileInfoW,
    SHGetKnownFolderPath, SHObjectProperties, ShellExecuteW, ShellLink, StrCmpLogicalW,
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_RoamingAppData, FOLDERID_Videos,
    KF_FLAG_DEFAULT, SHFILEINFOW, SHGFI_DISPLAYNAME, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES,
    SHOP_FILEPATH, SIIGBF, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Null-terminated UTF-16 copy of a string or path.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

thread_local!(static COM_READY: Cell<bool> = const { Cell::new(false) });

/// Initialise COM (single-threaded apartment) on the calling thread, once.
pub fn ensure_com() {
    COM_READY.with(|ready| {
        if !ready.get() {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            }
            ready.set(true);
        }
    });
}

// ---------------------------------------------------------------------------
// Images: icons and thumbnails
// ---------------------------------------------------------------------------

/// A decoded bitmap, RGBA with premultiplied alpha.
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Ask the shell for the icon (`icon_only`) or the thumbnail of `path`,
/// at `size` physical pixels. This is the same source Explorer uses, so
/// thumbnail handlers installed by other apps (PSD, video codecs...) work.
pub fn shell_image(path: &Path, size: u32, icon_only: bool) -> Option<Rgba> {
    ensure_com();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None).ok()?;
        let flags: SIIGBF = if icon_only { SIIGBF_ICONONLY } else { SIIGBF_RESIZETOFIT };
        let size = SIZE { cx: size as i32, cy: size as i32 };
        let bitmap = factory.GetImage(size, flags).ok()?;
        let image = hbitmap_to_rgba(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        image
    }
}

/// The generic icon for a file type (or a folder), for items that do not
/// exist on disk, such as files inside archives. 16 px or 32 px.
pub fn type_icon(ext: &str, is_dir: bool, large: bool) -> Option<Rgba> {
    use windows::Win32::UI::Shell::{SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};
    ensure_com();
    let (probe, attrs) = if is_dir {
        ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
    } else {
        (format!("file.{ext}"), FILE_ATTRIBUTE_NORMAL)
    };
    let w = wide(&probe);
    let mut info = SHFILEINFOW::default();
    let size_flag = if large { SHGFI_LARGEICON } else { SHGFI_SMALLICON };
    unsafe {
        let ok = SHGetFileInfoW(
            PCWSTR(w.as_ptr()),
            attrs,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | size_flag | SHGFI_USEFILEATTRIBUTES,
        );
        if ok == 0 || info.hIcon.is_invalid() {
            return None;
        }
        let mut ii = ICONINFO::default();
        let result = if GetIconInfo(info.hIcon, &mut ii).is_ok() {
            let img = hbitmap_to_rgba(ii.hbmColor);
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
            img
        } else {
            None
        };
        let _ = DestroyIcon(info.hIcon);
        // Icon bitmaps carry straight alpha; the UI expects premultiplied.
        result.map(|mut img| {
            for p in img.pixels.chunks_exact_mut(4) {
                let a = p[3] as u16;
                for c in &mut p[..3] {
                    *c = ((*c as u16 * a) / 255) as u8;
                }
            }
            img
        })
    }
}

unsafe fn hbitmap_to_rgba(bitmap: HBITMAP) -> Option<Rgba> {
    let mut bm = BITMAP::default();
    let got = GetObjectW(
        HGDIOBJ(bitmap.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut BITMAP as *mut _),
    );
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());

    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // negative: top-down rows
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let dc = CreateCompatibleDC(None);
    let lines = GetDIBits(
        dc,
        bitmap,
        0,
        h as u32,
        Some(pixels.as_mut_ptr() as *mut _),
        &mut info,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(dc);
    if lines == 0 {
        return None;
    }
    // BGRA -> RGBA. Bitmaps without any alpha are fully opaque.
    let has_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
    for p in pixels.chunks_exact_mut(4) {
        p.swap(0, 2);
        if !has_alpha {
            p[3] = 255;
        }
    }
    Some(Rgba { width: w as u32, height: h as u32, pixels })
}

// ---------------------------------------------------------------------------
// Names and types
// ---------------------------------------------------------------------------

/// The "Type" column text ("Text Document", "File folder"...), cached per extension.
pub fn type_name(ext: &str, is_dir: bool) -> Arc<str> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<str>>>> = OnceLock::new();
    let key = if is_dir { "\0dir".to_string() } else { ext.to_string() };
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(&key) {
        return v.clone();
    }
    let (probe, attrs) = if is_dir {
        ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
    } else if ext.is_empty() {
        ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
    } else {
        (format!("file.{ext}"), FILE_ATTRIBUTE_NORMAL)
    };
    let mut name = file_info_string(&probe, attrs, true);
    if name.is_empty() {
        name = if is_dir {
            "File folder".into()
        } else if ext.is_empty() {
            "File".into()
        } else {
            format!("{} File", ext.to_uppercase())
        };
    }
    let name: Arc<str> = name.into();
    cache.lock().unwrap().insert(key, name.clone());
    name
}

/// Explorer's display name of a path, e.g. "Local Disk (C:)" for `C:\`.
pub fn display_name(path: &Path) -> String {
    let p = path.to_string_lossy();
    file_info_string(&p, FILE_FLAGS_AND_ATTRIBUTES(0), false)
}

fn file_info_string(path: &str, attrs: FILE_FLAGS_AND_ATTRIBUTES, type_name: bool) -> String {
    ensure_com();
    let w = wide(path);
    let mut info = SHFILEINFOW::default();
    let flags = if type_name {
        SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES
    } else {
        SHGFI_DISPLAYNAME
    };
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(w.as_ptr()),
            attrs,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if ok == 0 {
        return String::new();
    }
    if type_name {
        from_wide(&info.szTypeName)
    } else {
        from_wide(&info.szDisplayName)
    }
}

/// Natural ("logical") ordering, identical to Explorer's: file2 < file10.
/// Both slices must be null-terminated UTF-16.
pub fn compare_logical(a: &[u16], b: &[u16]) -> std::cmp::Ordering {
    let r = unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) };
    r.cmp(&0)
}

/// Short date + time in the user's locale, e.g. "14/12/2026 11:14".
pub fn format_time(t: SystemTime) -> String {
    let Ok(since) = t.duration_since(UNIX_EPOCH) else {
        return String::new();
    };
    let ticks = since.as_nanos() / 100 + 116_444_736_000_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    unsafe {
        let mut utc = SYSTEMTIME::default();
        if FileTimeToSystemTime(&ft, &mut utc).is_err() {
            return String::new();
        }
        let mut local = SYSTEMTIME::default();
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            local = utc;
        }
        let mut date = [0u16; 80];
        let mut time = [0u16; 80];
        GetDateFormatEx(PCWSTR::null(), DATE_SHORTDATE, Some(&local), PCWSTR::null(), Some(&mut date), PCWSTR::null());
        GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&local), PCWSTR::null(), Some(&mut time));
        format!("{} {}", from_wide(&date), from_wide(&time))
    }
}

// ---------------------------------------------------------------------------
// Known folders and drives
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KnownFolder {
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    Profile,
    RoamingAppData,
}

impl KnownFolder {
    pub const QUICK_ACCESS: [KnownFolder; 6] = [
        KnownFolder::Desktop,
        KnownFolder::Downloads,
        KnownFolder::Documents,
        KnownFolder::Pictures,
        KnownFolder::Music,
        KnownFolder::Videos,
    ];

    pub fn label(self) -> &'static str {
        match self {
            KnownFolder::Desktop => "Desktop",
            KnownFolder::Downloads => "Downloads",
            KnownFolder::Documents => "Documents",
            KnownFolder::Pictures => "Pictures",
            KnownFolder::Music => "Music",
            KnownFolder::Videos => "Videos",
            KnownFolder::Profile => "Home",
            KnownFolder::RoamingAppData => "AppData",
        }
    }

    fn guid(self) -> &'static GUID {
        match self {
            KnownFolder::Desktop => &FOLDERID_Desktop,
            KnownFolder::Downloads => &FOLDERID_Downloads,
            KnownFolder::Documents => &FOLDERID_Documents,
            KnownFolder::Pictures => &FOLDERID_Pictures,
            KnownFolder::Music => &FOLDERID_Music,
            KnownFolder::Videos => &FOLDERID_Videos,
            KnownFolder::Profile => &FOLDERID_Profile,
            KnownFolder::RoamingAppData => &FOLDERID_RoamingAppData,
        }
    }

    pub fn path(self) -> Option<PathBuf> {
        ensure_com();
        unsafe {
            let p = SHGetKnownFolderPath(self.guid(), KF_FLAG_DEFAULT, None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s.map(PathBuf::from)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    Ram,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub root: PathBuf,
    pub letter: char,
    /// Explorer-style name, e.g. "Local Disk (C:)".
    pub display: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
    pub filesystem: String,
}

/// All mounted drive letters. Can be slow for disconnected network drives:
/// call it off the UI thread.
pub fn drives() -> Vec<DriveInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let w = wide(&root);
        let kind = match unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } {
            2 => DriveKind::Removable,
            3 => DriveKind::Fixed,
            4 => DriveKind::Network,
            5 => DriveKind::Optical,
            6 => DriveKind::Ram,
            _ => DriveKind::Unknown,
        };
        let mut fs = [0u16; 64];
        let (mut total, mut free) = (0u64, 0u64);
        unsafe {
            let _ = GetVolumeInformationW(PCWSTR(w.as_ptr()), None, None, None, None, Some(&mut fs));
            let _ = GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), None, Some(&mut total), Some(&mut free));
        }
        let mut display = display_name(Path::new(&root));
        if display.is_empty() {
            display = format!("Drive ({letter}:)");
        }
        out.push(DriveInfo {
            root: PathBuf::from(root),
            letter,
            display,
            kind,
            total,
            free,
            filesystem: from_wide(&fs),
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Launching
// ---------------------------------------------------------------------------

fn shell_execute(verb: Option<&str>, file: &OsStr, dir: Option<&Path>) -> anyhow::Result<()> {
    ensure_com();
    let verb_w = verb.map(wide);
    let file_w = wide(file);
    let dir_w = dir.map(|d| wide(d.as_os_str()));
    let r = unsafe {
        ShellExecuteW(
            HWND::default(),
            verb_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            PCWSTR(file_w.as_ptr()),
            PCWSTR::null(),
            dir_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        anyhow::bail!("ShellExecute failed with code {}", r.0 as isize)
    }
}

/// Open a file with its default program (like double-clicking it).
pub fn open(path: &Path) -> anyhow::Result<()> {
    shell_execute(None, path.as_os_str(), path.parent())
}

/// Show the "Open with" chooser for a file.
pub fn open_with(path: &Path) -> anyhow::Result<()> {
    shell_execute(Some("openas"), path.as_os_str(), path.parent())
}

/// Run a command typed into the address bar (`cmd`, `notepad`, a URL...).
pub fn run(command: &str) -> anyhow::Result<()> {
    shell_execute(None, OsStr::new(command), None)
}

/// Show the standard Windows Properties dialog for a file, folder or drive.
pub fn show_properties(path: &Path) {
    ensure_com();
    let w = wide(path.as_os_str());
    unsafe {
        let _ = SHObjectProperties(HWND::default(), SHOP_FILEPATH, PCWSTR(w.as_ptr()), PCWSTR::null());
    }
}

/// Make native popup menus (right-click menus) follow dark mode. Uses the
/// undocumented uxtheme exports that Windows' own apps use; harmless if
/// they are missing.
pub fn enable_dark_menus() {
    use windows::core::{w, PCSTR};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(set_mode) = GetProcAddress(lib, PCSTR(135 as *const u8)) {
            let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            set_mode(2); // ForceDark
        }
        if let Some(flush) = GetProcAddress(lib, PCSTR(136 as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

/// The standard folder picker. Returns `None` if cancelled.
pub fn pick_folder(hwnd: isize, title: &str, start: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS};
    ensure_com();
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let t = wide(title);
        let _ = dlg.SetTitle(PCWSTR(t.as_ptr()));
        if let Some(s) = start {
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, windows::Win32::UI::Shell::IShellItem>(&HSTRING::from(s.as_os_str()), None) {
                let _ = dlg.SetFolder(&item);
            }
        }
        dlg.Show(HWND(hwnd as *mut _)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// The standard open-files dialog (multi-select).
pub fn pick_files(hwnd: isize, title: &str) -> Option<Vec<PathBuf>> {
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH, FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM};
    ensure_com();
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM).ok()?;
        let t = wide(title);
        let _ = dlg.SetTitle(PCWSTR(t.as_ptr()));
        dlg.Show(HWND(hwnd as *mut _)).ok()?;
        let items = dlg.GetResults().ok()?;
        let mut out = Vec::new();
        for i in 0..items.GetCount().ok()? {
            let Ok(item) = items.GetItemAt(i) else { continue };
            if let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                if let Ok(s) = p.to_string() {
                    out.push(PathBuf::from(s));
                }
                CoTaskMemFree(Some(p.0 as *const _));
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

/// Target of a `.lnk` shortcut, if it points at a file system path.
pub fn resolve_shortcut(path: &Path) -> Option<PathBuf> {
    ensure_com();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(path.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 2048];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let s = from_wide(&buf);
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

/// A plain information message box (used before the main window exists).
pub fn message_box(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONINFORMATION);
    }
}

/// The user's double-click time from Windows settings.
pub fn double_click_time() -> std::time::Duration {
    let ms = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    std::time::Duration::from_millis(if ms == 0 { 500 } else { ms as u64 })
}

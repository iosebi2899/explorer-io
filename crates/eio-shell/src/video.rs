//! Video and audio playback with Media Foundation's MFPlay.
//!
//! The video is rendered by MFPlay into a child window that we create inside
//! the app's main window and move over the egui rectangle that should show
//! it. Controls are drawn by egui; this module only exposes the player.
//! Audio files use the same player with the child window left hidden.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use windows::core::{w, Interface, GUID, HRESULT, HSTRING, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::{
    BOOL, COLORREF, E_NOINTERFACE, E_POINTER, FALSE, HINSTANCE, HWND, LPARAM, LRESULT, S_OK,
    SIZE, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::Media::MediaFoundation::{
    IMFPMediaItem, IMFPMediaPlayer, IMFPMediaPlayerCallback, MFPCreateMediaPlayer, MFStartup,
    MFVideoARMode_PreservePicture, MFP_EVENT_TYPE, MFP_EVENT_TYPE_ERROR,
    MFP_EVENT_TYPE_MEDIAITEM_SET, MFP_MEDIAPLAYER_STATE, MFP_MEDIAPLAYER_STATE_EMPTY,
    MFP_MEDIAPLAYER_STATE_PLAYING, MFP_MEDIAPLAYER_STATE_SHUTDOWN, MFP_OPTION_NONE,
    MFP_POSITIONTYPE_100NS, MFSTARTUP_FULL, MF_VERSION,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LoadCursorW, RegisterClassW, SetWindowPos,
    ShowWindow, HWND_TOP, IDC_ARROW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WINDOW_EX_STYLE,
    WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DISABLED,
};

const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp",
    "3g2", "asf",
];
const AUDIO_EXTS: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "wma"];

fn ext_lower(path: &Path) -> Option<String> {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

/// Whether `path` looks like a video file (by extension).
pub fn is_video(path: &Path) -> bool {
    ext_lower(path).is_some_and(|e| VIDEO_EXTS.contains(&e.as_str()))
}

/// Whether `path` looks like a video or audio file (by extension).
pub fn is_media(path: &Path) -> bool {
    ext_lower(path).is_some_and(|e| VIDEO_EXTS.contains(&e.as_str()) || AUDIO_EXTS.contains(&e.as_str()))
}

/// `MFStartup` once per process.
fn ensure_mf() -> windows::core::Result<()> {
    static STARTED: OnceLock<Result<(), HRESULT>> = OnceLock::new();
    let r = STARTED.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| e.code()) });
    r.map_err(windows::core::Error::from)
}

/// Human-readable text for a Media Foundation failure.
fn describe(hr: HRESULT) -> String {
    let friendly = match hr.0 as u32 {
        0xC00D36C4 => Some("This file type is not supported"),
        0xC00D36B4 | 0xC00D36B9 => Some("This media format is not supported"),
        0xC00D5212 => Some("No codec is installed for this media"),
        0xC00D36C3 => Some("This location is not supported"),
        0xC00D3E85 => Some("The file is protected (DRM)"),
        0x80070002 | 0x80070003 => Some("The file was not found"),
        0x80070005 => Some("Access denied"),
        _ => None,
    };
    let detail = windows::core::Error::from(hr).message().to_string();
    let detail = detail.trim();
    match friendly {
        Some(f) => format!("{f} (0x{:08X})", hr.0 as u32),
        None if detail.is_empty() => format!("Playback failed (0x{:08X})", hr.0 as u32),
        None => format!("{detail} (0x{:08X})", hr.0 as u32),
    }
}

// ---------------------------------------------------------------------------
// Child window
// ---------------------------------------------------------------------------

const CLASS_NAME: PCWSTR = w!("ExplorerIoVideoHost");

/// The video window never takes focus or the mouse: clicks and the wheel
/// fall through to the app window underneath, so egui keeps the keyboard
/// and its controls keep working.
unsafe extern "system" fn host_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const HTTRANSPARENT: isize = -1;
    const MA_NOACTIVATE: isize = 3;
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default() }
}

fn register_class() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| unsafe {
        let brush: HBRUSH = CreateSolidBrush(COLORREF(0x101010));
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_wndproc),
            hInstance: instance(),
            lpszClassName: CLASS_NAME,
            hbrBackground: brush,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
}

// ---------------------------------------------------------------------------
// MFPlay callback (hand-written COM object)
// ---------------------------------------------------------------------------

/// State shared between the player wrapper and its callback.
#[derive(Default)]
struct Shared {
    error: Mutex<Option<String>>,
    /// Start playback as soon as the media item has been set.
    play_when_set: AtomicBool,
}

/// Layout of `MFP_EVENT_HEADER` (we only read the plain fields).
#[repr(C)]
struct EventHeader {
    event_type: MFP_EVENT_TYPE,
    hr_event: HRESULT,
    player: *mut c_void,
    state: MFP_MEDIAPLAYER_STATE,
    property_store: *mut c_void,
}

#[repr(C)]
struct CallbackVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    on_media_player_event: unsafe extern "system" fn(*mut c_void, *const EventHeader),
}

#[repr(C)]
struct Callback {
    vtbl: *const CallbackVtbl,
    refs: AtomicU32,
    shared: Arc<Shared>,
}

static CALLBACK_VTBL: CallbackVtbl = CallbackVtbl {
    query_interface: cb_query_interface,
    add_ref: cb_add_ref,
    release: cb_release,
    on_media_player_event: cb_on_event,
};

unsafe extern "system" fn cb_query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let iid = &*iid;
    if *iid == windows::core::IUnknown::IID || *iid == IMFPMediaPlayerCallback::IID {
        cb_add_ref(this);
        *out = this;
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn cb_add_ref(this: *mut c_void) -> u32 {
    (*(this as *const Callback)).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn cb_release(this: *mut c_void) -> u32 {
    let left = (*(this as *const Callback)).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(this as *mut Callback));
    }
    left
}

unsafe extern "system" fn cb_on_event(this: *mut c_void, header: *const EventHeader) {
    if header.is_null() {
        return;
    }
    let cb = &*(this as *const Callback);
    let h = &*header;
    if h.hr_event.is_err() || h.event_type == MFP_EVENT_TYPE_ERROR {
        let code = if h.hr_event.is_err() { h.hr_event } else { HRESULT(0x80004005u32 as i32) };
        if let Ok(mut e) = cb.shared.error.lock() {
            if e.is_none() {
                *e = Some(describe(code));
            }
        }
        return;
    }
    if h.event_type == MFP_EVENT_TYPE_MEDIAITEM_SET && cb.shared.play_when_set.swap(false, Ordering::AcqRel) {
        if let Some(player) = IMFPMediaPlayer::from_raw_borrowed(&h.player) {
            let _ = player.Play();
        }
    }
}

fn new_callback(shared: Arc<Shared>) -> IMFPMediaPlayerCallback {
    let raw = Box::into_raw(Box::new(Callback {
        vtbl: &CALLBACK_VTBL,
        refs: AtomicU32::new(1),
        shared,
    }));
    // Takes over the initial reference.
    unsafe { IMFPMediaPlayerCallback::from_raw(raw as *mut c_void) }
}

// ---------------------------------------------------------------------------
// Player
// ---------------------------------------------------------------------------

/// A video or audio player rendering into a child window of the app.
/// All methods must be called on the UI thread that created it.
pub struct VideoPlayer {
    hwnd: HWND,
    player: Option<IMFPMediaPlayer>,
    item: Option<IMFPMediaItem>,
    shared: Arc<Shared>,
    /// Error reported synchronously while opening.
    open_error: Option<String>,
    /// Aspect ratio mode and border colour applied (needs a video stream).
    video_configured: bool,
}

impl VideoPlayer {
    /// Create a hidden child window in `parent` and start loading `path`.
    /// `autoplay`: start playing once ready.
    ///
    /// Returns `Err` only if the window or the player itself cannot be
    /// created. A file that cannot be played still returns `Ok`; check
    /// [`VideoPlayer::error`].
    pub fn open(parent: isize, path: &Path, autoplay: bool) -> windows::core::Result<Self> {
        crate::ensure_com();
        ensure_mf()?;
        register_class();
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS_NAME,
                w!(""),
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_DISABLED,
                0,
                0,
                0,
                0,
                HWND(parent as *mut _),
                None,
                instance(),
                None,
            )?
        };

        let shared = Arc::new(Shared::default());
        let callback = new_callback(shared.clone());
        let mut player: Option<IMFPMediaPlayer> = None;
        let created = unsafe {
            MFPCreateMediaPlayer(PCWSTR::null(), FALSE, MFP_OPTION_NONE, &callback, hwnd, Some(&mut player))
        };
        let player = match created.and_then(|_| player.ok_or_else(|| windows::core::Error::from(E_POINTER))) {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };

        let mut this = VideoPlayer {
            hwnd,
            player: Some(player),
            item: None,
            shared,
            open_error: None,
            video_configured: false,
        };

        let url = HSTRING::from(path.as_os_str());
        let p = this.player.as_ref().unwrap();
        let mut item: Option<IMFPMediaItem> = None;
        let loaded = unsafe { p.CreateMediaItemFromURL(&url, TRUE, 0, Some(&mut item)) };
        match loaded.and_then(|_| item.ok_or_else(|| windows::core::Error::from(E_POINTER))) {
            Ok(item) => {
                this.shared.play_when_set.store(autoplay, Ordering::Release);
                if let Err(e) = unsafe { p.SetMediaItem(&item) } {
                    this.shared.play_when_set.store(false, Ordering::Release);
                    this.open_error = Some(describe(e.code()));
                }
                this.item = Some(item);
            }
            Err(e) => this.open_error = Some(describe(e.code())),
        }
        Ok(this)
    }

    fn state(&self) -> MFP_MEDIAPLAYER_STATE {
        self.player
            .as_ref()
            .and_then(|p| unsafe { p.GetState() }.ok())
            .unwrap_or(MFP_MEDIAPLAYER_STATE_SHUTDOWN)
    }

    /// Place the video in the parent's client area, in physical pixels.
    /// Shows the child window (unless the file has no video) and refreshes
    /// the picture.
    pub fn set_rect(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 || !self.has_video() {
            self.hide();
            return;
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOP, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        let Some(p) = self.player.as_ref() else { return };
        unsafe {
            if !self.video_configured {
                let a = p.SetAspectRatioMode(MFVideoARMode_PreservePicture.0 as u32);
                let b = p.SetBorderColor(COLORREF(0x101010));
                self.video_configured = a.is_ok() && b.is_ok();
            }
            let _ = p.UpdateVideo();
        }
    }

    /// Hide the child window (playback continues).
    pub fn hide(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn play(&mut self) {
        let Some(p) = self.player.as_ref() else { return };
        if self.state() == MFP_MEDIAPLAYER_STATE_EMPTY {
            // The media item is still being set: play once it is.
            self.shared.play_when_set.store(true, Ordering::Release);
        } else {
            unsafe {
                let _ = p.Play();
            }
        }
    }

    pub fn pause(&mut self) {
        self.shared.play_when_set.store(false, Ordering::Release);
        if let Some(p) = self.player.as_ref() {
            unsafe {
                let _ = p.Pause();
            }
        }
    }

    pub fn is_playing(&self) -> bool {
        self.state() == MFP_MEDIAPLAYER_STATE_PLAYING
    }

    pub fn position(&self) -> Option<Duration> {
        let p = self.player.as_ref()?;
        if self.state() == MFP_MEDIAPLAYER_STATE_EMPTY {
            return None;
        }
        let v = unsafe { p.GetPosition(&MFP_POSITIONTYPE_100NS) }.ok()?;
        hns_to_duration(&v)
    }

    pub fn duration(&self) -> Option<Duration> {
        let from_player = self
            .player
            .as_ref()
            .filter(|_| self.state() != MFP_MEDIAPLAYER_STATE_EMPTY)
            .and_then(|p| unsafe { p.GetDuration(&MFP_POSITIONTYPE_100NS) }.ok())
            .and_then(|v| hns_to_duration(&v));
        from_player.or_else(|| {
            let v = unsafe { self.item.as_ref()?.GetDuration(&MFP_POSITIONTYPE_100NS) }.ok()?;
            hns_to_duration(&v)
        })
    }

    pub fn seek(&mut self, to: Duration) {
        let Some(p) = self.player.as_ref() else { return };
        let mut hns = (to.as_nanos() / 100).min(i64::MAX as u128) as i64;
        if let Some(d) = self.duration() {
            hns = hns.min((d.as_nanos() / 100) as i64);
        }
        let v = PROPVARIANT::from(hns);
        unsafe {
            let _ = p.SetPosition(&MFP_POSITIONTYPE_100NS, &v);
        }
    }

    /// Volume, 0..1.
    pub fn set_volume(&mut self, v: f32) {
        if let Some(p) = self.player.as_ref() {
            unsafe {
                let _ = p.SetVolume(v.clamp(0.0, 1.0));
            }
        }
    }

    pub fn set_muted(&mut self, m: bool) {
        if let Some(p) = self.player.as_ref() {
            unsafe {
                let _ = p.SetMute(BOOL::from(m));
            }
        }
    }

    /// Whether the file has a (selected) video stream.
    pub fn has_video(&self) -> bool {
        let Some(item) = self.item.as_ref() else { return false };
        let (mut has, mut selected) = (BOOL(0), BOOL(0));
        unsafe { item.HasVideo(Some(&mut has), Some(&mut selected)) }.is_ok() && has.as_bool() && selected.as_bool()
    }

    /// Native video size if known.
    pub fn video_size(&self) -> Option<(u32, u32)> {
        let p = self.player.as_ref()?;
        let mut size = SIZE::default();
        unsafe { p.GetNativeVideoSize(Some(&mut size), None) }.ok()?;
        (size.cx > 0 && size.cy > 0).then_some((size.cx as u32, size.cy as u32))
    }

    /// Why the file cannot be played, if loading or playback failed.
    pub fn error(&self) -> Option<String> {
        self.open_error
            .clone()
            .or_else(|| self.shared.error.lock().ok().and_then(|e| e.clone()))
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.item = None;
        if let Some(p) = self.player.take() {
            unsafe {
                let _ = p.Shutdown();
            }
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn hns_to_duration(v: &PROPVARIANT) -> Option<Duration> {
    let hns = i64::try_from(v).ok()?;
    (hns >= 0).then(|| Duration::from_nanos(hns as u64 * 100))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

    #[test]
    fn media_extensions() {
        assert!(is_media(Path::new(r"C:\a\b.MP4")));
        assert!(is_video(Path::new("clip.mkv")));
        assert!(is_media(Path::new("song.mp3")));
        assert!(!is_video(Path::new("song.mp3")));
        assert!(!is_media(Path::new("notes.txt")));
        assert!(!is_media(Path::new("noext")));
    }

    #[test]
    fn plays_system_wav() {
        let media = Path::new(r"C:\Windows\Media");
        let wav = std::iter::once(media.join("Windows Notify.wav"))
            .chain(
                std::fs::read_dir(media)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"))),
            )
            .find(|p| p.is_file())
            .expect("no .wav in C:\\Windows\\Media");

        crate::ensure_com();
        let parent = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("video test"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                320,
                240,
                None,
                None,
                instance(),
                None,
            )
        }
        .expect("parent window");

        {
            let mut player = VideoPlayer::open(parent.0 as isize, &wav, false).expect("open");
            assert_eq!(player.error(), None);
            let d = player.duration().expect("duration");
            assert!(d > Duration::ZERO, "duration {d:?}");
            assert!(!player.has_video());
            player.set_rect(0, 0, 100, 100);
            player.set_volume(0.0);
            player.set_muted(true);
            player.hide();
        }
        unsafe {
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn reports_unsupported_file() {
        crate::ensure_com();
        let dir = std::env::temp_dir().join("eio-video-test");
        let _ = std::fs::create_dir_all(&dir);
        let bogus = dir.join("not-a-video.mp4");
        std::fs::write(&bogus, b"this is not a video file").unwrap();
        let parent = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("video test"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                320,
                240,
                None,
                None,
                instance(),
                None,
            )
        }
        .expect("parent window");
        {
            let player = VideoPlayer::open(parent.0 as isize, &bogus, true).expect("open");
            assert!(player.error().is_some());
            assert!(!player.is_playing());
        }
        unsafe {
            let _ = DestroyWindow(parent);
        }
        let _ = std::fs::remove_file(&bogus);
    }
}

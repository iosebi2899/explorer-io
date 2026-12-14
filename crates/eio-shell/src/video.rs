//! Video and audio playback with Media Foundation's Media Engine.
//!
//! The engine decodes on the GPU (Direct3D 11), so modern codecs work when
//! Windows has them (AV1, HEVC, VP9 via the Store extensions, as in the
//! Media Player app). It runs in "frame server" mode: the app asks for the
//! current picture with [`VideoPlayer::frame`], scaled on the GPU to the
//! size it will be drawn at, and draws it itself. There is no native video
//! window, so nothing can float above the app's own dialogs and menus.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use windows::core::{Interface, BSTR, GUID, HRESULT};
use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, HMODULE, RECT, S_OK};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
    IMFMediaEngineClassFactory, IMFMediaEngineNotify, MFARGB, MFCreateAttributes, MFCreateDXGIDeviceManager,
    MFStartup, MFSTARTUP_FULL, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER,
    MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY,     MF_MEDIA_ENGINE_EVENT_SEEKED, MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp",
    "3g2", "asf",
];
const AUDIO_EXTS: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "wma"];

/// Frames larger than this are scaled down on the GPU before reaching the CPU.
const MAX_FRAME: u32 = 2560;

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
        0xC00D5212 | 0xC00D36D5 => Some("No codec is installed for this media"),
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
// Direct3D 11 device shared by the players on the UI thread
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
}

fn create_gpu() -> windows::core::Result<Gpu> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let mut last = None;
    // Video support lets the engine use the GPU decoders; fall back without
    // it, then to the software rasteriser (no GPU: virtual machines, CI).
    let video = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let attempts = [
        (D3D_DRIVER_TYPE_HARDWARE, video),
        (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        (D3D_DRIVER_TYPE_WARP, video),
        (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
    ];
    for (driver, flags) in attempts {
        let (mut device, mut context) = (None, None);
        let r = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        match r {
            Ok(()) => {
                let (device, context): (ID3D11Device, ID3D11DeviceContext) =
                    (device.ok_or(windows::core::Error::from(E_POINTER))?, context.ok_or(windows::core::Error::from(E_POINTER))?);
                // The engine decodes on its own threads with this device.
                if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                    unsafe {
                        let _ = mt.SetMultithreadProtected(true);
                    }
                }
                let mut token = 0u32;
                let mut manager = None;
                unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
                let manager = manager.ok_or(windows::core::Error::from(E_POINTER))?;
                unsafe { manager.ResetDevice(&device, token)? };
                return Ok(Gpu { device, context, manager });
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| windows::core::Error::from(E_POINTER)))
}

thread_local! {
    static GPU: RefCell<Option<Gpu>> = const { RefCell::new(None) };
}

fn gpu() -> windows::core::Result<Gpu> {
    GPU.with(|g| {
        if let Some(g) = g.borrow().as_ref() {
            return Ok(g.clone());
        }
        let new = create_gpu()?;
        *g.borrow_mut() = Some(new.clone());
        Ok(new)
    })
}

// ---------------------------------------------------------------------------
// IMFMediaEngineNotify (hand-written COM object)
// ---------------------------------------------------------------------------

/// State shared between the player and the engine's callback threads.
#[derive(Default)]
struct Shared {
    error: Mutex<Option<String>>,
    /// A new picture should be fetched even if the clock didn't tick
    /// (first frame, after a seek).
    refresh: AtomicBool,
    /// The first frame has been decoded (before that, frames are blank).
    first_frame: AtomicBool,
}

#[repr(C)]
struct NotifyVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    event_notify: unsafe extern "system" fn(*mut c_void, u32, usize, u32) -> HRESULT,
}

#[repr(C)]
struct Notify {
    vtbl: *const NotifyVtbl,
    refs: AtomicU32,
    shared: Arc<Shared>,
}

static NOTIFY_VTBL: NotifyVtbl = NotifyVtbl {
    query_interface: n_query_interface,
    add_ref: n_add_ref,
    release: n_release,
    event_notify: n_event_notify,
};

unsafe extern "system" fn n_query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let iid = &*iid;
    if *iid == windows::core::IUnknown::IID || *iid == IMFMediaEngineNotify::IID {
        n_add_ref(this);
        *out = this;
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn n_add_ref(this: *mut c_void) -> u32 {
    (*(this as *const Notify)).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn n_release(this: *mut c_void) -> u32 {
    let left = (*(this as *const Notify)).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(this as *mut Notify));
    }
    left
}

unsafe extern "system" fn n_event_notify(this: *mut c_void, event: u32, _param1: usize, param2: u32) -> HRESULT {
    let n = &*(this as *const Notify);
    let event = event as i32;
    if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 {
        // param2 is the HRESULT behind the error.
        let hr = if (param2 as i32) < 0 { HRESULT(param2 as i32) } else { HRESULT(0x80004005u32 as i32) };
        if let Ok(mut e) = n.shared.error.lock() {
            if e.is_none() {
                *e = Some(describe(hr));
            }
        }
    } else if event == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY.0 {
        n.shared.first_frame.store(true, Ordering::Release);
        n.shared.refresh.store(true, Ordering::Release);
    } else if event == MF_MEDIA_ENGINE_EVENT_SEEKED.0 {
        n.shared.refresh.store(true, Ordering::Release);
    }
    S_OK
}

fn new_notify(shared: Arc<Shared>) -> IMFMediaEngineNotify {
    let raw = Box::into_raw(Box::new(Notify { vtbl: &NOTIFY_VTBL, refs: AtomicU32::new(1), shared }));
    // Takes over the initial reference.
    unsafe { IMFMediaEngineNotify::from_raw(raw as *mut c_void) }
}

// ---------------------------------------------------------------------------
// Player
// ---------------------------------------------------------------------------

/// A decoded picture, RGBA, ready to upload as a texture.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Render target and CPU copy for one output size.
struct Surfaces {
    size: (u32, u32),
    target: ID3D11Texture2D,
    staging: ID3D11Texture2D,
}

/// A video or audio player. All methods must be called on the thread that
/// created it (the UI thread).
pub struct VideoPlayer {
    engine: Option<IMFMediaEngine>,
    gpu: Gpu,
    shared: Arc<Shared>,
    surfaces: Option<Surfaces>,
    /// Error reported synchronously while opening.
    open_error: Option<String>,
    /// Guessed from the extension until the engine knows.
    looks_like_video: bool,
}

const READY_HAVE_METADATA: u16 = 1;

impl VideoPlayer {
    /// Start loading `path`. `autoplay`: start playing once ready.
    ///
    /// Returns `Err` only if the player itself cannot be created. A file
    /// that cannot be played still returns `Ok`; check [`VideoPlayer::error`].
    pub fn open(path: &Path, autoplay: bool) -> windows::core::Result<Self> {
        crate::ensure_com();
        ensure_mf()?;
        let gpu = gpu()?;
        let shared = Arc::new(Shared::default());
        let notify = new_notify(shared.clone());
        let engine: IMFMediaEngine = unsafe {
            let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.ok_or(windows::core::Error::from(E_POINTER))?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &gpu.manager)?;
            attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
            factory.CreateInstance(0, &attrs)?
        };
        let mut this = VideoPlayer {
            engine: Some(engine),
            gpu,
            shared,
            surfaces: None,
            open_error: None,
            looks_like_video: is_video(path),
        };
        let e = this.engine.as_ref().unwrap();
        unsafe {
            let _ = e.SetAutoPlay(autoplay);
            // Decode the first frame right away so a paused video shows it.
            let _ = e.SetPreload(MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC);
            if let Err(err) = e.SetSource(&BSTR::from(path.to_string_lossy().as_ref())) {
                this.open_error = Some(describe(err.code()));
            }
        }
        Ok(this)
    }

    fn ready(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| unsafe { e.GetReadyState() } >= READY_HAVE_METADATA)
    }

    /// The current picture scaled to fit `w`×`h` pixels (aspect kept), when
    /// there is a new one: a new frame while playing, or the first frame,
    /// a seek, or a new size while paused. `None` means keep showing the
    /// previous picture.
    pub fn frame(&mut self, w: u32, h: u32) -> Option<Frame> {
        let engine = self.engine.as_ref()?;
        if !self.ready() || !unsafe { engine.HasVideo() }.as_bool() || !self.shared.first_frame.load(Ordering::Acquire) {
            return None;
        }
        // Fit the native size into the requested box, never upscaling.
        let (nw, nh) = self.video_size()?;
        let s = (w as f32 / nw as f32).min(h as f32 / nh as f32).min(1.0).min(MAX_FRAME as f32 / nw.max(nh) as f32);
        let (fw, fh) = (((nw as f32 * s).round() as u32).max(2) & !1, ((nh as f32 * s).round() as u32).max(2) & !1);

        let resized = self.surfaces.as_ref().is_none_or(|t| t.size != (fw, fh));
        // S_OK: a new frame is due; S_FALSE: nothing new since last time.
        let mut pts = 0i64;
        let ticked = unsafe { (Interface::vtable(engine).OnVideoStreamTick)(Interface::as_raw(engine), &mut pts) } == S_OK;
        let forced = self.shared.refresh.swap(false, Ordering::AcqRel);
        if !(ticked || forced || resized) {
            return None;
        }
        if resized {
            self.surfaces = Some(self.make_surfaces(fw, fh).ok()?);
        }
        let t = self.surfaces.as_ref()?;
        let dst = RECT { left: 0, top: 0, right: fw as i32, bottom: fh as i32 };
        let border = MFARGB { rgbBlue: 0x10, rgbGreen: 0x10, rgbRed: 0x10, rgbAlpha: 0xFF };
        if unsafe { engine.TransferVideoFrame(&t.target, None, &dst, Some(&border)) }.is_err() {
            // Not ready yet: try again next frame.
            self.shared.refresh.store(true, Ordering::Release);
            return None;
        }
        unsafe { self.gpu.context.CopyResource(&t.staging, &t.target) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { self.gpu.context.Map(&t.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.ok()?;
        let mut rgba = vec![0u8; (fw * fh * 4) as usize];
        unsafe {
            let src = mapped.pData as *const u8;
            for y in 0..fh as usize {
                let row = std::slice::from_raw_parts(src.add(y * mapped.RowPitch as usize), fw as usize * 4);
                let out = &mut rgba[y * fw as usize * 4..(y + 1) * fw as usize * 4];
                for (o, i) in out.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                    o[0] = i[2];
                    o[1] = i[1];
                    o[2] = i[0];
                    o[3] = 255;
                }
            }
            self.gpu.context.Unmap(&t.staging, 0);
        }
        Some(Frame { width: fw, height: fh, rgba })
    }

    fn make_surfaces(&self, w: u32, h: u32) -> windows::core::Result<Surfaces> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let (mut target, mut staging) = (None, None);
        unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut target))? };
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut staging))? };
        Ok(Surfaces {
            size: (w, h),
            target: target.ok_or(windows::core::Error::from(E_POINTER))?,
            staging: staging.ok_or(windows::core::Error::from(E_POINTER))?,
        })
    }

    pub fn play(&mut self) {
        let Some(e) = self.engine.as_ref() else { return };
        unsafe {
            if e.IsEnded().as_bool() {
                let _ = e.SetCurrentTime(0.0);
            }
            let _ = e.Play();
        }
    }

    pub fn pause(&mut self) {
        let Some(e) = self.engine.as_ref() else { return };
        unsafe {
            if !e.IsPaused().as_bool() {
                let _ = e.Pause();
            }
        }
    }

    pub fn is_playing(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| unsafe { !e.IsPaused().as_bool() && !e.IsEnded().as_bool() })
    }

    pub fn position(&self) -> Option<Duration> {
        let e = self.engine.as_ref()?;
        if !self.ready() {
            return None;
        }
        secs(unsafe { e.GetCurrentTime() })
    }

    pub fn duration(&self) -> Option<Duration> {
        let e = self.engine.as_ref()?;
        if !self.ready() {
            return None;
        }
        secs(unsafe { e.GetDuration() })
    }

    pub fn seek(&mut self, to: Duration) {
        let Some(e) = self.engine.as_ref() else { return };
        let mut t = to.as_secs_f64();
        if let Some(d) = self.duration() {
            t = t.min(d.as_secs_f64());
        }
        unsafe {
            let _ = e.SetCurrentTime(t);
        }
        self.shared.refresh.store(true, Ordering::Release);
    }

    /// Volume, 0..1.
    pub fn set_volume(&mut self, v: f32) {
        if let Some(e) = self.engine.as_ref() {
            unsafe {
                let _ = e.SetVolume(v.clamp(0.0, 1.0) as f64);
            }
        }
    }

    pub fn set_muted(&mut self, m: bool) {
        if let Some(e) = self.engine.as_ref() {
            unsafe {
                let _ = e.SetMuted(m);
            }
        }
    }

    /// Whether the file has video (a guess from the extension until loaded).
    pub fn has_video(&self) -> bool {
        match self.engine.as_ref() {
            Some(e) if self.ready() => unsafe { e.HasVideo() }.as_bool(),
            _ => self.looks_like_video,
        }
    }

    /// Native video size if known.
    pub fn video_size(&self) -> Option<(u32, u32)> {
        let e = self.engine.as_ref()?;
        let (mut cx, mut cy) = (0u32, 0u32);
        unsafe { e.GetNativeVideoSize(Some(&mut cx), Some(&mut cy)) }.ok()?;
        (cx > 0 && cy > 0).then_some((cx, cy))
    }

    /// Why the file cannot be played, if loading or playback failed.
    pub fn error(&self) -> Option<String> {
        if let Some(e) = self.open_error.clone().or_else(|| self.shared.error.lock().ok().and_then(|e| e.clone())) {
            return Some(e);
        }
        let err = unsafe { self.engine.as_ref()?.GetError() }.ok()?;
        let code = unsafe { err.GetErrorCode() };
        if code == 0 {
            return None;
        }
        Some(match unsafe { err.GetExtendedErrorCode() } {
            Err(e) => describe(e.code()),
            Ok(()) => match code {
                4 => "This media format is not supported".to_string(),
                3 => "The file could not be decoded".to_string(),
                _ => "Playback failed".to_string(),
            },
        })
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        if let Some(e) = self.engine.take() {
            unsafe {
                let _ = e.Shutdown();
            }
        }
    }
}

fn secs(s: f64) -> Option<Duration> {
    (s.is_finite() && s >= 0.0).then(|| Duration::from_secs_f64(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn media_extensions() {
        assert!(is_media(Path::new(r"C:\a\b.MP4")));
        assert!(is_video(Path::new("clip.mkv")));
        assert!(is_media(Path::new("song.mp3")));
        assert!(!is_video(Path::new("song.mp3")));
        assert!(!is_media(Path::new("notes.txt")));
        assert!(!is_media(Path::new("noext")));
    }

    fn wait(player: &VideoPlayer, until: impl Fn(&VideoPlayer) -> bool) {
        let start = Instant::now();
        while !until(player) && player.error().is_none() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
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
        let Ok(mut player) = VideoPlayer::open(&wav, false) else {
            eprintln!("skipped: Media Foundation or Direct3D 11 is not available");
            return;
        };
        wait(&player, |p| p.duration().is_some());
        // Machines without a sound device (CI servers) can't open an audio
        // output: MF_E_TOPO_SINK_ACTIVATES_UNSUPPORTED (0xC00D36FA).
        if player.error().is_some_and(|e| e.contains("0xC00D36FA")) {
            eprintln!("skipped: no audio output device");
            return;
        }
        assert_eq!(player.error(), None);
        let d = player.duration().expect("duration");
        assert!(d > Duration::ZERO, "duration {d:?}");
        assert!(!player.has_video());
        assert!(player.frame(100, 100).is_none());
        player.set_volume(0.0);
        player.set_muted(true);
    }

    #[test]
    fn reports_unsupported_file() {
        let dir = std::env::temp_dir().join("eio-video-test");
        let _ = std::fs::create_dir_all(&dir);
        let bogus = dir.join("not-a-video.mp4");
        std::fs::write(&bogus, b"this is not a video file").unwrap();
        {
            let Ok(player) = VideoPlayer::open(&bogus, true) else {
                eprintln!("skipped: Media Foundation or Direct3D 11 is not available");
                return;
            };
            wait(&player, |_| false);
            assert!(player.error().is_some());
            assert!(!player.is_playing() || player.error().is_some());
        }
        let _ = std::fs::remove_file(&bogus);
    }

    /// Run with `EIO_TEST_VIDEO=<file> cargo test -- --ignored`: decodes a
    /// real video (for example AV1 or HEVC) and checks a frame arrives.
    #[test]
    #[ignore]
    fn decodes_a_video_frame() {
        let path = std::env::var_os("EIO_TEST_VIDEO").expect("set EIO_TEST_VIDEO");
        let mut player = VideoPlayer::open(Path::new(&path), false).expect("open");
        wait(&player, |p| p.video_size().is_some());
        assert_eq!(player.error(), None);
        println!("native size {:?}, duration {:?}", player.video_size(), player.duration());
        let start = Instant::now();
        let frame = loop {
            if let Some(f) = player.frame(640, 360) {
                break f;
            }
            assert!(player.error().is_none(), "{:?}", player.error());
            assert!(start.elapsed() < Duration::from_secs(10), "no frame");
            std::thread::sleep(Duration::from_millis(20));
        };
        let lit = frame.rgba.chunks_exact(4).filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 60).count();
        println!("frame {}x{}, {} of {} pixels not dark", frame.width, frame.height, lit, frame.width * frame.height);
        assert!(frame.width <= 640 && frame.height <= 360);
        assert!(lit > 0, "frame is all black");
        player.play();
        std::thread::sleep(Duration::from_millis(500));
        let pos = player.position().unwrap_or_default();
        println!("position after 0.5 s of playback: {pos:?}");
        assert!(pos > Duration::ZERO);
    }
}

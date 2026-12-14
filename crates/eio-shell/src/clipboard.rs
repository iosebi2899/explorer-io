//! File clipboard compatible with Explorer: `CF_HDROP` plus the
//! "Preferred DropEffect" format that marks a cut.

use std::path::PathBuf;

use windows::core::w;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

const CF_HDROP: u32 = 15;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const DROPEFFECT_LINK: u32 = 4;

fn drop_effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

fn open() -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    false
}

unsafe fn global_from(bytes: &[u8]) -> anyhow::Result<HGLOBAL> {
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
    let p = GlobalLock(h) as *mut u8;
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    let _ = GlobalUnlock(h);
    Ok(h)
}

/// Put files on the clipboard; `cut` makes a paste move them.
pub fn set_files(paths: &[PathBuf], cut: bool) -> anyhow::Result<()> {
    // DROPFILES header: pFiles (offset), pt.x, pt.y, fNC, fWide.
    let mut bytes: Vec<u8> = Vec::new();
    for v in [20u32, 0, 0, 0, 1] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    for p in paths {
        for c in crate::wide(p.as_os_str()) {
            bytes.extend_from_slice(&c.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&[0, 0]);
    let effect = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY | DROPEFFECT_LINK };

    if !open() {
        anyhow::bail!("The clipboard is in use by another program");
    }
    let result = unsafe {
        (|| -> anyhow::Result<()> {
            EmptyClipboard()?;
            let files = global_from(&bytes)?;
            SetClipboardData(CF_HDROP, HANDLE(files.0))?;
            let eff = global_from(&effect.to_le_bytes())?;
            SetClipboardData(drop_effect_format(), HANDLE(eff.0))?;
            Ok(())
        })()
    };
    unsafe {
        let _ = CloseClipboard();
    }
    result
}

pub fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP).is_ok() }
}

/// Files on the clipboard and whether they were cut.
pub fn get_files() -> Option<(Vec<PathBuf>, bool)> {
    if !has_files() || !open() {
        return None;
    }
    let out = unsafe {
        (|| {
            let h = GetClipboardData(CF_HDROP).ok()?;
            let hdrop = HDROP(h.0);
            let n = DragQueryFileW(hdrop, u32::MAX, None);
            let mut files = Vec::new();
            for i in 0..n {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                files.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            let mut cut = false;
            if let Ok(e) = GetClipboardData(drop_effect_format()) {
                let g = HGLOBAL(e.0);
                let p = GlobalLock(g) as *const u32;
                if !p.is_null() {
                    cut = (*p & DROPEFFECT_MOVE) != 0 && (*p & DROPEFFECT_COPY) == 0;
                    let _ = GlobalUnlock(g);
                }
            }
            Some((files, cut))
        })()
    };
    unsafe {
        let _ = CloseClipboard();
    }
    out
}

/// Empty the clipboard (after a cut has been pasted).
pub fn clear() {
    if open() {
        unsafe {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

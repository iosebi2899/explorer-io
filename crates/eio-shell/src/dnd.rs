//! Dragging files out of the app (to Explorer, the desktop, other apps or
//! back into the app), plus cursor and keyboard state helpers for drops.

use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::SHDoDragDrop;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::pidl;

/// Start a modal OLE drag of `paths`. Returns the effect the target chose
/// (0 = cancelled, 1 = copy, 2 = move, 4 = link).
pub fn drag_files(paths: &[PathBuf], hwnd: isize) -> anyhow::Result<u32> {
    let hwnd = HWND(hwnd as *mut _);
    let (folder, _pidls, children) = pidl::parent_and_children(paths)?;
    unsafe {
        let data: IDataObject = folder.GetUIObjectOf(hwnd, &children, None)?;
        // No IDropSource: the shell supplies one with the standard drag image.
        let effect: DROPEFFECT = SHDoDragDrop(hwnd, &data, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)?;
        Ok(effect.0)
    }
}

/// Mouse position in window client pixels (physical), even during an OLE
/// drag when the window gets no mouse-move messages.
pub fn cursor_in_window(hwnd: isize) -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;
        if !ScreenToClient(HWND(hwnd as *mut _), &mut pt).as_bool() {
            return None;
        }
        Some((pt.x, pt.y))
    }
}

/// (Ctrl, Shift) held right now.
pub fn modifier_keys() -> (bool, bool) {
    unsafe { (GetKeyState(VK_CONTROL.0 as i32) < 0, GetKeyState(VK_SHIFT.0 as i32) < 0) }
}

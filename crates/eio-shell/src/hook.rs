//! A window subclass that notices Ctrl+V even when the clipboard holds
//! files only (the UI toolkit only reports text pastes).

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN;

static PASTE: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_KEYDOWN && wp.0 == 'V' as usize {
        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
        let alt = GetKeyState(VK_MENU.0 as i32) < 0;
        if ctrl && !shift && !alt {
            PASTE.store(true, Ordering::SeqCst);
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

pub fn install(hwnd: isize) {
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(proc), 0x5E11, 0);
    }
}

/// True once per Ctrl+V press.
pub fn take_paste() -> bool {
    PASTE.swap(false, Ordering::SeqCst)
}

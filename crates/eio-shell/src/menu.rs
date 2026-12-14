//! The real Windows right-click menu (`IContextMenu`), including entries
//! added by other programs (7-Zip, VS Code, Git...), with room for the
//! app's own items at the top.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use windows::core::{Interface, PCSTR, PCWSTR, PSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    DefSubclassProc, IContextMenu, IContextMenu2, IContextMenu3, RemoveWindowSubclass, SetWindowSubclass,
    CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, InsertMenuW, SetMenuDefaultItem, TrackPopupMenuEx, HMENU,
    MF_BYPOSITION, MF_POPUP, MF_SEPARATOR, MF_STRING, SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
};

use crate::pidl::{self, Pidl};
use crate::{ensure_com, wide};

const SHELL_FIRST: u32 = 1;
const SHELL_LAST: u32 = 0x7FFF;
/// Ids of the app's own items start here.
pub const EXTRA_FIRST: u32 = 0x8000;

const CMF_NORMAL: u32 = 0;
const CMF_EXPLORE: u32 = 0x4;
const CMF_CANRENAME: u32 = 0x10;
const CMF_EXTENDEDVERBS: u32 = 0x100;
const GCS_VERBW: u32 = 4;
const CMIC_MASK_UNICODE: u32 = 0x4000;
const CMIC_MASK_SHIFT_DOWN: u32 = 0x1000_0000;
const CMIC_MASK_PTINVOKE: u32 = 0x2000_0000;
const CMIC_MASK_CONTROL_DOWN: u32 = 0x4000_0000;

/// App-defined menu entries.
pub enum MenuItem {
    Item { id: u32, label: String, default: bool },
    Sub { label: String, items: Vec<MenuItem> },
    Separator,
}

impl MenuItem {
    pub fn item(id: u32, label: impl Into<String>) -> Self {
        MenuItem::Item { id, label: label.into(), default: false }
    }
}

/// What the user picked.
pub enum Picked {
    /// One of the app's items.
    Extra(u32),
    /// A shell command; `verb` is its canonical name ("open", "delete",
    /// "rename"...) when it has one. Run it with [`ContextMenu::invoke`]
    /// unless the app handles the verb itself.
    Shell { cmd: u32, verb: String },
}

thread_local! {
    static ACTIVE: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

unsafe extern "system" fn subclass_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        let handled = ACTIVE.with(|a| {
            let a = a.borrow();
            let cm = a.as_ref()?;
            if let Ok(cm3) = cm.cast::<IContextMenu3>() {
                let mut result = LRESULT(0);
                if cm3.HandleMenuMsg2(msg, wp, lp, Some(&mut result)).is_ok() {
                    return Some(result);
                }
            } else if let Ok(cm2) = cm.cast::<IContextMenu2>() {
                if cm2.HandleMenuMsg(msg, wp, lp).is_ok() {
                    return Some(LRESULT(0));
                }
            }
            None
        });
        if let Some(r) = handled {
            return r;
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

pub struct ContextMenu {
    cm: IContextMenu,
    hmenu: HMENU,
    hwnd: HWND,
    dir: Option<Vec<u16>>,
    _pidls: Vec<Pidl>,
}

impl ContextMenu {
    /// Menu for items (all in one folder).
    pub fn for_items(hwnd: isize, paths: &[PathBuf], extended: bool) -> anyhow::Result<Self> {
        ensure_com();
        let hwnd = HWND(hwnd as *mut _);
        let (folder, pidls, children) = pidl::parent_and_children(paths)?;
        let cm: IContextMenu = unsafe { folder.GetUIObjectOf(hwnd, &children, None)? };
        let dir = paths[0].parent().map(|d| wide(d.as_os_str()));
        Self::build(cm, hwnd, dir, pidls, CMF_CANRENAME, extended)
    }

    /// Menu for a folder's empty space (New, Paste, Open in Terminal...).
    pub fn for_background(hwnd: isize, folder: &Path, extended: bool) -> anyhow::Result<Self> {
        ensure_com();
        let hwnd = HWND(hwnd as *mut _);
        let (f, pidl) = pidl::folder(folder)?;
        let cm: IContextMenu = unsafe { f.CreateViewObject(hwnd)? };
        Self::build(cm, hwnd, Some(wide(folder.as_os_str())), vec![pidl], 0, extended)
    }

    fn build(cm: IContextMenu, hwnd: HWND, dir: Option<Vec<u16>>, pidls: Vec<Pidl>, flags: u32, extended: bool) -> anyhow::Result<Self> {
        unsafe {
            let hmenu = CreatePopupMenu()?;
            let mut f = CMF_NORMAL | CMF_EXPLORE | flags;
            if extended {
                f |= CMF_EXTENDEDVERBS;
            }
            if let Err(e) = cm.QueryContextMenu(hmenu, 0, SHELL_FIRST, SHELL_LAST, f) {
                let _ = DestroyMenu(hmenu);
                return Err(e.into());
            }
            Ok(Self { cm, hmenu, hwnd, dir, _pidls: pidls })
        }
    }

    /// Insert the app's items at the top, followed by a separator.
    pub fn add_extras(&self, items: &[MenuItem]) {
        unsafe {
            let mut pos = 0;
            insert(self.hmenu, &mut pos, items);
            if !items.is_empty() {
                let _ = InsertMenuW(self.hmenu, pos, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
            }
        }
    }

    /// Show the menu at the mouse cursor (modal) and return the choice.
    pub fn track(&self) -> Option<Picked> {
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            ACTIVE.with(|a| *a.borrow_mut() = Some(self.cm.clone()));
            let _ = SetWindowSubclass(self.hwnd, Some(subclass_proc), 0x5E10, 0);
            let cmd = TrackPopupMenuEx(self.hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, self.hwnd, None).0 as u32;
            let _ = RemoveWindowSubclass(self.hwnd, Some(subclass_proc), 0x5E10);
            ACTIVE.with(|a| *a.borrow_mut() = None);
            match cmd {
                0 => None,
                c if c >= EXTRA_FIRST => Some(Picked::Extra(c)),
                c => {
                    let mut buf = [0u8; 512];
                    let verb = match self.cm.GetCommandString((c - SHELL_FIRST) as usize, GCS_VERBW, None, PSTR(buf.as_mut_ptr()), (buf.len() / 2) as u32) {
                        Ok(()) => {
                            let w: Vec<u16> = buf.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
                            let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
                            String::from_utf16_lossy(&w[..end]).to_lowercase()
                        }
                        Err(_) => String::new(),
                    };
                    Some(Picked::Shell { cmd: c, verb })
                }
            }
        }
    }

    /// The command id of the first shell entry whose label contains
    /// `needle` (case-insensitive, & accelerators ignored), searching
    /// submenus too. Used to run "Send with Quick Share" directly.
    pub fn find_command(&self, needle: &str) -> Option<u32> {
        let needle = needle.to_lowercase();
        unsafe { find_in(self.hmenu, &needle, 0) }
    }

    /// Run a shell command picked from the menu.
    pub fn invoke(&self, cmd: u32) -> anyhow::Result<()> {
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let (ctrl, shift) = crate::dnd::modifier_keys();
            let mut mask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE;
            if ctrl {
                mask |= CMIC_MASK_CONTROL_DOWN;
            }
            if shift {
                mask |= CMIC_MASK_SHIFT_DOWN;
            }
            let offset = (cmd - SHELL_FIRST) as usize;
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: mask,
                hwnd: self.hwnd,
                lpVerb: PCSTR(offset as *const u8),
                lpVerbW: PCWSTR(offset as *const u16),
                lpDirectoryW: self.dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: pt,
                ..Default::default()
            };
            self.cm.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO)?;
            Ok(())
        }
    }
}

unsafe fn find_in(menu: HMENU, needle: &str, depth: u32) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemID, GetMenuStringW, GetSubMenu, MF_BYPOSITION as BYPOS};
    let n = GetMenuItemCount(menu);
    for i in 0..n.max(0) {
        let sub = GetSubMenu(menu, i);
        if !sub.is_invalid() {
            if depth < 2 {
                if let Some(c) = find_in(sub, needle, depth + 1) {
                    return Some(c);
                }
            }
            continue;
        }
        let mut buf = [0u16; 256];
        let len = GetMenuStringW(menu, i as u32, Some(&mut buf), BYPOS);
        if len <= 0 {
            continue;
        }
        let label = String::from_utf16_lossy(&buf[..len as usize]).replace('&', "").to_lowercase();
        if label.contains(needle) {
            let id = GetMenuItemID(menu, i);
            if (SHELL_FIRST..=SHELL_LAST).contains(&id) {
                return Some(id);
            }
        }
    }
    None
}

/// A native popup menu with only the app's own items (for things that are
/// not shell items, such as files inside an archive). Returns the picked id.
pub fn popup(hwnd: isize, items: &[MenuItem]) -> Option<u32> {
    unsafe {
        let hmenu = CreatePopupMenu().ok()?;
        let mut pos = 0;
        insert(hmenu, &mut pos, items);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let cmd = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, HWND(hwnd as *mut _), None).0 as u32;
        let _ = DestroyMenu(hmenu);
        (cmd != 0).then_some(cmd)
    }
}

unsafe fn insert(hmenu: HMENU, pos: &mut u32, items: &[MenuItem]) {
    for it in items {
        match it {
            MenuItem::Item { id, label, default } => {
                let w = wide(label);
                let _ = InsertMenuW(hmenu, *pos, MF_BYPOSITION | MF_STRING, *id as usize, PCWSTR(w.as_ptr()));
                if *default {
                    let _ = SetMenuDefaultItem(hmenu, *id, 0);
                }
            }
            MenuItem::Sub { label, items } => {
                if let Ok(sub) = CreatePopupMenu() {
                    let mut p = 0;
                    insert(sub, &mut p, items);
                    let w = wide(label);
                    let _ = InsertMenuW(hmenu, *pos, MF_BYPOSITION | MF_POPUP | MF_STRING, sub.0 as usize, PCWSTR(w.as_ptr()));
                }
            }
            MenuItem::Separator => {
                let _ = InsertMenuW(hmenu, *pos, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
            }
        }
        *pos += 1;
    }
}

impl Drop for ContextMenu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.hmenu);
        }
    }
}

#[cfg(test)]
mod tests {
    /// Run with `--ignored`: lists whether Quick Share is in this PC's menu.
    #[test]
    #[ignore]
    fn quick_share_entry() {
        let f = std::env::temp_dir().join("eio-menu-probe.txt");
        std::fs::write(&f, "x").unwrap();
        let m = super::ContextMenu::for_items(0, &[f.clone()], false).unwrap();
        println!("quick share: {:?}", m.find_command("quick share"));
        println!("nearby share: {:?}", m.find_command("nearby"));
        println!("send to: {:?}", m.find_command("send to"));
        drop(m);
        let _ = std::fs::remove_file(f);
    }
}

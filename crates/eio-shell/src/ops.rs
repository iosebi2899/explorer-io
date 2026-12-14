//! File operations through `IFileOperation`: the same engine Explorer uses,
//! so users get the native progress window, conflict dialog, elevation
//! prompt and Recycle Bin behaviour.

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName, FILEOPERATION_FLAGS,
};

use crate::{ensure_com, wide};

const FOF_RENAMEONCOLLISION: u32 = 0x0008;
const FOF_NOCONFIRMATION: u32 = 0x0010;
const FOF_ALLOWUNDO: u32 = 0x0040;
const FOF_NOCONFIRMMKDIR: u32 = 0x0200;
const FOFX_SHOWELEVATIONPROMPT: u32 = 0x0004_0000;
const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;

/// Outcome of an operation the user could cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpResult {
    Done,
    /// The user cancelled (some items may have been processed).
    Aborted,
}

fn item(p: &Path) -> anyhow::Result<IShellItem> {
    unsafe { Ok(SHCreateItemFromParsingName(&HSTRING::from(p.as_os_str()), None)?) }
}

fn operation(hwnd: isize, flags: u32) -> anyhow::Result<IFileOperation> {
    ensure_com();
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FILEOPERATION_FLAGS(flags | FOFX_SHOWELEVATIONPROMPT))?;
        if hwnd != 0 {
            op.SetOwnerWindow(HWND(hwnd as *mut _))?;
        }
        Ok(op)
    }
}

fn perform(op: &IFileOperation) -> anyhow::Result<OpResult> {
    unsafe {
        match op.PerformOperations() {
            Ok(()) => {}
            // ERROR_CANCELLED / E_ABORT: the user said stop.
            Err(e) if e.code().0 as u32 == 0x8007_04C7 || e.code().0 as u32 == 0x8000_4004 => {
                return Ok(OpResult::Aborted)
            }
            Err(e) => return Err(e.into()),
        }
        let aborted = op.GetAnyOperationsAborted()?.as_bool();
        Ok(if aborted { OpResult::Aborted } else { OpResult::Done })
    }
}

fn same_parent(srcs: &[PathBuf], dest: &Path) -> bool {
    srcs.iter().any(|s| s.parent() == Some(dest))
}

/// Copy items into `dest`. Copying into the same folder makes "x - Copy".
pub fn copy(srcs: &[PathBuf], dest: &Path, hwnd: isize) -> anyhow::Result<OpResult> {
    let mut flags = FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR;
    if same_parent(srcs, dest) {
        flags |= FOF_RENAMEONCOLLISION;
    }
    let op = operation(hwnd, flags)?;
    let target = item(dest)?;
    unsafe {
        for s in srcs {
            op.CopyItem(&item(s)?, &target, PCWSTR::null(), None)?;
        }
    }
    perform(&op)
}

/// Move items into `dest`.
pub fn move_to(srcs: &[PathBuf], dest: &Path, hwnd: isize) -> anyhow::Result<OpResult> {
    let op = operation(hwnd, FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR)?;
    let target = item(dest)?;
    unsafe {
        for s in srcs {
            if s.parent() == Some(dest) {
                continue;
            }
            op.MoveItem(&item(s)?, &target, PCWSTR::null(), None)?;
        }
    }
    perform(&op)
}

/// Move one item into `dest` under a new name (used by undo).
pub fn move_as(src: &Path, dest: &Path, name: &str, hwnd: isize) -> anyhow::Result<OpResult> {
    let op = operation(hwnd, FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR)?;
    let n = wide(name);
    unsafe {
        op.MoveItem(&item(src)?, &item(dest)?, PCWSTR(n.as_ptr()), None)?;
    }
    perform(&op)
}

/// Delete items: to the Recycle Bin (no prompt, like Explorer) or
/// permanently (with the standard confirmation).
pub fn delete(srcs: &[PathBuf], recycle: bool, hwnd: isize) -> anyhow::Result<OpResult> {
    let flags = if recycle { FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION } else { 0 };
    let op = operation(hwnd, flags)?;
    unsafe {
        for s in srcs {
            op.DeleteItem(&item(s)?, None)?;
        }
    }
    perform(&op)
}

/// Rename several items in one operation: `(path, new name)`.
pub fn rename(items: &[(PathBuf, String)], hwnd: isize) -> anyhow::Result<OpResult> {
    let op = operation(hwnd, FOF_ALLOWUNDO)?;
    unsafe {
        for (p, name) in items {
            let n = wide(name);
            op.RenameItem(&item(p)?, PCWSTR(n.as_ptr()), None)?;
        }
    }
    perform(&op)
}

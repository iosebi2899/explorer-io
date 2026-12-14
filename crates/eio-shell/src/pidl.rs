//! Item ID lists (PIDLs): how the shell names items.

use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{ILFindLastID, ILFree, IShellFolder, SHBindToParent, SHGetDesktopFolder, SHParseDisplayName};

use crate::{ensure_com, wide};

/// An owned absolute PIDL.
pub struct Pidl(pub *mut ITEMIDLIST);

impl Pidl {
    pub fn parse(p: &Path) -> anyhow::Result<Self> {
        ensure_com();
        let w = wide(p.as_os_str());
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None)? };
        Ok(Pidl(pidl))
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { ILFree(Some(self.0)) }
    }
}

/// The parent folder of `paths` (which must share one parent) and the
/// child PIDLs of each item, as `GetUIObjectOf` wants them. The returned
/// `Vec<Pidl>` owns the memory the child pointers point into.
pub fn parent_and_children(paths: &[PathBuf]) -> anyhow::Result<(IShellFolder, Vec<Pidl>, Vec<*const ITEMIDLIST>)> {
    anyhow::ensure!(!paths.is_empty(), "no items");
    let abs: Vec<Pidl> = paths.iter().map(|p| Pidl::parse(p)).collect::<anyhow::Result<_>>()?;
    unsafe {
        let folder: IShellFolder = SHBindToParent(abs[0].0, None)?;
        let children = abs.iter().map(|a| ILFindLastID(a.0) as *const ITEMIDLIST).collect();
        Ok((folder, abs, children))
    }
}

/// The `IShellFolder` of a folder path.
pub fn folder(path: &Path) -> anyhow::Result<(IShellFolder, Pidl)> {
    let pidl = Pidl::parse(path)?;
    unsafe {
        let desktop = SHGetDesktopFolder()?;
        // The desktop itself has an empty PIDL and cannot bind to itself.
        if (*pidl.0).mkid.cb == 0 {
            return Ok((desktop, pidl));
        }
        let f: IShellFolder = desktop.BindToObject(pidl.0, None)?;
        Ok((f, pidl))
    }
}

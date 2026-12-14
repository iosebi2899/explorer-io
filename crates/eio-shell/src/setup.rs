//! Per-user setup helpers: HKEY_CURRENT_USER registry values, Start menu
//! shortcuts and the shell's "associations changed" notice. Nothing here
//! needs administrator rights.

use std::path::Path;

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
    REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{IShellLinkW, SHChangeNotify, ShellLink, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

fn check(e: WIN32_ERROR) -> std::io::Result<()> {
    if e.is_ok() {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(e.0 as i32))
    }
}

fn create_key(subkey: &str) -> std::io::Result<HKEY> {
    let mut key = HKEY::default();
    unsafe {
        check(RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        ))?;
    }
    Ok(key)
}

/// Set a string value under HKCU\`subkey` (creating the key); `name` None
/// is the key's default value.
pub fn reg_set_string(subkey: &str, name: Option<&str>, value: &str) -> std::io::Result<()> {
    let key = create_key(subkey)?;
    let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2) };
    let name = name.map(HSTRING::from);
    let r = unsafe { RegSetValueExW(key, name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), 0, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    check(r)
}

pub fn reg_set_dword(subkey: &str, name: &str, value: u32) -> std::io::Result<()> {
    let key = create_key(subkey)?;
    let r = unsafe { RegSetValueExW(key, &HSTRING::from(name), 0, REG_DWORD, Some(&value.to_le_bytes())) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    check(r)
}

/// A string value under HKCU\`subkey`, or None if the key or value is missing.
pub fn reg_get_string(subkey: &str, name: Option<&str>) -> Option<String> {
    let name = name.map(HSTRING::from);
    let pname = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    let sub = HSTRING::from(subkey);
    unsafe {
        let mut len = 0u32;
        RegGetValueW(HKEY_CURRENT_USER, &sub, pname, RRF_RT_REG_SZ, None, None, Some(&mut len)).ok().ok()?;
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        RegGetValueW(HKEY_CURRENT_USER, &sub, pname, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
            .ok()
            .ok()?;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

/// Delete HKCU\`subkey` and everything under it. Missing is fine.
pub fn reg_delete_tree(subkey: &str) -> std::io::Result<()> {
    let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(subkey)) };
    if r == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(r)
}

/// Delete one value (None = the default value) under HKCU\`subkey`. Missing is fine.
pub fn reg_delete_value(subkey: &str, name: Option<&str>) -> std::io::Result<()> {
    let name = name.map(HSTRING::from);
    let pname = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(subkey), pname) };
    if r == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(r)
}

/// Write a .lnk shortcut at `lnk` that starts `target`.
pub fn create_shortcut(lnk: &Path, target: &Path, args: &str, description: &str) -> windows::core::Result<()> {
    crate::ensure_com();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        link.SetArguments(&HSTRING::from(args))?;
        link.SetDescription(&HSTRING::from(description))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)?;
    }
    Ok(())
}

/// Tell the shell that file/folder associations changed.
pub fn notify_assoc_changed() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_round_trip() {
        let key = format!("Software\\explorer-io-test-{}", std::process::id());
        reg_set_string(&format!("{key}\\sub"), None, "default").unwrap();
        reg_set_string(&format!("{key}\\sub"), Some("Name"), "C:\\x y\\z.exe").unwrap();
        reg_set_dword(&key, "Flag", 1).unwrap();
        assert_eq!(reg_get_string(&format!("{key}\\sub"), None).as_deref(), Some("default"));
        assert_eq!(reg_get_string(&format!("{key}\\sub"), Some("Name")).as_deref(), Some("C:\\x y\\z.exe"));
        reg_delete_value(&format!("{key}\\sub"), Some("Name")).unwrap();
        assert_eq!(reg_get_string(&format!("{key}\\sub"), Some("Name")), None);
        reg_delete_value(&format!("{key}\\sub"), Some("Name")).unwrap();
        reg_delete_tree(&key).unwrap();
        assert_eq!(reg_get_string(&format!("{key}\\sub"), None), None);
        reg_delete_tree(&key).unwrap(); // missing is fine
    }

    #[test]
    fn shortcut_is_written() {
        let dir = std::env::temp_dir().join(format!("eio-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lnk = dir.join("test.lnk");
        create_shortcut(&lnk, Path::new("C:\\Windows\\notepad.exe"), "", "test").unwrap();
        assert!(lnk.metadata().unwrap().len() > 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

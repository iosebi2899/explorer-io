//! Per-user install (no administrator rights) and Windows integration.
//!
//! Install copies the running exe to %LOCALAPPDATA%\Programs\explorer-io,
//! adds a Start menu shortcut, an "Apps & features" entry (uninstall runs
//! `explorer-io.exe --uninstall`) and an App Paths entry so Win+R
//! `explorer-io` works.
//!
//! Integration (both optional, both undone by uninstall):
//! - Win+E opens explorer-io: HKCU\Software\Classes\CLSID\{52205fd8-…}
//!   \shell\opennewwindow\command, the per-user override Windows checks
//!   before starting File Explorer.
//! - Folders open in explorer-io: an "Open in explorer-io" verb on
//!   Directory and Drive, made the default verb.

use std::path::{Path, PathBuf};

use eio_shell::setup::{
    create_shortcut, notify_assoc_changed, reg_delete_tree, reg_delete_value, reg_get_string, reg_set_dword, reg_set_string,
};

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\explorer-io";
const APP_PATHS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths\explorer-io.exe";
const WIN_E_CLSID: &str = r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const VERB: &str = "explorer-io";
/// Shell keys that get the "Open in explorer-io" verb.
const FOLDER_KINDS: [&str; 2] = [r"Software\Classes\Directory\shell", r"Software\Classes\Drive\shell"];

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

pub fn install_dir() -> PathBuf {
    local_app_data().join("Programs").join("explorer-io")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join("explorer-io.exe")
}

fn start_menu_link() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\explorer-io.lnk"))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn current_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("explorer-io.exe"))
}

/// Is this process the installed copy?
pub fn running_installed() -> bool {
    same_file(&current_exe(), &installed_exe())
}

pub fn is_installed() -> bool {
    installed_exe().exists() && reg_get_string(UNINSTALL_KEY, Some("DisplayName")).is_some()
}

/// The exe that integration should start: the installed copy if there is
/// one, else this exe.
pub fn target_exe() -> PathBuf {
    if installed_exe().exists() {
        installed_exe()
    } else {
        current_exe()
    }
}

fn quoted(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

fn err(what: &str, e: impl std::fmt::Display) -> String {
    format!("{what}: {e}")
}

/// When the installed copy runs, make Apps & features show its version
/// (it changes when the app updates itself).
pub fn refresh_version() {
    if running_installed() && reg_get_string(UNINSTALL_KEY, Some("DisplayVersion")).as_deref() != Some(env!("CARGO_PKG_VERSION")) {
        let _ = reg_set_string(UNINSTALL_KEY, Some("DisplayVersion"), env!("CARGO_PKG_VERSION"));
    }
}

/// Install (or update) this exe for the current user; returns the installed path.
pub fn install() -> Result<PathBuf, String> {
    let dir = install_dir();
    let exe = installed_exe();
    std::fs::create_dir_all(&dir).map_err(|e| err("Can't create the install folder", e))?;
    let me = current_exe();
    if !same_file(&me, &exe) {
        std::fs::copy(&me, &exe).map_err(|e| err("Can't copy explorer-io (is the installed copy running?)", e))?;
    }
    if let Some(lnk) = start_menu_link() {
        create_shortcut(&lnk, &exe, "", "Browse files and folders").map_err(|e| err("Can't create the Start menu shortcut", e))?;
    }
    let size_kb = exe.metadata().map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    let set = |name: &str, value: &str| reg_set_string(UNINSTALL_KEY, Some(name), value);
    (|| -> std::io::Result<()> {
        set("DisplayName", "explorer-io")?;
        set("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
        set("Publisher", "explorer-io")?;
        set("InstallLocation", &dir.display().to_string())?;
        set("DisplayIcon", &exe.display().to_string())?;
        set("UninstallString", &format!("{} --uninstall", quoted(&exe)))?;
        reg_set_dword(UNINSTALL_KEY, "NoModify", 1)?;
        reg_set_dword(UNINSTALL_KEY, "NoRepair", 1)?;
        reg_set_dword(UNINSTALL_KEY, "EstimatedSize", size_kb)?;
        reg_set_string(APP_PATHS_KEY, None, &exe.display().to_string())?;
        reg_set_string(APP_PATHS_KEY, Some("Path"), &dir.display().to_string())
    })()
    .map_err(|e| err("Can't register explorer-io", e))?;
    // Integration that was on keeps working, now pointing at the installed copy.
    if win_e_enabled() {
        let _ = set_win_e(true);
    }
    if folders_enabled() {
        let _ = set_open_folders(true);
    }
    Ok(exe)
}

/// Undo everything install and integration did. The program files are
/// removed a moment after this process exits; settings in
/// %APPDATA%\explorer-io are kept.
pub fn uninstall() -> Result<(), String> {
    set_win_e(false)?;
    set_open_folders(false)?;
    if let Some(lnk) = start_menu_link() {
        let _ = std::fs::remove_file(lnk);
    }
    reg_delete_tree(UNINSTALL_KEY).map_err(|e| err("Can't remove the uninstall entry", e))?;
    reg_delete_tree(APP_PATHS_KEY).map_err(|e| err("Can't remove the App Paths entry", e))?;
    let dir = install_dir();
    if dir.exists() {
        // The running exe can't delete itself: a hidden cmd waits, then removes the folder.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q {}", quoted(&dir));
        std::process::Command::new("cmd")
            .args(["/d", "/c"])
            .raw_arg(&script)
            .current_dir(std::env::temp_dir())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| err("Can't remove the program files", e))?;
    }
    Ok(())
}

fn win_e_command() -> String {
    format!(r"{WIN_E_CLSID}\shell\opennewwindow\command")
}

/// Does Win+E start explorer-io?
pub fn win_e_enabled() -> bool {
    reg_get_string(&win_e_command(), None).is_some_and(|c| c.to_lowercase().contains("explorer-io"))
}

pub fn set_win_e(on: bool) -> Result<(), String> {
    let r = if on {
        reg_set_string(&win_e_command(), None, &quoted(&target_exe()))
            .and_then(|_| reg_set_string(&win_e_command(), Some("DelegateExecute"), ""))
    } else if win_e_enabled() {
        // Only remove the override we made.
        reg_delete_tree(WIN_E_CLSID)
    } else {
        Ok(())
    };
    r.map_err(|e| err("Can't change the Win+E setting", e))
}

/// Do folders open in explorer-io by default?
pub fn folders_enabled() -> bool {
    FOLDER_KINDS.iter().all(|k| reg_get_string(k, None).as_deref() == Some(VERB))
}

pub fn set_open_folders(on: bool) -> Result<(), String> {
    let r = (|| -> std::io::Result<()> {
        for k in FOLDER_KINDS {
            let verb = format!(r"{k}\{VERB}");
            if on {
                reg_set_string(&verb, None, "Open in explorer-io")?;
                reg_set_string(&verb, Some("Icon"), &target_exe().display().to_string())?;
                reg_set_string(&format!(r"{verb}\command"), None, &format!("{} \"%1\"", quoted(&target_exe())))?;
                reg_set_string(k, None, VERB)?;
            } else {
                if reg_get_string(k, None).as_deref() == Some(VERB) {
                    reg_delete_value(k, None)?;
                }
                reg_delete_tree(&verb)?;
            }
        }
        Ok(())
    })();
    notify_assoc_changed();
    r.map_err(|e| err("Can't change how folders open", e))
}

/// Command-line handling before the window opens. Returns true if the
/// process should exit (it was an install/uninstall run).
///
/// `--install` takes optional switches, used by the setup program:
/// `--silent` (no message box), `--win-e` (Win+E opens explorer-io) and
/// `--open-folders` (folders open in explorer-io).
pub fn handle_cli(args: &[String]) -> bool {
    let has = |flag: &str| args.iter().skip(1).any(|a| a.eq_ignore_ascii_case(flag));
    let silent = has("--silent");
    let (title, text) = match args.first().map(String::as_str) {
        Some("--install") => match install().and_then(|exe| {
            if has("--win-e") {
                set_win_e(true)?;
            }
            if has("--open-folders") {
                set_open_folders(true)?;
            }
            Ok(exe)
        }) {
            Ok(exe) => ("explorer-io installed", format!("explorer-io is installed in\n{}\n\nFind it in the Start menu. Turn on Win+E in Settings (Ctrl+,).", exe.display())),
            Err(e) => {
                if silent {
                    eprintln!("Install failed: {e}");
                    std::process::exit(1);
                }
                ("explorer-io", format!("Install failed.\n{e}"))
            }
        },
        Some("--uninstall") => match uninstall() {
            Ok(()) => ("explorer-io removed", "explorer-io has been uninstalled. Win+E and folders open in File Explorer again.".to_string()),
            Err(e) => ("explorer-io", format!("Uninstall failed.\n{e}")),
        },
        _ => return false,
    };
    if !silent {
        eio_shell::message_box(title, &text);
    }
    true
}

/// Turn Explorer-style arguments into the path to open:
/// `<path>`, `/select,<path>`, `/e,<path>`, `/root,<path>`; other switches are ignored.
pub fn start_path(args: &[String]) -> Option<PathBuf> {
    for a in args {
        let a = a.trim();
        let lower = a.to_lowercase();
        for prefix in ["/select,", "/e,", "/root,", "/n,"] {
            if let Some(rest) = lower.strip_prefix(prefix) {
                let rest = &a[a.len() - rest.len()..];
                let rest = rest.trim_matches('"');
                if !rest.is_empty() {
                    return Some(PathBuf::from(rest));
                }
            }
        }
        if a.starts_with('/') || a.starts_with("--") || a.starts_with("::") || lower.starts_with("shell:") || a.is_empty() {
            continue;
        }
        return Some(PathBuf::from(a.trim_matches('"')));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::start_path;
    use std::path::PathBuf;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn explorer_style_arguments() {
        assert_eq!(start_path(&s(&[])), None);
        assert_eq!(start_path(&s(&["C:\\Users"])), Some(PathBuf::from("C:\\Users")));
        assert_eq!(start_path(&s(&["/select,C:\\a b\\c.txt"])), Some(PathBuf::from("C:\\a b\\c.txt")));
        assert_eq!(start_path(&s(&["/e,", "D:\\"])), Some(PathBuf::from("D:\\")));
        assert_eq!(start_path(&s(&["/n"])), None);
        assert_eq!(start_path(&s(&["shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"])), None);
        assert_eq!(start_path(&s(&["\"C:\\x\""])), Some(PathBuf::from("C:\\x")));
    }
}

//! User settings, stored as JSON in %APPDATA%\explorer-io\settings.json.

use std::path::PathBuf;

use eio_core::{Location, SortKey, ViewMode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub show_hidden: bool,
    pub show_extensions: bool,
    pub view: ViewMode,
    pub sort: SortKey,
    pub sort_ascending: bool,
    /// Details view column widths: name, date, type, size.
    pub columns: [f32; 4],
    pub restore_session: bool,
    pub session_tabs: Vec<Location>,
    pub session_active: usize,
    /// Preview pane on the right (Alt+P) and its width.
    pub show_preview: bool,
    pub preview_width: f32,
    /// Search box "Subfolders" toggle: Enter searches all subfolders.
    pub search_subfolders: bool,
    /// Downloads: "Sort into categories" is on.
    pub organize_downloads: bool,
    /// Look for a new version on GitHub once a day.
    pub check_updates: bool,
    /// When updates were last checked (seconds since 1970).
    pub last_update_check: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_hidden: false,
            show_extensions: true,
            view: ViewMode::Details,
            sort: SortKey::Name,
            sort_ascending: true,
            columns: [320.0, 160.0, 150.0, 100.0],
            restore_session: true,
            session_tabs: Vec::new(),
            session_active: 0,
            show_preview: false,
            preview_width: 300.0,
            search_subfolders: true,
            organize_downloads: false,
            check_updates: true,
            last_update_check: 0,
        }
    }
}

fn file() -> Option<PathBuf> {
    Settings::dir().map(|d| d.join("settings.json"))
}

impl Settings {
    /// %APPDATA%\explorer-io
    pub fn dir() -> Option<PathBuf> {
        eio_shell::KnownFolder::RoamingAppData.path().map(|p| p.join("explorer-io"))
    }

    pub fn load() -> Self {
        file()
            .and_then(|f| std::fs::read(f).ok())
            // Accept a UTF-8 byte-order mark (Notepad and PowerShell add one).
            .and_then(|b| serde_json::from_slice(b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b)).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(f) = file() else { return };
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(f, json);
        }
    }
}

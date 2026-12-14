//! "Sort into categories" for the Downloads folder.
//!
//! Turning it on moves every top-level file into a category folder
//! (Images, Videos, …) and keeps doing so for new downloads. Every move is
//! written to a journal, so turning it off moves each file back to its
//! original name. Folders that were there before are never touched.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

pub const CATEGORIES: [(&str, &[&str]); 7] = [
    ("Images", &["jpg", "jpeg", "png", "gif", "bmp", "webp", "tif", "tiff", "heic", "heif", "avif", "svg", "ico", "raw", "cr2", "nef", "arw", "dng", "psd"]),
    ("Videos", &["mp4", "m4v", "mov", "mkv", "avi", "wmv", "webm", "mpg", "mpeg", "3gp", "ts", "m2ts", "flv"]),
    ("Music", &["mp3", "wav", "flac", "m4a", "aac", "ogg", "opus", "wma", "mid", "midi"]),
    ("Documents", &["pdf", "doc", "docx", "odt", "rtf", "txt", "md", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp", "epub", "pages", "numbers", "key", "html", "htm", "json", "xml"]),
    ("Archives", &["zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "iso", "cab"]),
    ("Installers", &["exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "bat", "cmd", "ps1", "apk", "dmg"]),
    ("Other", &[]),
];

/// Partial downloads that must stay where the browser writes them.
const IN_PROGRESS: &[&str] = &["crdownload", "part", "partial", "download", "opdownload", "tmp", "!ut", "aria2"];

/// A file must be this old (unchanged) before it is moved, so a download
/// that is still being written is left alone.
const SETTLE: Duration = Duration::from_secs(4);

pub fn category_of(path: &Path) -> &'static str {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    CATEGORIES.iter().find(|(_, exts)| exts.contains(&ext.as_str())).map(|(c, _)| *c).unwrap_or("Other")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Move {
    /// Original file name at the top of the folder.
    pub name: String,
    /// Where it is now, relative to the folder ("Images\\photo.jpg").
    pub to: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Journal {
    pub folder: PathBuf,
    pub moves: Vec<Move>,
    /// Category folders this feature created (removed again when empty).
    pub created: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub moved: usize,
    pub skipped: Vec<(String, String)>,
}

impl Journal {
    fn file_for(folder: &Path) -> Option<PathBuf> {
        let key = format!("{:016x}", fnv1a(folder.to_string_lossy().to_lowercase().as_bytes()));
        crate::settings::Settings::dir().map(|d| d.join("organize").join(format!("{key}.json")))
    }

    pub fn load(folder: &Path) -> Self {
        Self::file_for(folder)
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| Journal { folder: folder.to_path_buf(), ..Default::default() })
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(f) = Self::file_for(&self.folder) else { return Ok(()) };
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        if self.moves.is_empty() && self.created.is_empty() {
            let _ = std::fs::remove_file(&f);
            return Ok(());
        }
        let tmp = f.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, f)
    }
}

fn fnv1a(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf29ce484222325u64, |h, &c| (h ^ c as u64).wrapping_mul(0x100000001b3))
}

/// `name` inside `dir`, or "name (2).ext" etc. if taken.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|c| !c.exists()).unwrap()
}

fn settled(meta: &std::fs::Metadata, now: SystemTime) -> bool {
    meta.modified().ok().and_then(|m| now.duration_since(m).ok()).is_some_and(|age| age >= SETTLE)
}

/// Move the folder's top-level files into category folders. Safe to call
/// repeatedly: only files at the top level that have settled are moved.
pub fn sort(folder: &Path, journal: &mut Journal, settle: bool) -> Outcome {
    let mut out = Outcome::default();
    let Ok(rd) = std::fs::read_dir(folder) else { return out };
    let now = SystemTime::now();
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        // desktop.ini and other hidden/system files stay put.
        if IN_PROGRESS.contains(&ext.as_str()) || name.eq_ignore_ascii_case("desktop.ini") || is_hidden(&meta) {
            continue;
        }
        if settle && !settled(&meta, now) {
            continue;
        }
        let cat = category_of(&path);
        let dir = folder.join(cat);
        if !dir.is_dir() {
            if let Err(e) = std::fs::create_dir(&dir) {
                out.skipped.push((name, e.to_string()));
                continue;
            }
            journal.created.insert(cat.to_string());
        }
        let dest = unique(&dir, &name);
        match std::fs::rename(&path, &dest) {
            Ok(()) => {
                let to = dest.strip_prefix(folder).map(Path::to_path_buf).unwrap_or(dest);
                journal.moves.push(Move { name, to });
                out.moved += 1;
            }
            // In use (still downloading, open in an app): try again later.
            Err(e) => out.skipped.push((name, e.to_string())),
        }
    }
    out
}

/// Move every journaled file back to the top of the folder and remove the
/// category folders this feature created, if they are empty.
pub fn restore(folder: &Path, journal: &mut Journal) -> Outcome {
    let mut out = Outcome::default();
    let mut keep = Vec::new();
    for m in std::mem::take(&mut journal.moves) {
        let now_at = folder.join(&m.to);
        if !now_at.exists() {
            continue; // deleted or moved elsewhere by the user: nothing to undo
        }
        let back = unique(folder, &m.name);
        match std::fs::rename(&now_at, &back) {
            Ok(()) => out.moved += 1,
            Err(e) => {
                out.skipped.push((m.name.clone(), e.to_string()));
                keep.push(m);
            }
        }
    }
    journal.moves = keep;
    journal.created.retain(|c| {
        let d = folder.join(c);
        // remove_dir only succeeds on empty folders.
        d.is_dir() && std::fs::remove_dir(&d).is_err()
    });
    out
}

fn is_hidden(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x6 != 0 // hidden | system
}

// ---------------------------------------------------------------------------
// App side
// ---------------------------------------------------------------------------

use crate::app::ExplorerApp;

impl ExplorerApp {
    pub fn downloads_dir(&self) -> Option<PathBuf> {
        self.known.iter().find(|(k, _)| *k == eio_shell::KnownFolder::Downloads).map(|(_, p)| p.clone())
    }

    /// The Downloads switch: sort everything now, or put everything back.
    pub fn set_organize(&mut self, on: bool) {
        let Some(dir) = self.downloads_dir() else { return };
        let mut j = Journal::load(&dir);
        let out = if on { sort(&dir, &mut j, false) } else { restore(&dir, &mut j) };
        let saved = j.save();
        self.settings.organize_downloads = on;
        self.settings.save();
        let n = out.moved;
        let mut msg = if on {
            format!("Sorted {n} file{} into category folders.", if n == 1 { "" } else { "s" })
        } else {
            format!("Moved {n} file{} back.", if n == 1 { "" } else { "s" })
        };
        if !out.skipped.is_empty() {
            let names: Vec<&str> = out.skipped.iter().take(3).map(|(n, _)| n.as_str()).collect();
            msg.push_str(&format!(" {} in use or locked, left as they are: {}", out.skipped.len(), names.join(", ")));
        }
        if let Err(e) = saved {
            msg = format!("{msg} Couldn't save the undo list: {e}");
        }
        self.toast(msg, !out.skipped.is_empty() && n == 0);
        self.refresh_under(&dir);
    }

    /// While on, new downloads are sorted a few seconds after they finish.
    pub fn organize_tick(&mut self, ctx: &egui::Context) {
        if !self.settings.organize_downloads {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(3));
        let now = ctx.input(|i| i.time);
        let id = egui::Id::new("organize_last");
        let last: f64 = ctx.data(|d| d.get_temp(id)).unwrap_or(f64::MIN);
        if now - last < 3.0 {
            return;
        }
        ctx.data_mut(|d| d.insert_temp(id, now));
        let Some(dir) = self.downloads_dir() else { return };
        let mut j = Journal::load(&dir);
        let out = sort(&dir, &mut j, true);
        if out.moved > 0 {
            let _ = j.save();
            self.refresh_under(&dir);
        }
    }

    fn refresh_under(&mut self, dir: &Path) {
        for t in &mut self.tabs {
            if t.loc.path().is_some_and(|p| p.starts_with(dir)) {
                t.dirty = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("eio-organize-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn categories() {
        assert_eq!(category_of(Path::new("a.JPG")), "Images");
        assert_eq!(category_of(Path::new("setup.msi")), "Installers");
        assert_eq!(category_of(Path::new("x.rar")), "Archives");
        assert_eq!(category_of(Path::new("noext")), "Other");
    }

    #[test]
    fn sort_and_restore_round_trip() {
        let d = tmp("rt");
        for n in ["photo.jpg", "clip.mp4", "notes.txt", "ფაილი.pdf", "thing.xyz", "big.crdownload"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        std::fs::create_dir(d.join("My folder")).unwrap();
        std::fs::create_dir(d.join("Images")).unwrap(); // existed before: must stay
        std::fs::write(d.join("Images").join("photo.jpg"), "older").unwrap(); // name clash

        let mut j = Journal { folder: d.clone(), ..Default::default() };
        let out = sort(&d, &mut j, false);
        assert_eq!(out.moved, 5);
        assert!(d.join("Images").join("photo (2).jpg").exists());
        assert!(d.join("Videos").join("clip.mp4").exists());
        assert!(d.join("Documents").join("ფაილი.pdf").exists());
        assert!(d.join("Other").join("thing.xyz").exists());
        assert!(d.join("big.crdownload").exists(), "partial downloads stay");
        assert!(d.join("My folder").is_dir());
        assert!(!j.created.contains("Images"));

        let back = restore(&d, &mut j);
        assert_eq!(back.moved, 5);
        for n in ["photo.jpg", "clip.mp4", "notes.txt", "ფაილი.pdf", "thing.xyz"] {
            assert_eq!(std::fs::read_to_string(d.join(n)).unwrap(), n);
        }
        assert!(!d.join("Videos").exists(), "created folders removed when empty");
        assert!(d.join("Images").join("photo.jpg").exists(), "pre-existing folder and file untouched");
        assert!(j.moves.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fresh_files_wait_until_settled() {
        let d = tmp("settle");
        std::fs::write(d.join("new.png"), "x").unwrap();
        let mut j = Journal { folder: d.clone(), ..Default::default() };
        assert_eq!(sort(&d, &mut j, true).moved, 0);
        assert!(d.join("new.png").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}

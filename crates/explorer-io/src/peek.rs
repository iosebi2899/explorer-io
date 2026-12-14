//! Previewing files inside archives: the one entry is extracted to a temp
//! folder on a background thread, then the preview pane and Quick Look show
//! the extracted copy like any other file. Copies are reused while the
//! archive is unchanged and deleted when the app exits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Larger entries are not extracted just to preview them.
const MAX_PEEK: u64 = 1024 * 1024 * 1024;

#[derive(Clone)]
pub enum Peek {
    Ready(PathBuf),
    Pending,
    Failed(String),
}

type Key = (PathBuf, String, Option<SystemTime>);

fn cache() -> &'static Mutex<HashMap<Key, Peek>> {
    static C: OnceLock<Mutex<HashMap<Key, Peek>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The extracted copy of `inner` in archive `file`, starting the
/// extraction if needed. `size` is the entry's unpacked size.
pub fn get(ctx: &egui::Context, file: &Path, inner: &str, size: u64) -> Peek {
    let mtime = std::fs::metadata(file).and_then(|m| m.modified()).ok();
    let key: Key = (file.to_path_buf(), inner.to_string(), mtime);
    let mut c = cache().lock().unwrap();
    if let Some(p) = c.get(&key) {
        if !matches!(p, Peek::Ready(path) if !path.exists()) {
            return p.clone();
        }
    }
    if size > MAX_PEEK {
        return Peek::Failed("Too large to preview without extracting.".into());
    }
    let password = crate::archive_ui::password_for(file);
    c.insert(key.clone(), Peek::Pending);
    drop(c);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = match eio_archive::extract_to_temp(&key.0, &key.1, password.as_deref()) {
            Ok(p) => Peek::Ready(p),
            Err(e) => Peek::Failed(e.to_string()),
        };
        cache().lock().unwrap().insert(key, result);
        ctx.request_repaint();
    });
    Peek::Pending
}

/// Delete every extracted copy (on exit).
pub fn cleanup() {
    for p in cache().lock().unwrap().drain().filter_map(|(_, p)| match p {
        Peek::Ready(path) => Some(path),
        _ => None,
    }) {
        // extract_to_temp puts each copy in its own token folder.
        if let Some(dir) = p.parent() {
            if dir.parent().is_some_and(|d| d.ends_with("explorer-io")) {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

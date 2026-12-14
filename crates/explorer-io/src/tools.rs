//! Phase 4 tools: folder sizes (Ctrl+Shift+S) and file hashes
//! (Ctrl+Shift+H), both computed on background threads.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use egui::{Color32, RichText, TextEdit};

use crate::app::ExplorerApp;
use crate::theme;

/// Total size of the files under `dir`, without following links or
/// junctions. Stops early (returning what it has) when `cancel` is set.
pub fn dir_size(dir: &Path, cancel: &AtomicBool) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for de in rd.flatten() {
            let Ok(ft) = de.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(de.path());
            } else if let Ok(m) = de.metadata() {
                total += m.len();
            }
        }
    }
    total
}

/// Copy calculated folder sizes into a tab's entries; true if any changed.
pub fn fill_sizes(sizes: &HashMap<PathBuf, u64>, tab: &mut crate::tab::Tab) -> bool {
    let mut changed = false;
    if sizes.is_empty() {
        return false;
    }
    for e in tab.entries.iter_mut().filter(|e| e.is_dir && e.inner.is_none()) {
        if let Some(&s) = sizes.get(&e.path) {
            if e.size != s {
                e.size = s;
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    #[test]
    fn dir_size_counts_nested_files() {
        let root = std::env::temp_dir().join(format!("eio-size-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("x.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(root.join("a/b/y.bin"), vec![0u8; 234]).unwrap();
        let size = super::dir_size(&root, &std::sync::atomic::AtomicBool::new(false));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(size, 1234);
    }
}

pub struct HashRow {
    pub path: PathBuf,
    pub size: u64,
    /// CRC32, MD5, SHA-1, SHA-256 (lowercase hex), or an error.
    pub result: Result<[String; 4], String>,
}

pub struct HashWindow {
    pub rows: Vec<HashRow>,
    rx: Receiver<HashRow>,
    total: usize,
    done_bytes: Arc<AtomicU64>,
    all_bytes: u64,
    cancel: Arc<AtomicBool>,
    compare: String,
}

impl Drop for HashWindow {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Tools {
    /// Folder sizes calculated this session.
    pub sizes: HashMap<PathBuf, u64>,
    size_rx: Option<Receiver<(PathBuf, u64)>>,
    pub sizing: usize,
    size_cancel: Arc<AtomicBool>,
    pub hashes: Option<HashWindow>,
}

fn hash_file(path: &Path, cancel: &AtomicBool, done: &AtomicU64) -> Result<[String; 4], String> {
    use md5::Digest as _;
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut crc = crc32fast::Hasher::new();
    let mut md5 = md5::Md5::new();
    let mut sha1 = sha1::Sha1::new();
    let mut sha256 = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let b = &buf[..n];
        crc.update(b);
        md5.update(b);
        sha1.update(b);
        sha256.update(b);
        done.fetch_add(n as u64, Ordering::Relaxed);
    }
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    Ok([format!("{:08x}", crc.finalize()), hex(&md5.finalize()), hex(&sha1.finalize()), hex(&sha256.finalize())])
}

impl ExplorerApp {
    /// Sizes of the selected folders, or of every folder here if none is selected.
    pub fn calc_folder_sizes(&mut self) {
        let tab = self.tab();
        if tab.loc.path().is_none() {
            self.toast("Folder sizes work in normal folders", true);
            return;
        }
        let selected: Vec<PathBuf> = tab.selection().iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
        let dirs: Vec<PathBuf> = if selected.is_empty() {
            tab.view.iter().map(|&i| &tab.entries[i]).filter(|e| e.is_dir).map(|e| e.path.clone()).collect()
        } else {
            selected
        };
        if dirs.is_empty() {
            self.toast("No folders here", false);
            return;
        }
        // Replace any running job.
        self.tools.size_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.tools.size_cancel = cancel.clone();
        let (tx, rx) = channel();
        self.tools.size_rx = Some(rx);
        self.tools.sizing = dirs.len();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            for d in dirs {
                let size = dir_size(&d, &cancel);
                if cancel.load(Ordering::Relaxed) || tx.send((d, size)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }

    pub fn open_hashes(&mut self) {
        let files: Vec<(PathBuf, u64)> =
            self.tab().selection().iter().filter(|e| !e.is_dir && e.inner.is_none()).map(|e| (e.path.clone(), e.size)).collect();
        if files.is_empty() {
            self.toast("Select one or more files to hash", true);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicU64::new(0));
        let (tx, rx) = channel();
        let all_bytes = files.iter().map(|f| f.1).sum();
        let total = files.len();
        let (c, d, ctx) = (cancel.clone(), done.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            for (path, size) in files {
                let result = hash_file(&path, &c, &d);
                if tx.send(HashRow { path, size, result }).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        self.tools.hashes = Some(HashWindow { rows: Vec::new(), rx, total, done_bytes: done, all_bytes, cancel, compare: String::new() });
    }

    pub fn poll_tools(&mut self) {
        let mut got = Vec::new();
        if let Some(rx) = &self.tools.size_rx {
            while let Ok(r) = rx.try_recv() {
                got.push(r);
            }
        }
        if !got.is_empty() {
            self.tools.sizing = self.tools.sizing.saturating_sub(got.len());
            for (p, s) in got {
                self.tools.sizes.insert(p, s);
            }
            self.apply_folder_sizes();
            if self.tools.sizing == 0 {
                self.tools.size_rx = None;
                self.toast("Folder sizes calculated", false);
            }
        }
        if let Some(h) = &mut self.tools.hashes {
            while let Ok(r) = h.rx.try_recv() {
                h.rows.push(r);
            }
        }
    }

    /// Put known folder sizes into the tabs' entries so the Size column
    /// shows and sorts them.
    pub fn apply_folder_sizes(&mut self) {
        if self.tools.sizes.is_empty() {
            return;
        }
        for t in &mut self.tabs {
            if fill_sizes(&self.tools.sizes, t) {
                t.dirty = true;
            }
        }
    }

    pub fn hash_window(&mut self, ctx: &egui::Context) {
        let Some(h) = &mut self.tools.hashes else { return };
        let mut open = true;
        let mut copy = None;
        egui::Window::new("File hashes").open(&mut open).default_width(720.0).collapsible(false).show(ctx, |ui| {
            if h.rows.len() < h.total {
                let frac = if h.all_bytes == 0 { 0.0 } else { h.done_bytes.load(Ordering::Relaxed) as f32 / h.all_bytes as f32 };
                ui.add(egui::ProgressBar::new(frac).text(format!("Hashing {} of {}…", h.rows.len() + 1, h.total)));
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            ui.horizontal(|ui| {
                ui.label("Compare with:");
                ui.add(TextEdit::singleline(&mut h.compare).hint_text("Paste a checksum to check it").desired_width(f32::INFINITY));
            });
            let want = h.compare.trim().to_lowercase();
            if !want.is_empty() {
                let hit = h.rows.iter().any(|r| r.result.as_ref().is_ok_and(|v| v.contains(&want)));
                let (text, color) =
                    if hit { ("✔ Match", Color32::from_rgb(0x6c, 0xcb, 0x5f)) } else { ("✘ No file matches", Color32::from_rgb(0xff, 0x6b, 0x6b)) };
                ui.label(RichText::new(text).color(color).strong());
            }
            ui.separator();
            egui::ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
                for r in &h.rows {
                    let name = r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    ui.label(RichText::new(format!("{name}   {}", eio_core::format_size(r.size))).strong());
                    match &r.result {
                        Err(e) => {
                            ui.label(RichText::new(e).color(theme::TEXT_DIM));
                        }
                        Ok(v) => {
                            egui::Grid::new(&r.path).num_columns(3).show(ui, |ui| {
                                for (label, value) in ["CRC32", "MD5", "SHA-1", "SHA-256"].iter().zip(v.iter()) {
                                    ui.label(RichText::new(*label).color(theme::TEXT_DIM));
                                    let mut t = RichText::new(value).monospace();
                                    if !want.is_empty() && *value == want {
                                        t = t.color(Color32::from_rgb(0x6c, 0xcb, 0x5f)).strong();
                                    }
                                    ui.label(t);
                                    if ui.small_button("Copy").clicked() {
                                        copy = Some(value.clone());
                                    }
                                    ui.end_row();
                                }
                            });
                        }
                    }
                    ui.add_space(6.0);
                }
            });
        });
        if let Some(c) = copy {
            ctx.copy_text(c);
            self.toast("Copied", false);
        }
        if !open {
            self.tools.hashes = None;
        }
    }
}

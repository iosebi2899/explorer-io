//! Folder change notifications: refresh open folders when files change,
//! with a short debounce so bursts of events cause one reload.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

const DEBOUNCE: f64 = 0.25;

pub struct Watch {
    watcher: Option<RecommendedWatcher>,
    rx: Receiver<PathBuf>,
    watched: HashSet<PathBuf>,
    pending: HashMap<PathBuf, f64>,
}

impl Watch {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                for p in ev.paths {
                    // Report the folder whose listing changed.
                    let dir = p.parent().map(Path::to_path_buf).unwrap_or(p);
                    let _ = tx.send(dir);
                }
                ctx.request_repaint();
            }
        })
        .ok();
        Self { watcher, rx, watched: HashSet::new(), pending: HashMap::new() }
    }

    /// Watch exactly these folders.
    pub fn sync<'a>(&mut self, dirs: impl Iterator<Item = &'a Path>) {
        let Some(w) = self.watcher.as_mut() else { return };
        let want: HashSet<PathBuf> = dirs.map(Path::to_path_buf).collect();
        for gone in self.watched.difference(&want).cloned().collect::<Vec<_>>() {
            let _ = w.unwatch(&gone);
            self.watched.remove(&gone);
        }
        for new in want.difference(&self.watched).cloned().collect::<Vec<_>>() {
            if w.watch(&new, RecursiveMode::NonRecursive).is_ok() {
                self.watched.insert(new);
            }
        }
    }

    /// Folders whose changes have settled and should be reloaded now.
    pub fn poll(&mut self, now: f64, ctx: &egui::Context) -> Vec<PathBuf> {
        while let Ok(dir) = self.rx.try_recv() {
            self.pending.insert(dir, now + DEBOUNCE);
        }
        let due: Vec<PathBuf> = self.pending.iter().filter(|(_, t)| **t <= now).map(|(p, _)| p.clone()).collect();
        for d in &due {
            self.pending.remove(d);
        }
        if !self.pending.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        due
    }
}

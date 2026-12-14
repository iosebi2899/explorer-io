//! Asynchronous icon and thumbnail cache.
//!
//! The UI asks for an image every frame; misses are queued for a pool of
//! worker threads that call the shell. The queue is LIFO so whatever was
//! requested last (what is on screen now) loads first.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};

use egui::{ColorImage, TextureHandle, TextureOptions};
use eio_core::Entry;

const WORKERS: usize = 4;

/// File types whose icon is per-file rather than per-extension.
const UNIQUE_ICON_EXTS: &[&str] = &["exe", "lnk", "ico", "url", "cur", "ani", "msc", "appref-ms", "scr", "cpl"];

/// File types worth asking a thumbnail for in the larger icon views.
const THUMB_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "tif", "tiff", "heic", "heif", "avif", "jxr", "ico",
    "mp4", "mkv", "mov", "avi", "wmv", "webm", "m4v", "mpg", "mpeg", "3gp", "pdf", "psd", "svg",
    "mp3", "flac", "m4a",
];

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    /// Shared icon for every file with this extension.
    Ext(String, u32),
    /// Icon or thumbnail of one specific item.
    Item(PathBuf, u32, bool),
    /// Generic type icon for something not on disk (inside an archive).
    Virtual(String, bool, u32),
}

impl IconKey {
    fn is_thumb(&self) -> bool {
        matches!(self, IconKey::Item(_, _, true))
    }
}

enum Slot {
    Pending,
    Ready(TextureHandle),
    Failed,
}

struct Job {
    key: IconKey,
    path: PathBuf,
    px: u32,
    icon_only: bool,
}

type Queue = Arc<(Mutex<Vec<Job>>, Condvar)>;

pub struct Icons {
    slots: HashMap<IconKey, Slot>,
    queue: Queue,
    done: Receiver<(IconKey, Option<eio_shell::Rgba>)>,
}

impl Icons {
    pub fn new(ctx: &egui::Context) -> Self {
        let queue: Queue = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let (tx, done) = channel();
        for _ in 0..WORKERS {
            let queue = queue.clone();
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || loop {
                let job = {
                    let (lock, cv) = &*queue;
                    let mut q = lock.lock().unwrap();
                    while q.is_empty() {
                        q = cv.wait(q).unwrap();
                    }
                    q.pop().unwrap()
                };
                let img = match &job.key {
                    IconKey::Virtual(ext, is_dir, px) => eio_shell::type_icon(ext, *is_dir, *px > 16),
                    _ => eio_shell::shell_image(&job.path, job.px, job.icon_only),
                };
                if tx.send((job.key, img)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Self { slots: HashMap::new(), queue, done }
    }

    /// Upload finished images. Call once per frame.
    pub fn pump(&mut self, ctx: &egui::Context) {
        while let Ok((key, img)) = self.done.try_recv() {
            let slot = match img {
                Some(img) => {
                    let image = ColorImage::from_rgba_premultiplied(
                        [img.width as usize, img.height as usize],
                        &img.pixels,
                    );
                    Slot::Ready(ctx.load_texture("icon", image, TextureOptions::LINEAR))
                }
                None => Slot::Failed,
            };
            self.slots.insert(key, slot);
        }
    }

    fn request(&mut self, key: IconKey, path: &Path, px: u32, icon_only: bool) -> Option<TextureHandle> {
        match self.slots.get(&key) {
            Some(Slot::Ready(t)) => Some(t.clone()),
            Some(_) => None,
            None => {
                self.slots.insert(key.clone(), Slot::Pending);
                let (lock, cv) = &*self.queue;
                lock.lock().unwrap().push(Job { key, path: path.to_path_buf(), px, icon_only });
                cv.notify_one();
                None
            }
        }
    }

    /// Icon (or thumbnail, when `thumbs` and the type supports it) for an entry.
    pub fn for_entry(&mut self, e: &Entry, px: u32, thumbs: bool) -> Option<TextureHandle> {
        if e.inner.is_some() {
            let key = IconKey::Virtual(e.ext.clone(), e.is_dir, px.min(32));
            return self.request(key, &e.path, px, true);
        }
        if e.is_dir {
            let key = IconKey::Item(e.path.clone(), px, false);
            // A folder whose own icon failed to load (busy, briefly locked)
            // gets the standard folder icon rather than an outline.
            if let Some(Slot::Failed) = self.slots.get(&key) {
                return self.request(IconKey::Virtual(String::new(), true, px.min(32)), &e.path, px, true);
            }
            return self.request(key, &e.path, px, true);
        }
        let ext = e.ext.as_str();
        if thumbs && THUMB_EXTS.contains(&ext) {
            let key = IconKey::Item(e.path.clone(), px, true);
            if let Some(Slot::Failed) = self.slots.get(&key) {
                // No thumbnail handler: fall through to the type icon.
            } else {
                return self.request(key, &e.path, px, false);
            }
        }
        if ext.is_empty() || UNIQUE_ICON_EXTS.contains(&ext) {
            return self.request(IconKey::Item(e.path.clone(), px, false), &e.path, px, true);
        }
        self.request(IconKey::Ext(ext.to_string(), px), &e.path, px, true)
    }

    /// Icon of any path (drives, tree nodes).
    pub fn for_path(&mut self, path: &Path, px: u32) -> Option<TextureHandle> {
        self.request(IconKey::Item(path.to_path_buf(), px, false), path, px, true)
    }

    /// Drop queued work (after navigating away) and free thumbnails.
    pub fn on_navigate(&mut self) {
        let drained: Vec<Job> = std::mem::take(&mut *self.queue.0.lock().unwrap());
        for job in drained {
            if let Some(Slot::Pending) = self.slots.get(&job.key) {
                self.slots.remove(&job.key);
            }
        }
        self.slots.retain(|k, s| !(k.is_thumb() && matches!(s, Slot::Ready(_))));
    }

    /// Forget everything (F5), so changed icons and thumbnails reload.
    pub fn clear_items(&mut self) {
        self.on_navigate();
        self.slots.retain(|k, s| matches!(k, IconKey::Ext(..) | IconKey::Virtual(..)) || matches!(s, Slot::Pending));
    }
}

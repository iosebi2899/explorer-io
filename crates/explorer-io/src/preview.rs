//! Preview pane (Alt+P): a large thumbnail from the shell (images, videos,
//! PDFs, documents with a thumbnail handler), the start of text files,
//! archive and folder summaries, and the item's details.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::SystemTime;

use egui::{ColorImage, FontId, Frame, Margin, RichText, ScrollArea, TextureHandle, TextureOptions, Vec2};

use crate::app::ExplorerApp;
use crate::{glyph, theme};

/// Largest text shown, and how much of a file is sniffed for text.
const TEXT_LIMIT: usize = 64 * 1024;
const THUMB_PX: u32 = 768;

/// Extensions always treated as text (others are sniffed).
const TEXT_EXTS: &[&str] = &[
    "txt", "md", "log", "ini", "cfg", "conf", "toml", "json", "yaml", "yml", "xml", "csv", "tsv", "rs", "c", "h", "cpp",
    "hpp", "cs", "java", "kt", "go", "py", "rb", "js", "mjs", "cjs", "ts", "tsx", "jsx", "css", "scss", "html", "htm",
    "sh", "ps1", "psm1", "bat", "cmd", "sql", "lua", "php", "swift", "vue", "svelte", "gitignore", "env", "reg", "srt",
];

/// Never read these as text.
const BINARY_EXTS: &[&str] = &[
    "exe", "dll", "sys", "msi", "zip", "7z", "rar", "gz", "xz", "bz2", "zst", "tar", "iso", "img", "png", "jpg", "jpeg",
    "gif", "bmp", "webp", "ico", "mp3", "mp4", "mkv", "avi", "mov", "wav", "flac", "pdf", "docx", "xlsx", "pptx", "doc",
    "xls", "ppt", "psd", "ttf", "otf", "woff", "woff2", "pdb", "bin", "dat", "db", "sqlite",
];

struct Loaded {
    thumb: Option<eio_shell::Rgba>,
    text: Option<String>,
    /// Extra lines: archive summary, folder contents, image size...
    info: Vec<(String, String)>,
}

#[derive(Default)]
pub struct Preview {
    key: Option<(PathBuf, Option<SystemTime>, u32)>,
    rx: Option<Receiver<(PathBuf, Loaded)>>,
    pub thumb: Option<TextureHandle>,
    pub text: Option<String>,
    pub info: Vec<(String, String)>,
    pub loading: bool,
}

impl Preview {
    /// Make sure the preview shows `path`; starts loading if it changed.
    /// `px` is the thumbnail size to ask the shell for.
    pub fn want(&mut self, ctx: &egui::Context, path: &Path, is_dir: bool, modified: Option<SystemTime>, px: u32) {
        let key = (path.to_path_buf(), modified, px);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        self.thumb = None;
        self.text = None;
        self.info.clear();
        self.loading = true;
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let path = path.to_path_buf();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            eio_shell::ensure_com();
            let loaded = load(&path, is_dir, px);
            let _ = tx.send((path, loaded));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        if let Ok((path, l)) = rx.try_recv() {
            self.rx = None;
            if self.key.as_ref().map(|k| &k.0) != Some(&path) {
                return;
            }
            self.loading = false;
            self.thumb = l.thumb.map(|img| {
                let image = ColorImage::from_rgba_premultiplied([img.width as usize, img.height as usize], &img.pixels);
                ctx.load_texture("preview", image, TextureOptions::LINEAR)
            });
            self.text = l.text;
            self.info = l.info;
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

fn load(path: &Path, is_dir: bool, px: u32) -> Loaded {
    let mut info = Vec::new();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if is_dir {
        if let Ok(rd) = std::fs::read_dir(path) {
            let (mut files, mut dirs) = (0usize, 0usize);
            for de in rd.flatten().take(100_000) {
                if de.file_type().is_ok_and(|t| t.is_dir()) {
                    dirs += 1;
                } else {
                    files += 1;
                }
            }
            info.push(("Contains".into(), format!("{files} files, {dirs} folders")));
        }
    } else if eio_archive::is_archive(path) {
        if let Ok(a) = crate::archive_ui::info(path) {
            let files = a.entries.iter().filter(|e| !e.is_dir).count();
            info.push(("Archive".into(), a.format.label().to_string()));
            info.push(("Files".into(), files.to_string()));
            info.push(("Unpacked size".into(), eio_core::format_size(a.total_size())));
            if a.encrypted {
                info.push(("Encrypted".into(), "Yes".into()));
            }
        } else {
            info.push(("Archive".into(), "Can't read the contents (password or damaged)".into()));
        }
    }
    let text = if is_dir || BINARY_EXTS.contains(&ext.as_str()) { None } else { read_text(path, TEXT_EXTS.contains(&ext.as_str())) };
    // Text files get the text, not a generic icon.
    let thumb = if text.is_some() { None } else { eio_shell::shell_image(path, px, false) };
    Loaded { thumb, text, info }
}

/// The start of a file as text, if it looks like text (no NUL bytes in the
/// first block unless `known`). Accepts UTF-8 and UTF-16 with a BOM.
fn read_text(path: &Path, known: bool) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(TEXT_LIMIT);
    f.by_ref().take(TEXT_LIMIT as u64).read_to_end(&mut buf).ok()?;
    let truncated = f.read(&mut [0u8; 1]).map(|n| n > 0).unwrap_or(false);
    let mut s = if buf.starts_with(&[0xFF, 0xFE]) {
        let w: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&w)
    } else {
        let body = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
        if !known && body.iter().take(8192).any(|&b| b == 0) {
            return None;
        }
        String::from_utf8_lossy(body).into_owned()
    };
    if truncated {
        s.push_str("\n\n… (preview shows the first 64 KB)");
    }
    Some(s)
}

/// The right-hand pane.
pub fn pane(app: &mut ExplorerApp, ctx: &egui::Context) {
    if !app.settings.show_preview {
        app.preview.clear();
        return;
    }
    app.preview.poll(ctx);
    let frame = Frame::none().fill(theme::BG_CHROME).inner_margin(Margin::same(12.0));
    let resp = egui::SidePanel::right("preview")
        .frame(frame)
        .resizable(true)
        .default_width(app.settings.preview_width)
        .width_range(220.0..=900.0)
        .show(ctx, |ui| {
            let tab = &app.tabs[app.active];
            let sel = tab.selection();
            let target = target(tab);
            if sel.len() > 1 {
                app.preview.clear();
                let files: Vec<_> = sel.iter().filter(|e| !e.is_dir).collect();
                let bytes: u64 = files.iter().map(|e| e.size).sum();
                ui.add_space(30.0);
                ui.vertical_centered(|ui| {
                    ui.label(glyph::icon(glyph::DOCUMENT, 48.0).color(theme::TEXT_DIM));
                    ui.add_space(8.0);
                    ui.label(RichText::new(format!("{} items selected", sel.len())).size(16.0));
                    if !files.is_empty() {
                        ui.label(RichText::new(eio_core::format_size(bytes)).color(theme::TEXT_DIM));
                    }
                });
                return;
            }
            let Some(e) = target else {
                app.preview.clear();
                ui.add_space(30.0);
                ui.vertical_centered(|ui| ui.label(RichText::new("Select a file to preview its contents.").color(theme::TEXT_DIM)));
                return;
            };
            let (name, path, is_dir) = (e.name.clone(), e.path.clone(), e.is_dir);
            let mut details: Vec<(String, String)> = vec![("Type".into(), e.type_name.to_string())];
            if !is_dir {
                details.push(("Size".into(), eio_core::format_size(e.size)));
            }
            if !e.modified_text.is_empty() {
                details.push(("Modified".into(), e.modified_text.clone()));
            }
            if let Some(c) = e.created {
                details.push(("Created".into(), eio_shell::format_time(c)));
            }
            let in_archive = e.inner.is_some();
            let modified = e.modified;
            if in_archive {
                app.preview.clear();
            } else {
                app.preview.want(ctx, &path, is_dir, modified, THUMB_PX);
            }
            let p = &app.preview;

            ui.label(RichText::new(&name).size(16.0).strong());
            ui.add_space(8.0);
            let avail = ui.available_width();
            if let Some(t) = &p.thumb {
                let size = t.size_vec2();
                // Fit the pane, never larger than the image's own pixels.
                let scale = (avail / size.x).min(360.0 / size.y).min(1.0 / ui.ctx().pixels_per_point()).max(0.05);
                let shown = size * scale;
                ui.vertical_centered(|ui| ui.add(egui::Image::new((t.id(), shown))));
                ui.add_space(8.0);
            } else if p.loading {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| ui.spinner());
                ui.add_space(20.0);
            }
            egui::Grid::new("preview_details").num_columns(2).spacing(Vec2::new(12.0, 4.0)).show(ui, |ui| {
                for (k, v) in details.iter().chain(p.info.iter()) {
                    ui.label(RichText::new(k).color(theme::TEXT_DIM).size(12.5));
                    ui.label(RichText::new(v).size(12.5));
                    ui.end_row();
                }
            });
            if let Some(text) = &p.text {
                ui.add_space(8.0);
                ui.separator();
                ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(text.as_str()).font(FontId::monospace(12.0)).color(theme::TEXT)).extend());
                });
            }
        });
    app.settings.preview_width = resp.response.rect.width();
}

/// What a preview shows: the single selected item, else the cursor item.
pub fn target(tab: &crate::tab::Tab) -> Option<&eio_core::Entry> {
    let sel = tab.selection();
    match sel.len() {
        1 => Some(sel[0]),
        0 => tab.cursor.map(|c| tab.entry(c)),
        _ => None,
    }
}

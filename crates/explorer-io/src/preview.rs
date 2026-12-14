//! Preview pane (Alt+P): a large thumbnail from the shell (images, videos,
//! PDFs, documents with a thumbnail handler), the start of text files,
//! archive and folder summaries, and the item's details.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::SystemTime;

use egui::{vec2, Color32, ColorImage, FontId, Frame, Margin, Rect, RichText, ScrollArea, Sense, Stroke, TextureHandle, TextureOptions};

use crate::app::{Action, ExplorerApp};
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

/// The right-hand details pane (Alt+P).
pub fn pane(app: &mut ExplorerApp, ctx: &egui::Context) {
    if !app.settings.show_preview {
        app.preview.clear();
        return;
    }
    app.preview.poll(ctx);
    let frame = Frame::none()
        .fill(theme::BG_SIDE)
        .stroke(Stroke::new(1.0_f32, theme::BORDER))
        .inner_margin(Margin::symmetric(18.0, 20.0));
    let resp = egui::SidePanel::right("preview")
        .frame(frame)
        .resizable(true)
        .show_separator_line(false)
        .default_width(app.settings.preview_width)
        .width_range(240.0..=900.0)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let tab = &app.tabs[app.active];
            let sel = tab.selection();
            let target = target(tab);
            if sel.len() > 1 {
                app.preview.clear();
                let files: Vec<_> = sel.iter().filter(|e| !e.is_dir).collect();
                let bytes: u64 = files.iter().map(|e| e.size).sum();
                icon_box(ui, glyph::DOCUMENT, theme::tint::SLATE);
                ui.add_space(12.0);
                ui.label(RichText::new(format!("{} items selected", sel.len())).font(crate::fonts::semibold(15.0)));
                if !files.is_empty() {
                    ui.label(RichText::new(eio_core::format_size(bytes)).color(theme::TEXT_DIM));
                }
                return;
            }
            let Some(e) = target else {
                app.preview.clear();
                icon_box(ui, glyph::PREVIEW, theme::TEXT_DIM);
                ui.add_space(12.0);
                ui.label(RichText::new("Select a file to see its details and preview.").color(theme::TEXT_DIM));
                return;
            };
            let (name, path, is_dir) = (e.name.clone(), e.path.clone(), e.is_dir);
            let type_name = e.type_name.to_string();
            let mut details: Vec<(String, String)> = Vec::new();
            if !is_dir {
                details.push(("Size".into(), eio_core::format_size(e.size)));
            }
            if !e.modified_text.is_empty() {
                details.push(("Modified".into(), e.modified_text.clone()));
            }
            if let Some(c) = e.created {
                details.push(("Created".into(), eio_shell::format_time(c)));
            }
            if let Some(parent) = path.parent() {
                details.push(("Location".into(), short_location(parent)));
            }
            let modified = e.modified;
            // Inside an archive: preview an extracted temp copy of the entry.
            let (source, peek_note) = match (&e.inner, tab.loc.archive()) {
                (Some(inner), Some((file, _))) if !is_dir => match crate::peek::get(ctx, file, inner, e.size) {
                    crate::peek::Peek::Ready(p) => (Some(p), None),
                    crate::peek::Peek::Pending => (None, Some(String::new())),
                    crate::peek::Peek::Failed(m) => (None, Some(m)),
                },
                (Some(_), _) => (None, None),
                (None, _) => (Some(path.clone()), None),
            };
            let is_media = !is_dir && source.as_deref().is_some_and(crate::media::is_media);
            match &source {
                Some(src) => app.preview.want(ctx, src, is_dir, modified, THUMB_PX),
                None => app.preview.clear(),
            }

            let avail = ui.available_width();
            // Quick Look owns the player while it is open.
            let playing = is_media && !app.quicklook.open && {
                let h = (avail * 9.0 / 16.0).clamp(120.0, 420.0) + 46.0;
                let (rect, _) = ui.allocate_exact_size(vec2(avail, h), Sense::hover());
                app.media.show(ui, app.hwnd, source.as_deref().unwrap_or(&path), rect, false)
            };
            let p = &app.preview;
            if playing {
                // Player drawn above.
            } else if let Some(t) = &p.thumb {
                let size = t.size_vec2() / ui.ctx().pixels_per_point();
                let scale = (avail / size.x).min(360.0 / size.y).min(1.0).max(0.05);
                let (rect, _) = ui.allocate_exact_size(vec2(avail, (size.y * scale).max(120.0)), Sense::hover());
                ui.painter().rect_filled(rect, 8.0, theme::BG_RAISED);
                let r = Rect::from_center_size(rect.center(), size * scale);
                ui.painter().image(t.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            } else if p.loading || peek_note.as_deref() == Some("") {
                let (rect, _) = ui.allocate_exact_size(vec2(avail, 120.0), Sense::hover());
                ui.painter().rect_filled(rect, 8.0, theme::BG_RAISED);
                ui.put(Rect::from_center_size(rect.center(), vec2(24.0, 24.0)), egui::Spinner::new());
            } else {
                let (g, tint) = if is_dir { (glyph::FOLDER_FILL, theme::FOLDER) } else { (glyph::DOCUMENT, theme::tint::SLATE) };
                icon_box(ui, g, tint);
            }
            if let Some(note) = peek_note.as_deref().filter(|n| !n.is_empty()) {
                ui.add_space(6.0);
                ui.label(RichText::new(note).size(12.0).color(theme::TEXT_DIM));
            }
            ui.add_space(14.0);
            ui.add(egui::Label::new(RichText::new(&name).font(crate::fonts::semibold(15.0))).wrap());
            ui.label(RichText::new(type_name).color(theme::TEXT_DIM));
            ui.add_space(12.0);
            for (k, v) in details.iter().chain(p.info.iter()) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).size(12.0).color(theme::TEXT_DIM));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(v).size(12.0)).truncate());
                    });
                });
                ui.add_space(4.0);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let w = (ui.available_width() - 8.0) / 2.0;
                let open = ui.add_sized([w, 32.0], egui::Button::new(RichText::new("Open").color(theme::ON_ACCENT).strong()).fill(theme::ACCENT));
                if open.clicked() {
                    app.actions.push(Action::OpenSelected);
                }
                let copy = ui.add_sized([w, 32.0], egui::Button::new("Copy path").stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG)));
                if copy.clicked() {
                    app.actions.push(Action::CopyText(path.display().to_string()));
                }
            });
            if let Some(text) = &app.preview.text {
                ui.add_space(14.0);
                Frame::none().fill(theme::BG_INPUT).stroke(Stroke::new(1.0_f32, theme::BORDER)).rounding(8.0).inner_margin(Margin::same(10.0)).show(ui, |ui| {
                    ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text.as_str()).font(FontId::monospace(12.0)).color(theme::TEXT)).extend());
                    });
                });
            }
        });
    app.settings.preview_width = resp.response.rect.width();
}

/// The 120 px rounded box with a large icon, when there is no picture.
fn icon_box(ui: &mut egui::Ui, g: &str, tint: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 120.0), Sense::hover());
    ui.painter().rect_filled(rect, 8.0, theme::BG_RAISED);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, g, glyph::font(40.0), tint);
}

/// "…\parent\folder" for long paths.
fn short_location(p: &Path) -> String {
    let parts: Vec<String> = p.components().map(|c| c.as_os_str().to_string_lossy().trim_end_matches('\\').to_string()).collect();
    if parts.len() <= 3 {
        p.display().to_string()
    } else {
        format!("…\\{}\\{}", parts[parts.len() - 2], parts[parts.len() - 1])
    }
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

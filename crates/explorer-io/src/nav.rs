//! Navigation pane: Home, Quick access folders and the This PC tree.

use std::path::{Path, PathBuf};

use egui::{pos2, vec2, Align2, Frame, Margin, Rect, Sense, Ui};
use eio_core::Location;

use crate::app::{Action, ExplorerApp, MenuTarget};
use crate::{glyph, theme, views};

const ROW_H: f32 = 32.0;
const SECTION_HOME: u8 = 0;
const SECTION_QUICK: u8 = 1;
const SECTION_PC: u8 = 2;

pub fn nav_pane(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none()
        .fill(theme::BG_SIDE)
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
        .inner_margin(Margin::same(8.0));
    egui::SidePanel::left("nav")
        .resizable(true)
        .default_width(248.0)
        .width_range(170.0..=480.0)
        .frame(frame)
        .show_separator_line(false)
        .show(ctx, |ui| {
            // Settings pinned to the bottom, above a rule.
            egui::TopBottomPanel::bottom("nav_settings")
                .frame(Frame::none().inner_margin(Margin { left: 0.0, right: 0.0, top: 8.0, bottom: 0.0 }))
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    let y = ui.max_rect().top();
                    ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0_f32, theme::BORDER));
                    let open = app.settings_ui.open;
                    let r = row(app, ui, 0, "Settings", glyph::SETTINGS, theme::TEXT_DIM, false, false, open);
                    if r.resp.on_hover_text("Settings (Ctrl+,)").clicked() {
                        app.open_settings();
                    }
                });
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let current = app.tab().loc.clone();
                if let Some(home) = app.home.clone() {
                    folder_node(app, ui, SECTION_HOME, 0, "Home", glyph::HOME, theme::tint::GREY, &home, &current);
                }
                section_header(ui, "Pinned");
                for (k, p) in app.known.clone() {
                    folder_node(app, ui, SECTION_QUICK, 0, k.label(), glyph::for_known(k), glyph::tint_for_known(k), &p, &current);
                }
                section_header(ui, "Devices");
                this_pc_node(app, ui, &current);
            });
        });
}

fn section_header(ui: &mut Ui, text: &str) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(30.0);
        ui.label(egui::RichText::new(text.to_uppercase()).font(crate::fonts::semibold(11.0)).color(theme::TEXT_DIM));
    });
    ui.add_space(6.0);
}

struct Row {
    resp: egui::Response,
    arrow: egui::Response,
}

/// Draw one tree row and return its click targets.
#[allow(clippy::too_many_arguments)]
fn row(
    _app: &mut ExplorerApp,
    ui: &mut Ui,
    depth: usize,
    label: &str,
    g: &str,
    tint: egui::Color32,
    expanded: bool,
    has_arrow: bool,
    is_current: bool,
) -> Row {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let indent = 4.0 + depth as f32 * 16.0;
    let arrow_rect = Rect::from_center_size(pos2(rect.left() + indent + 8.0, rect.center().y), vec2(18.0, ROW_H));
    let arrow = ui.interact(arrow_rect, resp.id.with("arrow"), Sense::click());

    let fill = match (is_current, resp.hovered()) {
        (true, true) => theme::selected_hover(),
        (true, false) => theme::selected(),
        (false, true) => theme::hover(),
        _ => egui::Color32::TRANSPARENT,
    };
    let p = ui.painter().clone();
    p.rect_filled(rect, 6.0, fill);
    if has_arrow {
        let color = if arrow.hovered() { theme::TEXT } else { egui::Color32::from_rgb(0x8a, 0x8a, 0x8a) };
        let ag = if expanded { glyph::CHEVRON_DOWN } else { glyph::CHEVRON_RIGHT };
        p.text(arrow_rect.center(), Align2::CENTER_CENTER, ag, glyph::font(9.0), color);
    }
    p.text(pos2(rect.left() + indent + 26.0, rect.center().y), Align2::CENTER_CENTER, g, glyph::font(15.0), tint);
    let text_x = rect.left() + indent + 44.0;
    let font = if is_current { crate::fonts::semibold(13.5) } else { egui::FontId::proportional(13.5) };
    let gal = views::galley_font(ui, label, font, theme::TEXT, rect.right() - text_x - 4.0, 1, false);
    p.galley(pos2(text_x, rect.center().y - gal.size().y / 2.0), gal, theme::TEXT);
    Row { resp, arrow }
}

#[allow(clippy::too_many_arguments)]
fn folder_node(app: &mut ExplorerApp, ui: &mut Ui, section: u8, depth: usize, label: &str, g: &str, tint: egui::Color32, path: &Path, current: &Location) {
    let key = (section, path.to_path_buf());
    let expanded = app.nav.expanded.contains(&key);
    let known_empty = app.nav.children.get(path).is_some_and(|c| c.is_empty());
    let is_current = current.path() == Some(path);
    let r = row(app, ui, depth, label, g, tint, expanded, !known_empty, is_current);

    if r.arrow.clicked() || theme::double_click(ui, &r.resp, &key) {
        if expanded {
            app.nav.expanded.remove(&key);
        } else {
            app.nav.expanded.insert(key);
        }
    } else if r.resp.clicked() {
        app.actions.push(Action::Navigate(Location::Path(path.to_path_buf())));
    }
    if r.resp.middle_clicked() {
        app.actions.push(Action::NewTab(Location::Path(path.to_path_buf())));
    }
    if r.resp.secondary_clicked() {
        app.actions.push(Action::ContextMenu(MenuTarget::Path(path.to_path_buf())));
    }
    if let Some(pos) = app.drop.pos {
        app.drop.zones.push((r.resp.rect, path.to_path_buf()));
        if r.resp.rect.contains(pos) {
            ui.painter().rect_stroke(r.resp.rect, 6.0, egui::Stroke::new(1.5_f32, theme::ACCENT));
        }
    }
    r.resp.on_hover_text(path.display().to_string());

    if expanded {
        let show_hidden = app.settings.show_hidden;
        let kids: Vec<(String, PathBuf)> = app
            .nav
            .children
            .entry(path.to_path_buf())
            .or_insert_with(|| eio_core::list_subdirs(path, show_hidden))
            .clone();
        for (name, p) in kids {
            folder_node(app, ui, section, depth + 1, &name, glyph::FOLDER_FILL, theme::FOLDER, &p, current);
        }
        let archives: Vec<(String, PathBuf)> = app
            .nav
            .archives
            .entry(path.to_path_buf())
            .or_insert_with(|| list_archives(path, show_hidden))
            .clone();
        for (name, file) in archives {
            archive_node(app, ui, section, depth + 1, &name, &file, "", current);
        }
    }
}

/// Archive files directly inside `dir`, sorted by name.
fn list_archives(dir: &Path, show_hidden: bool) -> Vec<(String, PathBuf)> {
    use std::os::windows::fs::MetadataExt;
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|de| {
            de.metadata().is_ok_and(|m| m.is_file() && (show_hidden || m.file_attributes() & 0x6 == 0))
                && eio_archive::is_archive(&de.path())
        })
        .map(|de| (de.file_name().to_string_lossy().into_owned(), de.path()))
        .collect();
    v.sort_by_key(|(n, _)| n.to_lowercase());
    v
}

/// An archive (or a folder inside one) in the tree: expands like a folder.
#[allow(clippy::too_many_arguments)]
fn archive_node(app: &mut ExplorerApp, ui: &mut Ui, section: u8, depth: usize, label: &str, file: &Path, inner: &str, current: &Location) {
    // A stable key for the expanded set: the archive path plus the inner path.
    let key_path = if inner.is_empty() { file.join("\u{1}") } else { file.join(format!("\u{1}{inner}")) };
    let key = (section, key_path);
    let expanded = app.nav.expanded.contains(&key);
    let here = Location::Archive { file: file.to_path_buf(), inner: inner.to_string() };
    let is_current = *current == here;
    let (g, tint) = if inner.is_empty() { (glyph::ARCHIVE, theme::FOLDER) } else { (glyph::FOLDER_FILL, theme::FOLDER) };
    let r = row(app, ui, depth, label, g, tint, expanded, true, is_current);
    if r.arrow.clicked() || theme::double_click(ui, &r.resp, &key) {
        if expanded {
            app.nav.expanded.remove(&key);
        } else {
            app.nav.expanded.insert(key);
        }
    } else if r.resp.clicked() {
        app.actions.push(Action::Navigate(here.clone()));
    }
    if r.resp.middle_clicked() {
        app.actions.push(Action::NewTab(here));
    }
    r.resp.on_hover_text(if inner.is_empty() { file.display().to_string() } else { format!("{}\\{}", file.display(), inner.replace('/', "\\")) });
    if expanded {
        // Listing an archive reads its index once (cached by archive_ui).
        let dirs: Vec<(String, String)> = match crate::archive_ui::info(file) {
            Ok(info) => info.children(inner).filter(|e| e.is_dir && !e.path.is_empty()).map(|e| (e.name().to_string(), e.path.clone())).collect(),
            Err(_) => Vec::new(),
        };
        for (name, sub) in dirs {
            archive_node(app, ui, section, depth + 1, &name, file, &sub, current);
        }
    }
}

fn this_pc_node(app: &mut ExplorerApp, ui: &mut Ui, current: &Location) {
    let key = (SECTION_PC, PathBuf::new());
    // This PC starts expanded.
    let collapsed = app.nav.expanded.contains(&key);
    let is_current = *current == Location::ThisPc;
    let r = row(app, ui, 0, "This PC", glyph::PC, theme::ACCENT, !collapsed, true, is_current);
    if r.arrow.clicked() || theme::double_click(ui, &r.resp, &key) {
        if collapsed {
            app.nav.expanded.remove(&key);
        } else {
            app.nav.expanded.insert(key);
        }
    } else if r.resp.clicked() {
        app.actions.push(Action::Navigate(Location::ThisPc));
    }
    if r.resp.middle_clicked() {
        app.actions.push(Action::NewTab(Location::ThisPc));
    }
    if collapsed {
        return;
    }
    let drives: Vec<(String, PathBuf)> = app.drives.iter().map(|d| (d.display.clone(), d.root.clone())).collect();
    for (name, root) in drives {
        folder_node(app, ui, SECTION_PC, 1, &name, glyph::DRIVE, theme::tint::GREY, &root, current);
    }
}

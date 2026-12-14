//! Navigation pane: Home, Quick access folders and the This PC tree.

use std::path::{Path, PathBuf};

use egui::{pos2, vec2, Align2, Button, Frame, Margin, Rect, Sense, Ui};
use eio_core::Location;

use crate::app::{Action, ExplorerApp};
use crate::{glyph, theme, views};

const ROW_H: f32 = 28.0;
const SECTION_HOME: u8 = 0;
const SECTION_QUICK: u8 = 1;
const SECTION_PC: u8 = 2;

pub fn nav_pane(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG_CHROME).inner_margin(Margin { left: 6.0, right: 4.0, top: 6.0, bottom: 6.0 });
    egui::SidePanel::left("nav")
        .resizable(true)
        .default_width(250.0)
        .width_range(160.0..=480.0)
        .frame(frame)
        .show_separator_line(false)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let current = app.tab().loc.clone();
                if let Some(home) = app.home.clone() {
                    folder_node(app, ui, SECTION_HOME, 0, "Home", glyph::HOME, &home, &current);
                }
                ui.add_space(6.0);
                for (k, p) in app.known.clone() {
                    folder_node(app, ui, SECTION_QUICK, 0, k.label(), glyph::for_known(k), &p, &current);
                }
                ui.add_space(6.0);
                let y = ui.cursor().top();
                ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0_f32, theme::BORDER));
                ui.add_space(6.0);
                this_pc_node(app, ui, &current);
            });
        });
}

struct Row {
    resp: egui::Response,
    arrow: egui::Response,
}

/// Draw one tree row and return its click targets.
#[allow(clippy::too_many_arguments)]
fn row(
    app: &mut ExplorerApp,
    ui: &mut Ui,
    depth: usize,
    label: &str,
    fallback_glyph: &str,
    icon_path: Option<&Path>,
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
    p.rect_filled(rect.shrink2(vec2(0.0, 1.0)), 4.0, fill);
    if is_current {
        let pill = Rect::from_center_size(pos2(rect.left() + 2.0, rect.center().y), vec2(3.0, 16.0));
        p.rect_filled(pill, 2.0, theme::ACCENT);
    }
    if has_arrow {
        let color = if arrow.hovered() { theme::TEXT } else { theme::TEXT_DIM };
        let g = if expanded { glyph::CHEVRON_DOWN } else { glyph::CHEVRON_RIGHT };
        p.text(arrow_rect.center(), Align2::CENTER_CENTER, g, glyph::font(9.0), color);
    }
    let icon_rect = Rect::from_center_size(pos2(rect.left() + indent + 28.0, rect.center().y), vec2(16.0, 16.0));
    let px = (16.0 * ui.ctx().pixels_per_point()).round() as u32;
    match icon_path.and_then(|ip| app.icons.for_path(ip, px)) {
        Some(t) => {
            p.image(t.id(), icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
        }
        None => {
            p.text(icon_rect.center(), Align2::CENTER_CENTER, fallback_glyph, glyph::font(15.0), theme::ACCENT);
        }
    }
    let text_x = rect.left() + indent + 44.0;
    let g = views::galley(ui, label, 13.5, theme::TEXT, rect.right() - text_x - 4.0, 1, false);
    p.galley(pos2(text_x, rect.center().y - g.size().y / 2.0), g, theme::TEXT);
    Row { resp, arrow }
}

fn location_menu(ui: &mut Ui, actions: &mut Vec<Action>, path: &Path) {
    let loc = Location::Path(path.to_path_buf());
    if ui.button("Open in new tab").clicked() {
        actions.push(Action::NewTab(loc.clone()));
        ui.close_menu();
    }
    if ui.button("Open in new window").clicked() {
        actions.push(Action::NewWindow(loc));
        ui.close_menu();
    }
    if ui.button("Open in Terminal").clicked() {
        actions.push(Action::Terminal(path.to_path_buf()));
        ui.close_menu();
    }
    ui.separator();
    if ui.add(Button::new("Copy as path").shortcut_text("Ctrl+Shift+C")).clicked() {
        actions.push(Action::CopyText(format!("\"{}\"", path.display())));
        ui.close_menu();
    }
    ui.separator();
    if ui.add(Button::new("Properties").shortcut_text("Alt+Enter")).clicked() {
        actions.push(Action::Properties(path.to_path_buf()));
        ui.close_menu();
    }
}

#[allow(clippy::too_many_arguments)]
fn folder_node(app: &mut ExplorerApp, ui: &mut Ui, section: u8, depth: usize, label: &str, g: &str, path: &Path, current: &Location) {
    let key = (section, path.to_path_buf());
    let expanded = app.nav.expanded.contains(&key);
    let known_empty = app.nav.children.get(path).is_some_and(|c| c.is_empty());
    let is_current = current.path() == Some(path);
    let r = row(app, ui, depth, label, g, Some(path), expanded, !known_empty, is_current);

    if r.arrow.clicked() || r.resp.double_clicked() {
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
    r.resp.on_hover_text(path.display().to_string()).context_menu(|ui| location_menu(ui, &mut app.actions, path));

    if expanded {
        let show_hidden = app.settings.show_hidden;
        let kids: Vec<(String, PathBuf)> = app
            .nav
            .children
            .entry(path.to_path_buf())
            .or_insert_with(|| eio_core::list_subdirs(path, show_hidden))
            .clone();
        for (name, p) in kids {
            folder_node(app, ui, section, depth + 1, &name, glyph::FOLDER, &p, current);
        }
    }
}

fn this_pc_node(app: &mut ExplorerApp, ui: &mut Ui, current: &Location) {
    let key = (SECTION_PC, PathBuf::new());
    // This PC starts expanded.
    let collapsed = app.nav.expanded.contains(&key);
    let is_current = *current == Location::ThisPc;
    let r = row(app, ui, 0, "This PC", glyph::PC, None, !collapsed, true, is_current);
    if r.arrow.clicked() || r.resp.double_clicked() {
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
        folder_node(app, ui, SECTION_PC, 1, &name, glyph::DRIVE, &root, current);
    }
}

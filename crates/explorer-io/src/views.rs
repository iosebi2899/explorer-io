//! The content area: This PC page, Details view and the icon/list grids.

use std::path::PathBuf;
use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    pos2, vec2, Align, Align2, Button, Color32, CursorIcon, FontId, Frame, Galley, Margin, Rect,
    Response, RichText, ScrollArea, Sense, Stroke, TextFormat, Ui,
};
use eio_core::{Location, SortKey, ViewMode};

use crate::app::{Action, ExplorerApp};
use crate::icons::Icons;
use crate::settings::Settings;
use crate::tab::Tab;
use crate::{glyph, theme};

const ROW_H: f32 = 26.0;
const HEADER_H: f32 = 28.0;
const FULL_UV: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

/// Lay out text truncated with an ellipsis after `rows` lines.
pub fn galley(ui: &Ui, text: &str, size: f32, color: Color32, width: f32, rows: usize, center: bool) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(FontId::proportional(size), color));
    job.wrap = TextWrapping { max_width: width.max(1.0), max_rows: rows, break_anywhere: rows == 1, overflow_character: Some('…') };
    if center {
        job.halign = Align::Center;
    }
    ui.fonts(|f| f.layout_job(job))
}

/// Draw a texture fitted (aspect preserved) and centred inside `rect`.
fn paint_fitted(ui: &Ui, tex: &egui::TextureHandle, rect: Rect, tint: Color32) {
    let size = tex.size_vec2();
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    let r = Rect::from_center_size(rect.center(), size * scale);
    ui.painter().image(tex.id(), r, FULL_UV, tint);
}

pub fn content(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG).inner_margin(Margin { left: 4.0, right: 0.0, top: 2.0, bottom: 0.0 });
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let ExplorerApp { tabs, active, icons, actions, settings, drives, known, .. } = app;
        let tab = &mut tabs[*active];
        ui.push_id(tab.id, |ui| match tab.loc {
            Location::ThisPc => this_pc(ui, drives, known, icons, actions),
            Location::Path(_) => {
                if let Some(err) = &tab.error {
                    centered_message(ui, &format!("Can't open this folder.\n{err}"));
                    return;
                }
                match tab.view_mode {
                    ViewMode::Details => details(ui, tab, icons, settings, actions),
                    _ => grid(ui, tab, icons, settings, actions),
                }
            }
        });
    });
}

fn centered_message(ui: &mut Ui, text: &str) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| ui.label(RichText::new(text).color(theme::TEXT_DIM)));
}

fn empty_message(ui: &Ui, rect: Rect, tab: &Tab) {
    let text = if tab.loading {
        "Working on it…"
    } else if !tab.filter.is_empty() {
        "No items match your search."
    } else {
        "This folder is empty."
    };
    ui.painter().text(
        pos2(rect.center().x, rect.top() + 40.0),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(14.0),
        theme::TEXT_DIM,
    );
}

// ---------------------------------------------------------------------------
// Item interaction and context menus
// ---------------------------------------------------------------------------

fn item_interact(ui: &Ui, tab: &mut Tab, i: usize, resp: &Response, actions: &mut Vec<Action>) {
    let (path, is_dir) = {
        let e = tab.entry(i);
        (e.path.clone(), e.is_dir)
    };
    if resp.clicked() {
        let m = ui.input(|inp| inp.modifiers);
        tab.click(i, m);
    }
    if resp.double_clicked() {
        actions.push(Action::Open(path.clone(), is_dir));
    }
    if resp.middle_clicked() && is_dir {
        actions.push(Action::NewTab(Location::Path(path)));
    }
    if resp.secondary_clicked() && !tab.is_selected(i) {
        tab.select_only(i);
    }
    resp.context_menu(|ui| item_menu(ui, tab, actions));
}

fn item_menu(ui: &mut Ui, tab: &Tab, actions: &mut Vec<Action>) {
    let sel: Vec<(PathBuf, bool)> = tab.selection().iter().map(|e| (e.path.clone(), e.is_dir)).collect();
    let Some((first, is_dir)) = sel.first().cloned() else {
        ui.close_menu();
        return;
    };
    ui.set_min_width(220.0);
    if ui.add(Button::new("Open").shortcut_text("Enter")).clicked() {
        actions.push(Action::OpenSelected);
        ui.close_menu();
    }
    if sel.len() == 1 && is_dir {
        if ui.button("Open in new tab").clicked() {
            actions.push(Action::NewTab(Location::Path(first.clone())));
            ui.close_menu();
        }
        if ui.button("Open in new window").clicked() {
            actions.push(Action::NewWindow(Location::Path(first.clone())));
            ui.close_menu();
        }
    }
    if sel.len() == 1 && !is_dir && ui.button("Open with…").clicked() {
        actions.push(Action::OpenWith(first.clone()));
        ui.close_menu();
    }
    ui.separator();
    let term_dir = if is_dir { Some(first.clone()) } else { first.parent().map(|p| p.to_path_buf()) };
    if let Some(dir) = term_dir {
        if ui.button("Open in Terminal").clicked() {
            actions.push(Action::Terminal(dir));
            ui.close_menu();
        }
    }
    if ui.add(Button::new("Copy as path").shortcut_text("Ctrl+Shift+C")).clicked() {
        let text: Vec<String> = sel.iter().map(|(p, _)| format!("\"{}\"", p.display())).collect();
        actions.push(Action::CopyText(text.join("\r\n")));
        ui.close_menu();
    }
    ui.separator();
    if ui.add(Button::new("Properties").shortcut_text("Alt+Enter")).clicked() {
        actions.push(Action::Properties(first));
        ui.close_menu();
    }
}

fn background_menu(ui: &mut Ui, tab: &Tab, actions: &mut Vec<Action>) {
    ui.set_min_width(220.0);
    ui.menu_button("View", |ui| {
        for v in ViewMode::ALL {
            if ui.selectable_label(tab.view_mode == v, v.label()).clicked() {
                actions.push(Action::SetView(v));
                ui.close_menu();
            }
        }
    });
    ui.menu_button("Sort by", |ui| {
        for k in SortKey::ALL {
            if ui.selectable_label(tab.sort == k, k.label()).clicked() {
                actions.push(Action::SortBy(k));
                ui.close_menu();
            }
        }
    });
    if ui.add(Button::new("Refresh").shortcut_text("F5")).clicked() {
        actions.push(Action::Refresh);
        ui.close_menu();
    }
    ui.separator();
    if let Some(p) = tab.loc.path() {
        if ui.button("Open in Terminal").clicked() {
            actions.push(Action::Terminal(p.to_path_buf()));
            ui.close_menu();
        }
        if ui.button("Copy folder path").clicked() {
            actions.push(Action::CopyText(p.display().to_string()));
            ui.close_menu();
        }
        ui.separator();
        if ui.button("Properties").clicked() {
            actions.push(Action::Properties(p.to_path_buf()));
            ui.close_menu();
        }
    }
}

fn item_fill(selected: bool, hovered: bool) -> Color32 {
    match (selected, hovered) {
        (true, true) => theme::selected_hover(),
        (true, false) => theme::selected(),
        (false, true) => theme::hover(),
        _ => Color32::TRANSPARENT,
    }
}

// ---------------------------------------------------------------------------
// Details view
// ---------------------------------------------------------------------------

fn details(ui: &mut Ui, tab: &mut Tab, icons: &mut Icons, settings: &mut Settings, actions: &mut Vec<Action>) {
    const COLS: [SortKey; 4] = [SortKey::Name, SortKey::Modified, SortKey::Type, SortKey::Size];
    let left_pad = 8.0;

    // Header: click to sort, drag the edges to resize.
    let (hrect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_H), Sense::hover());
    let mut x = hrect.left() + left_pad;
    for (ci, key) in COLS.iter().enumerate() {
        let w = settings.columns[ci];
        let r = Rect::from_min_size(pos2(x, hrect.top()), vec2(w, HEADER_H));
        let resp = ui.interact(r, ui.id().with(("hdr", ci)), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 4.0, theme::hover());
        }
        let label_pos = if *key == SortKey::Size { pos2(r.right() - 10.0, r.center().y) } else { pos2(r.left() + 8.0, r.center().y) };
        let align = if *key == SortKey::Size { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
        ui.painter().text(label_pos, align, key.label(), FontId::proportional(13.0), theme::TEXT_DIM);
        if tab.sort == *key {
            let g = if tab.sort_ascending { glyph::CHEVRON_UP } else { glyph::CHEVRON_DOWN };
            ui.painter().text(pos2(r.center().x, r.top() + 5.0), Align2::CENTER_CENTER, g, glyph::font(8.0), theme::TEXT_DIM);
        }
        if resp.clicked() {
            actions.push(Action::SortBy(*key));
        }
        let edge = Rect::from_x_y_ranges(r.right() - 4.0..=r.right() + 4.0, r.y_range());
        let drag = ui.interact(edge, ui.id().with(("resize", ci)), Sense::drag());
        if drag.hovered() || drag.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if drag.dragged() {
            settings.columns[ci] = (w + drag.drag_delta().x).max(50.0);
        }
        ui.painter().vline(r.right(), r.y_range().shrink(6.0), Stroke::new(1.0_f32, theme::BORDER));
        x += w;
    }

    let body = ui.available_rect_before_wrap();
    let bg = ui.interact(body, ui.id().with("bg"), Sense::click());
    if tab.view.is_empty() {
        empty_message(ui, body, tab);
    }
    if tab.ensure_visible {
        tab.ensure_visible = false;
        if let Some(c) = tab.cursor {
            tab.scroll_into_view(c, ROW_H);
        }
    }

    let px = (16.0 * ui.ctx().pixels_per_point()).round() as u32;
    let show_ext = settings.show_extensions;
    let cols = settings.columns;
    let mut area = ScrollArea::vertical().auto_shrink([false, false]).drag_to_scroll(false);
    if let Some(off) = tab.pending_scroll.take() {
        area = area.vertical_scroll_offset(off);
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let n = tab.view.len();
    let out = area.show_rows(ui, ROW_H, n, |ui, range| {
        for i in range {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
            {
                let e = tab.entry(i);
                let selected = tab.selected.contains(&e.name);
                let p = ui.painter();
                p.rect_filled(rect.shrink2(vec2(2.0, 1.0)), 4.0, item_fill(selected, resp.hovered()));
                if tab.cursor == Some(i) && !selected {
                    p.rect_stroke(rect.shrink2(vec2(2.0, 1.0)), 4.0, Stroke::new(1.0_f32, theme::BORDER));
                }
                let dim = e.is_hidden();
                let text_color = if dim { theme::TEXT_DIM } else { theme::TEXT };
                let mut x = rect.left() + left_pad;
                let cy = rect.center().y;

                // Name with icon.
                let icon_rect = Rect::from_center_size(pos2(x + 16.0, cy), vec2(16.0, 16.0));
                match icons.for_entry(e, px, false) {
                    Some(t) => paint_fitted(ui, &t, icon_rect, if dim { Color32::from_white_alpha(130) } else { Color32::WHITE }),
                    None => {
                        let g = if e.is_dir { glyph::FOLDER } else { glyph::DOCUMENT };
                        p.text(icon_rect.center(), Align2::CENTER_CENTER, g, glyph::font(14.0), theme::TEXT_DIM);
                    }
                }
                let g = galley(ui, e.display_name(show_ext), 13.5, text_color, cols[0] - 36.0, 1, false);
                p.galley(pos2(x + 30.0, cy - g.size().y / 2.0), g, text_color);
                x += cols[0];

                let g = galley(ui, &e.modified_text, 13.0, theme::TEXT_DIM, cols[1] - 16.0, 1, false);
                p.galley(pos2(x + 8.0, cy - g.size().y / 2.0), g, theme::TEXT_DIM);
                x += cols[1];

                let g = galley(ui, &e.type_name, 13.0, theme::TEXT_DIM, cols[2] - 16.0, 1, false);
                p.galley(pos2(x + 8.0, cy - g.size().y / 2.0), g, theme::TEXT_DIM);
                x += cols[2];

                if !e.is_dir {
                    p.text(
                        pos2(x + cols[3] - 10.0, cy),
                        Align2::RIGHT_CENTER,
                        eio_core::format_size_kb(e.size),
                        FontId::proportional(13.0),
                        theme::TEXT_DIM,
                    );
                }
            }
            item_interact(ui, tab, i, &resp, actions);
        }
    });
    tab.scroll = out.state.offset.y;
    tab.viewport_h = out.inner_rect.height();

    if bg.clicked() {
        tab.clear_selection();
    }
    bg.context_menu(|ui| background_menu(ui, tab, actions));
}

// ---------------------------------------------------------------------------
// Icon and list grids
// ---------------------------------------------------------------------------

fn grid(ui: &mut Ui, tab: &mut Tab, icons: &mut Icons, settings: &Settings, actions: &mut Vec<Action>) {
    // (icon size, cell size, label beside the icon)
    let (icon, cell, beside) = match tab.view_mode {
        ViewMode::ExtraLargeIcons => (256.0, vec2(280.0, 304.0), false),
        ViewMode::LargeIcons => (96.0, vec2(128.0, 146.0), false),
        ViewMode::MediumIcons => (48.0, vec2(96.0, 96.0), false),
        ViewMode::SmallIcons => (16.0, vec2(220.0, ROW_H), true),
        ViewMode::List | ViewMode::Details => (16.0, vec2(280.0, ROW_H), true),
    };
    let width = (ui.available_width() - 16.0).max(cell.x);
    let cols = ((width / cell.x) as usize).max(1);
    // Spread icon cells to use the full width; list cells keep their width.
    let cell_w = if beside { cell.x } else { width / cols as f32 };
    tab.grid_cols = cols;
    let n = tab.view.len();
    let rows = n.div_ceil(cols);

    let body = ui.available_rect_before_wrap();
    let bg = ui.interact(body, ui.id().with("bg"), Sense::click());
    if n == 0 {
        empty_message(ui, body, tab);
    }
    if tab.ensure_visible {
        tab.ensure_visible = false;
        if let Some(c) = tab.cursor {
            tab.scroll_into_view(c / cols, cell.y);
        }
    }

    let ppp = ui.ctx().pixels_per_point();
    let px = (icon * ppp).round() as u32;
    let thumbs = icon >= 48.0;
    let show_ext = settings.show_extensions;
    let mut area = ScrollArea::vertical().auto_shrink([false, false]).drag_to_scroll(false);
    if let Some(off) = tab.pending_scroll.take() {
        area = area.vertical_scroll_offset(off);
    }
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let out = area.show_rows(ui, cell.y, rows, |ui, range| {
        for r in range {
            let (row_rect, _) = ui.allocate_exact_size(vec2(width, cell.y), Sense::hover());
            for c in 0..cols {
                let i = r * cols + c;
                if i >= n {
                    break;
                }
                let rect = Rect::from_min_size(pos2(row_rect.left() + c as f32 * cell_w, row_rect.top()), vec2(cell_w, cell.y)).shrink(2.0);
                let resp = ui.interact(rect, ui.id().with(("cell", i)), Sense::click());
                {
                    let e = tab.entry(i);
                    let selected = tab.selected.contains(&e.name);
                    let p = ui.painter();
                    p.rect_filled(rect, 4.0, item_fill(selected, resp.hovered()));
                    if tab.cursor == Some(i) && !selected {
                        p.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, theme::BORDER));
                    }
                    let dim = e.is_hidden();
                    let tint = if dim { Color32::from_white_alpha(130) } else { Color32::WHITE };
                    let text_color = if dim { theme::TEXT_DIM } else { theme::TEXT };
                    let icon_rect = if beside {
                        Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(icon, icon))
                    } else {
                        Rect::from_center_size(pos2(rect.center().x, rect.top() + 6.0 + icon / 2.0), vec2(icon, icon))
                    };
                    match icons.for_entry(e, px, thumbs) {
                        Some(t) => paint_fitted(ui, &t, icon_rect, tint),
                        None => {
                            let g = if e.is_dir { glyph::FOLDER } else { glyph::DOCUMENT };
                            p.text(icon_rect.center(), Align2::CENTER_CENTER, g, glyph::font(icon * 0.8), theme::TEXT_DIM);
                        }
                    }
                    let name = e.display_name(show_ext);
                    if beside {
                        let g = galley(ui, name, 13.5, text_color, rect.width() - 36.0, 1, false);
                        p.galley(pos2(rect.left() + 30.0, rect.center().y - g.size().y / 2.0), g, text_color);
                    } else {
                        let g = galley(ui, name, 13.0, text_color, rect.width() - 8.0, 2, true);
                        p.galley(pos2(rect.center().x, icon_rect.bottom() + 6.0), g, text_color);
                    }
                }
                item_interact(ui, tab, i, &resp.on_hover_text_at_pointer(tab.entry(i).name.clone()), actions);
            }
        }
    });
    tab.scroll = out.state.offset.y;
    tab.viewport_h = out.inner_rect.height();

    if bg.clicked() {
        tab.clear_selection();
    }
    bg.context_menu(|ui| background_menu(ui, tab, actions));
}

// ---------------------------------------------------------------------------
// This PC
// ---------------------------------------------------------------------------

fn this_pc(
    ui: &mut Ui,
    drives: &[eio_shell::DriveInfo],
    known: &[(eio_shell::KnownFolder, PathBuf)],
    icons: &mut Icons,
    actions: &mut Vec<Action>,
) {
    let ppp = ui.ctx().pixels_per_point();
    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new("Folders").size(15.0).strong());
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for (k, path) in known {
                let (rect, resp) = ui.allocate_exact_size(vec2(220.0, 56.0), Sense::click());
                ui.painter().rect_filled(rect, 6.0, item_fill(false, resp.hovered()));
                let icon_rect = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(32.0, 32.0));
                match icons.for_path(path, (32.0 * ppp).round() as u32) {
                    Some(t) => paint_fitted(ui, &t, icon_rect, Color32::WHITE),
                    None => {
                        ui.painter().text(icon_rect.center(), Align2::CENTER_CENTER, glyph::for_known(*k), glyph::font(24.0), theme::ACCENT);
                    }
                }
                ui.painter().text(pos2(rect.left() + 56.0, rect.center().y), Align2::LEFT_CENTER, k.label(), FontId::proportional(14.0), theme::TEXT);
                tile_actions(&resp, path, actions);
            }
        });

        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new("Devices and drives").size(15.0).strong());
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            if drives.is_empty() {
                ui.weak("Loading drives…");
            }
            for d in drives {
                let (rect, resp) = ui.allocate_exact_size(vec2(300.0, 76.0), Sense::click());
                let p = ui.painter();
                p.rect_filled(rect, 6.0, item_fill(false, resp.hovered()));
                let icon_rect = Rect::from_center_size(pos2(rect.left() + 34.0, rect.center().y), vec2(48.0, 48.0));
                match icons.for_path(&d.root, (48.0 * ppp).round() as u32) {
                    Some(t) => paint_fitted(ui, &t, icon_rect, Color32::WHITE),
                    None => {
                        p.text(icon_rect.center(), Align2::CENTER_CENTER, glyph::DRIVE, glyph::font(30.0), theme::TEXT_DIM);
                    }
                }
                let tx = rect.left() + 68.0;
                let tw = rect.right() - tx - 12.0;
                let g = galley(ui, &d.display, 14.0, theme::TEXT, tw, 1, false);
                p.galley(pos2(tx, rect.top() + 10.0), g, theme::TEXT);
                if d.total > 0 {
                    let used = 1.0 - d.free as f32 / d.total as f32;
                    let bar = Rect::from_min_size(pos2(tx, rect.top() + 34.0), vec2(tw, 6.0));
                    p.rect_filled(bar, 3.0, Color32::from_gray(0x3c));
                    let color = if used > 0.9 { Color32::from_rgb(0xe8, 0x11, 0x23) } else { theme::ACCENT };
                    p.rect_filled(Rect::from_min_size(bar.min, vec2(tw * used, 6.0)), 3.0, color);
                    p.text(
                        pos2(tx, rect.top() + 56.0),
                        Align2::LEFT_CENTER,
                        format!("{} free of {}", eio_core::format_size(d.free), eio_core::format_size(d.total)),
                        FontId::proportional(12.0),
                        theme::TEXT_DIM,
                    );
                }
                tile_actions(&resp, &d.root, actions);
            }
        });
    });
}

fn tile_actions(resp: &Response, path: &std::path::Path, actions: &mut Vec<Action>) {
    let loc = Location::Path(path.to_path_buf());
    if resp.clicked() {
        actions.push(Action::Navigate(loc.clone()));
    }
    if resp.middle_clicked() {
        actions.push(Action::NewTab(loc.clone()));
    }
    resp.context_menu(|ui| {
        if ui.button("Open in new tab").clicked() {
            actions.push(Action::NewTab(loc.clone()));
            ui.close_menu();
        }
        if ui.button("Open in Terminal").clicked() {
            actions.push(Action::Terminal(path.to_path_buf()));
            ui.close_menu();
        }
        ui.separator();
        if ui.button("Properties").clicked() {
            actions.push(Action::Properties(path.to_path_buf()));
            ui.close_menu();
        }
    });
}

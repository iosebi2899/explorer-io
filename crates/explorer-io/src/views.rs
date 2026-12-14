//! The content area: This PC page, Details view and the icon/list grids.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextWrapping};
use egui::{
    pos2, vec2, Align, Align2, Color32, CursorIcon, FontId, Frame, Galley, Key, Margin, Rect, Response,
    RichText, ScrollArea, Sense, Stroke, TextEdit, TextFormat, Ui, UiBuilder,
};
use eio_core::{Location, SortKey, ViewMode};

use crate::app::{Action, DropState, ExplorerApp, MenuTarget};
use crate::icons::Icons;
use crate::settings::Settings;
use crate::tab::Tab;
use crate::{glyph, theme};

const ROW_H: f32 = 26.0;
const HEADER_H: f32 = 28.0;
const FULL_UV: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

/// Shared state the views need besides the tab.
struct ViewCtx<'a> {
    icons: &'a mut Icons,
    actions: &'a mut Vec<Action>,
    settings: &'a mut Settings,
    cut: &'a HashSet<PathBuf>,
    drop: &'a mut DropState,
}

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
        let Some(other) = app.other_index() else {
            pane(app, ui, app.active);
            return;
        };
        // Dual pane: two folders side by side; a click makes a pane active.
        let full = ui.max_rect();
        let half = (full.width() - 6.0) / 2.0;
        let left = Rect::from_min_size(full.min, vec2(half, full.height()));
        let right = Rect::from_min_max(pos2(full.max.x - half, full.min.y), full.max);
        let (li, ri) = if app.other_left { (other, app.active) } else { (app.active, other) };
        let other_rect = if app.other_left { left } else { right };
        let pressed_other = ctx.input(|i| {
            (i.pointer.any_pressed() || i.raw.dropped_files.len() > 0)
                && i.pointer.interact_pos().is_some_and(|p| other_rect.contains(p))
        });
        if pressed_other {
            app.switch_pane();
        }
        for (idx, rect) in [(li, left), (ri, right)] {
            let focused = idx == app.active;
            let mut child = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(("pane", rect.min.x as i32)));
            child.set_clip_rect(rect);
            let title = app.tabs[idx].title(&app.drives);
            let color = if focused { theme::TEXT } else { theme::TEXT_DIM };
            let header = Frame::none()
                .fill(if focused { theme::BG_RAISED } else { theme::BG_CHROME })
                .inner_margin(Margin::symmetric(10.0, 5.0))
                .show(&mut child, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(title).size(13.0).color(color));
                })
                .response
                .rect;
            if focused {
                child.painter().line_segment([header.left_bottom(), header.right_bottom()], Stroke::new(2.0_f32, theme::ACCENT));
            }
            child.add_space(2.0);
            pane(app, &mut child, idx);
            // Dropping files on the pane's empty space puts them in its folder.
            if let Some(dir) = app.tabs[idx].loc.path().map(|p| p.to_path_buf()) {
                let body = Rect::from_min_max(pos2(rect.min.x, header.max.y), rect.max);
                if app.drop.pos.is_some_and(|p| body.contains(p)) && !app.drop.zones.iter().any(|z| z.0.contains(app.drop.pos.unwrap())) {
                    child.painter().rect_stroke(body.shrink(1.0), 4.0, Stroke::new(1.5_f32, theme::ACCENT));
                }
                app.drop.zones.push((body, dir));
            }
        }
        ui.painter().vline(full.min.x + half + 3.0, full.y_range(), Stroke::new(1.0_f32, theme::BORDER));
    });
}

/// One folder view: the tab at `idx`.
fn pane(app: &mut ExplorerApp, ui: &mut Ui, idx: usize) {
    let ExplorerApp { tabs, icons, actions, settings, drives, known, cut, drop, .. } = app;
    {
        let tab = &mut tabs[idx];
        let mut vc = ViewCtx { icons, actions, settings, cut, drop };
        ui.push_id(tab.id, |ui| match tab.loc {
            Location::ThisPc => this_pc(ui, drives, known, &mut vc),
            Location::Path(_) | Location::Archive { .. } | Location::Search { .. } => {
                if let Some(err) = &tab.error {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new(format!("Can't open this folder.\n{err}")).color(theme::TEXT_DIM)));
                    return;
                }
                match tab.view_mode {
                    ViewMode::Details => details(ui, tab, &mut vc),
                    _ => grid(ui, tab, &mut vc),
                }
            }
        });
    }
}

fn empty_message(ui: &Ui, rect: Rect, tab: &Tab) {
    let text = if tab.loading {
        "Working on it…"
    } else if !tab.filter.is_empty() {
        "No items match your search."
    } else {
        "This folder is empty."
    };
    ui.painter().text(pos2(rect.center().x, rect.top() + 40.0), Align2::CENTER_CENTER, text, FontId::proportional(14.0), theme::TEXT_DIM);
}

// ---------------------------------------------------------------------------
// Shared item behaviour
// ---------------------------------------------------------------------------

fn item_interact(ui: &Ui, tab: &mut Tab, i: usize, resp: &Response, vc: &mut ViewCtx) {
    let (path, is_dir) = {
        let e = tab.entry(i);
        (e.path.clone(), e.is_dir)
    };
    if resp.drag_started() && tab.renaming.is_none() {
        if !tab.is_selected(i) {
            tab.select_only(i);
        }
        vc.actions.push(Action::DragOut);
        return;
    }
    if resp.clicked() {
        let m = ui.input(|inp| inp.modifiers);
        tab.click(i, m);
    }
    if resp.double_clicked() {
        vc.actions.push(Action::Open(path.clone(), is_dir));
    }
    if resp.middle_clicked() && is_dir {
        vc.actions.push(Action::NewTab(Location::Path(path)));
    }
    if resp.secondary_clicked() {
        if !tab.is_selected(i) {
            tab.select_only(i);
        }
        vc.actions.push(Action::ContextMenu(MenuTarget::Selection));
    }
}

/// Register a folder as a drop target and highlight it when files hover.
fn drop_zone(ui: &Ui, rect: Rect, path: &std::path::Path, is_dir: bool, drop: &mut DropState) {
    let Some(pos) = drop.pos else { return };
    if !is_dir {
        return;
    }
    drop.zones.push((rect, path.to_path_buf()));
    if rect.contains(pos) {
        ui.painter().rect(rect, 4.0, theme::selected(), Stroke::new(1.5_f32, theme::ACCENT));
    }
}

/// In-place name editor. Commits on Enter or clicking away; Esc cancels.
fn rename_editor(ui: &mut Ui, tab: &mut Tab, rect: Rect, path: PathBuf, is_dir: bool, actions: &mut Vec<Action>) {
    let Some(r) = tab.renaming.as_mut() else { return };
    let id = ui.id().with("inline_rename");
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    let resp = child.add(
        TextEdit::singleline(&mut r.text)
            .id(id)
            .desired_width(rect.width())
            .margin(vec2(4.0, 2.0))
            .font(FontId::proportional(13.5)),
    );
    if r.start {
        r.start = false;
        resp.request_focus();
        // Select the name without its extension, like Explorer.
        let stem_len = match (is_dir, r.text.rfind('.')) {
            (false, Some(dot)) if dot > 0 => r.text[..dot].chars().count(),
            _ => r.text.chars().count(),
        };
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(stem_len))));
        state.store(ui.ctx(), id);
    } else if resp.lost_focus() {
        let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
        let text = r.text.clone();
        tab.renaming = None;
        if !cancelled {
            actions.push(Action::CommitRename(path, text));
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

/// Background (empty space) clicks: clear selection, folder menu.
fn background(tab: &mut Tab, bg: &Response, actions: &mut Vec<Action>) {
    if bg.clicked() {
        tab.clear_selection();
    }
    if bg.secondary_clicked() {
        tab.clear_selection();
        actions.push(Action::ContextMenu(MenuTarget::Background));
    }
}

// ---------------------------------------------------------------------------
// Details view
// ---------------------------------------------------------------------------

/// Column widths to draw: the saved ones, squeezed when the view is
/// narrower (dual pane, small window) so every column stays visible.
/// The Name column gives way first, then the others shrink evenly.
fn fit_columns(saved: [f32; 4], avail: f32) -> [f32; 4] {
    let total: f32 = saved.iter().sum();
    if total <= avail {
        return saved;
    }
    let mut c = saved;
    c[0] = (c[0] - (total - avail)).max(160.0_f32.min(saved[0]));
    let rest: f32 = c[1..].iter().sum();
    let room = (avail - c[0]).max(0.0);
    if rest > room {
        let k = room / rest;
        for w in &mut c[1..] {
            *w = (*w * k).max(60.0);
        }
    }
    c
}

fn details(ui: &mut Ui, tab: &mut Tab, vc: &mut ViewCtx) {
    const COLS: [SortKey; 4] = [SortKey::Name, SortKey::Modified, SortKey::Type, SortKey::Size];
    let left_pad = 8.0;
    let cols = fit_columns(vc.settings.columns, ui.available_width() - left_pad - 14.0);

    // Header: click to sort, drag the edges to resize.
    let (hrect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_H), Sense::hover());
    let mut x = hrect.left() + left_pad;
    for (ci, key) in COLS.iter().enumerate() {
        let w = cols[ci];
        let r = Rect::from_min_size(pos2(x, hrect.top()), vec2(w, HEADER_H));
        let resp = ui.interact(r, ui.id().with(("hdr", ci)), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 4.0, theme::hover());
        }
        let right = *key == SortKey::Size;
        let label_pos = if right { pos2(r.right() - 10.0, r.center().y) } else { pos2(r.left() + 8.0, r.center().y) };
        let align = if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
        ui.painter().text(label_pos, align, key.label(), FontId::proportional(13.0), theme::TEXT_DIM);
        if tab.sort == *key {
            let g = if tab.sort_ascending { glyph::CHEVRON_UP } else { glyph::CHEVRON_DOWN };
            ui.painter().text(pos2(r.center().x, r.top() + 5.0), Align2::CENTER_CENTER, g, glyph::font(8.0), theme::TEXT_DIM);
        }
        if resp.clicked() {
            vc.actions.push(Action::SortBy(*key));
        }
        let edge = Rect::from_x_y_ranges(r.right() - 4.0..=r.right() + 4.0, r.y_range());
        let drag = ui.interact(edge, ui.id().with(("resize", ci)), Sense::drag());
        if drag.hovered() || drag.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if drag.dragged() {
            vc.settings.columns[ci] = (w + drag.drag_delta().x).max(50.0);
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
    let show_ext = vc.settings.show_extensions;
    let mut area = ScrollArea::vertical().auto_shrink([false, false]).drag_to_scroll(false);
    if let Some(off) = tab.pending_scroll.take() {
        area = area.vertical_scroll_offset(off);
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let n = tab.view.len();
    let out = area.show_rows(ui, ROW_H, n, |ui, range| {
        for i in range {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click_and_drag());
            let (path, is_dir, renaming) = {
                let e = tab.entry(i);
                let renaming = tab.renaming.as_ref().is_some_and(|r| r.name == e.name);
                let selected = tab.selected.contains(&e.name);
                let p = ui.painter();
                let row = rect.shrink2(vec2(2.0, 1.0));
                p.rect_filled(row, 4.0, item_fill(selected, resp.hovered()));
                if tab.cursor == Some(i) && !selected {
                    p.rect_stroke(row, 4.0, Stroke::new(1.0_f32, theme::BORDER));
                }
                let faded = e.is_hidden() || vc.cut.contains(&e.path);
                let text_color = if faded { theme::TEXT_DIM } else { theme::TEXT };
                let mut x = rect.left() + left_pad;
                let cy = rect.center().y;

                // Name with icon.
                let icon_rect = Rect::from_center_size(pos2(x + 16.0, cy), vec2(16.0, 16.0));
                match vc.icons.for_entry(e, px, false) {
                    Some(t) => paint_fitted(ui, &t, icon_rect, if faded { Color32::from_white_alpha(120) } else { Color32::WHITE }),
                    None => {
                        let g = if e.is_dir { glyph::FOLDER } else { glyph::DOCUMENT };
                        p.text(icon_rect.center(), Align2::CENTER_CENTER, g, glyph::font(14.0), theme::TEXT_DIM);
                    }
                }
                if !renaming {
                    let g = galley(ui, e.display_name(show_ext), 13.5, text_color, cols[0] - 36.0, 1, false);
                    p.galley(pos2(x + 30.0, cy - g.size().y / 2.0), g, text_color);
                }
                x += cols[0];

                let g = galley(ui, &e.modified_text, 13.0, theme::TEXT_DIM, cols[1] - 16.0, 1, false);
                p.galley(pos2(x + 8.0, cy - g.size().y / 2.0), g, theme::TEXT_DIM);
                x += cols[1];

                let g = galley(ui, &e.type_name, 13.0, theme::TEXT_DIM, cols[2] - 16.0, 1, false);
                p.galley(pos2(x + 8.0, cy - g.size().y / 2.0), g, theme::TEXT_DIM);
                x += cols[2];

                // Folders show a size once it has been calculated (Ctrl+Shift+S).
                if !e.is_dir || e.size > 0 {
                    p.text(pos2(x + cols[3] - 10.0, cy), Align2::RIGHT_CENTER, eio_core::format_size_kb(e.size), FontId::proportional(13.0), theme::TEXT_DIM);
                }
                (e.path.clone(), e.is_dir, renaming)
            };
            drop_zone(ui, rect, &path, is_dir, vc.drop);
            if renaming {
                let r = Rect::from_min_max(pos2(rect.left() + left_pad + 26.0, rect.top() + 1.0), pos2(rect.left() + left_pad + cols[0] - 4.0, rect.bottom() - 1.0));
                rename_editor(ui, tab, r, path, is_dir, vc.actions);
            }
            item_interact(ui, tab, i, &resp, vc);
        }
    });
    tab.scroll = out.state.offset.y;
    tab.viewport_h = out.inner_rect.height();
    background(tab, &bg, vc.actions);
}

// ---------------------------------------------------------------------------
// Icon and list grids
// ---------------------------------------------------------------------------

fn grid(ui: &mut Ui, tab: &mut Tab, vc: &mut ViewCtx) {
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

    let px = (icon * ui.ctx().pixels_per_point()).round() as u32;
    let thumbs = icon >= 48.0;
    let show_ext = vc.settings.show_extensions;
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
                let resp = ui.interact(rect, ui.id().with(("cell", i)), Sense::click_and_drag());
                let (path, is_dir, renaming, name, label_top) = {
                    let e = tab.entry(i);
                    let renaming = tab.renaming.as_ref().is_some_and(|r| r.name == e.name);
                    let selected = tab.selected.contains(&e.name);
                    let p = ui.painter();
                    p.rect_filled(rect, 4.0, item_fill(selected, resp.hovered()));
                    if tab.cursor == Some(i) && !selected {
                        p.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, theme::BORDER));
                    }
                    let faded = e.is_hidden() || vc.cut.contains(&e.path);
                    let tint = if faded { Color32::from_white_alpha(120) } else { Color32::WHITE };
                    let text_color = if faded { theme::TEXT_DIM } else { theme::TEXT };
                    let icon_rect = if beside {
                        Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(icon, icon))
                    } else {
                        Rect::from_center_size(pos2(rect.center().x, rect.top() + 6.0 + icon / 2.0), vec2(icon, icon))
                    };
                    match vc.icons.for_entry(e, px, thumbs) {
                        Some(t) => paint_fitted(ui, &t, icon_rect, tint),
                        None => {
                            let g = if e.is_dir { glyph::FOLDER } else { glyph::DOCUMENT };
                            p.text(icon_rect.center(), Align2::CENTER_CENTER, g, glyph::font(icon * 0.8), theme::TEXT_DIM);
                        }
                    }
                    let name = e.display_name(show_ext);
                    if !renaming {
                        if beside {
                            let g = galley(ui, name, 13.5, text_color, rect.width() - 36.0, 1, false);
                            p.galley(pos2(rect.left() + 30.0, rect.center().y - g.size().y / 2.0), g, text_color);
                        } else {
                            let g = galley(ui, name, 13.0, text_color, rect.width() - 8.0, 2, true);
                            p.galley(pos2(rect.center().x, icon_rect.bottom() + 6.0), g, text_color);
                        }
                    }
                    (e.path.clone(), e.is_dir, renaming, e.name.clone(), icon_rect.bottom() + 4.0)
                };
                drop_zone(ui, rect, &path, is_dir, vc.drop);
                if renaming {
                    let r = if beside {
                        Rect::from_min_max(pos2(rect.left() + 26.0, rect.top()), rect.max)
                    } else {
                        Rect::from_min_size(pos2(rect.left() + 2.0, label_top), vec2(rect.width() - 4.0, 24.0))
                    };
                    rename_editor(ui, tab, r, path, is_dir, vc.actions);
                }
                item_interact(ui, tab, i, &resp.on_hover_text_at_pointer(name), vc);
            }
        }
    });
    tab.scroll = out.state.offset.y;
    tab.viewport_h = out.inner_rect.height();
    background(tab, &bg, vc.actions);
}

// ---------------------------------------------------------------------------
// This PC
// ---------------------------------------------------------------------------

fn this_pc(ui: &mut Ui, drives: &[eio_shell::DriveInfo], known: &[(eio_shell::KnownFolder, PathBuf)], vc: &mut ViewCtx) {
    let ppp = ui.ctx().pixels_per_point();
    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new("Folders").size(15.0).strong());
        });
        ui.add_space(6.0);
        let sel: Option<PathBuf> = ui.ctx().data(|d| d.get_temp(egui::Id::new("pc_sel")));
        tile_row(ui, |ui| {
            for (k, path) in known {
                let (rect, resp) = ui.allocate_exact_size(vec2(220.0, 56.0), Sense::click());
                ui.painter().rect_filled(rect, 6.0, item_fill(sel.as_ref() == Some(path), resp.hovered()));
                drop_zone(ui, rect, path, true, vc.drop);
                let icon_rect = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(32.0, 32.0));
                match vc.icons.for_path(path, (32.0 * ppp).round() as u32) {
                    Some(t) => paint_fitted(ui, &t, icon_rect, Color32::WHITE),
                    None => {
                        ui.painter().text(icon_rect.center(), Align2::CENTER_CENTER, glyph::for_known(*k), glyph::font(24.0), theme::ACCENT);
                    }
                }
                ui.painter().text(pos2(rect.left() + 56.0, rect.center().y), Align2::LEFT_CENTER, k.label(), FontId::proportional(14.0), theme::TEXT);
                tile_actions(ui, &resp, path, vc.actions);
            }
        });

        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new("Devices and drives").size(15.0).strong());
        });
        ui.add_space(6.0);
        tile_row(ui, |ui| {
            if drives.is_empty() {
                ui.weak("Loading drives…");
            }
            for d in drives {
                let (rect, resp) = ui.allocate_exact_size(vec2(300.0, 76.0), Sense::click());
                ui.painter().rect_filled(rect, 6.0, item_fill(sel.as_ref() == Some(&d.root), resp.hovered()));
                drop_zone(ui, rect, &d.root, true, vc.drop);
                let p = ui.painter();
                let icon_rect = Rect::from_center_size(pos2(rect.left() + 34.0, rect.center().y), vec2(48.0, 48.0));
                match vc.icons.for_path(&d.root, (48.0 * ppp).round() as u32) {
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
                tile_actions(ui, &resp, &d.root, vc.actions);
            }
        });
    });
}

/// Tiles that wrap onto new rows, all rows starting at the same indent.
fn tile_row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::none().inner_margin(egui::Margin { left: 8.0, right: 8.0, top: 0.0, bottom: 0.0 }).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            add(ui);
        });
    });
}

/// Click selects a tile, double-click opens it (like files and folders).
fn tile_actions(ui: &Ui, resp: &Response, path: &std::path::Path, actions: &mut Vec<Action>) {
    let loc = Location::Path(path.to_path_buf());
    if resp.clicked() || resp.secondary_clicked() {
        let p = path.to_path_buf();
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("pc_sel"), p));
    }
    if resp.double_clicked() {
        actions.push(Action::Navigate(loc.clone()));
    }
    if resp.middle_clicked() {
        actions.push(Action::NewTab(loc));
    }
    if resp.secondary_clicked() {
        actions.push(Action::ContextMenu(MenuTarget::Path(path.to_path_buf())));
    }
}

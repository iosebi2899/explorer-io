//! Window chrome from the UI refresh design: title bar with tabs and
//! window buttons, toolbar (navigation, address bar, search), command bar
//! and status bar.

use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{
    vec2, Align, Align2, Button, Color32, CursorIcon, Frame, Id, Key, Layout, Margin, Rect, RichText, Rounding, Sense,
    Stroke, TextEdit, TextFormat, UiBuilder, ViewportCommand,
};
use std::path::{Path, PathBuf};

use eio_core::{Location, SortKey, ViewMode};

use crate::app::{Action, ExplorerApp};
use crate::{glyph, theme, views};

/// Glyph followed by a text label, for buttons and menus.
pub fn icon_label(g: &str, text: &str) -> LayoutJob {
    icon_label_colored(g, text, theme::TEXT, theme::TEXT)
}

pub fn icon_label_colored(g: &str, text: &str, icon: Color32, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(g, 0.0, TextFormat { font_id: glyph::font(14.0), color: icon, valign: Align::Center, ..Default::default() });
    if !text.is_empty() {
        job.append(
            text,
            8.0,
            TextFormat { font_id: egui::FontId::proportional(13.5), color, valign: Align::Center, ..Default::default() },
        );
    }
    job
}

/// Label for a drop-down command: icon, text, small chevron.
fn dropdown_label(g: &str, text: &str, icon: Color32) -> LayoutJob {
    let mut job = icon_label_colored(g, text, icon, theme::TEXT);
    job.append(
        glyph::CHEVRON_DOWN,
        8.0,
        TextFormat { font_id: glyph::font(9.0), color: theme::TEXT_DIM, valign: Align::Center, ..Default::default() },
    );
    job
}

// ---------------------------------------------------------------------------
// Title bar: logo, tabs, new tab, drag area, window buttons.
// ---------------------------------------------------------------------------

pub fn tab_strip(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG_TITLE).inner_margin(Margin { left: 10.0, right: 0.0, top: 0.0, bottom: 0.0 });
    egui::TopBottomPanel::top("tabs").frame(frame).exact_height(40.0).show_separator_line(false).show(ctx, |ui| {
        let full = ui.max_rect();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // Logo
            let (logo, _) = ui.allocate_exact_size(vec2(22.0, 40.0), Sense::hover());
            let lr = Rect::from_center_size(logo.center(), vec2(22.0, 22.0));
            ui.painter().rect_filled(lr, 5.0, theme::ACCENT);
            ui.painter().text(lr.center(), Align2::CENTER_CENTER, "e", egui::FontId::proportional(14.0), theme::ON_ACCENT);
            ui.add_space(4.0);

            let n = app.tabs.len();
            let buttons_w = 46.0 * 3.0;
            let w = ((ui.available_width() - buttons_w - 60.0) / n as f32).clamp(110.0, 240.0);
            for i in 0..n {
                let title = app.tabs[i].title(&app.drives);
                let is_pc = app.tabs[i].loc == Location::ThisPc;
                let active = i == app.active;
                let (slot, _) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
                let rect = Rect::from_min_max(slot.min + vec2(0.0, 6.0), slot.max);
                let resp = ui.interact(rect, Id::new(("tab", app.tabs[i].id)), Sense::click());
                let hovered = resp.hovered();
                let fill = if active {
                    theme::BG_CHROME
                } else if hovered {
                    Color32::from_rgb(0x1a, 0x1a, 0x1a)
                } else {
                    Color32::TRANSPARENT
                };
                let p = ui.painter();
                p.rect_filled(rect, Rounding { nw: 8.0, ne: 8.0, sw: 0.0, se: 0.0 }, fill);
                let icon = match &app.tabs[i].loc {
                    _ if is_pc => glyph::PC,
                    Location::Search { .. } => glyph::SEARCH,
                    Location::Archive { .. } => glyph::ARCHIVE,
                    _ => glyph::FOLDER,
                };
                p.text(
                    egui::pos2(rect.left() + 20.0, rect.center().y),
                    Align2::CENTER_CENTER,
                    icon,
                    glyph::font(14.0),
                    if active { theme::ACCENT } else { theme::TEXT_DIM },
                );
                let color = if active { theme::TEXT } else { theme::TEXT_DIM };
                let g = views::galley(ui, &title, 13.0, color, w - 68.0, 1, false);
                p.galley(egui::pos2(rect.left() + 36.0, rect.center().y - g.size().y / 2.0), g, color);

                let close_rect = Rect::from_center_size(egui::pos2(rect.right() - 18.0, rect.center().y), vec2(24.0, 24.0));
                let close = ui.interact(close_rect, resp.id.with("close"), Sense::click());
                if active || hovered || close.hovered() {
                    if close.hovered() {
                        ui.painter().rect_filled(close_rect, 4.0, theme::hover());
                    }
                    ui.painter().text(close_rect.center(), Align2::CENTER_CENTER, glyph::CLOSE, glyph::font(10.0), theme::TEXT_DIM);
                }
                if close.clicked() || resp.middle_clicked() {
                    app.actions.push(Action::CloseTab(i));
                } else if resp.clicked() {
                    app.actions.push(Action::SelectTab(i));
                }
                let loc = app.tabs[i].loc.clone();
                resp.on_hover_text(match &loc {
                    Location::ThisPc => "This PC".to_string(),
                    Location::Path(p) => p.display().to_string(),
                    Location::Search { root, query } => format!("\"{query}\" in {}", root.display()),
                    Location::Archive { file, inner } => format!("{}\\{}", file.display(), inner.replace('/', "\\")),
                })
                .context_menu(|ui| {
                    if ui.button("Duplicate tab").clicked() {
                        app.actions.push(Action::NewTab(loc.clone()));
                        ui.close_menu();
                    }
                    if ui.button("Open in new window").clicked() {
                        app.actions.push(Action::NewWindow(loc.clone()));
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.add(Button::new("Close tab").shortcut_text("Ctrl+W")).clicked() {
                        app.actions.push(Action::CloseTab(i));
                        ui.close_menu();
                    }
                });
            }
            let add = ui
                .add_sized([30.0, 28.0], Button::new(glyph::icon(glyph::ADD, 12.0).color(theme::TEXT_DIM)).frame(false))
                .on_hover_text("New tab (Ctrl+T)");
            if add.clicked() {
                app.actions.push(Action::NewTab(Location::ThisPc));
            }

            // The rest of the strip drags the window; double-click maximizes.
            let drag_w = (full.right() - buttons_w - ui.cursor().left()).max(0.0);
            let (drag, drag_resp) = ui.allocate_exact_size(vec2(drag_w, 40.0), Sense::click_and_drag());
            let _ = drag;
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            if theme::double_click(ui, &drag_resp, "title") {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }

            // Window buttons.
            let win_btn = |ui: &mut egui::Ui, g: &str, close: bool| -> egui::Response {
                let (r, resp) = ui.allocate_exact_size(vec2(46.0, 40.0), Sense::click());
                if resp.hovered() {
                    let fill = if close { Color32::from_rgb(0xc4, 0x2b, 0x1c) } else { Color32::from_white_alpha(14) };
                    ui.painter().rect_filled(r, 0.0, fill);
                }
                ui.painter().text(r.center(), Align2::CENTER_CENTER, g, glyph::font(10.0), theme::TEXT);
                resp
            };
            ui.spacing_mut().item_spacing.x = 0.0;
            if win_btn(ui, glyph::MIN, false).on_hover_text("Minimize").clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            let (g, tip) = if maximized { (glyph::RESTORE, "Restore") } else { (glyph::MAX, "Maximize") };
            if win_btn(ui, g, false).on_hover_text(tip).clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            if win_btn(ui, glyph::CHROME_CLOSE, true).on_hover_text("Close").clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        });
    });
}

/// Resize handles along the borderless window's edges and corners.
pub fn resize_edges(ctx: &egui::Context) {
    use egui::viewport::ResizeDirection as D;
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let r = ctx.screen_rect();
    let t = 5.0;
    let c = 12.0;
    let zones = [
        (Rect::from_min_max(r.min, r.min + vec2(c, c)), D::NorthWest, CursorIcon::ResizeNorthWest),
        (Rect::from_min_max(egui::pos2(r.max.x - c, r.min.y), egui::pos2(r.max.x, r.min.y + c)), D::NorthEast, CursorIcon::ResizeNorthEast),
        (Rect::from_min_max(egui::pos2(r.min.x, r.max.y - c), egui::pos2(r.min.x + c, r.max.y)), D::SouthWest, CursorIcon::ResizeSouthWest),
        (Rect::from_min_max(r.max - vec2(c, c), r.max), D::SouthEast, CursorIcon::ResizeSouthEast),
        (Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + t)), D::North, CursorIcon::ResizeNorth),
        (Rect::from_min_max(egui::pos2(r.min.x, r.max.y - t), r.max), D::South, CursorIcon::ResizeSouth),
        (Rect::from_min_max(r.min, egui::pos2(r.min.x + t, r.max.y)), D::West, CursorIcon::ResizeWest),
        (Rect::from_min_max(egui::pos2(r.max.x - t, r.min.y), r.max), D::East, CursorIcon::ResizeEast),
    ];
    egui::Area::new(Id::new("resize_edges")).order(egui::Order::Foreground).fixed_pos(r.min).show(ctx, |ui| {
        for (k, (zone, dir, cursor)) in zones.into_iter().enumerate() {
            let resp = ui.interact(zone, Id::new(("resize", k)), Sense::drag());
            if resp.hovered() || resp.dragged() {
                ctx.set_cursor_icon(cursor);
            }
            if resp.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Toolbar: back/forward/up/refresh, address bar, search box.
// ---------------------------------------------------------------------------

fn nav_button(ui: &mut egui::Ui, g: &str, tip: &str, enabled: bool) -> bool {
    let color = if enabled { theme::TEXT } else { theme::TEXT_DISABLED };
    ui.add_enabled(enabled, Button::new(glyph::icon(g, 14.0).color(color)).frame(false).min_size(vec2(32.0, 32.0)))
        .on_hover_text(tip)
        .clicked()
}

pub fn toolbar(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG_CHROME).inner_margin(Margin { left: 12.0, right: 12.0, top: 8.0, bottom: 6.0 });
    egui::TopBottomPanel::top("toolbar").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let tab = app.tab();
            let (b, f, u) = (tab.can_back(), tab.can_forward(), tab.loc.parent().is_some());
            if nav_button(ui, glyph::BACK, "Back (Alt+Left)", b) {
                app.actions.push(Action::Back);
            }
            if nav_button(ui, glyph::FORWARD, "Forward (Alt+Right)", f) {
                app.actions.push(Action::Forward);
            }
            if nav_button(ui, glyph::UP, "Up one level (Alt+Up)", u) {
                app.actions.push(Action::Up);
            }
            if nav_button(ui, glyph::REFRESH, "Refresh (F5)", true) {
                app.actions.push(Action::Refresh);
            }
            ui.add_space(6.0);
            let search_w = 320.0_f32.min(ui.available_width() * 0.32);
            let addr_w = ui.available_width() - search_w - 8.0;
            address_bar(app, ui, addr_w);
            ui.add_space(6.0);
            search_box(app, ui, search_w);
        });
    });
}

fn address_bar(app: &mut ExplorerApp, ui: &mut egui::Ui, width: f32) {
    let (rect, bg) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    let editing = app.address.editing;
    ui.painter().rect(rect, 6.0, theme::BG_INPUT, Stroke::new(1.0_f32, if editing { theme::ACCENT } else { theme::BORDER }));
    let inner = rect.shrink2(vec2(8.0, 2.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
    child.set_clip_rect(inner);

    if editing {
        let id = Id::new("address_edit");
        let resp = child.add(
            TextEdit::singleline(&mut app.address.text).id(id).frame(false).desired_width(f32::INFINITY).vertical_align(Align::Center),
        );
        if app.address.request_focus {
            app.address.request_focus = false;
            resp.request_focus();
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let len = app.address.text.chars().count();
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
            state.store(ui.ctx(), id);
        } else if resp.lost_focus() {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                app.actions.push(Action::Run(app.address.text.clone()));
            }
            app.address.editing = false;
        }
        return;
    }

    if bg.clicked() {
        app.actions.push(Action::EditAddress);
    }

    // Breadcrumbs: This PC > Local Disk (C:) > Users > ...
    let loc = app.tab().loc.clone();
    let mut crumbs: Vec<(String, Location)> = vec![("This PC".into(), Location::ThisPc)];
    let real = match &loc {
        Location::Path(p) => Some(p.clone()),
        Location::Archive { file, .. } => file.parent().map(Path::to_path_buf),
        Location::Search { root, .. } => Some(root.clone()),
        Location::ThisPc => None,
    };
    if let Some(p) = &real {
        for (k, (label, path)) in eio_core::path_segments(p).into_iter().enumerate() {
            let label = if k == 0 { app.drive_label(&path).map(str::to_owned).unwrap_or(label) } else { label };
            crumbs.push((label, Location::Path(path)));
        }
    }
    if let Location::Archive { file, inner } = &loc {
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        crumbs.push((name, Location::Archive { file: file.clone(), inner: String::new() }));
        let mut acc = String::new();
        for part in inner.split('/').filter(|s| !s.is_empty()) {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            crumbs.push((part.to_string(), Location::Archive { file: file.clone(), inner: acc.clone() }));
        }
    }
    if let Location::Search { query, .. } = &loc {
        crumbs.push((format!("Search results for \"{query}\""), loc.clone()));
    }
    child.spacing_mut().item_spacing.x = 2.0;
    let crumb_icon = match &loc {
        Location::ThisPc => glyph::PC,
        Location::Archive { .. } => glyph::ARCHIVE,
        Location::Search { .. } => glyph::SEARCH,
        Location::Path(_) => glyph::FOLDER,
    };
    child.label(glyph::icon(crumb_icon, 14.0).color(theme::TEXT_DIM));
    child.add_space(4.0);
    // Show the last crumbs that fit; the rest go behind "…".
    let first = crumbs.len().saturating_sub(((width / 120.0) as usize).max(2));
    if first > 0 {
        let hidden: Vec<(String, Location)> = crumbs[..first].to_vec();
        child
            .menu_button(RichText::new("…").color(theme::TEXT_DIM), |ui| {
                for (label, target) in hidden.iter().rev() {
                    if ui.add(Button::new(icon_label(glyph::FOLDER, label)).frame(false)).clicked() {
                        app.actions.push(Action::Navigate(target.clone()));
                        ui.close_menu();
                    }
                }
            })
            .response
            .on_hover_text("Show the rest of the path");
        child.label(glyph::icon(glyph::CHEVRON_RIGHT, 9.0).color(Color32::from_rgb(0x7a, 0x7a, 0x7a)));
    }
    let last = crumbs.len() - 1;
    for (k, (label, target)) in crumbs.iter().enumerate().skip(first) {
        let text = if k == last { RichText::new(label.as_str()).color(theme::TEXT).strong() } else { RichText::new(label.as_str()).color(theme::TEXT_DIM) };
        if child.add(Button::new(text).frame(false)).clicked() {
            app.actions.push(Action::Navigate(target.clone()));
        }
        // Chevron: drop-down of this crumb's subfolders.
        child.menu_button(glyph::icon(glyph::CHEVRON_RIGHT, 9.0).color(Color32::from_rgb(0x7a, 0x7a, 0x7a)), |ui| {
            ui.set_min_width(220.0);
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                let children: Vec<(String, Location)> = match target {
                    Location::ThisPc => app.drives.iter().map(|d| (d.display.clone(), Location::Path(d.root.clone()))).collect(),
                    Location::Path(p) => {
                        let show_hidden = app.settings.show_hidden;
                        app.subdir_cache
                            .entry(p.clone())
                            .or_insert_with(|| eio_core::list_subdirs(p, show_hidden))
                            .iter()
                            .map(|(n, p)| (n.clone(), Location::Path(p.clone())))
                            .collect()
                    }
                    Location::Archive { file, inner } => crate::archive_ui::info(file)
                        .map(|info| {
                            info.children(inner)
                                .filter(|e| e.is_dir)
                                .map(|e| (e.name().to_string(), Location::Archive { file: file.clone(), inner: e.path.clone() }))
                                .collect()
                        })
                        .unwrap_or_default(),
                    Location::Search { .. } => Vec::new(),
                };
                if children.is_empty() {
                    ui.weak("No subfolders");
                }
                for (name, l) in children {
                    if ui.add(Button::new(icon_label_colored(glyph::FOLDER_FILL, &name, theme::FOLDER, theme::TEXT)).frame(false)).clicked() {
                        app.actions.push(Action::Navigate(l));
                        ui.close_menu();
                    }
                }
            });
        });
    }
}

fn search_box(app: &mut ExplorerApp, ui: &mut egui::Ui, width: f32) {
    let title = app.tab().title(&app.drives);
    let id = Id::new("search_box");
    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    ui.painter().rect(rect, 6.0, theme::BG_INPUT, Stroke::new(1.0_f32, if focused { theme::ACCENT } else { theme::BORDER }));
    let inner = rect.shrink2(vec2(10.0, 0.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
    child.set_clip_rect(rect);
    child.spacing_mut().item_spacing.x = 6.0;
    child.label(glyph::icon(glyph::SEARCH, 13.0).color(theme::TEXT_DIM));

    let subfolders = app.settings.search_subfolders;
    let toggle_w = 84.0;
    let tab = &mut app.tabs[app.active];
    let hint = match &tab.loc {
        Location::Search { query, .. } => format!("Results for \"{query}\""),
        _ => format!("Search {title}"),
    };
    let edit_w = (child.available_width() - toggle_w - 4.0).max(40.0);
    let resp = child.add_sized(
        [edit_w, 30.0],
        TextEdit::singleline(&mut tab.filter).id(id).frame(false).hint_text(hint).vertical_align(Align::Center),
    );
    let tip = if subfolders {
        "On: Enter searches this folder and all subfolders. Typing always filters this folder."
    } else {
        "Off: typing filters this folder only."
    };
    let t = child
        .add(
            Button::new(RichText::new("Subfolders").size(12.0).color(if subfolders { theme::ACCENT } else { theme::TEXT_DIM }))
                .fill(if subfolders { Color32::from_rgb(0x1a, 0x2c, 0x40) } else { Color32::TRANSPARENT })
                .stroke(Stroke::new(1.0_f32, if subfolders { theme::ACCENT } else { theme::BORDER_STRONG }))
                .min_size(vec2(toggle_w, 24.0)),
        )
        .on_hover_text(tip);
    if t.clicked() {
        app.settings.search_subfolders = !subfolders;
    }
    let tab = &mut app.tabs[app.active];
    if resp.changed() {
        tab.dirty = true;
    }
    if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
        if !tab.filter.is_empty() {
            tab.filter.clear();
            tab.dirty = true;
        } else {
            tab.stop_search();
        }
    }
    if subfolders && resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !tab.filter.trim().is_empty() {
        let root = match &tab.loc {
            Location::Path(p) => Some(p.clone()),
            Location::Search { root, .. } => Some(root.clone()),
            _ => None,
        };
        if let Some(root) = root {
            let query = tab.filter.trim().to_string();
            app.actions.push(Action::Navigate(Location::Search { root, query }));
        }
    }
    if app.search_focus {
        app.search_focus = false;
        resp.request_focus();
    }
}

// ---------------------------------------------------------------------------
// Command bar
// ---------------------------------------------------------------------------

fn icon_tool(ui: &mut egui::Ui, g: &str, tip: &str, enabled: bool) -> bool {
    let color = if enabled { theme::TEXT } else { theme::TEXT_DISABLED };
    ui.add_enabled(enabled, Button::new(glyph::icon(g, 15.0).color(color)).frame(false).min_size(vec2(34.0, 34.0)))
        .on_hover_text(tip)
        .clicked()
}

/// Icon + label command button with fixed 10 px padding, so neighbours never touch.
fn text_tool(ui: &mut egui::Ui, g: &str, text: &str, tip: &str, enabled: bool) -> bool {
    let color = if enabled { theme::TEXT } else { theme::TEXT_DISABLED };
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(13.5), color);
    let size = vec2(10.0 + 16.0 + 8.0 + galley.size().x + 12.0, 34.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, theme::hover());
    }
    let p = ui.painter();
    p.text(egui::pos2(rect.left() + 18.0, rect.center().y), Align2::CENTER_CENTER, g, glyph::font(15.0), color);
    p.galley(egui::pos2(rect.left() + 34.0, rect.center().y - galley.size().y / 2.0), galley, color);
    enabled && resp.on_hover_text(tip).clicked()
}

fn bar_separator(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(9.0, 34.0), Sense::hover());
    ui.painter().vline(r.center().x, (r.center().y - 10.0)..=(r.center().y + 10.0), Stroke::new(1.0_f32, theme::BORDER));
}

pub fn command_bar(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG_CHROME).inner_margin(Margin { left: 12.0, right: 12.0, top: 2.0, bottom: 4.0 });
    egui::TopBottomPanel::top("commands").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let (sort, asc, mode) = (app.tab().sort, app.tab().sort_ascending, app.tab().view_mode);
            let in_folder = app.tab().loc.path().is_some();
            let has_sel = !app.tab().selected.is_empty();
            ui.add_enabled_ui(in_folder, |ui| {
                let icon = if in_folder { theme::ACCENT } else { theme::TEXT_DISABLED };
                ui.menu_button(dropdown_label(glyph::ADD, "New", icon), |ui| {
                    if ui.add(Button::new(icon_label_colored(glyph::FOLDER_FILL, "Folder", theme::FOLDER, theme::TEXT)).shortcut_text("Ctrl+Shift+N")).clicked() {
                        app.actions.push(Action::NewFolder);
                        ui.close_menu();
                    }
                    if ui.add(Button::new(icon_label(glyph::DOCUMENT, "Text document"))).clicked() {
                        app.actions.push(Action::NewTextFile);
                        ui.close_menu();
                    }
                });
            });
            bar_separator(ui);
            if icon_tool(ui, glyph::CUT, "Cut (Ctrl+X)", has_sel) {
                app.actions.push(Action::Cut);
            }
            if icon_tool(ui, glyph::COPY, "Copy (Ctrl+C)", has_sel) {
                app.actions.push(Action::Copy);
            }
            if icon_tool(ui, glyph::PASTE, "Paste (Ctrl+V)", in_folder) {
                if let Some(p) = app.tab().loc.path() {
                    app.actions.push(Action::Paste(p.to_path_buf()));
                }
            }
            if icon_tool(ui, glyph::RENAME, "Rename (F2)", has_sel) {
                app.actions.push(Action::BatchRename);
            }
            if icon_tool(ui, glyph::DELETE, "Delete (Del) — Shift+Del deletes permanently", has_sel) {
                let (_, shift) = eio_shell::dnd::modifier_keys();
                app.actions.push(Action::Delete { permanent: shift });
            }
            bar_separator(ui);
            ui.menu_button(dropdown_label(glyph::SORT, "Sort", theme::TEXT), |ui| {
                for k in SortKey::ALL {
                    if ui.selectable_label(sort == k, k.label()).clicked() {
                        app.actions.push(Action::SortBy(k));
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.selectable_label(asc, "Ascending").clicked() && !asc || ui.selectable_label(!asc, "Descending").clicked() && asc {
                    app.actions.push(Action::SortBy(sort));
                    ui.close_menu();
                }
            });
            ui.menu_button(dropdown_label(glyph::VIEW_ICONS, "View", theme::TEXT), |ui| {
                for v in ViewMode::ALL {
                    if ui.selectable_label(mode == v, v.label()).clicked() {
                        app.actions.push(Action::SetView(v));
                        ui.close_menu();
                    }
                }
            });
            more_menu(app, ui);

            // Right-hand group, laid out from the right edge.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let pane = ui
                    .add(
                        Button::new(glyph::icon(glyph::PANE, 15.0))
                            .frame(app.settings.show_preview)
                            .fill(if app.settings.show_preview { Color32::from_rgb(0x2c, 0x2c, 0x2c) } else { Color32::TRANSPARENT })
                            .min_size(vec2(34.0, 34.0)),
                    )
                    .on_hover_text("Details pane (Alt+P)");
                if pane.clicked() {
                    app.settings.show_preview = !app.settings.show_preview;
                }
                bar_separator(ui);
                let folder = app.tab().loc.path().map(Path::to_path_buf);
                let target = app.tab().selected_paths().into_iter().next().or_else(|| folder.clone());
                if text_tool(ui, glyph::INFO, "Properties", "Properties (Alt+Enter)", target.is_some()) {
                    if let Some(p) = target.clone() {
                        app.actions.push(Action::Properties(p));
                    }
                }
                if text_tool(ui, glyph::LINK, "Copy path", "Copy path (Ctrl+Shift+C)", target.is_some()) {
                    let sel: Vec<String> = app.tab().selected_paths().iter().map(|p| format!("\"{}\"", p.display())).collect();
                    let text = if sel.is_empty() { folder.as_ref().map(|p| p.display().to_string()).unwrap_or_default() } else { sel.join("\r\n") };
                    app.actions.push(Action::CopyText(text));
                }
                if text_tool(ui, glyph::PHONE, "Share", "Share to a phone: QR code for iPhone, Mac and Android, or Quick Share", true) {
                    let sel = app.tab().selected_paths();
                    app.open_phone_share(sel);
                }
                if text_tool(ui, glyph::TERMINAL, "Terminal", "Open in Terminal", folder.is_some()) {
                    if let Some(p) = folder.clone() {
                        app.actions.push(Action::Terminal(p));
                    }
                }
                archive_menu(app, ui);
            });
        });
    });
}

/// The "⋯" menu: everything that has no button of its own.
fn more_menu(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    let in_folder = app.tab().loc.path().is_some();
    let before_hidden = app.settings.show_hidden;
    ui.menu_button(glyph::icon(glyph::MORE, 15.0), |ui| {
        ui.set_min_width(250.0);
        let undo_label = match app.undo.last() {
            Some(u) => format!("Undo {}", u.label()),
            None => "Nothing to undo".into(),
        };
        if ui.add_enabled(!app.undo.is_empty(), Button::new(icon_label(glyph::UNDO, &undo_label)).shortcut_text("Ctrl+Z")).clicked() {
            app.actions.push(Action::Undo);
            ui.close_menu();
        }
        ui.separator();
        ui.add_enabled_ui(in_folder || app.tab().loc.archive().is_some() || matches!(app.tab().loc, Location::Search { .. }), |ui| {
            if ui.add(Button::new("Select all").shortcut_text("Ctrl+A")).clicked() {
                app.actions.push(Action::SelectAll);
                ui.close_menu();
            }
            if ui.add(Button::new("Select none").shortcut_text("Esc")).clicked() {
                app.tabs[app.active].clear_selection();
                ui.close_menu();
            }
            if ui.button("Invert selection").clicked() {
                app.actions.push(Action::InvertSelection);
                ui.close_menu();
            }
        });
        ui.separator();
        ui.checkbox(&mut app.settings.show_hidden, "Hidden items");
        ui.checkbox(&mut app.settings.show_extensions, "File name extensions");
        ui.separator();
        let mut later: Option<fn(&mut ExplorerApp)> = None;
        if ui.add(Button::new("Dual pane").shortcut_text("Ctrl+\\")).clicked() {
            later = Some(ExplorerApp::toggle_split);
        }
        if ui.add(Button::new("Calculate folder sizes").shortcut_text("Ctrl+Shift+S")).clicked() {
            later = Some(ExplorerApp::calc_folder_sizes);
        }
        if ui.add(Button::new("File hashes").shortcut_text("Ctrl+Shift+H")).clicked() {
            later = Some(ExplorerApp::open_hashes);
        }
        if ui.add(Button::new("Command palette").shortcut_text("`")).clicked() {
            later = Some(ExplorerApp::toggle_palette);
        }
        ui.separator();
        if ui.add(Button::new(icon_label(glyph::SETTINGS, "Settings")).shortcut_text("Ctrl+,")).clicked() {
            later = Some(ExplorerApp::open_settings);
        }
        if let Some(f) = later {
            ui.close_menu();
            f(app);
        }
    })
    .response
    .on_hover_text("More");
    if before_hidden != app.settings.show_hidden {
        for t in &mut app.tabs {
            t.dirty = true;
        }
        app.nav.children.clear();
        app.nav.archives.clear();
        app.subdir_cache.clear();
    }
}

// ---------------------------------------------------------------------------

/// Short notices in the bottom-right corner.
pub fn toasts(app: &mut ExplorerApp, ctx: &egui::Context) {
    if app.toasts.is_empty() {
        return;
    }
    egui::Area::new(Id::new("toasts")).anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0)).interactable(false).show(ctx, |ui| {
        for t in &app.toasts {
            Frame::none()
                .fill(theme::BG_RAISED)
                .stroke(Stroke::new(1.0_f32, if t.error { theme::BAD } else { theme::BORDER_STRONG }))
                .rounding(8.0)
                .inner_margin(Margin::symmetric(14.0, 10.0))
                .show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.label(&t.text);
                });
            ui.add_space(6.0);
        }
    });
}

pub fn status_bar(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none()
        .fill(theme::BG_CHROME)
        .stroke(Stroke::new(1.0_f32, theme::BORDER))
        .inner_margin(Margin { left: 14.0, right: 8.0, top: 3.0, bottom: 3.0 });
    egui::TopBottomPanel::bottom("status").frame(frame).exact_height(30.0).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal_centered(|ui| {
            let tab = app.tab();
            let mut parts = Vec::new();
            match tab.loc {
                Location::ThisPc => {
                    parts.push(format!("{} drive{}", app.drives.len(), if app.drives.len() == 1 { "" } else { "s" }));
                    parts.push(format!("{} folders", app.known.len()));
                }
                Location::Path(_) | Location::Archive { .. } | Location::Search { .. } => {
                    if tab.searching() {
                        parts.push(format!("Searching… {} found (Esc in the search box stops)", tab.entries.len()));
                    } else if tab.loading {
                        parts.push("Loading…".into());
                    } else {
                        let n = tab.view.len();
                        parts.push(format!("{n} item{}", if n == 1 { "" } else { "s" }));
                    }
                    let sel = tab.selection();
                    if !sel.is_empty() {
                        parts.push(format!("{} selected", sel.len()));
                        let files: Vec<_> = sel.iter().filter(|e| !e.is_dir).collect();
                        if !files.is_empty() {
                            let bytes: u64 = files.iter().map(|e| e.size).sum();
                            parts.push(eio_core::format_size(bytes));
                        }
                    }
                }
            }
            ui.spacing_mut().item_spacing.x = 10.0;
            for (k, p) in parts.iter().enumerate() {
                if k > 0 {
                    ui.label(RichText::new("·").size(12.0).color(Color32::from_rgb(0x5a, 0x5a, 0x5a)));
                }
                ui.label(RichText::new(p).size(12.0).color(theme::TEXT_DIM));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let mode = app.tab().view_mode;
                let toggle = |ui: &mut egui::Ui, g: &str, on: bool, tip: &str| -> bool {
                    ui.add(
                        Button::new(glyph::icon(g, 12.0).color(if on { theme::TEXT } else { theme::TEXT_DIM }))
                            .fill(if on { Color32::from_rgb(0x33, 0x33, 0x33) } else { Color32::TRANSPARENT })
                            .min_size(vec2(28.0, 22.0))
                            .rounding(4.0),
                    )
                    .on_hover_text(tip)
                    .clicked()
                };
                if toggle(ui, glyph::VIEW_ICONS, mode != ViewMode::Details && mode != ViewMode::List, "Tiles (Ctrl+Shift+2)") {
                    app.actions.push(Action::SetView(ViewMode::LargeIcons));
                }
                if toggle(ui, glyph::VIEW_DETAILS, mode == ViewMode::Details, "Details (Ctrl+Shift+6)") {
                    app.actions.push(Action::SetView(ViewMode::Details));
                }
            });
        });
    });
}

/// Command-bar "Archive" menu: WinRAR-style commands for the selection.
fn archive_menu(app: &mut ExplorerApp, ui: &mut egui::Ui) {
    use crate::archive_ui::ArcAction;
    use eio_archive::Format;
    let in_archive = app.tab().loc.archive().map(|(f, i)| (f.to_path_buf(), i.to_string()));
    let sel = app.tab().selected_paths();
    let entries: Vec<String> = app.tab().selection().iter().filter_map(|e| e.inner.clone()).collect();
    let enabled = in_archive.is_some() || !sel.is_empty();
    let mut picked: Option<ArcAction> = None;
    let mut add_files: Option<(PathBuf, String)> = None;
    ui.add_enabled_ui(enabled, |ui| {
        ui.menu_button(icon_label(glyph::ARCHIVE, "Archive"), |ui| {
            ui.set_min_width(220.0);
            let mut item = |ui: &mut egui::Ui, label: &str, a: &dyn Fn() -> ArcAction| {
                if ui.button(label).clicked() {
                    picked = Some(a());
                    ui.close_menu();
                }
            };
            if let Some((file, inner)) = &in_archive {
                if !entries.is_empty() {
                    let strip = (!inner.is_empty()).then(|| inner.clone());
                    item(ui, "Extract selected to…", &|| ArcAction::ExtractDialog { archives: vec![file.clone()], only: Some(entries.clone()), strip: strip.clone() });
                }
                item(ui, "Extract all to…", &|| ArcAction::ExtractDialog { archives: vec![file.clone()], only: None, strip: None });
                item(ui, "Extract here", &|| ArcAction::ExtractHere(vec![file.clone()]));
                ui.separator();
                if eio_archive::detect(file).is_some_and(|f| f.can_modify()) && ui.button("Add files…").clicked() {
                    add_files = Some((file.clone(), inner.clone()));
                    ui.close_menu();
                }
                item(ui, "Test archive", &|| ArcAction::Test(vec![file.clone()]));
                item(ui, "Archive information", &|| ArcAction::Info(file.clone()));
                item(ui, "Convert archive…", &|| ArcAction::Convert(file.clone()));
                return;
            }
            let archives: Vec<PathBuf> = sel.iter().filter(|p| p.is_file() && eio_archive::is_archive(p)).cloned().collect();
            if !archives.is_empty() {
                if archives.len() == 1 {
                    item(ui, "Open archive", &|| ArcAction::Browse(archives[0].clone()));
                }
                item(ui, "Extract files…", &|| ArcAction::ExtractDialog { archives: archives.clone(), only: None, strip: None });
                item(ui, "Extract here", &|| ArcAction::ExtractHere(archives.clone()));
                item(ui, "Extract each to its own folder", &|| ArcAction::ExtractSmart(archives.clone()));
                item(ui, "Test", &|| ArcAction::Test(archives.clone()));
                if archives.len() == 1 {
                    item(ui, "Information", &|| ArcAction::Info(archives[0].clone()));
                    item(ui, "Convert…", &|| ArcAction::Convert(archives[0].clone()));
                }
                ui.separator();
            }
            item(ui, "Add to archive…", &|| ArcAction::AddDialog(sel.clone()));
            item(ui, "Quick ZIP", &|| ArcAction::AddQuick(sel.clone(), Format::Zip));
            item(ui, "Quick 7z", &|| ArcAction::AddQuick(sel.clone(), Format::SevenZ));
        });
    });
    if let Some((archive, inner)) = add_files {
        if let Some(sources) = eio_shell::pick_files(app.hwnd, "Add to archive") {
            picked = Some(ArcAction::AddInto { archive, inner, sources });
        }
    }
    if let Some(a) = picked {
        app.actions.push(Action::Archive(a));
    }
}
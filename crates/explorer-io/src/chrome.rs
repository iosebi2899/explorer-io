//! Window chrome: tab strip, navigation toolbar with address bar and
//! search box, command bar and status bar.

use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{
    vec2, Align, Align2, Button, Frame, Id, Key, Layout, Margin, Rounding, Sense, Stroke, TextEdit,
    TextFormat, UiBuilder,
};
use eio_core::{Location, SortKey, ViewMode};

use crate::app::{Action, ExplorerApp};
use crate::{glyph, theme, views};

/// Glyph followed by a text label, for buttons and menus.
pub fn icon_label(g: &str, text: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(
        g,
        0.0,
        TextFormat { font_id: glyph::font(14.0), color: theme::TEXT, valign: Align::Center, ..Default::default() },
    );
    if !text.is_empty() {
        job.append(
            text,
            8.0,
            TextFormat {
                font_id: egui::FontId::proportional(14.0),
                color: theme::TEXT,
                valign: Align::Center,
                ..Default::default()
            },
        );
    }
    job
}

// ---------------------------------------------------------------------------

pub fn tab_strip(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG).inner_margin(Margin { left: 8.0, right: 8.0, top: 6.0, bottom: 0.0 });
    egui::TopBottomPanel::top("tabs").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let n = app.tabs.len();
            let w = ((ui.available_width() - 40.0) / n as f32).clamp(90.0, 240.0);
            for i in 0..n {
                let title = app.tabs[i].title(&app.drives);
                let is_pc = app.tabs[i].loc == Location::ThisPc;
                let active = i == app.active;
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
                let hovered = resp.hovered();
                let fill = if active {
                    theme::BG_CHROME
                } else if hovered {
                    theme::hover()
                } else {
                    egui::Color32::TRANSPARENT
                };
                let p = ui.painter();
                p.rect_filled(rect, Rounding { nw: 8.0, ne: 8.0, sw: 0.0, se: 0.0 }, fill);
                p.text(
                    egui::pos2(rect.left() + 18.0, rect.center().y),
                    Align2::CENTER_CENTER,
                    if is_pc { glyph::PC } else { glyph::FOLDER },
                    glyph::font(14.0),
                    if active { theme::ACCENT } else { theme::TEXT_DIM },
                );
                let g = views::galley(ui, &title, 13.0, theme::TEXT, w - 64.0, 1, false);
                p.galley(egui::pos2(rect.left() + 34.0, rect.center().y - g.size().y / 2.0), g, theme::TEXT);

                let close_rect = egui::Rect::from_center_size(egui::pos2(rect.right() - 18.0, rect.center().y), vec2(24.0, 24.0));
                let close = ui.interact(close_rect, resp.id.with("close"), Sense::click());
                if active || hovered || close.hovered() {
                    if close.hovered() {
                        ui.painter().rect_filled(close_rect, 4.0, theme::hover());
                    }
                    ui.painter().text(close_rect.center(), Align2::CENTER_CENTER, glyph::CLOSE, glyph::font(10.0), theme::TEXT);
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
                .add_sized([32.0, 30.0], Button::new(glyph::icon(glyph::ADD, 12.0)).frame(false))
                .on_hover_text("New tab (Ctrl+T)");
            if add.clicked() {
                app.actions.push(Action::NewTab(Location::ThisPc));
            }
        });
    });
}

// ---------------------------------------------------------------------------

fn nav_button(ui: &mut egui::Ui, g: &str, tip: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, Button::new(glyph::icon(g, 14.0)).frame(false).min_size(vec2(34.0, 30.0)))
        .on_hover_text(tip)
        .clicked()
}

pub fn toolbar(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG_CHROME).inner_margin(Margin::symmetric(8.0, 6.0));
    egui::TopBottomPanel::top("toolbar").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let tab = app.tab();
            let (b, f, u) = (tab.can_back(), tab.can_forward(), tab.loc.parent().is_some());
            if nav_button(ui, glyph::BACK, "Back (Alt+Left)", b) {
                app.actions.push(Action::Back);
            }
            if nav_button(ui, glyph::FORWARD, "Forward (Alt+Right)", f) {
                app.actions.push(Action::Forward);
            }
            if nav_button(ui, glyph::UP, "Up (Alt+Up)", u) {
                app.actions.push(Action::Up);
            }
            if nav_button(ui, glyph::REFRESH, "Refresh (F5)", true) {
                app.actions.push(Action::Refresh);
            }
            ui.add_space(4.0);
            let search_w = 260.0_f32.min(ui.available_width() * 0.3);
            let addr_w = ui.available_width() - search_w - 8.0;
            address_bar(app, ui, addr_w);
            search_box(app, ui, search_w);
        });
    });
}

fn address_bar(app: &mut ExplorerApp, ui: &mut egui::Ui, width: f32) {
    let (rect, bg) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let editing = app.address.editing;
    ui.painter().rect(
        rect,
        4.0,
        ui.visuals().extreme_bg_color,
        Stroke::new(1.0_f32, if editing { theme::ACCENT } else { theme::BORDER }),
    );
    let inner = rect.shrink2(vec2(8.0, 2.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
    child.set_clip_rect(inner);

    if editing {
        let id = Id::new("address_edit");
        let resp = child.add(
            TextEdit::singleline(&mut app.address.text)
                .id(id)
                .frame(false)
                .desired_width(f32::INFINITY)
                .vertical_align(Align::Center),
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
    if let Location::Path(p) = &loc {
        for (k, (label, path)) in eio_core::path_segments(p).into_iter().enumerate() {
            let label = if k == 0 {
                app.drive_label(&path).map(str::to_owned).unwrap_or(label)
            } else {
                label
            };
            crumbs.push((label, Location::Path(path)));
        }
    }
    child.spacing_mut().item_spacing.x = 0.0;
    child.label(glyph::icon(if loc == Location::ThisPc { glyph::PC } else { glyph::FOLDER }, 14.0).color(theme::TEXT_DIM));
    child.add_space(6.0);
    // Show the last crumbs that fit; long paths lose their head, like Explorer.
    let first = crumbs.len().saturating_sub(((width / 110.0) as usize).max(2));
    for (label, target) in crumbs.iter().skip(first) {
        if child.add(Button::new(label.as_str()).frame(false)).clicked() {
            app.actions.push(Action::Navigate(target.clone()));
        }
        // Chevron: drop-down of this crumb's children.
        child.menu_button(glyph::icon(glyph::CHEVRON_RIGHT, 9.0), |ui| {
            ui.set_min_width(220.0);
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                let children: Vec<(String, Location)> = match target {
                    Location::ThisPc => app
                        .drives
                        .iter()
                        .map(|d| (d.display.clone(), Location::Path(d.root.clone())))
                        .collect(),
                    Location::Path(p) => {
                        let show_hidden = app.settings.show_hidden;
                        app.subdir_cache
                            .entry(p.clone())
                            .or_insert_with(|| eio_core::list_subdirs(p, show_hidden))
                            .iter()
                            .map(|(n, p)| (n.clone(), Location::Path(p.clone())))
                            .collect()
                    }
                };
                if children.is_empty() {
                    ui.weak("No subfolders");
                }
                for (name, l) in children {
                    if ui.add(Button::new(icon_label(glyph::FOLDER, &name)).frame(false)).clicked() {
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
    let tab = &mut app.tabs[app.active];
    let resp = ui.add_sized(
        [width, 30.0],
        TextEdit::singleline(&mut tab.filter)
            .id(id)
            .hint_text(format!("Search {title}"))
            .margin(vec2(8.0, 6.0))
            .vertical_align(Align::Center),
    );
    if resp.changed() {
        tab.dirty = true;
    }
    if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) && !tab.filter.is_empty() {
        tab.filter.clear();
        tab.dirty = true;
    }
    if app.search_focus {
        app.search_focus = false;
        resp.request_focus();
    }
}

// ---------------------------------------------------------------------------

pub fn command_bar(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none()
        .fill(theme::BG_CHROME)
        .inner_margin(Margin::symmetric(8.0, 4.0))
        .stroke(Stroke::new(1.0_f32, theme::BORDER));
    egui::TopBottomPanel::top("commands").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            let (sort, asc, mode) = (app.tab().sort, app.tab().sort_ascending, app.tab().view_mode);
            ui.menu_button(icon_label(glyph::SORT, "Sort"), |ui| {
                for k in SortKey::ALL {
                    if ui.selectable_label(sort == k, k.label()).clicked() {
                        app.actions.push(Action::SortBy(k));
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.selectable_label(asc, "Ascending").clicked() && !asc
                    || ui.selectable_label(!asc, "Descending").clicked() && asc
                {
                    app.actions.push(Action::SortBy(sort));
                    ui.close_menu();
                }
            });
            ui.menu_button(icon_label(glyph::VIEW_ICONS, "View"), |ui| {
                for v in ViewMode::ALL {
                    if ui.selectable_label(mode == v, v.label()).clicked() {
                        app.actions.push(Action::SetView(v));
                        ui.close_menu();
                    }
                }
            });
            ui.separator();
            let before = (app.settings.show_hidden, app.settings.show_extensions);
            ui.toggle_value(&mut app.settings.show_hidden, icon_label(glyph::EYE, "Hidden items"));
            ui.toggle_value(&mut app.settings.show_extensions, "File name extensions");
            if before.0 != app.settings.show_hidden {
                for t in &mut app.tabs {
                    t.dirty = true;
                }
                app.nav.children.clear();
                app.subdir_cache.clear();
            }
            ui.separator();
            if let Some(p) = app.tab().loc.path().map(|p| p.to_path_buf()) {
                if ui.add(Button::new(icon_label(glyph::TERMINAL, "Terminal"))).on_hover_text("Open in Terminal").clicked() {
                    app.actions.push(Action::Terminal(p.clone()));
                }
                if ui.button("Copy path").clicked() {
                    app.actions.push(Action::CopyText(p.display().to_string()));
                }
                if ui.button("Properties").clicked() {
                    app.actions.push(Action::Properties(p));
                }
            }
        });
    });
}

// ---------------------------------------------------------------------------

pub fn status_bar(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none().fill(theme::BG_CHROME).inner_margin(Margin::symmetric(12.0, 4.0));
    egui::TopBottomPanel::bottom("status").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            let tab = app.tab();
            let mut parts = Vec::new();
            match tab.loc {
                Location::ThisPc => parts.push(format!("{} drives", app.drives.len())),
                Location::Path(_) => {
                    if tab.loading {
                        parts.push("Loading…".into());
                    } else {
                        let n = tab.view.len();
                        parts.push(format!("{n} item{}", if n == 1 { "" } else { "s" }));
                    }
                    let sel = tab.selection();
                    if !sel.is_empty() {
                        let mut s = format!("{} item{} selected", sel.len(), if sel.len() == 1 { "" } else { "s" });
                        let files: Vec<_> = sel.iter().filter(|e| !e.is_dir).collect();
                        if !files.is_empty() {
                            let bytes: u64 = files.iter().map(|e| e.size).sum();
                            s.push_str(&format!("  {}", eio_core::format_size(bytes)));
                        }
                        parts.push(s);
                    }
                }
            }
            ui.label(egui::RichText::new(parts.join("    │    ")).size(12.0).color(theme::TEXT_DIM));

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mode = app.tab().view_mode;
                let large = ui
                    .add(Button::new(glyph::icon(glyph::VIEW_ICONS, 13.0)).frame(false).selected(mode == ViewMode::LargeIcons))
                    .on_hover_text("Large icons (Ctrl+Shift+2)");
                if large.clicked() {
                    app.actions.push(Action::SetView(ViewMode::LargeIcons));
                }
                let details = ui
                    .add(Button::new(glyph::icon(glyph::VIEW_DETAILS, 13.0)).frame(false).selected(mode == ViewMode::Details))
                    .on_hover_text("Details (Ctrl+Shift+6)");
                if details.clicked() {
                    app.actions.push(Action::SetView(ViewMode::Details));
                }
            });
        });
    });
}

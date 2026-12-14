//! Window chrome: tab strip, navigation toolbar with address bar and
//! search box, command bar and status bar.

use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{
    vec2, Align, Align2, Button, Frame, Id, Key, Layout, Margin, Rounding, Sense, Stroke, TextEdit,
    TextFormat, UiBuilder,
};
use std::path::{Path, PathBuf};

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
    let real = match &loc {
        Location::Path(p) => Some(p.clone()),
        Location::Archive { file, .. } => file.parent().map(Path::to_path_buf),
        Location::Search { root, .. } => Some(root.clone()),
        Location::ThisPc => None,
    };
    if let Some(p) = &real {
        for (k, (label, path)) in eio_core::path_segments(p).into_iter().enumerate() {
            let label = if k == 0 {
                app.drive_label(&path).map(str::to_owned).unwrap_or(label)
            } else {
                label
            };
            crumbs.push((label, Location::Path(path)));
        }
    }
    // Inside an archive: the archive, then its folders.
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
    child.spacing_mut().item_spacing.x = 0.0;
    let crumb_icon = match &loc {
        Location::ThisPc => glyph::PC,
        Location::Archive { .. } => glyph::ARCHIVE,
        Location::Search { .. } => glyph::SEARCH,
        Location::Path(_) => glyph::FOLDER,
    };
    child.label(glyph::icon(crumb_icon, 14.0).color(theme::TEXT_DIM));
    child.add_space(6.0);
    // Show the last crumbs that fit; long paths lose their head, like Explorer.
    let first = crumbs.len().saturating_sub(((width / 110.0) as usize).max(2));
    for (label, target) in crumbs.iter().skip(first) {
        if child.add(Button::new(label.as_str()).frame(false)).clicked() {
            app.actions.push(Action::Navigate(target.clone()));
        }
        // Chevron: drop-down of this crumb's children, with a little air on both sides.
        child.add_space(4.0);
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
                    if ui.add(Button::new(icon_label(glyph::FOLDER, &name)).frame(false)).clicked() {
                        app.actions.push(Action::Navigate(l));
                        ui.close_menu();
                    }
                }
            });
        });
        child.add_space(4.0);
    }
}

fn search_box(app: &mut ExplorerApp, ui: &mut egui::Ui, width: f32) {
    let title = app.tab().title(&app.drives);
    let id = Id::new("search_box");
    let tab = &mut app.tabs[app.active];
    // Typing filters this folder instantly; Enter searches all subfolders.
    let hint = match &tab.loc {
        Location::Search { query, .. } => format!("Results for \"{query}\" — type to narrow, Enter for a new search"),
        Location::Path(_) => format!("Search {title} — Enter searches subfolders"),
        _ => format!("Search {title}"),
    };
    let resp = ui.add_sized(
        [width, 30.0],
        TextEdit::singleline(&mut tab.filter)
            .id(id)
            .hint_text(hint)
            .margin(vec2(8.0, 6.0))
            .vertical_align(Align::Center),
    );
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
    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !tab.filter.trim().is_empty() {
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

pub fn command_bar(app: &mut ExplorerApp, ctx: &egui::Context) {
    let frame = Frame::none()
        .fill(theme::BG_CHROME)
        .inner_margin(Margin::symmetric(8.0, 4.0))
        .stroke(Stroke::new(1.0_f32, theme::BORDER));
    egui::TopBottomPanel::top("commands").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            let (sort, asc, mode) = (app.tab().sort, app.tab().sort_ascending, app.tab().view_mode);
            let in_folder = app.tab().loc.path().is_some();
            let has_sel = !app.tab().selected.is_empty();
            ui.add_enabled_ui(in_folder, |ui| {
                ui.menu_button(icon_label(glyph::ADD, "New"), |ui| {
                    if ui.add(Button::new(icon_label(glyph::FOLDER, "Folder")).shortcut_text("Ctrl+Shift+N")).clicked() {
                        app.actions.push(Action::NewFolder);
                        ui.close_menu();
                    }
                    if ui.add(Button::new(icon_label(glyph::DOCUMENT, "Text document"))).clicked() {
                        app.actions.push(Action::NewTextFile);
                        ui.close_menu();
                    }
                });
            });
            ui.separator();
            let tool = |ui: &mut egui::Ui, g: &str, tip: &str, enabled: bool| -> bool {
                ui.add_enabled(enabled, Button::new(glyph::icon(g, 15.0)).frame(false).min_size(vec2(32.0, 28.0)))
                    .on_hover_text(tip)
                    .clicked()
            };
            if tool(ui, glyph::CUT, "Cut (Ctrl+X)", has_sel) {
                app.actions.push(Action::Cut);
            }
            if tool(ui, glyph::COPY, "Copy (Ctrl+C)", has_sel) {
                app.actions.push(Action::Copy);
            }
            if tool(ui, glyph::PASTE, "Paste (Ctrl+V)", in_folder) {
                if let Some(p) = app.tab().loc.path() {
                    app.actions.push(Action::Paste(p.to_path_buf()));
                }
            }
            if tool(ui, glyph::RENAME, "Rename (F2)", has_sel) {
                app.actions.push(Action::BatchRename);
            }
            if tool(ui, glyph::DELETE, "Delete (Del) — Shift+Del deletes permanently", has_sel) {
                let (_, shift) = eio_shell::dnd::modifier_keys();
                app.actions.push(Action::Delete { permanent: shift });
            }
            let undo_tip = match app.undo.last() {
                Some(u) => format!("Undo {} (Ctrl+Z)", u.label()),
                None => "Nothing to undo".into(),
            };
            if tool(ui, glyph::UNDO, &undo_tip, !app.undo.is_empty()) {
                app.actions.push(Action::Undo);
            }
            ui.add_enabled_ui(in_folder, |ui| {
                ui.menu_button("Select", |ui| {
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
            });
            archive_menu(app, ui);
            ui.separator();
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
            // Display options in one menu, like Explorer's View > Show.
            ui.menu_button(icon_label(glyph::EYE, "Show"), |ui| {
                ui.set_min_width(220.0);
                ui.checkbox(&mut app.settings.show_hidden, "Hidden items");
                ui.checkbox(&mut app.settings.show_extensions, "File name extensions");
                ui.add(egui::Checkbox::new(&mut app.settings.show_preview, "Preview pane"))
                    .on_hover_text("Alt+P");
                ui.separator();
                if ui.button("Settings…   Ctrl+,").clicked() {
                    ui.close_menu();
                    app.open_settings();
                }
            });
            ui.toggle_value(&mut app.settings.show_preview, glyph::icon(glyph::PREVIEW, 14.0))
                .on_hover_text("Preview pane (Alt+P)");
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

/// Short notices in the bottom-right corner.
pub fn toasts(app: &mut ExplorerApp, ctx: &egui::Context) {
    if app.toasts.is_empty() {
        return;
    }
    egui::Area::new(Id::new("toasts"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0))
        .interactable(false)
        .show(ctx, |ui| {
            for t in &app.toasts {
                Frame::none()
                    .fill(theme::BG_RAISED)
                    .stroke(Stroke::new(1.0_f32, if t.error { egui::Color32::from_rgb(0xe8, 0x11, 0x23) } else { theme::BORDER }))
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
    let frame = Frame::none().fill(theme::BG_CHROME).inner_margin(Margin::symmetric(12.0, 4.0));
    egui::TopBottomPanel::bottom("status").frame(frame).show_separator_line(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            let tab = app.tab();
            let mut parts = Vec::new();
            match tab.loc {
                Location::ThisPc => parts.push(format!("{} drives", app.drives.len())),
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
//! Settings window (Ctrl+,): display options, start-up, Windows
//! integration (Win+E, opening folders) and install / uninstall.

use eio_core::ViewMode;
use egui::{vec2, Align, Align2, Color32, Frame, Id, Layout, Margin, Order, RichText, Sense, Stroke};

use crate::app::ExplorerApp;
use crate::{glyph, install, theme};

#[derive(Default)]
pub struct SettingsUi {
    pub open: bool,
    win_e: bool,
    folders: bool,
    installed: bool,
    running_installed: bool,
    /// Last result line: (text, is_error).
    message: Option<(String, bool)>,
    confirm_uninstall: bool,
}

impl SettingsUi {
    /// Read the current Windows state (registry) when the window opens.
    fn refresh(&mut self) {
        self.win_e = install::win_e_enabled();
        self.folders = install::folders_enabled();
        self.installed = install::is_installed();
        self.running_installed = install::running_installed();
    }
}

impl ExplorerApp {
    pub fn open_settings(&mut self) {
        self.settings_ui.open = true;
        self.settings_ui.message = None;
        self.settings_ui.confirm_uninstall = false;
        self.settings_ui.refresh();
    }

    pub fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_ui.open {
            return;
        }
        let mut close = false;
        let mut quit = false;
        let before_hidden = self.settings.show_hidden;
        let screen = ctx.screen_rect();
        // Dim the window; a click outside the dialog closes it.
        let dim = egui::Area::new(Id::new("settings_dim")).order(Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(153));
            resp
        });
        close |= dim.inner.clicked();
        let width = (screen.width() - 48.0).min(860.0);
        let two_cols = width >= 720.0;
        egui::Area::new(Id::new("settings_dialog"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                Frame::none()
                    .fill(theme::BG_DIALOG)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG))
                    .rounding(10.0)
                    .shadow(ctx.style().visuals.window_shadow)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        // Header
                        Frame::none().inner_margin(Margin { left: 20.0, right: 10.0, top: 10.0, bottom: 10.0 }).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Settings").font(crate::fonts::semibold(16.0)));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let x = ui.add(egui::Button::new(glyph::icon(glyph::CLOSE, 12.0)).frame(false).min_size(vec2(32.0, 32.0)));
                                    if x.on_hover_text("Close (Esc)").clicked() {
                                        close = true;
                                    }
                                });
                            });
                        });
                        rule(ui);
                        let max_body = (screen.height() - 160.0).max(200.0);
                        egui::ScrollArea::vertical().max_height(max_body).auto_shrink([false, true]).show(ui, |ui| {
                            Frame::none().inner_margin(Margin::same(20.0)).show(ui, |ui| {
                                if two_cols {
                                    let col_w = (ui.available_width() - 24.0) / 2.0;
                                    ui.horizontal_top(|ui| {
                                        ui.spacing_mut().item_spacing.x = 24.0;
                                        ui.vertical(|ui| {
                                            ui.set_width(col_w);
                                            self.settings_left(ui);
                                            ui.add_space(20.0);
                                            self.settings_updates(ui);
                                        });
                                        ui.vertical(|ui| {
                                            ui.set_width(col_w);
                                            quit |= self.settings_right(ui);
                                        });
                                    });
                                } else {
                                    self.settings_left(ui);
                                    ui.add_space(20.0);
                                    self.settings_updates(ui);
                                    ui.add_space(20.0);
                                    quit |= self.settings_right(ui);
                                }
                            });
                        });
                        rule(ui);
                        Frame::none().inner_margin(Margin::symmetric(20.0, 12.0)).show(ui, |ui| {
                            ui.label(RichText::new(format!("explorer-io {}", env!("CARGO_PKG_VERSION"))).color(theme::TEXT_DIM).size(12.0));
                        });
                    });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !ctx.memory(|m| m.any_popup_open()) {
            close = true;
        }
        if self.settings.show_hidden != before_hidden {
            for t in &mut self.tabs {
                t.dirty = true;
            }
            self.nav.children.clear();
            self.nav.archives.clear();
            self.subdir_cache.clear();
        }
        if close {
            self.settings_ui.open = false;
            self.settings.save();
        }
        if quit {
            self.settings.save();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// View and Start-up.
    fn settings_left(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.settings;
        section(ui, "View");
        card(ui, |ui| {
            row(ui, "Show hidden items", None, None, true, |ui| {
                theme::switch(ui, &mut s.show_hidden);
            });
            row(ui, "Show file name extensions", None, None, true, |ui| {
                theme::switch(ui, &mut s.show_extensions);
            });
            row(ui, "Show the preview pane", None, Some("Alt+P"), true, |ui| {
                theme::switch(ui, &mut s.show_preview);
            });
            row(ui, "Layout for new tabs", None, None, false, |ui| {
                egui::ComboBox::from_id_salt("default_view").selected_text(s.view.label()).show_ui(ui, |ui| {
                    for v in ViewMode::ALL {
                        ui.selectable_value(&mut s.view, v, v.label());
                    }
                });
            });
        });
        ui.add_space(20.0);
        section(ui, "Start-up");
        card(ui, |ui| {
            row(ui, "Reopen the tabs from last time", Some("When off, explorer-io starts at This PC."), None, false, |ui| {
                theme::switch(ui, &mut s.restore_session);
            });
        });
    }

    /// Updates from GitHub releases.
    fn settings_updates(&mut self, ui: &mut egui::Ui) {
        use crate::update::{self, fmt_version, Stage};
        section(ui, "Updates");
        let stage = self.updater.stage();
        let target = update::update_target();
        let mut check = false;
        let mut install = false;
        let mut cancel = false;
        let mut restart = false;
        card(ui, |ui| {
            let current = format!("This is version {}.", fmt_version(update::current_version()));
            let (title, sub): (String, String) = match &stage {
                Stage::Idle => ("Check for updates".into(), current),
                Stage::Checking => ("Checking GitHub…".into(), current),
                Stage::UpToDate => ("explorer-io is up to date".into(), current),
                Stage::NoReleases => ("No releases published yet".into(), current),
                Stage::Available(r) => (format!("Version {} is available", fmt_version(r.version)), current),
                Stage::Downloading { done, total } => (
                    "Downloading the update…".into(),
                    format!("{} of {}", eio_core::format_size(*done), eio_core::format_size(*total)),
                ),
                Stage::Installed { version, .. } => (format!("Version {} is installed", fmt_version(*version)), "Restart explorer-io to start using it.".into()),
                Stage::Failed(e) => ("The update didn't work".into(), e.clone()),
            };
            row(ui, &title, Some(&sub), None, true, |ui| match &stage {
                Stage::Checking => {
                    ui.spinner();
                }
                Stage::Available(_) => {
                    let can = target.is_some();
                    if ui.add_enabled(can, egui::Button::new(RichText::new("Download and install").color(theme::ON_ACCENT).strong()).fill(theme::ACCENT).min_size(vec2(0.0, 32.0))).clicked() {
                        install = true;
                    }
                }
                Stage::Downloading { .. } => {
                    if theme::secondary_button(ui, "Cancel").clicked() {
                        cancel = true;
                    }
                }
                Stage::Installed { .. } => {
                    if theme::primary_button(ui, "Restart now").clicked() {
                        restart = true;
                    }
                }
                _ => {
                    if theme::secondary_button(ui, "Check now").clicked() {
                        check = true;
                    }
                }
            });
            if let Stage::Downloading { done, total } = &stage {
                Frame::none().inner_margin(Margin::symmetric(14.0, 6.0)).show(ui, |ui| {
                    let f = if *total > 0 { *done as f32 / *total as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(f).desired_height(6.0).fill(theme::ACCENT));
                });
            }
            if let Stage::Available(r) = &stage {
                Frame::none().inner_margin(Margin::symmetric(14.0, 8.0)).show(ui, |ui| {
                    if !r.notes.is_empty() {
                        let notes: String = r.notes.lines().take(8).collect::<Vec<_>>().join("\n");
                        ui.add(egui::Label::new(RichText::new(notes).size(12.0).color(theme::TEXT_DIM)).wrap());
                        ui.add_space(4.0);
                    }
                    ui.hyperlink_to(RichText::new("What's new on GitHub").size(12.0), &r.page);
                    if target.is_none() {
                        ui.label(RichText::new("Install explorer-io first (Settings › Install), then update it here.").size(12.0).color(theme::WARN));
                    } else if !install::running_installed() {
                        ui.label(RichText::new("This is a development copy: the update goes to the installed copy.").size(12.0).color(theme::TEXT_DIM));
                    }
                });
                let r = ui.min_rect();
                ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0_f32, theme::BORDER));
            }
            let s = &mut self.settings;
            row(ui, "Check automatically", Some("Once a day, from github.com/iosebi2899/explorer-io"), None, false, |ui| {
                theme::switch(ui, &mut s.check_updates);
            });
        });
        if check {
            self.check_for_updates(false);
        }
        if install {
            self.install_update();
        }
        if cancel {
            self.updater.cancel();
        }
        if restart {
            let ctx = ui.ctx().clone();
            self.restart_after_update(&ctx);
        }
    }

    /// Windows integration and Install. Returns true to quit (uninstalled the running copy).
    fn settings_right(&mut self, ui: &mut egui::Ui) -> bool {
        let mut quit = false;
        let su = &mut self.settings_ui;
        section(ui, "Windows integration");
        let target = install::target_exe();
        card(ui, |ui| {
            row(ui, "Win+E opens explorer-io", None, None, true, |ui| {
                let mut win_e = su.win_e;
                if theme::switch(ui, &mut win_e).changed() {
                    su.message = Some(match install::set_win_e(win_e) {
                        Ok(()) => (if win_e { "Win+E now opens explorer-io." } else { "Win+E opens File Explorer again." }.into(), false),
                        Err(e) => (e, true),
                    });
                    su.refresh();
                }
            });
            row(ui, "Open folders in explorer-io", Some("Desktop, Start and other apps"), None, false, |ui| {
                let mut folders = su.folders;
                if theme::switch(ui, &mut folders).changed() {
                    su.message = Some(match install::set_open_folders(folders) {
                        Ok(()) => (if folders { "Folders now open in explorer-io." } else { "Folders open in File Explorer again." }.into(), false),
                        Err(e) => (e, true),
                    });
                    su.refresh();
                }
            });
        });
        ui.add_space(6.0);
        ui.label(RichText::new("Only your user account is changed and both can be switched off here or by uninstalling. They start:").color(theme::TEXT_DIM).size(12.0));
        ui.add_space(4.0);
        Frame::none()
            .fill(Color32::from_rgb(0x15, 0x15, 0x15))
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .rounding(6.0)
            .inner_margin(Margin { left: 10.0, right: 4.0, top: 4.0, bottom: 4.0 })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let path = target.display().to_string();
                    let copy_w = 30.0;
                    ui.add_sized(
                        [ui.available_width() - copy_w - 6.0, 22.0],
                        egui::Label::new(RichText::new(&path).font(egui::FontId::monospace(12.0)).color(Color32::from_rgb(0xd6, 0xd6, 0xd6))).wrap(),
                    );
                    let c = ui.add(egui::Button::new(glyph::icon(glyph::COPY, 13.0).color(theme::TEXT_DIM)).frame(false).min_size(vec2(28.0, 28.0)));
                    if c.on_hover_text("Copy path").clicked() {
                        ui.ctx().copy_text(path);
                        su.message = Some(("Path copied.".into(), false));
                    }
                });
            });
        if !su.installed && (su.win_e || su.folders) {
            ui.add_space(4.0);
            ui.label(RichText::new("This copy isn't installed: if you move or rebuild it, install first so these keep working.").color(theme::WARN).size(12.0));
        }

        ui.add_space(20.0);
        section(ui, "Install");
        card(ui, |ui| {
            if su.installed {
                let where_ = format!("In {}", install::install_dir().display());
                row(ui, "Installed for this user", Some(&where_), None, !su.running_installed || su.confirm_uninstall, |ui| {
                    if !su.confirm_uninstall && theme::secondary_button(ui, "Uninstall…").clicked() {
                        su.confirm_uninstall = true;
                    }
                });
                if !su.running_installed {
                    row(ui, "Update the installed copy", Some("Replace it with this build."), None, su.confirm_uninstall, |ui| {
                        if theme::secondary_button(ui, "Update").clicked() {
                            su.message = Some(match install::install() {
                                Ok(p) => (format!("Updated {}", p.display()), false),
                                Err(e) => (e, true),
                            });
                            su.refresh();
                        }
                    });
                }
                if su.confirm_uninstall {
                    row(ui, "Remove explorer-io?", Some("Its Start menu shortcut and the Win+E / folder settings go too. Your settings file is kept."), None, false, |ui| {
                        if theme::secondary_button(ui, "Cancel").clicked() {
                            su.confirm_uninstall = false;
                        }
                        let un = ui.add(
                            egui::Button::new(RichText::new("Uninstall").color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(0xc4, 0x2b, 0x1c))
                                .min_size(vec2(0.0, 32.0)),
                        );
                        if un.clicked() {
                            match install::uninstall() {
                                Ok(()) => quit = su.running_installed,
                                Err(e) => su.message = Some((e, true)),
                            }
                            if !quit {
                                su.message.get_or_insert(("explorer-io was uninstalled.".into(), false));
                            }
                            su.confirm_uninstall = false;
                            su.refresh();
                        }
                    });
                }
            } else {
                row(
                    ui,
                    "Install for this user",
                    Some("Copies explorer-io to your programs folder and adds it to the Start menu and Apps & features. No administrator rights needed."),
                    None,
                    false,
                    |ui| {
                        if theme::primary_button(ui, "Install").clicked() {
                            su.message = Some(match install::install() {
                                Ok(p) => (format!("Installed {}", p.display()), false),
                                Err(e) => (e, true),
                            });
                            su.refresh();
                        }
                    },
                );
            }
        });
        if let Some((m, error)) = &su.message {
            ui.add_space(8.0);
            ui.label(RichText::new(m).color(if *error { theme::BAD } else { theme::GOOD }).size(12.5));
        }
        quit
    }
}

fn rule(ui: &mut egui::Ui) {
    let r = ui.max_rect();
    let y = ui.cursor().top();
    ui.painter().hline(r.x_range(), y, Stroke::new(1.0_f32, theme::BORDER));
}

/// A rounded group of setting rows.
fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::none().fill(theme::BG_RAISED).stroke(Stroke::new(1.0_f32, theme::BORDER)).rounding(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui);
    });
}

/// One setting: title (and optional hint, key cap) on the left, control on the right.
fn row(ui: &mut egui::Ui, title: &str, sub: Option<&str>, key: Option<&str>, divider: bool, control: impl FnOnce(&mut egui::Ui)) {
    let resp = Frame::none().inner_margin(Margin::symmetric(14.0, 8.0)).show(ui, |ui| {
        ui.set_min_height(32.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let control_w = 150.0_f32.min(ui.available_width() * 0.45);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - control_w - 16.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.label(title);
                    if let Some(k) = key {
                        Frame::none().stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG)).rounding(4.0).inner_margin(Margin::symmetric(5.0, 1.0)).show(ui, |ui| {
                            ui.label(RichText::new(k).size(11.0).color(theme::TEXT_DIM));
                        });
                    }
                });
                if let Some(s) = sub {
                    ui.add(egui::Label::new(RichText::new(s).size(12.0).color(theme::TEXT_DIM)).wrap());
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                control(ui);
            });
        });
    });
    if divider {
        let r = resp.response.rect;
        ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0_f32, theme::BORDER));
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).font(crate::fonts::semibold(12.0)).color(theme::TEXT_DIM));
    ui.add_space(8.0);
}

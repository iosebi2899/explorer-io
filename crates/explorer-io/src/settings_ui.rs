//! Settings window (Ctrl+,): display options, start-up, Windows
//! integration (Win+E, opening folders) and install / uninstall.

use eio_core::ViewMode;
use egui::{Color32, RichText};

use crate::app::ExplorerApp;
use crate::{install, theme};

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
        let mut open = true;
        let mut quit = false;
        let before_hidden = self.settings.show_hidden;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let s = &mut self.settings;
                let su = &mut self.settings_ui;
                section(ui, "View");
                ui.checkbox(&mut s.show_hidden, "Show hidden items");
                ui.checkbox(&mut s.show_extensions, "Show file name extensions");
                ui.checkbox(&mut s.show_preview, "Show the preview pane (Alt+P)");
                ui.horizontal(|ui| {
                    ui.label("Layout for new tabs:");
                    egui::ComboBox::from_id_salt("default_view").selected_text(s.view.label()).show_ui(ui, |ui| {
                        for v in ViewMode::ALL {
                            ui.selectable_value(&mut s.view, v, v.label());
                        }
                    });
                });

                section(ui, "Start-up");
                ui.checkbox(&mut s.restore_session, "Reopen the tabs from last time");
                ui.label(RichText::new("When off, explorer-io starts at This PC.").color(theme::TEXT_DIM).size(12.5));

                section(ui, "Windows integration");
                let target = install::target_exe();
                let mut win_e = su.win_e;
                if ui.checkbox(&mut win_e, "Win+E opens explorer-io").changed() {
                    su.message = Some(match install::set_win_e(win_e) {
                        Ok(()) => (if win_e { "Win+E now opens explorer-io." } else { "Win+E opens File Explorer again." }.into(), false),
                        Err(e) => (e, true),
                    });
                    su.refresh();
                }
                let mut folders = su.folders;
                if ui.checkbox(&mut folders, "Open folders in explorer-io (desktop, Start, other apps)").changed() {
                    su.message = Some(match install::set_open_folders(folders) {
                        Ok(()) => (if folders { "Folders now open in explorer-io." } else { "Folders open in File Explorer again." }.into(), false),
                        Err(e) => (e, true),
                    });
                    su.refresh();
                }
                ui.label(
                    RichText::new(format!(
                        "Only your user account is changed and both can be switched off here or by uninstalling. They start:\n{}",
                        target.display()
                    ))
                    .color(theme::TEXT_DIM)
                    .size(12.5),
                );
                if !su.installed && (su.win_e || su.folders) {
                    ui.label(
                        RichText::new("This copy isn't installed: if you move or rebuild it, install first so these keep working.")
                            .color(Color32::from_rgb(0xff, 0xc1, 0x6b))
                            .size(12.5),
                    );
                }

                section(ui, "Install");
                if su.installed {
                    ui.label(format!("Installed for this user in {}", install::install_dir().display()));
                    ui.horizontal(|ui| {
                        if !su.running_installed && ui.button("Update installed copy with this one").clicked() {
                            su.message = Some(match install::install() {
                                Ok(p) => (format!("Updated {}", p.display()), false),
                                Err(e) => (e, true),
                            });
                            su.refresh();
                        }
                        if !su.confirm_uninstall && ui.button("Uninstall…").clicked() {
                            su.confirm_uninstall = true;
                        }
                    });
                    if su.confirm_uninstall {
                        ui.label(
                            RichText::new("Remove explorer-io, its Start menu shortcut and the Win+E / folder settings? Your settings file is kept.")
                                .color(Color32::from_rgb(0xff, 0xc1, 0x6b)),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Uninstall").clicked() {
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
                            if ui.button("Cancel").clicked() {
                                su.confirm_uninstall = false;
                            }
                        });
                    }
                } else {
                    ui.label("Install for this user: copies explorer-io to your programs folder and adds it to the Start menu and Apps & features. No administrator rights needed.");
                    if ui.button("Install").clicked() {
                        su.message = Some(match install::install() {
                            Ok(p) => (format!("Installed {}", p.display()), false),
                            Err(e) => (e, true),
                        });
                        su.refresh();
                    }
                }

                if let Some((m, error)) = &su.message {
                    ui.add_space(6.0);
                    let color = if *error { Color32::from_rgb(0xff, 0x6b, 0x6b) } else { Color32::from_rgb(0x6c, 0xcb, 0x5f) };
                    ui.label(RichText::new(m).color(color));
                }
                ui.add_space(6.0);
                ui.separator();
                ui.label(RichText::new(format!("explorer-io {}", env!("CARGO_PKG_VERSION"))).color(theme::TEXT_DIM).size(12.0));
            });
        if self.settings.show_hidden != before_hidden {
            for t in &mut self.tabs {
                t.dirty = true;
            }
            self.nav.children.clear();
            self.subdir_cache.clear();
        }
        if !open {
            self.settings_ui.open = false;
            self.settings.save();
        }
        if quit {
            self.settings.save();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(title).strong().size(14.5));
    ui.add_space(2.0);
}

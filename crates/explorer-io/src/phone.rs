//! "Share to phone": the AirDrop alternative. A local web server (eio-share)
//! offers the chosen files to any phone that scans the QR code (iPhone,
//! iPad, Mac, Android: just the camera and the browser), and can take
//! files from the phone into a folder. Android phones can also get the
//! files through Google's Quick Share app when it is installed.

use std::path::PathBuf;
use std::time::Duration;

use egui::{pos2, vec2, Align, Color32, Key, Layout, Rect, RichText, Sense};
use eio_share::{ShareEvent, ShareOptions, ShareServer};

use crate::app::ExplorerApp;
use crate::{glyph, theme};

/// Sharing stops by itself after this long without a visit.
const IDLE: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub struct PhoneShare {
    pub open: bool,
    server: Option<ShareServer>,
    files: Vec<PathBuf>,
    /// Where files sent from the phone go (None: receiving is off).
    receive: Option<PathBuf>,
    log: Vec<(bool, String)>,
    error: Option<String>,
}

impl PhoneShare {
    pub fn is_open(&self) -> bool {
        self.open
    }
}

impl ExplorerApp {
    /// Open the share window for `files` (may be empty: receive only).
    pub fn open_phone_share(&mut self, files: Vec<PathBuf>) {
        let receive = self.downloads_dir().or_else(|| self.tab().loc.path().map(|p| p.to_path_buf()));
        let ps = &mut self.phone;
        ps.files = files;
        ps.receive = receive;
        ps.log.clear();
        ps.open = true;
        self.restart_share();
    }

    fn restart_share(&mut self) {
        let ps = &mut self.phone;
        ps.server = None;
        ps.error = None;
        let opts = ShareOptions {
            files: ps.files.clone(),
            receive_dir: ps.receive.clone(),
            idle_timeout: Some(IDLE),
            max_upload: 4 * 1024 * 1024 * 1024,
            device_name: eio_share::default_device_name(),
        };
        match ShareServer::start(opts) {
            Ok(s) => ps.server = Some(s),
            Err(e) => ps.error = Some(format!("Couldn't start sharing: {e}")),
        }
    }

    pub fn phone_window(&mut self, ctx: &egui::Context) {
        if !self.phone.open {
            return;
        }
        // Activity from the phone.
        let mut refresh = Vec::new();
        if let Some(s) = &self.phone.server {
            while let Ok(ev) = s.events().try_recv() {
                let line = match ev {
                    ShareEvent::Visited { from } => (false, format!("A device connected ({from})")),
                    ShareEvent::Downloaded { name, .. } => (false, format!("Sent {name}")),
                    ShareEvent::Receiving { name, .. } => (false, format!("Receiving {name}…")),
                    ShareEvent::Received { path, .. } => {
                        if let Some(d) = path.parent() {
                            refresh.push(d.to_path_buf());
                        }
                        (false, format!("Received {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
                    }
                    ShareEvent::Failed { message } => (true, message),
                    ShareEvent::Stopped => (false, "Sharing stopped.".into()),
                };
                self.phone.log.push(line);
            }
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        for d in refresh {
            for t in &mut self.tabs {
                if t.loc.path() == Some(d.as_path()) {
                    t.dirty = true;
                }
            }
        }

        let mut close = false;
        let mut restart = false;
        let mut quick_share = false;
        let ps = &mut self.phone;
        crate::vault_ui::modal(ctx, "phone_share", 640.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(glyph::icon(glyph::PHONE, 18.0).color(theme::ACCENT));
                ui.label(RichText::new("Share with a phone").font(crate::fonts::semibold(16.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(glyph::icon(glyph::CLOSE, 12.0)).frame(false).min_size(vec2(30.0, 30.0))).on_hover_text("Stop sharing (Esc)").clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(12.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                // QR code on white, so every phone camera reads it.
                let (r, _) = ui.allocate_exact_size(vec2(220.0, 220.0), Sense::hover());
                ui.painter().rect_filled(r, 10.0, Color32::WHITE);
                if let Some(s) = &ps.server {
                    let (n, dark) = s.qr();
                    if n > 0 {
                        let quiet = 4.0;
                        let cell = r.width() / (n as f32 + quiet * 2.0);
                        let origin = r.min + vec2(quiet * cell, quiet * cell);
                        for y in 0..n {
                            for x in 0..n {
                                if dark[y * n + x] {
                                    let m = Rect::from_min_size(pos2(origin.x + x as f32 * cell, origin.y + y as f32 * cell), vec2(cell + 0.3, cell + 0.3));
                                    ui.painter().rect_filled(m, 0.0, Color32::BLACK);
                                }
                            }
                        }
                    }
                } else {
                    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "—", egui::FontId::proportional(20.0), Color32::GRAY);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.label(RichText::new("Scan with the phone's camera").font(crate::fonts::semibold(14.0)));
                    ui.label(
                        RichText::new("Works on iPhone, iPad, Mac and Android: the page opens in the browser, no app needed. Both devices must be on the same Wi-Fi.")
                            .size(12.5)
                            .color(theme::TEXT_DIM),
                    );
                    if let Some(e) = &ps.error {
                        ui.label(RichText::new(e).size(12.5).color(theme::BAD));
                    }
                    if ps.server.as_ref().is_some_and(|s| !s.is_running()) {
                        ui.label(RichText::new("Sharing stopped after 15 minutes without use.").size(12.5).color(theme::WARN));
                        if theme::secondary_button(ui, "Share again").clicked() {
                            restart = true;
                        }
                    } else if ps.server.as_ref().is_some_and(|s| s.addresses().is_empty()) {
                        ui.label(RichText::new("This PC isn't connected to a network. Connect to the same Wi-Fi as the phone.").size(12.5).color(theme::WARN));
                    }
                    if let Some(s) = ps.server.as_mut().filter(|s| s.is_running()) {
                        let url = s.url();
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(RichText::new(&url).font(egui::FontId::monospace(12.0))).truncate());
                            if ui.add(egui::Button::new(glyph::icon(glyph::COPY, 13.0)).frame(false)).on_hover_text("Copy link").clicked() {
                                ui.ctx().copy_text(url.clone());
                            }
                        });
                        let addrs = s.addresses();
                        if addrs.len() > 1 {
                            let current = url.split("//").nth(1).and_then(|h| h.split(':').next()).unwrap_or("").to_string();
                            egui::ComboBox::from_id_salt("share_ip").selected_text(format!("Network: {current}")).show_ui(ui, |ui| {
                                for ip in addrs {
                                    if ui.selectable_label(ip.to_string() == current, ip.to_string()).clicked() {
                                        s.set_address(ip);
                                    }
                                }
                            });
                        }
                    }
                    ui.add_space(4.0);
                    let files = ps.files.len();
                    let what = match files {
                        0 => "Nothing selected to send — the phone can send files here.".to_string(),
                        1 => format!("Sending {}", ps.files[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                        n => format!("Sending {n} items"),
                    };
                    ui.label(RichText::new(what).size(12.5));
                    let mut receiving = ps.receive.is_some();
                    ui.horizontal(|ui| {
                        if theme::switch(ui, &mut receiving).changed() {
                            restart = true;
                        }
                        let to = ps.receive.as_ref().or(ps.files.first()).and_then(|p| if p.is_dir() { Some(p.clone()) } else { p.parent().map(|d| d.to_path_buf()) });
                        let label = match (&to, ps.receive.is_some()) {
                            (Some(d), true) => format!("Phone can send files to {}", d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.display().to_string())),
                            _ => "Let the phone send files to this PC".into(),
                        };
                        ui.label(RichText::new(label).size(12.5));
                    });
                    if restart && receiving != ps.receive.is_some() {
                        ps.receive = if receiving { crate::phone::default_receive() } else { None };
                    }
                    if !ps.files.is_empty() && quick_share_available() {
                        ui.add_space(4.0);
                        if theme::secondary_button(ui, "Send with Quick Share (Android)").clicked() {
                            quick_share = true;
                        }
                    }
                });
            });
            if !ps.log.is_empty() {
                ui.add_space(12.0);
                egui::ScrollArea::vertical().max_height(110.0).stick_to_bottom(true).show(ui, |ui| {
                    for (err, line) in &ps.log {
                        ui.label(RichText::new(line).size(12.0).color(if *err { theme::BAD } else { theme::TEXT_DIM }));
                    }
                });
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Anyone on this network with the link can use it while this window is open. If Windows asks about the firewall, allow Private networks.").size(11.5).color(theme::TEXT_DIM));
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        if restart {
            self.restart_share();
        }
        if quick_share {
            let files = self.phone.files.clone();
            self.quick_share(&files);
        }
        if close {
            self.phone.server = None; // dropping it stops the server
            self.phone.open = false;
        }
    }

    /// Hand the files to Google's Quick Share for Windows through its own
    /// right-click entry ("Send with Quick Share").
    pub fn quick_share(&mut self, files: &[PathBuf]) {
        let r = eio_shell::menu::ContextMenu::for_items(self.hwnd, files, false).and_then(|m| match m.find_command("quick share") {
            Some(cmd) => m.invoke(cmd).map(|_| true),
            None => Ok(false),
        });
        match r {
            Ok(true) => {}
            Ok(false) => self.toast("Quick Share for Windows isn't installed. Get it from android.com/quick-share.", true),
            Err(e) => self.toast(format!("Quick Share: {e}"), true),
        }
    }
}

/// Files sent from a phone go to Downloads.
pub fn default_receive() -> Option<PathBuf> {
    eio_shell::KnownFolder::Downloads.path()
}

/// Whether Quick Share for Windows is installed (its program folder exists).
pub fn quick_share_available() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        std::env::var_os("ProgramFiles")
            .map(|p| PathBuf::from(p).join("Google").join("NearbyShare").join("nearby_share.exe").exists())
            .unwrap_or(false)
    })
}

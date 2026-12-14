//! Lock a folder with a password (real encryption, eio-vault): the lock
//! dialog, the progress window, and the unlock screen shown in place of
//! a locked folder's contents.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use egui::{vec2, Align, Align2, Color32, Frame, Id, Key, Layout, Margin, Order, RichText, Sense, Stroke, TextEdit};

use crate::app::ExplorerApp;
use crate::{glyph, theme};

const MIN_PASSWORD: usize = 6;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Lock,
    Unlock,
    Change,
}

struct Dialog {
    dir: PathBuf,
    mode: Mode,
    old: String,
    pw: String,
    pw2: String,
    show: bool,
    error: Option<String>,
    focus: bool,
}

struct Job {
    dir: PathBuf,
    mode: Mode,
    progress: Arc<Mutex<(u64, u64, String)>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<(), eio_vault::Error>>,
}

#[derive(Default)]
pub struct VaultUi {
    dialog: Option<Dialog>,
    job: Option<Job>,
    /// Password typed on a locked folder's unlock screen.
    pub inline_pw: String,
    pub inline_error: Option<(PathBuf, String)>,
    /// Unlock requested from the unlock screen, handled after layout.
    pub pending_unlock: Option<(PathBuf, String)>,
}

impl VaultUi {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

}

fn wipe(s: &mut String) {
    // Overwrite before freeing so the password doesn't linger in memory.
    unsafe {
        for b in s.as_bytes_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    s.clear();
}

fn name_of(dir: &Path) -> String {
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string())
}

impl ExplorerApp {
    pub fn ask_lock(&mut self, dir: PathBuf) {
        if eio_vault::is_locked(&dir) {
            self.toast(format!("\u{201c}{}\u{201d} is already locked.", name_of(&dir)), false);
            return;
        }
        self.vault.dialog = Some(Dialog { dir, mode: Mode::Lock, old: String::new(), pw: String::new(), pw2: String::new(), show: false, error: None, focus: true });
    }

    pub fn ask_change_password(&mut self, dir: PathBuf) {
        self.vault.dialog = Some(Dialog { dir, mode: Mode::Change, old: String::new(), pw: String::new(), pw2: String::new(), show: false, error: None, focus: true });
    }

    /// Start unlocking `dir` with `password` (from the unlock screen).
    pub fn start_unlock(&mut self, dir: PathBuf, password: String) {
        // Check first so a wrong password is reported without a progress window.
        match eio_vault::check_password(&dir, &password) {
            Ok(()) => {}
            Err(eio_vault::Error::WrongPassword) => {
                self.vault.inline_error = Some((dir, "Wrong password.".into()));
                return;
            }
            Err(e) => {
                self.vault.inline_error = Some((dir, e.to_string()));
                return;
            }
        }
        self.vault.inline_error = None;
        self.spawn_vault_job(dir, Mode::Unlock, password, String::new());
    }

    fn spawn_vault_job(&mut self, dir: PathBuf, mode: Mode, mut pw: String, mut old: String) {
        let progress = Arc::new(Mutex::new((0u64, 0u64, String::new())));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let (p2, c2, d2, ctx) = (progress.clone(), cancel.clone(), dir.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let report = |p: eio_vault::Progress| {
                *p2.lock().unwrap() = (p.done_bytes, p.total_bytes, p.current);
                ctx.request_repaint();
            };
            let r = match mode {
                Mode::Lock => eio_vault::lock(&d2, &pw, &report, &c2),
                Mode::Unlock => eio_vault::unlock(&d2, &pw, &report, &c2),
                Mode::Change => eio_vault::change_password(&d2, &old, &pw),
            };
            wipe(&mut pw);
            wipe(&mut old);
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.vault.job = Some(Job { dir, mode, progress, cancel, rx });
    }

    /// Dialogs and the progress window; call once per frame.
    pub fn vault_windows(&mut self, ctx: &egui::Context) {
        if let Some((dir, pw)) = self.vault.pending_unlock.take() {
            self.start_unlock(dir, pw);
        }
        self.poll_vault_job();
        if self.vault.job.is_some() {
            self.vault_progress(ctx);
        } else if self.vault.dialog.is_some() {
            self.vault_dialog(ctx);
        }
    }

    fn poll_vault_job(&mut self) {
        let Some(job) = &self.vault.job else { return };
        let Ok(result) = job.rx.try_recv() else { return };
        let job = self.vault.job.take().unwrap();
        let name = name_of(&job.dir);
        match (result, job.mode) {
            (Ok(()), Mode::Lock) => self.toast(format!("Locked \u{201c}{name}\u{201d}. Its files are encrypted."), false),
            (Ok(()), Mode::Unlock) => self.toast(format!("Unlocked \u{201c}{name}\u{201d}."), false),
            (Ok(()), Mode::Change) => self.toast(format!("Changed the password of \u{201c}{name}\u{201d}."), false),
            (Err(eio_vault::Error::Cancelled), _) => self.toast("Cancelled. Nothing was changed.", false),
            (Err(e), _) => self.toast(format!("\u{201c}{name}\u{201d}: {e}"), true),
        }
        // Whatever happened, show the folder's real state.
        for t in &mut self.tabs {
            if t.loc.path().is_some_and(|p| p.starts_with(&job.dir) || job.dir.starts_with(p)) {
                t.dirty = true;
            }
        }
        if let Some(parent) = job.dir.parent() {
            self.nav.children.remove(parent);
            self.nav.children.remove(&job.dir);
        }
    }

    fn vault_progress(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.vault.job else { return };
        let (done, total, current) = job.progress.lock().unwrap().clone();
        let title = match job.mode {
            Mode::Lock => "Encrypting",
            Mode::Unlock => "Decrypting",
            Mode::Change => "Changing the password",
        };
        let name = name_of(&job.dir);
        let cancel = job.cancel.clone();
        modal(ctx, "vault_progress", 440.0, |ui| {
            ui.label(RichText::new(format!("{title} \u{201c}{name}\u{201d}…")).font(crate::fonts::semibold(15.0)));
            ui.add_space(12.0);
            let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(frac).desired_height(6.0).fill(theme::ACCENT));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(current).size(12.0).color(theme::TEXT_DIM)).truncate());
            });
            ui.label(RichText::new(format!("{} of {}", eio_core::format_size(done), eio_core::format_size(total))).size(12.0).color(theme::TEXT_DIM));
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::secondary_button(ui, "Cancel").clicked() {
                    cancel.store(true, Ordering::Relaxed);
                }
            });
        });
    }

    fn vault_dialog(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let mut go = false;
        let Some(d) = &mut self.vault.dialog else { return };
        let name = name_of(&d.dir);
        let (title, action) = match d.mode {
            Mode::Lock => (format!("Lock \u{201c}{name}\u{201d}"), "Lock"),
            Mode::Unlock => (format!("Unlock \u{201c}{name}\u{201d}"), "Unlock"),
            Mode::Change => (format!("Change the password of \u{201c}{name}\u{201d}"), "Change"),
        };
        modal(ctx, "vault_dialog", 460.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(glyph::icon(glyph::LOCK, 18.0).color(theme::ACCENT));
                ui.label(RichText::new(&title).font(crate::fonts::semibold(16.0)));
            });
            ui.add_space(10.0);
            if d.mode == Mode::Lock {
                ui.label(RichText::new("The folder's files are encrypted with AES-256. They can only be opened again with this password.").color(theme::TEXT_DIM).size(12.5));
                ui.add_space(10.0);
            }
            let field = |ui: &mut egui::Ui, label: &str, value: &mut String, show: bool, focus: bool| -> egui::Response {
                ui.label(RichText::new(label).size(12.0).color(theme::TEXT_DIM));
                let r = ui.add(TextEdit::singleline(value).password(!show).desired_width(f32::INFINITY).margin(vec2(8.0, 6.0)));
                if focus {
                    r.request_focus();
                }
                ui.add_space(6.0);
                r
            };
            let mut first = d.focus;
            d.focus = false;
            if d.mode == Mode::Change {
                field(ui, "Current password", &mut d.old, d.show, first);
                first = false;
            }
            let label = if d.mode == Mode::Change { "New password" } else { "Password" };
            field(ui, label, &mut d.pw, d.show, first);
            let last = if d.mode != Mode::Unlock { Some(field(ui, "Type it again", &mut d.pw2, d.show, false)) } else { None };
            ui.checkbox(&mut d.show, "Show password");
            if d.mode != Mode::Unlock {
                ui.add_space(6.0);
                Frame::none().fill(Color32::from_rgb(0x2a, 0x22, 0x14)).stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x5a, 0x45, 0x20))).rounding(6.0).inner_margin(Margin::same(10.0)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("If you forget the password, the files can't be recovered — not by explorer-io or anyone else.").size(12.0).color(theme::WARN));
                });
            }
            if let Some(e) = &d.error {
                ui.add_space(6.0);
                ui.label(RichText::new(e).size(12.5).color(theme::BAD));
            }
            ui.add_space(12.0);
            let enter = last.as_ref().is_some_and(|r| r.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if theme::primary_button(ui, action).clicked() || enter {
                    go = true;
                }
                if theme::secondary_button(ui, "Cancel").clicked() {
                    close = true;
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        if go {
            let d = self.vault.dialog.as_mut().unwrap();
            let err = if d.pw.chars().count() < MIN_PASSWORD {
                Some(format!("Use at least {MIN_PASSWORD} characters."))
            } else if d.mode != Mode::Unlock && d.pw != d.pw2 {
                Some("The two passwords don't match.".to_string())
            } else if d.mode == Mode::Change && eio_vault::check_password(&d.dir, &d.old).is_err() {
                Some("The current password is wrong.".to_string())
            } else {
                None
            };
            if err.is_some() {
                d.error = err;
            } else {
                let mut d = self.vault.dialog.take().unwrap();
                let (pw, old) = (std::mem::take(&mut d.pw), std::mem::take(&mut d.old));
                wipe(&mut d.pw2);
                self.spawn_vault_job(d.dir, d.mode, pw, old);
            }
        } else if close {
            if let Some(mut d) = self.vault.dialog.take() {
                wipe(&mut d.pw);
                wipe(&mut d.pw2);
                wipe(&mut d.old);
            }
        }
    }
}

/// The unlock screen drawn instead of a locked folder's contents.
/// Returns `Some(password)` when the user asks to unlock.
pub fn locked_screen(ui: &mut egui::Ui, dir: &Path, vault: &mut VaultUi) -> Option<String> {
    let mut submit = None;
    let rect = ui.available_rect_before_wrap();
    let w = 360.0_f32.min(rect.width() - 40.0);
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(egui::Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + 200.0), vec2(w, 340.0))), |ui| {
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
            ui.painter().rect_filled(r, 14.0, theme::BG_RAISED);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph::LOCK, glyph::font(28.0), theme::ACCENT);
            ui.add_space(12.0);
            ui.label(RichText::new("This folder is locked").font(crate::fonts::semibold(16.0)));
            let mut facts = Vec::new();
            if let Some(n) = eio_vault::locked_count(dir) {
                facts.push(format!("{n} file{}", if n == 1 { "" } else { "s" }));
            }
            if let Some(s) = eio_vault::locked_size(dir) {
                facts.push(eio_core::format_size(s));
            }
            facts.push("encrypted".into());
            ui.label(RichText::new(facts.join(" · ")).size(12.5).color(theme::TEXT_DIM));
            ui.add_space(16.0);
            let busy = vault.busy();
            let r = ui.add_enabled(
                !busy,
                TextEdit::singleline(&mut vault.inline_pw).password(true).hint_text("Password").desired_width(w).margin(vec2(10.0, 8.0)),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if let Some((d, e)) = &vault.inline_error {
                if d == dir {
                    ui.add_space(4.0);
                    ui.label(RichText::new(e).size(12.5).color(theme::BAD));
                }
            }
            ui.add_space(10.0);
            let b = ui.add_enabled(!busy, egui::Button::new(RichText::new("Unlock").color(theme::ON_ACCENT).strong()).fill(theme::ACCENT).min_size(vec2(w, 34.0)));
            if (b.clicked() || enter) && !vault.inline_pw.is_empty() {
                submit = Some(std::mem::take(&mut vault.inline_pw));
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Unlocking decrypts the files back into this folder. Lock it again from its right-click menu.").size(12.0).color(theme::TEXT_DIM));
        });
    });
    submit
}

/// A centered dialog over a dimmed window (same look as Settings).
/// Returns true when the dimmed area outside the dialog was clicked.
pub(crate) fn modal(ctx: &egui::Context, id: &str, width: f32, add: impl FnOnce(&mut egui::Ui)) -> bool {
    let screen = ctx.screen_rect();
    let outside = egui::Area::new(Id::new((id, "dim"))).order(Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
        ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(153));
        resp.clicked()
    });
    egui::Area::new(Id::new(id)).order(Order::Foreground).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        Frame::none()
            .fill(theme::BG_DIALOG)
            .stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG))
            .rounding(10.0)
            .shadow(ctx.style().visuals.window_shadow)
            .inner_margin(Margin::same(20.0))
            .show(ui, |ui| {
                ui.set_width(width.min(screen.width() - 48.0));
                add(ui);
            });
    });
    outside.inner
}

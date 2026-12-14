//! Quick Look: press Space to see the current item large, over the
//! window. Arrows move to the next item while it stays open; Space or Esc
//! closes it, Enter opens the item.

use egui::{pos2, vec2, Align2, Color32, FontId, Frame, Id, Margin, Order, Rect, RichText, ScrollArea, Sense, Stroke};

use crate::app::{Action, ExplorerApp};
use crate::preview::{self, Preview};
use crate::{glyph, theme};

/// Thumbnail size asked from the shell: big enough for a sharp full-window view.
const QL_PX: u32 = 1600;

#[derive(Default)]
pub struct QuickLook {
    pub open: bool,
    loader: Preview,
}

impl QuickLook {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.loader.clear();
        }
    }
}

pub fn show(app: &mut ExplorerApp, ctx: &egui::Context) {
    if !app.quicklook.open {
        return;
    }
    let tab = &app.tabs[app.active];
    let Some(e) = preview::target(tab) else {
        app.quicklook.toggle();
        return;
    };
    let (name, path, is_dir, modified, in_archive) = (e.name.clone(), e.path.clone(), e.is_dir, e.modified, e.inner.is_some());
    let mut facts = vec![e.type_name.to_string()];
    if !is_dir {
        facts.push(eio_core::format_size(e.size));
    }
    if !e.modified_text.is_empty() {
        facts.push(e.modified_text.clone());
    }
    // Inside an archive: show an extracted temp copy of the entry.
    let (source, peek_note) = match (&e.inner, tab.loc.archive()) {
        (Some(inner), Some((file, _))) if !is_dir => match crate::peek::get(ctx, file, inner, e.size) {
            crate::peek::Peek::Ready(p) => (Some(p), None),
            crate::peek::Peek::Pending => (None, Some(String::new())),
            crate::peek::Peek::Failed(m) => (None, Some(m)),
        },
        (Some(_), _) => (None, None),
        (None, _) => (Some(path.clone()), None),
    };
    let is_media = !is_dir && source.as_deref().is_some_and(crate::media::is_media);
    let ql = &mut app.quicklook;
    match &source {
        Some(src) => ql.loader.want(ctx, src, is_dir, modified, QL_PX),
        None => ql.loader.clear(),
    }
    ql.loader.poll(ctx);

    let screen = ctx.screen_rect();
    // Dim everything behind; a click there closes.
    let dim = egui::Area::new(Id::new("ql_dim")).order(Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
        ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(170));
        resp
    });
    let mut close = dim.inner.clicked();
    let mut open_it = false;

    let size = vec2((screen.width() * 0.8).min(1400.0), (screen.height() * 0.84).min(1000.0));
    let rect = Rect::from_center_size(screen.center(), size);
    egui::Area::new(Id::new("ql_panel")).order(Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
        ui.set_min_size(size);
        ui.set_max_size(size);
        Frame::none()
            .fill(theme::BG_DIALOG)
            .stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG))
            .rounding(10.0)
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_min_size(size - vec2(28.0, 28.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&name).font(crate::fonts::semibold(16.0)));
                    ui.label(RichText::new(facts.join("  ·  ")).color(theme::TEXT_DIM));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(glyph::icon(glyph::CLOSE, 12.0)).on_hover_text("Close (Space / Esc)").clicked() {
                            close = true;
                        }
                        if !in_archive && theme::primary_button(ui, "Open").on_hover_text("Enter").clicked() {
                            open_it = true;
                        }
                    });
                });
                ui.separator();
                let body = ui.available_rect_before_wrap();
                let p = &app.quicklook.loader;
                if is_media && app.media.show(ui, app.hwnd, source.as_deref().unwrap_or(&path), body, true) {
                    // Playing.
                } else if let Some(text) = &p.text {
                    ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text.as_str()).font(FontId::monospace(13.0)).color(theme::TEXT)).extend());
                    });
                } else if let Some(t) = &p.thumb {
                    let ppp = ui.ctx().pixels_per_point();
                    let img = t.size_vec2() / ppp;
                    // Fit the area; small images are shown up to 2x, not stretched further.
                    let scale = (body.width() / img.x).min(body.height() / img.y).min(2.0);
                    let r = Rect::from_center_size(body.center(), img * scale);
                    ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    ui.allocate_rect(body, Sense::hover());
                } else if p.loading || peek_note.as_deref() == Some("") {
                    ui.put(Rect::from_center_size(body.center(), vec2(40.0, 40.0)), egui::Spinner::new().size(40.0));
                    ui.allocate_rect(body, Sense::hover());
                } else {
                    let msg = peek_note.as_deref().filter(|n| !n.is_empty()).unwrap_or("No preview for this item.");
                    ui.painter().text(body.center(), Align2::CENTER_CENTER, msg, FontId::proportional(15.0), theme::TEXT_DIM);
                    ui.allocate_rect(body, Sense::hover());
                }
                if !p.info.is_empty() {
                    let line: Vec<String> = p.info.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                    ui.label(RichText::new(line.join("   ")).color(theme::TEXT_DIM));
                }
            });
    });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    if open_it {
        app.actions.push(Action::OpenSelected);
        close = true;
    }
    if close {
        app.quicklook.toggle();
    }
}

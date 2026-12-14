//! Dark theme from the explorer-io UI refresh design.

use egui::{Color32, FontFamily, FontId, Rounding, Stroke, TextStyle};

/// Accent: links, toggles on, primary buttons, focus lines.
pub const ACCENT: Color32 = Color32::from_rgb(0x5f, 0xb2, 0xf7);
/// Text on an accent fill.
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x0b, 0x1a, 0x2a);
pub const TEXT: Color32 = Color32::from_rgb(0xed, 0xed, 0xed);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0xa6, 0xa6, 0xa6);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(0x66, 0x66, 0x66);
/// Content area (file list, This PC).
pub const BG: Color32 = Color32::from_rgb(0x17, 0x17, 0x17);
/// Title bar / tab strip.
pub const BG_TITLE: Color32 = Color32::from_rgb(0x12, 0x12, 0x12);
/// Toolbar, command bar, status bar, active tab.
pub const BG_CHROME: Color32 = Color32::from_rgb(0x1f, 0x1f, 0x1f);
/// Navigation pane and details pane.
pub const BG_SIDE: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1b);
/// Address and search boxes.
pub const BG_INPUT: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
/// Cards and grouped settings rows.
pub const BG_CARD: Color32 = Color32::from_rgb(0x1f, 0x1f, 0x1f);
pub const BG_RAISED: Color32 = Color32::from_rgb(0x23, 0x23, 0x23);
pub const BG_DIALOG: Color32 = Color32::from_rgb(0x1c, 0x1c, 0x1c);
pub const BORDER: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x2e);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3a);
/// Selected row / current nav item.
pub const SELECTION: Color32 = Color32::from_rgb(0x1e, 0x38, 0x54);
pub const SELECTION_TEXT_DIM: Color32 = Color32::from_rgb(0xd5, 0xdd, 0xe6);
pub const FOLDER: Color32 = Color32::from_rgb(0xe8, 0xb4, 0x4a);
pub const GOOD: Color32 = Color32::from_rgb(0x5c, 0xc9, 0x8a);
pub const WARN: Color32 = Color32::from_rgb(0xff, 0xc1, 0x6b);
pub const BAD: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);

/// Icon tints for known folders.
pub mod tint {
    use egui::Color32;
    pub const BLUE: Color32 = Color32::from_rgb(0x5f, 0xb2, 0xf7);
    pub const GREEN: Color32 = Color32::from_rgb(0x5c, 0xc9, 0x8a);
    pub const SLATE: Color32 = Color32::from_rgb(0xb8, 0xc0, 0xcc);
    pub const SKY: Color32 = Color32::from_rgb(0x6f, 0xb6, 0xff);
    pub const ORANGE: Color32 = Color32::from_rgb(0xf0, 0x92, 0x5c);
    pub const PURPLE: Color32 = Color32::from_rgb(0xb2, 0x8c, 0xf2);
    pub const GREY: Color32 = Color32::from_rgb(0xd6, 0xd6, 0xd6);
}

pub fn hover() -> Color32 {
    Color32::from_white_alpha(12)
}

pub fn selected() -> Color32 {
    SELECTION
}

pub fn selected_hover() -> Color32 {
    Color32::from_rgb(0x24, 0x42, 0x62)
}

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG_CHROME;
    v.window_fill = BG_DIALOG;
    v.extreme_bg_color = BG_INPUT;
    v.faint_bg_color = BG_RAISED;
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = Color32::from_rgb(0x1f, 0x5a, 0x8c);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.window_rounding = Rounding::same(10.0);
    v.menu_rounding = Rounding::same(8.0);
    v.window_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    v.window_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 8.0), blur: 28.0, spread: 0.0, color: Color32::from_black_alpha(150) };
    v.popup_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 6.0), blur: 18.0, spread: 0.0, color: Color32::from_black_alpha(130) };

    let r = Rounding::same(6.0);
    v.widgets.noninteractive.rounding = r;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.inactive.rounding = r;
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.bg_fill = Color32::from_rgb(0x2a, 0x2a, 0x2a);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.rounding = r;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2c, 0x2c, 0x2c);
    v.widgets.hovered.bg_fill = Color32::from_rgb(0x33, 0x33, 0x33);
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.active.rounding = r;
    v.widgets.active.weak_bg_fill = Color32::from_rgb(0x33, 0x33, 0x33);
    v.widgets.active.bg_fill = Color32::from_rgb(0x3a, 0x3a, 0x3a);
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.open.rounding = r;
    v.widgets.open.weak_bg_fill = Color32::from_rgb(0x2c, 0x2c, 0x2c);
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.menu_margin = egui::Margin::same(6.0);
        s.spacing.interact_size.y = 26.0;
        s.text_styles.insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Button, FontId::new(13.5, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Small, FontId::new(12.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Heading, FontId::new(16.0, FontFamily::Proportional));
    });
}

/// An on/off switch like the design's (38×22, accent when on).
pub fn switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(38.0, 22.0), egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let p = ui.painter();
    let fill = if *on { ACCENT } else { Color32::TRANSPARENT };
    let stroke = if *on { ACCENT } else { Color32::from_rgb(0x8a, 0x8a, 0x8a) };
    p.rect(rect, 11.0, fill, Stroke::new(1.0_f32, stroke));
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    let knob = if *on { ON_ACCENT } else { Color32::from_rgb(0xc8, 0xc8, 0xc8) };
    p.circle_filled(egui::pos2(x, rect.center().y), if resp.hovered() { 8.0 } else { 7.0 }, knob);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, ""));
    resp
}

/// The design's primary (accent-filled) button.
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(ON_ACCENT).strong())
            .fill(ACCENT)
            .min_size(egui::vec2(0.0, 32.0)),
    )
}

/// The design's secondary (outlined) button.
pub fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(text).stroke(Stroke::new(1.0_f32, BORDER_STRONG)).min_size(egui::vec2(0.0, 32.0)))
}

/// A double-click on `resp`, paired the way Windows pairs clicks: two
/// primary clicks on the same widget and `key` (for example the item's
/// path) within the system double-click time and a few pixels of each
/// other. After a pair the next click starts over, so clicking quickly
/// through folders always opens (egui's own `double_clicked` only fires
/// for exactly the second click of a run and misses the fourth, sixth…).
pub fn double_click(ui: &egui::Ui, resp: &egui::Response, key: impl std::hash::Hash) -> bool {
    if !resp.clicked() {
        return false;
    }
    let slot = egui::Id::new("eio_last_click");
    let this = resp.id.with(key);
    let now = ui.input(|i| i.time);
    let pos = resp.interact_pointer_pos().unwrap_or_default();
    let limit = eio_shell::double_click_time().as_secs_f64();
    let last: Option<(egui::Id, f64, egui::Pos2)> = ui.ctx().data(|d| d.get_temp(slot));
    let paired = last.is_some_and(|(id, t, p)| id == this && now - t <= limit && p.distance(pos) <= 6.0);
    ui.ctx().data_mut(|d| {
        if paired {
            d.remove::<(egui::Id, f64, egui::Pos2)>(slot);
        } else {
            d.insert_temp(slot, (this, now, pos));
        }
    });
    paired
}

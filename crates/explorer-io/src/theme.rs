//! A Windows 11-like dark theme.

use egui::{Color32, Rounding, Stroke, TextStyle, FontId, FontFamily};

pub const ACCENT: Color32 = Color32::from_rgb(0x4c, 0xc2, 0xff);
pub const TEXT: Color32 = Color32::from_gray(0xe8);
pub const TEXT_DIM: Color32 = Color32::from_gray(0xa0);
pub const BG: Color32 = Color32::from_rgb(0x1c, 0x1c, 0x1c);
pub const BG_CHROME: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
pub const BG_RAISED: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x2c);
pub const BORDER: Color32 = Color32::from_gray(0x3a);

pub fn hover() -> Color32 {
    Color32::from_white_alpha(14)
}

pub fn selected() -> Color32 {
    Color32::from_rgba_unmultiplied(0x4c, 0xc2, 0xff, 46)
}

pub fn selected_hover() -> Color32 {
    Color32::from_rgba_unmultiplied(0x4c, 0xc2, 0xff, 64)
}

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG_CHROME;
    v.window_fill = BG_RAISED;
    v.extreme_bg_color = Color32::from_rgb(0x16, 0x16, 0x16);
    v.faint_bg_color = Color32::from_gray(0x24);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = Color32::from_rgb(0x00, 0x5a, 0x9e);
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.window_rounding = Rounding::same(8.0);
    v.menu_rounding = Rounding::same(8.0);
    v.window_stroke = Stroke::new(1.0_f32, BORDER);

    let r = Rounding::same(4.0);
    v.widgets.noninteractive.rounding = r;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.rounding = r;
    v.widgets.inactive.weak_bg_fill = Color32::from_gray(0x2d);
    v.widgets.inactive.bg_fill = Color32::from_gray(0x2d);
    v.widgets.hovered.rounding = r;
    v.widgets.hovered.weak_bg_fill = Color32::from_gray(0x38);
    v.widgets.hovered.bg_fill = Color32::from_gray(0x38);
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.active.rounding = r;
    v.widgets.active.weak_bg_fill = Color32::from_gray(0x44);
    v.widgets.open.rounding = r;
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(8.0, 4.0);
        s.spacing.menu_margin = egui::Margin::same(6.0);
        s.spacing.interact_size.y = 24.0;
        s.text_styles.insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Button, FontId::new(14.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Small, FontId::new(12.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Heading, FontId::new(20.0, FontFamily::Proportional));
    });
}

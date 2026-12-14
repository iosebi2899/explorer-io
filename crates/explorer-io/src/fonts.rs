//! Use the Windows system fonts: Segoe UI for text (with fallbacks for
//! other scripts) and Segoe Fluent Icons / MDL2 Assets for toolbar glyphs.

use std::path::PathBuf;

use egui::{FontData, FontDefinitions, FontFamily};

pub const ICON_FAMILY: &str = "icons";
pub const SEMIBOLD_FAMILY: &str = "semibold";

/// Segoe UI Semibold (weight 600), falling back to the regular face.
pub fn semibold(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(SEMIBOLD_FAMILY.into()))
}

pub fn install(ctx: &egui::Context) {
    let fonts_dir = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    let mut defs = FontDefinitions::default();

    let mut load = |key: &str, file: &str| -> bool {
        match std::fs::read(fonts_dir.join(file)) {
            Ok(bytes) => {
                defs.font_data.insert(key.to_owned(), FontData::from_owned(bytes));
                true
            }
            Err(_) => false,
        }
    };

    let has_segoe = load("segoeui", "segoeui.ttf");
    let has_consolas = load("consolas", "consola.ttf");
    let has_semibold = load("seguisb", "seguisb.ttf");
    // Fallbacks for scripts Segoe UI lacks (symbols, CJK, Korean, Indic).
    let fallbacks: Vec<&str> = [
        ("seguisym", "seguisym.ttf"),
        ("msyh", "msyh.ttc"),
        ("malgun", "malgun.ttf"),
        ("nirmala", "Nirmala.ttc"),
    ]
    .into_iter()
    .filter(|(k, f)| load(k, f))
    .map(|(k, _)| k)
    .collect();
    let icon_fonts: Vec<&str> = [("segoeicons", "SegoeIcons.ttf"), ("segmdl2", "segmdl2.ttf")]
        .into_iter()
        .filter(|(k, f)| load(k, f))
        .map(|(k, _)| k)
        .collect();

    let prop = defs.families.entry(FontFamily::Proportional).or_default();
    if has_segoe {
        prop.insert(0, "segoeui".into());
    }
    prop.extend(fallbacks.iter().map(|s| s.to_string()));

    let mono = defs.families.entry(FontFamily::Monospace).or_default();
    if has_consolas {
        mono.insert(0, "consolas".into());
    }
    mono.extend(fallbacks.iter().map(|s| s.to_string()));

    let mut icons: Vec<String> = icon_fonts.iter().map(|s| s.to_string()).collect();
    // Fall back to egui's own emoji font so missing glyphs still show something.
    icons.extend(defs.families[&FontFamily::Proportional].iter().cloned());
    defs.families.insert(FontFamily::Name(ICON_FAMILY.into()), icons);

    let mut semi: Vec<String> = if has_semibold { vec!["seguisb".into()] } else { Vec::new() };
    semi.extend(defs.families[&FontFamily::Proportional].iter().cloned());
    defs.families.insert(FontFamily::Name(SEMIBOLD_FAMILY.into()), semi);

    ctx.set_fonts(defs);
}

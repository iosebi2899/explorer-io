//! Segoe Fluent Icons / MDL2 Assets code points used in the UI.

use egui::{FontFamily, FontId, RichText};

use crate::fonts::ICON_FAMILY;

pub const BACK: &str = "\u{E72B}";
pub const FORWARD: &str = "\u{E72A}";
pub const UP: &str = "\u{E74A}";
pub const REFRESH: &str = "\u{E72C}";
pub const ADD: &str = "\u{E710}";
pub const CLOSE: &str = "\u{E711}";
pub const CHEVRON_RIGHT: &str = "\u{E76C}";
pub const CHEVRON_DOWN: &str = "\u{E70D}";
pub const CHEVRON_UP: &str = "\u{E70E}";
pub const FOLDER: &str = "\u{E8B7}";
pub const DOCUMENT: &str = "\u{E8A5}";
pub const PC: &str = "\u{E7F4}";
pub const DRIVE: &str = "\u{EDA2}";
pub const HOME: &str = "\u{E80F}";
pub const DOWNLOADS: &str = "\u{E896}";
pub const PICTURES: &str = "\u{EB9F}";
pub const MUSIC: &str = "\u{EC4F}";
pub const VIDEOS: &str = "\u{E714}";
pub const DESKTOP: &str = "\u{E7F8}";
pub const VIEW_DETAILS: &str = "\u{E8FD}";
pub const VIEW_ICONS: &str = "\u{E80A}";
pub const SORT: &str = "\u{E8CB}";
pub const EYE: &str = "\u{E7B3}";
pub const TERMINAL: &str = "\u{E756}";

pub fn icon(s: &str, size: f32) -> RichText {
    RichText::new(s).family(FontFamily::Name(ICON_FAMILY.into())).size(size)
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICON_FAMILY.into()))
}

pub fn for_known(k: eio_shell::KnownFolder) -> &'static str {
    use eio_shell::KnownFolder::*;
    match k {
        Desktop => DESKTOP,
        Downloads => DOWNLOADS,
        Documents => DOCUMENT,
        Pictures => PICTURES,
        Music => MUSIC,
        Videos => VIDEOS,
        Profile => HOME,
        RoamingAppData => FOLDER,
    }
}

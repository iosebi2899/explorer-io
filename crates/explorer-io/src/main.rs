#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app;
mod archive_ui;
mod chrome;
mod fonts;
mod glyph;
mod icons;
mod nav;
mod preview;
mod palette;
mod quicklook;
mod tools;
mod rename;
mod settings;
mod tab;
mod theme;
mod views;
mod watch;

use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    // `explorer-io <path>` opens that folder, like `explorer.exe <path>`.
    let start: Option<PathBuf> = std::env::args_os().nth(1).map(PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("explorer-io")
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([640.0, 400.0]),
        ..Default::default()
    };

    eframe::run_native(
        "explorer-io",
        options,
        Box::new(move |cc| {
            fonts::install(&cc.egui_ctx);
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::ExplorerApp::new(cc, start)))
        }),
    )
}

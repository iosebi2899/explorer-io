#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app;
mod archive_ui;
mod chrome;
mod fonts;
mod glyph;
mod icons;
mod install;
mod nav;
mod organize;
mod preview;
mod media;
mod palette;
mod phone;
mod peek;
mod quicklook;
mod tools;
mod vault_ui;
mod rename;
mod settings;
mod settings_ui;
mod tab;
mod theme;
mod update;
mod views;
mod watch;

use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `explorer-io --install` / `--uninstall` run without a window.
    if install::handle_cli(&args) {
        return Ok(());
    }
    // `explorer-io <path>` opens that folder, like `explorer.exe <path>`
    // (also `/select,<file>` and `/e,<folder>`).
    let start: Option<PathBuf> = install::start_path(&args);
    // Remove what the last update left behind, and keep Apps & features
    // showing the version that is actually installed.
    update::cleanup();
    install::refresh_version();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("explorer-io")
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([640.0, 400.0])
            .with_decorations(false)
            .with_icon(std::sync::Arc::new(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/explorer-io.png")).unwrap_or_default(),
            )),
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

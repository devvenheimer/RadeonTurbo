#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[cfg(feature = "bootstrap")]
mod bootstrap;
mod config;
mod detect;
mod runner;
mod theme;

use eframe::egui::Vec2;

fn main() -> eframe::Result<()> {
    let icon = theme::icon();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("RadeonTurbo Launcher")
            .with_icon(icon.clone())
            .with_inner_size(Vec2::new(920.0, 600.0))
            .with_min_inner_size(Vec2::new(780.0, 500.0)),
        ..Default::default()
    };
    eframe::run_native(
        "RadeonTurbo Launcher",
        options,
        Box::new(move |cc| Ok(Box::new(app::LauncherApp::new(&cc.egui_ctx, icon)))),
    )
}

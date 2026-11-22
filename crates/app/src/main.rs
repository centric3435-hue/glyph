// Hide the console window in release builds; keep it for dev diagnostics.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[cfg(test)]
mod autotest;
mod editor;
mod highlight_worker;
mod theme;
mod workspace_worker;

use app::Hush;
use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let path = std::env::args().nth(1).map(PathBuf::from);

    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 750.0])
            .with_min_inner_size([480.0, 320.0])
            .with_title("hush"),
        ..Default::default()
    };

    eframe::run_native(
        "hush",
        native_options,
        Box::new(|cc| Ok(Box::new(Hush::new(cc, path)))),
    )
}

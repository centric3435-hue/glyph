// Hide the console window in release builds; keep it for dev diagnostics.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
#[cfg(test)]
mod autotest;
mod check_worker;
mod editor;
mod highlight_worker;
mod index_worker;
mod ipc;
mod lsp;
mod project_worker;
mod save_worker;
mod terminal;
mod theme;
mod workspace_watcher;
mod workspace_worker;

use app::Glyph;
use std::io::Write;
use std::path::PathBuf;

/// A release build has no console. Keep the last panic next to the other
/// debug artifacts so a silent exit is still diagnosable.
fn install_panic_log() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let path = std::env::temp_dir().join("glyph-crash.log");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "\n=== glyph panic ===");
            let _ = writeln!(file, "{info}");
            let _ = writeln!(
                file,
                "thread: {:?}",
                std::thread::current().name().unwrap_or("unnamed")
            );
            let _ = writeln!(file, "{}", std::backtrace::Backtrace::force_capture());
        }
        previous(info);
    }));
}

/// The window/taskbar icon — the app logo, shipped inside the binary.
fn load_icon() -> Option<eframe::egui::IconData> {
    let bytes = include_bytes!("../../../assets/icon.png");
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    Some(eframe::egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    install_panic_log();
    let path = std::env::args().nth(1).map(PathBuf::from);
    if ipc::send_to_existing(path.as_deref()) {
        return Ok(());
    }
    // Two launches can pass the first send at the same time. Whoever binds the
    // socket wins; the other retries forwarding instead of opening a second
    // window.
    let ipc_rx = match ipc::start_server() {
        Some(receiver) => Some(receiver),
        None => {
            if ipc::send_to_existing(path.as_deref()) {
                return Ok(());
            }
            None
        }
    };

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1100.0, 750.0])
        .with_min_inner_size([480.0, 320.0])
        // No title bar: the editor is the window. A 9px strip at the top
        // drags it; double-click maximises; Ctrl+Q quits.
        .with_decorations(false)
        // Native Explorer/OLE drag-and-drop delivers real filesystem paths.
        // Explicit here so a future default change cannot silently break it.
        .with_drag_and_drop(true)
        .with_title("glyph");
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "glyph",
        native_options,
        Box::new(move |cc| {
            let mut app = Glyph::new(cc, path);
            app.set_ipc(ipc_rx);
            Ok(Box::new(app))
        }),
    )
}

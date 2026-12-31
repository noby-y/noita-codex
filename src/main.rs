#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Noita Codex — cross-platform desktop SQLite database builder and explorer for Noita
//! entities, components, and spells.

mod adv_query;
mod comp_docs;
mod config;
mod db;
mod entities;
mod export;
mod query;
mod spells;
mod sprites;
mod translations;
mod ui;
mod vfs;
mod xml_tolerant;

use ui::app::NoitaStudioApp;

fn load_app_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .ok()?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([960.0, 600.0])
        .with_decorations(false)
        .with_transparent(true);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        // On Linux (especially Wayland compositors), vsync=true can block eglSwapBuffers
        // while the window is unfocused/occluded and stall compositor ping replies.
        vsync: !cfg!(target_os = "linux"),
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Noita Codex",
        native_options,
        Box::new(|cc| Ok(Box::new(NoitaStudioApp::new(cc)))),
    )
}

// Pas de fenêtre console en release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod applog;
mod audio;
mod config;
mod hotkeys;
mod model;
mod ui;

use eframe::egui;

fn main() -> eframe::Result {
    let loaded = config::load();
    let engine = audio::AudioEngine::new();
    let hotkeys_result = hotkeys::install(engine.clone());
    let (w, h) = (loaded.settings.window_width as f32, loaded.settings.window_height as f32);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Soundboard")
            // Doit correspondre au fichier .desktop (icône, portail des raccourcis sous Linux).
            .with_app_id(hotkeys::APP_ID)
            .with_inner_size([w, h])
            .with_min_inner_size([520.0, 300.0])
            .with_drag_and_drop(true),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("Soundboard", options, Box::new(move |cc| Ok(Box::new(ui::SoundboardApp::new(cc, loaded, engine, hotkeys_result)))),
    )
}

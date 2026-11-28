// Pas de fenêtre console en release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod applog;
mod audio;
mod config;
mod hotkeys;
mod model;
#[cfg(target_os = "linux")]
mod runtime;
mod ui;
mod update;

use eframe::egui;

fn main() -> eframe::Result {
    // Sous Linux, zbus (D-Bus) est compilé en mode tokio (ashpd) : l'accessibilité d'egui
    // (accesskit) l'appelle depuis le thread principal, qui doit donc être dans le runtime.
    #[cfg(target_os = "linux")]
    let _tokio = runtime::get().enter();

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
        #[cfg(target_os = "linux")]
        event_loop_builder: Some(Box::new(choose_linux_backend)),
        ..Default::default()
    };
    eframe::run_native("Soundboard", options, Box::new(move |cc| Ok(Box::new(ui::SoundboardApp::new(cc, loaded, engine, hotkeys_result)))),
    )
}

/// winit 0.30 ne reçoit pas les fichiers glissés depuis l'explorateur sous Wayland : on utilise
/// X11 (XWayland) quand il est disponible. `SOUNDBOARD_WAYLAND=1` force Wayland natif (fenêtre
/// plus nette avec une mise à l'échelle fractionnaire, mais sans glisser-déposer de fichiers).
#[cfg(target_os = "linux")]
fn choose_linux_backend(builder: &mut winit::event_loop::EventLoopBuilder<eframe::UserEvent>) {
    use winit::platform::wayland::EventLoopBuilderExtWayland;
    use winit::platform::x11::EventLoopBuilderExtX11;

    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let force_wayland = std::env::var_os("SOUNDBOARD_WAYLAND").is_some_and(|v| v == "1");
    if set("DISPLAY") && !(force_wayland && set("WAYLAND_DISPLAY")) {
        applog::write("Fenêtre : X11 (XWayland)");
        builder.with_x11();
    } else if set("WAYLAND_DISPLAY") {
        applog::write("Fenêtre : Wayland (glisser-déposer de fichiers indisponible)");
        builder.with_wayland();
    }
}

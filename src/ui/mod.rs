//! Fenêtre principale : barre d'outils, grille de sons groupée par dossier, barre de statut.

mod dialogs;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use eframe::egui::text::LayoutJob;

use crate::audio::{self, AudioEngine, InjectionInfo, RATE, decoder};
use crate::config::{self, Loaded};
use crate::hotkeys::{self, SoundBinding};
use crate::model::{AppSettings, MicContent, PlayMode, Sound, SoundLibrary};
use dialogs::Dialog;

const BUTTON_SIZE: Vec2 = vec2(140.0, 100.0);
const DRAG_THRESHOLD: f32 = 8.0;
const COLOR_DEFAULT: Color32 = Color32::from_rgb(50, 52, 60);
const COLOR_PLAYING: Color32 = Color32::from_rgb(35, 130, 75);
const COLOR_FLASH: Color32 = Color32::from_rgb(70, 120, 200);
const COLOR_DROP: Color32 = Color32::from_rgb(100, 140, 240);
const COLOR_BORDER: Color32 = Color32::from_rgb(80, 80, 80);
const COLOR_HOTKEY: Color32 = Color32::from_rgb(160, 160, 200);
const AUDIO_FILTER: &str = "Fichiers audio (WAV, MP3, OGG, FLAC)";
const HINT: &str = "Glissez des fichiers WAV/MP3/OGG/FLAC ici, ou cliquez « + Ajouter son »";

enum DropTarget {
    Sound(String),
    Folder(String),
}

type LoadResult = (String, Result<u64, String>);

pub struct SoundboardApp {
    settings: AppSettings,
    library: SoundLibrary,
    engine: Arc<AudioEngine>,
    load_tx: Sender<(String, PathBuf)>,
    load_rx: Receiver<LoadResult>,
    status: String,
    filter: String,
    dialog: Option<Dialog>,
    dialog_first_frame: bool,
    /// Son dont le bouton est enfoncé à la souris.
    pressed: Option<String>,
    dragging: bool,
    /// Zones de dépôt de l'image en cours (boutons et dossiers).
    drop_targets: Vec<(Rect, DropTarget)>,
    hotkeys_ok: bool,
    applied_dark: Option<bool>,
    injection: Option<InjectionInfo>,
    #[cfg(target_os = "linux")]
    ctx: egui::Context,
    #[cfg(target_os = "linux")]
    picked_tx: Sender<Picked>,
    #[cfg(target_os = "linux")]
    picked_rx: Receiver<Picked>,
}

impl SoundboardApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        loaded: Loaded,
        engine: Arc<AudioEngine>,
        hotkeys_result: Result<(), String>,
    ) -> Self {
        let mut settings = loaded.settings;
        engine.set_master_volume(settings.master_volume);
        engine.set_mic_content(settings.mic_content);
        let local = engine.start_local_output(&settings.output_device_name, settings.latency_ms);

        let (load_tx, load_rx) = spawn_loaders(engine.clone(), cc.egui_ctx.clone());
        let mut library = SoundLibrary::default();
        for s in loaded.sounds {
            let _ = load_tx.send((s.id.clone(), s.path.clone()));
            library.add(s);
        }

        let mut status = HINT.to_string();
        if loaded.imported {
            status = "Configuration importée depuis la version C#".into();
        }
        if loaded.missing > 0 {
            status = format!("{} son(s) introuvable(s) sur le disque ont été ignorés", loaded.missing);
        }

        let hotkeys_ok = match hotkeys_result {
            Ok(()) => {
                hotkeys::attach_window(cc);
                true
            }
            Err(e) => {
                crate::applog::write(&format!("Hook clavier : {e}"));
                status = format!("Raccourcis globaux indisponibles : {e}");
                false
            }
        };

        let mut injection = None;
        if settings.mixing_engine_enabled && injection_configured(&settings) {
            match engine.start_injection(
                &settings.mic_device_name,
                &settings.virtual_cable_name,
                settings.latency_ms,
                settings.injection_sound_gain,
            ) {
                Ok(info) => {
                    status = injection_status(&info);
                    injection = Some(info);
                }
                Err(e) => {
                    status = format!("Injection indisponible : {}", first_line(&e));
                    settings.mixing_engine_enabled = false;
                }
            }
        }
        // Prioritaire : sans sortie casque, aucun son ne s'entend.
        if let Err(e) = &local {
            status = format!("Sortie casque indisponible : {}", first_line(e));
        }

        #[cfg(target_os = "linux")]
        let (picked_tx, picked_rx) = mpsc::channel();
        let mut app = Self {
            settings,
            library,
            engine,
            load_tx,
            load_rx,
            status,
            filter: String::new(),
            dialog: None,
            dialog_first_frame: false,
            pressed: None,
            dragging: false,
            drop_targets: Vec::new(),
            hotkeys_ok,
            applied_dark: None,
            injection,
            #[cfg(target_os = "linux")]
            ctx: cc.egui_ctx.clone(),
            #[cfg(target_os = "linux")]
            picked_tx,
            #[cfg(target_os = "linux")]
            picked_rx,
        };
        app.sync_hotkeys();
        if loaded.imported {
            app.persist();
        }
        app
    }

    /// Sauvegarde la config et met à jour les raccourcis (après toute modification).
    fn persist(&mut self) {
        config::save(&self.settings, self.library.all());
        self.sync_hotkeys();
    }

    fn sync_hotkeys(&self) {
        let global = self.settings.global_play_mode;
        let sounds = self.library.all().iter().filter(|s| s.has_hotkey()).map(|s| {
            let binding = SoundBinding {
                sound_id: s.id.clone(),
                name: s.name.clone(),
                volume: s.volume,
                mode: s.effective_mode(global),
            };
            (s.hotkey_key_code, s.hotkey_modifiers, binding)
        });
        hotkeys::set_bindings(sounds, Some((self.settings.stop_all_key_code, self.settings.stop_all_modifiers)));
    }

    fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.dialog_first_frame = true;
    }

    fn message(&mut self, title: &str, text: impl Into<String>) {
        self.open_dialog(Dialog::Message { title: title.into(), text: text.into() });
    }

    fn effective_mode(&self, id: &str) -> PlayMode {
        self.library.get(id).map_or(self.settings.global_play_mode, |s| s.effective_mode(self.settings.global_play_mode))
    }

    // ── Ajout de sons ───────────────────────────────────────────────────────

    fn add_sounds(&mut self, paths: impl IntoIterator<Item = PathBuf>, folder: &str) {
        let mut added = 0;
        for path in paths.into_iter().filter(|p| decoder::is_audio_file(p)) {
            let mut sound = Sound::new(path);
            sound.category = folder.trim().to_string();
            let _ = self.load_tx.send((sound.id.clone(), sound.path.clone()));
            self.library.add(sound);
            added += 1;
        }
        if added > 0 {
            self.persist();
        }
    }

    /// Ouvre le sélecteur de fichiers ; les sons choisis sont ajoutés à `folder`.
    #[cfg(not(target_os = "linux"))]
    fn pick_files(&mut self, title: &str, folder: &str) {
        let files = rfd::FileDialog::new()
            .set_title(title)
            .add_filter(AUDIO_FILTER, &decoder::AUDIO_EXTENSIONS)
            .pick_files()
            .unwrap_or_default();
        self.add_sounds(files, folder);
    }

    /// Sous Linux : portail XDG FileChooser (dialogue natif de KDE), sans bloquer la fenêtre.
    /// Le résultat arrive par `picked_rx`.
    #[cfg(target_os = "linux")]
    fn pick_files(&mut self, title: &str, folder: &str) {
        let tx = self.picked_tx.clone();
        let ctx = self.ctx.clone();
        let (title, folder) = (title.to_string(), folder.to_string());
        crate::runtime::get().spawn(async move {
            let result = portal_pick_files(&title).await;
            let _ = tx.send((result, folder));
            ctx.request_repaint();
        });
    }

    #[cfg(target_os = "linux")]
    fn poll_picked(&mut self) {
        while let Ok((result, folder)) = self.picked_rx.try_recv() {
            match result {
                Ok(files) => self.add_sounds(files, &folder),
                Err(e) => {
                    crate::applog::write(&format!("Sélecteur de fichiers (portail XDG) : {e}"));
                    self.message(
                        "Sélecteur de fichiers",
                        format!(
                            "Impossible d'ouvrir le sélecteur de fichiers :\n{e}\n\n\
                             Vérifiez que xdg-desktop-portal-kde est installé."
                        ),
                    );
                }
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn poll_picked(&mut self) {}

    fn poll_loads(&mut self) {
        while let Ok((id, result)) = self.load_rx.try_recv() {
            let Some(sound) = self.library.get_mut(&id) else { continue };
            match result {
                Ok(duration) => sound.duration_ms = duration,
                Err(e) => {
                    let file = sound.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                    crate::applog::write(&format!("Erreur de chargement [{file}] : {e}"));
                    self.message("Erreur de chargement", format!("Impossible de charger le fichier audio :\n{file}\n\n{e}"));
                }
            }
        }
    }

    // ── Glisser-déposer ─────────────────────────────────────────────────────

    fn folder_at(&self, pos: Option<Pos2>) -> String {
        let Some(pos) = pos else { return String::new() };
        self.drop_targets
            .iter()
            .find_map(|(r, t)| match t {
                DropTarget::Folder(cat) if r.contains(pos) => Some(cat.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Fichiers déposés depuis l'explorateur : ajoutés au dossier visé.
    fn handle_os_drops(&mut self, ctx: &egui::Context) {
        let (files, pos) = ctx.input(|i| {
            (i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect::<Vec<_>>(), i.pointer.latest_pos())
        });
        if !files.is_empty() {
            let folder = self.folder_at(pos);
            self.add_sounds(files, &folder);
        }
    }

    fn drop_sound(&mut self, id: &str, pos: Pos2) {
        let target = self
            .drop_targets
            .iter()
            .find(|(r, t)| r.contains(pos) && matches!(t, DropTarget::Sound(t) if t != id))
            .or_else(|| self.drop_targets.iter().find(|(r, t)| r.contains(pos) && matches!(t, DropTarget::Folder(_))));
        match target {
            Some((_, DropTarget::Sound(target))) => {
                let target = target.clone();
                let category = self.library.get(&target).map(|s| s.category.clone()).unwrap_or_default();
                if let Some(s) = self.library.get_mut(id) {
                    s.category = category;
                }
                self.library.move_before(id, &target);
            }
            Some((_, DropTarget::Folder(category))) => {
                let category = category.clone();
                if let Some(s) = self.library.get_mut(id) {
                    s.category = category;
                }
                self.library.move_to_end(id);
            }
            None => return,
        }
        self.persist();
    }

    /// Fin d'appui souris : relâchement (mode Maintien) ou dépôt d'un bouton déplacé.
    fn finish_pointer(&mut self, ctx: &egui::Context) {
        let Some(id) = self.pressed.clone() else { return };
        let (down, origin, pos) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.press_origin(), i.pointer.latest_pos()));

        if !self.dragging {
            if let (Some(o), Some(p)) = (origin, pos) {
                if o.distance(p) > DRAG_THRESHOLD {
                    self.dragging = true;
                    self.engine.stop(&id);
                }
            }
        }

        if self.dragging {
            if let (Some(p), Some(sound)) = (pos, self.library.get(&id)) {
                let name = sound.name.clone();
                egui::Area::new(egui::Id::new("drag_ghost"))
                    .fixed_pos(p + vec2(12.0, 12.0))
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .show(ctx, |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(name));
                    });
            }
        }

        if !down {
            if self.dragging {
                if let Some(p) = pos {
                    self.drop_sound(&id, p);
                }
            } else {
                let mode = self.effective_mode(&id);
                self.engine.release(&id, mode);
            }
            self.pressed = None;
            self.dragging = false;
        }
    }

    /// Sous Linux, aucune lecture globale du clavier : pendant le choix d'un raccourci, la touche
    /// est lue dans la fenêtre.
    fn feed_capture(&mut self, ctx: &egui::Context) {
        if !hotkeys::CAPTURE_FROM_UI || !hotkeys::is_capturing() {
            return;
        }
        let pressed = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } => {
                    hotkeys::keys::vk_from_egui(*key).map(|vk| (vk, hotkeys::keys::mods_from_egui(*modifiers)))
                }
                _ => None,
            })
        });
        if let Some((vk, mods)) = pressed {
            hotkeys::capture_key(vk, mods);
        }
    }

    // ── Affichage ───────────────────────────────────────────────────────────

    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.applied_dark != Some(self.settings.dark_theme) {
            self.applied_dark = Some(self.settings.dark_theme);
            ctx.set_theme(if self.settings.dark_theme { egui::Theme::Dark } else { egui::Theme::Light });
        }
    }

    fn track_window(&mut self, ctx: &egui::Context) {
        let size = ctx.input(|i| {
            let vp = i.viewport();
            if vp.maximized == Some(true) || vp.minimized == Some(true) { None } else { vp.inner_rect.map(|r| r.size()) }
        });
        if let Some(s) = size {
            self.settings.window_width = s.x.round() as u32;
            self.settings.window_height = s.y.round() as u32;
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Rechercher un son...").desired_width(190.0));
            if ui.button("⏹ Stop All").clicked() {
                self.engine.stop_all();
            }
            if ui.button("+ Ajouter son...").clicked() {
                self.pick_files("Ajouter des sons", "");
            }
            if ui.button("🗀 Nouveau dossier").clicked() {
                self.open_dialog(Dialog::NewFolder { name: String::new() });
            }
            ui.label("Mode :");
            let mut mode = self.settings.global_play_mode;
            egui::ComboBox::from_id_salt("global_mode").width(110.0).selected_text(mode.label()).show_ui(ui, |ui| {
                for m in PlayMode::ALL {
                    ui.selectable_value(&mut mode, m, m.label());
                }
            });
            if mode != self.settings.global_play_mode {
                self.settings.global_play_mode = mode;
                self.persist();
            }
            ui.label("Micro :");
            let mut content = self.settings.mic_content;
            let combo = egui::ComboBox::from_id_salt("mic_content").width(120.0).selected_text(content.label()).show_ui(ui, |ui| {
                for c in MicContent::ALL {
                    ui.selectable_value(&mut content, c, c.label());
                }
            });
            combo.response.on_hover_text(if self.injection.is_some() {
                "Ce que reçoit le micro virtuel (Discord)"
            } else {
                "Ce que reçoit le micro virtuel (Discord) — l'injection micro est désactivée dans les paramètres"
            });
            if content != self.settings.mic_content {
                self.settings.mic_content = content;
                self.engine.set_mic_content(content);
                self.persist();
            }
            if ui.button("⚙ Paramètres").clicked() {
                self.open_settings();
            }
        });
    }

    fn grid(&mut self, ui: &mut Ui) {
        if self.library.all().is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(HINT).weak()));
        }
        for (category, ids) in self.library.grouped(&self.filter) {
            let header = (!category.is_empty()).then(|| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(128, 140, 200, 40))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(128, 140, 200, 60)))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(format!("🗀  {category}")).strong());
                    })
                    .response
                    .rect
            });
            ui.add_space(4.0);
            let row = ui
                .horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for id in &ids {
                        self.sound_button(ui, id);
                    }
                })
                .response
                .rect;
            let area = header.map_or(row, |h| h.union(row));
            self.drop_targets.push((area, DropTarget::Folder(category)));
            ui.add_space(10.0);
        }
    }

    fn sound_button(&mut self, ui: &mut Ui, id: &str) {
        let Some(sound) = self.library.get(id) else { return };
        let name = sound.name.clone();
        let hotkey = sound.hotkey_label.clone();
        let duration = sound.duration_ms;
        let volume = sound.volume;
        let mode = sound.effective_mode(self.settings.global_play_mode);

        let (rect, resp) = ui.allocate_exact_size(BUTTON_SIZE, Sense::click_and_drag());
        self.drop_targets.push((rect, DropTarget::Sound(id.to_string())));

        let is_pressed = self.pressed.as_deref() == Some(id);
        if ui.is_rect_visible(rect) {
            let fill = if is_pressed && !self.dragging {
                COLOR_FLASH
            } else if self.engine.is_playing(id) {
                COLOR_PLAYING
            } else {
                COLOR_DEFAULT
            };
            let drop_hover = self.dragging && !is_pressed && ui.rect_contains_pointer(rect);
            let stroke = if drop_hover { Stroke::new(2.0_f32, COLOR_DROP) } else { Stroke::new(1.0_f32, COLOR_BORDER) };
            let painter = ui.painter();
            painter.rect(rect, 6.0, fill, stroke, StrokeKind::Inside);

            let mut job = LayoutJob::simple(name.clone(), FontId::proportional(13.0), Color32::WHITE, rect.width() - 12.0);
            job.wrap.max_rows = 3;
            job.halign = Align::Center;
            let galley = ui.fonts(|f| f.layout_job(job));
            let text_h = rect.height() - 24.0;
            let top = rect.top() + 6.0 + ((text_h - galley.size().y) / 2.0).max(0.0);
            painter.galley(pos2(rect.center().x, top), galley, Color32::WHITE);
            if !hotkey.is_empty() {
                painter.text(
                    pos2(rect.center().x, rect.bottom() - 6.0),
                    Align2::CENTER_BOTTOM,
                    &hotkey,
                    FontId::proportional(11.0),
                    COLOR_HOTKEY,
                );
            }
        }

        // Le son démarre dès l'appui (pas au relâchement) pour minimiser la latence.
        if self.dialog.is_none()
            && self.pressed.is_none()
            && resp.contains_pointer()
            && ui.input(|i| i.pointer.primary_pressed())
        {
            self.pressed = Some(id.to_string());
            self.dragging = false;
            self.engine.press(id, volume, mode);
        }

        if self.dialog.is_none() {
            resp.context_menu(|ui| self.sound_menu(ui, id));
        }
        if !self.dragging {
            let tip = if duration > 0 { format!("{name} — {:.1} s", duration as f64 / 1000.0) } else { name };
            resp.on_hover_text(tip);
        }
    }

    fn sound_menu(&mut self, ui: &mut Ui, id: &str) {
        let Some(sound) = self.library.get(id).cloned() else { return };
        ui.menu_button("Raccourcis", |ui| {
            if ui.button("Définir raccourci...").clicked() {
                ui.close_menu();
                self.open_hotkey_dialog(&sound);
            }
            if ui.add_enabled(sound.has_hotkey(), egui::Button::new("Supprimer raccourci")).clicked() {
                ui.close_menu();
                self.set_hotkey(id, None);
            }
        });
        if ui.button("Renommer...").clicked() {
            ui.close_menu();
            self.open_dialog(Dialog::Rename { id: id.into(), text: sound.name.clone() });
        }
        if ui.button("Déplacer vers dossier...").clicked() {
            ui.close_menu();
            self.open_move_dialog(&sound);
        }
        let suffix = sound.play_mode.map_or("[global]".to_string(), |m| format!("[{}]", m.label()));
        if ui.button(format!("Mode de lecture... {suffix}")).clicked() {
            ui.close_menu();
            self.open_dialog(Dialog::Mode { id: id.into(), name: sound.name.clone(), choice: sound.play_mode });
        }
        let pct = (sound.volume * 100.0).round() as u32;
        if ui.button(format!("Volume : {pct}%")).clicked() {
            ui.close_menu();
            self.open_dialog(Dialog::Volume { id: id.into(), name: sound.name.clone(), value: pct });
        }
        ui.separator();
        if ui.button(RichText::new("Supprimer").color(Color32::from_rgb(220, 80, 80))).clicked() {
            ui.close_menu();
            self.open_dialog(Dialog::ConfirmDelete { id: id.into(), name: sound.name.clone() });
        }
    }

    fn set_hotkey(&mut self, id: &str, key: Option<(u32, u32)>) {
        let Some(s) = self.library.get_mut(id) else { return };
        match key {
            Some((vk, mods)) => {
                s.hotkey_key_code = vk;
                s.hotkey_modifiers = mods;
                s.hotkey_label = hotkeys::keys::build_label(vk, mods);
            }
            None => {
                s.hotkey_key_code = 0;
                s.hotkey_modifiers = 0;
                s.hotkey_label.clear();
            }
        }
        self.persist();
    }
}

impl eframe::App for SoundboardApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_theme(ctx);
        self.poll_loads();
        self.poll_picked();
        self.handle_os_drops(ctx);
        self.track_window(ctx);
        self.drop_targets.clear();

        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(2.0);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(2.0);
            ui.label(&self.status);
            ui.add_space(2.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.grid(ui));
        });

        self.finish_pointer(ctx);
        self.feed_capture(ctx);
        self.show_dialog(ctx);

        if ctx.input(|i| i.viewport().close_requested()) {
            self.persist();
            // Ferme les sorties (et retire le micro virtuel sous Linux).
            self.engine.shutdown();
        }
        // Rafraîchit la couleur « en cours de lecture » tant qu'un son joue.
        if self.engine.any_playing() || self.pressed.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }
}

fn injection_status(info: &InjectionInfo) -> String {
    format!(
        "Injection micro active — {} ➡ {} (latence ≈ {} ms)",
        info.mic_name, info.virtual_mic, info.estimated_latency_ms
    )
}

/// Windows exige un micro et un câble virtuel choisis ; sous Linux, le micro par défaut convient
/// et le micro virtuel est créé par l'application.
fn injection_configured(s: &AppSettings) -> bool {
    !audio::NEEDS_CABLE || (!s.mic_device_name.is_empty() && !s.virtual_cable_name.is_empty())
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or(s)
}

/// Décode les sons en arrière-plan (plusieurs fichiers en parallèle).
fn spawn_loaders(engine: Arc<AudioEngine>, ctx: egui::Context) -> (Sender<(String, PathBuf)>, Receiver<LoadResult>) {
    let (job_tx, job_rx) = mpsc::channel::<(String, PathBuf)>();
    let (res_tx, res_rx) = mpsc::channel();
    let job_rx = Arc::new(Mutex::new(job_rx));
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    for i in 0..workers {
        let (job_rx, res_tx, engine, ctx) = (job_rx.clone(), res_tx.clone(), engine.clone(), ctx.clone());
        std::thread::Builder::new()
            .name(format!("loader-{i}"))
            .spawn(move || {
                loop {
                    let job = job_rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((id, path)) = job else { break };
                    let result = decoder::decode(&path).map(|pcm| {
                        let duration = pcm.len() as u64 * 1000 / RATE as u64;
                        engine.insert_pcm(&id, pcm);
                        duration
                    });
                    if res_tx.send((id, result)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("création d'un thread de chargement");
    }
    (job_tx, res_rx)
}

/// Résultat du sélecteur de fichiers (Linux) : fichiers choisis et dossier de destination.
#[cfg(target_os = "linux")]
type Picked = (Result<Vec<PathBuf>, String>, String);

#[cfg(target_os = "linux")]
async fn portal_pick_files(title: &str) -> Result<Vec<PathBuf>, String> {
    use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
    use ashpd::desktop::ResponseError;

    // Les motifs du portail sont sensibles à la casse : minuscules et majuscules.
    let filter = decoder::AUDIO_EXTENSIONS.iter().fold(FileFilter::new(AUDIO_FILTER), |f, ext| {
        f.glob(&format!("*.{ext}")).glob(&format!("*.{}", ext.to_uppercase()))
    });
    let request = SelectedFiles::open_file()
        .title(title)
        .multiple(true)
        .modal(true)
        .filter(filter)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    match request.response() {
        Ok(files) => Ok(files.uris().iter().filter_map(|u| u.to_file_path().ok()).collect()),
        // Fenêtre fermée sans choisir de fichier.
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

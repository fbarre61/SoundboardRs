//! Fenêtre principale : barre d'outils, grille de sons groupée par dossier, barre de statut.

mod dialogs;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use eframe::egui::text::LayoutJob;

use crate::audio::{self, AudioEngine, InjectionInfo, RATE, decoder};
use crate::config::{self, Loaded};
use crate::hotkeys::{self, SoundBinding};
use crate::model::{AppSettings, MicContent, PlayMode, Sound, SoundLibrary};
use crate::update::{self, CheckResult};
use dialogs::Dialog;

const ROW_HEIGHT: f32 = 30.0;
const COL_GAP: f32 = 10.0;
const COL_HOTKEY: f32 = 90.0;
const COL_VOLUME: f32 = 150.0;
const COL_MODE: f32 = 100.0;
const COL_RESUME: f32 = 80.0;
const COL_TRIM: f32 = 130.0;
const DRAG_THRESHOLD: f32 = 8.0;
const COLOR_PLAYING: Color32 = Color32::from_rgba_premultiplied(25, 95, 55, 120);
const COLOR_FLASH: Color32 = Color32::from_rgba_premultiplied(45, 80, 135, 140);
const COLOR_DROP: Color32 = Color32::from_rgb(100, 140, 240);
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
    /// Dernier résultat de la recherche de mise à jour.
    update_state: update::State,
    /// Recherche en cours.
    update_rx: Option<Receiver<CheckResult>>,
    /// Prochaine recherche automatique.
    next_update_check: Instant,
    /// Bandeau « nouvelle version » fermé (jusqu'au prochain démarrage).
    update_banner_hidden: bool,
    /// Comment cette copie a été installée (MSI, AppImage, paquet…).
    install_method: update::install::Method,
    /// Téléchargement et installation d'une mise à jour en cours.
    install_job: Option<update::install::Job>,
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
        engine.set_normalize(settings.normalize_sounds);
        engine.set_mic_agc(settings.mic_agc);
        engine.set_mic_volume(settings.mic_volume);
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
                if let Some(notice) = hotkeys::notice() {
                    status = notice.to_string();
                }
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
            update_state: update::State::Idle,
            update_rx: None,
            next_update_check: Instant::now(),
            update_banner_hidden: false,
            install_method: update::install::detect(),
            install_job: None,
            ctx: cc.egui_ctx.clone(),
            #[cfg(target_os = "linux")]
            picked_tx,
            #[cfg(target_os = "linux")]
            picked_rx,
        };
        app.sync_hotkeys();
        update::install::cleanup_previous();
        crate::applog::write(&format!("Version {} — mise à jour : {:?}", update::CURRENT, app.install_method));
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
                opts: s.play_options(global),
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

    // ── Mises à jour ────────────────────────────────────────────────────────

    /// Recherche de mise à jour maintenant (sans effet si une recherche est déjà en cours).
    fn start_update_check(&mut self, ctx: &egui::Context) {
        if self.update_rx.is_none() {
            self.update_rx = Some(update::spawn_check(ctx.clone()));
            self.next_update_check = Instant::now() + update::CHECK_INTERVAL;
        }
    }

    fn poll_update(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.update_rx {
            let result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("recherche interrompue".into())),
            };
            if let Some(result) = result {
                self.update_rx = None;
                // Un échec passager ne masque pas une version déjà trouvée.
                if result.is_ok() || !matches!(self.update_state, update::State::Available(_)) {
                    self.update_state = update::State::from_result(result);
                }
            }
        }
        self.poll_install(ctx);
        if self.settings.check_updates {
            let now = Instant::now();
            if now >= self.next_update_check {
                self.start_update_check(ctx);
            }
            ctx.request_repaint_after(self.next_update_check.saturating_duration_since(now));
        }
    }

    fn start_install(&mut self, ctx: &egui::Context, version: &str) {
        if self.install_job.is_none() && self.install_method.can_install() {
            self.install_job = Some(update::install::spawn(self.install_method.clone(), version.to_string(), ctx.clone()));
        }
    }

    /// Fin du téléchargement : relance programmée puis fermeture, ou message d'erreur.
    fn poll_install(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.install_job else { return };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("installation interrompue".into()),
        };
        self.install_job = None;
        match result.and_then(update::install::Ready::start) {
            // La fermeture sauvegarde la config et retire le micro virtuel ; la nouvelle
            // version démarre ensuite.
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.message("Mise à jour", format!("La mise à jour n'a pas pu être installée :\n{e}")),
        }
    }

    /// Bandeau sous la barre d'outils quand une nouvelle version est publiée.
    fn update_banner(&mut self, ctx: &egui::Context) {
        let update::State::Available(release) = &self.update_state else { return };
        if self.update_banner_hidden {
            return;
        }
        let release = release.clone();
        egui::TopBottomPanel::top("update_banner")
            .frame(egui::Frame::side_top_panel(&ctx.style()).fill(Color32::from_rgba_unmultiplied(60, 120, 220, 45)))
            .show(ctx, |ui| {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("⬆ Nouvelle version {} disponible", release.version)).strong());
                    ui.label(RichText::new(format!("(installée : {})", update::CURRENT)).weak());
                    if let Some(job) = &self.install_job {
                        let fraction = job.progress.fraction();
                        let text = match fraction {
                            Some(f) => format!("Téléchargement… {:.0} %", f * 100.0),
                            None => "Téléchargement…".to_string(),
                        };
                        ui.add(egui::ProgressBar::new(fraction.unwrap_or(0.0)).desired_width(180.0).text(text));
                    } else if self.install_method.can_install() {
                        let tip = match self.install_method {
                            update::install::Method::Pacman => {
                                "Télécharge, vérifie et installe le paquet (mot de passe administrateur), puis relance l'application"
                            }
                            _ => "Télécharge et vérifie la nouvelle version, ferme l'application puis la relance",
                        };
                        if ui.button("Mettre à jour et redémarrer").on_hover_text(tip).clicked() {
                            self.start_install(ctx, &release.version);
                        }
                    }
                    if ui.button("Voir la version").clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(&release.url));
                    }
                    if let update::install::Method::Manual(reason) = &self.install_method {
                        ui.label(RichText::new("ⓘ").weak()).on_hover_text(format!("Mise à jour automatique indisponible : {reason}"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("✕").on_hover_text("Masquer jusqu'au prochain démarrage").clicked() {
                            self.update_banner_hidden = true;
                        }
                    });
                });
                ui.add_space(2.0);
            });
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
        if !hotkeys::capture_from_ui() || !hotkeys::is_capturing() {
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
            return;
        }
        column_headers(ui);
        let searching = !self.filter.trim().is_empty();
        for (category, ids) in self.library.grouped(&self.filter) {
            let mut area = None;
            let mut open = true;
            if !category.is_empty() {
                // Une recherche affiche toujours les résultats, même dans un dossier replié.
                open = searching || !self.settings.collapsed_folders.contains(&category);
                let header = self.folder_header(ui, &category, ids.len(), open, searching);
                area = Some(header);
            }
            if open {
                ui.add_space(2.0);
                let rows = ui
                    .vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (i, id) in ids.iter().enumerate() {
                            self.sound_row(ui, id, i);
                        }
                    })
                    .response
                    .rect;
                area = Some(area.map_or(rows, |h: Rect| h.union(rows)));
            }
            if let Some(area) = area {
                self.drop_targets.push((area, DropTarget::Folder(category)));
            }
            ui.add_space(8.0);
        }
    }

    /// En-tête de dossier : un clic le replie ou le déroule. Retourne sa zone.
    fn folder_header(&mut self, ui: &mut Ui, category: &str, count: usize, open: bool, searching: bool) -> Rect {
        let resp = egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(128, 140, 200, 40))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(128, 140, 200, 60)))
            .inner_margin(Margin::symmetric(10, 6))
            .corner_radius(4.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let arrow = if open { "⏷" } else { "⏵" };
                ui.label(RichText::new(format!("{arrow}  🗀  {category}")).strong());
                ui.label(RichText::new(format!("({count})")).weak());
            })
            .response;
        let resp = ui.interact(resp.rect, ui.id().with(("folder", category)), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() && !searching && self.dialog.is_none() && !self.dragging {
            let folders = &mut self.settings.collapsed_folders;
            if open {
                folders.push(category.to_string());
            } else {
                folders.retain(|f| f != category);
            }
            self.persist();
        }
        resp.rect
    }

    fn sound_row(&mut self, ui: &mut Ui, id: &str, index: usize) {
        let Some(sound) = self.library.get(id).cloned() else { return };
        let global = self.settings.global_play_mode;
        let opts = sound.play_options(global);

        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
        self.drop_targets.push((rect, DropTarget::Sound(id.to_string())));
        if !ui.is_rect_visible(rect) {
            return;
        }

        let is_pressed = self.pressed.as_deref() == Some(id);
        let playing = self.engine.is_playing(id);
        let fill = if is_pressed && !self.dragging {
            COLOR_FLASH
        } else if playing {
            COLOR_PLAYING
        } else if index % 2 == 1 {
            ui.visuals().faint_bg_color
        } else {
            Color32::TRANSPARENT
        };
        let drop_hover = self.dragging && !is_pressed && ui.rect_contains_pointer(rect);
        let stroke = if drop_hover { Stroke::new(2.0_f32, COLOR_DROP) } else { Stroke::NONE };
        ui.painter().rect(rect, 4.0, fill, stroke, StrokeKind::Inside);

        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(6.0, 0.0)))
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        row.spacing_mut().item_spacing.x = COL_GAP;
        if self.dialog.is_some() || self.dragging {
            row.disable();
        }

        // De droite à gauche : début / fin, reprise, mode, volume, raccourci, puis le nom.
        let trim = if sound.is_trimmed() {
            let end = if sound.end_ms == 0 { sound.duration_ms } else { sound.end_ms };
            format!("✂ {} – {}", fmt_seconds(sound.start_ms), fmt_seconds(end))
        } else {
            "Son entier".to_string()
        };
        if row.add_sized([COL_TRIM, 22.0], egui::Button::new(trim)).on_hover_text("Choisir le début et la fin du son").clicked() {
            self.open_playback_dialog(&sound);
        }

        let mut resume = sound.resume;
        let toggle = opts.mode == PlayMode::Toggle;
        let r = row
            .add_enabled_ui(toggle, |ui| ui.add_sized([COL_RESUME, 22.0], egui::Checkbox::without_text(&mut resume)))
            .inner
            .on_hover_text("Mode Bascule : reprendre là où le son s'est arrêté la dernière fois, au lieu du début")
            .on_disabled_hover_text("Disponible uniquement en mode Bascule");
        if r.changed() {
            if let Some(s) = self.library.get_mut(id) {
                s.resume = resume;
            }
            self.persist();
        }

        let mut mode = sound.play_mode;
        let shown = mode.map_or("Global", |m| m.label());
        let combo = egui::ComboBox::from_id_salt(("mode", id)).width(COL_MODE).selected_text(shown).show_ui(&mut row, |ui| {
            ui.selectable_value(&mut mode, None, format!("Global ({})", global.label()));
            for m in PlayMode::ALL {
                ui.selectable_value(&mut mode, Some(m), m.label());
            }
        });
        if mode.is_none() {
            combo.response.on_hover_text(format!("Mode global : {}", global.label()));
        }
        if mode != sound.play_mode {
            if let Some(s) = self.library.get_mut(id) {
                s.play_mode = mode;
            }
            self.persist();
        }

        let mut pct = (sound.volume * 100.0).round() as u32;
        row.spacing_mut().slider_width = COL_VOLUME - 48.0;
        let r = row.add(egui::Slider::new(&mut pct, 0..=100).suffix("%")).on_hover_text("Volume du son");
        if r.changed() {
            let volume = pct as f32 / 100.0;
            if let Some(s) = self.library.get_mut(id) {
                s.volume = volume;
            }
            self.engine.set_volume(id, volume);
        }
        // Sauvegarde à la fin du glissement, pas à chaque image.
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            self.persist();
        }

        let (hotkey, hotkey_color) = if sound.has_hotkey() {
            (sound.hotkey_label.clone(), COLOR_HOTKEY)
        } else {
            ("—".to_string(), row.visuals().weak_text_color())
        };
        let r = row.add_sized([COL_HOTKEY, 22.0], egui::Button::new(RichText::new(hotkey).color(hotkey_color)).frame(false));
        if r.on_hover_text("Cliquer pour définir le raccourci").clicked() {
            self.open_hotkey_dialog(&sound);
        }

        // Zone du nom : l'appui joue le son, le glissement déplace la ligne.
        let name_rect = row.available_rect_before_wrap();
        let resp = ui.interact(name_rect, ui.id().with(("sound", id)), Sense::click_and_drag());
        let text_color = ui.visuals().strong_text_color();
        let icon = if playing && opts.mode != PlayMode::Add { "⏹" } else { "▶" };
        let painter = ui.painter_at(name_rect);
        painter.text(
            pos2(name_rect.left() + 10.0, name_rect.center().y),
            Align2::CENTER_CENTER,
            icon,
            FontId::proportional(14.0),
            if playing { text_color } else { ui.visuals().weak_text_color() },
        );
        let mut job = LayoutJob::simple_singleline(sound.name.clone(), FontId::proportional(14.0), text_color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((name_rect.width() - 28.0).max(10.0));
        let galley = ui.fonts(|f| f.layout_job(job));
        painter.galley(pos2(name_rect.left() + 24.0, name_rect.center().y - galley.size().y / 2.0), galley, text_color);

        // Le son démarre dès l'appui (pas au relâchement) pour minimiser la latence.
        if self.dialog.is_none()
            && self.pressed.is_none()
            && resp.contains_pointer()
            && ui.input(|i| i.pointer.primary_pressed())
        {
            self.pressed = Some(id.to_string());
            self.dragging = false;
            self.engine.press(id, &opts);
        }
        if self.dialog.is_none() {
            resp.context_menu(|ui| self.sound_menu(ui, id));
        }
        if !self.dragging {
            let mut tip = sound.name.clone();
            if sound.duration_ms > 0 {
                tip += &format!(" — {}", fmt_seconds(sound.duration_ms));
            }
            resp.on_hover_text(tip + "\nClic : jouer · Glisser : déplacer · Clic droit : options");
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
        if ui.button("Début et fin...").clicked() {
            ui.close_menu();
            self.open_playback_dialog(&sound);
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
        self.poll_update(ctx);
        self.handle_os_drops(ctx);
        self.track_window(ctx);
        self.drop_targets.clear();

        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(2.0);
        });
        self.update_banner(ctx);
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

/// Titres des colonnes, alignés sur les lignes de sons.
fn column_headers(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 0.0))).layout(egui::Layout::right_to_left(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = COL_GAP;
    // Largeur réelle d'une liste déroulante : contenu + flèche.
    let mode_width = COL_MODE + row.spacing().icon_width + row.spacing().icon_spacing + 2.0 * row.spacing().button_padding.x;
    for (title, width) in [
        ("Début / fin", COL_TRIM),
        ("Reprise", COL_RESUME),
        ("Mode", mode_width),
        ("Volume", COL_VOLUME),
        ("Raccourci", COL_HOTKEY),
    ] {
        row.add_sized([width, 18.0], egui::Label::new(RichText::new(title).small().weak()));
    }
    row.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
        ui.add_space(24.0);
        ui.label(RichText::new("Son").small().weak());
    });
}

/// « 1,25 s » (virgule décimale française).
fn fmt_seconds(ms: u64) -> String {
    format!("{:.2} s", ms as f64 / 1000.0).replace('.', ",")
}

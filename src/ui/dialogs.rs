//! Fenêtres modales : saisie, choix, volume, confirmation, capture de raccourci et paramètres.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Key, Rect, RichText, Sense, Stroke, Ui, pos2};

use super::{SoundboardApp, first_line, injection_status};
use crate::audio::{self, DeviceInfo, DeviceLists};
use crate::hotkeys::{self, keys};
use crate::model::{MIC_GAIN_REF, PlayOptions, Sound};
use crate::update;

const ACCENT: Color32 = Color32::from_rgb(30, 144, 255);

const NO_FOLDER: &str = "(Sans dossier)";
const NEW_FOLDER: &str = "+ Nouveau dossier...";
const DEFAULT_OUTPUT: &str = "(Sortie par défaut du système)";
const DEFAULT_MIC: &str = "(Micro par défaut du système)";

pub enum Dialog {
    Message { title: String, text: String },
    Rename { id: String, text: String },
    NewFolder { name: String },
    MoveFolder { id: String, name: String, folders: Vec<String>, choice: String, new_name: String },
    Playback(Box<PlaybackDraft>),
    ConfirmDelete { id: String, name: String },
    Hotkey { id: String, name: String, rx: Option<Receiver<(u32, u32)>>, captured: Option<(u32, u32, Instant)> },
    Settings(Box<SettingsDraft>),
}

pub struct SettingsDraft {
    devices: DeviceLists,
    mic: String,
    cable: String,
    /// Vide = sortie Windows par défaut.
    output: String,
    inject: bool,
    stop_key: u32,
    stop_mods: u32,
    capture: Option<Receiver<(u32, u32)>>,
    injection_pct: f32,
    local_pct: f32,
    latency: u32,
    dark: bool,
    check_updates: bool,
    normalize: bool,
    agc: bool,
    mic_pct: f32,
    mic_on_open: f32,
    gain_on_open: f32,
    local_on_open: f32,
}

/// Réglages de lecture d'un son en cours d'édition.
pub struct PlaybackDraft {
    id: String,
    name: String,
    start_ms: u64,
    /// Toujours une vraie position ici (la durée quand le son va jusqu'au bout).
    end_ms: u64,
    duration_ms: u64,
    /// Forme d'onde (`None` : son pas encore chargé).
    peaks: Option<Vec<f32>>,
    /// Poignée déplacée à la souris sur la forme d'onde.
    grab: Option<Handle>,
    /// Vrai si l'écoute a été lancée depuis cette fenêtre.
    previewing: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Handle {
    Start,
    End,
}

const WAVE_SIZE: egui::Vec2 = egui::vec2(380.0, 72.0);
/// Écart minimal entre début et fin.
const MIN_SPAN_MS: u64 = 10;

/// Identifiant du premier périphérique dont l'identifiant ou le libellé contient `saved`
/// (insensible à la casse), sinon vide.
fn match_device(options: &[DeviceInfo], saved: &str) -> String {
    let s = saved.trim().to_lowercase();
    if s.is_empty() {
        return String::new();
    }
    options
        .iter()
        .find(|o| o.id.to_lowercase() == s)
        .or_else(|| options.iter().find(|o| o.id.to_lowercase().contains(&s) || o.label.to_lowercase().contains(&s)))
        .map(|o| o.id.clone())
        .unwrap_or_default()
}

fn modal(ctx: &egui::Context, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Window::new(title)
        .id(egui::Id::new("modal"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, add);
}

/// Boutons OK / Annuler, avec Entrée et Échap.
fn ok_cancel(ui: &mut Ui) -> (bool, bool) {
    ui.add_space(12.0);
    let (mut ok, mut cancel) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
    ui.horizontal(|ui| {
        ok |= ui.add(egui::Button::new("OK").min_size(egui::vec2(80.0, 0.0))).clicked();
        cancel |= ui.add(egui::Button::new("Annuler").min_size(egui::vec2(80.0, 0.0))).clicked();
    });
    (ok, cancel)
}

fn text_field(ui: &mut Ui, text: &mut String, first: bool) {
    let r = ui.add(egui::TextEdit::singleline(text).desired_width(280.0));
    if first {
        r.request_focus();
    }
}

/// Liste déroulante de périphériques : affiche le libellé, enregistre l'identifiant.
fn device_combo(ui: &mut Ui, id: &str, value: &mut String, options: &[DeviceInfo], default_label: Option<&str>) {
    let shown = if value.is_empty() {
        default_label.unwrap_or("(aucun)").to_string()
    } else {
        options.iter().find(|o| o.id == *value).map_or_else(|| value.clone(), |o| o.label.clone())
    };
    egui::ComboBox::from_id_salt(id).width(320.0).selected_text(shown).show_ui(ui, |ui| {
        if let Some(d) = default_label {
            ui.selectable_value(value, String::new(), d);
        }
        for o in options {
            ui.selectable_value(value, o.id.clone(), &o.label);
        }
    });
}

impl SoundboardApp {
    pub(super) fn open_hotkey_dialog(&mut self, sound: &Sound) {
        let rx = hotkeys::begin_capture();
        self.open_dialog(Dialog::Hotkey { id: sound.id.clone(), name: sound.name.clone(), rx, captured: None });
    }

    pub(super) fn open_move_dialog(&mut self, sound: &Sound) {
        let choice = if sound.category.trim().is_empty() { NO_FOLDER.to_string() } else { sound.category.trim().to_string() };
        self.open_dialog(Dialog::MoveFolder {
            id: sound.id.clone(),
            name: sound.name.clone(),
            folders: self.library.folder_names(),
            choice,
            new_name: String::new(),
        });
    }

    pub(super) fn open_playback_dialog(&mut self, sound: &Sound) {
        let duration_ms = sound.duration_ms;
        let end_ms = if sound.end_ms == 0 || sound.end_ms > duration_ms { duration_ms } else { sound.end_ms };
        let draft = PlaybackDraft {
            id: sound.id.clone(),
            name: sound.name.clone(),
            start_ms: sound.start_ms.min(end_ms.saturating_sub(MIN_SPAN_MS)),
            end_ms,
            duration_ms,
            peaks: self.engine.peaks(&sound.id, WAVE_SIZE.x as usize / 2),
            grab: None,
            previewing: false,
        };
        self.open_dialog(Dialog::Playback(Box::new(draft)));
    }

    /// Retourne true quand la fenêtre doit se fermer.
    fn playback_ui(&mut self, ui: &mut Ui, d: &mut PlaybackDraft) -> bool {
        ui.label("Faites glisser les barres pour choisir la partie du son à jouer.");
        ui.add_space(6.0);
        let ready = d.duration_ms > 0 && d.peaks.is_some();
        if ready {
            self.trim_ui(ui, d);
        } else {
            ui.label(RichText::new("Son en cours de chargement ou illisible.").weak());
        }

        let (ok, cancel) = ok_cancel(ui);
        if ok && ready {
            if let Some(s) = self.library.get_mut(&d.id) {
                s.start_ms = d.start_ms;
                s.end_ms = if d.end_ms >= d.duration_ms { 0 } else { d.end_ms };
            }
            self.persist();
        }
        if (ok || cancel) && d.previewing {
            self.engine.stop(&d.id);
        }
        ok || cancel
    }

    fn trim_ui(&mut self, ui: &mut Ui, d: &mut PlaybackDraft) {
        let (rect, resp) = ui.allocate_exact_size(WAVE_SIZE, Sense::click_and_drag());
        let dur = d.duration_ms as f32;
        let x_of = |ms: u64| rect.left() + rect.width() * (ms as f32 / dur);
        let ms_of = |x: f32| (((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * dur).round() as u64;

        // Poignée la plus proche au clic, puis suivie pendant le glissement.
        if let Some(p) = resp.interact_pointer_pos() {
            if resp.drag_started() || resp.clicked() || d.grab.is_none() {
                let nearer_start = (p.x - x_of(d.start_ms)).abs() <= (p.x - x_of(d.end_ms)).abs();
                d.grab = Some(if nearer_start { Handle::Start } else { Handle::End });
            }
            let ms = ms_of(p.x);
            match d.grab {
                Some(Handle::Start) => d.start_ms = ms.min(d.end_ms.saturating_sub(MIN_SPAN_MS)),
                Some(Handle::End) => d.end_ms = ms.max(d.start_ms + MIN_SPAN_MS).min(d.duration_ms),
                None => {}
            }
        }
        if !resp.is_pointer_button_down_on() {
            d.grab = None;
        }

        let visuals = ui.visuals();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, visuals.extreme_bg_color);
        let (sel_l, sel_r) = (x_of(d.start_ms), x_of(d.end_ms));
        painter.rect_filled(Rect::from_x_y_ranges(sel_l..=sel_r, rect.y_range()), 0.0, ACCENT.gamma_multiply(0.18));
        if let Some(peaks) = &d.peaks {
            let bar_w = rect.width() / peaks.len() as f32;
            let mid = rect.center().y;
            for (i, &p) in peaks.iter().enumerate() {
                let x = rect.left() + (i as f32 + 0.5) * bar_w;
                let h = (p.min(1.0) * rect.height() * 0.45).max(0.5);
                let color = if (sel_l..=sel_r).contains(&x) { ACCENT } else { visuals.weak_text_color().gamma_multiply(0.5) };
                painter.line_segment([pos2(x, mid - h), pos2(x, mid + h)], Stroke::new(bar_w.max(1.0) * 0.7, color));
            }
        }
        for x in [sel_l, sel_r] {
            painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(2.0_f32, visuals.strong_text_color()));
        }
        let hover = resp.hovered() || d.grab.is_some();
        resp.on_hover_cursor(if hover { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::Default });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let max_s = d.duration_ms as f64 / 1000.0;
            let span = MIN_SPAN_MS as f64 / 1000.0;
            let mut start = d.start_ms as f64 / 1000.0;
            let mut end = d.end_ms as f64 / 1000.0;
            ui.label("Début :");
            if ui.add(seconds(&mut start, 0.0..=(end - span).max(0.0))).changed() {
                d.start_ms = (start * 1000.0).round() as u64;
            }
            ui.label("Fin :");
            if ui.add(seconds(&mut end, (start + span).min(max_s)..=max_s)).changed() {
                d.end_ms = (end * 1000.0).round() as u64;
            }
            ui.label(RichText::new(format!("/ {max_s:.2} s")).weak());
        });
        ui.horizontal(|ui| {
            let playing = d.previewing && self.engine.is_playing(&d.id);
            if ui.button(if playing { "⏹ Arrêter" } else { "▶ Écouter" }).clicked() {
                if playing {
                    self.engine.stop(&d.id);
                } else {
                    let opts = PlayOptions { start_ms: d.start_ms, end_ms: d.end_ms, ..self.preview_options(&d.id) };
                    self.engine.preview(&d.id, &opts);
                    d.previewing = true;
                }
            }
            if ui.button("Réinitialiser").clicked() {
                d.start_ms = 0;
                d.end_ms = d.duration_ms;
            }
        });
        if d.previewing {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
    }

    fn preview_options(&self, id: &str) -> PlayOptions {
        self.library.get(id).map(|s| s.play_options(self.settings.global_play_mode)).unwrap_or_default()
    }

    pub(super) fn open_settings(&mut self) {
        let s = &self.settings;
        let devices = self.engine.list_devices();
        let draft = SettingsDraft {
            mic: match_device(&devices.inputs, &s.mic_device_name),
            cable: match_device(&devices.outputs, &s.virtual_cable_name),
            output: match_device(&devices.outputs, &s.output_device_name),
            devices,
            inject: self.injection.is_some(),
            stop_key: s.stop_all_key_code,
            stop_mods: s.stop_all_modifiers,
            capture: None,
            injection_pct: (s.injection_sound_gain * 100.0).round(),
            local_pct: (s.master_volume * 100.0).round(),
            latency: s.latency_ms.clamp(5, 100),
            dark: s.dark_theme,
            check_updates: s.check_updates,
            normalize: s.normalize_sounds,
            agc: s.mic_agc,
            mic_pct: (s.mic_volume / MIC_GAIN_REF * 100.0).round(),
            mic_on_open: s.mic_volume,
            gain_on_open: s.injection_sound_gain,
            local_on_open: s.master_volume,
        };
        self.open_dialog(Dialog::Settings(Box::new(draft)));
    }

    pub(super) fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let first = std::mem::take(&mut self.dialog_first_frame);
        let keep = self.render(ctx, &mut dialog, first);
        // Une action peut avoir ouvert une autre fenêtre (ex. message après les paramètres).
        if keep && self.dialog.is_none() {
            self.dialog = Some(dialog);
        }
    }

    /// Affiche la fenêtre ; retourne false quand elle doit se fermer.
    fn render(&mut self, ctx: &egui::Context, dialog: &mut Dialog, first: bool) -> bool {
        let mut close = false;
        match dialog {
            Dialog::Message { title, text } => modal(ctx, title, |ui| {
                ui.label(text.as_str());
                ui.add_space(12.0);
                let enter = ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape));
                close = ui.add(egui::Button::new("OK").min_size(egui::vec2(80.0, 0.0))).clicked() || enter;
            }),

            Dialog::Rename { id, text } => modal(ctx, "Renommer", |ui| {
                ui.label("Nouveau nom :");
                text_field(ui, text, first);
                let (ok, cancel) = ok_cancel(ui);
                if ok && !text.trim().is_empty() {
                    if let Some(s) = self.library.get_mut(id) {
                        s.name = text.trim().to_string();
                    }
                    self.persist();
                }
                close = ok || cancel;
            }),

            Dialog::NewFolder { name } => modal(ctx, "Nouveau dossier", |ui| {
                ui.label("Nom du dossier :");
                text_field(ui, name, first);
                let (ok, cancel) = ok_cancel(ui);
                if ok && !name.trim().is_empty() {
                    let folder = name.trim().to_string();
                    self.pick_files(&format!("Ajouter des sons dans \"{folder}\""), &folder);
                }
                close = ok || cancel;
            }),

            Dialog::MoveFolder { id, name, folders, choice, new_name } => {
                modal(ctx, "Déplacer vers un dossier", |ui| {
                    ui.label(format!("Déplacer \"{name}\" vers :"));
                    egui::ComboBox::from_id_salt("move_folder").width(280.0).selected_text(choice.as_str()).show_ui(ui, |ui| {
                        ui.selectable_value(choice, NO_FOLDER.to_string(), NO_FOLDER);
                        for f in folders.iter() {
                            ui.selectable_value(choice, f.clone(), f);
                        }
                        ui.selectable_value(choice, NEW_FOLDER.to_string(), NEW_FOLDER);
                    });
                    if choice == NEW_FOLDER {
                        ui.label("Nom du nouveau dossier :");
                        text_field(ui, new_name, false);
                    }
                    let (ok, cancel) = ok_cancel(ui);
                    if ok {
                        let category = match choice.as_str() {
                            NO_FOLDER => Some(String::new()),
                            NEW_FOLDER => Some(new_name.trim().to_string()).filter(|n| !n.is_empty()),
                            other => Some(other.to_string()),
                        };
                        if let (Some(category), Some(s)) = (category, self.library.get_mut(id)) {
                            s.category = category;
                            self.persist();
                        }
                    }
                    close = ok || cancel;
                })
            }

            Dialog::Playback(d) => modal(ctx, &format!("Début et fin — {}", d.name), |ui| {
                close = self.playback_ui(ui, d);
            }),

            Dialog::ConfirmDelete { id, name } => modal(ctx, "Confirmer la suppression", |ui| {
                ui.label(format!("Supprimer \"{name}\" ?"));
                ui.add_space(12.0);
                let esc = ui.input(|i| i.key_pressed(Key::Escape));
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new("Oui").min_size(egui::vec2(80.0, 0.0))).clicked() {
                        self.engine.unload(id);
                        self.library.remove(id);
                        self.persist();
                        close = true;
                    }
                    close |= ui.add(egui::Button::new("Non").min_size(egui::vec2(80.0, 0.0))).clicked() || esc;
                });
            }),

            Dialog::Hotkey { id, name, rx, captured } => {
                if let Some(key) = rx.as_ref().and_then(|r| r.try_recv().ok()) {
                    *captured = Some((key.0, key.1, Instant::now()));
                }
                modal(ctx, &format!("Assigner raccourci — {name}"), |ui| {
                    ui.set_min_width(300.0);
                    ui.vertical_centered(|ui| {
                        if rx.is_none() {
                            ui.label("Raccourcis globaux indisponibles (hook clavier non installé).");
                        } else {
                            ui.label("Appuyez sur la touche à assigner...");
                        }
                        ui.add_space(10.0);
                        let label = captured.map_or(" ".to_string(), |(vk, m, _)| keys::build_label(vk, m));
                        ui.label(RichText::new(label).size(18.0).strong().color(egui::Color32::from_rgb(30, 144, 255)));
                        ui.add_space(10.0);
                        if ui.add(egui::Button::new("Annuler").min_size(egui::vec2(80.0, 0.0))).clicked() {
                            hotkeys::cancel_capture();
                            close = true;
                        }
                    });
                });
                // Courte pause visuelle puis application.
                if let Some((vk, mods, at)) = *captured {
                    if at.elapsed() >= Duration::from_millis(400) {
                        self.set_hotkey(id, Some((vk, mods)));
                        close = true;
                    } else {
                        ctx.request_repaint_after(Duration::from_millis(50));
                    }
                }
            }

            Dialog::Settings(draft) => modal(ctx, "Paramètres audio", |ui| {
                close = self.settings_ui(ui, draft);
            }),
        }
        !close
    }

    /// Retourne true quand la fenêtre doit se fermer.
    fn settings_ui(&mut self, ui: &mut Ui, d: &mut SettingsDraft) -> bool {
        // Lu avant la capture : Échap peut être la touche choisie, pas une demande de fermeture.
        let esc = d.capture.is_none() && ui.input(|i| i.key_pressed(Key::Escape));
        if let Some(key) = d.capture.as_ref().and_then(|r| r.try_recv().ok()) {
            (d.stop_key, d.stop_mods) = key;
            d.capture = None;
        }

        egui::Grid::new("settings_grid").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
            ui.label("Microphone réel :");
            let default_mic = (!audio::NEEDS_CABLE).then_some(DEFAULT_MIC);
            device_combo(ui, "mic", &mut d.mic, &d.devices.inputs, default_mic);
            ui.end_row();

            if audio::NEEDS_CABLE {
                ui.label("Câble virtuel (sortie) :");
                device_combo(ui, "cable", &mut d.cable, &d.devices.outputs, None);
                ui.end_row();
            }

            ui.label("Sortie casque :");
            device_combo(ui, "output", &mut d.output, &d.devices.outputs, Some(DEFAULT_OUTPUT));
            ui.end_row();

            ui.label("Injection Discord :");
            ui.vertical(|ui| {
                ui.checkbox(&mut d.inject, "Activer l'injection micro");
                let help = if audio::NEEDS_CABLE {
                    "Installez VB-CABLE, puis sélectionnez « CABLE Input » comme câble virtuel."
                } else {
                    "Crée un micro virtuel « Soundboard Micro » (votre voix + les sons) à choisir dans Discord."
                };
                ui.label(RichText::new(help).weak().small());
            });
            ui.end_row();

            ui.label("Raccourci Stop All :");
            ui.horizontal(|ui| {
                let label = if d.capture.is_some() {
                    "Appuyez sur une touche...".to_string()
                } else if d.stop_key == 0 {
                    "Aucun".to_string()
                } else {
                    keys::build_label(d.stop_key, d.stop_mods)
                };
                ui.add_sized([150.0, 20.0], egui::Label::new(RichText::new(label).strong().color(egui::Color32::from_rgb(30, 144, 255))));
                if ui.add_enabled(self.hotkeys_ok, egui::Button::new("Capturer")).clicked() {
                    d.capture = hotkeys::begin_capture();
                }
                if ui.button("Effacer").clicked() {
                    hotkeys::cancel_capture();
                    d.capture = None;
                    (d.stop_key, d.stop_mods) = (0, 0);
                }
            });
            ui.end_row();

            ui.label("Volume sons (sortie micro) :");
            if ui.add(egui::Slider::new(&mut d.injection_pct, 0.0..=200.0).step_by(1.0).suffix("%")).changed() {
                self.engine.set_injection_gain(d.injection_pct / 100.0);
            }
            ui.end_row();

            ui.label("Volume du microphone :");
            if ui.add(egui::Slider::new(&mut d.mic_pct, 0.0..=200.0).step_by(1.0).suffix("%")).changed() {
                self.engine.set_mic_volume(d.mic_pct / 100.0 * MIC_GAIN_REF);
            }
            ui.end_row();

            ui.label("Volume sons (sortie casque) :");
            if ui.add(egui::Slider::new(&mut d.local_pct, 0.0..=100.0).step_by(1.0).suffix("%")).changed() {
                self.engine.set_master_volume(d.local_pct / 100.0);
            }
            ui.end_row();

            ui.label("Tampon audio (latence) :");
            ui.vertical(|ui| {
                ui.add(egui::Slider::new(&mut d.latency, 5..=100).step_by(5.0).suffix(" ms"));
                ui.label(
                    RichText::new("Plus petit = voix plus réactive, mais risque de craquements.\nSi le son grésille, augmentez la valeur.")
                        .weak()
                        .small(),
                );
            });
            ui.end_row();
        });

        ui.add_space(8.0);
        ui.checkbox(&mut d.dark, "Thème sombre");
        ui.checkbox(&mut d.normalize, "Normaliser le volume des sons")
            .on_hover_text("Ramène chaque son au même niveau perçu (sans modifier le fichier).");
        ui.checkbox(&mut d.agc, "Contrôle automatique du gain du micro")
            .on_hover_text("Stabilise le niveau de votre voix dans le micro virtuel.");

        ui.add_space(8.0);
        ui.separator();
        self.update_section(ui, d);

        ui.add_space(12.0);
        let (mut ok, mut cancel) = (false, esc);
        ui.horizontal(|ui| {
            ok = ui.add(egui::Button::new("OK").min_size(egui::vec2(80.0, 0.0))).clicked();
            cancel |= ui.add(egui::Button::new("Annuler").min_size(egui::vec2(80.0, 0.0))).clicked();
        });

        if cancel {
            // Annule l'aperçu en direct.
            hotkeys::cancel_capture();
            self.engine.set_injection_gain(d.gain_on_open);
            self.engine.set_master_volume(d.local_on_open);
            self.engine.set_mic_volume(d.mic_on_open);
            return true;
        }
        if ok {
            hotkeys::cancel_capture();
            self.apply_settings(d);
            return true;
        }
        false
    }

    /// Version installée, recherche automatique et recherche manuelle.
    fn update_section(&mut self, ui: &mut Ui, d: &mut SettingsDraft) {
        ui.horizontal(|ui| {
            ui.label(format!("Version {}", update::CURRENT));
            if ui.add_enabled(self.update_rx.is_none(), egui::Button::new("Rechercher les mises à jour")).clicked() {
                self.start_update_check(ui.ctx());
            }
            if self.update_rx.is_some() {
                ui.spinner();
                ui.label("Recherche…");
                return;
            }
            match &self.update_state {
                update::State::Idle => {}
                update::State::UpToDate => {
                    ui.label(RichText::new("✔ À jour").color(egui::Color32::from_rgb(80, 180, 100)));
                }
                update::State::Available(r) => {
                    ui.hyperlink_to(RichText::new(format!("Version {} disponible", r.version)).strong(), &r.url);
                }
                update::State::Failed(e) => {
                    ui.label(RichText::new("Échec de la recherche").color(egui::Color32::from_rgb(220, 120, 80)))
                        .on_hover_text(e.as_str());
                }
            }
        });
        ui.checkbox(&mut d.check_updates, "Rechercher automatiquement les mises à jour (GitHub)");
    }

    fn apply_settings(&mut self, d: &SettingsDraft) {
        let output_changed = d.output != self.settings.output_device_name || d.latency != self.settings.latency_ms;
        let s = &mut self.settings;
        s.injection_sound_gain = d.injection_pct / 100.0;
        s.master_volume = d.local_pct / 100.0;
        s.mic_device_name = d.mic.clone();
        s.virtual_cable_name = d.cable.clone();
        s.output_device_name = d.output.clone();
        s.latency_ms = d.latency;
        s.stop_all_key_code = d.stop_key;
        s.stop_all_modifiers = d.stop_mods;
        s.dark_theme = d.dark;
        s.check_updates = d.check_updates;
        s.normalize_sounds = d.normalize;
        s.mic_agc = d.agc;
        s.mic_volume = d.mic_pct / 100.0 * MIC_GAIN_REF;
        s.mixing_engine_enabled = d.inject;
        self.engine.set_normalize(d.normalize);
        self.engine.set_mic_agc(d.agc);
        self.engine.set_mic_volume(d.mic_pct / 100.0 * MIC_GAIN_REF);

        self.engine.set_master_volume(self.settings.master_volume);
        if output_changed {
            if let Err(e) = self.engine.start_local_output(&self.settings.output_device_name, self.settings.latency_ms) {
                self.message("Sortie audio", format!("Sortie casque indisponible :\n{e}"));
            }
        }

        // Relance toujours l'injection pour appliquer micro / câble / tampon.
        self.engine.stop_injection();
        self.injection = None;
        let s = &self.settings;
        if s.mixing_engine_enabled && super::injection_configured(s) {
            match self.engine.start_injection(&s.mic_device_name, &s.virtual_cable_name, s.latency_ms, s.injection_sound_gain) {
                Ok(info) => {
                    self.message(
                        "Injection démarrée",
                        format!(
                            "Injection active !\nDans Discord/TeamSpeak, sélectionnez\n« {} »\ncomme microphone.\n\nLatence estimée : ≈ {} ms",
                            info.virtual_mic, info.estimated_latency_ms
                        ),
                    );
                    self.injection = Some(info);
                }
                Err(e) => {
                    self.settings.mixing_engine_enabled = false;
                    self.message("Impossible de démarrer l'injection", format!("Erreur : {}", first_line(&e)));
                }
            }
        }
        self.status = match &self.injection {
            Some(info) => injection_status(info),
            None => "Injection micro désactivée".into(),
        };
        self.persist();
    }
}

/// Champ de saisie d'une position en secondes.
fn seconds(value: &mut f64, range: std::ops::RangeInclusive<f64>) -> egui::DragValue<'_> {
    egui::DragValue::new(value).range(range).speed(0.01).fixed_decimals(2).suffix(" s")
}

#[cfg(test)]
mod tests {
    use super::match_device;
    use crate::audio::DeviceInfo;

    #[test]
    fn device_matching_is_partial_and_case_insensitive() {
        let devices = vec![
            DeviceInfo::same("Haut-parleurs (Realtek)".into()),
            DeviceInfo::same("CABLE Input (VB-Audio Virtual Cable)".into()),
        ];
        assert_eq!(match_device(&devices, "cable input"), devices[1].id);
        assert_eq!(match_device(&devices, ""), "");
        assert_eq!(match_device(&devices, "Inconnu"), "");
    }

    #[test]
    fn device_matching_uses_id_or_label() {
        let devices = vec![
            DeviceInfo { id: "alsa_input.usb-Logitech".into(), label: "PRO X 2 Micro".into() },
            DeviceInfo { id: "alsa_input.pci-analog".into(), label: "Micro interne".into() },
        ];
        assert_eq!(match_device(&devices, "alsa_input.pci-analog"), "alsa_input.pci-analog");
        assert_eq!(match_device(&devices, "pro x 2"), "alsa_input.usb-Logitech");
    }
}

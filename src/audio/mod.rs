//! Lecture des sons : dans le casque (mixeur local) et, si l'injection est active, dans le
//! micro avec la voix. Les sons sont décodés une fois en mémoire au chargement : un
//! déclenchement ne touche jamais le disque.
//!
//! Backends : WASAPI (`cpal`) sous Windows, PipeWire (`pacat` / `pactl`) sous Linux.

pub mod decoder;
mod mixer;
mod resample;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(windows)]
mod streams;

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use mixer::Mixer;

use crate::model::{MicContent, PlayMode};

/// Format interne unique : float 32 bits, mono, 48 kHz.
pub const RATE: u32 = 48_000;

/// Windows a besoin d'un câble virtuel installé (VB-CABLE) ; sous Linux, l'application crée
/// elle-même un micro virtuel PipeWire.
pub const NEEDS_CABLE: bool = cfg!(windows);

pub struct InjectionInfo {
    pub mic_name: String,
    /// Périphérique à choisir comme micro dans Discord / TeamSpeak.
    pub virtual_mic: String,
    pub estimated_latency_ms: u32,
}

/// Périphérique audio : identifiant enregistré dans la config et libellé affiché.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub label: String,
}

impl DeviceInfo {
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn same(name: String) -> Self {
        Self { id: name.clone(), label: name }
    }
}

#[derive(Default, Clone)]
pub struct DeviceLists {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
}

// `cable` ne sert qu'à Windows : sous Linux, le micro virtuel est créé par l'application.
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Command {
    ListDevices(Sender<DeviceLists>),
    StartLocal { device: String, latency_ms: u32, reply: Sender<Result<String, String>> },
    StartInjection {
        mic: String,
        cable: String,
        latency_ms: u32,
        sounds: Arc<Mixer>,
        /// Voix du micro réel transmise au micro virtuel (modifiable à chaud).
        voice: Arc<AtomicBool>,
        reply: Sender<Result<InjectionInfo, String>>,
    },
    /// La voix a été activée ou coupée (Linux : recharge la boucle micro ; Windows : rien à faire).
    #[cfg_attr(windows, allow(dead_code))]
    SetVoice(bool),
    StopInjection(Sender<()>),
    /// Ferme tous les flux (et, sous Linux, retire le micro virtuel).
    Shutdown(Sender<()>),
}

fn run_backend(rx: Receiver<Command>, local: Arc<Mixer>) {
    #[cfg(windows)]
    streams::run(rx, local);
    #[cfg(target_os = "linux")]
    pulse::run(rx, local);
    #[cfg(not(any(windows, target_os = "linux")))]
    unsupported::run(rx, local);
}

#[cfg(not(any(windows, target_os = "linux")))]
mod unsupported {
    use super::*;

    pub fn run(rx: Receiver<Command>, _local: Arc<Mixer>) {
        const MSG: &str = "Système non supporté";
        for cmd in rx {
            match cmd {
                Command::ListDevices(r) => drop(r.send(DeviceLists::default())),
                Command::StartLocal { reply, .. } => drop(reply.send(Err(MSG.into()))),
                Command::StartInjection { reply, .. } => drop(reply.send(Err(MSG.into()))),
                Command::StopInjection(r) | Command::Shutdown(r) => drop(r.send(())),
                Command::SetVoice(_) => {}
            }
        }
    }
}

pub struct AudioEngine {
    pcm: RwLock<HashMap<String, Arc<[f32]>>>,
    local: Arc<Mixer>,
    injection: RwLock<Option<Arc<Mixer>>>,
    cmd: Sender<Command>,
    /// Contenu du micro virtuel.
    voice: Arc<AtomicBool>,
    inject_sounds: AtomicBool,
}

impl AudioEngine {
    pub fn new() -> Arc<Self> {
        let local = Arc::new(Mixer::new());
        let (tx, rx) = mpsc::channel();
        let mixer = local.clone();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || run_backend(rx, mixer))
            .expect("création du thread audio");
        Arc::new(Self {
            pcm: RwLock::default(),
            local,
            injection: RwLock::default(),
            cmd: tx,
            voice: Arc::new(AtomicBool::new(true)),
            inject_sounds: AtomicBool::new(true),
        })
    }

    fn injection_mixer(&self) -> Option<Arc<Mixer>> {
        self.injection.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    // ── Sorties ─────────────────────────────────────────────────────────────

    pub fn list_devices(&self) -> DeviceLists {
        let (tx, rx) = mpsc::channel();
        let _ = self.cmd.send(Command::ListDevices(tx));
        rx.recv().unwrap_or_default()
    }

    /// (Re)démarre la sortie casque. Retourne le nom du périphérique ouvert.
    pub fn start_local_output(&self, device: &str, latency_ms: u32) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        let _ = self.cmd.send(Command::StartLocal { device: device.into(), latency_ms, reply: tx });
        rx.recv().map_err(|_| "thread audio arrêté".to_string())?
    }

    /// Démarre l'injection micro → câble virtuel.
    pub fn start_injection(&self, mic: &str, cable: &str, latency_ms: u32, sound_gain: f32) -> Result<InjectionInfo, String> {
        self.stop_injection();
        let sounds = Arc::new(Mixer::new());
        sounds.set_master_gain(sound_gain);
        let (tx, rx) = mpsc::channel();
        let _ = self.cmd.send(Command::StartInjection {
            mic: mic.into(),
            cable: cable.into(),
            latency_ms,
            sounds: sounds.clone(),
            voice: self.voice.clone(),
            reply: tx,
        });
        let info = rx.recv().map_err(|_| "thread audio arrêté".to_string())??;
        *self.injection.write().unwrap_or_else(|e| e.into_inner()) = Some(sounds);
        Ok(info)
    }

    pub fn stop_injection(&self) {
        *self.injection.write().unwrap_or_else(|e| e.into_inner()) = None;
        let (tx, rx) = mpsc::channel();
        let _ = self.cmd.send(Command::StopInjection(tx));
        let _ = rx.recv();
    }

    /// Ferme proprement les sorties (à appeler à la fermeture de l'application).
    pub fn shutdown(&self) {
        *self.injection.write().unwrap_or_else(|e| e.into_inner()) = None;
        let (tx, rx) = mpsc::channel();
        if self.cmd.send(Command::Shutdown(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    pub fn set_injection_gain(&self, gain: f32) {
        if let Some(m) = self.injection_mixer() {
            m.set_master_gain(gain);
        }
    }

    /// Volume du casque (0 – 1), appliqué immédiatement aux sons en cours.
    pub fn set_master_volume(&self, volume: f32) {
        self.local.set_master_gain(volume.clamp(0.0, 1.0));
    }

    /// Choisit ce que reçoit le micro virtuel ; s'applique immédiatement, injection active ou non.
    pub fn set_mic_content(&self, content: MicContent) {
        self.inject_sounds.store(content.sounds(), Ordering::Relaxed);
        if !content.sounds()
            && let Some(m) = self.injection_mixer()
        {
            m.clear();
        }
        if self.voice.swap(content.voice(), Ordering::Relaxed) != content.voice() {
            let _ = self.cmd.send(Command::SetVoice(content.voice()));
        }
    }

    // ── Chargement ──────────────────────────────────────────────────────────

    pub fn insert_pcm(&self, id: &str, data: Vec<f32>) {
        self.pcm.write().unwrap_or_else(|e| e.into_inner()).insert(id.into(), data.into());
    }

    pub fn unload(&self, id: &str) {
        self.stop(id);
        self.pcm.write().unwrap_or_else(|e| e.into_inner()).remove(id);
    }

    fn data(&self, id: &str) -> Option<Arc<[f32]>> {
        self.pcm.read().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    // ── Lecture ─────────────────────────────────────────────────────────────

    /// Appui sur un bouton ou un raccourci.
    pub fn press(&self, id: &str, volume: f32, mode: PlayMode) {
        match mode {
            PlayMode::Toggle => self.toggle(id, volume),
            PlayMode::Add => self.play_add(id, volume),
            PlayMode::Hold => self.play(id, volume),
        }
    }

    /// Relâchement : n'arrête le son qu'en mode Maintien.
    pub fn release(&self, id: &str, mode: PlayMode) {
        if mode == PlayMode::Hold {
            self.stop(id);
        }
    }

    /// Lance le son depuis le début (relance s'il joue déjà).
    pub fn play(&self, id: &str, volume: f32) {
        if let Some(data) = self.data(id) {
            self.stop(id);
            self.add_voice(id, data, volume);
        }
    }

    /// Mode Parallèle : ajoute une voix sans couper celles du même son.
    pub fn play_add(&self, id: &str, volume: f32) {
        if let Some(data) = self.data(id) {
            self.add_voice(id, data, volume);
        }
    }

    /// Mode Bascule : joue ou arrête selon l'état courant.
    pub fn toggle(&self, id: &str, volume: f32) {
        if self.is_playing(id) {
            self.stop(id);
        } else {
            self.play(id, volume);
        }
    }

    pub fn stop(&self, id: &str) {
        self.local.remove(id);
        if let Some(m) = self.injection_mixer() {
            m.remove(id);
        }
    }

    pub fn stop_all(&self) {
        self.local.clear();
        if let Some(m) = self.injection_mixer() {
            m.clear();
        }
    }

    pub fn is_playing(&self, id: &str) -> bool {
        self.local.is_playing(id) || self.injection_mixer().is_some_and(|m| m.is_playing(id))
    }

    pub fn any_playing(&self) -> bool {
        self.local.has_voices() || self.injection_mixer().is_some_and(|m| m.has_voices())
    }

    fn add_voice(&self, id: &str, data: Arc<[f32]>, volume: f32) {
        if let Some(m) = self.injection_mixer().filter(|_| self.inject_sounds.load(Ordering::Relaxed)) {
            m.add(id, data.clone(), volume);
        }
        self.local.add(id, data, volume);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_with(id: &str) -> Arc<AudioEngine> {
        let e = AudioEngine::new();
        e.insert_pcm(id, vec![0.5; 48_000]);
        e
    }

    #[test]
    fn toggle_plays_then_stops() {
        let e = engine_with("a");
        e.press("a", 1.0, PlayMode::Toggle);
        assert!(e.is_playing("a"));
        e.press("a", 1.0, PlayMode::Toggle);
        assert!(!e.is_playing("a"));
    }

    #[test]
    fn hold_stops_on_release_only() {
        let e = engine_with("a");
        e.press("a", 1.0, PlayMode::Hold);
        e.release("a", PlayMode::Toggle);
        assert!(e.is_playing("a"));
        e.release("a", PlayMode::Hold);
        assert!(!e.is_playing("a"));
    }

    #[test]
    fn unknown_or_unloaded_sound_is_ignored() {
        let e = engine_with("a");
        e.press("zzz", 1.0, PlayMode::Add);
        assert!(!e.any_playing());
        e.press("a", 1.0, PlayMode::Add);
        e.press("a", 1.0, PlayMode::Add);
        e.unload("a");
        assert!(!e.any_playing());
    }

    #[test]
    fn stop_all_clears_everything() {
        let e = engine_with("a");
        e.insert_pcm("b", vec![0.1; 100]);
        e.press("a", 1.0, PlayMode::Add);
        e.press("b", 1.0, PlayMode::Add);
        e.stop_all();
        assert!(!e.any_playing());
    }
}

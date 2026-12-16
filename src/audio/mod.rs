//! Lecture des sons : dans le casque (mixeur local) et, si l'injection est active, dans le
//! micro avec la voix. Les sons sont décodés une fois en mémoire au chargement : un
//! déclenchement ne touche jamais le disque.
//!
//! Backends : WASAPI (`cpal`) sous Windows, PipeWire (`pacat` / `pactl`) sous Linux.

mod agc;
mod injection;
pub mod decoder;
mod mixer;
mod normalize;
mod resample;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(windows)]
mod streams;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use mixer::Mixer;

use crate::model::{MIC_GAIN_REF, MicContent, PlayMode, PlayOptions};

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
        /// AGC de la voix (modifiable à chaud).
        agc: Arc<AtomicBool>,
        /// Volume de la voix (f32 en bits, modifiable à chaud).
        mic_gain: Arc<AtomicU32>,
        reply: Sender<Result<InjectionInfo, String>>,
    },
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
            }
        }
    }
}

pub struct AudioEngine {
    pcm: RwLock<HashMap<String, Arc<[f32]>>>,
    /// Gain de normalisation de chaque son, calculé au chargement.
    norm: RwLock<HashMap<String, f32>>,
    /// Appliqué aux sons démarrés ensuite (les sons en cours gardent leur niveau).
    normalize: AtomicBool,
    mic_agc: Arc<AtomicBool>,
    mic_gain: Arc<AtomicU32>,
    local: Arc<Mixer>,
    injection: RwLock<Option<Arc<Mixer>>>,
    cmd: Sender<Command>,
    /// Contenu du micro virtuel.
    voice: Arc<AtomicBool>,
    inject_sounds: AtomicBool,
    /// Position où chaque son a été interrompu (reprise en mode Bascule).
    stopped_at: Mutex<HashMap<String, usize>>,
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
            norm: RwLock::default(),
            normalize: AtomicBool::new(true),
            mic_agc: Arc::new(AtomicBool::new(false)),
            mic_gain: Arc::new(AtomicU32::new(1f32.to_bits())),
            local,
            injection: RwLock::default(),
            cmd: tx,
            voice: Arc::new(AtomicBool::new(true)),
            inject_sounds: AtomicBool::new(true),
            stopped_at: Mutex::default(),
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
            agc: self.mic_agc.clone(),
            mic_gain: self.mic_gain.clone(),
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

    pub fn set_normalize(&self, on: bool) {
        self.normalize.store(on, Ordering::Relaxed);
    }

    /// Contrôle automatique du gain de la voix (à chaud).
    /// Gain de la voix (0 – 3,5), appliqué après l'AGC.
    pub fn set_mic_volume(&self, volume: f32) {
        self.mic_gain.store(volume.clamp(0.0, MIC_GAIN_REF * 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_mic_agc(&self, on: bool) {
        self.mic_agc.store(on, Ordering::Relaxed);
    }

    /// Multiplicateur de normalisation d'un son (1.0 si désactivée).
    fn level(&self, id: &str) -> f32 {
        if !self.normalize.load(Ordering::Relaxed) {
            return 1.0;
        }
        self.norm.read().unwrap_or_else(|e| e.into_inner()).get(id).copied().unwrap_or(1.0)
    }

    /// Choisit ce que reçoit le micro virtuel ; s'applique immédiatement, injection active ou non.
    pub fn set_mic_content(&self, content: MicContent) {
        self.inject_sounds.store(content.sounds(), Ordering::Relaxed);
        if !content.sounds()
            && let Some(m) = self.injection_mixer()
        {
            let _ = m.clear();
        }
        self.voice.store(content.voice(), Ordering::Relaxed);
    }

    // ── Chargement ──────────────────────────────────────────────────────────

    pub fn insert_pcm(&self, id: &str, data: Vec<f32>) {
        self.norm.write().unwrap_or_else(|e| e.into_inner()).insert(id.into(), normalize::gain(&data));
        self.pcm.write().unwrap_or_else(|e| e.into_inner()).insert(id.into(), data.into());
    }

    pub fn unload(&self, id: &str) {
        self.stop(id);
        self.lock_stopped().remove(id);
        self.pcm.write().unwrap_or_else(|e| e.into_inner()).remove(id);
        self.norm.write().unwrap_or_else(|e| e.into_inner()).remove(id);
    }

    fn data(&self, id: &str) -> Option<Arc<[f32]>> {
        self.pcm.read().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    // ── Lecture ─────────────────────────────────────────────────────────────

    /// Appui sur un bouton ou un raccourci.
    pub fn press(&self, id: &str, opts: &PlayOptions) {
        match opts.mode {
            PlayMode::Toggle => self.toggle(id, opts),
            PlayMode::Add => self.play_add(id, opts),
            PlayMode::Hold => self.play(id, opts),
        }
    }

    /// Relâchement : n'arrête le son qu'en mode Maintien.
    pub fn release(&self, id: &str, mode: PlayMode) {
        if mode == PlayMode::Hold {
            self.stop(id);
        }
    }

    /// Lance le son depuis son début (relance s'il joue déjà).
    pub fn play(&self, id: &str, opts: &PlayOptions) {
        if let Some(data) = self.data(id) {
            self.stop(id);
            self.start(id, data, opts, false, true);
        }
    }

    /// Écoute de réglage (début / fin) : casque uniquement, jamais envoyée au micro virtuel.
    pub fn preview(&self, id: &str, opts: &PlayOptions) {
        if let Some(data) = self.data(id) {
            self.stop(id);
            self.start(id, data, opts, false, false);
        }
    }

    /// Mode Parallèle : ajoute une voix sans couper celles du même son.
    pub fn play_add(&self, id: &str, opts: &PlayOptions) {
        if let Some(data) = self.data(id) {
            self.start(id, data, opts, false, true);
        }
    }

    /// Mode Bascule : joue ou arrête selon l'état courant. Avec `resume`, repart de l'endroit
    /// où le son a été arrêté.
    pub fn toggle(&self, id: &str, opts: &PlayOptions) {
        if self.is_playing(id) {
            self.stop(id);
        } else if let Some(data) = self.data(id) {
            self.start(id, data, opts, opts.resume, true);
        }
    }

    pub fn stop(&self, id: &str) {
        let local = self.local.remove(id);
        let injected = self.injection_mixer().and_then(|m| m.remove(id));
        if let Some(pos) = local.or(injected) {
            self.lock_stopped().insert(id.to_string(), pos);
        }
    }

    pub fn stop_all(&self) {
        let mut positions = self.injection_mixer().map(|m| m.clear()).unwrap_or_default();
        // Le casque l'emporte : ajoutées en dernier, ses positions écrasent celles du micro.
        positions.extend(self.local.clear());
        let mut stopped = self.lock_stopped();
        for (id, pos) in positions {
            stopped.insert(id.to_string(), pos);
        }
    }

    pub fn is_playing(&self, id: &str) -> bool {
        self.local.is_playing(id) || self.injection_mixer().is_some_and(|m| m.is_playing(id))
    }

    /// Volume d'un son, appliqué immédiatement s'il joue.
    pub fn set_volume(&self, id: &str, volume: f32) {
        let volume = volume * self.level(id);
        self.local.set_gain(id, volume);
        if let Some(m) = self.injection_mixer() {
            m.set_gain(id, volume);
        }
    }

    pub fn any_playing(&self) -> bool {
        self.local.has_voices() || self.injection_mixer().is_some_and(|m| m.has_voices())
    }

    /// Amplitude maximale de `buckets` tranches égales du son (forme d'onde), ou `None` s'il
    /// n'est pas chargé.
    pub fn peaks(&self, id: &str, buckets: usize) -> Option<Vec<f32>> {
        let data = self.data(id)?;
        let buckets = buckets.max(1);
        Some(
            (0..buckets)
                .map(|i| {
                    let a = i * data.len() / buckets;
                    let b = ((i + 1) * data.len() / buckets).max(a + 1).min(data.len());
                    data.get(a..b).map_or(0.0, |s| s.iter().fold(0.0_f32, |m, x| m.max(x.abs())))
                })
                .collect(),
        )
    }

    fn lock_stopped(&self) -> std::sync::MutexGuard<'_, HashMap<String, usize>> {
        self.stopped_at.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Démarre une voix sur la plage début / fin du son. La position d'arrêt mémorisée est
    /// toujours consommée : elle ne sert qu'à la reprise qui suit immédiatement l'arrêt.
    fn start(&self, id: &str, data: Arc<[f32]>, opts: &PlayOptions, resume: bool, inject: bool) {
        let range = sample_range(opts, data.len());
        let stopped = self.lock_stopped().remove(id);
        let from = match stopped {
            Some(pos) if resume && range.contains(&pos) => pos,
            _ => range.start,
        };
        let range = from..range.end;
        let volume = opts.volume * self.level(id);
        if let Some(m) = self.injection_mixer().filter(|_| inject && self.inject_sounds.load(Ordering::Relaxed)) {
            m.add_range(id, data.clone(), volume, range.clone());
        }
        self.local.add_range(id, data, volume, range);
    }
}

/// Plage d'échantillons à jouer d'après le début / la fin réglés (fin 0 = fin du fichier).
/// Une plage invalide (début après la fin) joue tout le son.
fn sample_range(opts: &PlayOptions, len: usize) -> Range<usize> {
    let to_samples = |ms: u64| usize::try_from(ms.saturating_mul(u64::from(RATE)) / 1000).unwrap_or(usize::MAX);
    let start = to_samples(opts.start_ms).min(len);
    let end = if opts.end_ms == 0 { len } else { to_samples(opts.end_ms).min(len) };
    if start < end { start..end } else { 0..len }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_with(id: &str) -> Arc<AudioEngine> {
        let e = AudioEngine::new();
        e.insert_pcm(id, vec![0.5; 48_000]);
        e
    }

    fn mode(mode: PlayMode) -> PlayOptions {
        PlayOptions { mode, ..Default::default() }
    }

    #[test]
    fn toggle_plays_then_stops() {
        let e = engine_with("a");
        e.press("a", &mode(PlayMode::Toggle));
        assert!(e.is_playing("a"));
        e.press("a", &mode(PlayMode::Toggle));
        assert!(!e.is_playing("a"));
    }

    #[test]
    fn hold_stops_on_release_only() {
        let e = engine_with("a");
        e.press("a", &mode(PlayMode::Hold));
        e.release("a", PlayMode::Toggle);
        assert!(e.is_playing("a"));
        e.release("a", PlayMode::Hold);
        assert!(!e.is_playing("a"));
    }

    #[test]
    fn unknown_or_unloaded_sound_is_ignored() {
        let e = engine_with("a");
        e.press("zzz", &mode(PlayMode::Add));
        assert!(!e.any_playing());
        e.press("a", &mode(PlayMode::Add));
        e.press("a", &mode(PlayMode::Add));
        e.unload("a");
        assert!(!e.any_playing());
    }

    #[test]
    fn stop_all_clears_everything() {
        let e = engine_with("a");
        e.insert_pcm("b", vec![0.1; 100]);
        e.press("a", &mode(PlayMode::Add));
        e.press("b", &mode(PlayMode::Add));
        e.stop_all();
        assert!(!e.any_playing());
    }

    #[test]
    fn sample_range_from_start_and_end() {
        let o = |start_ms, end_ms| PlayOptions { start_ms, end_ms, ..Default::default() };
        assert_eq!(sample_range(&o(0, 0), 96_000), 0..96_000);
        assert_eq!(sample_range(&o(500, 1500), 96_000), 24_000..72_000);
        assert_eq!(sample_range(&o(500, 0), 96_000), 24_000..96_000);
        assert_eq!(sample_range(&o(0, 9_000), 96_000), 0..96_000, "fin au-delà du fichier");
        assert_eq!(sample_range(&o(1500, 500), 96_000), 0..96_000, "plage invalide");
        assert_eq!(sample_range(&o(5_000, 0), 96_000), 0..96_000, "début au-delà du fichier");
    }

    /// Avance la lecture comme si le casque avait lu `n` échantillons.
    fn advance(e: &AudioEngine, n: usize) {
        let mut buf = vec![0.0; n];
        e.local.read(&mut buf);
    }

    #[test]
    fn toggle_resume_continues_where_it_stopped() {
        let e = engine_with("a");
        let opts = PlayOptions { mode: PlayMode::Toggle, resume: true, ..Default::default() };
        e.press("a", &opts);
        advance(&e, 1000);
        e.press("a", &opts); // arrêt à 1000
        e.press("a", &opts); // reprise
        assert_eq!(e.local.remove("a"), Some(1000));
    }

    #[test]
    fn toggle_without_resume_restarts_at_start() {
        let e = engine_with("a");
        let opts = PlayOptions { mode: PlayMode::Toggle, start_ms: 100, ..Default::default() };
        e.press("a", &opts);
        advance(&e, 1000);
        e.press("a", &opts);
        e.press("a", &opts);
        assert_eq!(e.local.remove("a"), Some(4800));
    }

    #[test]
    fn resume_outside_range_restarts_at_start() {
        let e = engine_with("a");
        let full = PlayOptions { mode: PlayMode::Toggle, resume: true, ..Default::default() };
        e.press("a", &full);
        advance(&e, 1000);
        e.stop_all(); // arrêt à 1000, avant le nouveau début
        let trimmed = PlayOptions { start_ms: 500, ..full };
        e.press("a", &trimmed);
        assert_eq!(e.local.remove("a"), Some(24_000));
    }
}

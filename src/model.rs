//! Modèle de données : sons, bibliothèque et paramètres.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Comportement d'un son quand on appuie sur son bouton ou son raccourci.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayMode {
    /// Joue, ou arrête si le son joue déjà.
    #[default]
    Toggle,
    /// Ajoute une lecture sans couper celles en cours.
    Add,
    /// Joue tant que la touche est enfoncée.
    Hold,
}

impl PlayMode {
    pub const ALL: [PlayMode; 3] = [PlayMode::Toggle, PlayMode::Add, PlayMode::Hold];

    pub fn label(self) -> &'static str {
        match self {
            PlayMode::Toggle => "Bascule",
            PlayMode::Add => "Parallèle",
            PlayMode::Hold => "Maintien",
        }
    }
}

/// Ce que reçoit le micro virtuel (Discord) quand l'injection est active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MicContent {
    #[default]
    SoundsAndVoice,
    VoiceOnly,
    SoundsOnly,
    Nothing,
}

impl MicContent {
    pub const ALL: [MicContent; 4] = [MicContent::SoundsAndVoice, MicContent::VoiceOnly, MicContent::SoundsOnly, MicContent::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            MicContent::SoundsAndVoice => "Sons + voix",
            MicContent::VoiceOnly => "Voix seulement",
            MicContent::SoundsOnly => "Sons seulement",
            MicContent::Nothing => "Rien",
        }
    }

    pub fn voice(self) -> bool {
        matches!(self, MicContent::SoundsAndVoice | MicContent::VoiceOnly)
    }

    pub fn sounds(self) -> bool {
        matches!(self, MicContent::SoundsAndVoice | MicContent::SoundsOnly)
    }
}

/// Gain de la voix affiché comme « 100 % » dans les réglages.
pub const MIC_GAIN_REF: f32 = 1.75;

/// Paramètres de l'application. Les noms de champs JSON sont ceux de la version C#
/// (PascalCase) pour pouvoir importer sa configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct AppSettings {
    /// Volume des sons dans le casque (0 – 1).
    pub master_volume: f32,
    pub global_play_mode: PlayMode,
    /// Sortie casque (vide = périphérique Windows par défaut).
    pub output_device_name: String,
    pub mic_device_name: String,
    pub virtual_cable_name: String,
    pub dark_theme: bool,
    pub window_width: u32,
    pub window_height: u32,
    /// Injection des sons dans le micro (vers le câble virtuel).
    pub mixing_engine_enabled: bool,
    /// Code de touche virtuelle Windows (0 = aucun).
    pub stop_all_key_code: u32,
    pub stop_all_modifiers: u32,
    /// Gain des sons injectés dans le micro (0 – 2).
    pub injection_sound_gain: f32,
    /// Taille des tampons audio en millisecondes (5 – 200).
    pub latency_ms: u32,
    /// Contenu du micro virtuel : sons et / ou voix.
    pub mic_content: MicContent,
    /// Dossiers repliés dans la liste.
    pub collapsed_folders: Vec<String>,
    /// Recherche automatique d'une nouvelle version sur GitHub (au démarrage puis toutes les 12 h).
    pub check_updates: bool,
    /// Ramène tous les sons au même niveau perçu.
    pub normalize_sounds: bool,
    /// Contrôle automatique du gain de la voix.
    pub mic_agc: bool,
    /// Gain de la voix (0 – 3,5), affiché relativement à `MIC_GAIN_REF` : 100 % = 1,75.
    pub mic_volume: f32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            master_volume: 0.8,
            global_play_mode: PlayMode::Toggle,
            output_device_name: String::new(),
            mic_device_name: String::new(),
            virtual_cable_name: "CABLE Input".into(),
            dark_theme: true,
            window_width: 900,
            window_height: 600,
            mixing_engine_enabled: false,
            stop_all_key_code: 0,
            stop_all_modifiers: 0,
            injection_sound_gain: 0.7,
            latency_ms: 20,
            mic_content: MicContent::SoundsAndVoice,
            collapsed_folders: Vec::new(),
            check_updates: true,
            normalize_sounds: true,
            mic_agc: false,
            mic_volume: MIC_GAIN_REF,
        }
    }
}

impl AppSettings {
    /// Ramène les valeurs lues d'un fichier dans leurs bornes.
    pub fn clamp(&mut self) {
        self.master_volume = self.master_volume.clamp(0.0, 1.0);
        self.injection_sound_gain = self.injection_sound_gain.clamp(0.0, 2.0);
        self.mic_volume = self.mic_volume.clamp(0.0, MIC_GAIN_REF * 2.0);
        self.latency_ms = self.latency_ms.clamp(5, 200);
        self.window_width = self.window_width.max(520);
        self.window_height = self.window_height.max(300);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    /// Identifiant persistant.
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    /// Dossier d'affichage (vide = sans dossier).
    pub category: String,
    /// 0 – 1.
    pub volume: f32,
    /// Ex. « Ctrl+1 ».
    pub hotkey_label: String,
    /// Code de touche virtuelle Windows (0 = aucun raccourci).
    pub hotkey_key_code: u32,
    pub hotkey_modifiers: u32,
    pub duration_ms: u64,
    /// `None` = utilise le mode global.
    pub play_mode: Option<PlayMode>,
    /// Mode Bascule : reprend là où le son a été arrêté au lieu de repartir du début.
    pub resume: bool,
    /// Début de lecture en ms depuis le début du fichier.
    pub start_ms: u64,
    /// Fin de lecture en ms (0 = jusqu'à la fin du fichier).
    pub end_ms: u64,
}

/// Tout ce qu'il faut pour déclencher un son.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayOptions {
    pub volume: f32,
    pub mode: PlayMode,
    pub resume: bool,
    pub start_ms: u64,
    /// 0 = jusqu'à la fin.
    pub end_ms: u64,
}

impl Default for PlayOptions {
    fn default() -> Self {
        Self { volume: 1.0, mode: PlayMode::Toggle, resume: false, start_ms: 0, end_ms: 0 }
    }
}

impl Sound {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: file_stem(&path),
            path,
            category: String::new(),
            volume: 1.0,
            hotkey_label: String::new(),
            hotkey_key_code: 0,
            hotkey_modifiers: 0,
            duration_ms: 0,
            play_mode: None,
            resume: false,
            start_ms: 0,
            end_ms: 0,
        }
    }

    pub fn has_hotkey(&self) -> bool {
        self.hotkey_key_code > 0
    }

    pub fn effective_mode(&self, global: PlayMode) -> PlayMode {
        self.play_mode.unwrap_or(global)
    }

    pub fn play_options(&self, global: PlayMode) -> PlayOptions {
        PlayOptions {
            volume: self.volume,
            mode: self.effective_mode(global),
            resume: self.resume,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
        }
    }

    /// Début ou fin modifiés.
    pub fn is_trimmed(&self) -> bool {
        self.start_ms > 0 || self.end_ms > 0
    }
}

/// Nom du fichier sans extension. Accepte `/` et `\` comme séparateurs sur tous les systèmes :
/// une configuration écrite sous Windows reste lisible sous Linux.
pub fn file_stem(path: &Path) -> String {
    let full = path.to_string_lossy();
    let name = full.rsplit(['/', '\\']).next().unwrap_or_default();
    Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Liste ordonnée des sons.
#[derive(Default)]
pub struct SoundLibrary {
    sounds: Vec<Sound>,
}

impl SoundLibrary {
    pub fn all(&self) -> &[Sound] {
        &self.sounds
    }

    pub fn add(&mut self, sound: Sound) {
        self.sounds.push(sound);
    }

    pub fn remove(&mut self, id: &str) -> Option<Sound> {
        let idx = self.index_of(id)?;
        Some(self.sounds.remove(idx))
    }

    pub fn get(&self, id: &str) -> Option<&Sound> {
        self.sounds.iter().find(|s| s.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Sound> {
        self.sounds.iter_mut().find(|s| s.id == id)
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.sounds.iter().position(|s| s.id == id)
    }

    /// Sons dont le nom ou le dossier contient `query` (insensible à la casse).
    pub fn search(&self, query: &str) -> Vec<&Sound> {
        let q = query.trim().to_lowercase();
        self.sounds
            .iter()
            .filter(|s| {
                q.is_empty() || s.name.to_lowercase().contains(&q) || s.category.to_lowercase().contains(&q)
            })
            .collect()
    }

    /// Déplace `id` juste avant `target`.
    pub fn move_before(&mut self, id: &str, target: &str) {
        if id == target {
            return;
        }
        let Some(idx) = self.index_of(id) else { return };
        let sound = self.sounds.remove(idx);
        let at = self.index_of(target).unwrap_or(self.sounds.len());
        self.sounds.insert(at, sound);
    }

    /// Déplace `id` à la fin de la liste.
    pub fn move_to_end(&mut self, id: &str) {
        if let Some(idx) = self.index_of(id) {
            let sound = self.sounds.remove(idx);
            self.sounds.push(sound);
        }
    }

    /// Noms de dossiers distincts, triés.
    pub fn folder_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .sounds
            .iter()
            .map(|s| s.category.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Sons filtrés groupés par dossier, dans l'ordre de première apparition.
    pub fn grouped(&self, query: &str) -> Vec<(String, Vec<String>)> {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for s in self.search(query) {
            let cat = s.category.trim();
            match groups.iter_mut().find(|(c, _)| c == cat) {
                Some((_, ids)) => ids.push(s.id.clone()),
                None => groups.push((cat.to_string(), vec![s.id.clone()])),
            }
        }
        groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib(names: &[(&str, &str)]) -> SoundLibrary {
        let mut l = SoundLibrary::default();
        for (name, cat) in names {
            let mut s = Sound::new(format!("C:/sons/{name}.wav"));
            s.id = name.to_string();
            s.category = cat.to_string();
            l.add(s);
        }
        l
    }

    fn order(l: &SoundLibrary) -> Vec<&str> {
        l.all().iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn new_sound_uses_file_name() {
        let s = Sound::new("C:/sons/Air horn.mp3");
        assert_eq!(s.name, "Air horn");
        assert!(!s.has_hotkey());
    }

    #[test]
    fn file_stem_accepts_both_separators() {
        assert_eq!(file_stem(Path::new(r"C:\sons\klaxon.wav")), "klaxon");
        assert_eq!(file_stem(Path::new("/home/moi/sons/rire.mp3")), "rire");
        assert_eq!(file_stem(Path::new("son.v2.ogg")), "son.v2");
    }

    #[test]
    fn move_before_and_to_end() {
        let mut l = lib(&[("a", ""), ("b", ""), ("c", "")]);
        l.move_before("c", "a");
        assert_eq!(order(&l), ["c", "a", "b"]);
        l.move_to_end("c");
        assert_eq!(order(&l), ["a", "b", "c"]);
        l.move_before("a", "a");
        assert_eq!(order(&l), ["a", "b", "c"]);
    }

    #[test]
    fn search_matches_name_or_folder() {
        let l = lib(&[("Rire", "Memes"), ("Klaxon", ""), ("Bruit", "memes")]);
        let ids: Vec<_> = l.search("MEME").iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, ["Rire", "Bruit"]);
        assert_eq!(l.search("  ").len(), 3);
    }

    #[test]
    fn grouped_keeps_first_appearance_order() {
        let l = lib(&[("a", "X"), ("b", ""), ("c", "X"), ("d", "Y")]);
        let g = l.grouped("");
        assert_eq!(g.len(), 3);
        assert_eq!(g[0], ("X".to_string(), vec!["a".to_string(), "c".to_string()]));
        assert_eq!(g[1].0, "");
        assert_eq!(l.folder_names(), ["X", "Y"]);
    }

    #[test]
    fn mic_content_flags() {
        let flags: Vec<_> = MicContent::ALL.iter().map(|c| (c.voice(), c.sounds())).collect();
        assert_eq!(flags, [(true, true), (true, false), (false, true), (false, false)]);
        assert_eq!(AppSettings::default().mic_content, MicContent::SoundsAndVoice);
    }

    #[test]
    fn settings_clamp() {
        let mut s = AppSettings { master_volume: 3.0, latency_ms: 1, injection_sound_gain: -1.0, ..Default::default() };
        s.clamp();
        assert_eq!((s.master_volume, s.latency_ms, s.injection_sound_gain), (1.0, 5, 0.0));
    }
}

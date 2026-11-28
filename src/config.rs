//! Sauvegarde et chargement de la bibliothèque et des paramètres en JSON.
//!
//! Fichier : `~/.soundboard/config.rs.json`. Au premier lancement, la configuration de la
//! version C# (`config.net.json`) est importée ; elle n'est jamais modifiée.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::applog;
use crate::model::{AppSettings, PlayMode, Sound, file_stem};

const CONFIG_FILE: &str = "config.rs.json";
const DOTNET_FILE: &str = "config.net.json";

pub fn config_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".soundboard")
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct SaveData {
    settings: Option<AppSettings>,
    sounds: Vec<SoundEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct SoundEntry {
    id: String,
    path: String,
    name: String,
    category: String,
    volume: f32,
    hotkey_label: String,
    hotkey_key_code: i64,
    hotkey_modifiers: i64,
    play_mode: Option<PlayMode>,
    resume: bool,
    start_ms: u64,
    end_ms: u64,
}

impl Default for SoundEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            path: String::new(),
            name: String::new(),
            category: String::new(),
            volume: 1.0,
            hotkey_label: String::new(),
            hotkey_key_code: 0,
            hotkey_modifiers: 0,
            play_mode: None,
            resume: false,
            start_ms: 0,
            end_ms: 0,
        }
    }
}

impl SoundEntry {
    fn from_sound(s: &Sound) -> Self {
        Self {
            id: s.id.clone(),
            path: s.path.to_string_lossy().into_owned(),
            name: s.name.clone(),
            category: s.category.clone(),
            volume: s.volume,
            hotkey_label: s.hotkey_label.clone(),
            hotkey_key_code: s.hotkey_key_code.into(),
            hotkey_modifiers: s.hotkey_modifiers.into(),
            play_mode: s.play_mode,
            resume: s.resume,
            start_ms: s.start_ms,
            end_ms: s.end_ms,
        }
    }

    fn into_sound(self) -> Sound {
        let mut s = Sound::new(PathBuf::from(&self.path));
        if !self.id.is_empty() {
            s.id = self.id;
        }
        if !self.name.is_empty() {
            s.name = self.name;
        } else {
            s.name = file_stem(&s.path);
        }
        s.category = self.category;
        s.volume = self.volume.clamp(0.0, 1.0);
        s.hotkey_key_code = u32::try_from(self.hotkey_key_code).unwrap_or(0);
        s.hotkey_modifiers = u32::try_from(self.hotkey_modifiers).unwrap_or(0) & 0xF;
        s.hotkey_label = if s.hotkey_key_code == 0 { String::new() } else { self.hotkey_label };
        s.play_mode = self.play_mode;
        s.resume = self.resume;
        s.start_ms = self.start_ms;
        // Une fin placée avant le début est ignorée.
        s.end_ms = if self.end_ms > self.start_ms { self.end_ms } else { 0 };
        s
    }
}

pub struct Loaded {
    pub settings: AppSettings,
    pub sounds: Vec<Sound>,
    /// Fichiers dont le son a disparu du disque (ignorés).
    pub missing: usize,
    /// Vrai si la config vient de la version C#.
    pub imported: bool,
}

/// Analyse un fichier de config (format Rust ou C#). Ne vérifie pas l'existence des fichiers.
pub fn parse(json: &str) -> Result<(AppSettings, Vec<Sound>), serde_json::Error> {
    let data: SaveData = serde_json::from_str(json)?;
    let mut settings = data.settings.unwrap_or_default();
    settings.clamp();
    let sounds = data.sounds.into_iter().filter(|e| !e.path.is_empty()).map(SoundEntry::into_sound).collect();
    Ok((settings, sounds))
}

pub fn to_json(settings: &AppSettings, sounds: &[Sound]) -> String {
    let data = SaveData {
        settings: Some(settings.clone()),
        sounds: sounds.iter().map(SoundEntry::from_sound).collect(),
    };
    serde_json::to_string_pretty(&data).expect("la configuration est toujours sérialisable")
}

pub fn load() -> Loaded {
    load_from(&config_dir())
}

pub fn load_from(dir: &Path) -> Loaded {
    let own = dir.join(CONFIG_FILE);
    let dotnet = dir.join(DOTNET_FILE);
    let (file, imported) = if own.exists() {
        (own, false)
    } else if dotnet.exists() {
        (dotnet, true)
    } else {
        return Loaded { settings: AppSettings::default(), sounds: Vec::new(), missing: 0, imported: false };
    };

    let parsed = fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|j| parse(&j).map_err(|e| e.to_string()));
    match parsed {
        Ok((settings, sounds)) => {
            let total = sounds.len();
            let sounds: Vec<Sound> = sounds.into_iter().filter(|s| s.path.is_file()).collect();
            if imported {
                applog::write("Configuration importée depuis la version C#.");
            }
            Loaded { settings, missing: total - sounds.len(), sounds, imported }
        }
        Err(e) => {
            applog::write(&format!("Erreur de chargement de {} : {e}", file.display()));
            Loaded { settings: AppSettings::default(), sounds: Vec::new(), missing: 0, imported: false }
        }
    }
}

pub fn save(settings: &AppSettings, sounds: &[Sound]) {
    if let Err(e) = save_to(&config_dir(), settings, sounds) {
        applog::write(&format!("Erreur de sauvegarde : {e}"));
    }
}

/// Écrit dans un fichier temporaire puis le renomme : pas de config tronquée si l'app plante.
pub fn save_to(dir: &Path, settings: &AppSettings, sounds: &[Sound]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let file = dir.join(CONFIG_FILE);
    let tmp = dir.join(format!("{CONFIG_FILE}.tmp"));
    fs::write(&tmp, to_json(settings, sounds))?;
    fs::rename(&tmp, &file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Extrait d'un `config.net.json` écrit par la version C# (avec des champs vocaux inconnus ici).
    const DOTNET_JSON: &str = r#"{
      "Settings": {
        "MasterVolume": 0.5,
        "GlobalPlayMode": "Hold",
        "OutputDeviceName": "Casque (Realtek)",
        "MicDeviceName": "Micro (USB)",
        "VirtualCableName": "CABLE Input",
        "DarkTheme": false,
        "WindowWidth": 1024,
        "WindowHeight": 700,
        "MixingEngineEnabled": true,
        "VoiceDetectionEnabled": true,
        "VoskModelPath": "C:\\vosk",
        "StopAllKeyCode": 123,
        "StopAllModifiers": 1,
        "InjectionSoundGain": 1.2,
        "VoiceMinConfidence": 0.8,
        "LatencyMs": 30
      },
      "Sounds": [
        { "Id": "abc", "Path": "C:\\sons\\rire.mp3", "Name": "Rire", "Category": "Memes",
          "Volume": 0.9, "HotkeyLabel": "Ctrl+1", "HotkeyKeyCode": 49, "HotkeyModifiers": 1, "PlayMode": null },
        { "Id": "def", "Path": "C:\\sons\\klaxon.wav", "Name": "", "Category": "",
          "Volume": 1, "HotkeyLabel": "", "HotkeyKeyCode": 0, "HotkeyModifiers": 0, "PlayMode": "Add" }
      ],
      "VoiceKeywords": [ { "Keyword": "bonjour", "SoundId": "abc" } ]
    }"#;

    #[test]
    fn imports_dotnet_config() {
        let (s, sounds) = parse(DOTNET_JSON).unwrap();
        assert_eq!(s.master_volume, 0.5);
        assert_eq!(s.global_play_mode, PlayMode::Hold);
        assert_eq!(s.output_device_name, "Casque (Realtek)");
        assert!(!s.dark_theme);
        assert!(s.mixing_engine_enabled);
        assert_eq!((s.stop_all_key_code, s.stop_all_modifiers), (123, 1));
        assert_eq!(s.injection_sound_gain, 1.2);
        assert_eq!(s.latency_ms, 30);

        assert_eq!(sounds.len(), 2);
        assert_eq!(sounds[0].id, "abc");
        assert_eq!(sounds[0].name, "Rire");
        assert_eq!(sounds[0].category, "Memes");
        assert_eq!(sounds[0].hotkey_label, "Ctrl+1");
        assert_eq!((sounds[0].hotkey_key_code, sounds[0].hotkey_modifiers), (49, 1));
        assert_eq!(sounds[0].play_mode, None);
        assert_eq!(sounds[1].name, "klaxon");
        assert_eq!(sounds[1].play_mode, Some(PlayMode::Add));
        assert!(!sounds[0].resume);
        assert_eq!((sounds[0].start_ms, sounds[0].end_ms), (0, 0));
    }

    #[test]
    fn round_trip_playback_options() {
        let mut s = Sound::new("C:/sons/a.wav");
        s.resume = true;
        s.start_ms = 1500;
        s.end_ms = 4000;
        let mut bad = Sound::new("C:/sons/b.wav");
        bad.start_ms = 3000;
        bad.end_ms = 1000;
        let (_, sounds) = parse(&to_json(&AppSettings::default(), &[s.clone(), bad])).unwrap();
        assert_eq!(sounds[0], s);
        assert_eq!((sounds[1].start_ms, sounds[1].end_ms), (3000, 0));
    }

    #[test]
    fn round_trip() {
        let (s, sounds) = parse(DOTNET_JSON).unwrap();
        let (s2, sounds2) = parse(&to_json(&s, &sounds)).unwrap();
        assert_eq!(s, s2);
        assert_eq!(sounds, sounds2);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let (s, sounds) = parse("{}").unwrap();
        assert_eq!(s, AppSettings::default());
        assert!(sounds.is_empty());
    }

    #[test]
    fn load_prefers_own_file_and_skips_missing_sounds() {
        let dir = std::env::temp_dir().join(format!("soundboard-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(DOTNET_FILE), DOTNET_JSON).unwrap();

        let loaded = load_from(&dir);
        assert!(loaded.imported);
        assert_eq!(loaded.missing, 2); // les chemins de test n'existent pas
        assert_eq!(loaded.settings.latency_ms, 30);

        let wav = dir.join("son.wav");
        fs::write(&wav, b"").unwrap();
        save_to(&dir, &AppSettings::default(), &[Sound::new(&wav)]).unwrap();
        let loaded = load_from(&dir);
        assert!(!loaded.imported);
        assert_eq!(loaded.sounds.len(), 1);
        assert_eq!(loaded.sounds[0].name, "son");

        fs::remove_dir_all(&dir).unwrap();
    }
}

# Soundboard (Rust)

Portage en Rust de la soundboard C# (sans la reconnaissance vocale pour l'instant).

- Sons WAV / MP3 / OGG / FLAC, ajout par bouton ou glisser-déposer, dossiers, réordonnancement à la souris
- Modes de lecture Bascule / Parallèle / Maintien (global ou par son), volume par son
- Raccourcis clavier globaux (actifs sans le focus) et raccourci « Stop All »
- Sortie casque + injection dans le micro via un câble virtuel (VB-CABLE) pour Discord / TeamSpeak
- Configuration dans `~/.soundboard/config.rs.json` ; la config de la version C# (`config.net.json`)
  est importée au premier lancement, sans être modifiée

## Commandes

```powershell
cargo run            # lancer en mode debug (avec console pour les logs)
cargo run --release  # version optimisée, sans console
cargo test           # tests unitaires
```

L'exécutable release se trouve dans `target\release\soundboard.exe`.

## Organisation

| Module | Rôle |
|---|---|
| `model.rs` | Sons, bibliothèque, paramètres |
| `config.rs` | Lecture / écriture JSON (compatible avec la version C#) |
| `audio/` | Décodage (symphonia), mixage, flux cpal (casque, micro, câble virtuel) |
| `hotkeys/` | Hook clavier bas niveau Windows, libellés des touches |
| `ui/` | Interface egui : grille de sons, menus, fenêtres de dialogue, paramètres |

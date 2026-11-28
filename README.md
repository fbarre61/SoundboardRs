# Soundboard (Rust)

Portage en Rust de la soundboard C# (sans la reconnaissance vocale pour l'instant), pour
**Windows** et **Arch Linux** (KDE Plasma / Wayland).

- Sons WAV / MP3 / OGG / FLAC, ajout par bouton ou glisser-déposer, dossiers, réordonnancement à la souris
- Modes de lecture Bascule / Parallèle / Maintien (global ou par son), volume par son
- Raccourcis clavier globaux (actifs sans le focus) et raccourci « Stop All »
- Sortie casque + injection des sons dans le micro pour Discord / TeamSpeak
- Configuration dans `~/.soundboard/config.rs.json` ; la config de la version C# (`config.net.json`)
  est importée au premier lancement, sans être modifiée

## Windows

```powershell
cargo run --release  # version optimisée, sans console
```

L'exécutable se trouve dans `target\release\soundboard.exe`. Pour l'injection micro, installez
[VB-CABLE](https://vb-audio.com/Cable/), choisissez « CABLE Input » comme câble virtuel dans les
paramètres, puis « CABLE Output » comme micro dans Discord.

## Arch Linux

Installation :

```bash
git clone https://github.com/fbarre61/SoundboardRs.git
cd SoundboardRs/packaging/arch
makepkg -si
```

L'application apparaît ensuite dans le menu (« Soundboard ») et se lance aussi avec `soundboard-rs`.
Le paquet est compilé à partir du dernier commit de ce clone (aucun téléchargement : fonctionne
avec un dépôt privé). Mise à jour : `git pull && makepkg -si` dans le même dossier.
Désinstallation : `sudo pacman -R soundboard-rs-git`.

Particularités Linux :

- **Raccourcis globaux** : lus directement sur le clavier (`/dev/input`), sans bloquer les touches :
  un raccourci sur « P » n'empêche pas d'écrire « p » dans Discord. Il faut être dans le groupe
  `input` : `sudo usermod -aG input $USER`, puis se reconnecter. Les lettres suivent la disposition
  configurée dans KDE (AZERTY…).
  Sans ce droit, l'application se rabat sur le portail XDG `GlobalShortcuts` : KDE réserve alors
  les touches choisies à la soundboard (elles ne s'écrivent plus ailleurs). Ces raccourcis se
  gèrent dans *Configuration du système › Clavier › Raccourcis › Soundboard*.
- **Micro pour Discord** : en activant l'injection, l'application crée un micro virtuel PipeWire
  **« Soundboard Micro »** (votre voix + les sons) ; choisissez-le comme micro dans Discord.
  Il est retiré à la fermeture de l'application.
- **Fenêtre** : affichée via XWayland, car winit ne reçoit pas les fichiers glissés sous Wayland
  natif. `SOUNDBOARD_WAYLAND=1 soundboard-rs` force Wayland (plus net en mise à l'échelle
  fractionnaire, mais sans glisser-déposer depuis l'explorateur).
- **Ajout de sons** : sélecteur de fichiers natif via le portail XDG (`xdg-desktop-portal-kde`).
- La sortie casque et le micro réel se choisissent parmi les périphériques PipeWire.

## Développement

```bash
cargo run            # mode debug (avec console pour les logs)
cargo test           # tests unitaires
cargo check --target x86_64-unknown-linux-gnu   # vérifier la partie Linux depuis Windows
```

Binaire Linux depuis Windows (Docker Desktop, conteneur Arch ; modifications non commitées
comprises) : `.\packaging\docker\build-linux.ps1` (`-Test` pour lancer aussi les tests).
Résultat : `target\linux\soundboard-rs`.

Paquet Arch depuis Windows, même procédure que la CI (`archlinux:latest` + `makepkg`, tests
compris ; modifications non commitées incluses via un commit temporaire dans le conteneur) :
`.\packaging\docker\build-arch-package.ps1`. Résultat : `dist\soundboard-rs-git-*.pkg.tar.zst`,
à installer avec `sudo pacman -U`.

Chaque push lance une compilation Windows et un `makepkg` dans un conteneur Arch
(GitHub Actions) ; les binaires sont disponibles dans les artefacts du workflow.

## Organisation

| Module | Rôle |
|---|---|
| `model.rs` | Sons, bibliothèque, paramètres |
| `config.rs` | Lecture / écriture JSON (compatible avec la version C#) |
| `audio/` | Décodage (symphonia), mixage ; backends `streams.rs` (Windows, cpal) et `pulse.rs` (Linux, PipeWire) |
| `hotkeys/` | Raccourcis globaux : hook clavier Windows, portail XDG sous Linux (`portal.rs`), libellés des touches |
| `ui/` | Interface egui : grille de sons, menus, fenêtres de dialogue, paramètres |
| `packaging/` | PKGBUILD Arch, fichier `.desktop` et icône |

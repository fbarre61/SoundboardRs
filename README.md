# Soundboard (Rust)

Portage en Rust de la soundboard C# (sans la reconnaissance vocale pour l'instant), pour
**Windows** et **Arch Linux** (KDE Plasma / Wayland).

- Sons WAV / MP3 / OGG / FLAC, ajout par bouton ou glisser-déposer, dossiers, réordonnancement à la souris
- Modes de lecture Bascule / Parallèle / Maintien (global ou par son), volume par son
- Raccourcis clavier globaux (actifs sans le focus) et raccourci « Stop All »
- Sortie casque + injection des sons dans le micro pour Discord / TeamSpeak
- Recherche des nouvelles versions sur GitHub au démarrage puis toutes les 12 h (bandeau dans la
  fenêtre ; désactivable dans les paramètres). **Mettre à jour et redémarrer** télécharge la
  nouvelle version dans le format installé (MSI, exe portable, AppImage, paquet Arch
  `soundboard-rs` via `pkexec pacman -U`), vérifie la signature minisign de `SHA256SUMS.txt`
  et l'empreinte du fichier, ferme l'application puis la relance. Le paquet
  `soundboard-rs-git` et les compilations `cargo` se mettent à jour à la main.
- Configuration dans `~/.soundboard/config.rs.json` ; la config de la version C# (`config.net.json`)
  est importée au premier lancement, sans être modifiée

## Windows

Les versions publiées sont sur la page
[Releases](https://github.com/fbarre61/SoundboardRs/releases) :

- **Installateur** `soundboard-X.Y.Z-windows-x86_64.msi` : installe pour l'utilisateur seul, sans
  droits administrateur, dans `%LOCALAPPDATA%\Programs\Soundboard`, avec un raccourci dans le
  menu Démarrer. L'application apparaît dans *Paramètres › Applications* (désinstallation) ; le
  MSI d'une version plus récente remplace l'ancienne et ferme l'application si elle est ouverte.
  La configuration (`~/.soundboard`) est conservée à la désinstallation.
- **Portable** `soundboard-X.Y.Z-windows-x86_64.exe` : à lancer tel quel.

Depuis les sources :

```powershell
cargo run --release  # version optimisée, sans console
```

L'exécutable se trouve dans `target\release\soundboard.exe`. Pour l'injection micro, installez
[VB-CABLE](https://vb-audio.com/Cable/), choisissez « CABLE Input » comme câble virtuel dans les
paramètres, puis « CABLE Output » comme micro dans Discord.

## Linux

Les versions publiées sont sur la page
[Releases](https://github.com/fbarre61/SoundboardRs/releases) :

- **AppImage** (toutes distributions, glibc 2.35+) : télécharger
  `soundboard-X.Y.Z-linux-x86_64.AppImage`, `chmod +x`, lancer. Nécessite `fusermount`
  (paquet `fuse3` ou `fuse2`), PipeWire (`pactl` / `pacat`) et `xdg-desktop-portal`.
  Le fichier `.zsync` permet la mise à jour différentielle avec AppImageUpdate.
- **Arch Linux** : `sudo pacman -U soundboard-X.Y.Z-linux-x86_64.pkg.tar.zst`
  (paquet `soundboard-rs`).

`SHA256SUMS.txt` donne l'empreinte de chaque fichier : `sha256sum -c --ignore-missing SHA256SUMS.txt`.

## Arch Linux (dernier commit)

Installation depuis les sources :

```bash
git clone https://github.com/fbarre61/SoundboardRs.git
cd SoundboardRs/packaging/arch
makepkg -si
```

L'application apparaît ensuite dans le menu (« Soundboard ») et se lance aussi avec `soundboard-rs`.
Le paquet est compilé à partir du dernier commit de ce clone (aucun téléchargement : fonctionne
avec un dépôt privé). Mise à jour : `git pull && makepkg -si` dans le même dossier.
Désinstallation : `sudo pacman -R soundboard-rs-git`.

## Particularités Linux

Valables pour l'AppImage comme pour les paquets Arch :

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

MSI en local : `.\packaging\windows\build-msi.ps1` (après `cargo build --release`), résultat dans
`dist\`. Prérequis une fois : SDK .NET, `dotnet tool install --global wix --version 5.0.2` et
`wix extension add -g WixToolset.Util.wixext/5.0.2`.

### Publier une version

1. Changer `version` dans `Cargo.toml` (ex. `0.2.0`), `cargo check` pour mettre `Cargo.lock`
   à jour, commiter.
2. `git tag v0.2.0 && git push origin master v0.2.0`

Le workflow `release.yml` vérifie que le tag correspond à `Cargo.toml`, compile l'exe Windows et
son MSI (WiX 5, `packaging/windows/soundboard.wxs`),
l'AppImage (Ubuntu 22.04, `packaging/appimage/build-appimage.sh`) et le paquet Arch
(`packaging/arch-release/PKGBUILD`, depuis l'archive du tag), puis crée la release GitHub avec
`SHA256SUMS.txt`.

Signature (facultative pour l'instant, nécessaire pour la mise à jour automatique) : générer une
fois une clé sans mot de passe avec `minisign -G -W -p packaging/minisign.pub -s minisign.key`,
commiter `packaging/minisign.pub`, coller le contenu de `minisign.key` dans le secret GitHub
`MINISIGN_SECRET_KEY` (*Settings › Secrets and variables › Actions*), puis garder `minisign.key`
hors du dépôt. Le workflow ajoute alors `SHA256SUMS.txt.minisig`.

## Organisation

| Module | Rôle |
|---|---|
| `model.rs` | Sons, bibliothèque, paramètres |
| `config.rs` | Lecture / écriture JSON (compatible avec la version C#) |
| `audio/` | Décodage (symphonia), mixage ; backends `streams.rs` (Windows, cpal) et `pulse.rs` (Linux, PipeWire) |
| `hotkeys/` | Raccourcis globaux : hook clavier Windows, portail XDG sous Linux (`portal.rs`), libellés des touches |
| `ui/` | Interface egui : grille de sons, menus, fenêtres de dialogue, paramètres |
| `packaging/` | PKGBUILD Arch, fichier `.desktop` et icône |

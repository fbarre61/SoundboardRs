#!/bin/bash
# Même procédure que le job « arch » de .github/workflows/build.yml, lancée par
# build-arch-package.ps1 dans un conteneur archlinux:latest. Le dépôt est monté sur /repo.
set -euo pipefail

echo "== Outils de compilation"
pacman -Syu --noconfirm --needed base-devel git sudo

echo "== Copie du dépôt (sans target/ ni dist/)"
useradd -m builder
echo 'builder ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/builder
dest=/home/builder/SoundboardRs
mkdir -p "$dest"
tar -C /repo --exclude=./target --exclude=./dist -cf - . | tar -C "$dest" -xf -
cd "$dest"
git config --global --add safe.directory '*'
# Fins de ligne LF comme sur la CI (le dépôt Windows est extrait en CRLF).
git config core.autocrlf input
git add -A --renormalize
git add -A
# makepkg compile le dernier commit : les modifications en cours y sont placées, dans cette
# copie seulement (le dépôt d'origine n'est pas touché).
if ! git diff --cached --quiet; then
    git -c user.name=build -c user.email=build@localhost commit -qm "Compilation locale (modifications non commitées)"
    echo "   modifications non commitées incluses"
fi
git rm -rq --cached .
git reset -q --hard
chown -R builder: /home/builder

echo "== makepkg (PKGBUILD)"
cd "$dest/packaging/arch"
sudo -u builder makepkg --syncdeps --noconfirm
ls -l ./*.pkg.tar.zst

echo "== Contenu du paquet"
pacman -Qlp ./*.pkg.tar.zst

cp ./*.pkg.tar.zst /out/

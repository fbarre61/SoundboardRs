# Construit le paquet Arch (.pkg.tar.zst) depuis Windows avec Docker Desktop, en suivant la même
# procédure que le job « arch » de la CI GitHub (archlinux:latest + makepkg).
#
#   .\packaging\docker\build-arch-package.ps1
#
# Les modifications non commitées sont incluses (commit temporaire dans une copie du dépôt,
# à l'intérieur du conteneur). Résultat : dist\soundboard-rs-git-*.pkg.tar.zst
# Installation sur la machine Arch : sudo pacman -U soundboard-rs-git-*.pkg.tar.zst

# Pas d'ErrorActionPreference = 'Stop' : Docker écrit sa progression sur stderr, ce que
# PowerShell 5.1 prendrait pour une erreur. Le code de retour est vérifié à la place.
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$out = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $out | Out-Null
Get-ChildItem $out -Filter '*.pkg.tar.zst' | Remove-Item

docker run --rm `
    -v "${root}:/repo:ro" `
    -v "${out}:/out" `
    archlinux:latest bash /repo/packaging/docker/makepkg.sh
if ($LASTEXITCODE -ne 0) { throw "makepkg a échoué" }

Get-ChildItem $out -Filter '*.pkg.tar.zst' | Select-Object FullName, Length, LastWriteTime

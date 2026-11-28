#!/bin/bash
# Assemble l'AppImage à partir d'un binaire déjà compilé.
#
#   packaging/appimage/build-appimage.sh VERSION BINAIRE DOSSIER_SORTIE
#
# Produit DOSSIER_SORTIE/soundboard-VERSION-linux-x86_64.AppImage et, à côté, son .zsync
# (mises à jour différentielles par AppImageUpdate). L'outil appimagetool est pris dans
# $APPIMAGETOOL, sinon dans le PATH.
#
# Rien n'est embarqué à part le binaire : pactl / pacat (PipeWire), le portail XDG et les
# bibliothèques graphiques viennent du système, comme pour le paquet Arch.
set -euo pipefail

if [ $# -ne 3 ]; then
    echo "usage : $0 VERSION BINAIRE DOSSIER_SORTIE" >&2
    exit 2
fi
version=$1
binary=$2
outdir=$3

root=$(cd "$(dirname "$0")/../.." && pwd)
appid=io.github.fbarre61.Soundboard
arch=x86_64
name="soundboard-$version-linux-$arch.AppImage"
# Lu par AppImageUpdate : dernière release GitHub, fichier .zsync correspondant.
update_info="gh-releases-zsync|fbarre61|SoundboardRs|latest|soundboard-*-linux-$arch.AppImage.zsync"
tool=${APPIMAGETOOL:-appimagetool}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
appdir="$work/Soundboard.AppDir"

install -Dm755 "$binary" "$appdir/usr/bin/soundboard-rs"
install -Dm644 "$root/packaging/linux/$appid.desktop" -t "$appdir/usr/share/applications/"
install -Dm644 "$root/packaging/linux/$appid.svg" -t "$appdir/usr/share/icons/hicolor/scalable/apps/"
# appimagetool attend le .desktop et l'icône à la racine de l'AppDir. L'icône racine doit
# être un PNG (.DirIcon, lu par les gestionnaires de fichiers) : appimagetool crée .DirIcon
# à partir de ce PNG.
cp "$root/packaging/linux/$appid.desktop" "$appdir/"
rsvg-convert -w 256 -h 256 "$root/packaging/linux/$appid.svg" -o "$appdir/$appid.png"
install -Dm644 "$appdir/$appid.png" -t "$appdir/usr/share/icons/hicolor/256x256/apps/"

cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/soundboard-rs" "$@"
EOF
chmod 755 "$appdir/AppRun"

mkdir -p "$outdir"
outdir=$(cd "$outdir" && pwd)
# --no-appstream : pas de fichier metainfo AppStream pour l'instant.
ARCH=$arch "$tool" --no-appstream -u "$update_info" "$appdir" "$outdir/$name"

# appimagetool écrit le .zsync lui-même quand il trouve zsyncmake ; sinon, on le fait ici.
if [ ! -f "$outdir/$name.zsync" ]; then
    (cd "$outdir" && zsyncmake -u "$name" -o "$name.zsync" "$name")
fi

ls -l "$outdir/$name" "$outdir/$name.zsync"

#!/bin/sh
# Installs Noted for the current user: the binary, its icon and a launcher entry.
# Usage: ./install.sh [icon]   where icon is quill (default), caret, page or check.
# Run from a checkout, it builds Noted; piped from curl, it downloads the newest release.
set -eu
icon=${1:-quill}
data=${XDG_DATA_HOME:-$HOME/.local/share}
dir=$(dirname "$0")

if grep -qs '^name = "noted"$' "$dir/Cargo.toml"; then
    cargo install --path "$dir" --locked
    bin=${CARGO_HOME:-$HOME/.cargo}/bin/noted
else
    if [ "$(uname -sm)" != "Linux x86_64" ]; then
        echo "Releases are built for x86-64 Linux only. Build Noted from source instead: run ./install.sh in a checkout." >&2
        exit 1
    fi
    dir=$(mktemp -d)
    trap 'rm -rf "$dir"' EXIT
    curl -fsSL https://github.com/DjakeDjone/noted/releases/latest/download/noted-x86_64-linux.tar.gz | tar -xz -C "$dir"
    bin=$HOME/.local/bin/noted
    install -Dm755 "$dir/noted" "$bin"
fi

install -Dm644 "$dir/assets/icons/$icon.svg" "$data/icons/hicolor/scalable/apps/noted.svg"
# Opened from the launcher, notes live in ~/Notes.
mkdir -p "$HOME/Notes"
install -Dm644 /dev/stdin "$data/applications/noted.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Noted
Comment=Write Markdown notes
Exec=$bin %f
Path=$HOME/Notes
Icon=noted
Terminal=false
Categories=Office;TextEditor;
MimeType=text/markdown;
StartupWMClass=noted
DESKTOP
update-desktop-database -q "$data/applications" 2>/dev/null || true
# The user hicolor folder has no index.theme, so the cache needs -f -t; launchers read a stale one.
gtk-update-icon-cache -q -f -t "$data/icons/hicolor" 2>/dev/null || true
echo "Installed Noted with the $icon icon."
case ":$PATH:" in
    *":$(dirname "$bin"):"*) ;;
    *) echo "Add $(dirname "$bin") to your PATH to run noted from a terminal." ;;
esac

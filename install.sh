#!/bin/sh
# Installs Noted for the current user: the binary, its icon and a launcher entry.
# Usage: ./install.sh [icon]   where icon is quill (default), caret, page or check.
set -eu
cd "$(dirname "$0")"
icon=${1:-quill}
data=${XDG_DATA_HOME:-$HOME/.local/share}

cargo install --path . --locked
install -Dm644 "assets/icons/$icon.svg" "$data/icons/hicolor/scalable/apps/noted.svg"
# Opened from the launcher, notes live in ~/Notes.
mkdir -p "$HOME/Notes"
install -Dm644 /dev/stdin "$data/applications/noted.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Noted
Comment=Write Markdown notes
Exec=${CARGO_HOME:-$HOME/.cargo}/bin/noted %f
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

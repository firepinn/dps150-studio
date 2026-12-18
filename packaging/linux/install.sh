#!/bin/sh
# Installs DPS150 Studio for the current user: the program in ~/.local/bin, its
# icons and its menu entry. The menu entry is also how Wayland desktops find
# the window's icon. Run with --uninstall to remove it again.
set -e
here=$(cd "$(dirname "$0")" && pwd)
bin=${XDG_BIN_HOME:-$HOME/.local/bin}
data=${XDG_DATA_HOME:-$HOME/.local/share}
name=dps150-studio
# Icons sit next to this script in a release, and in the crate in the repo.
icons=$here/icons
[ -d "$icons" ] || icons=$here/../../crates/dps150-studio/assets/icon
if [ "$1" = "--uninstall" ]; then
  rm -f "$bin/$name" "$data/applications/$name.desktop"
  for s in 16 24 32 48 64 128 256 512; do rm -f "$data/icons/hicolor/${s}x${s}/apps/$name.png"; done
  rm -f "$data/icons/hicolor/scalable/apps/$name.svg"
else
  exe=${1:-$here/$name}
  [ -f "$exe" ] || { echo "usage: $0 [path/to/$name] | --uninstall" >&2; exit 1; }
  install -Dm755 "$exe" "$bin/$name"
  for s in 16 24 32 48 64 128 256 512; do
    install -Dm644 "$icons/icon-$s.png" "$data/icons/hicolor/${s}x${s}/apps/$name.png"
  done
  install -Dm644 "$icons/icon.svg" "$data/icons/hicolor/scalable/apps/$name.svg"
  install -Dm644 "$here/$name.desktop" "$data/applications/$name.desktop"
fi
command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" || true

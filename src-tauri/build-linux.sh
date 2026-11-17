#!/usr/bin/env bash
# PopupMessenger Linux build: AppImage, and a .deb that ships that AppImage.
# Usage:  ./build-linux.sh [--bundles appimage,deb[,rpm]] [--debug] [extra tauri build args]
#
# The .deb is not Tauri's own: it installs the AppImage as
#   /opt/popup-messenger/PopupMessenger.AppImage   (+ /usr/bin/popup-messenger launcher)
# with a menu entry, and /etc/xdg/autostart/PopupMessenger.desktop so it starts at
# login for every user (each user can turn it off in Settings).
# The AppImage on its own registers itself in ~/.config/autostart on first run.
#
# System packages (Debian/Ubuntu):
#   sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file \
#     libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(dirname "$SCRIPT_DIR")"

BUNDLES="appimage,deb"
PROFILE="release"
EXTRA=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bundles) BUNDLES="$2"; shift 2 ;;
    --debug)   PROFILE="debug"; EXTRA+=("--debug"); shift ;;
    *)         EXTRA+=("$1"); shift ;;
  esac
done

for cmd in cargo node npm; do
  command -v "$cmd" >/dev/null 2>&1 || { echo "'$cmd' not found. Install Rust (stable) and Node.js first." >&2; exit 1; }
done
if command -v pkg-config >/dev/null 2>&1 && ! pkg-config --exists webkit2gtk-4.1; then
  echo "webkit2gtk-4.1 development files not found. See the package list at the top of this script." >&2
  exit 1
fi

# The .deb is built from the AppImage; Tauri builds everything else.
WANT_DEB=0
TAURI_BUNDLES=()
IFS=',' read -ra REQ <<< "$BUNDLES"
for b in "${REQ[@]}"; do
  case "$b" in
    deb) WANT_DEB=1 ;;
    "") ;;
    *) TAURI_BUNDLES+=("$b") ;;
  esac
done
if (( WANT_DEB )) && [[ ! " ${TAURI_BUNDLES[*]-} " == *" appimage "* ]]; then
  TAURI_BUNDLES+=("appimage")
fi
(( WANT_DEB )) && { command -v dpkg-deb >/dev/null 2>&1 || { echo "'dpkg-deb' not found (needed for the .deb)." >&2; exit 1; }; }

cd "$ROOT"
[[ -d node_modules ]] || npm install

JOINED="$(IFS=,; echo "${TAURI_BUNDLES[*]}")"
npx tauri build --bundles "$JOINED" ${EXTRA[@]+"${EXTRA[@]}"}

BUNDLE_DIR="${CARGO_TARGET_DIR:-$SCRIPT_DIR/target}/$PROFILE/bundle"

if (( WANT_DEB )); then
  VERSION="$(node -p "require('$SCRIPT_DIR/tauri.conf.json').version")"
  ARCH="$(dpkg --print-architecture)"
  APPIMAGE="$(find "$BUNDLE_DIR/appimage" -maxdepth 1 -name "*_${VERSION}_*.AppImage" -print -quit)"
  [[ -n "$APPIMAGE" ]] || { echo "AppImage for $VERSION not found in $BUNDLE_DIR/appimage" >&2; exit 1; }

  L="$SCRIPT_DIR/linux"
  STAGE="$(mktemp -d)"
  trap 'rm -rf "$STAGE"' EXIT
  chmod 755 "$STAGE"
  install -Dm755 "$APPIMAGE"                       "$STAGE/opt/popup-messenger/PopupMessenger.AppImage"
  install -Dm755 "$L/popup-messenger.sh"           "$STAGE/usr/bin/popup-messenger"
  install -Dm644 "$L/popup-messenger.desktop"      "$STAGE/usr/share/applications/popup-messenger.desktop"
  install -Dm644 "$L/PopupMessenger-autostart.desktop" "$STAGE/etc/xdg/autostart/PopupMessenger.desktop"
  install -Dm644 "$SCRIPT_DIR/icons/128x128.png"   "$STAGE/usr/share/icons/hicolor/128x128/apps/popup-messenger.png"
  install -Dm644 "$SCRIPT_DIR/icons/32x32.png"     "$STAGE/usr/share/icons/hicolor/32x32/apps/popup-messenger.png"
  install -d "$STAGE/DEBIAN"
  install -m755 "$L/debian/postinst" "$L/debian/postrm" "$STAGE/DEBIAN/"
  SIZE="$(du -sk --exclude=DEBIAN "$STAGE" | cut -f1)"
  sed -e "s/@VERSION@/$VERSION/" -e "s/@ARCH@/$ARCH/" -e "s/@SIZE@/$SIZE/" "$L/debian/control" > "$STAGE/DEBIAN/control"
  # An admin who edits the system autostart entry (e.g. Hidden=true) keeps it on upgrade.
  echo "/etc/xdg/autostart/PopupMessenger.desktop" > "$STAGE/DEBIAN/conffiles"

  mkdir -p "$BUNDLE_DIR/deb"
  DEB="$BUNDLE_DIR/deb/popup-messenger_${VERSION}_${ARCH}.deb"
  dpkg-deb --root-owner-group -Zxz --build "$STAGE" "$DEB" >/dev/null
fi

echo
echo "Build complete. Packages:"
find "$BUNDLE_DIR" -maxdepth 2 -type f \( -name '*.deb' -o -name '*.rpm' -o -name '*.AppImage' \) -print | sed 's/^/  /'

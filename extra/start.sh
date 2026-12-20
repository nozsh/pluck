#!/bin/bash
APP_DIR="$(dirname "$(readlink -f "$0")")"
cd "$APP_DIR" || exit 1

ICON_NAME="pluck-rounded-512x512.png"
ICON_URL="https://raw.githubusercontent.com/nozsh/pluck/refs/heads/main/src-tauri/icons/icon.png"
DESKTOP_FILE="$HOME/.local/share/applications/pluck.desktop"

if [[ ! -f "$ICON_NAME" ]]; then
    curl  -fsSL "$ICON_URL" -o "$ICON_NAME" --connect-timeout 3
fi

if [[ ! -f "$DESKTOP_FILE" ]]; then
    mkdir -p "$(dirname "$DESKTOP_FILE")"
    cat <<EOF > "$DESKTOP_FILE"
[Desktop Entry]
Type=Application
Name=Pluck
Exec="$APP_DIR/start.sh"
Icon=$APP_DIR/$ICON_NAME
Terminal=false
Categories=AudioVideo;Video;TV;
EOF
  update-desktop-database ~/.local/share/applications || true
fi

(
  for v in $(compgen -e); do
    case "${v,,}" in
      *proxy*|*socks*) unset "$v" ;;
    esac
  done
  unset LD_PRELOAD
  exec ./pluck "$@"
)

#!/bin/bash
APP_DIR="$(dirname "$(readlink -f "$0")")"
cd "$APP_DIR" || exit 1

# разбираем служебные флаги скрипта и оставляем остальные аргументы для бинарника
SKIP_DESKTOP=0
PLUCK_ARGS=()
for arg in "$@"; do
    if [[ "$arg" == "--no-desktop" ]]; then
        SKIP_DESKTOP=1
    else
        PLUCK_ARGS+=("$arg")
    fi
done

if [[ "$SKIP_DESKTOP" -eq 0 ]]; then
    ICON_NAME="pluck-rounded-512x512.png"
    ICON_URL="https://raw.githubusercontent.com/nozsh/pluck/refs/heads/main/src-tauri/icons/icon.png"
    DESKTOP_FILE="$HOME/.local/share/applications/pluck.desktop"

    if [[ ! -f "$ICON_NAME" ]]; then
        curl -fsSL "$ICON_URL" -o "$ICON_NAME" --connect-timeout 3 --max-time 10
    fi

    # xdg-mime не снимает кавычки при проверке Exec, поэтому оборачиваем путь только при наличии пробелов
    EXEC_CMD="$APP_DIR/start.sh"
    if [[ "$EXEC_CMD" == *[[:space:]]* ]]; then
        EXEC_CMD="\"$EXEC_CMD\""
    fi

    DESKTOP_CONTENT=$(cat <<EOF
[Desktop Entry]
Type=Application
Name=Pluck
Exec=$EXEC_CMD %u
Icon=$APP_DIR/$ICON_NAME
Terminal=false
MimeType=x-scheme-handler/pluck;
Categories=AudioVideo;Video;TV;
EOF
)

    # перезаписываем файл только если его нет или изменился путь/содержимое
    if [[ ! -f "$DESKTOP_FILE" || "$(<"$DESKTOP_FILE")" != "$DESKTOP_CONTENT" ]]; then
        mkdir -p "$(dirname "$DESKTOP_FILE")"
        printf '%s\n' "$DESKTOP_CONTENT" > "$DESKTOP_FILE"
        update-desktop-database ~/.local/share/applications || true
        xdg-mime default pluck.desktop x-scheme-handler/pluck || true
    fi
fi

# чистим прокси и LD_PRELOAD прямо в текущем процессе, чтобы exec заменил bash без лишнего subshell
for v in $(compgen -e); do
    case "${v,,}" in
        *proxy*|*socks*) unset "$v" ;;
    esac
done
unset LD_PRELOAD

# маркеры для updater.rs: при самообновлении перезапускать приложение через start.sh
export PLUCK_VIA_START_SH=1
if [[ "$SKIP_DESKTOP" -eq 1 ]]; then
    export PLUCK_NO_DESKTOP=1
else
    unset PLUCK_NO_DESKTOP
fi

exec ./pluck "${PLUCK_ARGS[@]}"

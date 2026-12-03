#!/bin/sh
# Installs ASCII Protein Wallpaper for the current user. Nothing needs admin rights.
#   sh install.sh            install, start, and start at every login
#   sh install.sh --remove   stop and remove it
set -eu

NAME=ascii-protein-wallpaper
FROM="${APW_FROM:-https://github.com/DomFico/$NAME/releases/latest/download}"
DIR="${APW_DIR:-$HOME/.local/bin}"

fail() { echo "$*" >&2; exit 1; }

main() {
    BIN="$DIR/$NAME"
    if [ "${1:-}" = "--remove" ]; then
        [ -x "$BIN" ] || fail "It is not installed in $DIR."
        "$BIN" stop 2>/dev/null || true
        "$BIN" uninstall || true
        rm -f "$BIN"
        echo "Removed. Settings and saved proteins are still in:"
        echo "  ${XDG_CONFIG_HOME:-$HOME/.config}/$NAME"
        echo "  ${XDG_CACHE_HOME:-$HOME/.cache}/$NAME"
        return
    fi

    [ "$(uname -s)" = Linux ] || fail "Sorry, this only works on Linux so far."
    case "$(uname -m)" in
        x86_64 | amd64) ARCH=x86_64 ;;
        aarch64 | arm64) ARCH=aarch64 ;;
        *) fail "Sorry, there is no download for this kind of computer ($(uname -m))." ;;
    esac
    [ "${XDG_SESSION_TYPE:-}" != wayland ] || fail "You are using Wayland, which does not work yet.
On Ubuntu: log out, click the gear on the login screen, and pick \"Ubuntu on Xorg\"."
    command -v curl >/dev/null || fail "Please install curl first."
    command -v fc-match >/dev/null || fail "Please install fontconfig first."

    TMP="$(mktemp -d)"
    trap 'rm -rf "$TMP"' EXIT
    FILE="$NAME-linux-$ARCH.tar.gz"
    echo "Downloading..."
    curl -fsSL "$FROM/$FILE" -o "$TMP/$FILE" || fail "The download failed. Please try again later."
    curl -fsSL "$FROM/$FILE.sha256" -o "$TMP/$FILE.sha256" || fail "The download failed. Please try again later."
    (cd "$TMP" && sha256sum -c "$FILE.sha256" >/dev/null 2>&1) || fail "The download was damaged. Please try again."
    tar -xzf "$TMP/$FILE" -C "$TMP"

    mkdir -p "$DIR"
    # Stop an older copy so the new one can start.
    "$TMP/$NAME" stop 2>/dev/null && sleep 1 || true
    # Moving into place is safe even while the old file is in use.
    cp "$TMP/$NAME" "$BIN.new"
    chmod 755 "$BIN.new"
    mv -f "$BIN.new" "$BIN"
    "$BIN" install >/dev/null

    if [ -n "${DISPLAY:-}" ]; then
        LOG="$TMP/log"
        setsid "$BIN" >"$LOG" 2>&1 </dev/null &
        PID=$!
        sleep 2
        kill -0 "$PID" 2>/dev/null || fail "Installed, but it could not start: $(cat "$LOG")"
        echo "Done. Your protein is on the desktop."
    else
        echo "Installed. It will start when you log in."
    fi
    case ":$PATH:" in
        *":$DIR:"*) echo "Stop it any time with: $NAME stop" ;;
        *) echo "Stop it any time with: $BIN stop" ;;
    esac
}

# Runs only once the whole file has arrived.
main "$@"

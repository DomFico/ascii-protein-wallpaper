#!/bin/sh
# Installs ASCII Protein Wallpaper for the current user. Nothing needs admin rights.
#   sh install.sh            install, start, and start at every login
#   sh install.sh --remove   stop and remove it
set -eu

NAME=ascii-protein-wallpaper
FROM="${APW_FROM:-https://github.com/DomFico/$NAME/releases/latest/download}"
DIR="${APW_DIR:-$HOME/.local/bin}"

fail() { echo "$*" >&2; exit 1; }

check() { if command -v sha256sum >/dev/null; then sha256sum -c "$1"; else shasum -a 256 -c "$1"; fi; }

# Start it in the background, free of this terminal.
start() { if command -v setsid >/dev/null; then exec setsid "$1"; else exec nohup "$1"; fi; }

MARK="# added by $NAME"

# The file this person's terminal reads when it opens.
profile() {
    case "${SHELL:-}" in
        */zsh) echo "${ZDOTDIR:-$HOME}/.zshrc" ;;
        */bash) if [ "$(uname -s)" = Darwin ]; then echo "$HOME/.bash_profile"; else echo "$HOME/.bashrc"; fi ;;
    esac
}

# Make the short name work in the terminal, and say how to stop the wallpaper.
name_it() {
    case ":$PATH:" in *":$DIR:"*) echo "Stop it any time with: $NAME stop"; return ;; esac
    # A link in a folder the terminal already knows works right away.
    for D in /opt/homebrew/bin /usr/local/bin; do
        case ":$PATH:" in *":$D:"*) ;; *) continue ;; esac
        if [ -w "$D" ] && { [ ! -e "$D/$NAME" ] || [ "$(readlink "$D/$NAME")" = "$BIN" ]; } && ln -sf "$BIN" "$D/$NAME" 2>/dev/null; then
            echo "Stop it any time with: $NAME stop"
            return
        fi
    done
    P="$(profile)"
    if [ -n "$P" ] && { grep -qsF "$MARK" "$P" || printf '\nexport PATH="%s:$PATH" %s\n' "$DIR" "$MARK" >>"$P"; } 2>/dev/null; then
        echo "Stop it any time with: $NAME stop"
        echo "That works in new terminal windows (a line was added to $P)."
        echo "In this window, use: $BIN stop"
    else
        echo "Stop it any time with: $BIN stop"
    fi
}

unname_it() {
    for D in /opt/homebrew/bin /usr/local/bin; do
        if [ "$(readlink "$D/$NAME" 2>/dev/null)" = "$BIN" ]; then rm -f "$D/$NAME" 2>/dev/null || true; fi
    done
    P="$(profile)"
    if [ -n "$P" ] && grep -qsF "$MARK" "$P"; then
        # Written back in place, so links and permissions stay as they were.
        grep -vF "$MARK" "$P" >"$P.apw" || true
        cat "$P.apw" >"$P"
        rm -f "$P.apw"
    fi
}

main() {
    BIN="$DIR/$NAME"
    if [ "${1:-}" = "--remove" ]; then
        [ -x "$BIN" ] || fail "It is not installed in $DIR."
        "$BIN" stop 2>/dev/null || true
        "$BIN" uninstall || true
        rm -f "$BIN"
        unname_it
        echo "Removed. Settings and saved proteins are still in:"
        echo "  ${XDG_CONFIG_HOME:-$HOME/.config}/$NAME"
        echo "  ${XDG_CACHE_HOME:-$HOME/.cache}/$NAME"
        return
    fi

    case "$(uname -s)" in
        Linux) OS=linux ;;
        Darwin) OS=mac ;;
        *) fail "Sorry, this only works on Linux, macOS and Windows. On Windows, see the README for its command." ;;
    esac
    case "$(uname -m)" in
        x86_64 | amd64) ARCH=x86_64 ;;
        aarch64 | arm64) ARCH=aarch64 ;;
        *) fail "Sorry, there is no download for this kind of computer ($(uname -m))." ;;
    esac
    [ "$OS" = mac ] || [ "${XDG_SESSION_TYPE:-}" != wayland ] || fail "You are using Wayland, which does not work yet.
On Ubuntu: log out, click the gear on the login screen, and pick \"Ubuntu on Xorg\"."
    command -v curl >/dev/null || fail "Please install curl first."
    [ "$OS" = mac ] || command -v fc-match >/dev/null || fail "Please install fontconfig first."

    TMP="$(mktemp -d)"
    trap 'rm -rf "$TMP"' EXIT
    FILE="$NAME-$OS-$ARCH.tar.gz"
    echo "Downloading..."
    curl -fsSL "$FROM/$FILE" -o "$TMP/$FILE" || fail "The download failed. Please try again later."
    curl -fsSL "$FROM/$FILE.sha256" -o "$TMP/$FILE.sha256" || fail "The download failed. Please try again later."
    (cd "$TMP" && check "$FILE.sha256" >/dev/null 2>&1) || fail "The download was damaged. Please try again."
    tar -xzf "$TMP/$FILE" -C "$TMP"

    mkdir -p "$DIR"
    # Stop an older copy so the new one can start.
    "$TMP/$NAME" stop 2>/dev/null && sleep 1 || true
    # Moving into place is safe even while the old file is in use.
    cp "$TMP/$NAME" "$BIN.new"
    chmod 755 "$BIN.new"
    mv -f "$BIN.new" "$BIN"
    "$BIN" install >/dev/null

    if [ "$OS" = mac ] || [ -n "${DISPLAY:-}" ]; then
        LOG="$TMP/log"
        start "$BIN" >"$LOG" 2>&1 </dev/null &
        PID=$!
        sleep 2
        kill -0 "$PID" 2>/dev/null || fail "Installed, but it could not start: $(cat "$LOG")"
        echo "Done. Your protein is on the desktop."
    else
        echo "Installed. It will start when you log in."
    fi
    name_it
    echo "Start it again with: $NAME start"
}

# Runs only once the whole file has arrived.
main "$@"

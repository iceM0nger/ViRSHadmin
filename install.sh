#!/usr/bin/env bash
# Install ViRSHadmin: binary, .desktop file, icon and the web UI user service.
#   ./install.sh               -> per user, into ~/.local   (no root)
#   sudo ./install.sh --system -> system wide, into /usr/local
#   ./install.sh --uninstall   (add --system for the system-wide copy)
set -euo pipefail

APP_ID=io.github.icem0nger.ViRSHadmin
cd "$(dirname "$0")"

prefix="${HOME}/.local"
uninstall=0
for arg in "$@"; do
    case "$arg" in
        --system) prefix=/usr/local ;;
        --uninstall) uninstall=1 ;;
        -h|--help) sed -n '2,5p' "$0"; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 1 ;;
    esac
done

bin="$prefix/bin/virshadmin"
desktop="$prefix/share/applications/$APP_ID.desktop"
icon="$prefix/share/icons/hicolor/scalable/apps/$APP_ID.svg"
if [ "$prefix" = /usr/local ]; then
    unit=/usr/local/lib/systemd/user/virshadmin-web.service
else
    unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/virshadmin-web.service"
fi

refresh() {
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
    command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t -f "$prefix/share/icons/hicolor" || true
}

if [ "$uninstall" = 1 ]; then
    rm -fv "$bin" "$desktop" "$icon" "$unit"
    refresh
    exit 0
fi

# Use a prebuilt binary next to this script (release tarball) or build one.
src=./virshadmin
if [ ! -x "$src" ]; then
    src=target/release/virshadmin
    if [ ! -x "$src" ] || [ -n "$(find src Cargo.toml -newer "$src" 2>/dev/null | head -1)" ]; then
        cargo build --release
    fi
fi

install -Dm755 "$src" "$bin"
install -Dm644 "data/$APP_ID.desktop" "$desktop"
# absolute Exec so the launcher works even when $prefix/bin isn't on PATH
sed -i "s|^Exec=.*|Exec=$bin|" "$desktop"
install -Dm644 "data/icons/$APP_ID.svg" "$icon"
install -Dm644 data/virshadmin-web.service "$unit"
sed -i "s|^ExecStart=.*|ExecStart=$bin --web|" "$unit"
refresh

echo "Installed ViRSHadmin to $prefix"
echo "Web UI only, as a service:  systemctl --user enable --now virshadmin-web"
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "Note: $prefix/bin is not on your PATH, so the launcher may not find virshadmin." ;;
esac

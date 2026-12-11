#!/usr/bin/env bash
# Install ViRSHadmin.
#   ./install.sh               -> for you, into ~/.local (no root): app, launcher entry, icon
#   sudo ./install.sh --system -> system wide, into /usr/local, plus the web UI server
#                                 service (virshadmin-web) and its "virshadmin" user
#   sudo ./install.sh --policy -> only the password-window text for your ~/.local copy
#                                 (so it says why it asks when you show root's disk activity)
#   ./install.sh --uninstall   (add --system for the system-wide copy)
set -euo pipefail

APP_ID=io.github.icem0nger.ViRSHadmin
cd "$(dirname "$0")"

prefix="${HOME}/.local"
system=0
uninstall=0
policy_only=0
for arg in "$@"; do
    case "$arg" in
        --system) prefix=/usr/local; system=1 ;;
        --uninstall) uninstall=1 ;;
        --policy) policy_only=1 ;;
        -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 1 ;;
    esac
done

bin="$prefix/bin/virshadmin"
desktop="$prefix/share/applications/$APP_ID.desktop"
icon="$prefix/share/icons/hicolor/scalable/apps/$APP_ID.svg"
unit=/etc/systemd/system/virshadmin-web.service
sysusers=/etc/sysusers.d/virshadmin.conf
# left over from 0.1.0, which had a per-user service instead of the tray
old_user_unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/virshadmin-web.service"
autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/$APP_ID.desktop"
policy=/usr/share/polkit-1/actions/$APP_ID.policy

# the polkit action: the password window then says why it's asked
install_policy() {
    install -Dm644 "data/$APP_ID.policy" "$policy"
    sed -i "s|@BIN@|$1|" "$policy"
    echo "Password window text installed for $1"
}

if [ "$policy_only" = 1 ]; then
    [ "$(id -u)" = 0 ] || { echo "run it with sudo: sudo ./install.sh --policy" >&2; exit 1; }
    user_home=$(getent passwd "${SUDO_USER:-root}" | cut -d: -f6)
    install_policy "$user_home/.local/bin/virshadmin"
    exit 0
fi

refresh() {
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
    command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t -f "$prefix/share/icons/hicolor" || true
}

remove_old_user_unit() {
    if [ -f "$old_user_unit" ]; then
        systemctl --user disable --now virshadmin-web.service 2>/dev/null || true
        rm -f "$old_user_unit"
        systemctl --user daemon-reload 2>/dev/null || true
        echo "Removed the old per-user web service (the tray icon does its job now)."
    fi
}

if [ "$uninstall" = 1 ]; then
    if [ "$system" = 1 ]; then
        systemctl disable --now virshadmin-web.service 2>/dev/null || true
        rm -fv "$unit" "$sysusers" "$policy"
        systemctl daemon-reload 2>/dev/null || true
        echo "Kept the virshadmin user and /var/lib/virshadmin (remove with: userdel virshadmin; rm -r /var/lib/virshadmin)"
    else
        remove_old_user_unit
        rm -fv "$autostart"
    fi
    rm -fv "$bin" "$desktop" "$icon"
    refresh
    exit 0
fi

# Use a prebuilt binary next to this script (release tarball) or build one.
src=./virshadmin
if [ ! -x "$src" ]; then
    src=target/release/virshadmin
    if [ ! -x "$src" ] || [ -n "$(find src Cargo.toml -newer "$src" 2>/dev/null | head -1)" ]; then
        if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ]; then
            sudo -u "$SUDO_USER" cargo build --release   # don't leave root-owned files in target/
        else
            cargo build --release
        fi
    fi
fi

install -Dm755 "$src" "$bin"
install -Dm644 "data/$APP_ID.desktop" "$desktop"
# absolute Exec so the launcher works even when $prefix/bin isn't on PATH
sed -i "s|^Exec=.*|Exec=$bin|" "$desktop"
install -Dm644 "data/icons/$APP_ID.svg" "$icon"
refresh

if [ "$system" = 1 ]; then
    install_policy "$bin"
    install -Dm644 data/virshadmin.sysusers "$sysusers"
    install -Dm644 data/virshadmin-web.service "$unit"
    sed -i "s|^ExecStart=[^ ]*|ExecStart=$bin|" "$unit"
    if command -v systemd-sysusers >/dev/null; then
        getent group libvirt >/dev/null || echo "Note: no 'libvirt' group yet; install libvirt, then run: systemd-sysusers"
        systemd-sysusers "$sysusers" || true
        systemctl daemon-reload || true
    fi
    echo "Installed ViRSHadmin to $prefix"
    echo "Web UI server (optional):  systemctl enable --now virshadmin-web"
    echo "                           journalctl -u virshadmin-web   # first-start password"
else
    remove_old_user_unit
    echo "Installed ViRSHadmin to $prefix"
    echo "Keep the web UI up after login: Settings → Running in the background → Start with the desktop"
    [ -f "$policy" ] || [ -n "${VIRSHADMIN_SETUP:-}" ] || echo "Optional: sudo ./install.sh --policy   # the password window then says why ViRSHadmin asks (Disks → Show all programs)"
    case ":$PATH:" in
        *":$prefix/bin:"*) ;;
        *) echo "Note: $prefix/bin is not on your PATH, so the launcher may not find virshadmin." ;;
    esac
fi

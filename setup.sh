#!/usr/bin/env bash
# Compile and install ViRSHadmin in one go.
#   ./setup.sh            -> checks what's needed, compiles, installs to ~/.local
#   ./setup.sh --system   -> same, but installs system-wide to /usr/local (asks for sudo)
#   ./setup.sh --run      -> also starts ViRSHadmin when done
#   ./setup.sh --yes      -> don't ask, answer yes (installs missing packages with pala)
#   ./setup.sh --no-policy  skip the password-window text (sudo ./install.sh --policy)
# Run it as yourself, not with sudo: it asks for sudo only for the steps that need it.
set -euo pipefail
cd "$(dirname "$0")"

system=0 run=0 yes=0 policy=1
for arg in "$@"; do
    case "$arg" in
        --system) system=1 ;;
        --run) run=1 ;;
        --yes|-y) yes=1 ;;
        --no-policy) policy=0 ;;
        -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
        *) echo "unknown option: $arg (see ./setup.sh --help)" >&2; exit 1 ;;
    esac
done

if [ "$(id -u)" = 0 ]; then
    echo "Run it as yourself, without sudo: ./setup.sh (it asks for sudo when it needs it)." >&2
    exit 1
fi

bold=$'\e[1m' green=$'\e[32m' yellow=$'\e[33m' red=$'\e[31m' off=$'\e[0m'
[ -t 1 ] || { bold= green= yellow= red= off=; }
step() { echo; echo "${bold}==> $*${off}"; }
ok()   { echo "  ${green}✓${off} $*"; }
warn() { echo "  ${yellow}!${off} $*"; }
ask()  { # ask "question" -> 0 for yes
    [ "$yes" = 1 ] && return 0
    [ -t 0 ] || return 1
    local a; read -r -p "  $1 [Y/n] " a
    [ -z "$a" ] || [[ "$a" =~ ^[Yy] ]]
}

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
echo "${bold}ViRSHadmin $version${off}: compile and install"

# ---------------------------------------------------------------- 1. needs
step "Checking what's needed"
missing=()
need_cmd() { # command package
    if command -v "$1" >/dev/null; then ok "$1"; else warn "$1 missing (package $2)"; missing+=("$2"); fi
}
need_lib() { # pkg-config name package
    if command -v pkg-config >/dev/null && pkg-config --exists "$1"; then ok "$1 $(pkg-config --modversion "$1")"; else warn "$1 missing (package $2)"; missing+=("$2"); fi
}
need_cmd cargo rust
need_cmd pkg-config pkgconf
need_cmd cc gcc
need_lib gtk4 gtk4
need_lib libadwaita-1 libadwaita
need_lib libvirt libvirt
# not needed to build, but used by the app
for opt in "remote-viewer:virt-viewer:opens VM screens" "pkexec:polkit:saving hooks, Show all programs"; do
    IFS=: read -r c p why <<<"$opt"
    if command -v "$c" >/dev/null; then ok "$c"; else warn "$c not found (package $p, for $why)"; missing+=("$p"); fi
done

if [ "${#missing[@]}" -gt 0 ]; then
    mapfile -t missing < <(printf '%s\n' "${missing[@]}" | sort -u)
    echo "  To install them: pala -S --needed ${missing[*]}"
    if command -v pala >/dev/null && ask "Install them now with pala?"; then
        sudo pala -S --needed "${missing[@]}"
    fi
    # building can't go on without these
    for c in cargo pkg-config cc; do
        command -v "$c" >/dev/null || { echo "${red}$c is still missing, stopping.${off}" >&2; exit 1; }
    done
    for l in gtk4 libadwaita-1 libvirt; do
        pkg-config --exists "$l" || { echo "${red}$l is still missing, stopping.${off}" >&2; exit 1; }
    done
fi

# ---------------------------------------------------------------- 2. compile
step "Compiling (release build, the first time takes a few minutes)"
cargo build --release --locked
ok "built target/release/virshadmin ($(du -h target/release/virshadmin | cut -f1))"

# ---------------------------------------------------------------- 3. install
if [ "$system" = 1 ]; then
    step "Installing system-wide to /usr/local (sudo)"
    sudo ./install.sh --system
    bin=/usr/local/bin/virshadmin
else
    step "Installing to ~/.local"
    VIRSHADMIN_SETUP=1 ./install.sh
    bin="$HOME/.local/bin/virshadmin"
    # the password window's text (Disks → Show all programs); --system does this itself
    policy_file=/usr/share/polkit-1/actions/io.github.icem0nger.ViRSHadmin.policy
    if [ "$policy" = 1 ]; then
        if [ -f "$policy_file" ] && grep -q "$bin<" "$policy_file"; then
            ok "password-window text already installed"
        elif ask "Install the password-window text (one file in /usr/share/polkit-1, needs sudo)?"; then
            sudo ./install.sh --policy
        else
            warn "skipped; later: sudo ./install.sh --policy"
        fi
    fi
fi

# ---------------------------------------------------------------- 4. done
step "Done"
ok "$("$bin" --version) installed at $bin"
if pgrep -x virshadmin >/dev/null; then
    warn "ViRSHadmin is running: quit it (tray icon → Quit) and start it again to use the new version"
elif [ "$run" = 1 ]; then
    (setsid "$bin" >/dev/null 2>&1 &)
    ok "started"
else
    echo "  Start it from your app launcher, or run: virshadmin"
fi

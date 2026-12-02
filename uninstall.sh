#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "$0")")" && pwd)
session_dir=${PS5_WC_SESSION_DIR:-/usr/share/wayland-sessions}
dry_run=false

case "${1:-}" in
    --dry-run) dry_run=true; shift ;;
    --help|-h)
        printf '%s\n' 'Usage: ./uninstall.sh [--dry-run]'
        exit 0 ;;
esac
if [ "$#" -ne 0 ]; then
    printf 'Unknown argument: %s\n' "$1" >&2
    exit 2
fi
if [ "$(id -u)" -eq 0 ]; then
    printf '%s\n' 'Run ./uninstall.sh as your regular user. It uses sudo for the session files.' >&2
    exit 1
fi

desktop=$("$root/install-session" --print)
launcher=$(printf '%s\n' "$desktop" | sed -n '/^Exec=/p')
switch_launcher=$("$root/install-session" --print-login-manager | sed -n '/^Exec=/p')
gdm_launcher=$("$root/install-session" --print-login-manager GDM | sed -n '/^Exec=/p')
sddm_launcher=$("$root/install-session" --print-login-manager SDDM | sed -n '/^Exec=/p')
removed_switch=false
legacy_launcher="Exec=\"$root/start\" --session-picker"
set -- "$session_dir"/*.desktop
if [ -z "${PS5_WC_SESSION_DIR:-}" ]; then
    set -- "$@" /usr/local/share/wayland-sessions/*.desktop
fi
for entry do
    [ -f "$entry" ] && [ ! -L "$entry" ] || continue
    if grep -Fxq -e 'Name=Switch Login Manager' -e 'Name=Change Login Manager (GDM)' \
        -e 'Name=Change Login Manager (SDDM)' "$entry" &&
        grep -Fxq -e "$switch_launcher" -e "$gdm_launcher" -e "$sddm_launcher" -- "$entry"; then
        removed_switch=true
    else
        grep -Fxq 'Name=PS5-WC Beta' "$entry" || continue
        grep -Fxq -e "$launcher" -e "$legacy_launcher" -- "$entry" || continue
    fi
    if "$dry_run"; then
        printf 'Would remove session: %s\n' "$entry"
    else
        sudo rm -f -- "$entry"
        printf 'Removed session: %s\n' "$entry"
    fi
done

helper=/usr/libexec/ps5-wc-login-manager-beta
if "$removed_switch" && [ -f "$helper" ] && [ ! -L "$helper" ]; then
    if "$dry_run"; then
        printf 'Would remove login manager helper: %s\n' "$helper"
    else
        sudo rm -f -- "$helper"
    fi
fi

rule=/etc/udev/rules.d/70-ps5-wc-cyclone.rules
if [ -f "$root/state/installed-cyclone-rule" ] &&
    ! grep -Fxl 'Name=PS5-WC' "$session_dir"/*.desktop >/dev/null 2>&1 &&
    cmp -s "$root/data/udev/70-ps5-wc-cyclone.rules" "$rule"; then
    if "$dry_run"; then
        printf 'Would remove GameSir access rule: %s\n' "$rule"
    else
        sudo rm -f -- "$rule"
        sudo udevadm control --reload-rules
    fi
fi

if "$dry_run"; then
    "$root/bin/ps5-wc-sddm-theme" uninstall --dry-run
    "$root/bin/ps5-wc-boot" uninstall --dry-run
    if [ -f "$root/state/update-source.json" ]; then
        printf 'Would remove update source: %s\n' "$root/state/update-source.json"
    fi
else
    "$root/bin/ps5-wc-sddm-theme" uninstall
    "$root/bin/ps5-wc-boot" uninstall
    rm -f -- "$root/state/update-source.json" "$root/state/installed-cyclone-rule" "$root/state/installed-profile"
fi

for build in debug release; do
    binary="$root/rust/target/$build/ps5-wc"
    [ -f "$binary" ] || continue
    if "$dry_run"; then
        printf 'Would remove launcher: %s\n' "$binary"
    else
        rm -f -- "$binary"
        printf 'Removed launcher: %s\n' "$binary"
    fi
done

if ! "$dry_run"; then
    printf '%s\n' 'Uninstall complete. The checkout, settings, captures, and system packages are still in place.'
fi

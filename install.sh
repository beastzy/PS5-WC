#!/bin/sh
set -eu

sudo_path=$(command -v sudo || :)

sudo() {
    if [ -n "${PS5_WC_UPDATE_SOCKET:-}" ]; then
        if [ "$1" = apt-get ]; then
            command sudo -A env DEBIAN_FRONTEND=noninteractive "$@"
        else
            command sudo -A "$@"
        fi
    else
        command sudo "$@"
    fi
}

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "$0")")" && pwd)
theme=auto
theme_only=false
wayland_greeter=false
skip_deps=false
dry_run=false
profile=--release
session_id=
rust_min=1.88

die() { printf '%s\n' "$*" >&2; exit 1; }

while [ "$#" -gt 0 ]; do
    case "$1" in
        --sddm-theme) theme=yes ;;
        --sddm-theme-only) theme_only=true ;;
        --sddm-wayland) wayland_greeter=true ;;
        # Earlier beta updaters may still pass this option during the migration.
        --boot-intro) : ;;
        --no-sddm-theme) theme=no ;;
        --skip-deps) skip_deps=true ;;
        --debug) profile= ;;
        --dry-run) dry_run=true ;;
        --session-id)
            [ "$#" -ge 2 ] && [ -n "$2" ] || die 'Missing session ID.'
            session_id=$2
            shift
            ;;
        --help|-h)
            printf '%s\n' 'Usage: ./install.sh [--skip-deps] [--debug] [--dry-run] [--session-id ID] [--sddm-theme | --no-sddm-theme | --sddm-theme-only] [--sddm-wayland]'
            exit 0
            ;;
        *) die "Unknown option: $1" ;;
    esac
    shift
done

# Fail before installing packages if the checkout is missing its UI assets.
for asset in assets/icons/ps-background.png assets/ui/settings_startup_gradient.png \
    assets/ui/welcome-hub-wallpaper.png assets/sfx/PS5_Home_Menu.mp3; do
    [ -r "$root/$asset" ] || die "Missing $asset. Use a complete PS5-WC checkout."
done

[ "$(id -u)" -ne 0 ] || die 'Run ./install.sh as your regular user. It uses sudo for system changes.'

"$root/install-session" --session-id "${session_id:-ps5-wc}" --print >/dev/null

run() {
    if "$dry_run"; then
        printf '  %s' "$1"
        shift
        printf ' %s' "$@"
        printf '\n'
    else
        "$@"
    fi
}

if "$theme_only"; then
    [ "$theme" != no ] || die 'Choose either --sddm-theme-only or --no-sddm-theme.'
    theme=yes
fi

if "$wayland_greeter"; then
    [ "$theme" != no ] || die 'Choose either --sddm-wayland or --no-sddm-theme.'
    [ -x /usr/bin/labwc ] || die 'Install labwc from your distribution to use the Wayland greeter.'
    theme=yes
fi

if [ "$theme" = auto ]; then
    if command -v sddm >/dev/null 2>&1; then theme=yes; else theme=no; fi
fi

progress() {
    if [ -n "${PS5_WC_UPDATE_SOCKET:-}" ]; then
        printf 'PS5WC_PROGRESS %s\n' "$1"
    fi
}

install_dependencies() {
    [ -r /etc/os-release ] || die 'Cannot detect your distribution. See README.md and use --skip-deps.'
    ID=
    ID_LIKE=
    . /etc/os-release
    # Try the distribution itself before falling back to its parent families.
    for family in "$ID" $ID_LIKE; do
        case "$family" in
            arch|cachyos|manjaro|endeavouros)
                set --
                if [ "$theme" = yes ]; then set -- sddm qt6-declarative qt6-svg qt6-imageformats; fi
                if "$theme_only"; then
                    run sudo pacman -S --needed --noconfirm base-devel python sdl3 libsndfile libpulse "$@"
                    return
                fi
                run sudo pacman -S --needed --noconfirm base-devel curl ca-certificates \
                    wayland libxkbcommon systemd-libs libdrm libdisplay-info mesa libglvnd libinput seatd \
                    libevdev pixman sdl3 libsndfile cairo pango glib2 gtk3 gdk-pixbuf2 librsvg \
                    xorg-xwayland python libpulse playerctl foot desktop-file-utils ffmpeg mpv git "$@" ||
                    die 'Pacman could not install all dependencies. Check the error above.'
                return
                ;;
            debian|ubuntu|linuxmint|pop)
                set --
                if [ "$theme" = yes ]; then
                    if [ "$ID" = debian ] && [ "${VERSION_ID:-}" = 12 ]; then
                        die 'Debian 12 ships Qt 5 SDDM. The PS5-WC theme requires the Qt 6 greeter and SDL3 provided by Debian 13 or later.'
                    fi
                    # Debian's recommended Breeze theme pulls in Plasma Workspace.
                    set -- --no-install-recommends sddm libpam-systemd libgl1-mesa-dri \
                        qt6-base-dev qt6-declarative-dev qml6-module-qtquick \
                        qml6-module-qtquick-controls qml6-module-qtquick-templates \
                        qml6-module-qtquick-window qml6-module-qtqml-workerscript qt6-svg-plugins \
                        qt6-image-formats-plugins
                fi
                run sudo apt-get update
                if "$theme_only"; then
                    run sudo apt-get install -y build-essential pkg-config python3 libsdl3-dev libsndfile1-dev pulseaudio-utils "$@" ||
                        die 'APT could not install SDDM or a theme dependency. Check the APT error above.'
                    return
                fi
                run sudo apt-get install -y build-essential pkg-config curl ca-certificates \
                    libwayland-dev libxkbcommon-dev libudev-dev libdrm-dev libdisplay-info-dev libgbm-dev libegl-dev \
                    libgles-dev libinput-dev libseat-dev libevdev-dev libpixman-1-dev libsdl3-dev \
                    libsndfile1-dev libcairo2-dev libpango1.0-dev libglib2.0-dev libgtk-3-dev \
                    libgdk-pixbuf-2.0-dev \
                    librsvg2-dev xwayland python3 pulseaudio-utils playerctl foot desktop-file-utils ffmpeg mpv git "$@" ||
                    die 'APT could not install all dependencies. Check the error above. To install only the login theme, rerun with --sddm-theme-only.'
                return
                ;;
            fedora|nobara)
                set --
                if [ "$theme" = yes ]; then
                    set -- --setopt=install_weak_deps=False sddm gcc-c++ qt6-qtbase-devel \
                        qt6-qtdeclarative-devel qt6-qtsvg qt6-qtimageformats
                    # Fedora splits out the greeter's display server. Reuse an
                    # installed backend, or use Xorg without another desktop session.
                    if ! rpm -q --whatprovides sddm-greeter-displayserver >/dev/null 2>&1; then
                        set -- "$@" sddm-x11
                    fi
                fi
                if "$theme_only"; then
                    run sudo dnf install -y pkgconf-pkg-config python3 SDL3-devel libsndfile-devel pulseaudio-utils "$@"
                    return
                fi
                run sudo dnf install -y gcc pkgconf-pkg-config curl ca-certificates \
                    wayland-devel libxkbcommon-devel systemd-devel libdrm-devel libdisplay-info-devel mesa-libgbm-devel \
                    libglvnd-devel libinput-devel libseat-devel libevdev-devel pixman-devel \
                    SDL3-devel libsndfile-devel cairo-devel pango-devel glib2-devel gtk3-devel \
                    gdk-pixbuf2-devel librsvg2-devel xorg-x11-server-Xwayland python3 \
                    pulseaudio-utils playerctl foot desktop-file-utils ffmpeg-free mpv git "$@"
                return
                ;;
        esac
    done
    die "Automatic package installation is unavailable for ${ID:-this distribution}. See README.md and use --skip-deps."
}

rust_available() (
    # Match build-rust's choice when the checkout has its own Rust installation.
    if [ -x "$root/.cargo-local/bin/cargo" ]; then
        export CARGO_HOME="$root/.cargo-local" RUSTUP_HOME="$root/.rustup-local"
        export PATH="$CARGO_HOME/bin:$PATH"
    fi
    cargo --version >/dev/null 2>&1 || exit 1
    rustc --version 2>/dev/null | awk -v minimum="$rust_min" '
        NR == 1 {
            split($2, have, ".")
            split(minimum, need, ".")
            ok = have[1] > need[1] || (have[1] == need[1] && have[2] >= need[2])
        }
        END { exit !ok }
    '
)

if ! "$dry_run"; then
    [ -w "$root" ] || die 'Use a checkout that your login user can write to.'
    [ -n "$sudo_path" ] || die 'Install sudo to set up the system session entry.'
fi
progress 42
if ! "$skip_deps"; then install_dependencies; fi

if [ "$theme" = yes ] && ! "$dry_run" && ! command -v sddm-greeter-qt6 >/dev/null 2>&1; then
    die 'The login theme requires the Qt 6 SDDM greeter (SDDM 0.21+). Install it, or use --no-sddm-theme.'
fi

install_theme() {
    run "$root/bin/ps5-wc-sddm-theme" install
    run "$root/bin/ps5-wc-greeter-switch" install
    if "$wayland_greeter"; then
        run "$root/bin/ps5-wc-sddm-theme" enable-wayland
    elif [ -n "${PS5_WC_UPDATE_SOCKET:-}" ]; then
        # Existing releases already pass this when installing from Settings.
        run "$root/bin/ps5-wc-sddm-theme" migrate-wayland
    fi
}

if "$theme_only"; then
    install_theme
    run "$root/install-session" --clean-switch-sessions
    if "$dry_run"; then
        "$root/bin/ps5-wc-boot" uninstall --dry-run
    else
        "$root/bin/ps5-wc-boot" uninstall
    fi
    if ! "$dry_run"; then
        printf 'Theme installed. It appears when SDDM is the active login manager.\n'
    fi
    exit 0
fi

export PATH="$HOME/.cargo/bin:$PATH"
if ! rust_available; then
    if "$dry_run"; then
        printf '  Install stable Rust in %s/.cargo-local with rustup.\n' "$root"
    else
        command -v curl >/dev/null 2>&1 || die 'Install curl or provide Rust and Cargo before continuing.'
        bootstrap=$(mktemp)
        trap 'rm -f -- "$bootstrap"' 0
        curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o "$bootstrap"
        CARGO_HOME="$root/.cargo-local" RUSTUP_HOME="$root/.rustup-local" \
            sh "$bootstrap" -y --no-modify-path --profile minimal --default-toolchain stable
        rust_available || die "Rust $rust_min or later with Cargo is required."
    fi
fi

set -- --locked --target-dir "$root/rust/target"
if [ -n "$profile" ]; then set -- "$@" "$profile"; fi
progress 65
run "$root/build-rust" "$@"
if ! "$dry_run"; then
    build=debug
    if [ -n "$profile" ]; then build=release; fi
    binary="$root/rust/target/$build/ps5-wc"
    [ -x "$binary" ] || die "Build did not produce $binary."
    revision=$(git -C "$root" rev-parse --verify HEAD 2>/dev/null || printf 'unknown')
    installed=$("$binary" --build-revision) || die 'Could not run the newly built compositor.'
    [ "$installed" = "$revision" ] || die "Built revision $installed does not match checkout $revision."
    mkdir -p "$root/state"
    selection=$(mktemp "$root/state/.installed-profile.XXXXXX")
    trap 'rm -f -- "$selection"' 0
    printf '%s\n' "$build" > "$selection"
    mv -f -- "$selection" "$root/state/installed-profile"
    trap - 0
fi
progress 90
set --
if [ -n "$session_id" ]; then set -- --session-id "$session_id"; fi
run "$root/install-session" "$@"
if [ "$theme" = yes ]; then
    install_theme
fi
rule=70-ps5-wc-cyclone.rules
if ! cmp -s "$root/data/udev/$rule" "/etc/udev/rules.d/$rule"; then
    if [ ! -e "/etc/udev/rules.d/$rule" ]; then
        run mkdir -p "$root/state"
        run touch "$root/state/installed-cyclone-rule"
    fi
    run sudo install -Dm644 -- "$root/data/udev/$rule" "/etc/udev/rules.d/$rule"
    run sudo udevadm control --reload-rules
    for product in 100b 0575; do
        run sudo udevadm trigger --action=change --subsystem-match=hidraw \
            --property-match=ID_VENDOR_ID=3537 --property-match=ID_MODEL_ID="$product"
    done
fi

if "$dry_run"; then
    "$root/bin/ps5-wc-boot" uninstall --dry-run
else
    "$root/bin/ps5-wc-boot" uninstall
fi
progress 98
run "$root/bin/ps5-wc-updates" configure

if ! "$dry_run"; then
    printf '\nSign out and select PS5-WC in your session picker.\n'
    if [ "$theme" = yes ]; then
        printf 'The theme appears when SDDM is the active login manager. See docs/INSTALLATION.md for Debian setup.\n'
    fi
fi

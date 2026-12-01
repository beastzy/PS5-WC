# Installation and updates

From a writable checkout, run as your regular login user:

```sh
./install.sh
```

The installer uses sudo for system dependencies and the shared GDM/SDDM
session file. It uses an existing Rust 1.88+ toolchain or installs stable
Rust inside the checkout, then compiles a release build with the checked-in
Cargo lockfile. Keep the checkout at its installed path because the session
entry launches it there and settings, logs, and captures are stored there.
The installer verifies that the compiled compositor matches the checked-out
commit before registering it. `./start --version` shows the revision of the
binary the login screen will run.

## Distributions

Automatic dependency installation supports Arch and CachyOS, Fedora, and
Debian and Ubuntu releases with SDL3 development packages. A native session
uses DRM/KMS and needs working graphics drivers plus a seat managed by
logind or seatd. Steam is installed separately for the Games page.

On other distributions, install a C toolchain, pkg-config, and development
packages for Wayland, libxkbcommon, libudev, DRM, libdisplay-info, GBM, EGL/GLES,
libinput, libseat, libevdev, Pixman, SDL3, libsndfile, Cairo, Pango, GLib/GIO,
GTK 3, GdkPixbuf, and librsvg. Install XWayland for X11 programs, Python 3.9+
for the game-session helper, `pactl` and `playerctl` for audio and media
controls, and Foot for the terminal shortcut. Then run:

```sh
./install.sh --skip-deps
```

## Session registration

After installing, sign out and choose **PS5-WC Beta** from the session picker.
The entry is normally installed under `/usr/share/wayland-sessions`.
The beta uses the session ID `ps5-wc-beta` so you can keep your stable session installed.

- Preview system changes with `./install.sh --dry-run`.
- Use `--session-id ID` to choose the entry filename.
- Set `PS5_WC_SESSION_DIR` if your display manager uses a custom directory.
- Run `./install-session` to register an existing build.

To run from an active local TTY, use `./start --tty`. To open in an existing
desktop, use `./start --nested`.

## SDDM login theme

When SDDM is installed, the beta installer offers the PS5-WC theme to everyone at the login screen. Use `./install.sh --no-sddm-theme` for the desktop session alone. Use `./install.sh --sddm-theme` to request SDDM and its theme dependencies explicitly. Choosing SDDM as the system display manager is a separate distribution setting. On machines using GDM, PS5-WC Beta still appears in the GDM session picker.

Use `./install.sh --sddm-theme-only` to install the theme and SDDM without
rebuilding PS5-WC. On Debian, the theme requires Debian 13 or later for a
Qt 6 SDDM greeter and SDL3.

After installing the theme on Debian,
run `sudo dpkg-reconfigure sddm` in the guest and select **sddm**.
Reboot the guest when ready. At the SDDM screen, select **PS5-WC Beta**
from the session picker.

In the SDDM profile picker, use the D-pad to choose a profile and Cross/A
to select it. Press Down to focus the desktop session picker, then Left or
Right to choose a session and Cross/A to confirm. Circle/B goes back. A compact keyboard opens below the selected profile.
Use the arrow keys or D-pad to move, then Enter or Cross/A to select a key.
The symbol layout and Shift are on the bottom row. Choose **Sign In** to
submit. You can also type directly in the password field.
The controller must already be paired or plugged in and accessible to the
active SDDM seat. For `--skip-deps`, provide the Qt 6 QML development tools,
SDL3 development files, pkg-config, and a C++17 compiler.

## Play Welcome at system startup

Enable the boot intro on a systemd machine that uses Plymouth and SDDM.

```sh
./install.sh --sddm-theme --boot-intro
```

This selects the PS5-WC Plymouth theme, rebuilds the initramfs, and enables
the boot service. When the installer detects GRUB, it adds a removable
configuration file for `splash` if needed. With another bootloader, add
`splash` yourself if `splash` or Fedora’s `rhgb` is missing.
After rebooting, the Welcome animation and music play together, then SDDM
shows the profile picker. Select **PS5-WC Beta** to open the
dashboard directly. SDDM remembers the selected session.

Boot audio uses ALSA before the desktop audio server starts. It defaults to
`sysdefault`. To use another device, set `PS5_WC_BOOT_AUDIO_DEVICE` in
`/etc/ps5-wc-boot.conf` to an ALSA device name from `aplay -L`. If boot audio
is unavailable, the animation still plays. Devices routed only through the
desktop audio server may be silent during boot.

If the animation skips, run `./bin/ps5-wc-boot status` to see whether the
service is installed, the kernel splash flag is active, and the intro ran.

To restore the previous boot theme, run `./bin/ps5-wc-boot uninstall`. The
full PS5-WC uninstaller also removes the boot intro if this checkout owns it.

## Update or remove

The installer records the upstream repository, branch and installed commit. In a native PS5-WC session the first check runs after 30 seconds, then every six hours. An available update appears in **Control Center → Notifications**. Offline checks retry after 15 minutes. You can also run `./bin/ps5-wc-updates check` from the checkout. Detached-commit installations have no branch to follow.

To check immediately from the desktop, open **Settings → System → Updates**.
If an update is available, choose **Update** to run the installer in a
terminal. It may ask for your sudo password. The updater uses the recorded
upstream branch and requires a clean checkout that can fast-forward.
After installation, choose whether to reboot. Choosing No closes the
update terminal and returns to the PS5-WC dashboard. The next sign-in
loads the new build.

From the installed branch, run `git pull --ff-only` and then `./install.sh --skip-deps`. Run the installer
without that option when the update requires new packages.

From another desktop or a local TTY, run this in the installed checkout:

```sh
./uninstall.sh
```

The uninstaller removes the session entries that point to this checkout
and its compiled debug and release launchers. It uses sudo for the session
files. Source, settings, captures, Steam data, and system packages stay in
place. Use `./uninstall.sh --dry-run` to preview the files it will remove.
If you used a custom `PS5_WC_SESSION_DIR` to install, use the same setting
when uninstalling.

The installer includes FFmpeg for recording and mpv for capture playback.
On Fedora it uses ffmpeg-free. The recorder selects H.264 when available and
otherwise uses FFmpeg's MPEG-4 encoder. Capture files and the replay buffer
live inside the checkout's ignored state directory.

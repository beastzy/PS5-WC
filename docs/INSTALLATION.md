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
SDL3 and libsndfile development files, pkg-config, and a C++17 compiler.

The SDDM theme plays background music and navigation sounds while the
greeter is active. It uses the audio device available to the login seat.
Set `AudioEnabled=false` in the theme’s `theme.conf.user` to mute it.
The SDDM theme plays the Welcome animation before revealing the profile
picker. Press a key, use the D-pad or a controller button, or click to skip.
Signing in through this theme then opens the PS5-WC dashboard. Set
`StartupIntroEnabled=false` in the theme’s `theme.conf.user` to reveal the
picker immediately. Reduced Motion controls the compositor's own intro
when another login path is used. Updating removes the
retired PS5-WC boot intro and restores the previous boot theme when this
checkout installed it.

### Switch between GDM and SDDM

On systemd installations with both GDM and SDDM present, the beta installer
registers a separate session for each target manager. In the PS5-WC SDDM
theme, open **Change Login Manager** and choose **GDM** or **SDDM**. The
desktop-session list stays separate. In GDM, select your user and choose the
**Change Login Manager** entry for the target manager from the session gear
before signing in.

Sign in as usual, confirm the target manager and authorize the change with
your administrator password. The new manager starts on the next reboot.
Choosing **No** at the reboot prompt leaves your current session running.
After signing in through GDM again, choose your preferred desktop session
from the gear if the switch session is still selected.

If you install the other manager later, rerun `./install-session` once to
register the switch. The installer requires a standard systemd display
manager alias and respects masked or administrator-managed services.

## Update or remove

The installer records the upstream repository, branch and installed commit. In a native PS5-WC session the first check runs after 30 seconds, then every six hours. An available update appears in **Control Center → Notifications**. Offline checks retry after 15 minutes. You can also run `./bin/ps5-wc-updates check` from the checkout. Detached-commit installations have no branch to follow.

To check immediately from the desktop, open **Settings → System → Updates**.
If an update is available, choose **Update** to watch installation progress
in Settings. When administrator authentication is needed, type your password
or use the outlined on-screen keyboard. Use the D-pad or arrow keys to move,
Cross/A or Enter to select a key, and **Unlock** to submit. The updater uses
the recorded upstream branch and requires a checkout that can fast-forward.
After installation, choose whether to reboot. Choosing **No** closes the
dialog. The next sign-in loads the new build. Failed updates leave a log in
`state/update.log`.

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

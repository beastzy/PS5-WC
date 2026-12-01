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

After installing, sign out and choose **PS5-WC** from the session picker.
The entry is normally installed under `/usr/share/wayland-sessions`.
The installer reuses an existing PS5-WC entry that launches this checkout
under the older `console-de-wayland` session ID.

- Preview system changes with `./install.sh --dry-run`.
- Use `--session-id ID` to choose the entry filename.
- Set `PS5_WC_SESSION_DIR` if your display manager uses a custom directory.
- Run `./install-session` to register an existing build.

To run from an active local TTY, use `./start --tty`. To open in an existing
desktop, use `./start --nested`.

## Update or remove

The installer records the Git branch and remote it was installed from.
In a native PS5-WC session, updates are checked in the background and
announced in **Control Center → Notifications**. Main installs follow
main, and installations from other branches follow their recorded branch.

Open **Settings → System → Updates** to check now. Choose **Update** to
confirm and watch progress. If administrator authentication is needed,
type your password or use the on-screen keyboard with the D-pad and the
confirm button. After installation, choose whether to reboot. The new
build starts at the next sign-in.

The updater requires a clean checkout that can fast-forward. It reuses
the installed session ID, build profile, and dependency installation
preference. If you manage dependencies yourself, install any new
requirements before retrying a failed build. The update log is saved
to `state/update.log`.

To update manually from the installed branch, run `git pull --ff-only`
and then `./install.sh`. Add `--skip-deps` if you manage dependencies
yourself.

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

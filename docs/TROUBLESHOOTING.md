# Troubleshooting

## PS5-WC is missing from the session picker

Run `./install.sh --dry-run` to check the selected session ID and path.
GDM and SDDM usually look under `/usr/share/wayland-sessions`. Sign out and
look for **PS5-WC** in the session menu. On GDM, select your user before
opening the gear menu.

The entry uses an absolute checkout path. After moving the checkout,
run `./install-session` for the same session ID to refresh the path.
The greeter does not need access to your private home directory to list
the entry.

## The native session closes immediately

Run `./start --version` to confirm that the launcher finds its build. A
local TTY with `./start --tty` can show errors directly. Use the session
journal for GDM and look in `~/.local/share/sddm/wayland-session.log` on
SDDM when its default session-log path is in use.

If Debian 13's SDDM reports exit code 127 immediately after authentication,
update the beta and run `./install-session` from the installed checkout.
Use a checkout path without spaces or special characters on this SDDM
version so its session wrapper can run the launcher.

On a VM, the native session needs a virtual graphics adapter with a Linux
DRM device and a usable Mesa EGL renderer. If the native session still
exits, select the guest’s regular desktop at the login screen and try
`./start --nested` there. Collect the session log to identify the failing
step before retrying the native session.

If the greeter is stuck, switch to a guest text console with **Ctrl+Alt+F3**
(use the VM’s send-key menu if the host intercepts it). Log in there and
run `journalctl -b -u display-manager --no-pager -n 80` to capture the
handoff errors. On Debian, `sudo dpkg-reconfigure gdm3` lets you select
GDM again if it is installed.

## Steam or controllers do not appear

Confirm Steam is installed and can open under your account. PS5-WC starts
Steam minimized after XWayland is ready. If Steam is still running on
another desktop, close it there and retry. Steam output is written to
`state/steam.log`; launch and frame timing are logged to the session
journal.

Physical controller access depends on the active seat's device permissions.
If the controller works in a nested preview but fails in a native session,
check that the user can open the controller's input device on that seat.

## Audio controls or media playback are missing

Run `pactl info` to confirm a PulseAudio or PipeWire-Pulse server is
available. Media playback controls use `playerctl` and an MPRIS-capable
player.

## Recording and display settings

If recording stops, check state/recording.log. A resolution change ends the
current recording, which must then be restarted. The encoder stores completed
files with an .mp4 extension and keeps unfinished output as .part.mp4.

Audio recording needs a working PulseAudio service or PipeWire's PulseAudio
compatibility service. Without a default output monitor, recordings contain
video only. Playback uses mpv. The installer provides both FFmpeg and mpv.

Resolution and refresh-rate changes require a native DRM session. A nested
preview uses its host desktop's output configuration. HDR output and physical
controller wake remain pending. Test suspend and resume in the actual login
session to check the machine's graphics, input, and audio drivers together.

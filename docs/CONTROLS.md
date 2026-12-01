# Controls

| Keyboard | Controller | Action |
| --- | --- | --- |
| Arrow keys | D-pad | Navigate |
| Enter | A / Cross | Select |
| Esc | B / Circle | Back or close a panel |
| Tab / Shift+Tab | RB / LB | Cycle through Games, Apps, and Settings |
| Home or Super+Shift+Space | Tap Guide | Open or dismiss Control Center |
| Super+G | Hold Guide | Return Home |

From a carousel, press Up to reach the top bar. Use Left and Right to move
across it. Down returns to the active page.

| Shortcut | Action |
| --- | --- |
| L | Open the game or app library |
| F2 | Open Settings |
| F3 | Search games or apps |
| Menu or right-click | Show options for the selected tile |
| F7 | Save a screenshot to `state/screenshots/` |
| Print Screen | Open Create |
| Super+Enter | Open Foot |
| Ctrl+Alt+Delete or Super+Q | End the session |

Tap the controller’s Create, Share, or Capture button to save a screenshot.
Hold it for 700 ms to start recording, then hold it again to stop. These
gestures work on the dashboard and during gameplay. A short banner confirms
when a screenshot is saved, a recording starts, or the finished video is saved.
Print Screen opens the Create menu. On Cyclone 2 USB receivers the installer grants the active
local user access to the physical Share button. Reconnect the receiver if
you installed with it plugged in and a hold still produces a screenshot.
The Control Center Switcher resumes or closes an app. For a Steam game,
returning Home parks the running game and mutes its audio. Choose Continue
or the Switcher entry to return to it.

## Game Hubs and collections

From a game tile, press Down to focus Play. The Options menu includes Game Hub
and Collections. H opens the selected Game Hub, and C opens collections from
Games or Game Library.

Game Hubs offer Play or Continue, captures, Steam achievements, collection
membership, and a saved performance preset. The achievements row starts on the
current game. Select it to see the next game in the carousel. Playtime comes
from the most recently signed-in Steam account's local registry when present.

Choose Add to Collection, then New Collection, to name a collection using the
controller keyboard. Choose Save to finish. Selecting an existing collection
adds or removes the current game. Back restores the previous tile and library
scroll position.

Low Latency requests VRR on a supporting display and permits direct scanout.
Compatibility uses fixed refresh and compositing. Display Settings restores
the output's saved VRR preference and normal scanout behavior. Presets apply
when the game receives focus and are restored when returning Home.

## Create and Media Gallery

Open Create using Print Screen. It provides
Take Screenshot, Start/Stop Recording, Enable/Disable Replay Buffer, Save
Recent Gameplay, and Media Gallery. Manual recording and replay buffering
share one encoder. Enabling one finishes the other.

Recordings and saved replays use 1920×1080 at 60 fps. They preserve the
display aspect ratio with letterboxing. The recorder samples changing frames
on the display timeline and reuses the last image when the screen is still.
Encoding runs on a worker. Low-refresh displays and games that render below
60 fps supply fewer unique frames. Screenshots keep the display's full resolution.

Replay buffering is opt-in and retains approximately 30 seconds of completed
segments, capped at 128 MiB plus the segment being written. Save Recent
Gameplay exports the completed segments, so the newest two seconds can still
be in progress. The encoder uses the audio output selected when recording
starts. Restart recording after changing that output. FFmpeg uses H.264 when
libx264 is available and MPEG-4 video otherwise.

Captures stay in state/screenshots/ and state/recordings/, grouped by Steam
app ID or Desktop. G opens Media Gallery from Home. Select a screenshot for
a larger view, or a recording for fullscreen playback. In Control Center's
gallery, Left/Right browses captures and Select plays a video. Mouse clicks
on the left/right edges also browse.

During playback, Cross/A toggles pause, Circle/B exits, and D-pad Left/Right
seeks. Returning Home pauses the player. Switcher resumes it.

## Screen and Video

Open Settings, then Display, then Screen and Video. Select a display and an
advertised resolution/refresh-rate combination. Keep Changes confirms the
mode. Back or 15 seconds without confirmation restores the previous mode.
Confirmed modes are saved per output, including disconnected monitors.
VRR is offered when the native DRM output reports support.

System and Control Center both offer Suspend. PS5-WC parks the active game
before requesting system sleep and restores its window and input when its
seat session becomes active again. Physical suspend/resume and USB/Bluetooth
controller wake depend on the machine and need an in-session check.
The current renderer outputs SDR. HDR output is still pending.

## Welcome Hub

Welcome Hub is the first Games carousel tile. Its cards appear below the
carousel as soon as the tile is selected. Press Down or Select to focus the
cards, and Up or Back to return to the carousel. Press Options on the tile
to customize the widgets and theme. W jumps directly to Welcome Hub.

Recently Played uses the latest playtime entry from the local Steam account
and opens the Game Hub for an installed title. Steam Downloads shows pending
downloads and the progress reported by Steam's local manifests. Steam cards
refresh while Welcome Hub or a Game Hub is visible. Steam Achievements shows the
game name, unlocked achievements, and total achievements from the active Steam
account's local cache. A dash means Steam has not cached that count. Select the
card to cycle through the games in carousel order.
Media Gallery previews the latest screenshot from the gallery.

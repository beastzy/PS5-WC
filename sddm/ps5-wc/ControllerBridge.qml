import QtQuick
import "controller" as Input

QtObject {
    id: bridge
    property bool active: false
    property bool controllerEnabled: true
    property bool audioEnabled: false
    property QtObject window: null
    property bool startupPlaying: false
    readonly property bool connected: pad.connected
    readonly property bool managerAvailable: manager.available
    signal action(string name)
    signal managerFinished(bool success)
    signal volumeAdjusted(int percent, bool muted)

    function claimWelcome() {
        return startup.claimWelcome()
    }

    property Input.GreeterStartup startup: Input.GreeterStartup {}

    function changeManager(target) {
        manager.request(target)
    }

    property Input.GreeterLoginManager manager: Input.GreeterLoginManager {
        onFinished: success => bridge.managerFinished(success)
    }

    function cue(name) {
        sound.cue(name)
    }

    function resetVolume() {
        sound.resetVolume()
    }

    property Input.Controller pad: Input.Controller {
        active: bridge.active && bridge.controllerEnabled
        onAction: name => bridge.action(name)
    }
    property Input.GreeterAudio sound: Input.GreeterAudio {
        directory: Qt.resolvedUrl("audio/")
        startupPlaying: bridge.startupPlaying
        window: bridge.window
        active: bridge.audioEnabled
        onVolumeAdjusted: (percent, muted) => bridge.volumeAdjusted(percent, muted)
    }
}

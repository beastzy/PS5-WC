import QtQuick
import "controller" as Input

QtObject {
    id: bridge
    property bool active: false
    property bool controllerEnabled: true
    property bool audioEnabled: false
    readonly property bool connected: pad.connected
    signal action(string name)

    function cue(name) {
        sound.cue(name)
    }

    property Input.Controller pad: Input.Controller {
        active: bridge.active && bridge.controllerEnabled
        onAction: name => bridge.action(name)
    }
    property Input.GreeterAudio sound: Input.GreeterAudio {
        directory: Qt.resolvedUrl("audio/")
        active: bridge.active && bridge.audioEnabled
    }
}

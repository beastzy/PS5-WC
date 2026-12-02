import QtQuick

FocusScope {
    id: intro
    required property bool enabledAtLaunch
    property bool completed: false
    readonly property bool showing: enabledAtLaunch && !completed
    property real elapsed: 0
    readonly property real reveal: ease((elapsed - 0.95) / 4.0)

    function ease(value) {
        const progress = Math.max(0, Math.min(1, value))
        return (1 - Math.cos(Math.PI * progress)) / 2
    }

    opacity: 1 - ease((elapsed - 5.5) / 0.5)
    signal finished()

    visible: showing
    focus: showing

    function start() {
        forceActiveFocus()
        animation.start()
    }

    function finish() {
        if (!showing) return
        animation.stop()
        completed = true
        finished()
    }

    Item {
        width: welcome.implicitWidth * intro.reveal
        height: welcome.implicitHeight
        x: (parent.width - welcome.implicitWidth) / 2
        y: (parent.height - height) / 2
        clip: true

        Text {
            id: welcome
            text: qsTr("Welcome")
            color: "#f5f4f0"
            font.family: "SF Compact Display"
            font.pixelSize: intro.height * 0.055
            font.weight: Font.Bold
        }
    }

    Keys.onPressed: event => {
        if (!intro.showing) return
        event.accepted = true
        intro.finish()
    }
    TapHandler {
        onTapped: intro.finish()
    }

    NumberAnimation {
        id: animation
        target: intro
        property: "elapsed"
        from: 0
        to: 6
        duration: 6000
        onFinished: intro.finish()
    }
}

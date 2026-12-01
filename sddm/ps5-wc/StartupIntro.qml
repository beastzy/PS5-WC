import QtQuick

FocusScope {
    id: intro
    required property bool enabledAtLaunch
    property bool completed: false
    readonly property bool showing: enabledAtLaunch && !completed
    property real reveal: 0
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

    SequentialAnimation {
        id: animation
        PauseAnimation { duration: 950 }
        NumberAnimation { target: intro; property: "reveal"; from: 0; to: 1; duration: 4000; easing.type: Easing.InOutSine }
        PauseAnimation { duration: 550 }
        NumberAnimation { target: intro; property: "opacity"; from: 1; to: 0; duration: 500; easing.type: Easing.InOutSine }
        onFinished: intro.finish()
    }
}

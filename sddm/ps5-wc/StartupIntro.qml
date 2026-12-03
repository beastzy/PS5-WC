import QtQuick

FocusScope {
    id: intro
    required property bool enabledAtLaunch
    property bool completed: false
    property real elapsed: 0
    readonly property real duration: 14.9
    readonly property real backdropEnd: 18.18
    readonly property bool playingBackdrop: enabledAtLaunch && elapsed < backdropEnd
    readonly property bool showing: enabledAtLaunch && !completed
    readonly property real headingOpacity: showing ? fade(13.30, 13.95) : 1
    readonly property real profileOpacity: showing ? fade(13.83, 14.83) : 1
    readonly property real profileOffset: showing ? (1 - profileOpacity) * height * 0.023 : 0
    readonly property real warmOpacity: showing ? fade(10.78, 12.42) : 1
    readonly property real blueOpacity: showing ? fade(6.66, 9.94) * (1 - fade(10.43, 11.11)) : 0
    signal finished(bool skipped)

    function fade(start, end) {
        const progress = Math.max(0, Math.min(1, (elapsed - start) / (end - start)))
        return progress * progress * (3 - 2 * progress)
    }

    visible: showing
    focus: showing

    function start() {
        forceActiveFocus()
        animation.start()
    }

    function finish(skipped) {
        if (!showing) return
        completed = true
        if (skipped) {
            animation.stop()
            elapsed = backdropEnd
        }
        finished(skipped)
    }

    Image {
        anchors.centerIn: parent
        source: "boot-playstation.svg"
        width: Math.min(intro.width, intro.height * 16 / 9) * 0.11
        height: width * 155 / 200
        sourceSize.width: Math.ceil(width * Screen.devicePixelRatio)
        fillMode: Image.PreserveAspectFit
        opacity: 1 - intro.fade(6.22, 6.42)
        visible: opacity > 0
    }

    Text {
        anchors.centerIn: parent
        width: parent.width * 0.67
        text: qsTr("PHOTOSENSITIVITY WARNING: FLASHING LIGHTS OR PATTERNS MAY TRIGGER SEIZURES. IF YOU HAVE A HISTORY OF SEIZURES OR PHOTOSENSITIVITY, TALK TO YOUR DOCTOR BEFORE USE.")
        color: "#d3d9df"
        opacity: intro.fade(6.78, 7.36) * (1 - intro.fade(9.54, 10.03))
        visible: opacity > 0
        wrapMode: Text.WordWrap
        font.pixelSize: Math.max(12, Math.round(intro.height * 0.022))
        font.weight: Font.Light
    }

    Keys.onPressed: event => {
        event.accepted = true
        if (!event.isAutoRepeat)
            intro.finish(true)
    }

    TapHandler {
        onTapped: intro.finish(true)
    }

    onElapsedChanged: {
        // Continue the backdrop while the fully visible profiles accept input.
        if (showing && elapsed >= duration)
            finish(false)
    }

    NumberAnimation {
        id: animation
        target: intro
        property: "elapsed"
        from: 0
        to: intro.backdropEnd
        duration: Math.round(intro.backdropEnd * 1000)
    }
}

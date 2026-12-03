import QtQuick

Canvas {
    id: sheen
    required property bool highlighted
    property real radius: 0
    property real phase: 0

    visible: highlighted && phase > 0 && phase < 1
    onHighlightedChanged: { if (!highlighted) phase = 0 }
    onPhaseChanged: { if (visible) requestPaint() }

    SequentialAnimation {
        running: sheen.highlighted
        loops: Animation.Infinite
        PauseAnimation { duration: 3000 }
        NumberAnimation { target: sheen; property: "phase"; from: 0; to: 1; duration: 1000 }
    }

    onPaint: {
        if (width <= 0 || height <= 0) return
        const c = getContext("2d")
        const r = Math.min(radius, width / 2, height / 2)
        c.reset()
        c.clearRect(0, 0, width, height)
        c.beginPath()
        c.moveTo(r, 0)
        c.arcTo(width, 0, width, height, r)
        c.arcTo(width, height, 0, height, r)
        c.arcTo(0, height, 0, 0, r)
        c.arcTo(0, 0, width, 0, r)
        c.closePath()
        c.clip()
        c.scale(width, height)
        const from = phase * 2 - 1
        const band = c.createLinearGradient(from, from, from + 1, from + 1)
        band.addColorStop(0, "#00ffffff")
        band.addColorStop(0.23, "#12ffffff")
        band.addColorStop(0.5, "#36ffffff")
        band.addColorStop(0.76, "#1affffff")
        band.addColorStop(1, "#00ffffff")
        c.fillStyle = band
        c.fillRect(0, 0, 1, 1)
    }
}

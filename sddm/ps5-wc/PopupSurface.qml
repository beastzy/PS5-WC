import QtQuick

Canvas {
    id: surface
    property real radius: 12
    readonly property color highlight: Qt.rgba(0.215, 0.221, 0.225, 1)
    readonly property color shade: Qt.rgba(0.079, 0.099, 0.117, 1)

    onWidthChanged: requestPaint()
    onHeightChanged: requestPaint()
    onRadiusChanged: requestPaint()
    onPaint: {
        if (width <= 1 || height <= 1) return
        const c = getContext("2d")
        c.reset()
        const gradient = c.createLinearGradient(0, 0, width, height)
        gradient.addColorStop(0, highlight)
        gradient.addColorStop(1, shade)
        c.beginPath()
        c.roundedRect(0.5, 0.5, width - 1, height - 1, radius, radius)
        c.fillStyle = gradient
        c.fill()
        c.strokeStyle = Qt.rgba(1, 1, 1, 0.22)
        c.lineWidth = 1
        c.stroke()
    }
}

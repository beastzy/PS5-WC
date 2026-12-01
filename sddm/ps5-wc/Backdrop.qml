import QtQuick

Rectangle {
    id: sky
    property url introArtwork
    property real introOpacity: 0
    color: "#0c0d12"
    Canvas {
        anchors.fill: parent
        onPaint: {
            const c = getContext("2d")
            c.reset()
            c.scale(width, height)
            c.fillStyle = "#0c0d12"
            c.fillRect(0, 0, 1, 1)
            const warm = c.createRadialGradient(0.38, -0.19, 0, 0.38, -0.19, 0.92)
            warm.addColorStop(0, "#8a7e70")
            warm.addColorStop(0.42, "#433e3c")
            warm.addColorStop(1, "transparent")
            c.fillStyle = warm
            c.fillRect(0, 0, 1, 1)
            const haze = c.createRadialGradient(0.28, 1.14, 0, 0.28, 1.14, 0.69)
            haze.addColorStop(0, "#35363a")
            haze.addColorStop(1, "transparent")
            c.fillStyle = haze
            c.fillRect(0, 0, 1, 1)
        }
    }
    Image {
        anchors.fill: parent
        source: sky.introArtwork
        opacity: sky.introOpacity
        visible: opacity > 0 && status === Image.Ready
        fillMode: Image.Stretch
    }
    Item {
        anchors.fill: parent
        SequentialAnimation on y {
            loops: Animation.Infinite
            NumberAnimation { from: 0; to: -sky.height * 0.018; duration: 17000; easing.type: Easing.InOutSine }
            NumberAnimation { from: -sky.height * 0.018; to: 0; duration: 17000; easing.type: Easing.InOutSine }
        }
        Repeater {
            model: 100
            Rectangle {
                required property int index
                function noise(seed) {
                    const n = Math.sin((index + seed) * 91.345) * 47581.21
                    return n - Math.floor(n)
                }
                x: noise(10) * sky.width
                y: noise(12) * sky.height
                width: (0.8 + Math.pow(noise(3), 5) * 4) * sky.height / 900
                height: width
                radius: width / 2
                color: index % 4 === 0 ? "#e9be90" : "#f1ede3"
                opacity: 0.08 + noise(17) * 0.38
            }
        }
    }
}

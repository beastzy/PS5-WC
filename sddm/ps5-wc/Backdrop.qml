import QtQuick

Rectangle {
    id: sky
    property url introArtwork
    property real introOpacity: 0
    property real introElapsed: 0
    readonly property real spreadProgress: Math.max(0, Math.min(1, (introElapsed - 1) / 3.8))
    readonly property real spread: spreadProgress * spreadProgress * (3 - 2 * spreadProgress)
    readonly property real drift: 1 - Math.exp(-0.35 * introElapsed)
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
    Repeater {
        model: 100
        Rectangle {
            required property int index
            function noise(seed) {
                const n = Math.sin((index + seed) * 91.345) * 47581.21
                return n - Math.floor(n)
            }

            readonly property real targetX: noise(10)
            readonly property real targetY: noise(12)
            readonly property real waveX: noise(30)
            readonly property real waveOffset: (noise(23) - 0.5) * 0.06
            readonly property real phase: noise(25) * 2 * Math.PI
            readonly property real driftX: (noise(33) - 0.5) * 0.05
            readonly property real driftY: (noise(36) - 0.5) * 0.05
            readonly property real restingOpacity: 0.08 + noise(17) * 0.38

            // The wave crosses the screen, then the dust spreads and twinkles.
            // Blend back to the profile backdrop as Welcome fades out.
            x: {
                if (sky.introOpacity <= 0) return targetX * sky.width
                const motion = driftX * sky.drift + 0.006 * Math.sin(sky.introElapsed * 0.72 + phase)
                return sky.width * (targetX + sky.introOpacity *
                    ((waveX - targetX) * (1 - sky.spread) + motion))
            }
            y: {
                if (sky.introOpacity <= 0) return targetY * sky.height
                const waveY = 0.70 - 0.24 * waveX + 0.075 *
                    Math.sin(waveX * 2 * Math.PI - sky.introElapsed * 0.65) + waveOffset
                const motion = driftY * sky.drift + 0.0045 * Math.sin(sky.introElapsed * 0.55 + phase * 1.37)
                return sky.height * (targetY + sky.introOpacity *
                    ((waveY - targetY) * (1 - sky.spread) + motion))
            }
            width: (0.8 + Math.pow(noise(3), 5) * 4) * sky.height / 900
            height: width
            radius: width / 2
            color: index % 4 === 0 ? "#e9be90" : "#f1ede3"
            opacity: {
                if (sky.introOpacity <= 0) return restingOpacity
                const fade = Math.max(0, Math.min(1, (sky.introElapsed - waveX * 0.82) / 0.16))
                const twinkle = fade * (0.58 + 0.42 * Math.sin(sky.introElapsed * 3 + phase))
                return restingOpacity * (1 - sky.introOpacity + sky.introOpacity * twinkle)
            }
        }
    }
}

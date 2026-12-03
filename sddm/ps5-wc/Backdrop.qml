pragma ComponentBehavior: Bound
import QtQuick

Rectangle {
    id: sky
    property url artwork
    property real warmOpacity: 1
    property real blueOpacity: 0
    property real settledOpacity: 1
    property real elapsed: 18.18
    property bool idleMotion: false
    property real idlePhase: 0
    readonly property real sweep: ramp(9.88, 11.15)
    readonly property real cloud: ramp(10.78, 12.72)
    readonly property real ribbon: ramp(13.35, 17.6)
    readonly property real dustOpacity: ramp(9.95, 10.58)
    readonly property real flyby: ramp(10.09, 10.46) * (1 - ramp(10.83, 11.31))
    color: "black"

    NumberAnimation on idlePhase {
        running: sky.idleMotion
        from: 0
        to: 2 * Math.PI
        duration: 16000
        loops: Animation.Infinite
    }

    function ramp(start, end) {
        const t = Math.max(0, Math.min(1, (elapsed - start) / (end - start)))
        return t * t * (3 - 2 * t)
    }

    Canvas {
        anchors.fill: parent
        opacity: sky.blueOpacity
        visible: opacity > 0
        onVisibleChanged: { if (visible) requestPaint() }
        onWidthChanged: requestPaint()
        onHeightChanged: requestPaint()
        onPaint: {
            const c = getContext("2d")
            c.reset()
            c.scale(width, height)
            const blue = c.createRadialGradient(0.67, 0.55, 0, 0.67, 0.55, 0.62)
            blue.addColorStop(0, "#004769")
            blue.addColorStop(0.65, "#052432")
            blue.addColorStop(1, "#000000")
            c.fillStyle = blue
            c.fillRect(0, 0, 1, 1)
        }
    }

    Rectangle {
        anchors.fill: parent
        opacity: sky.warmOpacity
        visible: opacity > 0
        gradient: Gradient {
            GradientStop { position: 0; color: "#21202a" }
            GradientStop { position: 1; color: "#13141d" }
        }

        Image {
            anchors.fill: parent
            source: sky.artwork
            fillMode: Image.Stretch
            visible: status === Image.Ready
        }
    }

    Image {
        id: settled
        anchors.fill: parent
        // Use the final frame of boot-particles.webp as the idle background.
        source: "boot-particles-final.png"
        fillMode: Image.Stretch
        opacity: status === Image.Ready ? sky.settledOpacity : 0
        visible: opacity > 0

        Image {
            anchors.fill: parent
            source: "boot-particles-glow.png"
            fillMode: Image.Stretch
            opacity: sky.idleMotion ? 0.26 * (1 - Math.cos(sky.idlePhase)) / 2 : 0
            visible: opacity > 0
        }
    }

    Item {
        anchors.fill: parent
        opacity: sky.dustOpacity * (1 - settled.opacity)
        visible: opacity > 0

        Repeater {
            model: 280

            Image {
                required property int index
                function noise(seed) {
                    const n = Math.sin((index + seed) * 91.345) * 47581.21
                    return n - Math.floor(n)
                }

                readonly property real fieldX: noise(10)
                readonly property real fieldY: noise(12)
                readonly property bool inRibbon: index % 5 < 3
                readonly property real depth: Math.pow(noise(3), inRibbon ? 3.5 : 5)
                readonly property real phase: noise(25) * 2 * Math.PI
                readonly property real drift: index % 4 === 0 ? sky.idlePhase : 0
                readonly property real ribbonY: 0.78 - 0.29 * fieldX
                    + 0.105 * Math.sin(fieldX * Math.PI * 1.55) + (fieldY - 0.5) * 0.27
                readonly property real travel: inRibbon ? 0 : (1 - sky.sweep) * (0.29 + 0.47 * depth)

                x: (0.5 + (fieldX - 0.5) * (1 + travel) + sky.flyby * depth * 0.21
                    + Math.sin(phase + sky.elapsed * 0.9 + drift) * 0.008) * sky.width - width / 2
                // The ribbon brightens in place as the scattered field fades.
                y: ((inRibbon ? ribbonY : fieldY + travel * (0.5 - fieldX))
                    + Math.sin(phase + sky.elapsed * 0.65 + drift) * (inRibbon ? 0.0018 : 0.009))
                    * sky.height - height / 2
                width: (inRibbon ? 3.7 + depth * 27
                                 : 2.3 + depth * (30 - 14 * sky.cloud + 33 * sky.flyby))
                    * sky.height / 720
                height: width
                source: index % 5 === 0 ? "dust-white.png" : "dust-gold.png"
                opacity: Math.min(1, 0.18 + 0.78 * noise(17) + sky.flyby * depth * 0.48)
                    * (0.79 + 0.21 * Math.sin(phase + sky.elapsed * 2.1 + 3 * drift))
                    * (inRibbon ? sky.ribbon : 1 - 0.60 * sky.ribbon)
            }
        }
    }
}

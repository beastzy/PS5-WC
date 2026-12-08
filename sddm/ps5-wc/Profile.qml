import QtQuick

Item {
    id: card
    property string label
    property string portrait
    property bool chosen
    property bool highlighted: chosen
    property bool animateChanges: true
    property bool other
    property real unit: 1
    signal picked()
    width: 226 * unit
    height: 266 * unit
    Accessible.role: Accessible.Button
    Accessible.name: label
    Accessible.onPressAction: picked()
    Rectangle {
        id: face
        anchors.horizontalCenter: parent.horizontalCenter
        y: 14 * unit
        width: 190 * unit
        height: width
        radius: width / 2
        gradient: Gradient {
            GradientStop { position: 0; color: card.other ? "#33363c" : "#547286" }
            GradientStop { position: 1; color: card.other ? "#222429" : "#273648" }
        }
        scale: card.chosen ? 1.06 : 0.90
        Behavior on scale {
            enabled: card.animateChanges
            NumberAnimation { duration: 180; easing.type: Easing.OutCubic }
        }
        Text {
            anchors.centerIn: parent
            text: card.other ? "+" : card.label.slice(0, 1).toUpperCase()
            font.pixelSize: 78 * card.unit
            font.weight: Font.Light
            color: "#ebeff4"
        }
        Canvas {
            id: photo
            anchors.fill: parent
            property string url: card.portrait
            property string loaded: ""
            function updateSource() {
                if (loaded.length && loaded !== url) unloadImage(loaded)
                loaded = url
                if (url.length) loadImage(url)
                requestPaint()
            }
            onUrlChanged: updateSource()
            Component.onCompleted: updateSource()
            onImageLoaded: requestPaint()
            onPaint: {
                const c = getContext("2d")
                c.reset()
                if (!url.length || !isImageLoaded(url)) return
                c.beginPath()
                c.arc(width/2, height/2, width/2, 0, Math.PI*2)
                c.clip()
                c.drawImage(url, 0, 0, width, height)
            }
        }
        FocusSheen {
            anchors.fill: parent
            radius: face.radius
            highlighted: card.highlighted && card.visible && card.enabled
        }
        Rectangle {
            anchors.fill: parent
            anchors.margins: -6 * card.unit
            radius: width / 2
            color: "transparent"
            border.width: Math.max(1, 2.5 * card.unit)
            border.color: "#f6f6f6"
            opacity: card.highlighted ? 1 : 0
            Behavior on opacity {
                enabled: card.animateChanges
                NumberAnimation { duration: 160 }
            }
        }
    }
    Text {
        anchors.horizontalCenter: parent.horizontalCenter
        y: 232 * card.unit
        width: parent.width
        text: card.label
        elide: Text.ElideRight
        horizontalAlignment: Text.AlignHCenter
        font.pixelSize: 24 * card.unit
        color: card.chosen ? "#ffffff" : "#c0c0c4"
    }
    MouseArea { anchors.fill: parent; onClicked: card.picked() }
}

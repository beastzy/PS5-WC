import QtQuick
import QtQuick.Controls.Basic

Button {
    id: button
    property real unit: 1
    padding: 12 * unit
    horizontalPadding: 20 * unit
    font.pixelSize: 20 * unit
    contentItem: Text {
        text: button.text
        font: button.font
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        color: button.activeFocus ? "#18191c" : "#f5f5f7"
    }
    background: Rectangle {
        color: button.activeFocus ? "#eff0f2" : (button.hovered ? "#57585e" : "#34363c")
        radius: height / 2
        FocusSheen {
            anchors.fill: parent
            radius: parent.radius
            highlighted: button.activeFocus && button.visible && button.enabled
        }
    }
}

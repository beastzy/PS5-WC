import QtQuick
import QtQuick.Controls.Basic

FocusScope {
    id: keyboard
    property real unit: 1
    property string confirmLabel: qsTr("Sign In")
    property int row: 1
    property int column: 0
    property bool shifted: false
    property bool symbols: false
    signal character(string value)
    signal erase()
    signal confirm()
    signal back()
    signal navigated()
    signal activated()

    readonly property var rows: {
        const keys = (symbols
            ? ["1234567890", "!@#$%^&*()", "-_+=/\\|[]{}", ".,:;?<>~`'\""]
            : ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"])
        const result = keys.map(line => line.split("").map(key => ({
            label: shifted && !symbols ? key.toUpperCase() : key,
            kind: "character",
            weight: 1
        })))
        result.push([
            {label: symbols ? qsTr("ABC") : qsTr("123 / #"), kind: "symbols", weight: 1.5},
            {label: qsTr("Shift"), kind: "shift", weight: 1.4},
            {label: qsTr("Space"), kind: "space", weight: 3.6},
            {label: qsTr("⌫"), kind: "erase", weight: 1.4},
            {label: confirmLabel, kind: "confirm", weight: 2.1}
        ])
        return result
    }
    readonly property real gap: 6 * unit
    readonly property real keyHeight: 42 * unit
    implicitHeight: rows.length * keyHeight + (rows.length - 1) * gap + 20 * unit
    activeFocusOnTab: true

    function reset() {
        shifted = false
        symbols = false
        row = 1
        column = 0
    }

    function keyRow(index) {
        return keyRows.itemAt(index)
    }

    function move(horizontal, vertical) {
        const nextRow = Math.max(0, Math.min(rows.length - 1, row + vertical))
        if (nextRow === row) {
            const nextColumn = Math.max(0, Math.min(rows[row].length - 1, column + horizontal))
            if (nextColumn !== column) {
                column = nextColumn
                navigated()
            }
            return
        }
        const current = keyRow(row).keyAt(column)
        const center = current.x + current.width / 2
        const target = keyRow(nextRow)
        let nearest = 0
        let distance = Infinity
        for (let i = 0; i < rows[nextRow].length; ++i) {
            const key = target.keyAt(i)
            const delta = Math.abs(key.x + key.width / 2 - center)
            if (delta < distance) {
                distance = delta
                nearest = i
            }
        }
        column = nearest
        row = nextRow
        navigated()
    }

    function activate() {
        const key = rows[row][column]
        activated()
        switch (key.kind) {
        case "symbols":
            symbols = !symbols
            shifted = false
            break
        case "shift":
            if (symbols) symbols = false
            shifted = !shifted
            break
        case "erase":
            erase()
            break
        case "confirm":
            confirm()
            break
        case "space":
            character(" ")
            break
        default:
            character(key.label)
            if (shifted && /^[A-Z]$/.test(key.label)) shifted = false
        }
    }

    Keys.onLeftPressed: move(-1, 0)
    Keys.onRightPressed: move(1, 0)
    Keys.onUpPressed: move(0, -1)
    Keys.onDownPressed: move(0, 1)
    Keys.onReturnPressed: activate()
    Keys.onEnterPressed: activate()
    Keys.onSpacePressed: activate()
    Keys.onEscapePressed: back()

    Rectangle {
        anchors.fill: parent
        radius: 15 * keyboard.unit
        color: "transparent"
        border.color: "#ffffff"
        border.width: Math.max(1, keyboard.unit)
    }
    Column {
        anchors.fill: parent
        anchors.margins: 10 * keyboard.unit
        spacing: keyboard.gap
        Repeater {
            id: keyRows
            model: keyboard.rows.length
            Row {
                id: keyRow
                required property int index
                property var keys: keyboard.rows[index]
                readonly property real totalWeight: keys.reduce((sum, key) => sum + key.weight, 0)
                width: parent.width
                height: keyboard.keyHeight
                spacing: keyboard.gap

                function keyAt(i) { return keyButtons.itemAt(i) }

                Repeater {
                    id: keyButtons
                    model: keyRow.keys.length
                    Button {
                        id: key
                        required property int index
                        readonly property var dataKey: keyRow.keys[index]
                        readonly property bool selected: keyboard.activeFocus
                            && keyboard.row === keyRow.index && keyboard.column === index
                        text: dataKey.label
                        width: (keyRow.width - keyRow.spacing * (keyRow.keys.length - 1))
                            * dataKey.weight / keyRow.totalWeight
                        height: keyboard.keyHeight
                        padding: 0
                        focusPolicy: Qt.NoFocus
                        Accessible.name: dataKey.kind === "erase" ? qsTr("Backspace") : text
                        font.pixelSize: 19 * keyboard.unit
                        onClicked: {
                            keyboard.forceActiveFocus()
                            keyboard.row = keyRow.index
                            keyboard.column = index
                            keyboard.activate()
                        }
                        contentItem: Text {
                            text: key.text
                            font: key.font
                            color: key.selected ? "#ffffff" : "#e7e8ec"
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }
                        background: Rectangle {
                            radius: 7 * keyboard.unit
                            color: "transparent"
                            border.width: key.selected ? Math.max(2, 2.75 * keyboard.unit) : 1
                            border.color: key.selected || key.hovered ? "#ffffff" : "#90ffffff"
                            FocusSheen {
                                anchors.fill: parent
                                radius: parent.radius
                                highlighted: key.selected && key.visible && key.enabled
                            }
                        }
                    }
                }
            }
        }
    }
}

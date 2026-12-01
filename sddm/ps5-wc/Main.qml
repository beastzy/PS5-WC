import QtQuick
import QtQuick.Controls.Basic

Rectangle {
    id: root
    width: 1280
    height: 720
    color: "#101115"
    readonly property real u: Math.min(width / 1500, height / 900)
    property int selection: Math.min(users.count, Math.max(0, userModel.lastIndex + 1))
    property bool signing: false
    property bool busy: false
    property string loginName: ""
    property string displayName: ""
    property string error: ""
    property date now: new Date()

    function choose(index) {
        selection = index
        const profile = index > 0 ? users.itemAt(index - 1) : null
        loginName = profile ? profile.login : ""
        displayName = profile ? profile.label : ""
        signing = true
        error = ""
        password.clear()
        manual.clear()
        if (profile) password.forceActiveFocus()
        else manual.forceActiveFocus()
    }
    function back() {
        if (busy) return
        password.clear()
        manual.clear()
        signing = false
        error = ""
        picker.forceActiveFocus()
    }
    function submit() {
        const name = loginName || manual.text.trim()
        if (!name || busy || sessions.currentIndex < 0) return
        busy = true
        error = ""
        sddm.login(name, password.text, sessions.currentIndex)
        password.clear()
    }
    function controllerAction(action) {
        if (busy || powerMenu.opened) return
        if (action === "back") {
            if (sessions.activeFocus)
                (signing ? password : picker).forceActiveFocus()
            else if (signing)
                back()
            return
        }
        if (sessions.activeFocus) {
            if (action === "left") sessions.decrementCurrentIndex()
            if (action === "right") sessions.incrementCurrentIndex()
            if (action === "select" || action === "up")
                (signing ? password : picker).forceActiveFocus()
            return
        }
        if (action === "down") {
            sessions.forceActiveFocus()
        } else if (signing) {
            if (action === "select") {
                if (manual.activeFocus) password.forceActiveFocus()
                else if (password.text.length > 0) submit()
                else password.forceActiveFocus()
            }
        } else {
            if (action === "left") selection = Math.max(0, selection - 1)
            if (action === "right") selection = Math.min(users.count, selection + 1)
            if (action === "select") choose(selection)
        }
    }

    Loader {
        id: controller
        // The installed theme contains the compiled plugin. Source previews
        // can also run without it.
        source: typeof config !== "undefined" && config.boolValue("ControllerEnabled")
                ? "ControllerBridge.qml" : ""
        onLoaded: item.active = Qt.binding(() => root.Window.window !== null
                                                  && root.Window.window.active)
    }
    Connections {
        target: controller.item
        function onAction(name) { root.controllerAction(name) }
    }
    Connections {
        target: sddm
        function onLoginSucceeded() {
            // Some display servers retain the greeter during the session handoff.
            // Clear its pending state so it can be reused if the session exits.
            root.busy = false
            root.back()
        }
        function onLoginFailed() {
            root.busy = false
            root.error = qsTr("Sign-in failed. Try again.")
            password.forceActiveFocus()
        }
    }
    Timer { interval: 1000; running: true; repeat: true; onTriggered: root.now = new Date() }
    Backdrop { anchors.fill: parent }
    Item {
        anchors.fill: parent
        NumberAnimation on opacity { from: 0; to: 1; duration: 650; easing.type: Easing.OutCubic }
        Text {
            x: root.width * 0.05
            y: root.height * 0.053
            text: qsTr("Welcome Back to PS5-WC")
            font.pixelSize: 26 * root.u
            font.weight: Font.Light
            color: "#e4e3e6"
        }
        Text {
            anchors.right: parent.right
            anchors.rightMargin: root.width * 0.05
            y: root.height * 0.053
            text: Qt.formatTime(root.now, Qt.locale().timeFormat(Locale.ShortFormat))
            font.pixelSize: 26 * root.u
            font.weight: Font.Light
            color: "#e4e3e6"
        }
        FocusScope {
            id: picker
            visible: !root.signing
            anchors.fill: parent
            focus: true
            activeFocusOnTab: true
            Keys.onLeftPressed: root.selection = Math.max(0, root.selection - 1)
            Keys.onRightPressed: root.selection = Math.min(users.count, root.selection + 1)
            Keys.onReturnPressed: root.choose(root.selection)
            Keys.onEnterPressed: root.choose(root.selection)
            Keys.onSpacePressed: root.choose(root.selection)
            Keys.onDownPressed: sessions.forceActiveFocus()
            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                y: parent.height * 0.26
                text: qsTr("Who’s using this controller?")
                color: "#f4f4f6"
                font.pixelSize: 48 * root.u
                font.weight: Font.Light
            }
            Row {
                id: profiles
                y: picker.height * 0.43
                spacing: 34 * root.u
                x: picker.width / 2 - other.width / 2 - root.selection * (other.width + spacing)
                Behavior on x { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
                Profile {
                    id: other
                    label: qsTr("Other User")
                    other: true
                    chosen: root.selection === 0 && picker.activeFocus
                    unit: root.u
                    onPicked: root.choose(0)
                }
                Repeater {
                    id: users
                    model: userModel
                    Profile {
                        required property int index
                        required property string name
                        required property string realName
                        required property string icon
                        readonly property string login: name
                        label: realName || name
                        portrait: icon
                        chosen: root.selection === index + 1 && picker.activeFocus
                        unit: root.u
                        onPicked: root.choose(index + 1)
                    }
                }
            }
        }
        Column {
            anchors.centerIn: parent
            width: Math.min(root.width * 0.82, 410 * root.u)
            spacing: 18 * root.u
            visible: root.signing
            Text {
                text: root.displayName || qsTr("Other User")
                color: "white"
                width: parent.width
                elide: Text.ElideRight
                horizontalAlignment: Text.AlignHCenter
                font.pixelSize: 44 * root.u
                font.weight: Font.Light
            }
            TextField {
                id: manual
                width: parent.width
                visible: !root.loginName
                enabled: !root.busy
                font.pixelSize: 23 * root.u
                padding: 13 * root.u
                placeholderText: qsTr("Username")
                onAccepted: password.forceActiveFocus()
                Keys.onEscapePressed: root.back()
            }
            TextField {
                id: password
                width: parent.width
                enabled: !root.busy
                font.pixelSize: 23 * root.u
                padding: 13 * root.u
                placeholderText: qsTr("Password")
                echoMode: TextInput.Password
                onAccepted: root.submit()
                Keys.onEscapePressed: root.back()
            }
            Text {
                visible: text.length > 0
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
                color: "#ffd1bb"
                text: root.error
                font.pixelSize: 18 * root.u
            }
            Row {
                spacing: 12 * root.u
                anchors.horizontalCenter: parent.horizontalCenter
                ActionButton {
                    unit: root.u
                    text: qsTr("Back")
                    enabled: !root.busy
                    onClicked: root.back()
                }
                ActionButton {
                    unit: root.u
                    text: root.busy ? qsTr("Signing in…") : qsTr("Sign In")
                    enabled: !root.busy && (root.loginName || manual.text.trim()) && sessions.currentIndex >= 0
                    onClicked: root.submit()
                }
            }
        }
        ComboBox {
            id: sessions
            anchors.bottom: parent.bottom
            anchors.left: parent.left
            anchors.margins: 45 * root.u
            width: Math.min(300 * root.u, root.width * 0.29)
            font.pixelSize: 19 * root.u
            model: sessionModel
            textRole: "name"
            currentIndex: sessionModel.lastIndex >= 0 && sessionModel.lastIndex < count ? sessionModel.lastIndex : (count ? 0 : -1)
            enabled: !root.busy
            Accessible.name: qsTr("Desktop session")
            Keys.onUpPressed: event => {
                if (popup.opened) event.accepted = false
                else if (root.signing) password.forceActiveFocus()
                else picker.forceActiveFocus()
            }
            background: Rectangle {
                color: sessions.activeFocus ? "#47494f" : "#24252b"
                radius: height / 2
                border.color: sessions.activeFocus ? "#f3f3f3" : "#36373d"
            }
            palette.button: "#33343a"
            palette.buttonText: "#f3f3f3"
            palette.window: "#292a30"
            palette.text: "#f3f3f3"
        }
        Text {
            visible: !root.signing
            anchors.right: parent.right
            anchors.rightMargin: 52 * root.u
            anchors.verticalCenter: power.verticalCenter
            color: "#d4d5d8"
            text: controller.item && controller.item.connected ? qsTr("✕   Select") : qsTr("↵   Select")
            font.pixelSize: 19 * root.u
        }
        ActionButton {
            id: power
            text: "⏻"
            Accessible.name: qsTr("Power options")
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 45 * root.u
            anchors.horizontalCenter: parent.horizontalCenter
            unit: root.u
            visible: sddm.canPowerOff || sddm.canReboot
            enabled: !root.busy
            onClicked: powerMenu.open()
            Menu {
                id: powerMenu
                y: -height
                x: (power.width - width) / 2
                MenuItem { text: qsTr("Restart"); enabled: sddm.canReboot; onTriggered: sddm.reboot() }
                MenuItem { text: qsTr("Power Off"); enabled: sddm.canPowerOff; onTriggered: sddm.powerOff() }
            }
        }
    }
    Component.onCompleted: picker.forceActiveFocus()
}

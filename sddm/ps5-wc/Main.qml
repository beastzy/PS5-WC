import QtQuick
import QtQuick.Controls.Basic

Rectangle {
    id: root

    component PowerButton: ActionButton {
        id: powerAction
        Keys.onPressed: event => {
            if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                event.accepted = true
                if (!event.isAutoRepeat) powerAction.clicked()
            }
        }
    }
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
    property string profilePortrait: ""
    property Item entryField: password
    property bool keyboardSubmitted: false
    property bool loginRequested: false
    property bool loginComplete: false
    readonly property bool waylandGreeter: Qt.platform.pluginName === "wayland"
    property bool leftGreeter: false
    property real loginUiOpacity: busy || loginComplete ? 0 : 1
    property string requestedManager: ""
    property bool changingManager: false
    property string managerMessage: ""
    readonly property bool managerAvailable: controller.item && controller.item.managerAvailable
    readonly property bool controllerEnabled: typeof config !== "undefined" && config.boolValue("ControllerEnabled")
    readonly property bool audioEnabled: typeof config !== "undefined" && config.boolValue("AudioEnabled")
    readonly property bool startupEnabled: typeof config !== "undefined" && config.boolValue("StartupIntroEnabled")
    property bool profilesReady: false
    readonly property bool animateProfiles: profilesReady && !startup.showing && !loginComplete
                                            && root.Window.window !== null && root.Window.window.visible
    property bool playStartup: false
    property real skipFade: 1
    property date now: new Date()

    function cue(name) {
        if (controller.item) controller.item.cue(name)
    }

    function moveProfile(direction) {
        const next = Math.max(0, Math.min(users.count, selection + direction))
        if (next === selection) return
        selection = next
        cue("move")
    }

    function choose(index, useKeyboard = false) {
        loginComplete = false
        cue("select")
        selection = index
        const profile = index > 0 ? users.itemAt(index - 1) : null
        loginName = profile ? profile.login : ""
        displayName = profile ? profile.label : ""
        profilePortrait = profile ? profile.portrait : ""
        signing = true
        error = ""
        password.clear()
        manual.clear()
        entryField = profile ? password : manual
        keyboard.reset()
        if (useKeyboard) keyboard.forceActiveFocus()
        else entryField.forceActiveFocus()
        hidePlatformKeyboard()
    }
    function back(withSound = true) {
        if (busy) return
        if (withSound) cue("back")
        password.clear()
        manual.clear()
        signing = false
        error = ""
        picker.forceActiveFocus()
    }
    function hidePlatformKeyboard() {
        if (signing && Qt.inputMethod.visible) Qt.inputMethod.hide()
    }

    function editField(value, deleting) {
        const field = entryField
        const from = field.selectionStart
        const to = field.selectionEnd
        if (from !== to) {
            field.remove(from, to)
        } else if (deleting && from > 0) {
            const at = field.text.charCodeAt(from - 1)
            const previous = field.text.charCodeAt(from - 2)
            const count = at >= 0xdc00 && at <= 0xdfff
                       && previous >= 0xd800 && previous <= 0xdbff ? 2 : 1
            field.remove(from - count, from)
        }
        if (!deleting) field.insert(from, value)
    }

    function confirmKeyboard() {
        if (entryField === manual) {
            if (manual.text.trim()) entryField = password
        } else {
            submit()
        }
    }

    function submit() {
        const name = loginName || manual.text.trim()
        if (!name || busy || loginComplete || sessions.currentIndex < 0) return
        keyboardSubmitted = keyboard.activeFocus
        if (!keyboardSubmitted) cue("select")
        loginRequested = false
        busy = true
        error = ""
        loginFrameTimeout.start()
    }

    function requestLogin() {
        if (!busy || loginRequested) return
        loginRequested = true
        loginFrameTimeout.stop()
        const name = loginName || manual.text.trim()
        const secret = password.text
        password.clear()
        sddm.login(name, secret, sessions.currentIndex)
    }

    function selectManager(manager) {
        if (!managerAvailable || changingManager) return
        requestedManager = manager
        managerMessage = ""
        cue("select")
        confirmManager.forceActiveFocus()
    }

    function changeManager() {
        if (!requestedManager || !managerAvailable || changingManager) return
        changingManager = true
        managerMessage = qsTr("Changing login manager…")
        controller.item.changeManager(requestedManager)
    }

    function managerFinished(success) {
        changingManager = false
        managerMessage = success ? qsTr("Login manager changed. Restart to use it.")
                                 : qsTr("Could not change the login manager.")
        requestedManager = ""
        gdmChoice.forceActiveFocus()
        if (success && sddm.canReboot) sddm.reboot()
    }

    function focusSignIn() {
        (root.signing ? root.entryField : picker).forceActiveFocus()
    }

    function focusPower(fallback) {
        if (power.visible && power.enabled)
            power.forceActiveFocus()
        else if (fallback)
            fallback.forceActiveFocus()
    }

    function focusLeftOfPower() {
        (loginManager.visible ? loginManager : sessions).forceActiveFocus()
    }

    function controllerAction(action) {
        if (startup.showing) {
            if (action === "select" || action === "back")
                startup.finish(true)
            return
        }
        if (busy || loginComplete) return
        if (powerMenu.opened) {
            if (action === "back") powerMenu.close()
            if (action === "up" && restart.enabled) restart.forceActiveFocus()
            if (action === "down" && shutDown.enabled) shutDown.forceActiveFocus()
            if (action === "select" && restart.activeFocus) restart.clicked()
            else if (action === "select" && shutDown.activeFocus) shutDown.clicked()
            return
        }
        if (managerChooser.opened) {
            if (changingManager) return
            if (action === "back") {
                managerChooser.close()
                return
            }
            if (requestedManager) {
                if (action === "up") confirmManager.forceActiveFocus()
                if (action === "down") cancelManager.forceActiveFocus()
                if (action === "select" && cancelManager.activeFocus) managerChooser.close()
                else if (action === "select") changeManager()
                return
            }
            if (action === "up" && gdmChoice.enabled) gdmChoice.forceActiveFocus()
            if (action === "down" && sddmChoice.enabled) sddmChoice.forceActiveFocus()
            if (action === "select" && gdmChoice.activeFocus) selectManager("GDM")
            if (action === "select" && sddmChoice.activeFocus) selectManager("SDDM")
            return
        }
        if (loginManager.activeFocus) {
            if (action === "select") managerChooser.open()
            if (action === "up" || action === "back") focusSignIn()
            if (action === "left") sessions.forceActiveFocus()
            if (action === "right" || action === "down") focusPower(null)
            return
        }
        if (power.activeFocus) {
            if (action === "select") powerMenu.open()
            if (action === "up" || action === "back") focusSignIn()
            if (action === "left") focusLeftOfPower()
            return
        }
        if (action === "back") {
            if (sessions.activeFocus)
                focusSignIn()
            else if (signing)
                back()
            return
        }
        if (sessions.activeFocus) {
            if (action === "left") sessions.decrementCurrentIndex()
            if (action === "right") sessions.incrementCurrentIndex()
            if (action === "down") {
                if (loginManager.visible) loginManager.forceActiveFocus()
                else focusPower(null)
            }
            if (action === "select" || action === "up")
                focusSignIn()
            return
        }
        if (signing) {
            keyboard.forceActiveFocus()
            if (action === "left") keyboard.move(-1, 0)
            if (action === "right") keyboard.move(1, 0)
            if (action === "up") keyboard.move(0, -1)
            if (action === "down") keyboard.move(0, 1)
            if (action === "select") keyboard.activate()
        } else {
            if (action === "down") focusPower(sessions)
            if (action === "left") moveProfile(-1)
            if (action === "right") moveProfile(1)
            if (action === "select") choose(selection, true)
        }
    }

    Connections {
        target: Qt.inputMethod
        function onVisibleChanged() { root.hidePlatformKeyboard() }
    }

    Loader {
        id: controller
        // The installed theme contains the compiled plugin. Source previews
        // can also run without it.
        source: "ControllerBridge.qml"
        onLoaded: {
            item.active = Qt.binding(() => root.Window.window !== null && root.Window.window.active)
            item.controllerEnabled = Qt.binding(() => root.controllerEnabled)
            item.window = Qt.binding(() => root.Window.window)
            item.audioEnabled = Qt.binding(() => root.profilesReady && root.audioEnabled && !root.loginComplete)
            item.startupPlaying = Qt.binding(() => startup.showing)
        }
    }
    Connections {
        target: controller.item
        function onAction(name) { root.controllerAction(name) }
        function onManagerFinished(success) { root.managerFinished(success) }
        function onVolumeAdjusted(percent, isMuted) {
            volumeFlyout.percent = percent
            volumeFlyout.muted = isMuted
            volumeFlyout.opacity = 1
            volumeTimeout.restart()
        }
    }
    Behavior on loginUiOpacity {
        NumberAnimation { duration: root.busy ? 100 : 150; easing.type: Easing.InOutSine }
    }
    Timer {
        id: loginFrameTimeout
        // Let sign-in proceed if the greeter stops receiving rendered frames.
        interval: 250
        onTriggered: root.requestLogin()
    }
    Connections {
        target: root.busy && !root.loginRequested ? root.Window.window : null
        function onFrameSwapped() {
            // The outgoing scanout can outlive the greeter. Present the
            // wallpaper without sign-in outlines before SDDM can switch VTs.
            if (root.loginUiOpacity === 0) root.requestLogin()
        }
    }
    Connections {
        target: root.Window.window
        function onClosing(event) {
            // SDDM closes its greeter as soon as authentication succeeds.
            // Keep the Wayland surface mapped until the seat switches so the
            // display can retain the backdrop while the desktop initializes.
            if (root.waylandGreeter && (root.busy || root.loginComplete))
                event.accepted = false
        }
    }
    Connections {
        target: Qt.application
        function onStateChanged() {
            if (!root.loginComplete) return
            if (Qt.application.state !== Qt.ApplicationActive) {
                root.leftGreeter = true
            } else if (root.leftGreeter) {
                if (controller.item) controller.item.resetVolume()
                root.leftGreeter = false
                root.loginComplete = false
                root.back(false)
            }
        }
    }
    Connections {
        target: sddm
        function onLoginSucceeded() {
            root.leftGreeter = Qt.application.state !== Qt.ApplicationActive
            root.loginComplete = true
            root.busy = false
            password.clear()
            manual.clear()
        }
        function onLoginFailed() {
            root.cue("dialog")
            root.busy = false
            root.error = qsTr("Sign-in failed. Try again.")
            if (root.keyboardSubmitted) keyboard.forceActiveFocus()
            else password.forceActiveFocus()
        }
    }
    Timer { interval: 1000; running: true; repeat: true; onTriggered: root.now = new Date() }
    Backdrop {
        anchors.fill: parent
        artwork: Qt.resolvedUrl("intro-background.png")
        warmOpacity: !root.profilesReady ? 0 : startup.warmOpacity
        blueOpacity: startup.blueOpacity
        settledOpacity: !root.profilesReady ? 0
                        : startup.playingBackdrop ? startup.fade(13.35, 17.68) : 1
        elapsed: startup.playingBackdrop ? startup.elapsed : startup.backdropEnd
        prepareIntroDust: root.profilesReady && startup.playingBackdrop
        idleMotion: root.profilesReady && !startup.playingBackdrop && !root.loginComplete
                    && root.Window.window !== null && root.Window.window.visible
    }
    AnimatedImage {
        id: bootParticles
        readonly property real startTime: 9.673
        anchors.fill: parent
        // Particle sweep and profile backdrop from https://www.youtube.com/watch?v=k_6M31kHTzk.
        // The source profile widgets are masked so only local sign-in UI is shown.
        source: startup.playingBackdrop ? "boot-particles.webp" : ""
        playing: startup.playingBackdrop && startup.elapsed >= startTime
        opacity: startup.fade(9.84, 10.06) * (1 - startup.fade(17.68, startup.backdropEnd))
        visible: status === AnimatedImage.Ready && opacity > 0
        cache: false

        Timer {
            interval: 250
            repeat: true
            running: bootParticles.playing && startup.elapsed >= 13.35
            onTriggered: {
                // AnimatedImage can lose time to image decoding. Correct gradually
                // during the ribbon so the profile reveal stays on the same clock.
                const frame = Math.floor((startup.elapsed - bootParticles.startTime) * 30)
                const lag = frame - bootParticles.currentFrame
                bootParticles.speed = Math.max(0.94, Math.min(1.28, 1 + 0.026 * lag))
            }
        }
    }
    Text {
        anchors.horizontalCenter: parent.horizontalCenter
        y: root.height * 0.139
        text: qsTr("Welcome Back to PS5-WC")
        font.pixelSize: Math.round(root.height * 0.05)
        font.weight: Font.Light
        color: "#f4f4f6"
        visible: root.profilesReady && opacity > 0
        opacity: startup.headingOpacity * root.skipFade * root.loginUiOpacity
    }
    Item {
        id: profileContent
        anchors.fill: parent
        visible: root.profilesReady && startup.profileOpacity * root.skipFade > 0
        enabled: visible && !startup.showing && !root.busy && !root.loginComplete
        opacity: startup.profileOpacity * root.skipFade * root.loginUiOpacity
        NumberAnimation {
            id: profilesFade
            target: root
            property: "skipFade"
            from: 0
            to: 1
            duration: 430
            easing.type: Easing.OutCubic
        }
        Text {
            anchors.right: parent.right
            anchors.rightMargin: root.width * 0.05
            y: root.height * 0.049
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
            Keys.onLeftPressed: root.moveProfile(-1)
            Keys.onRightPressed: root.moveProfile(1)
            Keys.onReturnPressed: root.choose(root.selection)
            Keys.onEnterPressed: root.choose(root.selection)
            Keys.onSpacePressed: root.choose(root.selection)
            Keys.onDownPressed: root.focusPower(sessions)
            transform: Translate { y: startup.profileOffset }
            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                y: parent.height * 0.222
                text: qsTr("Who’s using this controller?")
                color: "#e4e3e6"
                font.pixelSize: Math.round(root.height * 0.028)
                font.weight: Font.Light
            }
            Column {
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.bottom: profiles.top
                anchors.bottomMargin: root.height * 0.005
                visible: !!controller.item && controller.item.connected
                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: "1"
                    color: "#f4f4f6"
                    font.pixelSize: Math.round(root.height * 0.016)
                }
                Image {
                    anchors.horizontalCenter: parent.horizontalCenter
                    source: "profile-controller.png"
                    width: root.height * 0.039
                    height: root.height * 0.024
                    fillMode: Image.PreserveAspectFit
                }
            }
            Row {
                id: profiles
                y: picker.height * 0.368
                spacing: 34 * root.u
                x: picker.width / 2 - other.width / 2 - root.selection * (other.width + spacing)
                Behavior on x {
                    enabled: root.animateProfiles
                    NumberAnimation { duration: 220; easing.type: Easing.OutCubic }
                }
                Profile {
                    id: other
                    label: qsTr("Other User")
                    other: true
                    chosen: root.selection === 0
                    highlighted: chosen && picker.focus
                    animateChanges: root.animateProfiles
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
                        chosen: root.selection === index + 1
                        highlighted: chosen && picker.focus
                        animateChanges: root.animateProfiles
                        unit: root.u
                        onPicked: root.choose(index + 1)
                    }
                }
            }
        }
        Column {
            anchors.horizontalCenter: parent.horizontalCenter
            y: parent.height * (root.loginName ? 0.22 : 0.17)
            width: Math.min(root.width * 0.9, 660 * root.u)
            spacing: 12 * root.u
            visible: root.signing

            Profile {
                anchors.horizontalCenter: parent.horizontalCenter
                label: root.displayName || qsTr("Other User")
                portrait: root.profilePortrait
                other: !root.loginName
                chosen: true
                enabled: false
                unit: root.u * 0.65
            }
            TextField {
                id: manual
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.min(parent.width, 320 * root.u)
                visible: !root.loginName
                enabled: !root.busy
                font.pixelSize: 21 * root.u
                padding: 8 * root.u
                placeholderText: qsTr("Username")
                inputMethodHints: Qt.ImhNoPredictiveText
                color: "#f3f4f8"
                placeholderTextColor: "#b2b6c0"
                selectionColor: "#5c7095"
                background: Rectangle {
                    radius: 8 * root.u
                    color: "transparent"
                    border.width: Math.max(1, root.u * (root.entryField === manual ? 2 : 1))
                    border.color: root.entryField === manual ? "#ffffff" : "#baffffff"
                    FocusSheen {
                        anchors.fill: parent
                        radius: parent.radius
                        highlighted: manual.activeFocus && manual.visible && manual.enabled
                    }
                }
                onActiveFocusChanged: {
                    if (activeFocus) {
                        root.entryField = manual
                        root.hidePlatformKeyboard()
                    }
                }
                onAccepted: password.forceActiveFocus()
                Keys.onDownPressed: keyboard.forceActiveFocus()
                Keys.onEscapePressed: root.back()
            }
            TextField {
                id: password
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.min(parent.width, 320 * root.u)
                enabled: !root.busy
                font.pixelSize: 21 * root.u
                padding: 8 * root.u
                placeholderText: qsTr("Password")
                echoMode: TextInput.Password
                inputMethodHints: Qt.ImhHiddenText | Qt.ImhSensitiveData | Qt.ImhNoPredictiveText
                color: "#f3f4f8"
                placeholderTextColor: "#b2b6c0"
                selectionColor: "#5c7095"
                background: Rectangle {
                    radius: 8 * root.u
                    color: "transparent"
                    border.width: Math.max(1, root.u * (root.entryField === password ? 2 : 1))
                    border.color: root.entryField === password ? "#ffffff" : "#baffffff"
                    FocusSheen {
                        anchors.fill: parent
                        radius: parent.radius
                        highlighted: password.activeFocus && password.visible && password.enabled
                    }
                }
                onActiveFocusChanged: {
                    if (activeFocus) {
                        root.entryField = password
                        root.hidePlatformKeyboard()
                    }
                }
                onAccepted: root.submit()
                Keys.onUpPressed: if (manual.visible) manual.forceActiveFocus()
                Keys.onDownPressed: keyboard.forceActiveFocus()
                Keys.onEscapePressed: root.back()
            }
            Item { width: 1; height: 13 * root.u }
            LoginKeyboard {
                id: keyboard
                unit: root.u
                width: parent.width
                enabled: !root.busy
                confirmLabel: root.entryField === manual ? qsTr("Next") : qsTr("Sign In")
                onCharacter: value => root.editField(value, false)
                onErase: root.editField("", true)
                onConfirm: root.confirmKeyboard()
                onBack: root.back()
                onNavigated: root.cue("move")
                onActivated: root.cue("select")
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
                anchors.horizontalCenter: parent.horizontalCenter
                spacing: 16 * root.u
                ActionButton {
                    unit: root.u * 0.82
                    text: qsTr("Back")
                    enabled: !root.busy
                    onClicked: root.back()
                }
                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.busy ? qsTr("Signing in…")
                        : qsTr("Arrow keys or D-pad to move  ·  Enter or Cross/A to select")
                    color: "#c5c7ce"
                    font.pixelSize: 17 * root.u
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
            onCurrentIndexChanged: if (activeFocus) root.cue("move")
            Accessible.name: qsTr("Desktop session")
            Keys.onDownPressed: event => {
                if (popup.opened) event.accepted = false
                else if (loginManager.visible) loginManager.forceActiveFocus()
                else if (power.visible) root.focusPower(null)
                else event.accepted = false
            }
            Keys.onUpPressed: event => {
                if (popup.opened) event.accepted = false
                else root.focusSignIn()
            }
            background: Rectangle {
                color: sessions.activeFocus ? "#47494f" : "#24252b"
                radius: height / 2
                border.color: sessions.activeFocus ? "#f3f3f3" : "#36373d"
                FocusSheen {
                    anchors.fill: parent
                    radius: parent.radius
                    highlighted: sessions.activeFocus && !sessions.popup.opened && sessions.enabled
                }
            }
            delegate: ItemDelegate {
                id: sessionChoice
                required property int index
                required property string name
                width: sessions.width
                text: name
                palette: sessions.palette
                highlighted: sessions.highlightedIndex === index
                FocusSheen {
                    anchors.fill: parent
                    highlighted: sessionChoice.highlighted && sessions.popup.opened
                }
            }
            popup.background: PopupSurface { radius: 12 * root.u }
            palette.button: "#33343a"
            palette.buttonText: "#f3f3f3"
            palette.window: "#292a30"
            palette.text: "#f3f3f3"
        }
        ActionButton {
            id: loginManager
            anchors.left: sessions.right
            anchors.leftMargin: 16 * root.u
            anchors.verticalCenter: sessions.verticalCenter
            unit: root.u
            text: qsTr("Change Login Manager")
            visible: !root.signing
            enabled: !root.busy
            KeyNavigation.up: picker
            KeyNavigation.left: sessions
            Keys.onRightPressed: root.focusPower(null)
            Keys.onDownPressed: root.focusPower(null)
            Keys.onReturnPressed: managerChooser.open()
            onClicked: managerChooser.open()
        }
        Popup {
            id: managerChooser
            parent: Overlay.overlay
            x: (root.width - width) / 2
            y: (root.height - height) / 2
            width: Math.min(480 * root.u, root.width * 0.85)
            modal: true
            focus: true
            padding: 25 * root.u
            closePolicy: root.changingManager ? Popup.NoAutoClose : Popup.CloseOnEscape | Popup.CloseOnPressOutside
            onOpened: {
                root.requestedManager = ""
                root.managerMessage = ""
                if (gdmChoice.enabled) gdmChoice.forceActiveFocus()
            }
            onClosed: loginManager.forceActiveFocus()
            background: PopupSurface { radius: 14 * root.u }
            contentItem: Column {
                spacing: 12 * root.u
                Text {
                    width: parent.width
                    color: "#f5f5f7"
                    horizontalAlignment: Text.AlignHCenter
                    text: qsTr("Change Login Manager")
                    font.pixelSize: 23 * root.u
                }
                ActionButton {
                    id: gdmChoice
                    width: parent.width
                    unit: root.u
                    text: "GDM"
                    visible: !root.requestedManager
                    enabled: root.managerAvailable
                    opacity: enabled ? 1.0 : 0.5
                    KeyNavigation.down: sddmChoice
                    Keys.onReturnPressed: root.selectManager(text)
                    onClicked: root.selectManager(text)
                }
                ActionButton {
                    id: sddmChoice
                    width: parent.width
                    unit: root.u
                    text: "SDDM"
                    visible: !root.requestedManager
                    enabled: root.managerAvailable
                    opacity: enabled ? 1.0 : 0.5
                    KeyNavigation.up: gdmChoice
                    Keys.onReturnPressed: root.selectManager(text)
                    onClicked: root.selectManager(text)
                }
                Text {
                    width: parent.width
                    visible: text.length > 0
                    color: "#d4d5d8"
                    wrapMode: Text.WordWrap
                    text: root.managerMessage ||
                          (root.requestedManager ? qsTr("Switch to %1 and restart?").arg(root.requestedManager) :
                          (root.managerAvailable ? "" : qsTr("Switching requires both managers and the PS5-WC greeter switch service.")))
                    font.pixelSize: 17 * root.u
                }
                ActionButton {
                    id: confirmManager
                    width: parent.width
                    unit: root.u
                    text: qsTr("Switch and Restart")
                    visible: root.requestedManager !== ""
                    enabled: !root.changingManager
                    KeyNavigation.down: cancelManager
                    Keys.onReturnPressed: root.changeManager()
                    onClicked: root.changeManager()
                }
                ActionButton {
                    id: cancelManager
                    width: parent.width
                    unit: root.u
                    text: qsTr("Cancel")
                    visible: root.requestedManager !== "" && !root.changingManager
                    KeyNavigation.up: confirmManager
                    Keys.onReturnPressed: managerChooser.close()
                    onClicked: managerChooser.close()
                }
            }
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
        PowerButton {
            id: power
            text: "⏻"
            Accessible.name: qsTr("Power options")
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 45 * root.u
            anchors.horizontalCenter: parent.horizontalCenter
            unit: root.u
            visible: sddm.canPowerOff || sddm.canReboot
            enabled: !root.busy
            Keys.onUpPressed: root.focusSignIn()
            Keys.onEscapePressed: root.focusSignIn()
            Keys.onLeftPressed: root.focusLeftOfPower()
            onClicked: powerMenu.open()
            Popup {
                id: powerMenu
                y: -height - 10 * root.u
                x: (power.width - width) / 2
                width: 290 * root.u
                padding: 16 * root.u
                focus: true
                modal: true
                dim: false
                closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
                background: PopupSurface { radius: 14 * root.u }
                onOpened: (restart.enabled ? restart : shutDown).forceActiveFocus()
                onClosed: if (power.visible && power.enabled) power.forceActiveFocus()
                contentItem: Column {
                    spacing: 9 * root.u

                    Text {
                        width: parent.width
                        text: qsTr("Power options")
                        color: "#f5f5f7"
                        font.pixelSize: 22 * root.u
                        horizontalAlignment: Text.AlignHCenter
                    }
                    PowerButton {
                        id: restart
                        width: parent.width
                        unit: root.u
                        text: qsTr("Restart")
                        enabled: sddm.canReboot
                        opacity: enabled ? 1 : 0.55
                        KeyNavigation.down: shutDown
                        onClicked: {
                            powerMenu.close()
                            sddm.reboot()
                        }
                    }
                    PowerButton {
                        id: shutDown
                        width: parent.width
                        unit: root.u
                        text: qsTr("Power Off")
                        enabled: sddm.canPowerOff
                        opacity: enabled ? 1 : 0.55
                        KeyNavigation.up: restart
                        onClicked: {
                            powerMenu.close()
                            sddm.powerOff()
                        }
                    }
                }
            }
        }
    }
    Item {
        id: volumeFlyout
        z: 50
        anchors.top: parent.top
        anchors.right: parent.right
        anchors.topMargin: 103 * root.u
        anchors.rightMargin: 42 * root.u
        width: 342 * root.u
        height: 68 * root.u
        opacity: 0
        visible: opacity > 0 && !root.busy && !root.loginComplete
        property int percent: 100
        property bool muted: false
        Behavior on opacity { NumberAnimation { duration: 160; easing.type: Easing.OutCubic } }
        Timer {
            id: volumeTimeout
            interval: 1600
            onTriggered: volumeFlyout.opacity = 0
        }
        PopupSurface {
            anchors.fill: parent
            radius: 24 * root.u
        }
        Image {
            anchors.verticalCenter: parent.verticalCenter
            x: 18 * root.u
            height: 34 * root.u
            width: height
            sourceSize: Qt.size(Math.ceil(width * 2), Math.ceil(height * 2))
            source: "volume.svg"
            opacity: volumeFlyout.muted ? 0.48 : 1
        }
        Rectangle {
            anchors.verticalCenter: parent.verticalCenter
            x: 63 * root.u
            width: 174 * root.u
            height: 4 * root.u
            radius: height / 2
            color: "#3bffffff"
            Rectangle {
                width: volumeFlyout.muted ? 0 : parent.width * volumeFlyout.percent / 100
                height: parent.height
                radius: parent.radius
                color: "#f2f5fb"
            }
        }
        Text {
            anchors.verticalCenter: parent.verticalCenter
            anchors.right: parent.right
            anchors.rightMargin: 22 * root.u
            text: volumeFlyout.muted ? qsTr("Muted") : qsTr("%1%").arg(volumeFlyout.percent)
            font.pixelSize: 23 * root.u
            font.weight: Font.DemiBold
            color: "#f5f7fc"
        }
    }
    StartupIntro {
        id: startup
        enabledAtLaunch: root.playStartup
        anchors.fill: parent
        onFinished: skipped => {
            if (skipped) {
                root.skipFade = 0
                profilesFade.start()
            }
            picker.forceActiveFocus()
        }
    }

    Component.onCompleted: {
        root.playStartup = root.startupEnabled && !!controller.item && controller.item.claimWelcome()
        root.profilesReady = true
        if (root.playStartup)
            startup.start()
        else
            picker.forceActiveFocus()
    }
}

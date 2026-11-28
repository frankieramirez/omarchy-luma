import QtQuick
import QtQuick.Controls as QQC
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

Panel {
  id: root
  moduleName: "io.github.frankieramirez.luma"
  ipcTarget: "io.github.frankieramirez.luma"

  Commons.Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  readonly property string statePath: (Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/luma-state.json"

  property bool powerPending: false
  property string inputError: ""
  property string commandError: ""
  property var scenes: []
  property bool movieSettings: false
  property bool sceneEditor: false
  property var commandQueue: []
  property bool dispatching: false
  property bool configured: false
  property bool showSetup: false
  property bool serviceUnavailable: false
  property bool binaryMissing: false
  property string deviceName: "Luma"
  property string activeDeviceId: ""
  property string profile: "dual_light_bar"
  property var devices: []
  property bool power: false
  property bool deskOn: false
  property real deskBrightness: 80
  property real deskTemp: 45
  property bool backOn: false
  property string mode: "movie"
  property real hue: 190
  property real saturation: 100
  property real brightness: 85
  property string monitor: "focused"
  property string activeMonitor: ""
  property var monitors: []
  property string region: "full"
  property real smoothing: 0.35
  property real movieSat: 1.25
  property real musicSensitivity: 1.0
  property real speed: 1.0
  property bool connected: false
  property string errorMsg: ""
  property string captureBackend: ""
  property string liveHex: "#00dcff"
  property string setupState: "idle"
  property string setupMessage: ""
  property string qrPath: ""
  property int qrRev: 0
  property var pendingDevices: []
  property real wheelAccumulator: 0
  property var pendingArgs: null

  readonly property bool hasDeskLight: profile !== "rgb_strip"
  readonly property bool pairingActive: ["starting","waiting_scan","discovering","choose_device","verifying"].indexOf(setupState) >= 0
  readonly property bool inSetupView: showSetup || !configured || pairingActive

  readonly property color accentGlow: {
    if (!power) return Qt.darker(root.bar ? root.bar.foreground : Commons.Color.foreground, 1.8)
    return liveHex && liveHex.length === 7 ? liveHex : "#00dcff"
  }

  readonly property var primaryModes: [
    { id: "movie", icon: "󰿎", labelKey: "mode.movie" },
    { id: "music", icon: "󰝚", labelKey: "mode.music" },
    { id: "color", icon: "󰏘", labelKey: "mode.color" }
  ]

  readonly property var effectModes: [
    { id: "aurora", icon: "󰖔", labelKey: "mode.aurora" },
    { id: "fire",   icon: "󰈸", labelKey: "mode.fire"   },
    { id: "ocean",  icon: "󰖌", labelKey: "mode.ocean"  },
    { id: "prism",  icon: "󰏗", labelKey: "mode.prism"  }
  ]

  readonly property var swatches: [
    { name: "Ember",   hex: "#ff2d0a", h: 8,   s: 100 },
    { name: "Orange",  hex: "#ff6e00", h: 26,  s: 100 },
    { name: "Gold",    hex: "#ffc31e", h: 44,  s: 88  },
    { name: "Emerald", hex: "#10eb6e", h: 146, s: 93  },
    { name: "Cyan",    hex: "#00dcff", h: 188, s: 100 },
    { name: "Cobalt",  hex: "#195fff", h: 222, s: 90  },
    { name: "Violet",  hex: "#962dff", h: 271, s: 82  },
    { name: "Magenta", hex: "#ff00b4", h: 318, s: 100 },
    { name: "Rose",    hex: "#ff2d69", h: 343, s: 82  },
    { name: "Warm",    hex: "#ffbe78", h: 31,  s: 53  }
  ]

  readonly property string statusSubtitle: {
    if (serviceUnavailable) return strings.t("status.serviceUnavailable")
    if (!configured) return strings.t("status.unconfigured")
    if (!connected && errorMsg !== "") return strings.t("status.disconnected")
    if (powerPending) return strings.t("status.applying")
    if (!power) return strings.t("status.off")
    var parts = []
    if (hasDeskLight && deskOn) parts.push(strings.t("status.desk") + " " + Math.round(deskBrightness) + "%")
    if (backOn) {
      if (mode === "movie") parts.push(strings.t("status.movie") + (activeMonitor ? " · " + activeMonitor : ""))
      else if (mode === "music") parts.push(strings.t("status.music"))
      else if (mode === "color") parts.push(liveHex.toUpperCase())
      else parts.push(strings.t("mode." + mode))
    }
    return parts.join(" + ")
  }

  function sanitizeText(v, maxLen) {
    return String(v || "").replace(/[\r\n\t]+/g, " ").slice(0, maxLen || 120)
  }

  function applyStateJson(raw) {
    if (!raw || raw.trim() === "") return
    try {
      var st = JSON.parse(raw)
      if (st.configured !== undefined) root.configured = !!st.configured
      if (st.name !== undefined) root.deviceName = sanitizeText(st.name, 48)
      if (st.active_device_id !== undefined) root.activeDeviceId = sanitizeText(st.active_device_id, 64)
      if (st.profile !== undefined) root.profile = sanitizeText(st.profile, 32)
      if (Array.isArray(st.devices) && JSON.stringify(root.devices) !== JSON.stringify(st.devices)) root.devices = st.devices
      if (st.desk_on !== undefined) root.deskOn = !!st.desk_on
      if (st.desk_brightness !== undefined) root.deskBrightness = Number(st.desk_brightness)
      if (st.desk_temp !== undefined) root.deskTemp = Number(st.desk_temp)
      if (st.back_on !== undefined) root.backOn = !!st.back_on
      root.powerPending = !!st.power_pending
      root.inputError = sanitizeText(st.input_error, 240)
      if (Array.isArray(st.scenes) && JSON.stringify(root.scenes) !== JSON.stringify(st.scenes)) root.scenes = st.scenes
      if (st.power !== undefined) root.power = !!st.power
      else root.power = root.deskOn || root.backOn
      if (st.mode !== undefined) root.mode = sanitizeText(st.mode, 24)
      if (st.hue !== undefined) root.hue = Number(st.hue)
      if (st.saturation !== undefined) root.saturation = Number(st.saturation)
      if (st.brightness !== undefined) root.brightness = Number(st.brightness)
      if (st.monitor !== undefined) root.monitor = sanitizeText(st.monitor, 32)
      if (st.active_monitor !== undefined) root.activeMonitor = sanitizeText(st.active_monitor, 32)
      if (Array.isArray(st.monitors) && JSON.stringify(root.monitors) !== JSON.stringify(st.monitors)) root.monitors = st.monitors
      if (st.region !== undefined) root.region = sanitizeText(st.region, 16)
      if (st.smoothing !== undefined) root.smoothing = Number(st.smoothing)
      if (st.movie_sat !== undefined) root.movieSat = Number(st.movie_sat)
      if (st.music_sensitivity !== undefined) root.musicSensitivity = Number(st.music_sensitivity)
      if (st.speed !== undefined) root.speed = Number(st.speed)
      if (st.connected !== undefined) root.connected = !!st.connected
      if (st.error !== undefined) root.errorMsg = sanitizeText(st.error, 120)
      if (st.capture_backend !== undefined) root.captureBackend = sanitizeText(st.capture_backend, 32)
      if (st.live_hex && /^#[0-9a-fA-F]{6}$/.test(String(st.live_hex))) root.liveHex = String(st.live_hex)
      if (st.setup_state !== undefined) {
        var prev = root.setupState
        root.setupState = sanitizeText(st.setup_state, 32)
        if (root.setupState === "done" && prev !== "done") root.showSetup = false
      }
      if (st.setup_message !== undefined) root.setupMessage = sanitizeText(st.setup_message, 160)
      if (st.qr_path !== undefined) {
        var nextQr = sanitizeText(st.qr_path, 256)
        if (nextQr !== root.qrPath && nextQr !== "") root.qrRev++
        root.qrPath = nextQr
      }
      if (Array.isArray(st.pending_devices) && JSON.stringify(root.pendingDevices) !== JSON.stringify(st.pending_devices))
        root.pendingDevices = st.pending_devices
    } catch (e) {}
  }

  function runCli(args) {
    // A released slider or subsequent button supersedes its unsent drag preview.
    root.pendingArgs = null
    root.enqueue(args, false)
  }

  function enqueue(args, preview) {
    var queue = commandQueue.slice()
    if (preview && queue.length && queue[queue.length - 1].preview) queue.pop()
    queue.push({args: args, preview: preview})
    commandQueue = queue
    dispatchNext()
  }

  function dispatchNext() {
    if (dispatching || !commandQueue.length) return
    var next = commandQueue[0]
    commandQueue = commandQueue.slice(1)
    dispatching = true
    commandProc.command = ["luma"].concat(next.args)
    commandProc.running = true
  }

  function runCliThrottled(args) {
    root.pendingArgs = args
    if (!throttleTimer.running) {
      flushPending()
      throttleTimer.start()
    }
  }

  function flushPending() {
    if (root.pendingArgs !== null) {
      var a = root.pendingArgs
      root.pendingArgs = null
      enqueue(a, true)
    }
  }

  function refreshStatus() {
    if (!statusProc.running) statusProc.running = true
  }

  function togglePower() {
    if (!root.configured) return
    runCli(["toggle"])
  }

  function toggleDesk() {
    root.deskOn = !root.deskOn
    root.power = root.deskOn || root.backOn
    runCli(["desk", root.deskOn ? "on" : "off"])
  }

  function toggleBacklight() {
    root.backOn = !root.backOn
    root.power = root.deskOn || root.backOn
    runCli(["backlight", root.backOn ? "on" : "off"])
  }

  function selectMode(m) {
    root.mode = m
    root.backOn = true
    root.power = true
    runCli(["mode", m])
  }

  function setHueSat(h, s) {
    root.hue = h
    root.saturation = s
    root.mode = "color"
    root.backOn = true
    root.power = true
    runCli(["color", "--hue", String(Math.round(h)), "--sat", String(Math.round(s)), "-b", String(Math.round(root.brightness))])
  }

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  onOpenedChanged: {
    if (opened) refreshStatus()
  }

  Component.onCompleted: refreshStatus()

  FileView {
    id: stateFile
    path: root.statePath
    watchChanges: true
    printErrors: false
    onLoaded: root.applyStateJson(text())
    onFileChanged: reload()
  }

  Process {
    id: commandProc
    stderr: StdioCollector { id: commandStderr; waitForEnd: true }
    onExited: function(code) {
      root.commandError = code === 0 ? "" : (root.sanitizeText(commandStderr.text, 220) || strings.t("status.commandFailed"))
      root.dispatching = false
      if (code !== 0) root.refreshStatus()
      Qt.callLater(root.dispatchNext)
    }
  }

  Process {
    id: statusProc
    command: ["luma", "--json", "status"]
    stdout: StdioCollector {
      waitForEnd: true
      onStreamFinished: root.applyStateJson(text)
    }
    onExited: function(code) {
      root.binaryMissing = code === 127
      root.serviceUnavailable = code !== 0 && !root.binaryMissing
    }
  }

  Timer {
    id: throttleTimer
    interval: 75
    repeat: false
    onTriggered: {
      if (root.pendingArgs !== null) {
        root.flushPending()
        restart()
      }
    }
  }

  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    tooltipText: root.deviceName + " · " + root.statusSubtitle
    iconComponent: Component {
      Item {
        implicitWidth: Style.bar.iconCanvas
        implicitHeight: Style.bar.iconCanvas

        Text {
          anchors.centerIn: parent
          textFormat: Text.PlainText
          text: root.power ? "󰌵" : "󰌶"
          font.family: root.bar ? root.bar.fontFamily : Style.font.family
          font.pixelSize: Style.bar.iconSize
          color: root.power ? root.accentGlow : (root.bar ? root.bar.foreground : Commons.Color.foreground)
          opacity: root.power ? 1.0 : 0.65

          Behavior on color { ColorAnimation { duration: Style.duration(180) } }
        }
      }
    }

    onPressed: function(b) {
      if (b === Qt.RightButton) root.togglePower()
      else root.toggle()
    }

    onWheelMoved: function(delta) {
      if (!root.configured) return
      var wheel = Util.wheelSteps(root.wheelAccumulator, delta)
      root.wheelAccumulator = wheel.remainder
      if (wheel.steps === 0) return
      root.runCli(["nudge", String(wheel.steps * 5)])
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    focusTarget: panel.loadedContent
    contentWidth: panel.fittedContentWidth(Style.space(388))
    contentHeight: panel.fittedContentHeight(panel.loadedContentHeight, Style.space(640))

    content: FocusScope {
      id: keyCatcher
      anchors.fill: parent
      implicitHeight: mainCol.implicitHeight
      Keys.onEscapePressed: root.close()
      Keys.onPressed: function(event) {
        if (event.key === Qt.Key_Tab && (event.modifiers & Qt.ControlModifier)) {
          root.switchPanel((event.modifiers & Qt.ShiftModifier) ? -1 : 1)
          event.accepted = true
        }
      }
      Connections {
        target: keyCatcher.Window.window
        function onActiveFocusItemChanged() {
          var item = keyCatcher.Window.window.activeFocusItem
          if (!item || !item.activeFocusOnTab) return
          var y = item.mapToItem(mainCol, 0, 0).y
          var flick = scrollArea.contentItem
          if (y < flick.contentY) flick.contentY = Math.max(0, y)
          else if (y + item.height > flick.contentY + flick.height)
            flick.contentY = Math.max(0, y + item.height - flick.height)
        }
      }

      QQC.ScrollView {
        id: scrollArea
        anchors.fill: parent
        clip: true
        QQC.ScrollBar.horizontal.policy: QQC.ScrollBar.AlwaysOff
        QQC.ScrollBar.vertical.policy: mainCol.implicitHeight > height ? QQC.ScrollBar.AsNeeded : QQC.ScrollBar.AlwaysOff

        Column {
          id: mainCol
          width: scrollArea.availableWidth
          spacing: Style.space(12)

          // ---------- Hero ----------
          PanelHero {
            title: root.deviceName || strings.t("title")
            meta: root.statusSubtitle
            foreground: root.bar.foreground
            fontFamily: root.bar.fontFamily
            iconComponent: Component {
              Item {
                implicitWidth: Style.space(38)
                implicitHeight: Style.space(38)

                Rectangle {
                  anchors.fill: parent
                  radius: width / 2
                  color: root.power
                    ? Qt.rgba(root.accentGlow.r, root.accentGlow.g, root.accentGlow.b, 0.22)
                    : Qt.rgba(root.bar.foreground.r, root.bar.foreground.g, root.bar.foreground.b, 0.08)
                  border.width: Math.max(1, Style.space(1.5))
                  border.color: root.power
                    ? root.accentGlow
                    : Qt.rgba(root.bar.foreground.r, root.bar.foreground.g, root.bar.foreground.b, 0.25)

                  Behavior on color { ColorAnimation { duration: Style.duration(180) } }
                  Behavior on border.color { ColorAnimation { duration: Style.duration(180) } }

                  Text {
                    anchors.centerIn: parent
                    textFormat: Text.PlainText
                    text: root.power ? "󰌵" : "󰌶"
                    font.family: root.bar.fontFamily
                    font.pixelSize: Style.font.title + Style.space(4)
                    color: root.power ? root.accentGlow : Qt.darker(root.bar.foreground, 1.4)

                    Behavior on color { ColorAnimation { duration: Style.duration(180) } }
                  }
                }
              }
            }
            trailingControl: Component {
              Row {
                spacing: Style.space(6)

                ActionButton {
                  Accessible.name: root.inSetupView ? strings.t("action.back") : strings.t("action.setup")
                  iconText: root.inSetupView ? "󰁍" : "󰒓"
                  iconSize: Style.font.body
                  foreground: root.bar.foreground
                  fontFamily: root.bar.fontFamily
                  horizontalPadding: Style.space(7)
                  verticalPadding: Style.space(5)
                  bordered: true
                  visible: root.configured
                  onClicked: {
                    if (root.pairingActive) root.runCli(["qr-cancel"])
                    root.showSetup = !root.inSetupView
                  }
                }

                PowerSwitch {
                  visible: root.configured && !root.inSetupView
                  Accessible.name: strings.t("label.masterPower")
                  checked: root.power
                  foreground: root.bar.foreground
                  accent: Commons.Color.accent
                  anchors.verticalCenter: parent.verticalCenter
                  onToggled: root.togglePower()
                }
              }
            }
          }

          SmallLabel {
            visible: root.commandError !== ""
            text: root.commandError
            wrapMode: Text.WordWrap
            width: parent.width
          }

          // ---------- Missing Binary Notice ----------
          Text {
            visible: root.binaryMissing
            textFormat: Text.PlainText
            text: strings.t("hint.missingBinary")
            color: Commons.Color.accent
            font.family: root.bar.fontFamily
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.WordWrap
            width: parent.width
          }

          // ---------- Disconnected Banner ----------
          Row {
            visible: root.serviceUnavailable || (root.configured && !root.inSetupView && !root.connected && root.errorMsg !== "")
            width: parent.width
            spacing: Style.space(8)

            Text {
              textFormat: Text.PlainText
              text: root.serviceUnavailable ? strings.t("hint.startService") : root.errorMsg
              color: Commons.Color.accent
              font.family: root.bar.fontFamily
              font.pixelSize: Style.font.bodySmall
              wrapMode: Text.Wrap
              width: parent.width - reconnectBtn.implicitWidth - parent.spacing
              anchors.verticalCenter: parent.verticalCenter
            }

            ActionButton {
              id: reconnectBtn
              text: root.serviceUnavailable ? strings.t("action.retry") : strings.t("action.reconnect")
              fontSize: Style.font.bodySmall
              foreground: root.bar.foreground
              fontFamily: root.bar.fontFamily
              bordered: true
              onClicked: root.serviceUnavailable ? root.refreshStatus() : root.runCli(["reconnect"])
            }
          }

          PanelSeparator { foreground: root.bar.foreground }

          // ==================== IN-PANEL QR SETUP VIEW ====================
          Column {
            visible: root.inSetupView
            width: parent.width
            spacing: Style.space(10)

            PanelSectionHeader {
              text: strings.t("section.setup")
              foreground: root.bar.foreground
              fontFamily: root.bar.fontFamily
            }

            SmallLabel {
              visible: !deviceChooser.visible
              text: strings.t("label.userCode")
              wrapMode: Text.WordWrap
              width: parent.width
            }

            Row {
              width: parent.width
              spacing: Style.space(6)

              visible: !deviceChooser.visible
              TextField {
                id: userCodeInput
                Accessible.name: strings.t("label.userCode")
                onAccepted: if (qrBtn.enabled) qrBtn.clicked()
                width: parent.width - qrBtn.implicitWidth - parent.spacing
                placeholderText: "e.g. BbBivptaA3"
                foreground: root.bar.foreground
                font.family: root.bar.fontFamily
              }

              ActionButton {
                id: qrBtn
                readonly property bool canceling: ["starting","waiting_scan","discovering"].indexOf(root.setupState) >= 0
                text: canceling ? strings.t("action.cancel") : strings.t("action.generateQr")
                enabled: canceling || (!root.pairingActive && userCodeInput.text.trim().length > 0)
                fontSize: Style.font.caption
                foreground: root.bar.foreground
                fontFamily: root.bar.fontFamily
                bordered: true
                onClicked: {
                  if (qrBtn.canceling) {
                    root.runCli(["qr-cancel"])
                  } else if (userCodeInput.text.trim() !== "") {
                    root.runCli(["qr-start", userCodeInput.text.trim()])
                  }
                }
              }
            }

            Text {
              visible: root.setupMessage !== ""
              textFormat: Text.PlainText
              text: root.setupMessage
              color: root.setupState === "error" ? Commons.Color.accent : root.bar.foreground
              opacity: 0.85
              font.family: root.bar.fontFamily
              font.pixelSize: Style.font.bodySmall
              wrapMode: Text.WordWrap
              width: parent.width
            }

            // QR Code Image Card
            Rectangle {
              visible: root.setupState === "waiting_scan" && root.qrPath !== ""
              width: Style.space(210)
              height: Style.space(210)
              radius: Style.cornerRadius
              color: "#ffffff"
              anchors.horizontalCenter: parent.horizontalCenter

              Image {
                anchors.fill: parent
                anchors.margins: Style.space(8)
                source: root.qrPath !== "" ? ("file://" + root.qrPath + "?r=" + root.qrRev) : ""
                fillMode: Image.PreserveAspectFit
                cache: false
                smooth: false
              }
            }

            Column {
              id: deviceChooser
              visible: root.pendingDevices.length > 0 && ["choose_device","verifying"].indexOf(root.setupState) >= 0
              width: parent.width
              spacing: Style.space(6)
              property string selectedId: ""
              property string profileChoice: "dual-light-bar"
              readonly property var selected: root.pendingDevices.find(d => d.id === selectedId) || null
              onSelectedChanged: {
                ipInput.text = selected ? selected.suggested_ip : ""
                profileChoice = "dual-light-bar"
              }

              Flow {
                width: parent.width
                spacing: Style.space(4)
                Repeater {
                  model: root.pendingDevices
                  ActionButton {
                    required property var modelData
                    text: root.sanitizeText(modelData.name, 40)
                    Accessible.description: root.sanitizeText(modelData.id, 64)
                    active: deviceChooser.selectedId === modelData.id
                    enabled: root.setupState !== "verifying"
                    onClicked: deviceChooser.selectedId = modelData.id
                  }
                }
              }
              SmallLabel {
                visible: !!deviceChooser.selected
                text: deviceChooser.selected ? strings.t("label.deviceId").arg(root.sanitizeText(deviceChooser.selected.id, 64)) : ""
                width: parent.width
                elide: Text.ElideMiddle
              }
              SmallLabel {
                visible: !!deviceChooser.selected
                text: strings.t("label.lightType")
              }
              Flow {
                visible: !!deviceChooser.selected
                enabled: root.setupState !== "verifying"
                spacing: Style.space(4)
                width: parent.width
                Repeater {
                  model: ["dual-light-bar","rgbcw-bulb","rgb-strip"]
                  ActionButton {
                    required property string modelData
                    text: strings.t("profile." + modelData)
                    active: modelData === deviceChooser.profileChoice
                    onClicked: deviceChooser.profileChoice = modelData
                  }
                }
              }
              SmallLabel {
                visible: !!deviceChooser.selected
                text: strings.t("label.address")
              }
              TextField {
                id: ipInput
                readonly property bool validAddress: {
                  var octets = text.trim().split(".")
                  return octets.length === 4 && octets.every(part => /^(0|[1-9][0-9]{0,2})$/.test(part) && Number(part) <= 255)
                }
                visible: !!deviceChooser.selected
                enabled: root.setupState !== "verifying"
                width: parent.width
                placeholderText: strings.t("label.lanIp")
                Accessible.name: strings.t("label.address")
                onAccepted: if (saveDevBtn.enabled) saveDevBtn.clicked()
              }
              SmallLabel {
                visible: !!deviceChooser.selected && ipInput.text.trim().length > 0 && !ipInput.validAddress
                text: strings.t("hint.invalidAddress")
                width: parent.width
                wrapMode: Text.WordWrap
              }
              Row {
                spacing: Style.space(6)
                ActionButton {
                  id: saveDevBtn
                  visible: !!deviceChooser.selected
                  enabled: root.setupState === "choose_device" && ipInput.validAddress
                  text: strings.t("action.saveConnect")
                  onClicked: root.runCli(["pair-device", deviceChooser.selectedId, "--ip", ipInput.text.trim(), "--profile", deviceChooser.profileChoice])
                }
                ActionButton {
                  text: root.configured ? strings.t("action.finish") : strings.t("action.cancel")
                  onClicked: { root.runCli(["qr-cancel"]); root.showSetup = false }
                }
              }
            }
          }

          // ==================== MAIN CONTROL VIEW ====================
          Column {
            visible: !root.inSetupView
            width: parent.width
            spacing: Style.space(12)

            // Multi-device switcher (shown when 2+ devices are configured)
            Column {
              visible: root.devices.length > 1
              width: parent.width
              spacing: Style.space(6)

              PanelSectionHeader {
                text: strings.t("section.devices")
                foreground: root.bar.foreground
                fontFamily: root.bar.fontFamily
              }

              Flow {
                width: parent.width
                spacing: Style.space(6)

                Repeater {
                  model: root.devices
                  ActionButton {
                    required property var modelData
                    text: root.sanitizeText(modelData.name, 24)
                    fontSize: Style.font.caption
                    foreground: root.bar.foreground
                    fontFamily: root.bar.fontFamily
                    bordered: true
                    active: root.activeDeviceId === modelData.id
                    onClicked: root.runCli(["select-device", String(modelData.id)])
                  }
                }
              }

              PanelSeparator { foreground: root.bar.foreground }
            }

            Flow {
              width: parent.width
              spacing: Style.space(5)
              Repeater {
                model: root.scenes
                ActionButton {
                  required property string modelData
                  text: modelData
                  Accessible.name: strings.t("action.applyScene").arg(modelData)
                  onClicked: root.runCli(["apply-scene", "--", modelData])
                }
              }
              ActionButton {
                text: strings.t("action.saveScene")
                active: root.sceneEditor
                onClicked: {
                  root.sceneEditor = !root.sceneEditor
                  if (root.sceneEditor) sceneName.forceActiveFocus()
                }
              }
            }
            Row {
              visible: root.sceneEditor
              width: parent.width
              spacing: Style.space(6)
              TextField {
                id: sceneName
                width: parent.width - saveScene.implicitWidth - parent.spacing
                placeholderText: strings.t("label.sceneName")
                Accessible.name: placeholderText
                maximumLength: 40
                onAccepted: if (saveScene.enabled) saveScene.clicked()
              }
              ActionButton {
                id: saveScene
                enabled: sceneName.text.trim().length > 0
                text: root.scenes.indexOf(sceneName.text.trim()) >= 0 ? strings.t("action.update") : strings.t("action.save")
                onClicked: {
                  root.runCli(["save-scene", "--", sceneName.text.trim()])
                  sceneName.text = ""
                  root.sceneEditor = false
                }
              }
            }

            // ---------- DESK LIGHT ----------
            Column {
              visible: root.hasDeskLight
              width: parent.width
              spacing: Style.space(8)

              Item {
                width: parent.width
                implicitHeight: Math.max(deskHeader.implicitHeight, deskSwitch.implicitHeight)

                Row {
                  id: deskHeader
                  spacing: Style.space(8)
                  anchors.left: parent.left
                  anchors.verticalCenter: parent.verticalCenter

                  Text {
                    textFormat: Text.PlainText
                    text: "󰖨"
                    color: root.deskOn ? "#ffd9a0" : Qt.darker(root.bar.foreground, 1.3)
                    font.family: root.bar.fontFamily
                    font.pixelSize: Style.font.title
                    anchors.verticalCenter: parent.verticalCenter
                  }

                  PanelSectionHeader {
                    text: strings.t("section.desk")
                    foreground: root.bar.foreground
                    fontFamily: root.bar.fontFamily
                    anchors.verticalCenter: parent.verticalCenter
                  }
                }

                PowerSwitch {
                  id: deskSwitch
                  Accessible.name: strings.t("section.desk")
                  checked: root.deskOn
                  trackHeight: Style.space(20)
                  foreground: root.bar.foreground
                  accent: Commons.Color.accent
                  anchors.right: parent.right
                  anchors.verticalCenter: parent.verticalCenter
                  onToggled: root.toggleDesk()
                }
              }

              Column {
                visible: root.deskOn
                width: parent.width
                spacing: Style.space(6)

                SliderRow {
                  label: strings.t("label.brightness")
                  valueText: Math.round(root.deskBrightness) + "%"
                  value: root.deskBrightness
                  minimum: 1
                  maximum: 100
                  step: 5
                  integer: true
                  onMoved: function(v) {
                    root.deskBrightness = v
                    root.runCliThrottled(["desk", "-b", String(Math.round(v)), "-t", String(Math.round(root.deskTemp))])
                  }
                  onReleased: function(v) {
                    root.deskBrightness = v
                    root.runCli(["desk", "-b", String(Math.round(v)), "-t", String(Math.round(root.deskTemp))])
                  }
                }

                SliderRow {
                  label: strings.t("label.warmth")
                  valueText: root.deskTemp < 35 ? strings.t("label.warm") : (root.deskTemp > 65 ? strings.t("label.cool") : Math.round(root.deskTemp) + "%")
                  value: root.deskTemp
                  minimum: 0
                  maximum: 100
                  step: 5
                  integer: true
                  onMoved: function(v) {
                    root.deskTemp = v
                    root.runCliThrottled(["desk", "-b", String(Math.round(root.deskBrightness)), "-t", String(Math.round(v))])
                  }
                  onReleased: function(v) {
                    root.deskTemp = v
                    root.runCli(["desk", "-b", String(Math.round(root.deskBrightness)), "-t", String(Math.round(v))])
                  }
                }
              }
            }

            PanelSeparator {
              visible: root.hasDeskLight
              foreground: root.bar.foreground
            }

            // ---------- BACKLIGHT (RGB) ----------
            Column {
              width: parent.width
              spacing: Style.space(10)

              Item {
                width: parent.width
                implicitHeight: Math.max(backHeader.implicitHeight, backSwitch.implicitHeight)

                Row {
                  id: backHeader
                  spacing: Style.space(8)
                  anchors.left: parent.left
                  anchors.verticalCenter: parent.verticalCenter

                  Text {
                    textFormat: Text.PlainText
                    text: "󰏘"
                    color: root.backOn ? root.accentGlow : Qt.darker(root.bar.foreground, 1.3)
                    font.family: root.bar.fontFamily
                    font.pixelSize: Style.font.title
                    anchors.verticalCenter: parent.verticalCenter
                  }

                  PanelSectionHeader {
                    text: strings.t("section.backlight")
                    foreground: root.bar.foreground
                    fontFamily: root.bar.fontFamily
                    anchors.verticalCenter: parent.verticalCenter
                  }
                }

                PowerSwitch {
                  id: backSwitch
                  Accessible.name: strings.t("section.backlight")
                  checked: root.backOn
                  trackHeight: Style.space(20)
                  foreground: root.bar.foreground
                  accent: Commons.Color.accent
                  anchors.right: parent.right
                  anchors.verticalCenter: parent.verticalCenter
                  onToggled: root.toggleBacklight()
                }
              }

              // Primary modes: Movie, Music, Color
              Row {
                id: primaryRow
                width: parent.width
                spacing: Style.space(6)
                readonly property real cellWidth: (width - spacing * 2) / 3

                Repeater {
                  model: root.primaryModes
                  ActionButton {
                    required property var modelData
                    width: primaryRow.cellWidth
                    iconText: modelData.icon
                    iconSize: Style.font.body + Style.space(2)
                    text: strings.t(modelData.labelKey)
                    fontSize: Style.font.caption
                    foreground: root.bar.foreground
                    fontFamily: root.bar.fontFamily
                    horizontalPadding: Style.space(6)
                    verticalPadding: Style.space(8)
                    bordered: true
                    active: root.backOn && root.mode === modelData.id
                    onClicked: root.selectMode(modelData.id)
                  }
                }
              }

              // Procedural effects: Aurora, Fire, Ocean, Prism
              Row {
                id: effectRow
                width: parent.width
                spacing: Style.space(6)
                readonly property real cellWidth: (width - spacing * 3) / 4

                Repeater {
                  model: root.effectModes
                  ActionButton {
                    required property var modelData
                    width: effectRow.cellWidth
                    iconText: modelData.icon
                    iconSize: Style.font.body + Style.space(1)
                    text: strings.t(modelData.labelKey)
                    fontSize: Style.font.caption
                    foreground: root.bar.foreground
                    fontFamily: root.bar.fontFamily
                    horizontalPadding: Style.space(4)
                    verticalPadding: Style.space(7)
                    bordered: true
                    active: root.backOn && root.mode === modelData.id
                    onClicked: root.selectMode(modelData.id)
                  }
                }
              }

              Row {
                visible: root.inputError !== "" && root.backOn
                width: parent.width
                spacing: Style.space(6)
                SmallLabel {
                  width: parent.width - retryInput.implicitWidth - parent.spacing
                  text: root.inputError
                  wrapMode: Text.Wrap
                }
                ActionButton {
                  id: retryInput
                  text: strings.t("action.retry")
                  onClicked: root.runCli(["retry-input"])
                }
              }

              // --- COLOR PICKER ---
              Column {
                visible: root.backOn && root.mode === "color"
                width: parent.width
                spacing: Style.space(8)

                Item {
                  width: parent.width
                  id: hueControl
                  activeFocusOnTab: true
                  Accessible.role: Accessible.Slider
                  Accessible.name: strings.t("label.hue")
                  Accessible.description: Math.round(root.hue) + "°"
                  function adjust(step) { root.setHueSat((root.hue + step + 360) % 360, root.saturation) }
                  Keys.onLeftPressed: adjust(-5)
                  Keys.onRightPressed: adjust(5)
                  Accessible.onIncreaseAction: adjust(5)
                  Accessible.onDecreaseAction: adjust(-5)
                  FocusOutline { shown: hueControl.activeFocus }
                  implicitHeight: Style.space(28)

                  Rectangle {
                    id: hueTrack
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    height: Style.space(16)
                    radius: height / 2
                    gradient: Gradient {
                      orientation: Gradient.Horizontal
                      GradientStop { position: 0.00; color: "#ff0000" }
                      GradientStop { position: 0.17; color: "#ffff00" }
                      GradientStop { position: 0.33; color: "#00ff00" }
                      GradientStop { position: 0.50; color: "#00ffff" }
                      GradientStop { position: 0.67; color: "#0000ff" }
                      GradientStop { position: 0.83; color: "#ff00ff" }
                      GradientStop { position: 1.00; color: "#ff0000" }
                    }
                  }

                  Rectangle {
                    id: hueThumb
                    width: Style.space(22)
                    height: Style.space(22)
                    radius: width / 2
                    anchors.verticalCenter: hueTrack.verticalCenter
                    x: Math.max(0, Math.min(hueTrack.width - width, (root.hue / 360.0) * hueTrack.width - width / 2))
                    color: Qt.hsva(root.hue / 360.0, 1.0, 1.0, 1.0)
                    border.width: Math.max(2, Style.space(2.5))
                    border.color: "#ffffff"

                    Behavior on x {
                      enabled: !hueMouse.pressed
                      NumberAnimation { duration: Style.duration(120); easing.type: Easing.OutCubic }
                    }
                  }

                  MouseArea {
                    id: hueMouse
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor

                    function pickHue(mx, immediate) {
                      var frac = Math.max(0, Math.min(1, mx / Math.max(1, width)))
                      var h = Math.round(frac * 359)
                      root.hue = h
                      var args = ["color", "--hue", String(h), "--sat", String(Math.round(root.saturation)), "-b", String(Math.round(root.brightness))]
                      if (immediate) root.runCli(args)
                      else root.runCliThrottled(args)
                    }

                    onPressed: function(mouse) { pickHue(mouse.x, false) }
                    onPositionChanged: function(mouse) { if (pressed) pickHue(mouse.x, false) }
                    onReleased: function(mouse) { pickHue(mouse.x, true) }
                  }
                }

                Grid {
                  id: swatchGrid
                  width: parent.width
                  columns: 5
                  rowSpacing: Style.space(6)
                  columnSpacing: Style.space(6)
                  readonly property real cellWidth: (width - columnSpacing * 4) / 5

                  Repeater {
                    model: root.swatches
                    Rectangle {
                      required property var modelData
                      id: swatch
                      activeFocusOnTab: true
                      Accessible.role: Accessible.Button
                      Accessible.name: modelData.name
                      function pick() { root.setHueSat(modelData.h, modelData.s) }
                      Accessible.onPressAction: pick()
                      Keys.onSpacePressed: pick()
                      Keys.onReturnPressed: pick()
                      Keys.onEnterPressed: pick()
                      FocusOutline { shown: swatch.activeFocus }
                      width: swatchGrid.cellWidth
                      height: Style.space(24)
                      radius: Style.cornerRadius
                      color: modelData.hex
                      border.width: (Math.abs(root.hue - modelData.h) < 6 && Math.abs(root.saturation - modelData.s) < 12) ? 2 : 1
                      border.color: (Math.abs(root.hue - modelData.h) < 6 && Math.abs(root.saturation - modelData.s) < 12)
                        ? "#ffffff"
                        : Qt.rgba(1, 1, 1, 0.2)
                      scale: swMouse.pressed ? 0.94 : (swMouse.containsMouse ? 1.04 : 1.0)

                      Behavior on scale { NumberAnimation { duration: Style.duration(110); easing.type: Easing.OutCubic } }

                      MouseArea {
                        id: swMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.setHueSat(modelData.h, modelData.s)
                      }
                    }
                  }
                }

                SliderRow {
                  label: strings.t("label.saturation")
                  valueText: Math.round(root.saturation) + "%"
                  value: root.saturation
                  minimum: 0
                  maximum: 100
                  step: 5
                  integer: true
                  onMoved: function(v) {
                    root.saturation = v
                    root.runCliThrottled(["color", "--hue", String(Math.round(root.hue)), "--sat", String(Math.round(v)), "-b", String(Math.round(root.brightness))])
                  }
                  onReleased: function(v) {
                    root.saturation = v
                    root.runCli(["color", "--hue", String(Math.round(root.hue)), "--sat", String(Math.round(v)), "-b", String(Math.round(root.brightness))])
                  }
                }

                SliderRow {
                  label: strings.t("label.brightness")
                  valueText: Math.round(root.brightness) + "%"
                  value: root.brightness
                  minimum: 2
                  maximum: 100
                  step: 5
                  integer: true
                  onMoved: function(v) {
                    root.brightness = v
                    root.runCliThrottled(["color", "--hue", String(Math.round(root.hue)), "--sat", String(Math.round(root.saturation)), "-b", String(Math.round(v))])
                  }
                  onReleased: function(v) {
                    root.brightness = v
                    root.runCli(["color", "--hue", String(Math.round(root.hue)), "--sat", String(Math.round(root.saturation)), "-b", String(Math.round(v))])
                  }
                }
              }

              // --- MOVIE MODE ---
              Column {
                visible: root.backOn && root.mode === "movie"
                width: parent.width
                spacing: Style.space(8)

                SliderRow {
                  label: strings.t("label.maxBrightness")
                  valueText: Math.round(root.brightness) + "%"
                  value: root.brightness
                  minimum: 15
                  maximum: 100
                  step: 5
                  integer: true
                  onMoved: function(v) { root.brightness = v; root.runCliThrottled(["set", "brightness", String(Math.round(v))]) }
                  onReleased: function(v) { root.brightness = v; root.runCli(["set", "brightness", String(Math.round(v))]) }
                }

                ActionButton {
                  id: movieDetails
                  text: strings.t("action.movieSettings")
                  active: root.movieSettings
                  onClicked: root.movieSettings = !root.movieSettings
                }
                Column {
                  visible: root.movieSettings
                  width: parent.width
                  spacing: Style.space(8)

                  Column {
                    width: parent.width
                    spacing: Style.space(4)

                    SmallLabel { text: strings.t("label.monitor") }

                    Row {
                      id: monRow
                      width: parent.width
                      spacing: Style.space(6)
                      readonly property var monOptions: ["focused"].concat(root.monitors).concat(["all"])
                      readonly property real cellWidth: (width - spacing * Math.max(0, monOptions.length - 1)) / Math.max(1, monOptions.length)

                      Repeater {
                        model: monRow.monOptions
                        ActionButton {
                          required property string modelData
                          width: monRow.cellWidth
                          text: modelData === "focused" ? strings.t("monitor.focused") : (modelData === "all" ? strings.t("monitor.all") : modelData)
                          fontSize: Style.font.caption
                          foreground: root.bar.foreground
                          fontFamily: root.bar.fontFamily
                          horizontalPadding: Style.space(4)
                          verticalPadding: Style.space(6)
                          bordered: true
                          active: root.monitor === modelData
                          onClicked: {
                            root.monitor = modelData
                            root.runCli(["set", "monitor", modelData])
                          }
                        }
                      }
                    }
                  }

                  Column {
                    width: parent.width
                    spacing: Style.space(4)

                    SmallLabel { text: strings.t("label.region") }

                    Row {
                      id: regRow
                      width: parent.width
                      spacing: Style.space(6)
                      readonly property var regions: [
                        { id: "full",   key: "region.full"   },
                        { id: "top",    key: "region.top"    },
                        { id: "center", key: "region.center" }
                      ]
                      readonly property real cellWidth: (width - spacing * 2) / 3

                      Repeater {
                        model: regRow.regions
                        ActionButton {
                          required property var modelData
                          width: regRow.cellWidth
                          text: strings.t(modelData.key)
                          fontSize: Style.font.caption
                          foreground: root.bar.foreground
                          fontFamily: root.bar.fontFamily
                          horizontalPadding: Style.space(6)
                          verticalPadding: Style.space(6)
                          bordered: true
                          active: root.region === modelData.id
                          onClicked: {
                            root.region = modelData.id
                            root.runCli(["set", "region", modelData.id])
                          }
                        }
                      }
                    }
                  }

                  SliderRow {
                    label: strings.t("label.smoothing")
                    valueText: Math.round(root.smoothing * 100) + "%"
                    value: root.smoothing
                    minimum: 0.0
                    maximum: 0.80
                    step: 0.05
                    onMoved: function(v) { root.smoothing = v; root.runCliThrottled(["set", "smoothing", v.toFixed(2)]) }
                    onReleased: function(v) { root.smoothing = v; root.runCli(["set", "smoothing", v.toFixed(2)]) }
                  }

                  SliderRow {
                    label: strings.t("label.vibrance")
                    valueText: root.movieSat.toFixed(2) + "x"
                    value: root.movieSat
                    minimum: 0.8
                    maximum: 1.8
                    step: 0.05
                    onMoved: function(v) { root.movieSat = v; root.runCliThrottled(["set", "movie_sat", v.toFixed(2)]) }
                    onReleased: function(v) { root.movieSat = v; root.runCli(["set", "movie_sat", v.toFixed(2)]) }
                  }
                }
              }

              // --- MUSIC MODE ---
              Column {
                visible: root.backOn && root.mode === "music"
                width: parent.width
                spacing: Style.space(8)

                SliderRow {
                  label: strings.t("label.sensitivity")
                  valueText: root.musicSensitivity.toFixed(1) + "x"
                  value: root.musicSensitivity
                  minimum: 0.3
                  maximum: 2.5
                  step: 0.1
                  onMoved: function(v) { root.musicSensitivity = v; root.runCliThrottled(["set", "music_sensitivity", v.toFixed(2)]) }
                  onReleased: function(v) { root.musicSensitivity = v; root.runCli(["set", "music_sensitivity", v.toFixed(2)]) }
                }

                SliderRow {
                  label: strings.t("label.maxBrightness")
                  valueText: Math.round(root.brightness) + "%"
                  value: root.brightness
                  minimum: 15
                  maximum: 100
                  step: 5
                  integer: true
                  onMoved: function(v) { root.brightness = v; root.runCliThrottled(["set", "brightness", String(Math.round(v))]) }
                  onReleased: function(v) { root.brightness = v; root.runCli(["set", "brightness", String(Math.round(v))]) }
                }
              }

              // --- AMBIENT EFFECTS ---
              Column {
                visible: root.backOn && (root.mode === "aurora" || root.mode === "fire" || root.mode === "ocean" || root.mode === "prism")
                width: parent.width
                spacing: Style.space(8)

                SliderRow {
                  label: strings.t("label.speed")
                  valueText: root.speed.toFixed(1) + "x"
                  value: root.speed
                  minimum: 0.2
                  maximum: 3.0
                  step: 0.1
                  onMoved: function(v) { root.speed = v; root.runCliThrottled(["set", "speed", v.toFixed(2)]) }
                  onReleased: function(v) { root.speed = v; root.runCli(["set", "speed", v.toFixed(2)]) }
                }

                SliderRow {
                  label: strings.t("label.brightness")
                  valueText: Math.round(root.brightness) + "%"
                  value: root.brightness
                  minimum: 10
                  maximum: 100
                  step: 5
                  integer: true
                  onMoved: function(v) { root.brightness = v; root.runCliThrottled(["set", "brightness", String(Math.round(v))]) }
                  onReleased: function(v) { root.brightness = v; root.runCli(["set", "brightness", String(Math.round(v))]) }
                }
              }
            }
          }
        }
      }
    }
  }

  component ActionButton: Button {
    focusable: true
    bordered: true
    Accessible.role: Accessible.Button
    Accessible.name: text
    Accessible.onPressAction: clicked()
  }

  component FocusOutline: Rectangle {
    required property bool shown
    visible: shown
    anchors.fill: parent
    anchors.margins: -2
    color: "transparent"
    border.color: Commons.Color.accent
    border.width: 2
    radius: Style.cornerRadius
    z: 2
  }

  component PowerSwitch: ToggleSwitch {
    activeFocusOnTab: true
    hasCursor: activeFocus
    Accessible.role: Accessible.CheckBox
    Accessible.checkable: true
    Accessible.checked: checked
    Accessible.onToggleAction: toggled()
    Accessible.onPressAction: toggled()
    Keys.onReturnPressed: toggled()
    Keys.onEnterPressed: toggled()
    Keys.onSpacePressed: toggled()
  }

  component SmallLabel: Text {
    textFormat: Text.PlainText
    color: root.bar.foreground
    opacity: 0.65
    font.family: root.bar.fontFamily
    font.pixelSize: Style.font.caption
    font.bold: true
  }

  component SliderRow: Column {
    id: sr
    property string label: ""
    property string valueText: ""
    property real value: 0
    property real minimum: 0
    property real maximum: 100
    property real step: 1
    property bool integer: false
    signal moved(real value)
    signal released(real value)

    width: parent.width
    spacing: Style.space(2)

    Item {
      width: parent.width
      implicitHeight: Math.max(lbl.implicitHeight, valTxt.implicitHeight)

      Text {
        id: lbl
        textFormat: Text.PlainText
        text: sr.label
        color: root.bar.foreground
        opacity: 0.72
        font.family: root.bar.fontFamily
        font.pixelSize: Style.font.bodySmall
        anchors.left: parent.left
        anchors.verticalCenter: parent.verticalCenter
      }

      Text {
        id: valTxt
        textFormat: Text.PlainText
        text: sr.valueText
        color: root.bar.foreground
        font.family: root.bar.fontFamily
        font.pixelSize: Style.font.bodySmall
        font.bold: true
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
      }
    }

    PanelSlider {
      width: parent.width
      id: control
      activeFocusOnTab: true
      Accessible.role: Accessible.Slider
      Accessible.name: sr.label
      Accessible.description: sr.valueText
      function adjust(delta) { sr.released(Math.max(minimum, Math.min(maximum, sr.value + delta * step))) }
      Keys.onLeftPressed: adjust(-1)
      Keys.onRightPressed: adjust(1)
      Keys.onDownPressed: adjust(-1)
      Keys.onUpPressed: adjust(1)
      Accessible.onIncreaseAction: adjust(1)
      Accessible.onDecreaseAction: adjust(-1)
      FocusOutline { shown: control.activeFocus }
      bar: root.bar
      value: sr.value
      minimum: sr.minimum
      maximum: sr.maximum
      step: sr.step
      integer: sr.integer
      onMoved: function(v) { sr.moved(v) }
      onReleased: function(v) { sr.released(v) }
    }
  }
}

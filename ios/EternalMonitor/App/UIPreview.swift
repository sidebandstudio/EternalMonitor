#if DEBUG
import SwiftUI

/// Debug builds only: put the UI in a state that normally needs a live PC,
/// for screenshots and design review. Never opens a connection.
///
/// `EM_UI_PREVIEW=` for the connect screens: `welcome|looking|found|two|three|saved|none|searchFailed|searchBlocked|address|cable
/// |pairing|pairing-open|pairing-wrong|returning|connecting|connecting-found|connecting-answered|connecting-slow|checking|silent|silent-old
/// |went-to-sleep|other-network|cable-out|stopped-on-pc|stopped-on-pc-cable|looking-cable|found-cable|none-cable|help-back|feedback-back
/// |error|error-visible|error-network|error-no-picture|error-no-picture-again|error-pairing-code|error-router|error-updating
/// |error-wifi-off|not-streaming|mismatch|private-not-recognized|private-silent|private-older|private-new-cable
/// |private-unreadable|old-pc|help|feedback`; for the rest: `display|quality|restoring|weak-wifi|reconnecting|reconnecting-picture
/// |locked|no-display|needs-windows-11|cable-notice|settings|settings-back`.
/// `second|mirror|draw` show a PC in that mode which answers the panel;
/// `display` is one that is too old for it. `EM_UI_PANEL=tiles|position|area`
/// opens the panel at once, and `EM_UI_TOUR=1` lets the short tour come.
/// `EM_UI_PC_SETTINGS=1` is a PC that has this
/// device's settings, `EM_UI_PC_TOUCH=1` one that turns touch on, and
/// `EM_UI_PC_DRAWING=1` one that turned Drawing mode on. `EM_UI_PC_TOUCHSCREEN=1` takes
/// fingers as a touchscreen's.
/// `names|names-alike|names-long|names-arabic` list computers with the names
/// their owners gave them, and `names-older` one without such a name.
/// `EM_UI_GIVEN_NAME` gives the PC of every other mode one, and
/// `EM_UI_PLATFORM=macos` makes it a Mac; a second computer is there then,
/// with the same name and of the same kind if `EM_UI_TWIN=1`.
/// `reconnecting-touched` loses the PC once a finger is down on its picture,
/// and with `EM_UI_CARD=untouchable` the card stays as it is at first.
/// Use `EM_UI_PREVIEW=tablet` for an input-only session or `tablet-missing`
/// while the mapped monitor is disconnected. `EM_UI_STROKES=1` writes on it.
/// `deck` shows nothing but buttons, `deck-panel` has them in the panel
/// (`EM_UI_PANEL=deck`), and `role` asks what an iPhone is to be.
/// `EM_UI_DIM=5` lets `deck` get darker after that many seconds, until it is
/// touched.
/// `mac|mac-mirror` show a Mac in that mode which answers the panel,
/// `mac-locked` a locked one, `mac-no-control` one without Accessibility, and
/// `mac-deck` its buttons.
/// `EM_UI_STAR=1` is a stream that was ended just now, on the day the star
/// is asked for.
/// `EM_UI_REACHED=1` saves that this device has reached a computer.
/// Launch with `-feedbackLongSessions 3` to show the one-time feedback card.
/// Launch with `-allowUSB NO` to keep the USB listener off. For the modes
/// with `cable` in their name, use `-allowUSB YES` and `EM_USB_PORT=0` so it
/// listens on a free port.
enum UIPreview {
    static let mode = ProcessInfo.processInfo.environment["EM_UI_PREVIEW"] ?? ""
    static var showsBackdrop: Bool { mode == "display" || mode == "quality" || mode == "restoring" || mode == "weak-wifi" || mode == "locked" || mode == "no-display" || mode == "needs-windows-11" || mode == "cable-notice" || mode == "second" || mode == "mirror" || mode == "deck-panel" || mode == "role" || mode.hasPrefix("reconnecting") || mode.hasPrefix("mac") || mode.hasPrefix("camera-over") }
    /// The PC does what the panel asks.
    static var answers: Bool { ["second", "mirror", "draw", "mac", "mac-mirror", "mac-no-control"].contains(mode) }
    /// A still preview of a change in progress. A slow answer would race
    /// the real timeout when the simulator moves between screens.
    static let holdsMode = answers && ProcessInfo.processInfo.environment["EM_UI_PC_HOLD_MODE"] == "1"
    static var panel: ControlPanel.Page? {
        switch ProcessInfo.processInfo.environment["EM_UI_PANEL"] {
        case "tiles": .tiles
        case "position": .position
        case "area": .area
        case "deck": .deck
        default: nil
        }
    }
    /// The bar over the picture is hidden for the first time.
    static let handleGoes = ProcessInfo.processInfo.environment["EM_UI_HANDLE_GOES"] == "1"
    /// The camera is on over the deck.
    static let filmsOnTheDeck = ProcessInfo.processInfo.environment["EM_UI_CAMERA"] == "1"
    static var showsTour: Bool { ProcessInfo.processInfo.environment["EM_UI_TOUR"] == "1" }
    static var writes: Bool { ProcessInfo.processInfo.environment["EM_UI_STROKES"] == "1" }
    static var secondsToDim: Double? { ProcessInfo.processInfo.environment["EM_UI_DIM"].flatMap(Double.init) }
    static var opensQuality: Bool { mode == "quality" }
    static var opensSettings: Bool { mode == "settings" || mode == "settings-back" }
    /// Taps Send feedback. Simulators have no Mail, so this shows the copy sheet.
    static var opensFeedback: Bool { mode == "feedback" || mode == "feedback-back" }
    static var opensHelp: Bool { mode == "help" || mode == "help-back" }
    static var opensWelcome: Bool { mode == "welcome" }
    /// What every search finds, instead of searching. The screens over the
    /// PCs keep it empty.
    static var hosts: [DiscoveredHost]? {
        let all = ["STUDIO-PC", "LIVING-ROOM", "WORKSHOP"].enumerated().map {
            DiscoveredHost(name: "EternalMonitor (\($0.element))", address: "192.0.2.\($0.offset + 20)", port: 9876)
        }
        func named(_ network: String, _ name: String?, _ kind: Computer.Kind, _ last: Int) -> DiscoveredHost {
            DiscoveredHost(name: "EternalMonitor (\(network))", address: "192.0.2.\(last)", port: 9876, version: "0.4.0",
                           givenName: name, kind: kind)
        }
        let mac = named("MacBook-Pro", "Sam's MacBook Pro", .mac, 40)
        switch mode {
        case "names": return [named("DESKTOP-7Q2", "Main PC", .windows, 20), mac]
        case "names-alike": return [named("DESKTOP-7Q2", "Sam's PC", .windows, 20), named("DESKTOP-K41", "Sam's PC", .windows, 21)]
        case "names-long": return [named("DESKTOP-7Q2", "Samuel's old gaming PC in the study", .windows, 20), mac]
        case "names-arabic": return [named("DESKTOP-7Q2", "كمبيوتر سامي", .windows, 20), mac]
        case "names-older": return [named("DESKTOP-7Q2", nil, .windows, 20), mac]
        case _ where givenName != nil && !["found", "two", "three", ""].contains(mode):
            return [hasTwin ? named("DESKTOP-K41", givenName, kind ?? .windows, 40) : mac]
        case "found", "found-cable": return Array(all.prefix(1))
        case "two": return Array(all.prefix(2))
        case "three": return all
        case "": return nil
        default: return showsBackdrop ? nil : []
        }
    }
    static let givenName = ProcessInfo.processInfo.environment["EM_UI_GIVEN_NAME"]
    private static let kind = Computer.Kind(platform: ProcessInfo.processInfo.environment["EM_UI_PLATFORM"] ?? "windows")
    private static let hasTwin = ProcessInfo.processInfo.environment["EM_UI_TWIN"] == "1"
    static let cardStaysUntouchable = ProcessInfo.processInfo.environment["EM_UI_CARD"] == "untouchable"
    static var findsNoPC: Bool { mode == "none" || mode == "none-cable" || mode == "old-pc" }
    /// `EM_FEEDBACK_PREPARE_MS` stretches the wait before the feedback sheet,
    /// as collecting diagnostics for Mail can on a real iPad.
    static func feedbackPreparation() async {
        if let ms = Int(ProcessInfo.processInfo.environment["EM_FEEDBACK_PREPARE_MS"] ?? "") {
            try? await Task.sleep(for: .milliseconds(ms))
        }
    }
    /// The Bonjour error every search fails with.
    static var searchErrorCode: Int? {
        switch mode {
        case "searchFailed": return -72000
        case "searchBlocked": return -65570
        default: return nil
        }
    }

    @MainActor static func apply(to manager: ConnectionManager) {
        if let mic = ProcessInfo.processInfo.environment["EM_UI_MIC"] { manager.microphone.preview(live: mic == "on") }
        if !mode.isEmpty { ComputerNames.shared.forgetAll() }
        if let givenName {
            for network in hasTwin ? ["STUDIO-PC", "DESKTOP-K41"] : ["STUDIO-PC"] {
                ComputerNames.shared.heard(network, name: givenName, kind: kind)
            }
        }
        if ProcessInfo.processInfo.environment["EM_UI_STAR"] == "1" { manager.previewStar() }
        if ProcessInfo.processInfo.environment["EM_UI_REACHED"] == "1" { UserDefaults.standard.set(true, forKey: "hasReachedComputer") }
        switch mode {
        case "names-alike":
            RecentConnectionStore.shared.connections = [
                RecentConnection(host: "192.0.2.20", port: 9876, lastUsed: .now, isUSB: false, name: "DESKTOP-7Q2", found: true)]
        case "reconnecting-picture": manager.preview(.connecting, holding: true)
        case "reconnecting": manager.preview(.connected, answered: true, signalLost: true)
        case "reconnecting-touched": manager.preview(.connected, answered: true)
        case "tablet", "tablet-missing":
            manager.previewTablet(display: mode == "tablet" ? StreamConfig(width: 2560, height: 1440) : .init())
        case "second": manager.previewScreen(.secondScreen)
        case "mirror": manager.previewScreen(.mirror)
        case "deck", "deck-panel", "role", "mac-deck":
            let only = mode == "deck" || mode == "mac-deck"
            UserDefaults.standard.set(mode == "role" ? nil : only, forKey: ConnectionManager.onlyDeckKey)
            manager.previewDeck(only: only, mac: mode == "mac-deck")
            if filmsOnTheDeck { manager.camera.preview() }
        case "draw": manager.previewScreen(.tablet)
        case "mac", "mac-no-control": manager.previewScreen(.secondScreen, mac: true, control: mode == "mac")
        case "mac-mirror": manager.previewScreen(.mirror, mac: true)
        case "mac-locked":
            manager.previewScreen(.secondScreen, mac: true)
            manager.pcLocked = true
        case "display", "quality":
            manager.fps = 60
            manager.transportMode = "USB"
            manager.state = .connected
        // "camera-over": over the PC's screen. Else the camera has it all.
        case _ where mode.hasPrefix("camera"):
            if mode.hasPrefix("camera-over") {
                manager.transportMode = "WiFi"
                manager.state = .connected
            }
            manager.camera.preview()
        case "restoring":
            manager.previewScreen(.mirror)
            manager.pictureRestoring = true
        case "weak-wifi":
            manager.transportMode = "WiFi"
            manager.state = .connected
            manager.wifiIsWeak = true
        case "locked":
            manager.transportMode = "WiFi"
            manager.state = .connected
            manager.pcLocked = true
        case "no-display":
            manager.previewScreen(.mirror)
            manager.pcNoDisplay = true
        case "needs-windows-11":
            manager.transportMode = "WiFi"
            manager.state = .connected
            manager.secondScreenNeedsWindows11 = true
        case "cable-notice":
            manager.preview(.connected, cable: true)
        case "connecting": manager.preview(.connecting)
        case "connecting-found": manager.preview(.connecting, seen: true)
        case "connecting-answered": manager.preview(.connecting, seen: true, answered: true)
        case "connecting-slow": manager.preview(.connecting, seen: true, answered: true, slow: true)
        case "returning": manager.preview(.connecting, seen: true, returning: true)
        case "checking":
            var lost = LostPC()
            lost.onNetwork = true
            lost.network = "wifi"
            manager.preview(lost: lost)
        case "silent": manager.preview(lost: LostPC(reason: .lost(.pcStoppedResponding)))
        case "silent-old": manager.preview(problem: .noReply(usb: false))
        case "went-to-sleep": manager.preview(problem: .pcAsleep, watching: true)
        case "other-network": manager.preview(lost: LostPC(reason: .otherNetwork))
        case "not-streaming": manager.preview(.connecting, problem: .pcNotStreaming(.stopped))
        case "saved":
            RecentConnectionStore.shared.connections = [
                RecentConnection(host: "192.0.2.20", port: 9876, lastUsed: .now, isUSB: false, name: "STUDIO-PC", found: true)]
        case "error":
            manager.preview(pc: nil, problem: .noReply(usb: false))
        case "error-unlisted": manager.previewTimeout(.unlisted)
        case "error-unreachable": manager.preview(problem: .couldNotConnect)
        case "error-path": manager.preview(problem: .noNetwork)
        case "error-tablet-deck": manager.preview(problem: .tabletNeedsInput, deckOnly: true)
        case "error-virtual": manager.previewTimeout(.virtualAddress)
        case "error-wake": manager.preview(problem: .pcAsleep, wake: .ready)
        case "error-waking": manager.preview(problem: .pcAsleep, wake: .waiting)
        case "error-wake-timeout": manager.preview(problem: .pcAsleep, wake: .timedOut, isPrivate: true)
        case "error-wake-failed": manager.preview(problem: .pcAsleep, wake: .failed, isPrivate: true)
        case "error-tablet": manager.preview(problem: .tabletNeedsInput)
        case "error-mobile": manager.previewTimeout(.mobileData)
        case "error-visible-private":
            manager.preview(problem: .noReply(usb: false), isPrivate: true)
            manager.previewTimeout(.visible, wake: .ready)
        case "error-visible":
            manager.previewTimeout(.visible)
        case "error-network":
            manager.previewTimeout(.otherNetwork)
        case "error-no-picture":
            manager.preview(problem: .noPicture, noPictures: 1)
        case "error-picture-lost":
            manager.preview(problem: .noPicture, noPictures: 1, help: .videoLost)
        case "error-picture-decode":
            manager.preview(problem: .noPicture, noPictures: 1, help: .videoNotDecoded)
        case "error-no-picture-again":
            manager.preview(problem: .noPicture, noPictures: 2)
        case "cable": manager.preview(cableWait: .asked)
        case "looking-cable", "found-cable", "none-cable": manager.preview(cableIsIn: true)
        case "cable-out": manager.preview(problem: .lost(.cableUnplugged))
        case "stopped-on-pc", "stopped-on-pc-cable":
            manager.preview(problem: .pcEndedSession)
            if mode == "stopped-on-pc-cable" { manager.transportMode = "USB" }
        case "help-back", "feedback-back", "settings-back":
            // The PC comes back while Get help or Send feedback is open.
            manager.preview(problem: .noReply(usb: false))
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(8))
                manager.preview(.connected)
                manager.previewScreen(.mirror)
            }
        case "error-pairing-code":
            manager.problem = .pairingCodeAsAddress
        case "error-router":
            manager.problem = .routerAddress
        case "error-updating":
            manager.preview(problem: .pcUpdating(.reconnecting), watching: true)
        case "error-wifi-off":
            manager.problem = .wifiOff
        case "private-not-recognized": manager.preview(problem: .notRecognized)
        case "private-silent": manager.preview(problem: .noReply(usb: false), isPrivate: true)
        case "private-older": manager.preview(problem: .notPrivate("STUDIO-PC"))
        case "private-new-cable": manager.preview(problem: .newPC("STUDIO-PC"))
        case "private-unreadable": manager.preview(problem: .pairingsUnreadable)
        case "mismatch":
            manager.versionMismatch = .iPadOlder
            manager.connectionError = VersionMismatch.iPadOlder.message
        case "pairing", "pairing-wrong", "pairing-open":
            manager.preview(.connecting)
            let model = PairingModel()
            model.goes(open: mode == "pairing-open")
            manager.pairingPrompt = model
            guard mode == "pairing-wrong" else { break }
            // The PC says no a moment after each code.
            Task { @MainActor in
                while !Task.isCancelled {
                    try? await Task.sleep(for: .milliseconds(200))
                    if model.submit() != nil {
                        try? await Task.sleep(for: .milliseconds(300))
                        model.reject(.unauthorized)
                    }
                }
            }
        case "old-pc":
            OldPCPrompt.shared.preview(OldPCPrompt.Card(key: "preview", pc: "Studio PC", version: "0.3.2"))
        default:
            break
        }
    }

    /// A stand-in Windows desktop, so the translucent controls have
    /// something behind them.
    struct Backdrop: View {
        @EnvironmentObject private var manager: ConnectionManager

        var body: some View {
            ZStack {
                LinearGradient(
                    colors: [Color(hex: 0x1B2A4A), Color(hex: 0x3B2F5E), Color(hex: 0x0F1B33)],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
                GeometryReader { geo in
                    let w = geo.size.width, h = geo.size.height
                    window(title: "Notes.txt", width: w * 0.42, height: h * 0.46)
                        .position(x: w * 0.32, y: h * 0.38)
                    window(title: "Build output", width: w * 0.38, height: h * 0.34)
                        .position(x: w * 0.68, y: h * 0.62)
                    Rectangle()
                        .fill(Color.black.opacity(0.45))
                        .frame(height: 44)
                        .position(x: w / 2, y: h - 22)
                }
            }
            .ignoresSafeArea()
            .contentShape(Rectangle())
            .simultaneousGesture(DragGesture(minimumDistance: 0).onChanged { _ in
                if !manager.signalLost { manager.preview(.connected, answered: true, signalLost: true) }
            },
                                 including: mode == "reconnecting-touched" ? .all : .subviews)
        }

        private func window(title: String, width: CGFloat, height: CGFloat) -> some View {
            VStack(spacing: 0) {
                HStack {
                    Text(title)
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(.white.opacity(0.85))
                    Spacer()
                    HStack(spacing: 18) {
                        ForEach(["minus", "square", "xmark"], id: \.self) {
                            Image(systemName: $0).font(.system(size: 10)).foregroundStyle(.white.opacity(0.7))
                        }
                    }
                }
                .padding(.horizontal, 14)
                .frame(height: 34)
                .background(Color(hex: 0x202024))
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(0..<7, id: \.self) { line in
                        RoundedRectangle(cornerRadius: 3)
                            .fill(Color.white.opacity(0.12))
                            .frame(width: width * [0.8, 0.55, 0.7, 0.4, 0.75, 0.6, 0.3][line], height: 9)
                    }
                    Spacer()
                }
                .padding(18)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(hex: 0x19191C))
            }
            .frame(width: width, height: height)
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .shadow(color: .black.opacity(0.4), radius: 24, y: 12)
        }
    }
}
#endif

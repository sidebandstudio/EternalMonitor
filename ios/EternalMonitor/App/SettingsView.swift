import SwiftUI

extension EnvironmentValues {
    /// Open Get help and Send feedback. They aren't part of Settings: they
    /// stay when the picture comes back or goes away.
    @Entry var openHelp: @MainActor () -> Void = {}
    @Entry var openFeedback: @MainActor () async -> Void = {}
}

/// Settings: what people change now and then, help, and the rest under
/// Advanced.
struct SettingsView: View {
    @EnvironmentObject var settings: AppSettings
    @EnvironmentObject var connectionManager: ConnectionManager
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openHelp) private var openHelp
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var updates = UpdateChecker.shared
    @ObservedObject private var computers = ComputerNames.shared
    @AppStorage(DiagnosticsUpload.enabledKey) private var sharesDetails = true
    @AppStorage(Tour.waitsKey) private var tourWaits = false
    @AppStorage(Haptics.key) private var vibrates = true
    @State private var showsWhatsNew = false
    private let newest = WhatsNewSince.latest(upTo: WhatsNew.current)
    @State private var showsAdvanced = false
    /// Where the sheet ends on the page, and how long the page stays at
    /// least, so that closing Advanced moves nothing.
    @State private var sheetEnd = SheetEnd()
    @State private var length: CGFloat = 0
    @State private var asksToForget = false
    @State private var forgot = false
    @State private var couldNotForget = false
    /// Kept while Settings are open, so the switches stay under the finger.
    @State private var offersTouch = false
    @State private var offersDrawingMode = false
    /// Close Settings and open the first screen, or the one for an address.
    /// Only the screens before the picture offer them.
    var runSetup: (() -> Void)? = nil
    var typeAddress: (() -> Void)? = nil

    var body: some View {
        NavigationStack {
            SettingsPage(title: L("Settings"), first: true, done: { dismiss() }) {
                VStack(spacing: 14) {
                    if let why = connectionManager.notPrivate {
                        SettingsCard {
                            SettingsRow(title: L("This connection isn't private yet"), detail: why.text(on: connectionManager.sessionKind)) {}
                                .accessibilityIdentifier("settings.notPrivate")
                        }
                    }
                    if connectionManager.pcHasSettings {
                        SettingsMoved(pc: connectionManager.sessionComputer?.fullInText, isMac: connectionManager.sessionHostIsMac)
                        connecting
                        if !PencilGesture.here.isEmpty {
                            pencil(L("Squeeze, double-tap and the quick menu"))
                        }
                        help
                        SettingsCard { rest }
                    } else {
                        everyday
                        if DeviceNoun.takesPencil {
                            pencil(DeviceNoun.isPhone ? L("Draw with tilt") : L("Draw with pressure and tilt"))
                        }
                        help
                        advanced
                    }
                    SettingsCard {
                        StarLink(id: "settings.githubStar") {
                            SettingsAction(title: L("Star on GitHub"), symbol: connectionManager.starAsk.tapped ? "star.fill" : "star",
                                           tint: connectionManager.starAsk.tapped ? Theme.accent : Theme.textMuted, symbolSize: 16)
                        }
                        SettingsLine()
                        NavigationLink { AboutPage(done: { dismiss() }) } label: {
                            SettingsAction(title: L("About EternalMonitor"),
                                           detail: updates.waiting == nil ? L("Version \(AboutPage.version)")
                                               : L("A new version is ready in TestFlight"))
                                // The app's name in one piece.
                                .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility3 : .accessibility5))
                        }
                        .buttonStyle(RowButtonStyle())
                        .accessibilityIdentifier("settings.about")
                    }
                }
                .frame(minHeight: length, alignment: .top)
                .onGeometryChange(for: CGFloat.self) { $0.bounds(of: .scrollView)?.maxY ?? 0 } action: { end in
                    sheetEnd.y = end
                    if end < length { length = end }
                }
            }
        }
        .presentationBackground(Color(hex: 0x0F0F11))
        .presentationCornerRadius(28)
        // Keep the computer sending menu changes while a choice or the
        // shortcut editor covers the ring. They share this navigation stack.
        .onAppear {
            if !PencilGesture.here.isEmpty { connectionManager.deck.look(true, for: .settings) }
        }
        .onDisappear { connectionManager.deck.look(false, for: .settings) }
        .onChange(of: connectionManager.hostInfo == nil, initial: true) { _, alone in if alone { offersTouch = true } }
        .onChange(of: settings.drawingMode, initial: true) { _, on in if on { offersDrawingMode = true } }
    }

    private func pencil(_ detail: String) -> some View {
        SettingsCard {
            NavigationLink { PencilSettings(done: { dismiss() }) } label: { SettingsAction(title: "Apple Pencil", detail: detail) }
                .buttonStyle(RowButtonStyle())
                .accessibilityIdentifier("settings.pencil")
        }
    }

    /// What stays on this device when a PC has the other settings.
    private var connecting: some View {
        SettingsCard {
            connectsByItself
            SettingsLine()
            byCable
            SettingsLine()
            reconnects
            SettingsLine()
            resumes
            SettingsLine()
            handle
            SettingsLine()
            camera
            // While there is no PC to ask: the graphics tablet doesn't start
            // without it, and a PC may have turned it on.
            if offersTouch {
                touch
                SettingsLine()
            }
            // It lets this device control the PC, so it can always be turned
            // off here.
            if offersDrawingMode {
                SettingsSwitch(title: L("Drawing mode"),
                               detail: L("While it's on, your fingers do nothing on the picture and the PC's sound is off.",
                                         on: connectionManager.sessionKind),
                               isOn: .init { settings.drawingMode } set: {
                                   settings.drawingMode = $0
                                   connectionManager.applyDrawingMode()
                               },
                               id: "settings.drawingMode")
                SettingsLine()
            }
            vibration
            languages
        }
    }

    private var everyday: some View {
        SettingsCard {
            connectsByItself
            SettingsLine()
            // The controls over the picture have it too.
            SettingsSwitch(title: L("Keep the screen on"), detail: L("While you use your computer"),
                           isOn: $settings.keepScreenAwake, id: "settings.keepScreenAwake")
            SettingsLine()
            handle
            SettingsLine()
            touch
            SettingsLine()
            camera
            vibration
            languages
        }
    }

    private var handle: some View {
        SettingsSwitch(title: L("Hide the bar over the picture"),
                       detail: L("Hold a finger in its place to open the controls")
                           + (Keyboards.isThere ? "\n" + L("On a keyboard, press \(HandleShows.key).") : ""),
                       isOn: $settings.hidesHandle, id: "settings.hidesHandle")
    }

    @ViewBuilder
    private var vibration: some View {
        if Haptics.isOffered {
            SettingsSwitch(title: L("Vibration"),
                           detail: L("A short tap when you press something"),
                           isOn: $vibrates, id: "settings.vibration")
            SettingsLine()
        }
    }

    @ViewBuilder
    private var camera: some View {
        if CameraModel.isOffered {
            CameraSwitch(model: connectionManager.camera)
            SettingsLine()
        }
    }

    // Advanced has its two parts on their own.
    private var connectsByItself: some View {
        SettingsSwitch(title: L("Connect by itself"), detail: L("To the computer you used last"),
                       isOn: $settings.connectsByItself, id: "settings.connectByItself")
    }

    private var touch: some View {
        SettingsSwitch(title: L("Touch controls the PC", on: connectionManager.sessionKind), detail: touchDetail, isOn: $settings.controlPC, id: "settings.controlPC")
    }

    private var languages: some View {
        SettingsMenu(title: L("Language"), selection: $language.choice,
                     value: language.choice?.nativeName ?? L("System language"), id: "settings.language") {
            Text(L("System language")).tag(AppLanguage?.none)
            ForEach(AppLanguage.allCases) { language in
                Text(verbatim: language.nativeName).tag(AppLanguage?.some(language))
            }
        }
    }

    private var byCable: some View {
        SettingsSwitch(title: L("Connect by cable"), detail: L("When you plug this iPad into the computer"),
                       isOn: $settings.allowUSB, id: "settings.allowUSB")
    }

    private var reconnects: some View {
        SettingsSwitch(title: L("Reconnect automatically"), isOn: $settings.autoReconnect, id: "settings.reconnect")
    }

    private var resumes: some View {
        SettingsSwitch(title: L("Resume after switching apps"), isOn: $settings.autoResumeOnForeground, id: "settings.resume")
    }

    private var help: some View {
        SettingsCard {
            SettingsRow(title: L("Something not working?")) {
                Button(L("Get help")) {
                    openHelp()
                    dismiss()
                }
                .buttonStyle(SettingsButtonStyle())
                .accessibilityIdentifier("settings.help")
            }
            SettingsLine()
            if !newest.isEmpty {
                SettingsRow(title: L("What's new"), detail: L("The best of this version, and all changes.")) {
                    Button(L("Show")) { showsWhatsNew = true }
                        .buttonStyle(SettingsButtonStyle())
                        .accessibilityLabel(L("What's new"))
                        .accessibilityIdentifier("settings.whatsNew")
                }
                .sheet(isPresented: $showsWhatsNew) {
                    WhatsNewView(since: newest) { showsWhatsNew = false }.belowMicrophone().appLanguage()
                }
                SettingsLine()
            }
            SettingsRow(title: L("Show the short tour"),
                        detail: tourWaits ? L("It comes with the next picture") : L("A few things worth trying")) {
                Button(L("Show")) {
                    tourWaits = true
                    if connectionManager.state == .connected { dismiss() }
                }
                .buttonStyle(SettingsButtonStyle())
                .disabled(tourWaits)
                .accessibilityIdentifier("settings.tour")
            }
            SettingsLine()
            SettingsSwitch(title: L("Share technical details"), detail: L("Never what is on your screen"),
                           isOn: $sharesDetails, id: "settings.shareDetails")
                .onChange(of: sharesDetails) { _, on in DiagnosticsUpload.shared.setEnabled(on) }
        }
    }

    // MARK: - Advanced

    private var advanced: some View {
        SettingsCard {
            Button {
                // A second tap in the same place lands on this row again.
                if showsAdvanced { length = sheetEnd.y }
                withAnimation(Motion.fade) { showsAdvanced.toggle() }
            } label: {
                HStack(spacing: 16) {
                    SettingsLabel(title: L("Advanced"),
                                  detail: typeAddress == nil ? L("Frame rate, live numbers") : L("Frame rate, live numbers, address"),
                                  strong: true)
                    Image(systemName: "chevron.down")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(Theme.textMuted)
                        .rotationEffect(.degrees(showsAdvanced ? 180 : 0))
                        .accessibilityHidden(true)
                }
                .padding(18)
                .contentShape(Rectangle())
            }
            .buttonStyle(RowButtonStyle())
            .accessibilityValue(showsAdvanced ? L("Open") : L("Closed"))
            .accessibilityIdentifier("settings.advanced")
            if showsAdvanced { advancedRows.transition(.opacity) }
        }
    }

    private var advancedRows: some View {
        VStack(spacing: 0) {
            SettingsLine()
            SettingsMenu(title: L("Frame rate"), detail: frameRateWaits ? nextConnection : L("Automatic follows your computer"),
                         selection: $settings.targetFPS,
                         value: settings.targetFPS == FrameRate.automatic ? L("Automatic") : "\(settings.targetFPS) fps",
                         id: "settings.targetFPS") {
                Text(L("Automatic")).tag(FrameRate.automatic)
                ForEach(FrameRate.choices, id: \.self) { Text(verbatim: "\($0) fps").tag($0) }
            }
            SettingsLine()
            SettingsSwitch(title: L("Show live numbers"), isOn: $settings.showHUD, id: "settings.showHUD")
            SettingsLine()
            SettingsMenu(title: L("⌘ key acts as"), selection: $settings.commandAsControl,
                         value: settings.commandAsControl ? "Ctrl" : "Win", id: "settings.commandMapping") {
                Text(verbatim: "Ctrl").tag(true)
                Text(verbatim: "Win").tag(false)
            }
            SettingsLine()
            byCable
            SettingsLine()
            reconnects
            SettingsLine()
            resumes
            SettingsLine()
            rest
        }
    }

    /// Rarely used, and only on this device.
    private var rest: some View {
        VStack(spacing: 0) {
            if let typeAddress {
                Button(action: typeAddress) { SettingsAction(title: L("Type an address")) }
                    .buttonStyle(RowButtonStyle())
                    .accessibilityIdentifier("settings.typeAddress")
                SettingsLine()
            }
            SettingsRow(title: L("Forget paired computers"), detail: forgetDetail, controlSpeaks: true) {
                Button(forgot ? L("Forgotten") : L("Forget")) { asksToForget = true }
                .buttonStyle(SettingsButtonStyle())
                .disabled(forgot)
                .accessibilityLabel(L("Forget paired computers"))
                .accessibilityValue(forgot ? L("Forgotten") : "")
                .accessibilityHint(forgetDetail)
                .accessibilityIdentifier("settings.forgetPairings")
                .alert(L("Forgetting your paired computers can't be undone."), isPresented: $asksToForget) {
                    Button(L("Forget"), role: .destructive) {
                        forgot = connectionManager.forgetPairedHosts()
                        couldNotForget = !forgot
                    }
                    Button(L("Cancel"), role: .cancel) {}
                }
            }
            if let runSetup {
                SettingsLine()
                Button(action: runSetup) { SettingsAction(title: L("Run setup again")) }
                    .buttonStyle(RowButtonStyle())
                    .accessibilityIdentifier("settings.runSetup")
            }
            SettingsLine()
            NavigationLink { DiagnosticsView(done: { dismiss() }) } label: {
                SettingsAction(title: L("Diagnostics"), detail: L("Connection details, and a report to export"))
            }
            .buttonStyle(RowButtonStyle())
            .accessibilityIdentifier("settings.diagnostics")
        }
    }

    private var forgetDetail: String {
        couldNotForget ? L("Could not remove saved pairings from this iPad.") : L("Over Wi-Fi, each one asks for its code again")
    }

    private var touchDetail: String {
        let connected = connectionManager.state == .connected
        if connected ? connectionManager.sessionDrawingMode : settings.drawingMode {
            return L("Drawing mode is on, so your fingers do nothing on the picture")
        }
        return touchWaits ? nextConnection : L("Tap to click, drag to move, hold to right-click, two fingers to scroll")
    }

    // MARK: - What waits for the next connection

    private var nextConnection: String { L("From the next time you connect") }

    /// Touch was switched while connected; the PC hears of it when the
    /// session starts.
    private var touchWaits: Bool {
        connectionManager.state == .connected && !connectionManager.sessionDrawingMode
            && connectionManager.sessionWantsInput != settings.controlPC
    }

    /// The same for the frame rate.
    private var frameRateWaits: Bool {
        connectionManager.state == .connected && connectionManager.sessionFrameRate != settings.targetFPS
    }
}

/// Where the settings went that used to be here.
struct SettingsMoved: View {
    let pc: String?
    /// It has nothing for drawing.
    let isMac: Bool

    var words: String {
        guard let pc else { return L("Touch, picture and drawing are on your computer while you're connected.") }
        return isMac ? L("Touch and picture are now on \(pc): open EternalMonitor there and click iPad settings.")
            : L("Touch, picture and drawing are now on \(pc): open EternalMonitor there and click iPad settings.")
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 18, style: .continuous)
        HStack(alignment: .center, spacing: 14) {
            Image(systemName: "desktopcomputer")
                .font(.system(size: 20))
                .foregroundStyle(Theme.accent)
                .accessibilityHidden(true)
            Text(words)
                .font(.app(16, relativeTo: .callout))
                .foregroundStyle(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 14)
        .background(shape.fill(Theme.accent.opacity(0.07)))
        .overlay(shape.strokeBorder(Theme.accent.opacity(0.4), lineWidth: 1))
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("settings.moved")
    }
}

/// Written while the page scrolls, so it isn't observed.
private final class SheetEnd { var y: CGFloat = 0 }

// MARK: - Apple Pencil

/// Drawing mode and whether this session has it, unless the PC has that. Then
/// what the Pencil's own gestures do.
struct PencilSettings: View {
    let done: () -> Void

    private var pencilDetail: String {
        switch connectionManager.sessionKind {
        case .windows:
            return DeviceNoun.isPhone ? L("Draw in Windows apps, with tilt")
                : L("Draw in Windows apps, with pressure and tilt")
        default:
            return DeviceNoun.isPhone ? L("Draw with tilt") : L("Draw with pressure and tilt")
        }
    }
    @EnvironmentObject private var settings: AppSettings
    @EnvironmentObject private var connectionManager: ConnectionManager
    @ObservedObject private var language = LanguageStore.shared

    var body: some View {
        SettingsPage(title: "Apple Pencil", done: done) {
            if !connectionManager.pcHasSettings { drawing }
            if !PencilGesture.here.isEmpty { PencilGestureSettings(done: done, deck: connectionManager.deck) }
        }
    }

    @ViewBuilder private var drawing: some View {
        SettingsCard {
            SettingsSwitch(title: L("Drawing mode"),
                           // An iPhone takes only the USB-C Pencil, which has no pressure.
                           detail: pencilDetail,
                           isOn: $settings.drawingMode, id: "settings.drawingMode")
                .onChange(of: settings.drawingMode) { _, enabled in
                    if enabled { settings.allowUSB = true }
                }
            if connectionManager.state == .connected {
                SettingsLine()
                SettingsValue(title: "Apple Pencil",
                              value: connectionManager.sessionHasPen ? L("Ready to draw") : L("Not available from this PC", on: connectionManager.sessionKind),
                              id: "settings.pencilNow")
                SettingsLine()
                SettingsValue(title: L("Drawing mode now"), value: connectionManager.sessionDrawingMode ? L("On") : L("Off"),
                              id: "settings.drawingNow")
                if settings.drawingMode != connectionManager.sessionDrawingMode {
                    SettingsLine()
                    Button { connectionManager.reconnectToApply() } label: {
                        SettingsAction(title: L("Reconnect now to apply"), symbol: "arrow.triangle.2.circlepath")
                    }
                    .buttonStyle(RowButtonStyle())
                    .accessibilityIdentifier("settings.reconnectToApply")
                }
            }
        }
        SettingsNote(text: L("While it's on, your fingers do nothing on the picture and the PC's sound is off.",
                             on: connectionManager.sessionKind))
        if connectionManager.sessionKind == .windows {
            SettingsNote(text: L("In Clip Studio Paint, choose Preferences > Tablet > Tablet PC."))
        }
    }
}

// MARK: - About

/// The version, updates, and where to find the studio.
struct AboutPage: View {
    let done: () -> Void
    @Environment(\.openFeedback) private var openFeedback
    @ObservedObject private var language = LanguageStore.shared

    static var version: String {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "–"
        let build = Distribution.buildLabel
        return "\(version) (\(build))"
    }

    var body: some View {
        SettingsPage(title: L("About"), done: done) {
            VStack(spacing: 10) {
                LogoMark(size: 64)
                Text(verbatim: Distribution.isDeveloper ? "EternalMonitor Dev" : "EternalMonitor")
                    .font(.app(22, .semibold, relativeTo: .title2)).foregroundStyle(Theme.text)
                    .lineLimit(DeviceNoun.isPhone ? 1 : nil)
                    .minimumScaleFactor(DeviceNoun.isPhone ? 0.5 : 1)
                Text(L("Version \(Self.version)"))
                    .font(.app(15, relativeTo: .callout))
                    .foregroundStyle(Theme.textMuted)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("settings.version")
            }
            .padding(.vertical, 14)
            if !Distribution.isDeveloper { UpdateSettings() }
            SettingsCard {
                SettingsLink(title: L("Website"), detail: "eternalmonitor.dev", url: "https://eternalmonitor.dev", id: "settings.website")
                SettingsLine()
                SettingsLink(title: L("Known issues"), url: "https://eternalmonitor.dev/known-issues.html", id: "settings.knownIssues")
                SettingsLine()
                Button {
                    Task {
                        await openFeedback()
                        done()
                    }
                } label: {
                    SettingsAction(title: L("Send feedback"), detail: L("We're a small studio and we read every message"))
                }
                .buttonStyle(RowButtonStyle())
                .accessibilityIdentifier("settings.sendFeedback")
            }
            SettingsCard {
                StarLink(id: "settings.star") {
                    SettingsAction(title: L("Star EternalMonitor on GitHub"), symbol: "arrow.up.forward")
                }
                SettingsLine()
                SettingsLink(title: L("Source code"), detail: "GitHub", url: Feedback.repoURL, id: "settings.source")
                SettingsLine()
                SettingsLink(title: L("Contact"), detail: Feedback.email, url: "mailto:\(Feedback.email)", id: "settings.contact")
                SettingsLine()
                SettingsLink(title: L("Developer"), detail: "Sideband Studio", url: "https://sideband.studio", id: "settings.developer")
            }
        }
    }
}

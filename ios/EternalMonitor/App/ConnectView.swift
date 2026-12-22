import SwiftUI

/// Everything before the PC's picture: the first launch, finding the PC, the
/// code, connecting, coming back, and what to do when something is wrong.
/// One screen at a time, chosen from what `ConnectionManager` says is
/// happening.
struct ConnectView: View {
    @EnvironmentObject var connectionManager: ConnectionManager
    @EnvironmentObject var settings: AppSettings
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.openURL) private var openURL
    @StateObject private var scanner = NetworkScanner()
    @StateObject private var recents = RecentConnectionStore.shared
    @ObservedObject private var pairings = PairingStore.shared
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var updates = UpdateChecker.shared
    @ObservedObject private var oldPC = OldPCPrompt.shared

    /// The welcome screen was passed, or this is an upgrade.
    @AppStorage("didSeeOnboarding") private var didSeeOnboarding = false
    /// A screen the user opened over the PCs.
    @State private var page: Page?
    /// The PCs shown when "My PC isn't here" was tapped. A new one brings
    /// the list back.
    @State private var notMine: Set<String>?
    @State private var address = AddressEntry()
    @State private var showSettings = false
    @State private var showQRScanner = false
    @State private var showHelp = false
    @State private var feedbackRequest: FeedbackRequest?
    @State private var preparingFeedback = false
    @State private var starAsk = StarAsk()

    private enum Page: Equatable { case address, cable }

    private enum Screen: Equatable {
        case welcome, looking, pcs, none, blocked, address, cable
        case pairing, returning, connecting, checking, trouble
    }

    var body: some View {
        let screen = screen
        ZStack {
            Theme.canvas.ignoresSafeArea()
            content(screen)
                .id(screen)
                .transition(reduceMotion ? .opacity : .modifier(active: Rise(shown: false), identity: Rise(shown: true)))
            corners(screen)
            // One thing at a time: only over the resting screens.
            UpdatePopup(allowed: connectionManager.isIdleOnConnect && didSeeOnboarding && page == nil && !showSettings
                && !showQRScanner && feedbackRequest == nil && !preparingFeedback && !asksForFeedback)
        }
        .animation(reduceMotion ? .linear(duration: 0.1) : Motion.screen, value: screen)
        .tint(Theme.accent)
        .sheet(isPresented: $showSettings) {
            SettingsView(runSetup: {
                showSettings = false
                didSeeOnboarding = false
            })
            .appLanguage()
        }
        .sheet(isPresented: $showQRScanner) {
            QRScannerView(onScan: { value in
                showQRScanner = false
                scanned(value)
            }, onCancel: { showQRScanner = false })
        }
        .sheet(isPresented: $showHelp) {
            HelpSheet(problem: trouble?.title.english, context: connectionManager.feedbackContext).appLanguage()
        }
        .feedbackSheet($feedbackRequest)
        .onChange(of: showQRScanner) { _, shown in connectionManager.choosingPC = shown }
        .onAppear {
            connectionManager.discoveryForHelp = scanner
            scanner.searchesUntilStopped = true
            address.fill(from: settings)
            if !didSeeOnboarding && !FirstRun.isFreshInstall(saved: FirstRun.saved, hasPairings: pairings.hasPairings) {
                didSeeOnboarding = true
            }
            #if DEBUG
            if UIPreview.opensSettings { showSettings = true }
            if UIPreview.opensFeedback { startFeedback() }
            if UIPreview.opensHelp { showHelp = true }
            if UIPreview.opensWelcome { didSeeOnboarding = false }
            if let preview = UIPreview.page { page = preview == "cable" ? .cable : .address }
            #endif
            search()
            offerOldPC()
        }
        .onDisappear {
            scanner.stopScan()
            oldPC.close()
        }
        .onChange(of: didSeeOnboarding) { _, _ in search(); offerOldPC() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { search() } else if phase == .background { scanner.stopScan() }
        }
        .onChange(of: scanner.hosts) { _, _ in offerOldPC() }
        .task(id: scanner.searchProblem) {
            // Bonjour stops when it fails. Local Network off waits for a
            // visit to Settings instead.
            guard scanner.searchProblem == .couldNotSearch else { return }
            try? await Task.sleep(for: .seconds(5))
            if !Task.isCancelled { search() }
        }
        .onChange(of: connectionManager.state) { _, state in
            offerOldPC()
            guard state == .connecting, connectionManager.lostPC == nil else { return }
            page = nil
            // The cable can connect before the welcome screen is passed.
            didSeeOnboarding = true
        }
        .onChange(of: connectionManager.hostInfo == nil) { _, waiting in if !waiting { page = nil } }
    }

    // MARK: - Which screen

    private var screen: Screen {
        if connectionManager.pairingPrompt != nil { return .pairing }
        let lost = connectionManager.lostPC != nil && connectionManager.hostInfo == nil
        if connectionManager.state != .disconnected && !lost {
            if case .pcNotStreaming = connectionManager.problem { return .trouble }
            return connectionManager.isReturning ? .returning : .connecting
        }
        switch page {
        case .address?: return .address
        case .cable?: return .cable
        case nil: break
        }
        if lost { return connectionManager.lostPC?.reason == nil ? .checking : .trouble }
        if trouble != nil { return .trouble }
        if !didSeeOnboarding { return .welcome }
        if scanner.searchProblem == .localNetworkOff { return .blocked }
        let ids = Set(pcs.map(\.id))
        if !ids.isEmpty && !(notMine.map(ids.isSubset) ?? false) { return .pcs }
        return notMine != nil || scanner.foundNone || scanner.searchProblem != nil ? .none : .looking
    }

    @ViewBuilder private func content(_ screen: Screen) -> some View {
        switch screen {
        case .welcome: WelcomeScreen(find: { didSeeOnboarding = true })
        case .looking: LookingScreen()
        case .pcs: pcsScreen
        case .none: noneScreen
        case .blocked: troubleScreen(Trouble(.localNetworkBlocked))
        case .address: AddressScreen(entry: $address, connect: connect(to:port:), back: { page = nil })
        case .cable: cableScreen
        case .pairing:
            if let model = connectionManager.pairingPrompt {
                PairingScreen(model: model, pc: connectionManager.attemptPCName,
                              submit: connectionManager.submitPairing, cancel: connectionManager.cancel)
            }
        case .returning:
            ReturningScreen(pc: connectionManager.attemptPCName, status: connectingStatus, cancel: connectionManager.cancel)
        case .connecting:
            ConnectingScreen(pc: connectionManager.attemptPCName, found: connectionManager.pcSeen,
                             answered: connectionManager.hostInfo != nil, note: slowNote, cancel: connectionManager.cancel)
        case .checking:
            CheckingScreen(lost: connectionManager.lostPC ?? LostPC(), stop: connectionManager.cancel)
        case .trouble:
            if let trouble { troubleScreen(trouble) }
        }
    }

    /// What is in the way now, if anything.
    private var trouble: Trouble? {
        let manager = connectionManager
        if let reason = manager.lostPC?.reason {
            return Trouble(reason, pc: manager.attemptPCName, comesBack: manager.reconnectAttempt > 0)
        }
        if let mismatch = manager.versionMismatch, manager.connectionError != nil { return Trouble(mismatch) }
        if let problem = manager.problem {
            return Trouble(problem, help: manager.connectionHelp, pc: manager.attemptPCName,
                           known: manager.attemptPCKnown,
                           comesBack: manager.watchingForPC || manager.reconnectAttempt > 0 || manager.state == .connecting)
        }
        return manager.connectionError.map(Trouble.init(message:))
    }

    private var connectingStatus: String {
        if let slowNote { return slowNote }
        if connectionManager.hostInfo != nil { return L("Almost there") }
        return connectionManager.transportMode == "USB" ? L("Connecting by cable") : L("Connecting over Wi-Fi")
    }

    /// The PC answered; why there is no picture yet.
    private var slowNote: String? {
        if let card = connectionManager.pcGraphicsCard { return card.short }
        return connectionManager.pictureIsSlow ? L("Windows is taking its time. Your PC is still working on it.") : nil
    }

    // MARK: - The PCs

    /// The PCs the search lists, and the one used last if it isn't among
    /// them: Bonjour can miss it, as over a VPN.
    private var pcs: [HomePC] {
        let listed = scanner.hosts.map { host in
            HomePC(id: host.id, name: host.pcName, host: host.address, port: host.port, service: host.name,
                   finding: host.finding,
                   outdated: updates.pcNeedsUpdate(PCVersions.version(address: host.address, name: host.name)))
        }
        guard let last = saved.first, !listed.contains(where: { $0.name == last.name }) else { return listed }
        return [last] + listed
    }

    /// PCs used before over Wi-Fi that the search doesn't list, latest first.
    private var saved: [HomePC] {
        RecentConnection.unlisted(recents.connections, discovered: scanner.hosts).filter { !$0.isUSB }.map {
            HomePC(id: $0.id, name: $0.name ?? $0.host, host: $0.host, port: $0.port)
        }
    }

    private var pcsScreen: some View {
        PCsScreen(pcs: pcs, notices: { notices }, connect: connect(to:),
                  scan: { showQRScanner = true }, notHere: { notMine = Set(pcs.map(\.id)) })
    }

    private var noneScreen: some View {
        NoPCScreen(saved: saved, notices: { notices }, connect: connect(to:), scan: { showQRScanner = true },
                   type: { page = .address }, cable: useCable)
    }

    private func connect(to pc: HomePC) {
        guard let host = pc.host else { return }
        if let service = pc.service { oldPC.connecting(service: service, address: host) }
        address.host = host
        address.port = String(pc.port)
        connectionManager.connect(host: host, port: pc.port, found: pc.service != nil, name: pc.name)
    }

    private func connect(to host: String, port: UInt16) {
        page = nil
        connectionManager.connect(host: host, port: port)
    }

    // parse "eternaldisplay://host:port" and immediately connect.
    private func scanned(_ value: String) {
        // The code is another PC than the one being waited for.
        if connectionManager.reconnectAttempt > 0 { connectionManager.cancel() }
        switch PairingCode.parse(value) {
        case .success(let target):
            address.host = target.host
            address.port = String(target.port)
            connectionManager.connect(host: target.host, port: target.port, token: target.token)
        case .failure(let error):
            connectionManager.reportQRFailure(error)
        }
    }

    /// Look for PCs whenever this screen may show them, never before the
    /// welcome screen: the search is what makes iPadOS ask.
    private func search() {
        guard didSeeOnboarding, scenePhase != .background, connectionManager.state != .connected, !scanner.isScanning else { return }
        scanner.startScan()
    }

    // MARK: - The cable

    private func useCable() {
        settings.allowUSB = true
        if connectionManager.usbStatus == "USB: disconnected" { connectionManager.resumeUSBConnections() }
        page = .cable
    }

    private var cableScreen: some View {
        CableScreen(status: USBStatusText.describe(connectionManager.usbStatus,
                                                   appleDevicesUnreachable: connectionManager.appleDevicesUnreachable != nil),
                    back: { page = nil })
    }

    // MARK: - Trouble

    private func troubleScreen(_ trouble: Trouble) -> some View {
        TroubleScreen(trouble: trouble, act: act, useCable: useCable, help: { showHelp = true })
    }

    private func act(_ action: Trouble.Action) {
        switch action {
        case .retry: connectionManager.retry()
        case .openSettings:
            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
        case .editAddress:
            goHome()
            page = .address
        case .updateThisApp: IPadUpdate.open()
        }
    }

    /// Back to the PCs, without what was in the way.
    private func goHome() {
        connectionManager.cancel()
        connectionManager.problem = nil
        connectionManager.connectionError = nil
        search()
    }

    // MARK: - Corners

    private func corners(_ screen: Screen) -> some View {
        HStack {
            if screen == .trouble || (screen == .none && notMine != nil && !pcs.isEmpty) {
                CornerButton(symbol: "chevron.backward", label: L("Back"), id: "connect.back") {
                    if screen == .trouble { goHome() } else { notMine = nil }
                }
            }
            Spacer()
            if [.looking, .pcs, .none, .blocked, .trouble].contains(screen) {
                CornerButton(symbol: "gearshape", label: L("Settings"), id: "settings.button") { showSettings = true }
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 14)
        .frame(maxHeight: .infinity, alignment: .top)
    }

    // MARK: - Notices

    /// The one-time feedback ask is on screen.
    private var asksForFeedback: Bool {
        connectionManager.isIdleOnConnect && connectionManager.feedbackAsk.due(streaming: false)
    }

    /// Small cards above the PCs: an update, the feedback ask, an old PC app,
    /// or the star. Never while something is happening.
    @ViewBuilder private var notices: some View {
        UpdateBanner()
        if asksForFeedback {
            FeedbackAskCard(send: {
                withAnimation(Motion.fade) { connectionManager.finishFeedbackAsk() }
                startFeedback()
            }, notNow: { withAnimation(Motion.fade) { connectionManager.finishFeedbackAsk() } })
        }
        if let card = oldPC.card {
            OldPCCard(card: card, close: { withAnimation(Motion.fade) { oldPC.close() } })
        }
        if starAsk.shown(connectionManager.feedbackAsk, streaming: false, updateBanner: updates.banner != nil) {
            StarAskCard(thanked: starAsk.tapped, open: openRepository, close: {
                withAnimation(Motion.fade) { starAsk.close() }
            })
        }
    }

    /// Notes the PCs the search lists, each with its own TXT version, and
    /// shows a waiting old-PC card while nothing is streaming.
    private func offerOldPC() {
        oldPC.discovered(scanner.hosts)
        if connectionManager.state == .disconnected && didSeeOnboarding { oldPC.show() }
    }

    /// Mail with the details and diagnostics, or the copy sheet.
    private func startFeedback() {
        let context = connectionManager.feedbackContext
        preparingFeedback = true
        Task {
            // Cleared in the same turn the sheet is set, or if this ends early.
            defer { preparingFeedback = false }
            #if DEBUG
            await UIPreview.feedbackPreparation()
            #endif
            feedbackRequest = await FeedbackRequest.make(.general, context: context)
        }
    }

    /// The star card: the repository in the browser, as Settings' link
    /// opens it, and the card's thank-you from then on.
    private func openRepository() {
        if let url = URL(string: Feedback.repoURL) { openURL(url) }
        SupportDiagnostics.shared.record("info", "feedback", "GitHub star card tapped")
        withAnimation(Motion.fade) { starAsk.tap() }
    }
}

/// A screen coming in rises a little; the one leaving fades.
private struct Rise: ViewModifier {
    let shown: Bool

    func body(content: Content) -> some View {
        content.opacity(shown ? 1 : 0).offset(y: shown ? 0 : 8)
    }
}

/// Who sees the welcome screen.
enum FirstRun {
    /// Saved values that only a person's use of the app writes, in this
    /// version or one from before the welcome screen: a setting changed, a PC
    /// connected to or tried, an update or feedback prompt answered. The app
    /// writes others on its own at launch (diagnostics installation ID, crash
    /// marker, update checks, remote config), so they say nothing about an
    /// earlier install. `preferUSB` and `promotionEnabled` are settings older
    /// versions had.
    static let upgradeKeys: Set<String> = [
        "didSeeOnboarding", "lastHost", "lastPort", "recentConnections", "deviceId",
        "playPCaudio", "allowUSB", "showHUD", "keepScreenAwake", "autoResumeOnForeground",
        "controlPC", "drawingMode", "commandAsControl", "autoReconnect", "targetFPS", "pictureFit",
        "preferUSB", "promotionEnabled",
        "checkForUpdates", "updateDismissedBuild", "updatePopupClosedBuild",
        DiagnosticsUpload.enabledKey, FeedbackAsk.sessionsKey, FeedbackAsk.doneKey,
        StarAsk.tappedKey, StarAsk.closedKey,
    ]

    /// A fresh install: no PC paired and none of `upgradeKeys` saved.
    /// Anyone updating has one of them and goes straight to their PCs.
    static func isFreshInstall(saved: [String: Any], hasPairings: Bool) -> Bool {
        !hasPairings && upgradeKeys.isDisjoint(with: saved.keys)
    }

    /// What this install has saved. Launch arguments are not in it.
    static var saved: [String: Any] {
        Bundle.main.bundleIdentifier.flatMap(UserDefaults.standard.persistentDomain(forName:)) ?? [:]
    }
}

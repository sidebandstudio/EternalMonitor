import SwiftUI

/// Everything before the PC's picture: the first launch, finding the PC, the
/// code, connecting, coming back, and what to do when something is wrong.
/// One screen at a time, chosen from what `ConnectionManager` says is
/// happening.
struct ConnectView: View {
    @Binding var help: HelpRequest?
    @Binding var feedback: FeedbackRequest?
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
    @ObservedObject private var computers = ComputerNames.shared

    /// The welcome screen was passed. A launch before the first computer was
    /// reached starts there again.
    @AppStorage("didSeeOnboarding") private var didSeeOnboarding = false
    /// `startSetupIfNew` ran. The first frame comes before it.
    @State private var knowsWhoStarts = false
    /// No computer was reached before this launch.
    @State private var startedNew = false
    /// The app is open on the computer, the user says, and still isn't found.
    @State private var troubleshoots = false
    /// The user opened the screen for an address.
    @State private var typesAddress = false
    /// Keep a new listing through this wait only, even if the next try uses the same address.
    @State private var appearedDuringAttempt: UUID?
    @State private var listingRetry: UUID?
    /// The user has no app on the computer yet.
    @State private var getsApp = false
    @State private var previewFeature = WelcomeFeature.screen
    /// The PCs shown when "It isn't here" was tapped. A new one brings
    /// the list back.
    @State private var notMine: Set<String>?
    /// Read once: what is typed stays, also when all of it is taken away.
    @State private var address = AddressEntry.last
    @State private var showSettings = false
    @State private var showQRScanner = false
    @State private var preparingFeedback = false
    @State private var star: StarQuestion.Phase?
    @State private var starShows = false
    /// The upper edge of the star's card, and where the page under it ends:
    /// nil until each is measured.
    @State private var starTop: CGFloat?
    @State private var pageEnd: CGFloat?
    @State private var touches = TouchCount.Count()
    @ObservedObject private var whatsNew = WhatsNew.shared
    /// The iPad can't read its pairings, and the person starts over.
    @State private var forgetsPairings = false
    /// The person wants to forget the PC that isn't answering.
    @State private var forgetsPC = false

    var body: some View {
        let facts = facts
        let screen = facts.screen
        let starFits = StarAsk.fits(top: starTop, pageEnd: pageEnd)
        ZStack {
            Theme.canvas.ignoresSafeArea()
            content(screen)
                .id(screen)
                .transition(reduceMotion ? .opacity : .modifier(active: Rise(shown: false), identity: Rise(shown: true)))
            corners(screen)
            if let star {
                StarQuestion(phase: star, shows: starShows, star: openRepository, notNow: {
                    connectionManager.starNotNow()
                    starGoes()
                })
                .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { starTop = $0 }
                .padding(.horizontal, 16)
                // On an iPhone it goes down beside the line at the lower edge.
                .padding(.bottom, DeviceNoun.isPhone ? 22 : 24)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                .ignoresSafeArea(.container, edges: DeviceNoun.isPhone ? .bottom : [])
                .opacity(starShows ? 1 : 0)
                .modifier(Lowered(by: starShows || reduceMotion ? 0 : 12).ignoredByLayout())
                .allowsHitTesting(starShows)
                .accessibilityHidden(!starShows)
                .onChange(of: starFits) { _, fits in if starShows, fits == false { starGoes() } }
                .task(id: starFits == nil) { if let starFits { starComes(fits: starFits) } }
            }
        }
        // Of both, while one page takes the other's place.
        .onPreferenceChange(PageEnd.self) { pageEnd = $0 }
        .background(TouchCount(count: touches))
        .task(id: connectionManager.streamEndedHere) { await askForStar() }
        .task(id: star == .thanks && scenePhase == .active) {
            // The browser comes first. This is there for a moment afterwards.
            guard star == .thanks, scenePhase == .active else { return }
            try? await Task.sleep(for: .seconds(1.8))
            if !Task.isCancelled { starGoes() }
        }
        .onChange(of: around(screen).isCalm) { _, calm in
            // It went by itself: that is no answer.
            if !calm { starGoes() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background, star == .asks { (star, starShows) = (nil, false) }
        }
        .animation(reduceMotion ? .linear(duration: 0.1) : Motion.screen, value: screen)
        .tint(Theme.accent)
        .sheet(isPresented: $showSettings) {
            SettingsView(runSetup: {
                showSettings = false
                didSeeOnboarding = false
                goHome()
            }, typeAddress: {
                showSettings = false
                goHome()
                typesAddress = true
            })
            .environment(\.openHelp, getHelp)
            .appLanguage()
        }
        .sheet(isPresented: $showQRScanner) {
            QRScannerView(onScan: { value in
                showQRScanner = false
                scanned(value)
            }, onCancel: { showQRScanner = false })
        }
        .alert(L("Forgetting your paired computers can't be undone."), isPresented: $forgetsPairings) {
            Button(L("Forget"), role: .destructive) {
                // The screen stays if the iPad still can't.
                if connectionManager.forgetPairedHosts() { goHome() }
            }
            Button(L("Cancel"), role: .cancel) {}
        }
        .alert(connectionManager.attemptComputer.map { L("Forget \($0.inText)?") } ?? L("Forget this computer?"), isPresented: $forgetsPC) {
            Button(L("Forget"), role: .destructive) {
                connectionManager.forgetThisPC()
                search()
            }
            Button(L("Cancel"), role: .cancel) {}
        } message: {
            Text(L("To use it again, you pair it with the code it shows."))
        }
        .onChange(of: screen) { _, screen in
            // The trouble screen says so itself, each time it changes.
            if screen != .trouble { AccessibilityNotification.ScreenChanged().post() }
        }
        .onChange(of: showQRScanner) { _, shown in connectionManager.choosingPC = shown }
        .onAppear {
            connectionManager.discoveryForHelp = scanner
            scanner.searchesUntilStopped = true
            startSetupIfNew()
            #if DEBUG
            if UIPreview.opensSettings { showSettings = true }
            if UIPreview.opensFeedback { startFeedback() }
            if UIPreview.opensHelp { getHelp() }
            if UIPreview.opensWelcome { didSeeOnboarding = false }
            if UIPreview.mode == "address" { typesAddress = true }
            if UIPreview.mode == "get-app" { getsApp = true }
            #endif
            search()
            offerOldPC()
        }
        .onDisappear {
            connectionManager.stopCardSearch()
            scanner.stopScan()
            oldPC.close()
        }
        .onChange(of: didSeeOnboarding) { _, _ in
            // A connection can pass setup at the same time as Bonjour
            // reports the computer. Starting a scan clears that listing
            // before the pending attempt gets its single retry.
            if connectionManager.state != .connecting || scanner.hosts.isEmpty { search() }
            offerOldPC()
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { search() } else if phase == .background {
                appearedDuringAttempt = nil
                scanner.stopScan()
            }
        }
        .onChange(of: scanner.hosts) { before, hosts in
            offerOldPC()
            // A newly opened app at the exact address the person entered.
            // A different PC always needs a tap, even when it is the only one.
            guard Self.justAppeared(connectionManager.debugState, before: before, now: hosts,
                                    expectedName: connectionManager.attemptPCName) else { return }
            if connectionManager.state == .connecting {
                appearedDuringAttempt = connectionManager.debugState.attemptID
            } else {
                retryNewListing()
            }
        }
        .onChange(of: connectionManager.problem) { _, problem in
            guard let attempt = appearedDuringAttempt, problem == .noReply(usb: false) else { return }
            appearedDuringAttempt = nil
            guard attempt == connectionManager.debugState.attemptID else { return }
            retryNewListing()
        }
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
            typesAddress = false
            getsApp = false
            // The cable can connect before the welcome screen is passed.
            didSeeOnboarding = true
        }
        .onChange(of: connectionManager.hostInfo == nil) { _, waiting in if !waiting { typesAddress = false } }
    }

    /// Whoever reached a computer goes straight to it. Anyone else starts with
    /// where to get its app, also after a search that led nowhere or an update.
    private func startSetupIfNew() {
        defer { knowsWhoStarts = true }
        let saved = FirstRun.saved
        if FirstRun.hasReachedComputer(saved: saved, hasPairings: pairings.hasPairings) {
            if !didSeeOnboarding { didSeeOnboarding = true }
            return
        }
        if !didSeeOnboarding, FirstRun.isFreshInstall(saved: saved, hasPairings: pairings.hasPairings) {
            UserDefaults.standard.set(true, forKey: Tour.waitsKey)
        }
        if saved["didSeeOnboarding"] as? Bool == true { didSeeOnboarding = false }
        startedNew = !didSeeOnboarding
    }

    private func retryNewListing() {
        let manager = connectionManager
        guard scenePhase == .active, !showSettings, !showQRScanner, help == nil, feedback == nil,
              manager.state == .disconnected, manager.problem == .noReply(usb: false),
              manager.firstContact, settings.autoReconnect, !typesAddress, manager.cableWait == nil,
              manager.debugState.attemptID != listingRetry,
              Self.justAppeared(manager.debugState, before: [], now: scanner.hosts,
                                expectedName: manager.attemptPCName) else { return }
        manager.retry()
        listingRetry = manager.debugState.attemptID
    }

    static func justAppeared(_ tried: ConnectionDebugState, before: [DiscoveredHost], now: [DiscoveredHost],
                             expectedName: String? = nil) -> Bool {
        func matches(_ pc: DiscoveredHost) -> Bool {
            pc.port == tried.port && pc.endpoints.contains { $0.address == tried.host }
        }
        let matching = now.filter(matches)
        guard !before.contains(where: matches), matching.count == 1 else { return false }
        return expectedName == nil || matching[0].pcName == expectedName
    }

    // MARK: - Which screen

    private var facts: ConnectFacts {
        var facts = ConnectFacts(connectionManager)
        facts.typesAddress = typesAddress
        facts.getsApp = getsApp
        facts.welcomed = knowsWhoStarts ? didSeeOnboarding
            : FirstRun.startsWelcomed(didSee: didSeeOnboarding, saved: FirstRun.saved, hasPairings: pairings.hasPairings)
        facts.settingUp = isSettingUp
        // "It isn't here" asks for the other ways to connect.
        facts.troubleshoots = troubleshoots || notMine != nil
        facts.searchBlocked = scanner.searchProblem == .localNetworkOff
        let ids = Set(pcs.map(\.id))
        facts.hasPCs = !ids.isEmpty && !(notMine.map(ids.isSubset) ?? false)
        facts.foundNone = notMine != nil || scanner.foundNone || scanner.searchProblem != nil
        return facts
    }

    @ViewBuilder private func content(_ screen: ConnectScreen) -> some View {
        switch screen {
        case .welcome: WelcomeScreen(feature: $previewFeature, find: { didSeeOnboarding = true }, getApp: { getsApp = true })
        case .getApp:
            GetAppScreen(find: {
                getsApp = false
                didSeeOnboarding = true
            })
        case .looking:
            LookingScreen(getApp: isSettingUp ? { getsApp = true } : nil,
                          cable: connectionManager.cableIsIn ? useCable : nil)
        case .pcs: pcsScreen
        case .notFound:
            NotFoundScreen(notices: { cards }, getApp: { getsApp = true }, troubleshoot: { troubleshoots = true },
                           cable: connectionManager.cableIsIn ? useCable : nil)
        case .none: noneScreen
        case .blocked: troubleScreen(Trouble(.localNetworkBlocked))
        case .address: AddressScreen(entry: $address, connect: connect(to:port:), back: { typesAddress = false })
        case .cable: cableScreen
        case .pairing:
            if let model = connectionManager.pairingPrompt {
                PairingScreen(model: model, pc: connectionManager.attemptComputer,
                              submit: connectionManager.submitPairing, cancel: connectionManager.cancel)
            }
        case .returning:
            ReturningScreen(pc: connectionManager.attemptComputer, status: connectingStatus, cancel: connectionManager.cancel)
        case .connecting:
            ConnectingScreen(pc: connectionManager.attemptComputer, found: connectionManager.pcSeen,
                             answered: connectionManager.hostInfo != nil, note: slowNote, cancel: connectionManager.cancel)
        case .checking:
            CheckingScreen(pc: connectionManager.attemptComputer, lost: connectionManager.lostPC ?? LostPC(), stop: connectionManager.cancel)
        case .trouble:
            if let trouble { troubleScreen(trouble) }
        }
    }

    /// What is in the way now, if anything.
    private var trouble: Trouble? {
        let manager = connectionManager
        switch facts.obstacle {
        case .problem(let problem)?:
            if problem == .noReply(usb: false), scanner.searchProblem == .localNetworkOff {
                return Trouble(.localNetworkBlocked)
            }
            let first = manager.firstContact && scanner.hosts.isEmpty
            return Trouble(problem, help: manager.connectionHelp, pc: manager.attemptComputer,
                           known: manager.attemptPCKnown || manager.lostPC != nil, firstTry: first, wake: manager.wakeState,
                           onlyDeck: manager.sessionWantsOnlyDeck, comesBack: manager.comesBack(after: problem),
                           tryAgain: manager.needsTryAgain,
                           cable: manager.transportMode == "USB", again: manager.noPictureAgain,
                           isPrivate: !manager.attemptPrivatePCs.isEmpty)
        case .refusal?:
            return manager.versionMismatch.map { Trouble($0, pc: manager.attemptComputer) } ?? manager.connectionError.map { Trouble(message: $0, scanFailed: manager.scanFailed) }
        case nil: return nil
        }
    }

    private var connectingStatus: String {
        if let slowNote { return slowNote }
        if connectionManager.hostInfo != nil { return L("Almost there") }
        if connectionManager.transportMode == "USB" { return L("Connecting by cable") }
        // Mobile data and a VPN aren't Wi-Fi.
        return connectionManager.attemptIsAtHome ? L("Connecting over Wi-Fi") : L("Connecting to your computer")
    }

    /// The PC answered; why there is no picture yet.
    private var slowNote: String? {
        if let card = connectionManager.pcGraphicsCard { return card.short }
        return connectionManager.pictureIsSlow ? L("Your PC is still working on it.", on: connectionManager.sessionKind) : nil
    }

    // MARK: - The PCs

    /// The PCs the search lists, and the one used last if it isn't among
    /// them: Bonjour can miss it, as over a VPN.
    private var pcs: [HomePC] {
        let hosts = scanner.hosts
        let listed = hosts.map { host in
            HomePC(id: host.id, name: host.pcName, computer: computers.computer(host, among: hosts), host: host.address, port: host.port,
                   service: host.name, finding: host.finding,
                   outdated: updates.pcNeedsUpdate(PCVersions.version(address: host.address, name: host.name)),
                   lastUsed: RecentConnection.lastUsed(host, in: recents.connections, listed: hosts))
        }
        guard let last = saved.first, !listed.contains(where: { $0.name == last.name }) else { return listed }
        return [last] + listed
    }

    /// PCs used before over Wi-Fi that the search doesn't list, latest first.
    private var saved: [HomePC] {
        RecentConnection.unlisted(recents.connections, discovered: scanner.hosts).filter { !$0.isUSB }.map {
            HomePC(id: $0.id, name: $0.name ?? $0.host, computer: computers.computer($0.name ?? $0.host), host: $0.host, port: $0.port,
                   lastUsed: $0.lastUsed)
        }
    }

    private var pcsScreen: some View {
        PCsScreen(pcs: pcs, notices: { cards }, connect: connect(to:),
                  scan: { showQRScanner = true }, notHere: { notMine = Set(pcs.map(\.id)) },
                  cable: connectionManager.cableIsIn ? useCable : nil)
    }

    private var noneScreen: some View {
        NoPCScreen(saved: saved, notices: { cards }, connect: connect(to:), scan: { showQRScanner = true },
                   type: { typesAddress = true }, getApp: { getsApp = true }, cable: useCable, cableIsIn: connectionManager.cableIsIn)
    }

    private func connect(to pc: HomePC) {
        guard let host = pc.host else { return }
        if let service = pc.service {
            oldPC.connecting(service: service, address: host)
            // The next screens name it as the list did.
            if let listed = scanner.hosts.first(where: { $0.id == pc.id }) { scanner.remember(listed) }
        }
        address.host = host
        address.port = String(pc.port)
        connectionManager.connect(host: host, port: pc.port, found: pc.service != nil, name: pc.name,
                                  alternatives: scanner.hosts.first { $0.id == pc.id }?.alternatives ?? [])
    }

    private func connect(to host: String, port: UInt16) {
        typesAddress = false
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
            connectionManager.connect(host: target.host, port: target.port, token: target.token, scan: target.scan, alternatives: target.alternatives)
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
        connectionManager.useCable()
    }

    private var cableScreen: some View {
        CableScreen(status: USBStatusText.describe(connectionManager.usbStatus,
                                                   appleDevicesUnreachable: connectionManager.appleDevicesUnreachable != nil),
                    back: connectionManager.stopWaitingForCable)
    }

    // MARK: - Trouble

    private func troubleScreen(_ trouble: Trouble) -> some View {
        TroubleScreen(trouble: trouble, failedAddress: connectionManager.failedAddress, other: otherPC, connect: { pc in
            goHome()
            connect(to: pc)
        }, act: act, useCable: useCable, help: getHelp)
        .simultaneousGesture(TapGesture().onEnded { connectionManager.stopCardSearch() })
    }

    /// A PC on this Wi-Fi that is ready, other than the one in trouble.
    private var otherPC: HomePC? {
        let manager = connectionManager
        let tried = manager.debugState
        let nearby = pcs.filter { $0.service != nil && $0.host != nil && $0.name != manager.attemptPCName
            && ($0.host != tried.host || $0.port != tried.port) }
        if manager.attemptPCName != nil, manager.attemptPCKnown { return nearby.first }
        guard manager.problem == .noReply(usb: false), scanner.claims.count == 1,
              manager.connectionHelp != .visible, scanner.searchProblem == nil else { return nil }
        return nearby.first
    }

    private func getHelp() {
        connectionManager.stopCardSearch()
        help = HelpRequest(problem: trouble?.title.english, context: connectionManager.feedbackContext)
    }

    private func act(_ action: Trouble.Action) {
        connectionManager.stopCardSearch()
        switch action {
        case .wake: connectionManager.wake()
        case .enableInput: connectionManager.enableTabletInput(settings)
        case .retry: connectionManager.retry()
        case .useCable: useCable()
        // The search shows the computer, if this Wi-Fi has it.
        case .useWiFi: goHome()
        case .openSettings:
            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
        case .editAddress:
            goHome()
            typesAddress = true
        case .updateThisApp: IPadUpdate.open()
        case .pairAgain, .pair, .connect: connectionManager.pairAgain()
        case .forgetPC: forgetsPC = true
        case .forgetAll: forgetsPairings = true
        case .scan: showQRScanner = true
        }
    }

    /// Back to the PCs, without what was in the way.
    private func goHome() {
        getsApp = false
        troubleshoots = false
        connectionManager.cancel()
        connectionManager.problem = nil
        connectionManager.connectionError = nil
        search()
    }

    // MARK: - Corners

    /// No computer yet: the way back to where to get its app stays open.
    private var isSettingUp: Bool { startedNew && recents.connections.isEmpty && !pairings.hasPairings }

    private func corners(_ screen: ConnectScreen) -> some View {
        HStack {
            let toTheList = screen == .none && notMine != nil && !pcs.isEmpty
            let toTheStart = [.looking, .pcs, .notFound, .none, .blocked].contains(screen) && isSettingUp
            if screen == .trouble || screen == .getApp || toTheList || toTheStart {
                CornerButton(symbol: "chevron.backward", label: L("Back"), id: "connect.back") {
                    switch screen {
                    case .trouble: goHome()
                    case .getApp: getsApp = false
                    case .none where !toTheList && troubleshoots: troubleshoots = false
                    case _ where !toTheList:
                        troubleshoots = false
                        notMine = nil
                        scanner.stopScan()
                        didSeeOnboarding = false
                    default: notMine = nil
                    }
                }
            }
            if Distribution.isDeveloper {
                Text(verbatim: "DEV")
                    .font(.app(13, .monoMedium, relativeTo: .caption))
                    .tracking(1)
                    .foregroundStyle(Theme.onAccent)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(Color(hex: 0x54CFFF), in: RoundedRectangle(cornerRadius: 5))
                    .accessibilityLabel(Text(verbatim: "EM Dev"))
                    .accessibilityIdentifier("connect.dev")
            }
            Spacer()
            if screen == .getApp { WelcomeLanguageMenu() }
            if [.looking, .pcs, .notFound, .none, .blocked, .trouble].contains(screen) {
                CornerButton(symbol: "gearshape", label: L("Settings"), id: "settings.button") {
                    connectionManager.stopCardSearch()
                    showSettings = true
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 14)
        .besideWindowButtons(.horizontal)
        .frame(maxHeight: .infinity, alignment: .top)
    }

    // MARK: - Notices

    /// The one-time feedback ask is on screen.
    private var asksForFeedback: Bool {
        connectionManager.isIdleOnConnect && connectionManager.feedbackAsk.due(streaming: false)
    }

    /// Larger, the app's name doesn't fit across a card on an iPhone.
    private var cards: some View {
        notices.dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility2 : .accessibility5))
    }

    /// Small cards above the PCs: an update, the feedback ask or an old PC
    /// app. Never while something is happening.
    @ViewBuilder private var notices: some View {
        UpdatedLine()
        UpdateBanner()
        if asksForFeedback {
            FeedbackAskCard(send: {
                withAnimation(Motion.fade) { connectionManager.finishFeedbackAsk() }
                startFeedback()
            }, notNow: { withAnimation(Motion.fade) { connectionManager.finishFeedbackAsk() } })
                .onAppear { connectionManager.feedbackAskSeen() }
        }
        if let card = oldPC.card {
            OldPCCard(card: card, pc: scanner.hosts.first { $0.pcName == card.pc }.map { computers.computer($0, among: scanner.hosts) }
                ?? computers.computer(card.pc), close: { withAnimation(Motion.fade) { oldPC.close() } })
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
            feedback = await FeedbackRequest.make(.general, context: context)
        }
    }

    // MARK: - The star

    /// What is around the question about a star.
    private func around(_ screen: ConnectScreen) -> StarAround {
        StarAround(elsewhere: ![.pcs, .looking].contains(screen),
                   connection: !connectionManager.isIdleOnConnect || connectionManager.lostPC != nil || connectionManager.notPrivate != nil,
                   firstStart: !didSeeOnboarding,
                   update: updates.banner != nil || updates.waiting != nil,
                   news: whatsNew.page != nil || whatsNew.line != nil,
                   notice: asksForFeedback || oldPC.card != nil,
                   open: showSettings || showQRScanner || preparingFeedback || forgetsPairings || forgetsPC || help != nil || feedback != nil)
    }

    /// Two seconds after a stream was ended here, if all is quiet by then.
    /// Otherwise it waits for the next one.
    private func askForStar() async {
        guard let ended = connectionManager.streamEndedHere else { return }
        let before = touches.touches
        let left = StarAsk.wait + ended.timeIntervalSinceNow
        // This screen came back much later.
        guard left > -1 else { return }
        try? await Task.sleep(for: .seconds(max(0, left)))
        guard !Task.isCancelled, touches.touches == before, UIApplication.shared.applicationState == .active,
              connectionManager.starIsDue(around: around(facts.screen)) else { return }
        (star, starTop) = (.asks, nil)
    }

    /// The card has its place now. Without room under the page it would lie on
    /// a button: nobody saw it then, and it waits for another time.
    private func starComes(fits: Bool) {
        guard !starShows, star == .asks else { return }
        guard fits, connectionManager.asksForStar(around: around(facts.screen)) else {
            star = nil
            return
        }
        withAnimation(StarQuestion.comes) { starShows = true }
    }

    /// From wherever it is, also while it comes in.
    private func starGoes() {
        withAnimation(StarQuestion.goes) { starShows = false } completion: {
            if !starShows { star = nil }
        }
    }

    private func openRepository() {
        Haptics.play(.star)
        connectionManager.starTapped()
        withAnimation(Motion.fade) { star = .thanks }
        if let url = URL(string: Feedback.repoURL) { openURL(url) }
    }
}

/// A screen coming in rises a little; the one leaving fades.
private struct Rise: ViewModifier {
    let shown: Bool

    func body(content: Content) -> some View {
        content.opacity(shown ? 1 : 0).offset(y: shown ? 0 : 8)
    }
}

/// Who is new, and who has reached a computer.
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
        "playPCaudio", "allowUSB", "showHUD", "hidesHandle", "keepScreenAwake", "autoResumeOnForeground",
        "controlPC", "drawingMode", "commandAsControl", DeviceSettings.fingersAreTouchKey, "autoReconnect", "targetFPS", "pictureFit", "cameraForCalls",
        "preferUSB", "promotionEnabled",
        "checkForUpdates", "updateDismissedBuild", "updatePopupClosedBuild",
        DiagnosticsUpload.enabledKey, FeedbackAsk.sessionsKey, FeedbackAsk.doneKey,
        StarAsk.keptKey, StarAsk.tappedKey, StarAsk.closedKey,
    ]

    static let greetingCompletedKey = "didContinueFromHello"

    /// Only the animated introduction needs this earlier snapshot. Even a
    /// default installation of 0.3.x left an installation ID. Looking for it
    /// after startup would make a first launch look like an upgrade.
    static func hasOpenedBefore(_ previous: [String: Any]) -> Bool {
        let launchKeys: Set<String> = [
            DiagnosticsUpload.identityKey, ForegroundMarker.key, Tour.waitsKey, WhatsNew.seenKey,
            LanguageStore.defaultsKey, "hasReachedComputer", greetingCompletedKey,
        ]
        return !launchKeys.isDisjoint(with: previous.keys) || !upgradeKeys.isDisjoint(with: previous.keys)
    }

    /// A computer answered, in this version or an earlier one: one is paired
    /// or listed as used, or its address was kept. A setting changed or a
    /// search started says nothing about that.
    static func hasReachedComputer(saved: [String: Any], hasPairings: Bool) -> Bool {
        let recents = (saved["recentConnections"] as? Data).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [Any] } ?? []
        return hasPairings || !recents.isEmpty || saved["hasReachedComputer"] as? Bool == true
            || (saved["lastHost"] as? String)?.isEmpty == false
    }

    /// Whether the first frame is already past the welcome screen, so that no
    /// other screen shows before the right one. `didSee` that isn't saved is a
    /// launch argument, and stays.
    static func startsWelcomed(didSee: Bool, saved: [String: Any], hasPairings: Bool) -> Bool {
        hasReachedComputer(saved: saved, hasPairings: hasPairings) || (didSee && saved["didSeeOnboarding"] == nil)
    }

    /// A fresh install: no PC paired and none of `upgradeKeys` saved. Only
    /// such a one gets the short tour, and no news about an update.
    static func isFreshInstall(saved: [String: Any], hasPairings: Bool) -> Bool {
        !hasPairings && upgradeKeys.isDisjoint(with: saved.keys)
    }

    /// What this install has saved. Launch arguments are not in it.
    static var saved: [String: Any] {
        Bundle.main.bundleIdentifier.flatMap(UserDefaults.standard.persistentDomain(forName:)) ?? [:]
    }
}

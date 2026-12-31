import Combine
import os
import SwiftUI
import XCTest
@testable import EternalMonitor

/// The PC's screen changed from here, in whole sessions with a made-up PC.
@MainActor
final class ChangingTheScreenTests: XCTestCase {
    private typealias Controls = ScreenControls
    nonisolated private static let caps = HelloAck.hostCapScreenControls | HelloAck.hostCapKeyboard
    private var watch: AnyCancellable?
    /// What the user saw while the PC changed its mode.
    private var sawLostConnection = false

    override func setUp() async throws {
        let store = RecentConnectionStore.shared
        let saved = store.connections
        let defaults = ["recentConnections", "lastHost", "lastPort", "allowUSB", "autoReconnect", "returnToLastPC", "returnByCable",
                        "pictureFit", "controlPC", "drawingMode", "autoResumeOnForeground", "onlyDeck", "playPCaudio"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        // Start with a picture even on a simulator previously used as a
        // drawing tablet or a Deck. Tests that switch roles do so below.
        UserDefaults.standard.set(false, forKey: "onlyDeck")
        UserDefaults.standard.set(false, forKey: "drawingMode")
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        UserDefaults.standard.set("fit", forKey: "pictureFit")
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    private func until(_ description: String, seconds: Double = 15, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    private func stream(_ host: FakeUDPHost, caps: UInt16 = caps, modeChangeSeconds: Double? = nil) async throws -> ConnectionManager {
        // The app's own time for the first picture: a busy computer can stand still for five seconds.
        var timing = ConnectionManager.Timing(reconnectGraceSeconds: 0.1, reconnectBackoffSeconds: { _ in 0.05 })
        timing.screenFailureSeconds = 1
        if let modeChangeSeconds { timing.modeChangeSeconds = modeChangeSeconds }
        let manager = ConnectionManager(timing: timing, pairingStore: PairingStore(storage: MemoryPairingStorage()))
        manager.findPCs = { _ in [] }
        manager.connect(host: "127.0.0.1", port: host.port)
        try await answer(manager, host, caps: caps)
        return manager
    }

    private func answer(_ manager: ConnectionManager, _ host: FakeUDPHost, caps: UInt16 = caps) async throws {
        // The host starts video as soon as it accepts HELLO2. Waiting for
        // the app's main actor to report the ACK can starve a busy decoder
        // of its first frame for the whole connection timeout.
        let frame = caps & HelloAck.hostCapTablet == 0 ? try FakeUDPHost.keyframe() : nil
        let done = OSAllocatedUnfairLock(initialState: false)
        let session = Task.detached {
            guard host.acceptSession(hostCaps: caps, authToken: Data(repeating: 0, count: 16)) else { return false }
            if let frame { host.sendKeyframe(frame) { done.withLock { $0 } } }
            return true
        }
        defer { done.withLock { $0 = true } }
        try await until("handshake") { manager.hostInfo != nil }
        try await until("streaming") { manager.state == .connected }
        done.withLock { $0 = true }
        let accepted = await session.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
    }

    /// One PC ends its session, and the user taps another one.
    private func change(_ manager: ConnectionManager, from host: FakeUDPHost, to next: FakeUDPHost) async throws {
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        host.sendBye(.error)
        try await until("the session ended") { manager.state == .disconnected }
        manager.connect(host: "127.0.0.1", port: next.port)
        try await answer(manager, next)
    }

    private static func state(_ mode: Controls.Mode, handled: UInt32 = 0, busy: Controls.Kind? = nil, side: Controls.Side = .right,
                              fit: UInt8 = 1) -> ScreenState {
        ScreenState(handled: handled, can: 0x3E, busy: busy?.bit ?? 0, modes: 0x0E, mode: mode.rawValue, side: side.rawValue,
                    turn: 1, text: 2, fit: fit)
    }

    private func wishes(_ host: FakeUDPHost) async -> [Wish] { await Task.detached { host.wishes() }.value }

    /// A PC falls silent only for a device that says that it plays the sound,
    /// and an older PC, which doesn't know the word, never gets it.
    func testThePCHearsWhereItsSoundPlays() async throws {
        UserDefaults.standard.set(true, forKey: "playPCaudio")
        // A graphics tablet plays nothing.
        UserDefaults.standard.set(false, forKey: "drawingMode")
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        func asked() -> ScreenAsk? {
            var screen = manager.screen
            return screen.ask()
        }
        host.sendScreen(Self.state(.secondScreen), seq: 10)
        try await until("the PC's screen") { manager.screen.side == .right }
        XCTAssertNil(asked(), "nothing for an older PC")

        var now = Self.state(.secondScreen)
        (now.can, now.sound) = (now.can | Controls.Kind.sound.bit, Controls.Sound.onlyHere.rawValue)
        host.sendScreen(now, seq: 11)
        let first = await wishes(host)
        XCTAssertEqual(first, [Wish(number: 1, kind: 7, value: Controls.Sound.here.rawValue)])
        now.handled = 1
        host.sendScreen(now, seq: 12)
        try await until("read") { asked() == nil }

        manager.refreshAudioPreference(false)
        XCTAssertEqual(asked()?.wishes, [Wish(number: 2, kind: 7, value: Controls.Sound.notHere.rawValue)])
        manager.refreshAudioPreference(true)
        XCTAssertEqual(asked()?.wishes, [Wish(number: 3, kind: 7, value: Controls.Sound.here.rawValue)])
        // A call has the sound, or its output failed: the PC plays meanwhile.
        manager.hearPlayer(AudioStats(blocked: true))
        manager.hearPlayer(AudioStats(blocked: true))
        XCTAssertEqual(asked()?.wishes, [Wish(number: 4, kind: 7, value: Controls.Sound.notHere.rawValue)])
        manager.hearPlayer(AudioStats(playing: false))
        XCTAssertEqual(asked()?.wishes, [Wish(number: 5, kind: 7, value: Controls.Sound.here.rawValue)])
        // A pause in what the PC plays says nothing.
        manager.hearPlayer(AudioStats(playing: true))
        manager.hearPlayer(AudioStats(playing: false))
        XCTAssertEqual(asked()?.wishes, [Wish(number: 5, kind: 7, value: Controls.Sound.here.rawValue)])
        XCTAssertNil(manager.screenFailure)
    }

    /// From here until the picture is back, nothing may look like a lost
    /// connection.
    private func watchForALostConnection(_ manager: ConnectionManager) {
        watch = manager.objectWillChange.receive(on: DispatchQueue.main).sink { [weak self, weak manager] in
            guard let manager, manager.state != .connected || manager.signalLost else { return }
            if manager.modeOnItsWay == nil { self?.sawLostConnection = true }
        }
    }

    func testAChoiceReachesThePCAndItsAnswerComesBack() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        XCTAssertNotEqual((host.lastHello?.featureCaps ?? 0) & Hello2.featureScreenControls, 0)
        host.sendScreen(Self.state(.secondScreen), seq: 10)
        try await until("the PC's screen") { manager.screen.side == .right }
        manager.choose(.side, Controls.Side.above.rawValue)
        XCTAssertTrue(manager.screen.isChanging(.side))
        // The first one is lost: it comes again.
        let first = await wishes(host)
        XCTAssertEqual(first, [Wish(number: 1, kind: 2, value: 3)])
        let second = await wishes(host)
        XCTAssertEqual(second, first)
        host.sendScreen(Self.state(.secondScreen, handled: 1, side: .above), seq: 12)
        host.sendScreen(Self.state(.secondScreen), seq: 11)
        try await until("done") { !manager.screen.isChanging(.side) }
        XCTAssertEqual(manager.screen.side, .above)
        XCTAssertNil(manager.screenFailure)
        _ = await Task.detached { host.receivedMessages(within: 0.3) }.value
        let more = await Task.detached { host.wishes(within: 1) }.value
        XCTAssertEqual(more, [], "a wish that was read goes out no more")
    }

    /// The panel follows what each heartbeat says works, not only the start.
    func testThePanelFollowsTheHeartbeats() async throws {
        let host = FakeUDPHost()
        let without = HelloAck.hostCapMac, with = without | Self.caps
        let manager = try await stream(host, caps: without)
        defer { manager.cancel() }
        XCTAssertFalse(manager.sessionChangesScreen)
        XCTAssertTrue(manager.screen.isMac)
        host.sendHeartbeat(framesSent: 1, hostCaps: with)
        try await until("the panel") { manager.sessionChangesScreen }
        host.sendScreen(Self.state(.secondScreen), seq: 10)
        try await until("the Mac's screen") { manager.screen.side == .right }
        manager.choose(.side, Controls.Side.above.rawValue)
        let asked = await wishes(host)
        XCTAssertEqual(asked, [Wish(number: 1, kind: 2, value: 3)])

        host.sendHeartbeat(framesSent: 2, hostCaps: without)
        try await until("no panel") { !manager.sessionChangesScreen }
        XCTAssertFalse(manager.screen.isSupported)
        XCTAssertNil(manager.modeOnItsWay)
        XCTAssertEqual(manager.state, .connected)
    }

    /// The PC forgot this device while it was a graphics tablet.
    func testATabletsButtonsGoWhenThePCForgetsIt() async throws {
        let host = FakeUDPHost()
        let without = Self.caps | HelloAck.hostCapTablet
        let manager = try await stream(host, caps: without | HelloAck.hostCapDeck)
        defer { manager.cancel() }
        XCTAssertTrue(manager.sessionHasDeck)
        XCTAssertTrue(manager.deck.isConnected)
        host.sendHeartbeat(framesSent: 0, hostCaps: without)
        try await until("no buttons") { !manager.sessionHasDeck }
        XCTAssertFalse(manager.deck.isConnected)
        XCTAssertTrue(manager.sessionTabletMode)
        XCTAssertEqual(manager.state, .connected)
    }

    func testDeckConnectsWithoutInputWhileThePCIsAGraphicsTablet() async throws {
        UserDefaults.standard.set(true, forKey: "onlyDeck")
        UserDefaults.standard.set(true, forKey: "controlPC")
        let host = FakeUDPHost()
        let caps = HelloAck.hostCapTablet | HelloAck.hostCapDeck | HelloAck.hostCapDeviceSettings
        let manager = try await stream(host, caps: caps)
        defer { manager.cancel() }
        let offered = try XCTUnwrap(host.lastHello).featureCaps
        XCTAssertNotEqual(offered & Hello2.featureOnlyDeck, 0)
        XCTAssertEqual(offered & (Hello2.featureTablet | Hello2.featureWantsInput), 0)
        XCTAssertTrue(manager.showsOnlyDeck)
        XCTAssertTrue(manager.deck.isConnected)
        XCTAssertFalse(manager.sessionTabletMode)
        XCTAssertFalse(manager.sessionWantsInput)
        XCTAssertNil(manager.videoDecoder)
        let messages = await Task.detached { host.received(within: 1) }.value
        XCTAssertTrue(messages.contains(.receiverReport))
    }

    /// The full screen of buttons waits for its PC. The way back works then
    /// too, also for a try that already asked for the buttons alone.
    func testTheWayBackFromTheDeckNeedsNoPC() async throws {
        for (reason, name) in [(ByeReason.hostSleeping, "asleep"), (.error, "lost")] {
            UserDefaults.standard.set(true, forKey: "onlyDeck")
            let host = FakeUDPHost(), caps = Self.caps | HelloAck.hostCapDeck
            let timing = ConnectionManager.Timing(connectTimeoutSeconds: 5, reconnectGraceSeconds: 0.1, reconnectBackoffSeconds: { _ in 0.05 })
            let manager = ConnectionManager(timing: timing, pairingStore: PairingStore(storage: MemoryPairingStorage()))
            defer { manager.cancel() }
            manager.findPCs = { _ in [] }
            manager.connect(host: "127.0.0.1", port: host.port)
            func accept() async -> UInt16 {
                let accepted = await Task.detached { host.acceptSession(hostCaps: caps) }.value
                XCTAssertTrue(accepted, name)
                return host.lastHello?.featureCaps ?? 0
            }
            let first = await accept()
            XCTAssertNotEqual(first & Hello2.featureOnlyDeck, 0, name)
            try await until("the buttons, \(name)") { manager.showsOnlyDeck }
            manager.deck.previewPages(notReady: nil, connected: true, mac: false, answers: false)

            host.sendBye(reason)
            try await until(name) { reason == .error ? manager.state == .connecting : manager.problem == .pcAsleep }
            XCTAssertTrue(manager.showsOnlyDeck, "the buttons wait, \(name)")
            manager.beOnlyDeck(false)
            XCTAssertFalse(manager.showsOnlyDeck, name)
            XCTAssertFalse(manager.isSwitchingDeck, name)

            if reason == .error {
                let asked = await accept()
                XCTAssertNotEqual(asked & Hello2.featureOnlyDeck, 0, "this try was on its way")
            } else {
                manager.retry()
            }
            let last = await accept()
            XCTAssertEqual(last & Hello2.featureOnlyDeck, 0, "with a picture, \(name)")
            host.sendKeyframe(try FakeUDPHost.keyframe())
            try await until("the screen, \(name)") { manager.state == .connected }
            XCTAssertFalse(manager.showsOnlyDeck, name)
        }
    }

    func testAChangeThePCCouldNotMakeSaysSoForAMoment() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendScreen(Self.state(.mirror), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, Controls.Mode.secondScreen.rawValue)
        XCTAssertEqual(manager.modeOnItsWay, .secondScreen)
        _ = await wishes(host)
        host.sendScreen(Self.state(.mirror, handled: 1), seq: 11)
        try await until("the sentence") { manager.screenFailure == .init(kind: .mode, value: 1) }
        XCTAssertNil(manager.modeOnItsWay)
        XCTAssertEqual(manager.screen.mode, .mirror)
        XCTAssertEqual(manager.state, .connected)
        try await until("it goes") { manager.screenFailure == nil }
    }

    /// The change ends the session. This app goes with it, even when it
    /// doesn't reconnect by itself, and never says that the PC is gone.
    func testAChangeOfModeOverWiFiNeverLooksLikeALostConnection() async throws {
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendScreen(Self.state(.mirror), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, Controls.Mode.tablet.rawValue)
        let asked = await wishes(host)
        XCTAssertEqual(asked, [Wish(number: 1, kind: 1, value: 3)])
        watchForALostConnection(manager)
        host.sendScreen(Self.state(.mirror, handled: 1, busy: .mode), seq: 11)
        host.sendBye(.error)
        try await answer(manager, host, caps: Self.caps | HelloAck.hostCapTablet)
        XCTAssertEqual(manager.modeOnItsWay, .tablet, "until the PC says that it is so")
        host.sendScreen(Self.state(.tablet), seq: 1)
        try await until("tablet") { manager.modeOnItsWay == nil }
        XCTAssertEqual(manager.screen.mode, .tablet)
        XCTAssertNil(manager.screenFailure)
        XCTAssertFalse(sawLostConnection)
        XCTAssertNil(manager.problem)
    }

    /// The PC is in its new mode before its first picture comes. Until then
    /// the change goes on, and the page for connecting never shows.
    func testAChangeOfModeLastsUntilThePictureIsHere() async throws {
        let host = FakeUDPHost()
        let manager = try await streamAPictureAfterTheTablet(host)
        defer { manager.cancel() }
        XCTAssertEqual(manager.modeOnItsWay, .mirror)
        XCTAssertEqual(manager.state, .connecting)
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("the picture") { manager.state == .connected }
        XCTAssertNil(manager.modeOnItsWay)
        XCTAssertFalse(sawLostConnection)
        // The next session's end is no change of mode.
        host.sendBye(.hostShuttingDown)
        try await until("ended") { manager.state != .connected }
        XCTAssertNil(manager.modeOnItsWay)
    }

    /// The PC is there and has something to say about the picture: nothing
    /// covers that.
    func testAPictureThatDoesNotComeIsNotCovered() async throws {
        for refused in [false, true] {
            let host = FakeUDPHost()
            let manager = try await streamAPictureAfterTheTablet(host, slowPictureSeconds: refused ? 60 : 1)
            defer { manager.cancel() }
            if refused { host.sendHeartbeat(notice: Heartbeat.noticeUnsupportedGPU) }
            try await until("the cover ends, refused \(refused)") { manager.modeOnItsWay == nil }
            XCTAssertEqual(manager.state, .connecting)
            XCTAssertEqual(manager.pictureIsSlow, !refused)
        }
    }

    /// From the tablet to Mirror, which the PC already says is so. Its
    /// picture isn't here yet.
    private func streamAPictureAfterTheTablet(_ host: FakeUDPHost, slowPictureSeconds: Double = 60) async throws -> ConnectionManager {
        let manager = try await stream(host, caps: Self.caps | HelloAck.hostCapTablet)
        manager.timing.slowPictureSeconds = slowPictureSeconds
        host.sendScreen(Self.state(.tablet), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, Controls.Mode.mirror.rawValue)
        _ = await wishes(host)
        watchForALostConnection(manager)
        host.sendScreen(Self.state(.mirror, handled: 1, busy: .mode), seq: 11)
        host.sendBye(.error)
        let accepted = await Task.detached { host.acceptSession(hostCaps: Self.caps, authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(accepted, "the iPad never came back")
        try await until("handshake") { manager.hostInfo != nil }
        host.sendScreen(Self.state(.mirror), seq: 1)
        try await until("mirror") { manager.screen.changingTo == nil }
        return manager
    }

    /// The page for connecting looks for PCs as soon as it is there. While
    /// the mode changes it isn't, also not behind the panel.
    func testThePageForConnectingIsNotUnderAChangeOfMode() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendScreen(Self.state(.mirror), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        let window = UIWindow(frame: UIScreen.main.bounds)
        window.rootViewController = UIHostingController(rootView: ContentView().environmentObject(manager).environmentObject(AppSettings()))
        window.isHidden = false
        defer { window.isHidden = true }
        manager.choose(.mode, Controls.Mode.tablet.rawValue)
        host.sendBye(.error)
        try await until("the change goes on") { manager.state != .connected }
        try await Task.sleep(for: .seconds(0.5))
        XCTAssertEqual(manager.modeOnItsWay, .tablet)
        XCTAssertNil(manager.discoveryForHelp)
        manager.cancel()
        try await until("the page for connecting") { manager.discoveryForHelp != nil }
    }

    /// Mirror, asked for here, is done. Then someone at the PC chooses the
    /// tablet, and all this app hears of it comes with the goodbye.
    func testAChangeMadeAtThePCAndSaidWithItsGoodbyeIsFollowed() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendScreen(Self.state(.secondScreen), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, Controls.Mode.mirror.rawValue)
        _ = await wishes(host)
        host.sendScreen(Self.state(.mirror, handled: 1), seq: 11)
        try await until("mirror") { manager.screen.changingTo == nil && manager.screen.mode == .mirror }
        watchForALostConnection(manager)
        for _ in 0..<3 { host.sendScreen(Self.state(.tablet, handled: 1, busy: .mode), seq: 12) }
        for _ in 0..<3 { host.sendBye(.error) }
        try await answer(manager, host, caps: Self.caps | HelloAck.hostCapTablet)
        host.sendScreen(Self.state(.tablet), seq: 1)
        try await until("tablet") { manager.screen.changingTo == nil }
        XCTAssertEqual(manager.screen.mode, .tablet)
        XCTAssertFalse(sawLostConnection)
        XCTAssertNil(manager.problem)
    }

    /// Someone chose it at the PC, and its goodbye got lost.
    func testAChangeMadeAtThePCIsFollowedWithoutItsGoodbye() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendHeartbeat()
        host.sendScreen(Self.state(.mirror), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        host.sendScreen(Self.state(.tablet, busy: .mode), seq: 11)
        try await until("the change") { manager.screen.changingTo == .tablet }
        XCTAssertNil(manager.modeOnItsWay, "the picture still runs")
        watchForALostConnection(manager)
        try await answer(manager, host, caps: Self.caps | HelloAck.hostCapTablet)
        host.sendScreen(Self.state(.tablet), seq: 1)
        try await until("tablet") { manager.screen.changingTo == nil }
        XCTAssertFalse(sawLostConnection)
    }

    /// Streaming, with a second screen on its way: chosen here, or at the PC.
    private func streamWhileTheModeChanges(_ host: FakeUDPHost, chosenHere: Bool) async throws -> ConnectionManager {
        let manager = try await stream(host)
        host.sendScreen(Self.state(.mirror), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        if chosenHere {
            manager.choose(.mode, Controls.Mode.secondScreen.rawValue)
            _ = await wishes(host)
        }
        host.sendScreen(Self.state(.secondScreen, handled: chosenHere ? 1 : 0, busy: .mode), seq: 11)
        try await until("the change") { manager.screen.state?.busy == Controls.Kind.mode.bit }
        return manager
    }

    /// The session ends for a reason of its own in the middle of a change.
    /// What is wrong shows at once, with its buttons, and nothing over it.
    private func assertNothingCoversTheEnd(_ name: String, _ end: (ConnectionManager, FakeUDPHost) async throws -> Void) async throws {
        for reconnects in [false, true] {
            for chosenHere in [false, true] {
                UserDefaults.standard.set(reconnects, forKey: "autoReconnect")
                let what = "\(name), reconnecting \(reconnects), chosen here \(chosenHere)"
                let host = FakeUDPHost()
                let manager = try await streamWhileTheModeChanges(host, chosenHere: chosenHere)
                defer { manager.cancel() }
                var covered = false
                let watch = manager.objectWillChange.receive(on: DispatchQueue.main).sink { [weak manager] in
                    if let manager, manager.state != .connected, manager.modeOnItsWay != nil { covered = true }
                }
                try await end(manager, host)
                try await until("\(what): the session ended") { manager.state != .connected }
                XCTAssertNil(manager.modeOnItsWay, what)
                try await Task.sleep(for: .seconds(0.5))
                XCTAssertNil(manager.modeOnItsWay, what)
                XCTAssertFalse(covered, what)
                watch.cancel()
            }
        }
    }

    func testAPCThatRestartsForAnUpdateIsNotCovered() async throws {
        try await assertNothingCoversTheEnd("update") { _, host in host.sendBye(.hostShuttingDown) }
    }

    func testARestartDuringAModeChangeKeepsOnlyTheModeCover() async throws {
        enum Result: CaseIterable { case picture, timeout, goodbye, quiet, cancel }
        for result in Result.allCases {
            let host = FakeUDPHost()
            let manager = try await streamWhileTheModeChanges(host, chosenHere: true)
            let session = try XCTUnwrap(manager.hostInfo?.sessionId)
            let pulses = Task.detached {
                while !Task.isCancelled {
                    host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
                    try? await Task.sleep(for: .milliseconds(350))
                }
            }
            defer { pulses.cancel(); manager.cancel() }
            let start = ProcessInfo.processInfo.systemUptime
            host.sendFrame(Data([0, 0, 0, 1, 0x65, 0x80]), seq: 100, isKeyframe: true)
            try await until("held through the decoder deadline", seconds: 8) {
                (manager.videoDecoder?.keyframeWaitUs ?? 0) > 5_500_000 || manager.state != .connected
            }
            XCTAssertEqual(manager.state, .connected)
            XCTAssertEqual(manager.modeOnItsWay, .secondScreen)
            XCTAssertFalse(manager.holdsPicture)
            if result != .timeout { pulses.cancel(); await pulses.value }
            switch result {
            case .picture:
                host.sendScreen(Self.state(.secondScreen, handled: 1), seq: 12)
                host.sendHeartbeat()
                host.sendFrame(try FakeUDPHost.keyframe(), seq: 101, isKeyframe: true)
                try await until("new mode and picture") {
                    manager.modeOnItsWay == nil && manager.videoDecoder?.keyframeWaitUs == nil && !manager.pcRestarting
                }
                let replies = Task.detached {
                    while !Task.isCancelled {
                        host.sendHeartbeat()
                        try? await Task.sleep(for: .milliseconds(350))
                    }
                }
                defer { replies.cancel() }
                try await until("past the original deadline") { ProcessInfo.processInfo.systemUptime - start > 11 }
                XCTAssertEqual(manager.state, .connected)
                XCTAssertEqual(manager.hostInfo?.sessionId, session)
            case .goodbye, .quiet:
                if result == .goodbye { host.sendBye(.error) }
                try await until("mode handshake", seconds: 6) { manager.state != .connected }
                XCTAssertEqual(manager.modeOnItsWay, .secondScreen)
                try await answer(manager, host)
                host.sendScreen(Self.state(.secondScreen, handled: 1), seq: 13)
                try await until("finished mode") { manager.modeOnItsWay == nil }
                XCTAssertEqual(manager.state, .connected)
            case .cancel:
                manager.cancel()
                XCTAssertNil(manager.modeOnItsWay)
                XCTAssertEqual(manager.state, .disconnected)
            case .timeout:
                try await until("restart timeout", seconds: 7) { manager.state != .connected }
                XCTAssertGreaterThan(ProcessInfo.processInfo.systemUptime - start, 9.5)
                XCTAssertNil(manager.modeOnItsWay)
                XCTAssertFalse(manager.holdsPicture)
            }
        }
    }

    /// The PC goes on answering, but no picture of its can be shown.
    func testAPictureThatStallsIsNotCovered() async throws {
        try await assertNothingCoversTheEnd("stall") { manager, host in
            let answers = Task.detached {
                while !Task.isCancelled {
                    host.sendHeartbeat()
                    try? await Task.sleep(for: .milliseconds(500))
                }
            }
            defer { answers.cancel() }
            let broken = Date()
            host.sendFrame(Data([0, 0, 0, 1, 0x65, 0x80]), seq: 100, isKeyframe: true)
            try await self.until("the picture is given up") { manager.state != .connected }
            XCTAssertGreaterThan(Date().timeIntervalSince(broken), 4.5, "it ended for another reason")
        }
    }

    /// The iPad is locked and opened again, with resuming on and off.
    func testALockedIPadComesBackWithoutTheCover() async throws {
        for resumes in [false, true] {
            UserDefaults.standard.set(resumes, forKey: "autoResumeOnForeground")
            try await assertNothingCoversTheEnd("lock, resuming \(resumes)") { manager, _ in
                manager.handleAppBackgrounded()
                manager.handleAppForegrounded()
            }
        }
    }

    /// The PC says that it changes and never comes back. Looking for it goes
    /// on where the user wants that, but not under the cover.
    func testAPCThatNeverComesBackIsNotCoveredForLong() async throws {
        for reconnects in [false, true] {
            UserDefaults.standard.set(reconnects, forKey: "autoReconnect")
            let host = FakeUDPHost()
            let manager = try await stream(host, modeChangeSeconds: 2)
            defer { manager.cancel() }
            host.sendScreen(Self.state(.mirror), seq: 10)
            try await until("the PC's screen") { manager.screen.isSupported }
            manager.choose(.mode, Controls.Mode.tablet.rawValue)
            host.sendBye(.error)
            try await until("the session ended") { manager.state != .connected }
            XCTAssertEqual(manager.modeOnItsWay, .tablet, "the change itself")
            let gone = Date()
            try await until("the cover ends") { manager.modeOnItsWay == nil }
            XCTAssertLessThan(Date().timeIntervalSince(gone), 5)
            try await Task.sleep(for: .seconds(1))
            XCTAssertNil(manager.modeOnItsWay)
        }
    }

    /// What one PC never read isn't asked of the next one.
    func testAnUnreadChoiceStaysWithItsPC() async throws {
        let desk = FakeUDPHost(), attic = FakeUDPHost()
        let manager = try await stream(desk)
        defer { manager.cancel() }
        desk.sendScreen(Self.state(.secondScreen), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.text, 3)
        try await change(manager, from: desk, to: attic)
        attic.sendScreen(Self.state(.secondScreen), seq: 1)
        try await until("the other PC's screen") { manager.screen.hasHeard }
        let asked = await Task.detached { attic.wishes(within: 1) }.value
        XCTAssertEqual(asked, [])
    }

    /// Stop on the PC wins over a change that was on its way.
    func testStopOnThePCEndsAChange() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendScreen(Self.state(.mirror), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, Controls.Mode.tablet.rawValue)
        _ = await wishes(host)
        host.sendBye(.hostDisconnected)
        try await until("ended") { manager.state == .disconnected }
        XCTAssertNil(manager.modeOnItsWay)
        XCTAssertEqual(manager.problem, .pcEndedSession)
        let tried = await Task.detached { host.helloAttempts(within: 1) }.value
        XCTAssertEqual(tried, 0)
    }

    /// Disconnect in the middle of a change: nothing comes back later.
    func testDisconnectEndsAChange() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        host.sendScreen(Self.state(.mirror), seq: 10)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, Controls.Mode.tablet.rawValue)
        host.sendBye(.error)
        try await until("the change goes on") { manager.state != .connected }
        manager.cancel()
        XCTAssertNil(manager.modeOnItsWay)
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertNil(manager.problem)
    }

    /// A PC without these messages hears none of them, and its goodbyes and
    /// silences are what they were.
    func testAnOlderPCIsAskedNothing() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host, caps: HelloAck.hostCapKeyboard)
        defer { manager.cancel() }
        host.sendScreen(Self.state(.mirror), seq: 10)
        manager.choose(.mode, Controls.Mode.tablet.rawValue)
        let asked = await Task.detached { host.wishes(within: 1) }.value
        XCTAssertEqual(asked, [])
        XCTAssertFalse(manager.screen.isSupported)
        XCTAssertNil(manager.modeOnItsWay)
        let settings = AppSettings()
        manager.showPicture(.fill, settings)
        XCTAssertEqual(settings.pictureFit, .fill, "this iPad does it by itself")
    }

    /// The switch in the controls and the one in Settings change one choice,
    /// and it counts at once.
    func testTheScreenStaysOnAsChosenInTheControls() async throws {
        let awake = UserDefaults.standard.object(forKey: "keepScreenAwake")
        addTeardownBlock { @MainActor in UserDefaults.standard.set(awake, forKey: "keepScreenAwake") }
        UserDefaults.standard.set(true, forKey: "keepScreenAwake")
        let manager = try await stream(FakeUDPHost())
        defer { manager.cancel() }
        let settings = AppSettings()
        let window = controls(manager, settings)
        defer { window.isHidden = true }
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled)
        for on in [false, true, false] {
            settings.keepScreenAwake = on
            try await until("the screen \(on ? "stays on" : "may turn off")") { UIApplication.shared.isIdleTimerDisabled == on }
        }
    }

    /// Get help can come up on a screen before the picture, and is still
    /// there when the picture comes back.
    func testNothingOverThePictureSharesItsKeys() {
        let model = StreamControlsModel()
        let context = ConnectionManager().feedbackContext
        XCTAssertFalse(model.takesInput)
        model.help = HelpRequest(problem: nil, context: context)
        XCTAssertTrue(model.takesInput)
        model.reset()
        XCTAssertTrue(model.takesInput, "it stays when the session ends")
        model.help = nil
        model.feedback = FeedbackRequest(kind: .general, context: context, route: .copy, attachment: nil)
        XCTAssertTrue(model.takesInput)
        model.feedback = nil
        XCTAssertFalse(model.takesInput)
    }

    private func controls(_ manager: ConnectionManager, _ settings: AppSettings) -> UIWindow {
        let window = UIWindow(frame: UIScreen.main.bounds)
        window.rootViewController = UIHostingController(rootView: StreamControls().environmentObject(manager)
            .environmentObject(settings).environmentObject(StreamControlsModel()))
        window.isHidden = false
        return window
    }

    /// Chosen in an earlier version, which had it in Settings, or with another
    /// PC: that is newer than what this PC kept.
    func testThisDevicesFillCountsWithEveryPC() async throws {
        UserDefaults.standard.set("fill", forKey: "pictureFit")
        let desk = FakeUDPHost(), attic = FakeUDPHost()
        let manager = try await stream(desk)
        defer { manager.cancel() }
        let settings = AppSettings()
        let window = controls(manager, settings)
        defer { window.isHidden = true }
        for (host, mode) in [(desk, Controls.Mode.mirror), (attic, .secondScreen)] {
            if host === attic { try await change(manager, from: desk, to: attic) }
            host.sendScreen(Self.state(mode, fit: 1), seq: 10)
            let asked = await wishes(host)
            XCTAssertEqual(asked, [Wish(number: 1, kind: 5, value: 2)])
            host.sendScreen(Self.state(mode, handled: 1, fit: 2), seq: 11)
            try await until("kept") { !manager.screen.isChanging(.fit) }
            XCTAssertEqual(settings.pictureFit, .fill)
        }
        // The other way round: chosen at the PC meanwhile, that is newer.
        attic.sendScreen(Self.state(.secondScreen, handled: 1, fit: 1), seq: 12)
        try await until("changed at the PC") { settings.pictureFit == .fit }
    }

    /// The PC keeps Fit or Fill. Before anyone chose there, it gets this
    /// device's own choice, once.
    func testThePCLearnsThisDevicesOwnFill() async throws {
        UserDefaults.standard.set("fill", forKey: "pictureFit")
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendScreen(Self.state(.mirror, fit: 0), seq: 10)
        let asked = await wishes(host)
        XCTAssertEqual(asked, [Wish(number: 1, kind: 5, value: 2)])
        host.sendScreen(Self.state(.mirror, handled: 1, fit: 2), seq: 11)
        try await until("kept") { !manager.screen.isChanging(.fit) }
        // Someone at the PC chose the whole picture: that is what counts now.
        host.sendScreen(Self.state(.mirror, handled: 1, fit: 1), seq: 12)
        try await until("changed at the PC") { manager.screen.fit == .wholePicture }
        _ = await Task.detached { host.receivedMessages(within: 0.3) }.value
        let more = await Task.detached { host.wishes(within: 1) }.value
        XCTAssertEqual(more, [])
    }
}

/// Pairings kept in memory.
private final class MemoryPairingStorage: PairingStorage {
    var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

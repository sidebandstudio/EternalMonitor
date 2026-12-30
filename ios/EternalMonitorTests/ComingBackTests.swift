import Combine
import XCTest
@testable import EternalMonitor

/// A PC that was in use and went away, and the app opened again.
@MainActor
final class ComingBackTests: XCTestCase {
    nonisolated private static let token = Data(17...32)
    private let browser = FakePCBrowser()
    private var lost: [LostPC?] = []
    private var watch: AnyCancellable?
    private var pairings: PairingStore?

    override func setUp() async throws {
        let store = RecentConnectionStore.shared
        let saved = store.connections
        let defaults = ["recentConnections", "lastHost", "lastPort", "allowUSB", "autoReconnect", "autoResumeOnForeground", "returnToLastPC",
                        "returnByCable", "provenPCs", "privatePCNames", "allowedPCs", "privateConnection"]
            .map { ($0, UserDefaults.standard.object(forKey: $0)) }
        // No cable listener in these tests.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        UserDefaults.standard.set(true, forKey: "autoResumeOnForeground")
        UserDefaults.standard.set(false, forKey: "returnByCable")
        UserDefaults.standard.set(false, forKey: "privateConnection")
        ProvenPCs.forgetAll()
        KnownPCs.forgetAll()
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    private func until(_ description: String, seconds: Double = 20, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    /// The PC's first picture, sent again until it shows, as a PC does when it
    /// is asked: on a slow computer its parts can arrive too far apart.
    private func shows(_ description: String, _ manager: ConnectionManager, _ host: FakeUDPHost) async throws {
        let frame = try FakeUDPHost.keyframe(), deadline = Date().addingTimeInterval(20)
        var seq: UInt32 = 0
        while manager.state != .connected, Date() < deadline {
            seq += 1
            host.sendFrame(frame, seq: seq, isKeyframe: true)
            let next = Date().addingTimeInterval(0.5)
            while manager.state != .connected, Date() < next { try await Task.sleep(nanoseconds: 10_000_000) }
        }
        XCTAssertEqual(manager.state, .connected, description)
    }

    /// For a PC at `host`, saved as "Test PC" and, unless `paired` is false,
    /// paired. Loopback counts as a home network here.
    private func manager(for host: FakeUDPHost, paired: Bool = true, backoff: Double = 0.05, connect: Double = 2,
                         link: @escaping (UInt16) -> any MediaLink = { UDPReceiver(port: $0) }) throws -> ConnectionManager {
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "127.0.0.1", port: host.port, lastUsed: .now, isUSB: false, name: "Test PC", found: false),
        ]
        let pairings = PairingStore(storage: MemoryPairingStorage())
        self.pairings = pairings
        if paired {
            try pairings.save(token: Self.token, hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: host.port))
        }
        var timing = ConnectionManager.Timing(connectTimeoutSeconds: connect, reconnectGraceSeconds: 0.1,
                                              reconnectBackoffSeconds: { _ in backoff }, pcReturnDebounceSeconds: 0.1,
                                              pcReturnProbeSeconds: 0.5)
        timing.reconnectAskSeconds = 0.2
        timing.pcGoingDownSeconds = 1
        // Longer than the 3 s the PC is taken to be there without a heartbeat.
        timing.slowPictureSeconds = 3.2
        let manager = ConnectionManager(timing: timing, udpReceiver: link, pairingStore: pairings)
        onNetwork(manager)
        manager.homeAddress = { _ in true }
        manager.findPCs = { _ in [] }
        manager.makePCBrowser = { [browser] in browser }
        watch = manager.$lostPC.sink { [weak self] in self?.lost.append($0) }
        return manager
    }

    /// This iPad's own address, on the PC's network or on another one.
    private func onNetwork(_ manager: ConnectionManager, address: String = "127.0.0.1", netmask: String = "255.0.0.0") {
        let route = MovedPC.Route(interface: "en0", direct: true, address: address, netmask: netmask)
        manager.localRoute = { _, _ in route }
        manager.logPath = { _, _ in MovedPC.Path(kind: "wifi", route: route) }
    }

    /// Streams from `host`. With `proves`, the PC shows it holds the pairing
    /// when the iPad asks in the session, as a PC on this version does. One
    /// that did before isn't asked again.
    private func stream(_ manager: ConnectionManager, _ host: FakeUDPHost, proves: Bool = true) async throws {
        let known = ProvenPCs.contains(PairingStore.address(host: "127.0.0.1", port: host.port), pairing: Self.token)
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("handshake") { manager.hostInfo != nil }
        try await shows("streaming", manager, host)
        if proves && !known {
            let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
            XCTAssertTrue(asked, "the iPad never asked the PC to prove its pairing")
        }
        // Only what comes after this counts.
        _ = await Task.detached { host.received(within: 0.5) }.value
    }

    private func streamsAgain(_ manager: ConnectionManager, _ host: FakeUDPHost) async throws {
        let accepted = await Task.detached { host.acceptSession(authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(accepted, "the iPad never tried the PC again")
        try await until("handshake") { manager.hostInfo != nil }
        try await shows("streaming again", manager, host)
    }

    // MARK: - Reconnecting to the same PC

    /// Another PC took the address while this one was away. It can't prove
    /// the pairing, so it gets no session and never sees the pairing.
    func testAnotherPCAtTheAddressGetsNoSession() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.hostShuttingDown)
        let received = await Task.detached { host.received(within: 4) }.value
        XCTAssertTrue(received.contains(.identify), "\(received)")
        XCTAssertFalse(received.contains(.hello2), "\(received)")
    }

    /// The question goes out during the pause before the attempt, so it
    /// adds nothing to a normal reconnect.
    func testThePCIsAskedDuringThePauseBeforeTheAttempt() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, backoff: 30)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.hostShuttingDown)
        let received = await Task.detached { host.received(within: 2) }.value
        XCTAssertTrue(received.contains(.identify), "\(received)")
        XCTAssertFalse(received.contains(.hello2), "the pause isn't over")
    }

    func testAProvenPCDoesNotWaitOutTheBackoff() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, backoff: 30)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        try await until("connecting as soon as the PC answers", seconds: 4) { manager.state == .connecting }
    }

    func testSixBusyRepliesLeaveRoomBetweenHandshakes() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, backoff: 0.8, connect: 0.55)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        var previous: TimeInterval?
        for _ in 0..<6 {
            let accepted = await Task.detached {
                host.answerIdentify(token: Self.token) && host.acceptSession(status: .busy)
            }.value
            guard accepted else { return XCTFail("Missing retry") }
            let now = ProcessInfo.processInfo.systemUptime
            if let previous { XCTAssertGreaterThanOrEqual(now - previous, 1.25) }
            previous = now
        }
        try await until("cycle ended", seconds: 5) { manager.reconnectAttempt == 0 }
        XCTAssertEqual(manager.problem, .pcBusy)
    }

    func testSleepWatchRespectsTheGracePeriodExpiryAndCancel() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        manager.timing.pcReturnLimitSeconds = 3.5
        try await stream(manager, host)
        host.sendBye(.hostSleeping)
        try await until("watch") { manager.watchingForPC }
        let quiet = await Task.detached { host.received(within: 0.5) }.value
        XCTAssertFalse(quiet.contains(.identify))
        XCTAssertFalse(quiet.contains(.hello2))
        try await until("watch expires", seconds: 6) { !manager.watchingForPC }
        let probes = await Task.detached { host.received(within: 0.3) }.value
        XCTAssertTrue(probes.contains(.identify))
        XCTAssertFalse(probes.contains(.hello2))
        let expired = await Task.detached { host.received(within: 1) }.value
        XCTAssertFalse(expired.contains(.identify))
        manager.handleAppBackgrounded()
        manager.handleAppForegrounded()
        try await until("new watch") { manager.watchingForPC }
        manager.cancel()
        let later = await Task.detached { host.received(within: 1.5) }.value
        XCTAssertFalse(later.contains(.identify))
        XCTAssertFalse(later.contains(.hello2))
    }

    /// The PC comes back in the middle of an attempt's time.
    func testAPCThatComesBackLateIsConnected() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.hostShuttingDown)
        _ = await Task.detached { host.received(within: 1.5) }.value
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        try await streamsAgain(manager, host)
        XCTAssertNil(manager.problem)
        XCTAssertNil(manager.lostPC)
    }

    func testTheLastWiFiPictureWaitsOnlyForTheSamePairing() async throws {
        for other in [false, true] {
            let host = FakeUDPHost()
            let manager = try manager(for: host, connect: 5)
            defer { manager.cancel() }
            // Older PCs can accept their pairing without echoing it.
            try await stream(manager, host, proves: false)
            if other {
                host.sendBye(.error)
            } else {
                try await until("lost signal") { manager.signalLost }
                XCTAssertTrue(manager.showsPictureWait)
                XCTAssertFalse(manager.sessionHasControl)
            }
            try await until("automatic Wi-Fi retry") { manager.reconnectAttempt > 0 && manager.state == .connecting }
            XCTAssertTrue(manager.holdsPicture)
            XCTAssertFalse(manager.sessionHasControl)
            let accepted = await Task.detached { host.acceptSession(authToken: other ? Data(33...48) : Data(count: 16)) }.value
            XCTAssertTrue(accepted)
            try await until("return answered") { manager.hostInfo != nil || manager.state == .disconnected }
            if other {
                XCTAssertNil(manager.hostInfo)
                XCTAssertEqual(manager.state, .disconnected)
            } else {
                XCTAssertTrue(manager.holdsPicture)
                try await shows("picture again", manager, host)
            }
            XCTAssertFalse(manager.holdsPicture)
            XCTAssertEqual(try pairings?.token(address: PairingStore.address(host: "127.0.0.1", port: host.port)), Self.token)
        }
    }

    /// An older PC that was reset during a break asks for its code again, and
    /// the picture that follows comes with a new pairing.
    func testAnOlderPCThatForgotUsAsksForItsCodeAndStreams() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host, proves: false)
        host.sendBye(.error)
        let refused = await Task.detached { host.acceptSession(status: .unauthorized, authToken: Data(count: 16)) }.value
        XCTAssertTrue(refused)
        try await until("the code screen") { manager.pairingPrompt != nil || manager.state == .disconnected }
        XCTAssertFalse(manager.holdsPicture, "nothing covers the code screen")
        try XCTUnwrap(manager.pairingPrompt).enter("123456")
        manager.submitPairing()
        let accepted = await Task.detached { host.acceptSession(authToken: Data(33...48)) }.value
        XCTAssertTrue(accepted)
        try await until("paired again") { manager.hostInfo != nil }
        try await shows("picture after the code", manager, host)
    }

    /// A PC that never proved a pairing (an older version, or not paired) is
    /// dialled as before.
    func testAPCThatCantProveItselfIsDialledAsBefore() async throws {
        for paired in [true, false] {
            let host = FakeUDPHost()
            let manager = try manager(for: host, paired: paired)
            defer { manager.cancel() }
            try await stream(manager, host, proves: false)
            host.sendBye(.hostShuttingDown)
            try await streamsAgain(manager, host)
        }
    }

    // MARK: - Why the PC went away

    /// Nothing is said before it is known; then what this iPad found out.
    func testAPCOnAnotherNetworkIsNamedAsTheReason() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        onNetwork(manager, address: "192.0.2.23", netmask: "255.255.255.0")
        host.sendBye(.error)
        try await until("other network") { manager.lostPC?.reason == .otherNetwork }
        XCTAssertEqual(lost.compactMap { $0 }.first?.reason, nil, "a reason before any check")
        // Back on the PC's network, that is no longer the reason.
        onNetwork(manager)
        try await until("back on its network") { manager.lostPC?.reason != .otherNetwork }
        onNetwork(manager, address: "192.0.2.23", netmask: "255.255.255.0")
        try await until("gave up", seconds: 60) { manager.problem == .otherNetwork }
        XCTAssertNil(manager.lostPC)
    }

    func testAnIPadWithoutANetworkSaysSo() async throws {
        let host = FakeUDPHost()
        var offline = false
        let manager = try manager(for: host, link: { port -> any MediaLink in
            if offline { return OfflineLink() }
            return UDPReceiver(port: port)
        })
        defer { manager.cancel() }
        try await stream(manager, host)
        offline = true
        host.sendBye(.error)
        try await until("no network") { manager.lostPC?.reason == .wifiOff }
        XCTAssertEqual(manager.lostPC?.onNetwork, false)
    }

    func testAPCThatDoesNotAnswerWhereItWasIsSilent() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        try await until("silent") { manager.lostPC?.reason == .lost(.pcStoppedResponding) }
        XCTAssertEqual(manager.lostPC?.onNetwork, true)
    }

    /// Cancel at any moment ends all of it.
    func testCancelWhileFindingOutWhyLeavesNothingBehind() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        try await stream(manager, host)
        host.sendBye(.error)
        try await until("looking") { manager.lostPC != nil }
        manager.cancel()
        _ = await Task.detached { host.received(within: 0.5) }.value
        let received = await Task.detached { host.received(within: 1.5) }.value
        XCTAssertEqual(received, [])
        XCTAssertNil(manager.lostPC)
        XCTAssertNil(manager.problem)
        XCTAssertEqual(manager.state, .disconnected)
    }

    // MARK: - What the PC answers after a drop

    /// Whatever the PC says about itself is on screen at once, also over an
    /// older guess, and nothing is said to be checked any more.
    func testWhatThePCAnswersIsShown() async throws {
        let answers: [(HelloStatus, String, ConnectFacts.Obstacle)] = [
            (.failed, "encoder", .problem(.pcNotStreaming(.failed("encoder")))),
            (.stopped, "", .problem(.pcNotStreaming(.stopped))),
            (.restarting, "", .problem(.pcNotStreaming(.restarting))),
            (.busy, "", .problem(.pcBusy)),
            (.versionUnsupported, "", .refusal),
            (.tabletNeedsInput, "", .problem(.tabletNeedsInput)),
        ]
        for (status, reason, obstacle) in answers {
            for silentFirst in [false, true] {
                let name = "\(status), silent first \(silentFirst)"
                let host = FakeUDPHost()
                let manager = try manager(for: host)
                defer { manager.cancel() }
                try await stream(manager, host)
                host.sendBye(.error)
                if silentFirst {
                    try await until("silent") { manager.lostPC?.reason == .lost(.pcStoppedResponding) }
                    _ = await Task.detached { host.received(within: 0.3) }.value
                }
                let answered = await Task.detached {
                    host.answerIdentify(token: Self.token) && host.acceptSession(status: status, reason: reason)
                }.value
                XCTAssertTrue(answered, name)
                try await until(name, seconds: 2) {
                    ConnectFacts(manager).obstacle == obstacle && ConnectFacts(manager).screen == .trouble
                }
            }
        }
    }

    /// The PC's pairings were reset: it answers and can't show the old one.
    func testAPCWhosePairingWasResetAsksForACodeWithinSeconds() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        try await asksForACodeWithoutThePairing(manager, host)
    }

    /// The PC shows it is the same one, and takes sealed connections only by
    /// now.
    func testAPCThatTakesOnlySealedConnectionsNowAsksForItsCode() async throws {
        UserDefaults.standard.set(true, forKey: "privateConnection")
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        let refused = await Task.detached {
            host.answerIdentify(token: Self.token) && host.acceptSession(status: .versionUnsupported, acceptedVersion: 3) && host.answerWho()
        }.value
        XCTAssertTrue(refused, "the iPad never asked the PC for a session")
        try await until("the code screen", seconds: 3) { ConnectFacts(manager).screen == .pairing }
        XCTAssertEqual(try pairings?.token(address: PairingStore.address(host: "127.0.0.1", port: host.port)), Self.token,
                       "the saved pairing stays until a code replaces it")
    }

    /// A PC that lets anyone in gives the picture back without a code.
    func testAResetPCThatWantsNoCodeStreamsAgain() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        let asked = await Task.detached { host.answerIdentify(token: Data(33...48)) }.value
        XCTAssertTrue(asked)
        try await streamsAgain(manager, host)
        XCTAssertEqual(host.lastAuthToken.contains { $0 != 0 }, false, "the saved pairing went out")
    }

    /// Nothing says that this iPad connects by itself when it won't.
    func testAPCThatCantShowItselfIsPromisedNothing() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, connect: 0.3)
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port)
        try await until("silent") { manager.problem == .noReply(usb: false) }
        XCTAssertFalse(manager.comesBack(after: .noReply(usb: false)))
        ProvenPCs.remember(PairingStore.address(host: "127.0.0.1", port: host.port), pairing: Self.token)
        manager.retry()
        try await until("silent again") { manager.state == .disconnected && manager.problem == .noReply(usb: false) }
        XCTAssertTrue(manager.comesBack(after: .noReply(usb: false)))
    }

    /// Mobile data doesn't reach a PC at home.
    func testMobileDataIsNotTheHomeNetwork() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        manager.logPath = { _, _ in
            MovedPC.Path(kind: "cellular", route: .init(interface: "pdp_ip0", direct: false, address: "192.0.2.9", netmask: "255.255.255.255"))
        }
        host.sendBye(.error)
        try await until("no Wi-Fi") { manager.lostPC?.reason == .wifiOff }
        XCTAssertEqual(manager.lostPC?.onNetwork, false)
    }

    /// Try again starts over, also while an attempt runs.
    func testTryAgainDuringAnAttemptStartsAnother() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        let waiting = await Task.detached { host.answerIdentify(token: Self.token) && host.acceptSession(status: .stopped) }.value
        XCTAssertTrue(waiting)
        try await until("stopped") { manager.problem == .pcNotStreaming(.stopped) && manager.state == .connecting }
        let first = host.lastNonce
        manager.retry()
        XCTAssertEqual(manager.state, .connecting)
        try await streamsAgain(manager, host)
        XCTAssertNotEqual(host.lastNonce, first)
    }

    // MARK: - The key in the QR code

    /// It pairs once and then runs out: what is saved, and what the PC is
    /// asked to show later, is the pairing from its answer. A lost answer
    /// changes nothing, and Try again sends the scanned key again.
    func testTheScannedKeyIsUsedOnlyUntilThePCAnswers() async throws {
        let scanned = Data(65...80), lasting = Data(81...96)
        let host = FakeUDPHost()
        let address = PairingStore.address(host: "127.0.0.1", port: host.port)
        let manager = try manager(for: host, connect: 1)
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port, token: scanned)
        try await until("no answer") { manager.state == .disconnected }
        XCTAssertEqual(try pairings?.token(address: address), Self.token)
        XCTAssertTrue(manager.attemptPCKnown, "a scanned address isn't mistyped")
        let first = await Task.detached { host.receivedMessages(within: 0.5) }.value
        guard case .hello2(let hello)? = first.first else { return XCTFail("no HELLO2: \(first)") }
        XCTAssertEqual(hello.authToken, scanned)

        manager.retry()
        let accepted = await Task.detached { host.acceptSession(authToken: lasting) }.value
        XCTAssertTrue(accepted)
        XCTAssertEqual(host.lastAuthToken, scanned)
        try await until("paired") { manager.hostInfo != nil }
        XCTAssertEqual(try pairings?.token(address: address), lasting)
        try await shows("streaming", manager, host)
        let asked = await Task.detached { host.answerIdentify(token: lasting) }.value
        XCTAssertTrue(asked)
        try await until("the lasting pairing is proved") { ProvenPCs.contains(address, pairing: lasting) }
        manager.cancel()
        manager.connect(host: "127.0.0.1", port: host.port)
        let again = await Task.detached { host.acceptSession(authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(again)
        XCTAssertEqual(host.lastAuthToken, lasting)
    }

    /// An older PC's QR code has its lasting key, which it doesn't send
    /// again in the answer.
    func testAnOlderPCsScannedKeyIsSavedOnceItAnswers() async throws {
        let scanned = Data(65...80)
        let host = FakeUDPHost()
        let manager = try manager(for: host, paired: false)
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port, token: scanned)
        let accepted = await Task.detached { host.acceptSession(authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(accepted)
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertEqual(try pairings?.token(address: PairingStore.address(host: "127.0.0.1", port: host.port)), scanned)
    }

    // MARK: - After the attempts ran out

    func testAPCThatShowsUpAfterReconnectingGaveUpIsConnected() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, connect: 1)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.error)
        try await until("gave up", seconds: 60) { manager.problem == .reconnectFailed }
        XCTAssertTrue(manager.watchingForPC)
        _ = await Task.detached { host.received(within: 0.5) }.value
        browser.list([DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: host.port)])
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        try await streamsAgain(manager, host)
    }

    /// The PC waited for someone to allow its update, longer than the
    /// attempts lasted.
    func testAPCThatFinishesItsUpdateLateIsConnected() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, connect: 1)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.hostShuttingDown)
        try await until("gave up", seconds: 60) { manager.problem == .pcUpdating(.notBack) }
        XCTAssertTrue(manager.watchingForPC)
        XCTAssertTrue(manager.comesBack(after: .pcUpdating(.notBack)))
        _ = await Task.detached { host.received(within: 0.5) }.value
        browser.list([DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: host.port)])
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        try await streamsAgain(manager, host)
    }

    func testAWakingPCDoesNotHaveToBeListedAgain() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        try await stream(manager, host)
        host.sendBye(.hostSleeping)
        try await until("waiting") { manager.watchingForPC }
        let asked = await Task.detached { host.received(within: 3) }.value
        XCTAssertTrue(asked.contains(.identify))
        XCTAssertFalse(asked.contains(.hello2))
        XCTAssertEqual(manager.problem, .pcAsleep)
    }

    /// Its listing lingers while it goes to sleep, so it isn't asked right
    /// away. It is once it wakes.
    func testAPCThatWentToSleepIsConnectedWhenItWakes() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host)
        defer { manager.cancel() }
        browser.current = [DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: host.port)]
        try await stream(manager, host)
        host.sendBye(.hostSleeping)
        try await until("asleep") { manager.problem == .pcAsleep }
        XCTAssertTrue(manager.watchingForPC)
        // Reports from before its goodbye can still arrive on a slow computer.
        let early = await Task.detached { host.received(within: 0.6) }.value
        XCTAssertEqual(early.filter { $0 != .bye && $0 != .receiverReport }, [], "asked while it was still going to sleep")
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        try await streamsAgain(manager, host)
    }

    // MARK: - Opening the app again

    private func reopened(_ host: FakeUDPHost, connect: Double = 2) throws -> ConnectionManager {
        let manager = try manager(for: host, connect: connect)
        manager.returnToLastPC()
        return manager
    }

    func testOpeningTheAppAgainConnectsToTheLastPC() async throws {
        let host = FakeUDPHost()
        // The app closes in the middle of a session: nothing ended it.
        let before = try manager(for: host)
        try await stream(before, host)
        let manager = try reopened(host)
        defer { manager.cancel(); before.cancel() }
        XCTAssertEqual(manager.state, .connecting)
        XCTAssertTrue(manager.isReturning)
        XCTAssertEqual(manager.attemptPCName, "Test PC")
        XCTAssertEqual(ConnectFacts(manager).screen, .returning)
        // Another PC may have the address by now: this one is asked first.
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        XCTAssertFalse(host.helloBeforeIdentify, "the pairing went out before the question")
        try await streamsAgain(manager, host)
        XCTAssertFalse(manager.isReturning)
    }

    /// Another PC at the address, or this one with its pairings reset: it is
    /// asked for a session without the saved pairing. If it wants a code,
    /// the code screen comes, and the pairing of the PC that was there stays.
    func testOpeningTheAppAgainNeverHandsThePairingToAnotherPC() async throws {
        let host = FakeUDPHost()
        let before = try manager(for: host)
        try await stream(before, host)
        let manager = try reopened(host)
        defer { manager.cancel(); before.cancel() }
        try await asksForACodeWithoutThePairing(manager, host)
        // The code is for the PC that asks: a new pairing replaces the old.
        manager.pairingPrompt?.enter("123456")
        manager.submitPairing()
        let accepted = await Task.detached { host.acceptSession(hostName: "Other PC") }.value
        XCTAssertTrue(accepted)
        try await until("paired again") { manager.hostInfo != nil }
    }

    /// Answers the question with another pairing, then the attempt with "a
    /// code, please".
    private func asksForACodeWithoutThePairing(_ manager: ConnectionManager, _ host: FakeUDPHost) async throws {
        let refused = await Task.detached {
            host.answerIdentify(token: Data(33...48)) && host.acceptSession(status: .unauthorized)
        }.value
        XCTAssertTrue(refused, "the iPad never asked the PC for a session")
        XCTAssertEqual(host.lastAuthToken.contains { $0 != 0 }, false, "the saved pairing went out")
        try await until("the code screen", seconds: 3) { ConnectFacts(manager).screen == .pairing }
        XCTAssertEqual(try pairings?.token(address: PairingStore.address(host: "127.0.0.1", port: host.port)), Self.token,
                       "the saved pairing stays until a code replaces it")
    }

    func testAPCThatIsSilentWhenTheAppOpensIsWaitedFor() async throws {
        let host = FakeUDPHost()
        let before = try manager(for: host)
        try await stream(before, host)
        let manager = try reopened(host)
        defer { manager.cancel(); before.cancel() }
        try await until("silent") { manager.problem == .noReply(usb: false) }
        XCTAssertFalse(host.helloBeforeIdentify)
        XCTAssertTrue(manager.comesBack(after: .noReply(usb: false)))
        // Off Bonjour's list nothing asks it, so Try again stays until then.
        XCTAssertTrue(manager.needsTryAgain)
        // The questions so far were asked in vain.
        _ = await Task.detached { host.received(within: 0.5) }.value
        browser.list([DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: host.port)])
        XCTAssertFalse(manager.needsTryAgain)
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        try await streamsAgain(manager, host)
    }

    /// One that never showed its pairing (an older version) is dialled as
    /// before, after one short question.
    func testOpeningTheAppAgainDialsAnOlderPC() async throws {
        let host = FakeUDPHost()
        let before = try manager(for: host)
        try await stream(before, host, proves: false)
        let manager = try reopened(host)
        defer { manager.cancel(); before.cancel() }
        let started = Date()
        try await streamsAgain(manager, host)
        XCTAssertLessThan(Date().timeIntervalSince(started), 5)
        XCTAssertEqual(host.lastAuthToken, Self.token)
    }

    /// The cable was used last: no Wi-Fi PC is dialled, whichever was there
    /// before.
    func testOpeningTheAppAgainAfterACableSessionWaitsForTheCable() async throws {
        let host = FakeUDPHost()
        UserDefaults.standard.set(true, forKey: "allowUSB")
        UserDefaults.standard.set("127.0.0.1", forKey: "lastHost")
        UserDefaults.standard.set(Int(host.port), forKey: "lastPort")
        UserDefaults.standard.set(true, forKey: "returnToLastPC")
        UserDefaults.standard.set(true, forKey: "returnByCable")
        let manager = try reopened(host)
        defer { manager.cancel() }
        XCTAssertEqual(ConnectFacts(manager).screen, .cable)
        let received = await Task.detached { host.received(within: 1) }.value
        XCTAssertEqual(received, [])
        manager.stopWaitingForCable()
        XCTAssertEqual(ConnectFacts(manager).screen, .looking)
    }

    func testOpeningTheAppAgainLeavesAPCThatWasDisconnected() async throws {
        let host = FakeUDPHost()
        let first = try manager(for: host)
        try await stream(first, host)
        first.cancel()
        XCTAssertEqual(try reopened(host).state, .disconnected, "after Disconnect")

        let second = try manager(for: host)
        try await stream(second, host)
        host.sendBye(.userDisconnect)
        try await until("ended on the PC") { second.state == .disconnected }
        XCTAssertEqual(try reopened(host).state, .disconnected, "after Disconnect on the PC")
    }

    func testOpeningTheAppAgainFollowsTheSettings() async throws {
        let host = FakeUDPHost()
        UserDefaults.standard.set("127.0.0.1", forKey: "lastHost")
        UserDefaults.standard.set(Int(host.port), forKey: "lastPort")
        // As the switch "Connect by itself" shows it: on while one part is.
        for (reconnect, resume) in [(false, false), (true, false), (false, true)] {
            // `cancel` is a Disconnect, which ends the return.
            UserDefaults.standard.set(true, forKey: "returnToLastPC")
            UserDefaults.standard.set(reconnect, forKey: "autoReconnect")
            UserDefaults.standard.set(resume, forKey: "autoResumeOnForeground")
            let manager = try reopened(host)
            defer { manager.cancel() }
            XCTAssertEqual(AppSettings().connectsByItself, reconnect || resume)
            XCTAssertEqual(manager.state != .disconnected, reconnect || resume, "\(reconnect) \(resume)")
        }
        // A tapped PC isn't a return.
        let tapped = try manager(for: host)
        defer { tapped.cancel() }
        tapped.connect(host: "127.0.0.1", port: host.port)
        XCTAssertFalse(tapped.isReturning)
    }

    // MARK: - What the steps say

    /// "Found" and "taking a while" come from the PC, never from a clock.
    func testTheStepsFollowWhatThePCDoes() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, connect: 10)
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port)
        XCTAssertFalse(manager.pcSeen)
        browser.list([DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: host.port)])
        XCTAssertTrue(manager.pcSeen, "Bonjour lists it")
        // That it was there before says nothing about now.
        browser.list([])
        manager.retry()
        XCTAssertFalse(manager.pcSeen)
        XCTAssertNil(manager.hostInfo)

        // The first attempt's HELLO2s still wait there. An answer to one of
        // them reaches nobody.
        _ = await Task.detached { host.helloAttempts(within: 0.4) }.value
        let accepted = await Task.detached { host.acceptSession(authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(accepted)
        try await until("handshake") { manager.hostInfo != nil }
        try await Task.sleep(for: .seconds(4))
        XCTAssertFalse(manager.pictureIsSlow, "nothing says the PC is still there")
        for _ in 0..<10 where !manager.pictureIsSlow {
            host.sendHeartbeat()
            try await Task.sleep(for: .milliseconds(200))
        }
        XCTAssertTrue(manager.pictureIsSlow, "the PC is there, and slow")
        try await shows("streaming", manager, host)
        XCTAssertFalse(manager.pictureIsSlow)
    }
}

/// An iPad with Wi-Fi off.
final class OfflineLink: MediaLink {
    let datagrams = MediaDatagrams()
    let controlQueue = DispatchQueue(label: "test.offline-link")
    var onConnectionEstablished: (() -> Void)?
    var onError: ((LinkError) -> Void)?
    var onListenerReady: ((UInt16) -> Void)?
    var onClosed: (() -> Void)?
    func start(host: String) -> Bool {
        controlQueue.async { [weak self] in
            self?.onError?(UDPReceiver.waitingError(.posix(.ENETDOWN), status: .unsatisfied, reason: .notAvailable))
        }
        return true
    }
    func send(_ data: Data) {}
    func stop() {}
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

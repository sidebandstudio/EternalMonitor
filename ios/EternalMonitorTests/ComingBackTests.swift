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

    override func setUp() async throws {
        let store = RecentConnectionStore.shared
        let saved = store.connections
        let defaults = ["recentConnections", "lastHost", "lastPort", "allowUSB", "autoReconnect", "autoResumeOnForeground", "returnToLastPC"]
            .map { ($0, UserDefaults.standard.object(forKey: $0)) }
        // No cable listener in these tests.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        UserDefaults.standard.set(true, forKey: "autoResumeOnForeground")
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

    /// For a PC at `host`, saved as "Test PC" and, unless `paired` is false,
    /// paired. Loopback counts as a home network here.
    private func manager(for host: FakeUDPHost, paired: Bool = true, backoff: Double = 0.05, connect: Double = 2,
                         link: @escaping (UInt16) -> any MediaLink = { UDPReceiver(port: $0) }) throws -> ConnectionManager {
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "127.0.0.1", port: host.port, lastUsed: .now, isUSB: false, name: "Test PC", found: false),
        ]
        let pairings = PairingStore(storage: MemoryPairingStorage())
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
    /// when the iPad asks in the session, as a PC on this version does.
    private func stream(_ manager: ConnectionManager, _ host: FakeUDPHost, proves: Bool = true) async throws {
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("handshake") { manager.hostInfo != nil }
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming") { manager.state == .connected }
        if proves {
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
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming again") { manager.state == .connected }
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

    // MARK: - After the attempts ran out

    func testAPCThatShowsUpAfterReconnectingGaveUpIsConnected() async throws {
        let host = FakeUDPHost()
        let manager = try manager(for: host, connect: 0.3)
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
        let early = await Task.detached { host.received(within: 0.6) }.value
        XCTAssertEqual(early.filter { $0 != .bye }, [], "asked while it was still going to sleep")
        let asked = await Task.detached { host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(asked)
        try await streamsAgain(manager, host)
    }

    // MARK: - Opening the app again

    private func reopened(_ host: FakeUDPHost) throws -> ConnectionManager {
        let manager = try manager(for: host)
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
        try await streamsAgain(manager, host)
        XCTAssertFalse(manager.isReturning)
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
        UserDefaults.standard.set(true, forKey: "returnToLastPC")
        for key in ["autoReconnect", "autoResumeOnForeground"] {
            UserDefaults.standard.set(false, forKey: key)
            XCTAssertEqual(try reopened(host).state, .disconnected, key)
            UserDefaults.standard.set(true, forKey: key)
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
        XCTAssertNil(manager.hostInfo)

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
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming") { manager.state == .connected }
        XCTAssertFalse(manager.pictureIsSlow)
    }
}

/// An iPad with Wi-Fi off.
private final class OfflineLink: MediaLink {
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

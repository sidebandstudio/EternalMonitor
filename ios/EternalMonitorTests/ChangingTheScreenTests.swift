import Combine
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
                        "pictureFit", "controlPC", "drawingMode"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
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

    private func stream(_ host: FakeUDPHost, caps: UInt16 = caps) async throws -> ConnectionManager {
        var timing = ConnectionManager.Timing(connectTimeoutSeconds: 5, reconnectGraceSeconds: 0.1, reconnectBackoffSeconds: { _ in 0.05 })
        timing.screenFailureSeconds = 1
        let manager = ConnectionManager(timing: timing, pairingStore: PairingStore(storage: MemoryPairingStorage()))
        manager.findPCs = { _ in [] }
        manager.connect(host: "127.0.0.1", port: host.port)
        try await answer(manager, host, caps: caps)
        return manager
    }

    private func answer(_ manager: ConnectionManager, _ host: FakeUDPHost, caps: UInt16 = caps) async throws {
        let accepted = await Task.detached { host.acceptSession(hostCaps: caps, authToken: Data(repeating: 0, count: 16)) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        if caps & HelloAck.hostCapTablet == 0 {
            try await until("handshake") { manager.hostInfo != nil }
            host.sendKeyframe(try FakeUDPHost.keyframe())
        }
        try await until("streaming") { manager.state == .connected }
    }

    private static func state(_ mode: Controls.Mode, handled: UInt32 = 0, busy: Controls.Kind? = nil, side: Controls.Side = .right,
                              fit: UInt8 = 1) -> ScreenState {
        ScreenState(handled: handled, can: 0x3E, busy: busy?.bit ?? 0, modes: 0x0E, mode: mode.rawValue, side: side.rawValue,
                    turn: 1, text: 2, fit: fit)
    }

    private func wishes(_ host: FakeUDPHost) async -> [Wish] { await Task.detached { host.wishes() }.value }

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

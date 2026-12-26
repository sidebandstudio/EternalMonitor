import Combine
import Darwin
import XCTest
@testable import EternalMonitor

/// Leaving a session must hand every BYE copy to the network before the link
/// is torn down, and that intentional teardown must not raise a problem.
@MainActor
final class GoodbyeTests: XCTestCase {
    private func connectedManager(_ host: FakeUDPHost, timing: ConnectionManager.Timing = .init()) async throws
        -> ConnectionManager {
        let manager = ConnectionManager(timing: timing)
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession() }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("handshake") { manager.hostInfo != nil }
        XCTAssertEqual(manager.hostInfo?.sessionId, 41)
        return manager
    }

    func testBackgroundingSendsEveryGoodbyeBeforeTheLinkCloses() async throws {
        let host = FakeUDPHost()
        let manager = try await connectedManager(host)
        defer { manager.cancel() }
        manager.handleAppBackgrounded()
        XCTAssertEqual(manager.state, .disconnected)
        let reasons = await Task.detached { host.goodbyes() }.value
        XCTAssertEqual(reasons.filter { $0 == .appBackground }.count, ControlChannel.byeCopies,
            "every BYE copy must leave before teardown, not on a timer the teardown cancels")
        // The intentional teardown raises no problem banner.
        XCTAssertNil(manager.problem)
        XCTAssertNil(manager.connectionError)
    }

    /// The CI lifecycle scenario's three Home/foreground cycles, without the UI:
    /// every cycle says goodbye in full and resumes.
    func testEveryBackgroundCycleSaysGoodbyeAndResumes() async throws {
        let previous = UserDefaults.standard.object(forKey: "autoResumeOnForeground")
        UserDefaults.standard.set(true, forKey: "autoResumeOnForeground")
        defer { UserDefaults.standard.set(previous, forKey: "autoResumeOnForeground") }
        let host = FakeUDPHost()
        let manager = try await connectedManager(host)
        defer { manager.cancel() }
        for cycle in 1...3 {
            manager.handleAppBackgrounded()
            let reasons = await Task.detached { host.goodbyes() }.value
            XCTAssertEqual(reasons.filter { $0 == .appBackground }.count, ControlChannel.byeCopies, "cycle \(cycle)")
            XCTAssertNil(manager.problem, "cycle \(cycle)")
            manager.handleAppForegrounded()
            XCTAssertEqual(manager.state, .connecting, "cycle \(cycle) must resume")
            let accepted = await Task.detached { host.acceptSession() }.value
            XCTAssertTrue(accepted, "cycle \(cycle) never sent HELLO2")
            try await until("cycle \(cycle) handshake") { manager.hostInfo != nil }
            XCTAssertEqual(manager.hostInfo?.sessionId, 41, "cycle \(cycle)")
        }
    }

    /// Whether an attempt got an answer or not, it goes when it ends.
    func testAnAttemptLeavesNothingBehind() async throws {
        let manager = ConnectionManager()
        defer { manager.cancel() }
        final class Kept {
            weak var channel: AnyObject?
            weak var connection: AnyObject?
        }
        var kept: [Kept] = []
        func keep() throws {
            let parts = Kept()
            for (name, value) in Mirror(reflecting: manager).children {
                if name == "controlChannel" { parts.channel = (value as? ControlChannel) }
                if name == "privateConnection" { parts.connection = (value as? PrivateConnection) }
            }
            XCTAssertNotNil(parts.channel)
            kept.append(parts)
        }
        let host = FakeUDPHost()
        for _ in 0..<5 {
            manager.connect(host: "127.0.0.1", port: host.port)
            try keep()
            manager.cancel()
        }
        // A session with buttons: they get to the PC over the same channel.
        _ = await Task.detached { host.received(within: 0.3) }.value
        manager.connect(host: "127.0.0.1", port: host.port)
        try keep()
        let types = await Task.detached {
            host.acceptSession(hostCaps: HelloAck.hostCapDeck) ? host.received(within: 2) : []
        }.value
        XCTAssertNotNil(manager.hostInfo)
        XCTAssertTrue(types.contains(.talk), "\(types)")
        manager.cancel()
        let deadline = Date().addingTimeInterval(10)
        while kept.contains(where: { $0.channel != nil || $0.connection != nil }), Date() < deadline {
            try await Task.sleep(nanoseconds: 50_000_000)
        }
        XCTAssertEqual(kept.filter { $0.channel != nil }.count, 0, "of \(kept.count) channels")
        XCTAssertEqual(kept.filter { $0.connection != nil }.count, 0, "of \(kept.count) private connections")
    }

    func testDisconnectSendsEveryGoodbyeWithoutAProblem() async throws {
        let host = FakeUDPHost()
        let manager = try await connectedManager(host)
        manager.cancel()
        let reasons = await Task.detached { host.goodbyes() }.value
        XCTAssertEqual(reasons.filter { $0 == .userDisconnect }.count, ControlChannel.byeCopies)
        XCTAssertNil(manager.problem)
        XCTAssertNil(manager.connectionError)
    }

    // MARK: Goodbyes from the PC

    /// Waits for `condition`. The deadline only stops a hung test; a loaded
    /// machine can take seconds for any step.
    private func until(_ description: String, seconds: Double = 60, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    /// Reconnect timing for these tests. The connect timeout is long enough
    /// that no attempt the fake PC answers runs out on a loaded machine; a
    /// test of attempts nobody answers shortens it once the session streams.
    private static let quickReconnects = ConnectionManager.Timing(
        connectTimeoutSeconds: 60, reconnectGraceSeconds: 0.1, reconnectBackoffSeconds: { _ in 0.05 })

    /// A streaming session on `host`, with automatic reconnecting on.
    private func streaming(_ host: FakeUDPHost) async throws -> ConnectionManager {
        let previous = UserDefaults.standard.object(forKey: "autoReconnect")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        addTeardownBlock { UserDefaults.standard.set(previous, forKey: "autoReconnect") }
        let manager = try await connectedManager(host, timing: Self.quickReconnects)
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming") { manager.state == .connected }
        return manager
    }

    /// The PC ends the stream to restart it, for a mode switch, new
    /// settings or an update, and comes back: the iPad reconnects by itself.
    func testAPCRestartingItsStreamIsReconnected() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        host.sendBye(.hostShuttingDown)
        try await until("reconnecting") { manager.reconnectAttempt == 1 }
        let accepted = await Task.detached { host.acceptSession() }.value
        XCTAssertTrue(accepted, "the iPad never tried the PC again")
        try await until("handshake") { manager.hostInfo != nil }
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming again") { manager.state == .connected }
        XCTAssertNil(manager.problem)
        XCTAssertEqual(manager.reconnectAttempt, 0)
    }

    /// Stop and update on the PC: the iPad tries again while the PC turns it
    /// away for the update, and says the PC is updating, not that it is busy.
    func testAPCStoppingForAnUpdateSaysSo() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        // Each turned-away attempt waits out its window before the next.
        manager.timing.connectTimeoutSeconds = 1
        host.sendBye(.hostShuttingDown)
        let answered = await Task.detached { (0..<6).filter { _ in host.acceptSession(status: .busy) }.count }.value
        XCTAssertGreaterThan(answered, 0, "the iPad never tried the PC again")
        try await until("gave up") { manager.reconnectAttempt == 0 && manager.state == .disconnected }
        // Every attempt ran out: no promise that it reconnects by itself.
        XCTAssertEqual(manager.problem, .pcUpdating(.notBack))
    }

    /// With Auto-reconnect off nothing retries, so the message says to try
    /// again once the PC is back.
    func testAnUpdateWithAutoReconnectOffSaysToTryAgain() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        host.sendBye(.hostShuttingDown)
        try await until("disconnected") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .pcUpdating(.manual))
        let attempts = await Task.detached { host.helloAttempts(within: 1.5) }.value
        XCTAssertEqual(attempts, 0)
    }

    /// Turning off Reconnect automatically stops a cycle that is already
    /// going, during an attempt and in the wait before one.
    func testTurningOffReconnectStopsTheCycle() async throws {
        for backoff in [0.05, 30] {
            let host = FakeUDPHost()
            let manager = try await streaming(host)
            defer { manager.cancel() }
            manager.timing.reconnectBackoffSeconds = { _ in backoff }
            host.sendBye(.hostShuttingDown)
            try await until("reconnecting") {
                manager.reconnectAttempt == 1 && manager.state == (backoff < 1 ? .connecting : .disconnected)
            }
            UserDefaults.standard.set(false, forKey: "autoReconnect")
            manager.automaticReconnectChanged()
            XCTAssertEqual(manager.state, .disconnected)
            XCTAssertEqual(manager.reconnectAttempt, 0)
            XCTAssertEqual(manager.problem, .pcUpdating(.manual))
            // The attempt that was under way left its HELLO2s behind.
            _ = await Task.detached { host.helloAttempts(within: 0.4) }.value
            let attempts = await Task.detached { host.helloAttempts(within: 1.5) }.value
            XCTAssertEqual(attempts, 0)
        }
    }

    /// An attempt that just failed for a reason the user can fix keeps its
    /// card, with the way to fix it.
    func testTurningOffReconnectKeepsTheLatestProblem() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        manager.timing.reconnectBackoffSeconds = { _ in 30 }
        host.sendBye(.hostShuttingDown)
        try await until("reconnecting") { manager.reconnectAttempt == 1 && manager.state == .disconnected }
        manager.problem = .localNetworkBlocked
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        manager.automaticReconnectChanged()
        XCTAssertEqual(manager.problem, .localNetworkBlocked)
        XCTAssertEqual(manager.connectionHelp, .localNetwork)
    }

    /// It changes nothing about a stream, or a connection the user started.
    func testTurningOffReconnectKeepsTheSession() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        manager.automaticReconnectChanged()
        XCTAssertEqual(manager.state, .connected)
        XCTAssertNil(manager.problem)

        let silent = FakeUDPHost()
        let started = ConnectionManager(timing: Self.quickReconnects)
        defer { started.cancel() }
        started.connect(host: "127.0.0.1", port: silent.port)
        started.automaticReconnectChanged()
        XCTAssertEqual(started.state, .connecting)
        XCTAssertNil(started.problem)
    }

    /// Nothing comes over Connect until it settles: never between reconnect
    /// attempts, where a tap meant for "Reconnecting" would hit its backdrop,
    /// nor over the card the cycle ends with. Once that is dismissed, it may.
    func testTheConnectScreenIsNotIdleDuringAReconnectCycle() async throws {
        let previous = UserDefaults.standard.object(forKey: "autoReconnect")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        addTeardownBlock { UserDefaults.standard.set(previous, forKey: "autoReconnect") }
        let host = FakeUDPHost()
        var timing = Self.quickReconnects
        timing.reconnectBackoffSeconds = { _ in 0.4 }
        let manager = try await connectedManager(host, timing: timing)
        defer { manager.cancel() }
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming") { manager.state == .connected }
        XCTAssertFalse(manager.isIdleOnConnect)

        // The PC goes away; nothing answers the reconnect attempts, which
        // run out quickly from here on.
        manager.timing.connectTimeoutSeconds = 0.5
        // Each wait between attempts is checked once the change that
        // started it is done, as the screen sees it. Sampling on a timer
        // could miss every wait on a loaded machine.
        let betweenAttempts = Counter()
        let waits = manager.$state.sink { state in
            guard state == .disconnected else { return }
            Task { @MainActor in
                guard manager.reconnectAttempt > 0, manager.state == .disconnected else { return }
                betweenAttempts.value += 1
                XCTAssertFalse(manager.isIdleOnConnect, "idle between attempts, at \(manager.reconnectAttempt)")
            }
        }
        defer { waits.cancel() }
        host.sendBye(.hostShuttingDown)
        let deadline = Date().addingTimeInterval(60)
        try await until("reconnecting") { manager.reconnectAttempt > 0 }
        while manager.reconnectAttempt > 0, Date() < deadline {
            XCTAssertFalse(manager.isIdleOnConnect, "idle during attempt \(manager.reconnectAttempt)")
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertGreaterThan(betweenAttempts.value, 0, "the cycle never waited between attempts")
        XCTAssertEqual(manager.reconnectAttempt, 0, "the cycle never ended")
        // It ends on a problem card: still not idle.
        XCTAssertNotNil(manager.problem)
        XCTAssertFalse(manager.isIdleOnConnect)
        manager.problem = nil
        XCTAssertTrue(manager.isIdleOnConnect)
    }

    /// A PC too old for this app turns it down, and its error says to update
    /// the PC.
    func testAVersionMismatchSaysWhichSideIsOlder() async throws {
        let host = FakeUDPHost()
        let manager = ConnectionManager()
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port)
        let answered = await Task.detached { host.acceptSession(status: .versionUnsupported, acceptedVersion: 1) }.value
        XCTAssertTrue(answered, "the iPad never sent HELLO2")
        try await until("turned down") { manager.state == .disconnected && manager.connectionError != nil }
        XCTAssertEqual(manager.versionMismatch, .pcOlder)
        XCTAssertNil(manager.problem)
        XCTAssertFalse(manager.isIdleOnConnect)

        // The user dismisses the error (ConnectView's back button).
        manager.connectionError = nil
        XCTAssertTrue(manager.isIdleOnConnect)
    }

    /// Nobody is left who could hear Stop.
    func testTheCameraEndsWithTheConnection() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        manager.camera.connected(to: "PC") { _, _ in }
        manager.camera.heard(CameraMessage.wanted, Data([1, 0, 0, 0, 0xD0, 2] + [UInt8](repeating: 0, count: 7)))
        XCTAssertEqual(manager.camera.phase, .asking)
        host.sendBye(.userDisconnect)
        try await until("disconnected") { manager.state == .disconnected }
        XCTAssertEqual(manager.camera.phase, .idle)
    }

    /// Disconnected from the PC's side: the iPad stays away.
    func testAPCDisconnectingTheIPadStaysDisconnected() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        host.sendBye(.userDisconnect)
        try await until("disconnected") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .pcEndedSession)
        let attempts = await Task.detached { host.helloAttempts(within: 1.5) }.value
        XCTAssertEqual(attempts, 0, "no automatic reconnecting after a disconnect from the PC")
        XCTAssertEqual(manager.reconnectAttempt, 0)
    }

    /// The PC said it is going to sleep or shutting down: the card says so,
    /// and the iPad doesn't keep dialling a PC that won't answer. Without
    /// these goodbyes it showed a lost signal, then "didn't answer".
    func testAPCGoingDownSaysWhyAndStaysAway() async throws {
        for (reason, problem) in [(ByeReason.hostSleeping, ConnectionProblem.pcAsleep),
                                  (.hostPoweringOff, .pcPoweringOff)] {
            let host = FakeUDPHost()
            let manager = try await streaming(host)
            let advertised = (host.lastHello?.featureCaps ?? 0) & Hello2.featurePowerBye
            XCTAssertNotEqual(advertised, 0, "the PC sends these only to an iPad that asks")
            host.sendBye(reason)
            try await until("disconnected") { manager.state == .disconnected }
            XCTAssertEqual(manager.problem, problem)
            let attempts = await Task.detached { host.helloAttempts(within: 1.5) }.value
            XCTAssertEqual(attempts, 0, "no automatic reconnecting to a PC that went down")
            XCTAssertEqual(manager.reconnectAttempt, 0)
            manager.cancel()
        }
    }

    /// The PC stopped hearing this iPad (a Wi-Fi stall) and ended the session
    /// with an error. With Auto-reconnect off the card says the connection
    /// dropped, not that someone stopped the stream on the PC.
    func testAnErrorGoodbyeWithAutoReconnectOffSaysTheConnectionDropped() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        host.sendBye(.error)
        try await until("disconnected") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .pcEndedSessionOnError)
        let attempts = await Task.detached { host.helloAttempts(within: 1.5) }.value
        XCTAssertEqual(attempts, 0)
    }
}

/// A count the main actor keeps.
@MainActor private final class Counter {
    var value = 0
}

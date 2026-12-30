import XCTest
import os
@testable import EternalMonitor

@MainActor
final class MicConsentTests: XCTestCase {
    private final class Input: MicrophoneInput {
        var send: (@Sendable (Data) -> Void)?
        var failed: (@MainActor @Sendable (String) -> Void)?
        var starts = 0
        var broken = false
        func start(send: @escaping @Sendable (Data) -> Void, failed: @escaping @MainActor @Sendable (String) -> Void) throws {
            starts += 1
            self.send = send
            self.failed = failed
            if broken { throw DeviceMicrophone.Failure.noInput }
        }
        func stop() { send = nil; failed = nil }
    }

    private let first = Data([3]) + Data(repeating: 1, count: 16)
    private let other = Data([3]) + Data(repeating: 2, count: 16)
    private let packet = Data(repeating: 1, count: 882)
    private let suite = UUID().uuidString
    private var input: Input!
    private var mic: MicCapture!
    private var records = [UInt8]()

    override func setUp() async throws {
        input = Input()
        configure { true }
    }

    override func tearDown() async throws {
        mic.disconnect()
        UserDefaults.standard.removePersistentDomain(forName: suite)
    }

    private func configure(_ permission: @escaping @MainActor () async -> Bool) {
        mic = MicCapture(defaults: UserDefaults(suiteName: suite)!, active: { true }, permission: permission, input: input)
    }

    private func connect(_ id: Data, session: UUID = UUID()) {
        mic.connect(host: id, name: "Same display name", session: session) { [weak self] kind, _ in self?.records.append(kind) }
    }

    private func ready() { mic.hear(Data([1, 1]), received: ProcessInfo.processInfo.systemUptime) }

    private func until(_ condition: () -> Bool, line: UInt = #line) async throws {
        let limit = ContinuousClock.now + .seconds(4)
        while !condition() {
            if ContinuousClock.now >= limit { return XCTFail("Condition did not become true", line: line) }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    func testOnlySuccessfulActivationCanRememberThePairedPC() async throws {
        connect(first)
        mic.setAutomatic(true)
        XCTAssertFalse(mic.automatic)
        ready()
        XCTAssertEqual(mic.phase, .off)
        mic.setAutomatic(true)
        XCTAssertEqual(mic.phase, .permission)
        XCTAssertFalse(mic.automatic)
        try await until { mic.phase == .live }
        XCTAssertTrue(mic.automatic)
        mic.disconnect()
        connect(other)
        ready()
        XCTAssertFalse(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
        connect(first)
        XCTAssertTrue(mic.automatic)
        ready()
        try await until { mic.phase == .live }
        mic.forgetHosts([other])
        XCTAssertTrue(mic.automatic)
        mic.forgetHosts([first])
        XCTAssertEqual(mic.phase, .off)
        mic.disconnect()
        connect(first)
        ready()
        XCTAssertFalse(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
    }

    func testCancelAndLatePermissionNeverRememberOrRecord() async throws {
        for action in ["cancel", "disconnect", "lease", "another PC", "forget"] {
            var answer: CheckedContinuation<Bool, Never>?
            configure { await withCheckedContinuation { answer = $0 } }
            connect(first)
            ready()
            mic.setAutomatic(true)
            try await until { answer != nil }
            switch action {
            case "cancel": mic.stop()
            case "disconnect": mic.disconnect()
            case "lease": mic.hear(Data([1, 0]), received: ProcessInfo.processInfo.systemUptime)
            case "another PC": connect(other)
            default: mic.forgetHosts()
            }
            answer?.resume(returning: true)
            await Task.yield()
            XCTAssertEqual(mic.phase, .off, action)
            mic.disconnect()
            connect(first)
            ready()
            XCTAssertFalse(mic.automatic, action)
            XCTAssertEqual(mic.phase, .off, action)
            XCTAssertEqual(input.starts, 0)
            XCTAssertTrue(records.isEmpty)
            mic.disconnect()
        }
    }

    func testDenialAndFailedStartLeaveNoAutomaticGrant() async throws {
        for allowed in [false, true] {
            configure { allowed }
            input.broken = true
            connect(first)
            ready()
            mic.setAutomatic(true)
            try await until { mic.phase == .off }
            XCTAssertNotNil(mic.error)
            XCTAssertNil(input.send)
            XCTAssertFalse(mic.automatic)
            mic.disconnect()
            connect(first)
            ready()
            XCTAssertFalse(mic.automatic)
            XCTAssertEqual(mic.phase, .off)
            XCTAssertTrue(records.isEmpty)
            mic.disconnect()
        }
    }

    func testOneTimeShareNeverPersistsAndOldCallbacksAreHarmless() async throws {
        let session = UUID()
        connect(first, session: session)
        ready()
        mic.startDisplay()
        try await until { mic.phase == .live }
        let oldSend = try XCTUnwrap(input.send)
        let oldFailure = try XCTUnwrap(input.failed)
        oldSend(packet)
        connect(first, session: session)
        XCTAssertEqual(mic.phase, .live, "a repeated hello does not mute the mic")
        mic.stop()
        mic.stop()
        mic.startDisplay()
        try await until { mic.phase == .live }
        oldSend(packet)
        oldFailure("A callback from the first engine")
        XCTAssertEqual(mic.phase, .live)
        XCTAssertNil(mic.error)
        input.send?(packet)
        mic.disconnect()
        connect(first)
        ready()
        XCTAssertFalse(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertEqual(records, [DisplayMic.pcm, DisplayMic.ended, DisplayMic.pcm, DisplayMic.ended])
    }

    func testCableTakesOverTheTransportButNeverOverridesStop() async throws {
        connect(first)
        ready()
        mic.setAutomatic(true)
        try await until { mic.phase == .live }
        let old = try XCTUnwrap(input.send)
        var newRecords = [UInt8]()
        mic.connect(host: first, name: "Wired") { kind, _ in newRecords.append(kind) }
        XCTAssertFalse(mic.available)
        ready()
        try await until { mic.phase == .live }
        old(packet)
        input.send?(packet)
        mic.stop()
        ready()
        mic.disconnect(reconnecting: true)
        connect(first)
        ready()
        XCTAssertEqual(mic.phase, .off)
        XCTAssertTrue(mic.automatic)
        XCTAssertEqual(records, [DisplayMic.ended])
        XCTAssertEqual(newRecords, [DisplayMic.pcm, DisplayMic.ended])
        mic.disconnect()
        connect(first)
        ready()
        try await until { mic.phase == .live }
        mic.setAutomatic(false)
        XCTAssertFalse(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
    }

    func testAnInternalSettingsRestartCannotUndoStop() async throws {
        for restartAudio in [false, true] {
            let manager = ConnectionManager(microphone: mic)
            manager.state = .connected
            connect(first)
            ready()
            mic.setAutomatic(true)
            try await until { mic.phase == .live }
            mic.stop()
            if restartAudio { manager.refreshAudioPreference(true) }
            else { manager.reconnectToApply() }
            XCTAssertNil(mic.offer)
            connect(first)
            ready()
            XCTAssertTrue(mic.automatic)
            XCTAssertEqual(mic.phase, .off)
            manager.disconnect()
            mic.forgetHosts()
        }
    }

    func testReceiverLossCancelsDialogsAndRequiresAnotherChoice() async throws {
        connect(first)
        ready()
        let offered = try XCTUnwrap(mic.offer)
        mic.invalidate()
        XCTAssertNil(mic.offer)
        ready()
        XCTAssertNotEqual(offered, mic.offer)
        mic.setAutomatic(true)
        try await until { mic.phase == .live }
        mic.hear(Data([1, 1]), received: ProcessInfo.processInfo.systemUptime - DisplayMic.lease + 0.1)
        try await until { mic.phase == .off }
        XCTAssertFalse(mic.available)
        XCTAssertNil(input.send)
        XCTAssertEqual(records, [DisplayMic.ended])
        XCTAssertNotNil(mic.offer, "a saved choice can be revoked even if the PC is unavailable")
        ready()
        XCTAssertEqual(mic.phase, .off)
        mic.setAutomatic(false)
        mic.invalidate()
        XCTAssertNil(mic.offer)
    }

    func testFreshOfferCannotReviveAnExpiredCaptureBeforeItsTimerRuns() async throws {
        var now = ProcessInfo.processInfo.systemUptime
        mic = MicCapture(defaults: UserDefaults(suiteName: suite)!, active: { true },
                         permission: { true }, input: input, uptime: { now })
        connect(first)
        mic.hear(Data([1, 1]), received: now)
        mic.setAutomatic(true)
        try await until { mic.phase == .live }
        // No actor turn for the timer between the missed deadline and renewal.
        now += DisplayMic.lease + 0.1
        mic.hear(Data([1, 1]), received: now)
        XCTAssertTrue(mic.available)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertEqual(records, [DisplayMic.ended])
        XCTAssertNil(input.send)
        XCTAssertTrue(mic.automatic)
    }

    func testPublicOrMalformedHostHasNoMic() {
        for host in [Data(), Data(repeating: 3, count: 16), Data([2]) + Data(repeating: 1, count: 16)] {
            connect(host)
            ready()
            mic.setAutomatic(true)
            XCTAssertFalse(mic.available)
            XCTAssertNil(mic.offer)
            XCTAssertEqual(mic.phase, .off)
        }
    }
}

final class DuplexSessionTests: XCTestCase {
    func testDisconnectAfterRouteChangeBeforeTheNextPacket() throws {
        for recording in [false, true] {
            let routes = OSAllocatedUnfairLock(initialState: [DuplexSession.Route]())
            let session = DuplexSession { route in routes.withLock { $0.append(route) } }
            let player = UUID()
            try session.beginPlayback(player)
            if recording { try session.beginRecording() }
            session.endPlayback(player, deactivate: false)
            session.endPlayback(player, deactivate: true)
            session.endPlayback(player, deactivate: true)
            if recording {
                XCTAssertEqual(routes.withLock { $0 }, [.playback, .duplex])
                session.endRecording()
            }
            XCTAssertEqual(routes.withLock { $0 }, recording ? [.playback, .duplex, .inactive] : [.playback, .inactive])
        }
    }

    func testPlaybackReplacementAndRetriedStartsDoNotStealTheSession() throws {
        let routes = OSAllocatedUnfairLock(initialState: [DuplexSession.Route]())
        let session = DuplexSession { route in routes.withLock { $0.append(route) } }
        let first = UUID(), next = UUID()
        try session.beginRecording()
        try session.beginPlayback(first)
        try session.beginPlayback(next)
        session.endPlayback(first, deactivate: true)
        session.endPlayback(next, deactivate: false)
        try session.beginPlayback(next)
        session.endRecording()
        session.endPlayback(next, deactivate: true)
        XCTAssertEqual(routes.withLock { $0 }, [.duplex, .playback, .inactive])
    }

    func testFailedRecordingRestoresPlaybackOrDeactivates() throws {
        enum Failure: Error { case denied }
        for playing in [false, true] {
            let routes = OSAllocatedUnfairLock(initialState: [DuplexSession.Route]())
            let session = DuplexSession { route in
                routes.withLock { $0.append(route) }
                if route == .duplex { throw Failure.denied }
            }
            let player = UUID()
            if playing { try session.beginPlayback(player) }
            XCTAssertThrowsError(try session.beginRecording())
            session.endRecording()
            session.endPlayback(player, deactivate: true)
            let expected: [DuplexSession.Route] = playing ? [.playback, .duplex, .playback, .inactive] : [.duplex, .inactive]
            XCTAssertEqual(routes.withLock { $0 }, expected)
        }
    }
}

import AVFoundation
import XCTest
import os
@testable import EternalMonitor

@MainActor
final class MicConsentTests: XCTestCase {
    func testOriginalSoundKeepsBluetoothHeadphonesAvailableWithoutSelectingTheirMicrophone() {
        let original = DuplexSession.recordingOptions(voice: false)
        XCTAssertEqual(original, [.defaultToSpeaker, .allowBluetoothA2DP])
        XCTAssertEqual(DuplexSession.recordingOptions(voice: true), [.defaultToSpeaker])
    }

    private final class Input {
        var send: ((Data) -> Void)?
        var starts = 0
        var opening: (@MainActor () async throws -> Void)?
        var restarting: (@MainActor () async -> Bool)?
        var running = true
        var broken = false
        var driver: MicDriver {
            MicDriver(record: { path, send in
                self.starts += 1
                if self.broken { throw MicDriver.Failure.noInput }
                self.send = send
                try await self.opening?()
                return path
            }, running: { self.running }, restart: { await self.restarting?() ?? true }, stop: { self.send = nil })
        }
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
        mic = MicCapture(defaults: UserDefaults(suiteName: suite)!, driver: input.driver, active: { true }, permission: permission)
    }

    private func connect(_ id: Data, session: UUID = UUID()) {
        mic.connect(host: id, name: "Same display name", session: session) { [weak self] kind, _ in self?.records.append(kind) }
    }

    private func ready(stops: UInt32 = 0) {
        var body = Data([2, 1])
        withUnsafeBytes(of: stops.littleEndian) { body.append(contentsOf: $0) }
        mic.hear(body, received: ProcessInfo.processInfo.systemUptime)
    }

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
            case "lease": mic.hear(DisplayMic.withdrawn, received: ProcessInfo.processInfo.systemUptime)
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

    func testCancelledOpenCannotAuthorizeOrStopItsReplacement() async throws {
        for failsLate in [false, true] {
            var pending: CheckedContinuation<Void, Error>?
            var finished = false
            input.opening = {
                defer { finished = true }
                try await withCheckedThrowingContinuation { pending = $0 }
            }
            connect(first)
            ready()
            mic.setAutomatic(true)
            try await until { pending != nil }
            let old = try XCTUnwrap(input.send)
            XCTAssertTrue(mic.preparing)
            old(packet)
            XCTAssertTrue(records.isEmpty)
            mic.stop()
            XCTAssertFalse(mic.preparing)
            input.opening = nil
            connect(other)
            ready()
            mic.startDisplay()
            try await until { mic.phase == .live }
            if failsLate { pending?.resume(throwing: MicDriver.Failure.noInput) }
            else { pending?.resume() }
            try await until { finished }
            old(packet)
            input.send?(packet)
            XCTAssertEqual(records, [DisplayMic.pcm])
            XCTAssertNil(mic.error)
            XCTAssertEqual(mic.phase, .live)
            XCTAssertFalse(mic.automatic)
            mic.disconnect()
            connect(first)
            XCTAssertFalse(mic.automatic)
            mic.disconnect()
            records.removeAll()
        }
    }

    func testLateRestartCannotRebuildOrStopANewShare() async throws {
        var pending: CheckedContinuation<Bool, Never>?
        input.restarting = { await withCheckedContinuation { pending = $0 } }
        connect(first)
        ready()
        mic.startDisplay()
        try await until { mic.phase == .live }
        input.running = false
        let check = Task { await mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 0.6) }
        try await until { pending != nil }
        mic.stop()
        input.running = true
        mic.startDisplay()
        try await until { mic.phase == .live }
        pending?.resume(returning: false)
        await check.value
        XCTAssertEqual(input.starts, 2)
        XCTAssertEqual(mic.phase, .live)
        input.send?(packet)
        XCTAssertEqual(records, [DisplayMic.ended, DisplayMic.pcm])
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
        oldSend(packet)
        connect(first, session: session)
        XCTAssertEqual(mic.phase, .live, "a repeated hello does not mute the mic")
        mic.stop()
        mic.stop()
        mic.startDisplay()
        try await until { mic.phase == .live }
        oldSend(packet)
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

    /// The PC pressed Stop, but switching to USB overtook the old
    /// connection's unavailable offer. Only the next offer reaches us.
    func testPCStopCannotBeLostWhenTheCableTakesOver() async throws {
        connect(first)
        ready(stops: 42)
        mic.setAutomatic(true)
        try await until { mic.phase == .live }
        mic.disconnect(reconnecting: true)
        connect(first)
        ready(stops: 43)
        ready(stops: 43)
        XCTAssertTrue(mic.available)
        XCTAssertTrue(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertEqual(input.starts, 1)
        mic.startDisplay()
        try await until { mic.phase == .live }
        ready(stops: 43)
        XCTAssertEqual(mic.phase, .live)
        XCTAssertEqual(input.starts, 2)
        // A real disconnect ends the pause. This PC can have stopped a
        // different device while we were away.
        mic.disconnect()
        connect(first)
        ready(stops: 44)
        try await until { mic.phase == .live }
    }

    func testReadyAfterAnUnheardPCStopRetiresTheOldInputAndChoice() async throws {
        connect(first)
        ready(stops: .max)
        mic.setAutomatic(true)
        try await until { mic.phase == .live }
        let old = try XCTUnwrap(input.send)
        let oldChoice = mic.offer
        ready(stops: 0)
        old(packet)
        XCTAssertEqual(records, [DisplayMic.ended])
        XCTAssertNotEqual(mic.offer, oldChoice)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertTrue(mic.available)
        XCTAssertTrue(mic.automatic)
        ready(stops: 0)
        XCTAssertEqual(mic.phase, .off)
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

    func testHandoverDuringHardwareOpenNeedsAnExistingGrantAndNoStop() async throws {
        enum Situation: CaseIterable { case automatic, stopped, firstGrant }
        for situation in Situation.allCases {
            connect(first)
            ready()
            if situation != .firstGrant {
                mic.setAutomatic(true)
                try await until { mic.phase == .live }
                mic.disconnect()
                connect(first)
            }
            var pending: CheckedContinuation<Void, Error>?
            var finished = false
            input.opening = {
                defer { finished = true }
                try await withCheckedThrowingContinuation { pending = $0 }
            }
            ready()
            if situation == .firstGrant { mic.setAutomatic(true) }
            try await until { pending != nil }
            let old = try XCTUnwrap(input.send)
            XCTAssertTrue(mic.preparing)
            if situation == .stopped { mic.stop() }
            mic.disconnect(reconnecting: true)
            input.opening = nil
            records.removeAll()
            connect(first)
            ready()
            XCTAssertEqual(mic.phase != .off, situation == .automatic)
            pending?.resume()
            try await until { finished }
            old(packet)
            XCTAssertTrue(records.isEmpty)
            if situation == .automatic {
                try await until { mic.phase == .live }
                input.send?(packet)
                XCTAssertEqual(records, [DisplayMic.pcm])
            } else {
                XCTAssertEqual(mic.phase, .off)
                XCTAssertNil(input.send)
            }
            XCTAssertEqual(mic.automatic, situation != .firstGrant)
            mic.forgetHosts()
            mic.disconnect()
        }
    }

    func testAnUnansweredPermissionQuestionStaysCancelledAcrossHandover() async throws {
        connect(first)
        ready()
        mic.setAutomatic(true)
        try await until { mic.phase == .live }
        mic.disconnect()
        var pending: CheckedContinuation<Bool, Never>?
        configure { await withCheckedContinuation { pending = $0 } }
        connect(first)
        ready()
        try await until { pending != nil }
        XCTAssertFalse(mic.preparing)
        mic.disconnect(reconnecting: true)
        connect(first)
        ready()
        pending?.resume(returning: true)
        await Task.yield()
        XCTAssertEqual(mic.phase, .off)
        XCTAssertTrue(mic.automatic)
        XCTAssertEqual(input.starts, 1)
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
        mic.hear(Data([2, 1, 0, 0, 0, 0]), received: ProcessInfo.processInfo.systemUptime - DisplayMic.lease + 0.1)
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
        mic = MicCapture(defaults: UserDefaults(suiteName: suite)!, driver: input.driver, active: { true },
                         permission: { true }, uptime: { now })
        connect(first)
        mic.hear(Data([2, 1, 0, 0, 0, 0]), received: now)
        mic.setAutomatic(true)
        try await until { mic.phase == .live }
        // No actor turn for the timer between the missed deadline and renewal.
        now += DisplayMic.lease + 0.1
        mic.hear(Data([2, 1, 0, 0, 0, 0]), received: now)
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
    private final class Unit: DuplexUnit {
        var isRunning = true
        var closed: () -> Void
        init(closed: @escaping () -> Void) { self.closed = closed }
        func restart() -> Bool { isRunning = true; return true }
        func close() {
            isRunning = false
            closed()
            closed = {}
        }
    }

    /// Fails the test as soon as two units are open.
    private final class Hardware: @unchecked Sendable {
        enum Failure: Error { case denied }
        private struct State {
            var routes = [DuplexSession.Route]()
            var opened = [MicPath?]()
            var units = [Unit]()
            var speaker: DuplexSession.Speaker?
            var open = 0
        }
        private let state = OSAllocatedUnfairLock(uncheckedState: State())
        var refuses: (DuplexSession.Route) -> Bool = { _ in false }
        var breaks: (MicPath?) -> Bool = { _ in false }
        var routes: [DuplexSession.Route] { state.withLockUnchecked { $0.routes } }
        var opened: [MicPath?] { state.withLockUnchecked { $0.opened } }
        var open: Int { state.withLockUnchecked { $0.open } }
        var unit: Unit? { state.withLockUnchecked { $0.units.last } }

        lazy var session = DuplexSession(configure: { [unowned self] route in
            state.withLockUnchecked { $0.routes.append(route) }
            if refuses(route) { throw Failure.denied }
        }, open: { [unowned self] recording, speaker in
            let path = recording?.path
            state.withLockUnchecked {
                $0.speaker = speaker
                $0.opened.append(path)
            }
            if breaks(path) { throw Failure.denied }
            let unit = Unit { [unowned self] in state.withLockUnchecked { $0.open -= 1 } }
            let open = state.withLockUnchecked { s in
                s.units.append(unit)
                s.open += 1
                return s.open
            }
            XCTAssertEqual(open, 1, "two units at once")
            return unit
        })

        var isHeard: Bool {
            let speaker = state.withLockUnchecked { $0.speaker }
            return speaker?.withLock { $0 != nil } == true
        }
    }

    private let pcm = AudioPCMBuffer()

    @MainActor
    func testSlowRouteSetupDoesNotBlockStopOrOpenACancelledInput() async throws {
        let hardware = Hardware()
        let opening = expectation(description: "Opening voice input off the main thread")
        let finish = DispatchSemaphore(value: 0)
        hardware.refuses = { route in
            XCTAssertFalse(Thread.isMainThread)
            if route == .duplex(voice: true) {
                opening.fulfill()
                XCTAssertEqual(finish.wait(timeout: .now() + 5), .success)
            }
            return false
        }
        let driver = MicDriver.hardware(hardware.session)
        let first = Task { try await driver.record(.voice) { _ in } }
        await fulfillment(of: [opening], timeout: 3)
        driver.stop()
        finish.signal()
        do {
            _ = try await first.value
            XCTFail("An input cancelled during setup must not open")
        } catch is CancellationError {}
        let opened = try await driver.record(.raw) { _ in }
        XCTAssertEqual(opened, .raw)
        XCTAssertEqual(hardware.opened, [.raw])
        driver.stop()
        let running = await driver.running()
        XCTAssertFalse(running)
        XCTAssertEqual(hardware.open, 0)
        XCTAssertEqual(hardware.routes.last, .inactive)
    }

    @MainActor
    func testDisconnectDoesNotWaitForVoiceInputBeforeReplacingPlayback() async throws {
        try await replacePlayback(holdRouteFor: .zero)
    }

    @MainActor
    func testPlaybackResumesWhenRouteSetupOutlastsTheFirstPacket() async throws {
        try await replacePlayback(holdRouteFor: .milliseconds(600))
    }

    @MainActor
    private func replacePlayback(holdRouteFor delay: Duration) async throws {
        let hardware = Hardware()
        let opening = expectation(description: "Blocked in voice setup")
        let finish = DispatchSemaphore(value: 0)
        hardware.refuses = { route in
            if route == .duplex(voice: true) {
                opening.fulfill()
                XCTAssertEqual(finish.wait(timeout: .now() + 4), .success)
            }
            return false
        }
        let player = AudioPlayer(output: AudioOutput(session: hardware.session))
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "tone_1khz_20ms",
            withExtension: "opus", subdirectory: "Fixtures"))
        let opus = try Data(contentsOf: url)
        func send(to player: AudioPlayer, sequence: UInt32 = 1) {
            player.receive(header: AudioHeader(sessionId: 7, streamEpoch: 1, audioSeq: sequence,
                captureTimestampUs: UInt64(sequence) * 20_000, discontinuity: sequence == 1), opus: opus)
        }
        func waitFor(_ predicate: () -> Bool, line: UInt = #line) async throws {
            let deadline = ContinuousClock.now + .seconds(3)
            while !predicate() {
                guard ContinuousClock.now < deadline else { return XCTFail("Unexpected output state", line: line) }
                try await Task.sleep(for: .milliseconds(10))
            }
        }
        send(to: player)
        try await waitFor { hardware.isHeard }
        let driver = MicDriver.hardware(hardware.session)
        let first = Task { try await driver.record(.voice) { _ in } }
        await fulfillment(of: [opening], timeout: 3)
        driver.stop()
        // Releasing the hardware requires this main-actor call to return.
        player.stop()
        let next = AudioPlayer(output: AudioOutput(session: hardware.session))
        var lastSent = ContinuousClock.now
        send(to: next)
        do {
            defer { finish.signal() }
            if delay > .zero {
                try await Task.sleep(for: delay)
                XCTAssertFalse(next.stats.playing)
                XCTAssertEqual(hardware.open, 0, "the route is still blocked")
            }
        }
        do {
            _ = try await first.value
            XCTFail("The obsolete input must not open")
        } catch is CancellationError {}
        // The first packet alone must reopen playback. The playing indicator
        // also requires a packet in the last 500 ms. If route setup outlasts
        // that interval, keep the speaker fed once it has actually opened.
        var sequence: UInt32 = 1
        try await waitFor {
            guard hardware.isHeard, hardware.open == 1, next.stats.packets > 0 else { return false }
            if next.stats.playing { return true }
            if ContinuousClock.now - lastSent >= .milliseconds(20) {
                sequence += 1
                send(to: next, sequence: sequence)
                lastSent = ContinuousClock.now
            }
            return false
        }
        if delay > .zero {
            XCTAssertGreaterThan(next.stats.packets, 1, "the replacement must receive fresh audio")
        }
        XCTAssertEqual(hardware.opened, [nil, nil])
        next.stop()
        try await waitFor { hardware.open == 0 && hardware.routes.last == .inactive }
    }

    func testDisconnectAfterRouteChangeBeforeTheNextPacket() throws {
        for recording in [false, true] {
            let hardware = Hardware(), session = hardware.session, player = UUID()
            try session.play(pcm, player: player)
            if recording { XCTAssertEqual(try session.record(.voice) { _ in }, .voice) }
            session.stopPlayback(player, deactivate: false)
            XCTAssertFalse(hardware.isHeard)
            session.stopPlayback(player, deactivate: true)
            session.stopPlayback(player, deactivate: true)
            if recording {
                XCTAssertEqual(hardware.routes, [.playback, .duplex(voice: true)])
                XCTAssertTrue(session.isRecording, "the player's end is not the microphone's")
                session.stopRecording()
                session.stopRecording()
            }
            XCTAssertEqual(hardware.routes, recording ? [.playback, .duplex(voice: true), .inactive] : [.playback, .inactive])
            XCTAssertEqual(hardware.open, 0)
        }
    }

    func testPlaybackReplacementAndRetriedStartsDoNotStealTheSession() throws {
        let hardware = Hardware(), session = hardware.session
        let first = UUID(), next = UUID()
        _ = try session.record(.raw) { _ in }
        try session.play(pcm, player: first)
        try session.play(pcm, player: next)
        session.stopPlayback(first, deactivate: true)
        XCTAssertTrue(hardware.isHeard, "the replacement is heard on")
        session.stopPlayback(next, deactivate: false)
        try session.play(pcm, player: next)
        XCTAssertEqual(hardware.opened, [.raw], "playback joins the microphone's unit")
        session.stopRecording()
        XCTAssertEqual(hardware.open, 0)
        try session.play(pcm, player: next)
        XCTAssertEqual(hardware.opened, [.raw, nil])
        session.stopPlayback(next, deactivate: true)
        XCTAssertEqual(hardware.routes, [.duplex(voice: false), .playback, .playback, .inactive])
        XCTAssertEqual(hardware.open, 0)
    }

    func testAStoppedPlaybackUnitIsReplacedButARecordingIsLeftToTheMicrophone() throws {
        let hardware = Hardware(), session = hardware.session, player = UUID()
        try session.play(pcm, player: player)
        hardware.unit?.isRunning = false
        try session.play(pcm, player: player)
        XCTAssertEqual(hardware.opened, [nil, nil])
        _ = try session.record(.voice) { _ in }
        hardware.unit?.isRunning = false
        XCTAssertFalse(session.isRecording)
        try session.play(pcm, player: player)
        XCTAssertEqual(hardware.opened, [nil, nil, .voice])
        XCTAssertTrue(session.restartRecording())
        XCTAssertTrue(session.isRecording && hardware.isHeard)
        session.stopRecording()
        XCTAssertFalse(session.restartRecording())
    }

    func testARecordingFallsBackAndReplacesItself() throws {
        let hardware = Hardware(), session = hardware.session, player = UUID()
        try session.play(pcm, player: player)
        hardware.breaks = { $0?.enhanced == true }
        XCTAssertEqual(try session.record(.voice) { _ in }, .rawTap)
        XCTAssertEqual(hardware.opened, [nil, .voice, .voiceTap, .rawTap])
        XCTAssertEqual(hardware.routes, [.playback, .duplex(voice: true), .duplex(voice: true), .duplex(voice: false)])
        XCTAssertTrue(hardware.isHeard, "the sound goes on in the microphone's unit")
        hardware.breaks = { _ in false }
        XCTAssertEqual(try session.record(.raw) { _ in }, .raw)
        XCTAssertEqual(hardware.open, 1)
        XCTAssertTrue(session.isRecording && hardware.isHeard)
    }

    func testFailedRecordingRestoresPlaybackOrDeactivates() throws {
        for playing in [false, true] {
            let hardware = Hardware(), session = hardware.session, player = UUID()
            if playing { try session.play(pcm, player: player) }
            hardware.refuses = { $0 == .duplex(voice: false) }
            XCTAssertThrowsError(try session.record(.rawTap) { _ in })
            XCTAssertFalse(session.isRecording)
            XCTAssertEqual(hardware.open, 0)
            session.stopRecording()
            session.stopPlayback(player, deactivate: true)
            XCTAssertEqual(hardware.routes, playing ? [.playback, .duplex(voice: false), .playback, .inactive] : [.duplex(voice: false), .inactive])
        }
    }

    func testFailedPlaybackLetsGoOfTheSessionOnce() throws {
        let hardware = Hardware(), session = hardware.session, player = UUID()
        hardware.breaks = { _ in true }
        XCTAssertThrowsError(try session.play(pcm, player: player))
        session.stopPlayback(player, deactivate: true)
        XCTAssertEqual(hardware.routes, [.playback, .inactive])
        XCTAssertEqual(hardware.open, 0)
    }

    /// The microphone takes the player's unit along. The player has to open
    /// one of its own again, though nothing told it that it had stopped.
    func testThePCsSoundGoesOnAfterTheMicrophoneStops() throws {
        let hardware = Hardware()
        let player = AudioPlayer(output: AudioOutput(session: hardware.session))
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "tone_1khz_20ms",
            withExtension: "opus", subdirectory: "Fixtures"))
        let opus = try Data(contentsOf: url)
        var seq: UInt32 = 0
        func hears(in path: MicPath?, line: UInt = #line) {
            func isHeard() -> Bool { hardware.isHeard && hardware.opened.last == .some(path) }
            let end = Date() + 5
            while !isHeard(), Date() < end {
                seq += 1
                player.receive(header: AudioHeader(sessionId: 7, streamEpoch: 1, audioSeq: seq,
                    captureTimestampUs: UInt64(seq) * 20_000, discontinuity: seq == 1), opus: opus)
                Thread.sleep(forTimeInterval: 0.02)
            }
            XCTAssertTrue(isHeard(), "\(hardware.opened)", line: line)
        }
        hears(in: nil)
        _ = try hardware.session.record(.voice) { _ in }
        hears(in: .voice)
        hardware.session.stopRecording()
        XCTAssertFalse(hardware.isHeard)
        hears(in: nil)
        player.stop()
        let end = Date() + 2
        while hardware.routes.last != .inactive, Date() < end { Thread.sleep(forTimeInterval: 0.005) }
        XCTAssertEqual(hardware.open, 0)
        XCTAssertEqual(hardware.routes.last, .inactive)
        XCTAssertNil(player.stats.error)
    }
}

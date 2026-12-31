import Combine
import XCTest
@testable import EternalMonitor

/// Recovery as the PC sees it: what the iPad asks for, through the real
/// connection, reassembler and decoder.
@MainActor
final class StreamRecoveryTests: XCTestCase {
    /// IDR P P P IDR P P P, as the encoder sends them.
    private func twoGOPs() throws -> [Data] {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "gop2_64x64", withExtension: "h264", subdirectory: "Fixtures"))
        let data = try Data(contentsOf: url)
        var starts: [(Int, Int)] = []
        var i = 0
        while i + 3 <= data.count {
            if data[i] == 0, data[i + 1] == 0, data[i + 2] == 1 { starts.append((i > 0 && data[i - 1] == 0 ? i - 1 : i, i + 3)); i += 3 } else { i += 1 }
        }
        var units: [Data] = []
        var pending = Data()
        for (n, start) in starts.enumerated() {
            pending.append(data[start.0..<(n + 1 < starts.count ? starts[n + 1].0 : data.count)])
            if [1, 5].contains(data[start.1] & 0x1F) { units.append(pending); pending = Data() }
        }
        return units
    }

    private func streaming(_ host: FakeUDPHost, hostCaps: UInt16 = 0, more: UInt32 = 0) async throws -> ConnectionManager {
        let manager = ConnectionManager()
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(hostCaps: hostCaps, more: more) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        let units = try twoGOPs()
        host.sendFrame(units[0], seq: 1, isKeyframe: true)
        // A stalled runner may take a while, so wait long enough to say how
        // long, but a first picture slower than 5 s is a regression.
        let sent = Date()
        try await until("streaming", seconds: 30) { manager.state == .connected }
        let firstPicture = Date().timeIntervalSince(sent)
        XCTAssertLessThan(firstPicture, 5, "the first picture took \(firstPicture) s")
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        return manager
    }

    func testAHeartbeatAloneDoesNotMakeTheFrozenPictureInteractive() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host, hostCaps: HelloAck.hostCapDeck)
        XCTAssertTrue(manager.deck.isConnected)
        try await until("lost heartbeats", seconds: 6) { manager.signalLost }
        XCTAssertFalse(manager.sessionHasControl)
        XCTAssertFalse(manager.deck.isConnected)
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        try await until("the PC answered", seconds: 2) { manager.pcRestarting }
        XCTAssertFalse(manager.sessionHasControl)
        XCTAssertFalse(manager.deck.isConnected)
        host.sendHeartbeat()
        host.sendFrame(try twoGOPs()[4], seq: 2, isKeyframe: true)
        try await until("the picture returned", seconds: 2) {
            manager.debugState.decodedFrames >= 2 && !manager.signalLost && manager.deck.isConnected
        }
        XCTAssertEqual(manager.state, .connected)
    }

    /// The video can be back before the heartbeat. The controls stay on.
    func testPicturesWithoutHeartbeatsKeepTheControls() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host, hostCaps: HelloAck.hostCapDeck)
        defer { manager.cancel() }
        var stops = 0
        let watch = manager.deck.$isConnected.dropFirst().sink { if !$0 { stops += 1 } }
        defer { watch.cancel() }
        host.sendHeartbeat()
        let frame = try twoGOPs()[4]
        for seq in 2...46 {
            try await Task.sleep(for: .milliseconds(100))
            host.sendFrame(frame, seq: UInt32(seq), isKeyframe: true)
        }
        try await until("the last picture", seconds: 2) { manager.debugState.decodedFrames == 46 }
        XCTAssertEqual(stops, 0)
        XCTAssertFalse(manager.signalLost)
    }

    /// A gap, and then the PC says that it is locked. It is still there, and
    /// its picture comes back once somebody unlocks it.
    func testALockedPCAfterAGapIsWaitedFor() async throws {
        let defaults = UserDefaults.standard
        let saved = defaults.object(forKey: "autoReconnect")
        defaults.set(false, forKey: "autoReconnect")
        defer { defaults.set(saved, forKey: "autoReconnect") }
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        defer { manager.cancel() }
        try await until("lost signal", seconds: 6) { manager.signalLost }
        let start = Date()
        while manager.state == .connected, Date().timeIntervalSince(start) < 11 {
            host.sendHeartbeat(notice: Heartbeat.noticePCLocked)
            try await Task.sleep(for: .milliseconds(350))
        }
        XCTAssertEqual(manager.state, .connected)
        XCTAssertTrue(manager.waitingForCapture)
        XCTAssertFalse(manager.sessionHasControl)
        host.sendHeartbeat()
        host.sendFrame(try twoGOPs()[4], seq: 2, isKeyframe: true)
        try await until("unlocked picture", seconds: 3) {
            manager.debugState.decodedFrames == 2 && !manager.signalLost && !manager.pcLocked
        }
        XCTAssertFalse(manager.picturePaused)
    }

    func testLinuxApprovalAfterAGapWaitsForThePickerAndTheNextPicture() async throws {
        let host = FakeUDPHost()
        let caps = HelloAck.hostCapKeyboard
        let manager = try await streaming(host, hostCaps: caps, more: HelloAck.moreLinux)
        defer { manager.cancel() }
        try await until("lost signal", seconds: 6) { manager.signalLost }
        let deadline = ContinuousClock.now + .seconds(11)
        while manager.state == .connected, ContinuousClock.now < deadline {
            host.sendHeartbeat(notice: Heartbeat.noticeLinuxApproval, hostCaps: caps, more: HelloAck.moreLinux)
            try await Task.sleep(for: .milliseconds(350))
        }
        XCTAssertEqual(manager.state, .connected)
        XCTAssertEqual(manager.linuxScreenNotice, Heartbeat.noticeLinuxApproval)
        XCTAssertTrue(manager.waitingForCapture)
        XCTAssertFalse(manager.sessionHasControl)
        host.sendHeartbeat(hostCaps: caps, more: HelloAck.moreLinux)
        host.sendFrame(try twoGOPs()[4], seq: 2, isKeyframe: true)
        try await until("approved picture", seconds: 3) {
            manager.debugState.decodedFrames == 2 && !manager.signalLost && manager.linuxScreenNotice == nil
        }
        XCTAssertFalse(manager.picturePaused)
        XCTAssertFalse(manager.waitingForCapture)
    }

    func testTwoShortBreaksGiveEverythingBackBothTimes() async throws {
        let defaults = UserDefaults.standard
        let old = ["keepScreenAwake", "controlPC", "playPCaudio"].map { ($0, defaults.object(forKey: $0)) }
        defer { for (key, value) in old { defaults.set(value, forKey: key) } }
        defaults.set(true, forKey: "keepScreenAwake")
        defaults.set(true, forKey: "controlPC")
        defaults.set(false, forKey: "playPCaudio")
        let host = FakeUDPHost()
        let manager = try await streaming(host, hostCaps: HelloAck.hostCapDeck)
        defer { manager.cancel() }
        XCTAssertTrue(manager.sessionHasControl)
        let frame = try twoGOPs()[4]
        for number in 2...3 {
            try await until("lost signal", seconds: 6) { manager.signalLost }
            XCTAssertFalse(manager.sessionHasControl)
            host.sendHeartbeat()
            host.sendFrame(frame, seq: UInt32(number), isKeyframe: true)
            try await until("back") {
                manager.debugState.decodedFrames == number && !manager.signalLost && manager.deck.isConnected
            }
            XCTAssertTrue(manager.sessionHasControl)
            XCTAssertTrue(StaysAwake.forPicture)
        }
    }

    func testRestartNoticeCanEndJustBeforeTheFiveSecondTimer() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        let units = try twoGOPs()
        host.sendFrame(units[1], seq: 2, isKeyframe: false)
        host.sendFrame(units[3], seq: 4, isKeyframe: false)
        try await until("the decoder is waiting") {
            manager.debugState.decodedFrames == 2 && manager.videoDecoder?.keyframeWaitUs != nil
        }
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        try await until("restart") { manager.pcRestarting }
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        try await until("approaching the decoder deadline") { (manager.videoDecoder?.keyframeWaitUs ?? 0) > 4_000_000 }
        host.sendHeartbeat()
        try await until("PC finished restarting") { !manager.pcRestarting }
        _ = await Task.detached { host.keyframeRequests(within: 0.4) }.value
        try await until("past the five-second timer") {
            (manager.videoDecoder?.keyframeWaitUs ?? 0) > 5_500_000 || manager.state != .connected
        }
        guard manager.state == .connected else { return XCTFail("the restarted PC was still answering") }
        let requests = await Task.detached { host.keyframeRequests(within: 1, count: 1) }.value
        XCTAssertEqual(requests, [.resume])
        host.sendFrame(units[4], seq: 5, isKeyframe: true)
        try await until("the next keyframe") { manager.videoDecoder?.keyframeWaitUs == nil }
        XCTAssertEqual(manager.state, .connected)
    }

    func testRestartWaitEndsEvenIfThePCNeverFinishesOrGoesSilent() async throws {
        for silent in [true, false] {
            let host = FakeUDPHost()
            let manager = try await streaming(host)
            defer { manager.cancel() }
            let units = try twoGOPs()
            host.sendFrame(units[1], seq: 2, isKeyframe: false)
            host.sendFrame(units[3], seq: 4, isKeyframe: false)
            try await until("the last good frame and then a gap") {
                manager.debugState.decodedFrames == 2 && manager.videoDecoder?.keyframeWaitUs != nil
            }
            let start = Date()
            host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
            let pulses = Task.detached {
                while !silent && !Task.isCancelled {
                    host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
                    try? await Task.sleep(for: .milliseconds(500))
                }
            }
            defer { pulses.cancel() }
            try await until("restart", seconds: 4) { manager.pcRestarting }
            try await until("the session ended", seconds: 11) { manager.state != .connected }
            let elapsed = Date().timeIntervalSince(start)
            XCTAssertTrue((silent ? 7.8...9.5 : 9.8...11.5).contains(elapsed), "silent=\(silent), waited \(elapsed)")
            XCTAssertEqual(manager.diagnostics.contains { $0.message.contains("heartbeats stopped") }, silent)
        }
    }

    func testLateRepairAppearsInTheLocalStreamLog() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host, hostCaps: HelloAck.hostCapNack)
        let frame = try twoGOPs()[0]
        let count = FakeUDPHost.datagrams(of: frame, seq: 1, isKeyframe: true).count
        host.sendLateRepair(of: frame, seq: 1)
        try await until("the duplicate arrived") { manager.debugState.datagramsReceived > count }
        manager.cancel()
        let report = await SupportDiagnostics.shared.report()
        let stream = try XCTUnwrap(report.split(separator: "\n").last { $0.contains("[stream] reason=disconnect=") })
        XCTAssertTrue(stream.contains("repair_after_delivery=1"))
        XCTAssertTrue(stream.contains("repair_already_present=0"))
        XCTAssertTrue(stream.contains("original_after_repair=0"))
    }

    func testFrozenPictureAsksThePCToRestartTheStream() async throws {
        // A frame is lost and nothing more arrives: after 2 s of frozen
        // picture the iPad sends Resume, which the PC answers with a keyframe
        // like any other request.
        let host = FakeUDPHost()
        _ = try await streaming(host)
        let units = try twoGOPs()
        host.sendFrame(units[1], seq: 2, isKeyframe: false)
        host.sendFrame(units[3], seq: 4, isKeyframe: false)
        let reasons = await Task.detached { host.keyframeRequests(within: 3.2) }.value
        XCTAssertEqual(reasons.first, .decodeError, "the hold asks for a keyframe at once")
        // Then every 600 ms; from 2 s each retry asks for a restart instead.
        let firstResume = try XCTUnwrap(reasons.firstIndex(of: .resume), "\(reasons)")
        XCTAssertGreaterThanOrEqual(firstResume, 3, "\(reasons)")
        XCTAssertTrue(reasons[..<firstResume].allSatisfy { $0 == .decodeError }, "\(reasons)")
    }

    func testAKeyframeAfterAHeartbeatGapOrRestartKeepsTheSession() async throws {
        for restart in [false, true] {
            let host = FakeUDPHost()
            let manager = try await streaming(host)
            let units = try twoGOPs()
            let session = manager.hostInfo?.sessionId
            host.sendHeartbeat(notice: restart ? Heartbeat.noticeRestarting : 0)
            host.sendFrame(units[1], seq: 2, isKeyframe: false)
            host.sendFrame(units[3], seq: 4, isKeyframe: false)
            let notices = Task.detached {
                while restart && !Task.isCancelled {
                    host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
                    try? await Task.sleep(for: .milliseconds(500))
                }
            }
            defer { notices.cancel(); manager.cancel() }
            try await until("waiting for a keyframe", seconds: 4) { manager.pictureRestoring || manager.pcRestarting }
            try await until("past the decoder timeout", seconds: 8) {
                (manager.videoDecoder?.keyframeWaitUs ?? 0) >= 5_600_000 || manager.state != .connected
            }
            guard manager.state == .connected else { return XCTFail("lost the session, restart = \(restart)") }
            XCTAssertEqual(manager.signalLost, !restart)
            notices.cancel()
            host.sendHeartbeat()
            host.sendFrame(units[4], seq: 5, isKeyframe: true)
            try await until("picture returned", seconds: 3) {
                manager.videoDecoder?.keyframeWaitUs == nil && !manager.signalLost && !manager.pcRestarting
            }
            XCTAssertEqual(manager.hostInfo?.sessionId, session)
        }
    }

    func testAHeldPictureReconnectsAtFiveSecondsThoughHeartbeatsArrive() async throws {
        // The PC keeps answering but no keyframe decodes. Resume asks the PC
        // for a keyframe like any other reason, so nothing is gained by
        // waiting: every PC, 0.3.4 or older, gets the 5 s reconnect.
        for hostCaps in [HelloAck.hostCapContiguousFrameSeq, 0] {
            let units = try twoGOPs()
            let host = FakeUDPHost()
            let manager = try await streaming(host, hostCaps: hostCaps)
            host.sendFrame(units[1], seq: 2, isKeyframe: false)
            host.sendFrame(units[3], seq: 4, isKeyframe: false)
            let lostAt = Date()
            let heartbeats = Task.detached {
                for _ in 0..<16 {
                    host.sendHeartbeat()
                    try? await Task.sleep(nanoseconds: 500_000_000)
                }
            }
            let requests = Task.detached { host.keyframeRequests(within: 4.5) }
            try await until("caps \(hostCaps): reconnects", seconds: 8) { manager.state != .connected }
            let heldFor = Date().timeIntervalSince(lostAt)
            heartbeats.cancel()
            XCTAssertTrue((4.8...6.5).contains(heldFor), "caps \(hostCaps): reconnected after \(heldFor) s")
            let asked = await requests.value
            XCTAssertTrue(asked.contains(.resume), "caps \(hostCaps): Resume is still sent: \(asked)")
            XCTAssertTrue(manager.diagnostics.contains { $0.message.contains("Picture held 5 s") }, "caps \(hostCaps)")
            XCTAssertFalse(manager.diagnostics.contains { $0.message.contains("heartbeats stopped") }, "caps \(hostCaps)")
            manager.cancel()
        }
    }

    /// The lock screen or a permission prompt holds the picture on the PC.
    /// Its heartbeats say so, and the iPad says so over the held picture,
    /// still connected, until a heartbeat says capture works again.
    func testALockedPCIsShownOverTheHeldPictureUntilItCapturesAgain() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        XCTAssertFalse(manager.pcLocked)
        host.sendHeartbeat(notice: Heartbeat.noticePCLocked)
        try await until("the PC says it is locked") { manager.pcLocked }
        XCTAssertEqual(manager.state, .connected)
        host.sendHeartbeat()
        try await until("the PC captures again") { !manager.pcLocked }
        // A notice this iPad doesn't know says nothing.
        host.sendHeartbeat(notice: 0xC8)
        try await Task.sleep(nanoseconds: 500_000_000)
        XCTAssertFalse(manager.pcLocked)
        host.sendHeartbeat(notice: Heartbeat.noticePCLocked)
        try await until("locked again") { manager.pcLocked }
        manager.cancel()
        XCTAssertFalse(manager.pcLocked, "the next session starts without it")
    }

    /// The PC restarts its stream and holds this session: once the picture
    /// has been held a moment, the iPad says so, still connected, and the
    /// first new frame clears it.
    func testARestartingPCIsShownOnceThePictureIsHeldAWhile() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        // The decoder can finish well before the main actor returns from
        // streaming(). Measure both ends on the clock the notice uses.
        let lastFrame = try XCTUnwrap(manager.lastFrameAt)
        var shownAt: TimeInterval?
        let watch = manager.$pcRestarting.first(where: { $0 }).sink { _ in
            shownAt = ProcessInfo.processInfo.systemUptime
        }
        defer { watch.cancel() }
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        try await Task.sleep(nanoseconds: 700_000_000)
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        try await until("the PC says it is restarting") { manager.pcRestarting }
        XCTAssertGreaterThanOrEqual(try XCTUnwrap(shownAt) - lastFrame, 1.3,
                                    "shown before the picture was held a moment")
        XCTAssertEqual(manager.state, .connected)
        // The restart is over: the first new frame clears it.
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        let units = try twoGOPs()
        host.sendFrame(units[4], seq: 5, isKeyframe: true)
        try await until("the picture is back") { !manager.pcRestarting }
        XCTAssertEqual(manager.state, .connected)
        manager.cancel()
        XCTAssertFalse(manager.pcRestarting, "the next session starts without it")
    }

    /// A quick restart, whose new frame comes before the picture was held a
    /// moment, shows nothing; nor does a notice that stops.
    func testAQuickRestartShowsNothing() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        try await Task.sleep(nanoseconds: 400_000_000)
        let units = try twoGOPs()
        host.sendFrame(units[4], seq: 5, isKeyframe: true)
        let deadline = Date().addingTimeInterval(2.5)
        while Date() < deadline {
            XCTAssertFalse(manager.pcRestarting, "a quick restart showed the pill")
            try await Task.sleep(nanoseconds: 50_000_000)
        }
        host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
        host.sendHeartbeat()
        try await Task.sleep(nanoseconds: 2_500_000_000)
        XCTAssertFalse(manager.pcRestarting, "a notice that stopped still showed")
    }

    /// A closed lid or screens that are off leave the PC nothing to
    /// capture. Its heartbeats say so, and the iPad says so over the held
    /// picture, still connected, until a display comes back.
    func testAPCWithNoDisplayIsShownOverTheHeldPictureUntilOneComesBack() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        XCTAssertFalse(manager.pcNoDisplay)
        host.sendHeartbeat(notice: Heartbeat.noticeNoDisplay)
        try await until("the PC says it has no display") { manager.pcNoDisplay }
        XCTAssertEqual(manager.state, .connected)
        XCTAssertFalse(manager.pcLocked)
        // Unlocking a PC that still has no display doesn't say it is locked.
        host.sendHeartbeat(notice: Heartbeat.noticePCLocked)
        try await until("locked instead") { manager.pcLocked && !manager.pcNoDisplay }
        host.sendHeartbeat(notice: Heartbeat.noticeNoDisplay)
        try await until("no display again") { manager.pcNoDisplay && !manager.pcLocked }
        host.sendHeartbeat()
        try await until("a display is back") { !manager.pcNoDisplay }
        host.sendHeartbeat(notice: Heartbeat.noticeNoDisplay)
        try await until("no display again") { manager.pcNoDisplay }
        manager.cancel()
        XCTAssertFalse(manager.pcNoDisplay, "the next session starts without it")
    }

    /// The PC chose Second screen, but its Windows can't run it, so it
    /// mirrors. Its heartbeats say why for a few seconds, and the iPad says
    /// so over the working picture until they stop.
    func testAPCThatNeedsWindows11ForSecondScreenSaysSoWhileItMirrors() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        XCTAssertFalse(manager.secondScreenNeedsWindows11)
        host.sendHeartbeat(notice: Heartbeat.noticeSecondScreenNeedsWindows11)
        try await until("the PC says Second screen needs Windows 11") { manager.secondScreenNeedsWindows11 }
        XCTAssertEqual(manager.state, .connected)
        XCTAssertFalse(manager.pcLocked || manager.pcNoDisplay)
        host.sendHeartbeat()
        try await until("the notice ends") { !manager.secondScreenNeedsWindows11 }
        host.sendHeartbeat(notice: Heartbeat.noticeSecondScreenNeedsWindows11)
        try await until("said again") { manager.secondScreenNeedsWindows11 }
        manager.cancel()
        XCTAssertFalse(manager.secondScreenNeedsWindows11, "the next session starts without it")
    }

    /// Windows moved the PC's screen to the graphics card EternalMonitor
    /// doesn't run on, mid-stream. Its heartbeats say so, which screen, and
    /// the iPad says so over the held picture until the PC captures again.
    /// A locked PC's notice still comes first.
    func testAPCThatCantCaptureFromItsGraphicsCardIsShownOverTheHeldPicture() async throws {
        let host = FakeUDPHost()
        let manager = try await streaming(host)
        XCTAssertNil(manager.pcGraphicsCard)
        host.sendHeartbeat(notice: Heartbeat.noticeUnsupportedGPU)
        try await until("the PC says why") { manager.pcGraphicsCard == .screen }
        XCTAssertEqual(manager.state, .connected)
        XCTAssertFalse(manager.pcLocked || manager.pcNoDisplay)
        host.sendHeartbeat(notice: Heartbeat.noticeSecondScreenUnsupportedGPU)
        try await until("the second screen failed too") { manager.pcGraphicsCard == .secondScreen }
        host.sendHeartbeat(notice: Heartbeat.noticePCLocked)
        try await until("locked instead") { manager.pcLocked && manager.pcGraphicsCard == nil }
        host.sendHeartbeat()
        try await until("the PC captures again") { !manager.pcLocked && manager.pcGraphicsCard == nil }
        host.sendHeartbeat(notice: Heartbeat.noticeUnsupportedGPU)
        try await until("again") { manager.pcGraphicsCard == .screen }
        manager.cancel()
        XCTAssertNil(manager.pcGraphicsCard, "the next session starts without it")
    }

    func testContiguousNumberingRevealsALostReopenKeyframe() async throws {
        // The PC reopened its encoder and its new keyframe (seq 2) was lost;
        // the new encoder's first P-frame continues the codec's count. A PC
        // advertising contiguous numbering lets the gap show it.
        let units = try twoGOPs()
        let numbered = FakeUDPHost()
        _ = try await streaming(numbered, hostCaps: HelloAck.hostCapContiguousFrameSeq)
        numbered.sendFrame(units[5], seq: 3, isKeyframe: false)
        let asked = await Task.detached { numbered.keyframeRequests(within: 1) }.value
        XCTAssertEqual(asked.first, .decodeError)

        let captured = FakeUDPHost()
        _ = try await streaming(captured)
        captured.sendFrame(units[5], seq: 3, isKeyframe: false)
        let quiet = await Task.detached { captured.keyframeRequests(within: 1) }.value
        XCTAssertEqual(quiet, [], "a 0.3.1 PC's numbers skip on their own")
    }

    // MARK: - A lost frame through the reassembler

    /// Sends `frame` as frames `seqs`, 100 ms apart, off the main actor,
    /// until cancelled.
    private func stream(_ host: FakeUDPHost, _ frame: Data, seqs: ClosedRange<UInt32>) -> Task<Void, Never> {
        Task.detached {
            for seq in seqs where !Task.isCancelled {
                host.sendFrame(frame, seq: seq, isKeyframe: false)
                try? await Task.sleep(nanoseconds: 100_000_000)
            }
        }
    }

    private func until(_ description: String, seconds: Double = 5, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    /// Requests about 600 ms apart: past the PC's 500 ms limit, well inside a second.
    private func assertRetrySpacing(_ requests: [(reason: KeyframeReason, at: Date)], file: StaticString = #filePath,
                                    line: UInt = #line) {
        XCTAssertGreaterThanOrEqual(requests.count, 2, "\(requests.map(\.reason))", file: file, line: line)
        for (earlier, later) in zip(requests, requests.dropFirst()) {
            let gap = later.at.timeIntervalSince(earlier.at)
            XCTAssertTrue((0.45...1.1).contains(gap), "retry \(gap) s after the last", file: file, line: line)
        }
    }

    /// One P-frame loses a fragment and the reassembler drops it (without
    /// repair, 100 ms after its latest fragment). The frames after it would
    /// decode against a missing reference (-12909, smeared blocks): none is
    /// shown, the last picture stays, keyframe requests repeat until the next
    /// IDR, and that IDR ends the hold. A 0.3.4 PC's contiguous numbering
    /// and a 0.3.3 PC's H.264 frame_num both reveal the loss.
    ///
    /// Each step waits for the iPad's own requests, not for a fixed time.
    /// Frames sent right behind the lost one let the reassembler and the
    /// decoder see the loss within a millisecond on two queues, and the
    /// first to ask sets the reason of the one request the 500 ms spacing
    /// lets out. An IDR sent after a fixed run of frames came after the
    /// 2 s Resume on a loaded runner (CI run 40969597183).
    func testALostPFrameHoldsThePictureAndAsksUntilTheNextIDR() async throws {
        for hostCaps in [HelloAck.hostCapContiguousFrameSeq, 0] {
            let units = try twoGOPs()
            let host = FakeUDPHost()
            let manager = try await streaming(host, hostCaps: hostCaps)
            host.sendFrame(units[1], seq: 2, isKeyframe: false)
            try await until("the P-frame before the loss is shown") { manager.debugState.decodedFrames == 2 }

            host.sendFirstFragment(units[2], seq: 3)
            // Nothing newer has come, so only the reassembler sees the loss.
            let dropped = await Task.detached { host.keyframeRequests(within: 3, count: 1) }.value
            XCTAssertEqual(dropped, [.gapLoss], "caps \(hostCaps): the reassembler asks as it drops the frame")
            // Past the spacing, so the held decoder's first request goes out too.
            try await Task.sleep(nanoseconds: 600_000_000)
            let following = stream(host, units[3], seqs: 4...20)
            // At once, then 600-700 ms apart: the third comes after 1.2 s.
            let held = await Task.detached { host.timedKeyframeRequests(within: 4, count: 3) }.value
            following.cancel()
            XCTAssertEqual(manager.debugState.decodedFrames, 2, "caps \(hostCaps): no frame after the loss is shown")
            XCTAssertNotNil(manager.videoDecoder?.keyframeWaitUs, "caps \(hostCaps): the last picture is held")
            try await until("caps \(hostCaps): Restoring the picture after 1 s") { manager.pictureRestoring }
            XCTAssertEqual(held.map(\.reason), [KeyframeReason](repeating: .decodeError, count: 3),
                           "caps \(hostCaps): asked at once, then again")
            assertRetrySpacing(held)

            // Before the next request is due, 600 ms after the last. A frame
            // the stream still sends after it is older and is ignored.
            host.sendFrame(units[4], seq: 21, isKeyframe: true)
            await following.value
            let resumed = stream(host, units[5], seqs: 22...22)
            await resumed.value
            try await until("caps \(hostCaps): the IDR and the frame after it are shown") {
                manager.debugState.decodedFrames == 4
            }
            let after = await Task.detached { host.keyframeRequests(within: 1.2) }.value
            XCTAssertEqual(after, [], "caps \(hostCaps): the IDR ends the requests")
            XCTAssertNil(manager.videoDecoder?.keyframeWaitUs)
            try await until("caps \(hostCaps): the note goes") { !manager.pictureRestoring }
            XCTAssertFalse(manager.diagnostics.contains { $0.category == "decode" && $0.message.contains("-12909") },
                           "caps \(hostCaps): nothing was decoded against the missing frame")
            manager.cancel()
        }
    }

    /// The session's first IDR is lost: the P-frames that arrive instead
    /// are not decoded, and each 600 ms one of them asks again until an IDR
    /// comes and the picture starts.
    func testALostFirstIDRIsAskedForUntilOneArrives() async throws {
        let units = try twoGOPs()
        let host = FakeUDPHost()
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(hostCaps: HelloAck.hostCapContiguousFrameSeq) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")

        let dependents = stream(host, units[1], seqs: 2...16)
        let asked = await Task.detached { host.timedKeyframeRequests(within: 1.6) }.value
        XCTAssertEqual(manager.debugState.decodedFrames, 0)
        XCTAssertEqual(manager.state, .connecting)
        XCTAssertTrue(asked.allSatisfy { $0.reason == .decodeError }, "\(asked.map(\.reason))")
        assertRetrySpacing(asked)
        await dependents.value

        host.sendFrame(units[4], seq: 17, isKeyframe: true)
        try await until("the IDR starts the picture") { manager.state == .connected }
        XCTAssertEqual(manager.debugState.decodedFrames, 1)
        let after = await Task.detached { host.keyframeRequests(within: 1) }.value
        XCTAssertEqual(after, [])
    }

    func testIncompleteFirstKeyframesThenOneWholePicture() async throws {
        let host = FakeUDPHost()
        let manager = ConnectionManager()
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession() }.value
        XCTAssertTrue(accepted)
        let keyframe = try FakeUDPHost.keyframe()
        for seq in UInt32(1)...6 {
            host.sendKeyframeMissingLastPiece(keyframe, seq: seq)
            try await Task.sleep(for: .milliseconds(110))
        }
        XCTAssertGreaterThan(manager.debugState.datagramsReceived, 0)
        XCTAssertEqual(manager.debugState.assembledFrames, 0)
        XCTAssertEqual(manager.debugState.decodedFrames, 0)
        host.sendFrame(keyframe, seq: 7, isKeyframe: true)
        try await until("the first complete frame") { manager.state == .connected }
        let timing = try XCTUnwrap(manager.diagnostics.first { $0.message.hasPrefix("First frame decoded successfully") })
        for step in ["first_datagram_ms=", "first_assembly_ms=", "first_decode_ms="] {
            XCTAssertTrue(timing.message.contains(step), timing.message)
        }
    }

    func testARestartCanDelayTheFirstFrameOnlyOnce() async throws {
        for recovers in [true, false] {
            let host = FakeUDPHost()
            let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 1.5))
            defer { manager.cancel() }
            manager.connect(host: "127.0.0.1", port: host.port)
            let accepted = await Task.detached { host.acceptSession() }.value
            XCTAssertTrue(accepted)
            try await until("the handshake") { manager.hostInfo != nil }
            let notices = Task.detached {
                while !Task.isCancelled {
                    host.sendHeartbeat(notice: Heartbeat.noticeRestarting)
                    try? await Task.sleep(for: .milliseconds(200))
                }
            }
            defer { notices.cancel() }
            try await Task.sleep(for: .seconds(2))
            XCTAssertEqual(manager.state, .connecting)
            if recovers {
                notices.cancel()
                host.sendHeartbeat()
                host.sendKeyframe(try FakeUDPHost.keyframe())
                try await until("a picture after restart", seconds: 2) { manager.state == .connected }
            } else {
                try await until("the restart has a limit", seconds: 2) { manager.state == .disconnected }
                XCTAssertNotNil(manager.problem)
            }
        }
    }

    /// Video arrives but no frame ever completes, as when every full-size
    /// datagram is lost: 2 s on, the iPad logs the missing fragments and
    /// asks for a fresh keyframe with reason Startup, which the PC logs,
    /// besides the requests the dropped frames make.
    func testAFirstFrameThatNeverCompletesAsksForAFreshKeyframe() async throws {
        let host = FakeUDPHost()
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession() }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        let fragments = Task.detached {
            for seq in UInt32(1)...80 where !Task.isCancelled {
                host.sendFirstFragment(Data([0, 0, 0, 1, 0x65]), seq: seq)
                try? await Task.sleep(nanoseconds: 100_000_000)
            }
        }
        defer { fragments.cancel() }
        let reasons = await Task.detached { host.keyframeRequests(within: 8) { $0 == .startup } }.value
        XCTAssertEqual(reasons.last, .startup, "\(reasons)")
        try await until("logged") {
            manager.diagnostics.contains { $0.category == "assembly" && $0.message.hasPrefix(
                "Video arrives but no frame completed in 2 s; asked the PC for a fresh keyframe: seq=") }
        }
        let logged = manager.diagnostics.first { $0.message.hasPrefix("Video arrives") }
        XCTAssertEqual(logged?.level, .warning)
        XCTAssertTrue(logged?.message.contains(" dropped with 1/2 fragments, missing 1") == true, logged?.message ?? "")
        XCTAssertEqual(manager.state, .connecting)
    }
}

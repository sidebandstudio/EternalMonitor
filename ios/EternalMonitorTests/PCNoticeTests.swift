import Combine
import XCTest
@testable import EternalMonitor

/// What a session's PC tells this iPad about itself beyond the stream.
@MainActor
final class PCNoticeTests: XCTestCase {
    override func setUp() async throws {
        for (key, value) in ["controlPC": true, "drawingMode": false, "onlyDeck": false] {
            let saved = UserDefaults.standard.object(forKey: key)
            addTeardownBlock { UserDefaults.standard.set(saved, forKey: key) }
            UserDefaults.standard.set(value, forKey: key)
        }
    }

    private func until(_ description: String, seconds: Double = 10, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    /// One session with `host`, whose HELLO_ACK carries `caps`.
    private func session(_ manager: ConnectionManager, _ host: FakeUDPHost, caps: UInt16) async throws {
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(hostCaps: caps) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("accepted") { manager.hostInfo?.hostCaps == caps }
        manager.cancel()
    }

    /// A PC that couldn't reach Apple's USB service (Apple Devices not
    /// running or not installed) leaves the bit out of its HELLO_ACK. It is
    /// kept for that PC after the session, and cleared by the same PC's
    /// next session once the service is back.
    func testTheSightingClearsWhenThePCsServiceRecovers() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        XCTAssertNil(manager.appleDevicesUnreachable, "nothing known before a session")
        let host = FakeUDPHost()
        let before = Date()
        try await session(manager, host, caps: 0)
        let sighting = try XCTUnwrap(manager.appleDevicesUnreachable)
        XCTAssertEqual(sighting.target, "127.0.0.1:\(host.port)")
        XCTAssertTrue(sighting.applies(now: Date()))
        XCTAssertGreaterThanOrEqual(sighting.at, before)

        try await session(manager, host, caps: HelloAck.hostCapUSB)
        XCTAssertNil(manager.appleDevicesUnreachable)
    }

    func testLinuxAndTouchStayIndependentOfPencilHoldsAsCapabilitiesChange() async throws {
        let manager = ConnectionManager()
        defer { manager.cancel() }
        let host = FakeUDPHost()
        let pen = HelloAck.hostCapPen
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(hostCaps: pen, more: HelloAck.moreLinux) }.value
        XCTAssertTrue(accepted)
        try await until("Linux") { manager.sessionKind == .linux }
        XCTAssertTrue(manager.sessionHasPen)
        XCTAssertFalse(manager.sessionHasTouchscreen)
        XCTAssertFalse(manager.hostSupportsPencilHold)
        XCTAssertFalse(manager.sessionHasPencilHold)

        let all = HelloAck.moreTouch | HelloAck.morePencilHold | HelloAck.moreLinux
        for (more, linux, touch) in [(HelloAck.morePencilHold, false, false),
                                     (HelloAck.moreTouch, false, true), (all, true, true),
                                     (HelloAck.moreLinux, true, false), (0, false, false)] {
            host.sendHeartbeat(framesSent: 0, hostCaps: pen, more: more)
            try await until("live flags \(more)") { manager.hostInfo?.more == more }
            XCTAssertEqual(manager.sessionKind, linux ? .linux : .windows)
            XCTAssertEqual(manager.sessionHasTouchscreen, touch)
            let holds = more == HelloAck.morePencilHold || more == all
            XCTAssertEqual(manager.hostSupportsPencilHold, holds)
            XCTAssertEqual(manager.sessionHasPencilHold, holds)
            XCTAssertTrue(manager.sessionHasPen)
        }
    }

    func testLinuxWaitsForPermissionAndUsesThePortTheHostSees() async throws {
        let manager = ConnectionManager()
        defer { manager.cancel() }
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(more: HelloAck.moreLinux) }.value
        XCTAssertTrue(accepted)
        XCTAssertEqual(host.lastHello?.listenPort, 0, "UDP replies must cross port translation")
        try await until("Linux") { manager.sessionKind == .linux }
        XCTAssertNil(manager.appleDevicesUnreachable)
        XCTAssertFalse(manager.sessionHasControl || manager.sessionHasAudio)
        let controls = HelloAck.hostCapKeyboard | HelloAck.hostCapAudio
        for notice in [Heartbeat.noticeLinuxApproval, Heartbeat.noticeLinuxStopped] {
            host.sendHeartbeat(notice: notice, framesSent: 0, hostCaps: controls, more: HelloAck.moreLinux)
            try await until("screen request") { manager.linuxScreenNotice == notice }
            XCTAssertFalse(manager.sessionHasControl)
            XCTAssertFalse(manager.screenIsSettled)
        }
        host.sendHeartbeat(framesSent: 0, hostCaps: controls, more: HelloAck.moreLinux | HelloAck.moreTouch)
        try await until("approved") { manager.sessionHasControl && manager.sessionHasTouchscreen }
        XCTAssertNil(manager.linuxScreenNotice)
        XCTAssertTrue(manager.sessionHasKeyboard && manager.sessionHasAudio)
        XCTAssertFalse(manager.sessionHasPen)
        host.sendHeartbeat(notice: Heartbeat.noticeLinuxStopped, framesSent: 0,
                           hostCaps: controls, more: HelloAck.moreLinux)
        try await until("stopped") { manager.linuxScreenNotice != nil }
        manager.cancel()
        XCTAssertNil(manager.linuxScreenNotice)
    }

    func testLinuxPickerCanOutliveTheFirstFrameDeadlineOnlyWhileTheHostAnswers() async throws {
        var timing = ConnectionManager.Timing()
        timing.connectTimeoutSeconds = 2
        let manager = ConnectionManager(timing: timing)
        defer { manager.cancel() }
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(more: HelloAck.moreLinux) }.value
        XCTAssertTrue(accepted)
        try await until("Linux") { manager.sessionKind == .linux }
        for _ in 0..<6 {
            host.sendHeartbeat(notice: Heartbeat.noticeLinuxApproval, framesSent: 0,
                               hostCaps: 0, more: HelloAck.moreLinux)
            try await Task.sleep(for: .milliseconds(450))
            XCTAssertEqual(manager.linuxScreenNotice, Heartbeat.noticeLinuxApproval)
            XCTAssertEqual(manager.state, .connecting)
        }
        // With no more replies the same deadline must still end this attempt.
        try await until("no answer") { manager.state != .connecting }
    }

    /// Fingers are a touchscreen's only while the PC says that it takes them.
    func testFingersGoToAPCThatTakesThem() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(hostCaps: HelloAck.hostCapPen) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("accepted") { manager.hostInfo != nil }
        func numbers(_ number: UInt32, copies: Int) async -> [UInt32] {
            let finger = Finger(contact: 1, phase: .down, xNorm: 5, yNorm: 6, radius: 7)
            manager.sendFingers(Fingers(number: number, clientTimeUs: 1, fingers: [finger]), again: copies == 2)
            return await Task.detached {
                host.receivedMessages(within: 0.7).compactMap { if case .fingers(let said) = $0 { said.number } else { nil } }
            }.value
        }
        XCTAssertFalse(manager.sessionHasTouchscreen, "an older PC says nothing of it")
        let old = await numbers(1, copies: 2)
        XCTAssertEqual(old, [])

        host.sendHeartbeat(framesSent: 0, hostCaps: HelloAck.hostCapPen, more: HelloAck.moreTouch)
        try await until("a touchscreen") { manager.sessionHasTouchscreen }
        let edge = await numbers(2, copies: 2), moved = await numbers(3, copies: 1)
        XCTAssertEqual([edge, moved], [[2, 2], [3]])

        // Windows gave no touch device.
        host.sendHeartbeat(framesSent: 0, hostCaps: HelloAck.hostCapPen)
        try await until("a mouse again") { !manager.sessionHasTouchscreen }
        let refused = await numbers(4, copies: 2)
        XCTAssertEqual(refused, [])
    }

    /// Drawing mode and the graphics tablet have only the Pencil, whatever the
    /// PC offers.
    func testNoTouchscreenWhereOnlyThePencilWorks() async throws {
        let saved = UserDefaults.standard.object(forKey: "drawingMode")
        addTeardownBlock { UserDefaults.standard.set(saved, forKey: "drawingMode") }
        for (name, drawing, caps) in [("drawing", true, HelloAck.hostCapPen),
                                      ("tablet", false, HelloAck.hostCapPen | HelloAck.hostCapTablet)] {
            UserDefaults.standard.set(drawing, forKey: "drawingMode")
            let manager = ConnectionManager()
            defer { manager.cancel() }
            let host = FakeUDPHost()
            manager.connect(host: "127.0.0.1", port: host.port)
            let accepted = await Task.detached { host.acceptSession(hostCaps: caps) }.value
            XCTAssertTrue(accepted, name)
            try await until("accepted: \(name)") { manager.hostInfo != nil }
            host.sendHeartbeat(framesSent: 0, hostCaps: caps, more: HelloAck.moreTouch)
            try await until("offered: \(name)") { manager.hostInfo?.more == HelloAck.moreTouch }
            XCTAssertTrue(manager.sessionWantsInput, name)
            XCTAssertFalse(manager.sessionHasTouchscreen, name)
        }
    }

    /// A Mac's controls come and go with what it says works, during one
    /// session; what this iPad sends follows.
    func testAMacsControlsFollowItsHeartbeats() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let blocked = HelloAck.hostCapMac
        let working = blocked | HelloAck.hostCapKeyboard | HelloAck.hostCapPen
        let accepted = await Task.detached { host.acceptSession(hostCaps: blocked) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        XCTAssertNotEqual((host.lastHello?.featureCaps ?? 0) & Hello2.featureLiveHostCaps, 0)
        try await until("accepted") { manager.hostInfo?.hostCaps == blocked }
        XCTAssertTrue(manager.sessionHostIsMac)
        XCTAssertTrue(manager.sessionWantsInput)
        XCTAssertFalse(manager.sessionHasControl || manager.sessionHasKeyboard || manager.sessionHasPen
            || manager.sessionHasAudio)

        // Accessibility is given: everything shows, and a key goes out.
        let key = WireInputEvent(kind: 4, phase: 0, buttons: 0, eventId: 0, xNorm: 0, yNorm: 0,
                                 keycode: 0x04, clientTimeUs: 0)
        manager.sendInputs([key])
        host.sendHeartbeat(framesSent: 0, hostCaps: working)
        try await until("in control") { manager.sessionHasControl }
        XCTAssertTrue(manager.sessionHasKeyboard && manager.sessionHasPen)
        manager.sendInputs([key])
        let keys = await Task.detached {
            host.receivedMessages(within: 1).filter { if case .inputEvent = $0 { true } else { false } }
        }.value
        XCTAssertFalse(keys.isEmpty, "a key once the Mac takes them")

        // A heartbeat that doesn't say changes nothing.
        host.sendHeartbeat(notice: Heartbeat.noticePCLocked)
        try await until("locked") { manager.pcLocked }
        XCTAssertTrue(manager.sessionHasControl)

        // Taken away again, and Screen Recording with it.
        host.sendHeartbeat(notice: Heartbeat.noticeScreenRecordingOff, framesSent: 0, hostCaps: blocked)
        try await until("no control") { !manager.sessionHasControl }
        XCTAssertTrue(manager.macNeedsScreenRecording)
        XCTAssertFalse(manager.screenIsSettled, "the tour waits for the Mac's own picture")
        XCTAssertFalse(manager.pcLocked || manager.sessionHasKeyboard)
        manager.cancel()
        XCTAssertFalse(manager.macNeedsScreenRecording, "the next session starts without it")
    }

    /// While its stream restarts, a PC doesn't say what works: the Pencil,
    /// keyboard and sound stay, and a stroke's end still goes out.
    func testARestartTakesNothingAway() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let caps = HelloAck.hostCapMac | HelloAck.hostCapKeyboard | HelloAck.hostCapPen | HelloAck.hostCapAudio
        let accepted = await Task.detached { host.acceptSession(hostCaps: caps) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("accepted") { manager.hostInfo?.hostCaps == caps }
        var pencil = PencilRelayMachine()
        let tip = PencilReading(point: .init(x: 100, y: 100), force: 1, maximumForce: 4,
                                altitude: 1, azimuth: 0, timeUs: 1)
        manager.sendInputs(pencil.began(tip))

        host.sendHeartbeat(notice: Heartbeat.noticeRestarting, framesSent: 1)
        host.sendHeartbeat(notice: Heartbeat.noticePCLocked, framesSent: 1)
        try await until("both heard") { manager.pcLocked }
        XCTAssertEqual(manager.hostInfo?.hostCaps, caps)
        XCTAssertTrue(manager.sessionHasPen && manager.sessionHasKeyboard && manager.sessionHasAudio)
        manager.sendInputs(pencil.ended(nil, cancelled: false))
        let phases = await Task.detached {
            host.receivedMessages(within: 1).compactMap { message -> UInt8? in
                if case .inputEvent(let event) = message, event.inputVer == 2 { event.phase } else { nil }
            }
        }.value
        XCTAssertEqual(phases.first, 0, "the tip went down")
        XCTAssertEqual(phases.last, 2, "and came up")
    }

    /// A PC never says it is a Mac: touch works whatever else it can do.
    func testAPCKeepsTouchWithoutAKeyboard() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached { host.acceptSession(hostCaps: HelloAck.hostCapAudio) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("accepted") { manager.hostInfo != nil }
        XCTAssertTrue(manager.sessionHasControl && manager.sessionHasAudio)
        XCTAssertFalse(manager.sessionHostIsMac || manager.sessionHasKeyboard)
    }

    /// Connecting to another PC drops what the last one said, at once and
    /// whether or not the new one answers.
    func testSwitchingPCsDropsTheOtherPCsSighting() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        let first = FakeUDPHost()
        try await session(manager, first, caps: 0)
        XCTAssertNotNil(manager.appleDevicesUnreachable)

        let second = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: second.port)
        XCTAssertNil(manager.appleDevicesUnreachable, "another PC's sighting")
        manager.cancel()
        XCTAssertNil(manager.appleDevicesUnreachable)

        // The same PC again keeps it until that PC answers.
        try await session(manager, first, caps: 0)
        manager.connect(host: "127.0.0.1", port: first.port)
        XCTAssertNotNil(manager.appleDevicesUnreachable)
        manager.cancel()
    }

    /// Apple Devices is a Windows app. A Mac needs none.
    func testAMacWithoutItsUSBServiceIsNotSentToTheMicrosoftStore() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        try await session(manager, FakeUDPHost(), caps: HelloAck.hostCapMac)
        XCTAssertNil(manager.appleDevicesUnreachable)
    }

    /// A sighting is one sample: it applies from when it was seen until it
    /// expires, and not under a clock set back.
    func testASightingGoesStale() {
        let at = Date(timeIntervalSince1970: 1_000_000)
        let until = at + ConnectionManager.AppleDevicesSighting.lifetime
        let sighting = ConnectionManager.AppleDevicesSighting(target: "192.168.1.20:9876", at: at, until: until)
        XCTAssertTrue(sighting.applies(now: at))
        XCTAssertTrue(sighting.applies(now: until - 1))
        XCTAssertFalse(sighting.applies(now: until))
        XCTAssertFalse(sighting.applies(now: at - 60), "a clock set back")
    }

    /// The Connect screen may sit idle after the session: the published
    /// hint goes by itself when it expires, with nothing else happening.
    func testThePublishedHintExpiresByItself() async throws {
        let seen = Date(timeIntervalSince1970: 2_000_000)
        var timing = ConnectionManager.Timing()
        timing.appleDevicesNoteSeconds = 0.5
        let manager = ConnectionManager(timing: timing)
        manager.now = { seen }
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        var published: [ConnectionManager.AppleDevicesSighting?] = []
        let watch = manager.$appleDevicesUnreachable.dropFirst().sink { published.append($0) }
        defer { watch.cancel() }

        try await session(manager, FakeUDPHost(), caps: 0)
        let sighting = try XCTUnwrap(manager.appleDevicesUnreachable)
        XCTAssertEqual(sighting.at, seen)
        XCTAssertEqual(sighting.until, seen + 0.5)
        try await until("expired", seconds: 10) { manager.appleDevicesUnreachable == nil }
        XCTAssertEqual(published.last, .some(nil), "the change was published: \(published)")
        XCTAssertEqual(USBStatusText.describe("USB: waiting for a cable",
                                              appleDevicesUnreachable: manager.appleDevicesUnreachable != nil),
                       USBStatusText.describe("USB: waiting for a cable"))
    }

    /// Back in the foreground the sighting is checked against the clock,
    /// since a suspended app's timer may have missed its time.
    func testComingBackChecksTheClock() async throws {
        var clock = Date(timeIntervalSince1970: 3_000_000)
        let manager = ConnectionManager()
        manager.now = { clock }
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        try await session(manager, FakeUDPHost(), caps: 0)
        let sighting = try XCTUnwrap(manager.appleDevicesUnreachable)
        XCTAssertEqual(sighting.until, clock + ConnectionManager.AppleDevicesSighting.lifetime)

        clock = sighting.until - 60
        manager.recheckAppleDevicesSighting()
        XCTAssertEqual(manager.appleDevicesUnreachable, sighting, "a minute left")
        clock = sighting.until
        manager.recheckAppleDevicesSighting()
        XCTAssertNil(manager.appleDevicesUnreachable)
    }
}

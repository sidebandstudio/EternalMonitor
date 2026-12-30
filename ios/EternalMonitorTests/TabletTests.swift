import XCTest
@testable import EternalMonitor

final class TabletLayoutTests: XCTestCase {
    func testPositionAndAspectSurviveResizingAndRotation() {
        let display = CGSize(width: 1920, height: 1080)
        let pad = CGSize(width: 800, height: 600)
        var layout = TabletLayout()
        XCTAssertEqual(layout.rect(in: pad, display: display), CGRect(x: 0, y: 75, width: 800, height: 450))
        layout.scale = 0.5
        layout.horizontal = 1
        layout.vertical = 0
        XCTAssertEqual(layout.rect(in: pad, display: display), CGRect(x: 400, y: 0, width: 400, height: 225))
        let tall = CGSize(width: 1080, height: 1920)
        XCTAssertEqual(layout.rect(in: pad, display: tall), CGRect(x: 631.25, y: 0, width: 168.75, height: 300))
        layout.matchDisplay = false
        XCTAssertEqual(layout.rect(in: pad, display: tall), CGRect(x: 400, y: 0, width: 400, height: 300))
        XCTAssertEqual(layout.rect(in: pad, display: .zero), .zero)
        XCTAssertEqual(layout.rect(in: .zero, display: display), .zero)
    }

    func testBadPreferencesCannotMoveTheAreaOffscreen() {
        let layout = TabletLayout(scale: -1, horizontal: 10, vertical: -10, matchDisplay: false)
        let pad = CGSize(width: 800, height: 600)
        XCTAssertEqual(layout.rect(in: pad, display: pad), CGRect(x: 640, y: 0, width: 160, height: 120))
    }

    func testAbsoluteCoordinatesRejectOutsidePressAndClampRelease() throws {
        let bounds = CGRect(x: 100, y: 50, width: 400, height: 200)
        let start = try XCTUnwrap(TabletLayout.point(CGPoint(x: 100, y: 50), in: bounds, clamp: false))
        XCTAssertEqual(start, .init(x: 0, y: 0))
        XCTAssertEqual(TabletLayout.point(CGPoint(x: 300, y: 150), in: bounds, clamp: false), .init(x: 32768, y: 32768))
        let outside = CGPoint(x: 520, y: 260)
        XCTAssertNil(TabletLayout.point(outside, in: bounds, clamp: false))
        XCTAssertEqual(TabletLayout.point(outside, in: bounds, clamp: true), .init(x: .max, y: .max))
        XCTAssertNil(TabletLayout.point(.zero, in: .zero, clamp: true))
        XCTAssertNil(TabletLayout.point(CGPoint(x: CGFloat.nan, y: 70), in: bounds, clamp: true))
    }

    func testFingerAndMouseFallbackReleaseWhenTheAreaMovesOrContactEnds() {
        let point = PencilReading(point: .init(x: 8400, y: 900), force: 0, maximumForce: 0,
                                  altitude: .pi / 2, azimuth: 0, timeUs: 10)
        for tool in [TabletTool.pencil, .finger] {
            for cancelled in [false, true] {
                var relay = PencilRelayMachine()
                let down = relay.began(point)
                let up = cancelled ? relay.cancel() : relay.ended(point, cancelled: false)
                let events = (down + up + relay.cancel()).compactMap { tool.packet($0, nativePen: false, moveOnly: false) }
                XCTAssertEqual(events.map(\.kind), [2, 2])
                XCTAssertEqual(events.map(\.phase), [0, cancelled ? 3 : 2])
                XCTAssertEqual(events.map(\.xNorm), [8400, 8400])
            }
        }
    }

    func testPencilPressureAndHoverAndImmediateMouseFallback() throws {
        let sample = PencilReading(point: .init(x: 1, y: 2), force: 1, maximumForce: 2,
                                   altitude: .pi / 4, azimuth: 0, timeUs: 17)
        let down = sample.event(phase: 0, contact: true)
        XCTAssertEqual(TabletTool.pencil.packet(down, nativePen: true, moveOnly: false), down)
        XCTAssertEqual(down.pressureX1000, 500)
        XCTAssertEqual(down.tiltX, 45)
        let hover = sample.event(phase: 1, contact: false)
        XCTAssertEqual(TabletTool.pencil.packet(hover, nativePen: true, moveOnly: false), hover)
        XCTAssertEqual(TabletTool.pencil.packet(hover, nativePen: false, moveOnly: false)?.kind, 6)
        XCTAssertNil(TabletTool.pencil.packet(sample.event(phase: 2, contact: false), nativePen: false, moveOnly: false))
        for mouse in [TabletTool.pencil.packet(down, nativePen: false, moveOnly: false), TabletTool.finger.packet(down, nativePen: true, moveOnly: false)] {
            let event = try XCTUnwrap(mouse)
            XCTAssertEqual(event.kind, 2)
            XCTAssertEqual(event.phase, 0)
            XCTAssertEqual(event.buttons, 1)
            XCTAssertEqual(event.inputVer, 1)
            XCTAssertEqual(event.xNorm, 1)
        }
    }
}

/// A Pencil without hover aims by touching: the whole contact must reach the
/// PC as pointer moves, with no press to click, drag or hold.
final class TabletMoveOnlyTests: XCTestCase {
    private func reading(_ x: UInt16, _ timeUs: UInt64) -> PencilReading {
        PencilReading(point: .init(x: x, y: 900), force: 1, maximumForce: 2,
                      altitude: .pi / 4, azimuth: 0, timeUs: timeUs)
    }

    func testAContactOnlyMovesThePointer() {
        for tool in TabletTool.allCases {
            for nativePen in [false, true] {
                for cancelled in [false, true] {
                    var relay = PencilRelayMachine()
                    let contact = relay.began(reading(100, 10)) + relay.moved(reading(200, 20))
                    let lift = cancelled ? relay.cancel() : relay.ended(reading(300, 30), cancelled: false)
                    let events = (contact + lift).compactMap {
                        tool.packet($0, nativePen: nativePen, moveOnly: true)
                    }
                    XCTAssertEqual(events.map(\.kind), [6, 6], "\(tool) nativePen=\(nativePen)")
                    XCTAssertEqual(events.map(\.phase), [1, 1])
                    XCTAssertEqual(events.map(\.buttons), [0, 0])
                    XCTAssertEqual(events.map(\.xNorm), [100, 200], "the pointer goes to the first touch at once")
                    XCTAssertEqual(events.map(\.pressureX1000), [0, 0])
                }
            }
        }
    }

    func testPencilHoverMovesTheSamePointer() {
        let hover = reading(100, 10).event(phase: 1, contact: false)
        let event = TabletTool.pencil.packet(hover, nativePen: true, moveOnly: true)
        XCTAssertEqual(event?.kind, 6)
        XCTAssertEqual(event?.xNorm, 100)
        let left = reading(100, 20).event(phase: 2, contact: false)
        XCTAssertNil(TabletTool.pencil.packet(left, nativePen: true, moveOnly: true))
    }

    /// A press sent before the switch was turned on still gets its release.
    @MainActor
    func testTurningItOnReleasesAPress() {
        let pad = TabletPad(frame: CGRect(x: 0, y: 0, width: 400, height: 300))
        var sent: [WireInputEvent] = []
        pad.send = { sent += $0 }
        pad.configure(tool: .finger, nativePen: false, moveOnly: false, mapping: 1, rect: pad.bounds, active: true)
        pad.press(reading(100, 10))
        pad.configure(tool: .finger, nativePen: false, moveOnly: true, mapping: 1, rect: pad.bounds, active: true)
        XCTAssertEqual(sent.map(\.kind), [2, 2])
        XCTAssertEqual(sent.map(\.phase), [0, 3])
        sent = []
        pad.press(reading(200, 20))
        pad.cancel()
        XCTAssertEqual(sent.map(\.kind), [6])
        XCTAssertEqual(sent.map(\.buttons), [0])
    }
}

/// The PC can't see the pad: each event says which mapping and which contact
/// it belongs to, and an untouched pad says that it is.
@MainActor
final class TabletContactTests: XCTestCase {
    private var sent: [WireInputEvent] = []
    private lazy var pad: TabletPad = {
        let pad = TabletPad(frame: CGRect(x: 0, y: 0, width: 400, height: 300))
        pad.send = { [unowned self] in sent += $0 }
        return pad
    }()

    private func map(_ mapping: UInt16, nativePen: Bool = true) {
        pad.configure(tool: .pencil, nativePen: nativePen, moveOnly: false, mapping: mapping,
                      rect: pad.bounds, active: true)
    }

    private func reading(_ timeUs: UInt64) -> PencilReading {
        PencilReading(point: .init(x: 100, y: 900), force: 1, maximumForce: 2,
                      altitude: .pi / 4, azimuth: 0, timeUs: timeUs)
    }

    func testEachContactHasItsOwnNumberAndNamesItsMapping() {
        for nativePen in [false, true] {
            map(0xBEEF, nativePen: nativePen)
            sent = []
            pad.press(reading(10))
            pad.cancel()
            pad.press(reading(20))
            // A second press without a lift first ends the one before it.
            pad.press(reading(30))
            pad.cancel()
            XCTAssertEqual(sent.map(\.phase), [0, 3, 0, 3, 0, 3])
            XCTAssertEqual(Set(sent.map(\.keycode)), [0xBEEF])
            let first = sent[0].modifiers
            XCTAssertEqual(sent.map { $0.modifiers &- first }, [0, 0, 1, 1, 2, 2])
        }
    }

    /// The PC mapped another display, or the same one again, under a stroke.
    func testAnotherMappingEndsTheContact() {
        map(1)
        pad.press(reading(10))
        sent = []
        map(2)
        XCTAssertEqual(sent.map(\.phase), [3])
        XCTAssertEqual(sent.map(\.keycode), [1], "it ends where it began")
        pad.press(reading(20))
        XCTAssertEqual(sent.last?.keycode, 2)
    }

    /// Over Wi-Fi it could overtake the lift, and cancel the stroke's end.
    func testARestWaitsForTheLiftToArrive() async throws {
        map(7)
        pad.press(reading(10))
        pad.cancel()
        sent = []
        pad.rest()
        XCTAssertEqual(sent, [])
        try await Task.sleep(for: .seconds(TabletPad.restInterval))
        pad.rest()
        XCTAssertEqual(sent.map(\.phase), [3])
    }

    func testOnlyANewerMappingReplacesTheOneShown() {
        let first = StreamConfig(streamEpoch: .max, width: 1920, height: 1080)
        let none = StreamConfig(streamEpoch: 0)
        let second = StreamConfig(streamEpoch: 1, width: 1920, height: 1080)
        XCTAssertEqual(TabletLayout.newer(first, than: nil), first)
        XCTAssertEqual(TabletLayout.newer(none, than: first), none, "across the counter's wrap")
        XCTAssertEqual(TabletLayout.newer(second, than: none), second)
        XCTAssertEqual(TabletLayout.newer(none, than: second), second, "late")
        XCTAssertEqual(TabletLayout.newer(first, than: second), second, "later still")
        XCTAssertEqual(TabletLayout.newer(second, than: second), second)
    }

    func testAnUntouchedPadKeepsSayingSo() async throws {
        map(7)
        let window = UIWindow(frame: pad.bounds)
        window.addSubview(pad)
        sent = []
        try await Task.sleep(for: .seconds(TabletPad.restInterval * 3))
        XCTAssertGreaterThanOrEqual(sent.count, 1)
        for event in sent {
            XCTAssertEqual([event.kind, event.phase, event.buttons, event.modifiers], [6, 3, 0, 0])
            XCTAssertEqual(event.keycode, 7)
        }
        // A tip held still is a stroke, and says nothing of the kind.
        pad.press(reading(10))
        sent = []
        try await Task.sleep(for: .seconds(TabletPad.restInterval * 3))
        XCTAssertEqual(sent, [])
        pad.cancel()
        pad.removeFromSuperview()
        sent = []
        try await Task.sleep(for: .seconds(TabletPad.restInterval * 3))
        XCTAssertEqual(sent, [], "a pad off the screen says nothing")
    }
}

@MainActor
final class TabletConnectionTests: XCTestCase {
    private func preference(_ key: String, _ value: Bool) {
        let old = UserDefaults.standard.object(forKey: key)
        UserDefaults.standard.set(value, forKey: key)
        addTeardownBlock { UserDefaults.standard.set(old, forKey: key) }
    }

    private func until(_ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(12)
        while !condition(), Date() < deadline { try await Task.sleep(for: .milliseconds(20)) }
        XCTAssertTrue(condition())
    }

    func testTabletUsesControlOnlyAndRecoversAVideoSessionOnTheNextConnect() async throws {
        preference("controlPC", true)
        preference("playPCaudio", true)
        let host = FakeUDPHost()
        let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 3))
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port)
        let ok = await Task.detached {
            host.acceptSession(hostCaps: HelloAck.hostCapTablet | HelloAck.hostCapPen)
        }.value
        XCTAssertTrue(ok)
        try await until { manager.state == .connected }
        XCTAssertNotEqual((host.lastHello?.featureCaps ?? 0) & Hello2.featureTablet, 0)
        XCTAssertTrue(manager.sessionTabletMode)
        XCTAssertTrue(manager.sessionHasPen)
        XCTAssertFalse(manager.sessionWantsAudio)
        XCTAssertNil(manager.videoDecoder)
        XCTAssertEqual(OldPC.isOld(announced: nil, hostCaps: HelloAck.hostCapTablet), false)
        // Even valid media for this session must not reach the decoder.
        host.sendKeyframe(try FakeUDPHost.keyframe())
        let display = StreamConfig(streamEpoch: 1, width: 1920, height: 1080)
        host.sendHeartbeat(config: display)
        try await until { manager.hostStreamConfig == display }
        manager.sendInputs([WireInputEvent(kind: 2, phase: 1, buttons: 0, eventId: 0,
                                           xNorm: 10, yNorm: 20, clientTimeUs: 0)])
        let messages = await Task.detached { host.received(within: 1) }.value
        XCTAssertTrue(messages.contains(.receiverReport))
        XCTAssertTrue(messages.contains(.inputEvent))
        XCTAssertFalse(messages.contains(.keyframeRequest))
        XCTAssertFalse(messages.contains(.nack))
        for _ in 0..<4 {
            host.sendHeartbeat(config: display)
            try await Task.sleep(for: .milliseconds(650))
        }
        XCTAssertEqual(manager.state, .connected, "a first frame is never due")
        XCTAssertEqual(manager.debugState.assembledFrames, 0)
        XCTAssertEqual(manager.debugState.decodedFrames, 0)
        XCTAssertFalse(manager.signalLost)
        try await until { manager.signalLost }
        host.sendHeartbeat(config: display)
        try await until { !manager.signalLost }
        manager.cancel()
        XCTAssertFalse(manager.sessionTabletMode)
        manager.connect(host: "127.0.0.1", port: host.port)
        let second = await Task.detached { host.acceptSession() }.value
        XCTAssertTrue(second)
        try await until { manager.hostInfo != nil }
        XCTAssertFalse(manager.sessionTabletMode)
        XCTAssertEqual(manager.state, .connecting)
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until { manager.state == .connected }
        XCTAssertNotNil(manager.videoDecoder)
    }

    func testTabletHoverReachesAPCWithoutPenOrKeyboardSupport() async throws {
        preference("controlPC", true)
        let host = FakeUDPHost()
        let manager = ConnectionManager()
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port)
        let replied = await Task.detached { host.acceptSession(hostCaps: HelloAck.hostCapTablet) }.value
        XCTAssertTrue(replied)
        try await until { manager.state == .connected }
        XCTAssertFalse(manager.sessionHasPen)
        XCTAssertFalse(manager.sessionHasKeyboard)
        let sample = PencilReading(point: .init(x: 23000, y: 12000), force: 0, maximumForce: 1,
                                   altitude: .pi / 2, azimuth: 0, timeUs: 17)
        let hover = try XCTUnwrap(TabletTool.pencil.packet(sample.event(phase: 1, contact: false),
                                                          nativePen: manager.sessionHasPen, moveOnly: false))
        let keys = [UInt8(4), 5].map {
            WireInputEvent(kind: $0, phase: 0, buttons: 0, eventId: 0, xNorm: 0, yNorm: 0, keycode: 42, clientTimeUs: 0)
        }
        manager.sendInputs([hover] + keys)
        let messages = await Task.detached { host.receivedMessages(within: 1) }.value
        let inputs = messages.compactMap { message -> WireInputEvent? in
            guard case .inputEvent(let event) = message else { return nil }
            return event
        }
        XCTAssertEqual(inputs.map(\.kind), [6])
        XCTAssertEqual(inputs.first?.xNorm, 23000)
        XCTAssertEqual(inputs.first?.yNorm, 12000)
    }

    func testTurningOnInputRetriesTheSamePCWithConsent() async throws {
        preference("controlPC", false)
        preference("drawingMode", false)
        preference("onlyDeck", false)
        let settings = AppSettings()
        for deck in [false, true] {
            settings.controlPC = false
            let host = FakeUDPHost()
            let manager = ConnectionManager()
            defer { manager.cancel() }
            manager.beOnlyDeck(deck)
            manager.connect(host: "127.0.0.1", port: host.port)
            let refused = await Task.detached { host.acceptSession(status: .tabletNeedsInput) }.value
            XCTAssertTrue(refused)
            try await until { manager.problem == .tabletNeedsInput }
            XCTAssertFalse(settings.controlPC)
            XCTAssertEqual(Trouble(.tabletNeedsInput, onlyDeck: deck).action, .enableInput)
            manager.enableTabletInput(settings)
            let ready = await Task.detached { host.acceptSession(hostCaps: HelloAck.hostCapTablet) }.value
            XCTAssertTrue(ready)
            try await until { manager.state == .connected }
            XCTAssertTrue(manager.sessionTabletMode && manager.sessionWantsInput && settings.controlPC)
            XCTAssertFalse(manager.sessionWantsOnlyDeck)
        }
    }

    func testRetryAfterThePCSwitchesToMirrorKeepsTouchOff() async throws {
        preference("controlPC", false)
        preference("drawingMode", false)
        preference("onlyDeck", false)
        let host = FakeUDPHost()
        let manager = ConnectionManager()
        defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: host.port)
        let refused = await Task.detached { host.acceptSession(status: .tabletNeedsInput) }.value
        XCTAssertTrue(refused)
        try await until { manager.problem == .tabletNeedsInput }
        manager.retry()
        let accepted = await Task.detached { host.acceptSession() }.value
        XCTAssertTrue(accepted)
        try await until { manager.hostInfo != nil }
        XCTAssertFalse(manager.sessionWantsInput)
        XCTAssertFalse(UserDefaults.standard.bool(forKey: "controlPC"))
        XCTAssertEqual(try XCTUnwrap(host.lastHello).featureCaps & Hello2.featureWantsInput, 0)
    }

    func testTabletCannotForceInputWhenItWasDisabled() async throws {
        preference("controlPC", false)
        preference("drawingMode", false)
        for status: HelloStatus in [.tabletNeedsInput, .ok] {
            let host = FakeUDPHost()
            let manager = ConnectionManager()
            defer { manager.cancel() }
            manager.connect(host: "127.0.0.1", port: host.port)
            let accepted = await Task.detached { host.acceptSession(status: status, hostCaps: HelloAck.hostCapTablet) }.value
            XCTAssertTrue(accepted)
            try await until { manager.state == .disconnected }
            XCTAssertEqual(manager.problem, .tabletNeedsInput)
            XCTAssertEqual(manager.connectionError, Trouble(.tabletNeedsInput).detail.text)
            XCTAssertFalse(manager.sessionTabletMode)
            XCTAssertFalse(manager.sessionWantsInput)
        }
    }
}

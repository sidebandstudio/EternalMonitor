import SwiftUI
import XCTest
@testable import EternalMonitor

/// Fingers as a touchscreen's: what the PC is told of them.
@MainActor
final class FingerRelayTests: XCTestCase {
    private final class TestTouch: UITouch {
        var point: CGPoint
        let touchType: UITouch.TouchType
        init(_ x: CGFloat = 50, _ y: CGFloat = 50, type: UITouch.TouchType = .direct) {
            point = CGPoint(x: x, y: y)
            touchType = type
            super.init()
        }
        override var type: UITouch.TouchType { touchType }
        override var majorRadius: CGFloat { 10 }
        override var force: CGFloat { 1 }
        override var maximumPossibleForce: CGFloat { 4 }
        override func location(in view: UIView?) -> CGPoint { point }
        override func preciseLocation(in view: UIView?) -> CGPoint { point }
    }

    /// A view whose picture lies between bars at the top and bottom.
    private final class Screen {
        let view = RelayTouchUIView(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        var said: [(fingers: Fingers, edge: Bool)] = []
        var events: [WireInputEvent] = []
        var toggled = 0

        init(touch: Bool = true, relay: FingerRelayMachine = FingerRelayMachine()) {
            view.fingers = relay
            view.videoSize = CGSize(width: 200, height: 100)
            view.nativePenSupported = true
            view.keyboardSupported = true
            view.fingersAreTouch = touch
            view.onFingers = { [weak self] in self?.said.append(($0, $1)) }
            view.onEvents = { [weak self] in self?.events += $0 }
            view.onToggleControls = { [weak self] in self?.toggled += 1 }
        }

        var phases: [[FingerPhase]] { said.map { $0.fingers.fingers.map(\.phase) } }
    }

    func testEveryFingerIsInEveryMessage() {
        let screen = Screen()
        let left = TestTouch(0, 25), right = TestTouch(100, 75)
        screen.view.touchesBegan([left], with: nil)
        screen.view.touchesBegan([right], with: nil)
        left.point = CGPoint(x: 50, y: 50)
        screen.view.touchesMoved([left], with: nil)
        screen.view.touchesEnded([right], with: nil)
        XCTAssertEqual(screen.phases, [[.down], [.down, .down], [.down, .down], [.down, .lifted]])
        XCTAssertEqual(screen.said.map(\.edge), [true, true, false, true])
        XCTAssertEqual(screen.said.map(\.fingers.number), [1, 2, 3, 4])
        XCTAssertEqual(screen.said[1].fingers.fingers, [
            Finger(contact: 0, phase: .down, xNorm: 0, yNorm: 0, radius: 6553),
            Finger(contact: 1, phase: .down, xNorm: 65535, yNorm: 65535, radius: 6553),
        ])
        XCTAssertEqual(screen.said[2].fingers.fingers[0].xNorm, 32768)
        XCTAssertTrue(screen.events.isEmpty, "nothing for the mouse")
    }

    func testTenFingersComeAndGoInAnyOrderAndAnEleventhWaits() {
        let screen = Screen()
        let touches = (0..<11).map { TestTouch(CGFloat($0) * 9, 50) }
        for touch in touches { screen.view.touchesBegan([touch], with: nil) }
        XCTAssertEqual(screen.said.last?.fingers.fingers.count, 10)
        XCTAssertEqual(screen.toggled, 0, "three fingers belong to Windows")
        screen.view.touchesMoved([touches[10]], with: nil)
        XCTAssertEqual(screen.said.count, 10)
        for (left, at) in [7, 0, 9, 3, 1, 8, 2, 6, 4, 5].enumerated() {
            screen.view.touchesEnded([touches[at]], with: nil)
            XCTAssertEqual(screen.phases.last?.filter { $0 == .down }.count, 9 - left)
        }
        screen.view.touchesEnded([touches[10]], with: nil)
        XCTAssertEqual(Set(screen.said.last?.fingers.fingers.map(\.contact) ?? []), Set(0..<10))
        XCTAssertTrue(screen.events.isEmpty)
    }

    func testAFingerBesideThePictureTouchesNothingAndOneThatLeavesItStaysOnTheEdge() {
        let screen = Screen()
        let bar = TestTouch(50, 5)
        screen.view.touchesBegan([bar], with: nil)
        bar.point = CGPoint(x: 50, y: 50)
        screen.view.touchesMoved([bar], with: nil)
        screen.view.touchesEnded([bar], with: nil)
        XCTAssertTrue(screen.said.isEmpty)
        let finger = TestTouch(50, 50)
        screen.view.touchesBegan([finger], with: nil)
        finger.point = CGPoint(x: 200, y: 5)
        screen.view.touchesMoved([finger], with: nil)
        XCTAssertEqual(screen.said.last.map { [$0.fingers.fingers[0].xNorm, $0.fingers.fingers[0].yNorm] }, [65535, 0])
    }

    /// The Pencil comes down, the picture changes its size, the app loses the
    /// screen, or fingers become the mouse again: whatever is down ends
    /// without a tap, and says nothing more until it lifts.
    func testWhatEndsTheFingers() {
        let ends: [(String, (RelayTouchUIView) -> Void)] = [
            ("Pencil", { $0.touchesBegan([TestTouch(type: .pencil)], with: nil) }),
            ("picture", { $0.videoSize = CGSize(width: 100, height: 100) }),
            ("fill", { $0.pictureFit = .fill }),
            ("panel", { $0.active = false; $0.active = true }),
            ("app", { _ in NotificationCenter.default.post(name: UIApplication.willResignActiveNotification, object: nil) }),
            ("mouse", { $0.fingersAreTouch = false }),
        ]
        for (name, end) in ends {
            let screen = Screen()
            let first = TestTouch(30, 50), second = TestTouch(60, 50)
            screen.view.touchesBegan([first], with: nil)
            screen.view.touchesBegan([second], with: nil)
            end(screen.view)
            XCTAssertEqual(screen.phases.last, [.cancelled, .cancelled], name)
            XCTAssertEqual(screen.said.last?.edge, true, name)
            let said = screen.said.count
            first.point.x = 40
            screen.view.touchesMoved([first, second], with: nil)
            screen.view.touchesEnded([first], with: nil)
            screen.view.touchesCancelled([second], with: nil)
            XCTAssertEqual(screen.said.count, said, name)
            XCTAssertTrue(screen.events.allSatisfy { $0.kind == 1 }, name)
        }
    }

    func testAPalmUnderThePencilIsNeverAFinger() {
        let screen = Screen()
        let tip = TestTouch(type: .pencil), palm = TestTouch(70, 60)
        screen.view.touchesBegan([tip, palm], with: nil)
        screen.view.touchesMoved([palm], with: nil)
        screen.view.touchesEnded([tip], with: nil)
        screen.view.touchesMoved([palm], with: nil)
        screen.view.touchesEnded([palm], with: nil)
        XCTAssertTrue(screen.said.isEmpty)
        XCTAssertEqual(screen.events.map(\.phase), [0, 2])
        // The next finger counts again.
        screen.view.touchesBegan([TestTouch()], with: nil)
        XCTAssertEqual(screen.phases, [[.down]])
    }

    func testAMouseGestureEndsWhenFingersBecomeATouchscreens() {
        let screen = Screen(touch: false)
        let finger = TestTouch(30, 50)
        screen.view.touchesBegan([finger], with: nil)
        finger.point.x = 60
        screen.view.touchesMoved([finger], with: nil)
        XCTAssertEqual(screen.events.first?.phase, 0)
        screen.view.fingersAreTouch = true
        XCTAssertEqual(screen.events.last?.phase, 3)
        let sent = screen.events.count
        finger.point.x = 80
        screen.view.touchesMoved([finger], with: nil)
        screen.view.touchesEnded([finger], with: nil)
        XCTAssertEqual(screen.events.count, sent)
        XCTAssertTrue(screen.said.isEmpty)
    }

    /// Its own clock: while a finger rests, and until the PC surely knows
    /// that the last one lifted.
    func testItSaysSoAgainUntilThePCKnows() async throws {
        let screen = Screen()
        let finger = TestTouch()
        func until(_ what: String, _ condition: () -> Bool) async throws {
            let deadline = Date().addingTimeInterval(20)
            while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 5_000_000) }
            XCTAssertTrue(condition(), what)
        }
        screen.view.touchesBegan([finger], with: nil)
        try await until("again while it rests") { screen.said.count >= 4 }
        XCTAssertTrue(screen.phases.allSatisfy { $0 == [.down] })
        screen.view.touchesEnded([finger], with: nil)
        try await until("nothing is left") { screen.phases.last == [] }
        XCTAssertGreaterThanOrEqual(screen.phases.filter { $0 == [.lifted] }.count, 2)
        XCTAssertEqual(screen.said.map(\.fingers.number), Array(1...UInt32(screen.said.count)))
        let said = screen.said.count
        try await Task.sleep(nanoseconds: 300_000_000)
        XCTAssertEqual(screen.said.count, said, "then it is quiet")
    }

    /// A finger that rests while others tap: its number isn't given again.
    func testAContactInUseIsNotGivenTwice() {
        let screen = Screen()
        screen.view.touchesBegan([TestTouch(10, 50)], with: nil)
        for tap in 1...600 {
            let finger = TestTouch(60, 50)
            screen.view.touchesBegan([finger], with: nil)
            let contacts = screen.said.last?.fingers.fingers.map(\.contact) ?? []
            XCTAssertEqual(Set(contacts).count, contacts.count, "tap \(tap)")
            screen.view.touchesEnded([finger], with: nil)
        }
    }

    /// Another view in the same session: the PC takes a number it had for an
    /// old message, and a contact it had for one that hasn't lifted.
    func testNumbersAndContactsGoOnInAnotherView() throws {
        let relay = FingerRelayMachine()
        let old = Screen(relay: relay), new = Screen(relay: relay)
        let held = TestTouch(30, 50), next = TestTouch(60, 50)
        old.view.touchesBegan([held], with: nil)
        old.view.didMoveToWindow()
        XCTAssertEqual(old.phases, [[.down], [.cancelled]])
        new.view.touchesBegan([next], with: nil)
        XCTAssertEqual(new.said.first?.fingers.number, 3)
        XCTAssertEqual(new.said.first?.fingers.fingers.map(\.contact), [0, 1])
        // What the old view still hears of is over.
        old.view.touchesMoved([held], with: nil)
        old.view.touchesEnded([held], with: nil)
        XCTAssertEqual(old.said.count, 2)
    }

    /// A view that goes away ends its own fingers, and no other view's.
    func testAViewThatGoesAwayEndsOnlyItsOwnFingers() {
        let relay = FingerRelayMachine()
        let old = Screen(relay: relay), new = Screen(relay: relay)
        old.view.touchesBegan([TestTouch(30, 50)], with: nil)
        new.view.touchesBegan([TestTouch(60, 50)], with: nil)
        old.view.didMoveToWindow()
        XCTAssertEqual(old.phases.last, [.cancelled, .down])
    }

    /// The next session's PC has heard nothing: numbers start again, and a
    /// finger still down from before counts after it lifts.
    func testANewSessionStartsOver() async throws {
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        let host = FakeUDPHost()
        func session() async throws -> UInt32 {
            manager.connect(host: "127.0.0.1", port: host.port)
            let accepted = await Task.detached { host.acceptSession() }.value
            XCTAssertTrue(accepted)
            let deadline = Date().addingTimeInterval(10)
            while manager.hostInfo == nil, Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
            return try XCTUnwrap(manager.hostInfo).sessionId
        }
        _ = try await session()
        let screen = Screen(relay: manager.fingers)
        let held = TestTouch(30, 50)
        screen.view.touchesBegan([held], with: nil)
        XCTAssertEqual(screen.said.last?.fingers.number, 1)
        manager.cancel()
        XCTAssertNil(manager.hostInfo)
        _ = try await session()
        let said = screen.said.count
        screen.view.touchesMoved([held], with: nil)
        screen.view.touchesEnded([held], with: nil)
        XCTAssertEqual(screen.said.count, said)
        screen.view.touchesBegan([TestTouch(60, 50)], with: nil)
        XCTAssertEqual(screen.said.last?.fingers.number, 1)
        XCTAssertEqual(screen.said.last?.fingers.fingers.map(\.contact), [0])
    }

    /// The old session still had something to repeat when the next one began.
    func testANewSessionHearsNoRepeatFromTheOldOne() async throws {
        let relay = FingerRelayMachine()
        let screen = Screen(relay: relay)
        screen.view.touchesBegan([TestTouch(30, 50)], with: nil)
        relay.startOver()
        try await Task.sleep(nanoseconds: UInt64(FingerRelayMachine.repeatSeconds * 3e9))
        XCTAssertEqual(screen.said.count, 1)
        screen.view.touchesBegan([TestTouch(60, 50)], with: nil)
        XCTAssertEqual(screen.said.last?.fingers.number, 1)
    }

    func testAMessageNeverNamesMoreThanItCan() {
        let machine = FingerRelayMachine()
        let touches = (0..<60).map { _ in NSObject() }
        let point = TouchRelayMachine.Point(x: 1, y: 1)
        for touch in touches.dropLast() {
            XCTAssertTrue(machine.began(ObjectIdentifier(touch), at: point, radius: 0))
            XCTAssertTrue(machine.ended(ObjectIdentifier(touch), at: point, cancelled: false, timeUs: 5))
        }
        XCTAssertTrue(machine.began(ObjectIdentifier(touches[59]), at: point, radius: 0))
        let fingers = machine.message(timeUs: 10).fingers
        XCTAssertEqual(fingers.count, Fingers.maxCount)
        XCTAssertEqual(fingers.last?.contact, 59)
        XCTAssertEqual(machine.message(timeUs: 400_000).fingers.map(\.contact), [59])
    }

    /// Touch is turned off and on again during one session, on the real screen.
    func testFingersCountAgainAfterTouchWasOffAndOn() async throws {
        let defaults = UserDefaults.standard
        let keys = ["controlPC", "drawingMode", "onlyDeck", DeviceSettings.fingersAreTouchKey]
        let saved = keys.map { defaults.object(forKey: $0) }
        addTeardownBlock { for (key, value) in zip(keys, saved) { defaults.set(value, forKey: key) } }
        defaults.set(true, forKey: "controlPC")
        defaults.set(false, forKey: "drawingMode")
        defaults.set(false, forKey: "onlyDeck")
        let settings = AppSettings()
        settings.fingersAreTouch = true
        let manager = ConnectionManager()
        addTeardownBlock { await MainActor.run { manager.cancel() } }
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let caps = HelloAck.hostCapPen | HelloAck.hostCapDeviceSettings
        let accepted = await Task.detached { host.acceptSession(hostCaps: caps) }.value
        XCTAssertTrue(accepted)
        func until(_ what: String, _ condition: () -> Bool) async throws {
            let deadline = Date().addingTimeInterval(15)
            while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
            XCTAssertTrue(condition(), what)
        }
        try await until("accepted") { manager.hostInfo != nil }
        host.sendHeartbeat(framesSent: 0, hostCaps: caps, more: HelloAck.moreTouch)
        try await until("a touchscreen") { manager.sessionHasTouchscreen }
        let beats = Task.detached {
            while !Task.isCancelled {
                host.sendHeartbeat(framesSent: 0, hostCaps: caps, more: HelloAck.moreTouch)
                try? await Task.sleep(nanoseconds: 300_000_000)
            }
        }
        addTeardownBlock { beats.cancel() }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIHostingController(rootView: DisplayView()
            .environmentObject(manager).environmentObject(StreamControlsModel()).environmentObject(settings))
        window.isHidden = false
        addTeardownBlock { await MainActor.run { window.isHidden = true } }
        func relay() -> RelayTouchUIView? {
            var views: [UIView] = [window]
            while let view = views.popLast() {
                if let relay = view as? RelayTouchUIView { return relay }
                views += view.subviews
            }
            return nil
        }
        func numbers(_ taps: Int) async throws -> [UInt32] {
            try await until("the relay takes fingers") { relay()?.fingersAreTouch == true && relay()!.bounds.width > 0 }
            let view = try XCTUnwrap(relay(), "input \(manager.sessionWantsInput) control \(manager.sessionHasControl) lost \(manager.signalLost)")
            view.videoSize = view.bounds.size
            for _ in 0..<taps {
                let finger = TestTouch(view.bounds.midX, view.bounds.midY)
                view.touchesBegan([finger], with: nil)
                view.touchesEnded([finger], with: nil)
            }
            return await Task.detached {
                host.receivedMessages(within: 1).compactMap { if case .fingers(let said) = $0 { said.number } else { nil } }
            }.value
        }
        let first = try await numbers(5)
        let old = relay()!
        defaults.set(false, forKey: "controlPC")
        try await until("touch is off") { relay() == nil }
        let session = manager.hostInfo?.sessionId
        defaults.set(true, forKey: "controlPC")
        let second = try await numbers(5)
        XCTAssertEqual(session, manager.hostInfo?.sessionId)
        XCTAssertFalse(relay() === old)
        XCTAssertGreaterThan(second.min() ?? 0, first.max() ?? 0)
    }
}

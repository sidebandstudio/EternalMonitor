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

        init(touch: Bool = true) {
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

    func testAMessageNeverNamesMoreThanItCan() {
        var machine = FingerRelayMachine()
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
}

import UIKit
import XCTest
@testable import EternalMonitor

/// A squeeze that holds the middle mouse button or a key.
@MainActor
final class PencilHoldTests: XCTestCase {
    private final class TestTouch: UITouch {
        var point: CGPoint
        var time: TimeInterval = 1
        let touchType: UITouch.TouchType
        init(_ x: CGFloat, _ y: CGFloat, _ type: UITouch.TouchType = .pencil) {
            point = CGPoint(x: x, y: y)
            touchType = type
            super.init()
        }
        func move(_ x: CGFloat, _ y: CGFloat) { point = CGPoint(x: x, y: y); time += 0.01 }
        override var type: UITouch.TouchType { touchType }
        override var timestamp: TimeInterval { time }
        override var force: CGFloat { 2 }
        override var maximumPossibleForce: CGFloat { 4 }
        override var altitudeAngle: CGFloat { .pi / 4 }
        override func azimuthAngle(in view: UIView?) -> CGFloat { 0 }
        override func location(in view: UIView?) -> CGPoint { point }
        override func preciseLocation(in view: UIView?) -> CGPoint { point }
    }

    private let frame = CGRect(x: 0, y: 0, width: 1000, height: 1000)
    private var sent: [WireInputEvent] = []
    private var does = PencilDoes.hold(.middle)
    private var midStroke = false
    private var window: UIWindow!

    override func setUp() async throws { window = UIWindow(frame: frame) }
    override func tearDown() async throws { window = nil }

    private func menu() -> QuickMenuModel {
        QuickMenuModel(does: { [weak self] _ in self?.does ?? .nothing }, holdsMidStroke: { [weak self] in self?.midStroke ?? false })
    }

    private func picture(_ menu: QuickMenuModel, pen: Bool = true, keyboard: Bool = true) -> RelayTouchUIView {
        let view = RelayTouchUIView(frame: frame)
        window.addSubview(view)
        view.videoSize = frame.size
        view.nativePenSupported = pen
        view.supportsHolds = true
        view.keyboardSupported = keyboard
        view.menu = menu
        menu.pad = view
        view.onEvents = { [weak self] in self?.sent += $0 }
        return view
    }

    private func tablet(_ menu: QuickMenuModel, pen: Bool = true, holds: Bool = true) -> TabletPad {
        let pad = TabletPad(frame: frame)
        window.addSubview(pad)
        pad.configure(tool: .pencil, nativePen: pen, moveOnly: false, mapping: 7, rect: frame, active: true)
        pad.supportsHolds = holds
        menu.places = (1...6).map { .init(id: $0, name: "\($0)", symbol: "undo") }
        pad.menu = menu
        menu.pad = pad
        pad.send = { [weak self] in self?.sent += $0 }
        return pad
    }

    /// What the computer was told since the last look: "pen" or a button or
    /// key, and `+` down, `-` up, `>` moved, `x` cancelled.
    private func told() -> [String] {
        defer { sent = [] }
        return sent.map { event in
            let what = switch event.kind {
            case 1: event.buttons == 0 ? "hover" : "pen"
            case 2: event.buttons == 4 ? "middle" : "left"
            case 4: "key\(event.keycode)"
            default: "kind\(event.kind)"
            }
            return what + ["+", ">", "-", "x"][Int(event.phase)]
        }
    }

    private func wire(_ x: Double) -> UInt16 { UInt16((x / 1000 * 65535).rounded()) }

    // MARK: The rules

    func testTheButtonGoesDownMovesAndGoesUpOnce() {
        var hold = PencilHoldMachine()
        var events = hold.began(.middle, at: .init(x: 10, y: 20), isMac: false)
        events += hold.moved(to: .init(x: 10, y: 20)) + hold.moved(to: .init(x: 30, y: 40)) + hold.ended() + hold.ended()
        XCTAssertEqual(events.map(\.phase), [0, 1, 2])
        XCTAssertTrue(events.allSatisfy { $0.kind == 2 && $0.buttons == 4 && $0.inputVer == 1 })
        XCTAssertEqual(events.map(\.xNorm), [10, 30, 30])
    }

    func testTheButtonWaitsForAPlace() {
        var hold = PencilHoldMachine()
        XCTAssertTrue(hold.began(.middle, at: nil, isMac: false).isEmpty)
        XCTAssertTrue(hold.ended().isEmpty, "Never pressed, never let go")
        XCTAssertTrue(hold.moved(to: .init(x: 5, y: 5)).isEmpty)
        _ = hold.began(.middle, at: nil, isMac: false)
        XCTAssertEqual(hold.moved(to: .init(x: 5, y: 5)).map(\.phase), [0])
    }

    func testATipThatComesBackElsewhereHasNotDraggedThere() {
        var hold = PencilHoldMachine()
        _ = hold.began(.middle, at: .init(x: 1000, y: 1000), isMac: false)
        hold.left()
        XCTAssertEqual(hold.moved(to: .init(x: 1100, y: 1000)).map(\.phase), [1], "The same place")
        hold.left()
        let events = hold.moved(to: .init(x: 40000, y: 1000))
        XCTAssertEqual(events.map(\.phase), [2, 0])
        XCTAssertEqual(events.map(\.xNorm), [1100, 40000])
    }

    func testKeysAreTheComputers() {
        for (hold, isMac, usage) in [(PencilHold.space, false, 0x2c), (.control, false, 0xe0), (.control, true, 0xe3), (.shift, false, 0xe1)] as [(PencilHold, Bool, UInt16)] {
            var machine = PencilHoldMachine()
            let events = machine.began(hold, at: nil, isMac: isMac) + machine.moved(to: .init(x: 1, y: 1)) + machine.ended() + machine.ended()
            XCTAssertEqual(events.map(\.kind), [4, 4])
            XCTAssertEqual(events.map(\.phase), [0, 2])
            XCTAssertEqual(events.map(\.keycode), [usage, usage])
        }
    }

    // MARK: Over the picture

    /// Hovering, then with the tip down, then hovering again: one drag, no ink.
    func testItPansOverThePictureWithTheTipUpAndDown() {
        for pen in [true, false] {
            let menu = menu(), view = picture(menu, pen: pen)
            view.play(.over, on: CGPoint(x: 100, y: 100))
            XCTAssertEqual(told(), pen ? ["hover>"] : [])
            menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
            XCTAssertEqual(told(), pen ? ["hover-", "middle+"] : ["middle+"], "The pen goes first")
            view.play(.over, on: CGPoint(x: 120, y: 100))
            let tip = TestTouch(125, 100)
            view.touchesBegan([tip], with: nil)
            tip.move(300, 100)
            view.touchesMoved([tip], with: nil)
            XCTAssertEqual(sent.last?.xNorm, wire(300))
            view.touchesEnded([tip], with: nil)
            view.play(.over, on: CGPoint(x: 310, y: 100))
            XCTAssertEqual(told(), Array(repeating: "middle>", count: 4))
            menu.squeeze(.ended, at: CGPoint(x: 310, y: 100))
            menu.squeeze(.ended, at: nil)
            XCTAssertEqual(told(), ["middle-"])
            // The next stroke is one.
            let next = TestTouch(400, 400)
            view.touchesBegan([next], with: nil)
            view.touchesEnded([next], with: nil)
            XCTAssertEqual(told().first, "pen+")
            view.removeFromSuperview()
        }
    }

    func testATipStillDownAfterTheSqueezeDrawsNothing() {
        for pen in [true, false] {
            let menu = menu(), view = picture(menu, pen: pen)
            menu.squeeze(.began, at: nil)
            XCTAssertEqual(told(), [], "Nobody knows where the tip is")
            let tip = TestTouch(100, 100), palm = TestTouch(600, 600, .direct)
            view.touchesBegan([tip, palm], with: nil)
            XCTAssertEqual(told(), ["middle+"])
            menu.squeeze(.ended, at: nil)
            XCTAssertEqual(told(), ["middle-"])
            tip.move(200, 200)
            view.touchesMoved([tip], with: nil)
            palm.move(700, 700)
            view.touchesMoved([palm], with: nil)
            view.touchesEnded([tip], with: nil)
            view.touchesEnded([palm], with: nil)
            XCTAssertEqual(told(), [])
            view.removeFromSuperview()
        }
    }

    /// Ignored at first. When it counts, the line ends as if the tip lifted.
    func testASqueezeDuringAStroke() {
        for pen in [true, false] {
            let menu = menu(), view = picture(menu, pen: pen)
            midStroke = false
            let tip = TestTouch(100, 100)
            view.touchesBegan([tip], with: nil)
            sent = []
            menu.squeeze(.began, at: nil)
            tip.move(150, 100)
            view.touchesMoved([tip], with: nil)
            menu.squeeze(.ended, at: nil)
            XCTAssertEqual(told(), pen ? ["pen>"] : ["pen>"], "The stroke goes on")
            midStroke = true
            menu.squeeze(.began, at: nil)
            XCTAssertEqual(told(), [pen ? "pen-" : "penx"], "The line ends")
            tip.move(200, 100)
            view.touchesMoved([tip], with: nil)
            tip.move(250, 100)
            view.touchesMoved([tip], with: nil)
            XCTAssertEqual(told(), ["middle+", "middle>"])
            menu.squeeze(.ended, at: nil)
            tip.move(300, 100)
            view.touchesMoved([tip], with: nil)
            view.touchesEnded([tip], with: nil)
            XCTAssertEqual(told(), ["middle-"])
            view.removeFromSuperview()
        }
    }

    func testASqueezeSendsControlOnLinuxAndWindowsAndCommandOnMac() {
        does = .hold(.control)
        let menu = menu(), view = picture(menu)
        for (kind, usage) in [(Computer.Kind.mac, 0xe3), (.linux, 0xe0), (.windows, 0xe0)] {
            view.keyboardKind = kind
            menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
            menu.squeeze(.ended, at: nil)
            XCTAssertEqual(told(), ["key\(usage)+", "key\(usage)-"], "\(kind)")
        }
    }

    func testAKeyIsHeldWhileThePencilDraws() {
        does = .hold(.control)
        let menu = menu(), view = picture(menu)
        menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
        let tip = TestTouch(100, 100)
        view.touchesBegan([tip], with: nil)
        tip.move(200, 100)
        view.touchesMoved([tip], with: nil)
        view.touchesEnded([tip], with: nil)
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), ["key224+", "pen+", "pen>", "pen-", "key224-"])
    }

    func testWhateverEndsItLetsGoOnce() {
        let ends: [(String, (QuickMenuModel, RelayTouchUIView, TestTouch) -> Void)] = [
            ("squeeze cancelled", { menu, _, _ in menu.squeeze(.cancelled, at: nil) }),
            ("touch cancelled", { _, view, tip in view.touchesCancelled([tip], with: nil) }),
            ("menu closed", { menu, _, _ in menu.close() }),
            ("panel", { _, view, _ in view.active = false }),
            ("app", { _, _, _ in NotificationCenter.default.post(name: UIApplication.willResignActiveNotification, object: nil) }),
            ("picture", { _, view, _ in view.videoSize = CGSize(width: 500, height: 1000) }),
            ("fill", { _, view, _ in view.pictureFit = .fill }),
            ("no more keys", { _, view, _ in view.keyboardSupported = false }),
            ("gone", { _, view, _ in view.removeFromSuperview() }),
        ]
        for hold in [PencilHold.middle, .shift] {
            does = .hold(hold)
            for (name, end) in ends {
                let menu = menu(), view = picture(menu)
                menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
                let tip = TestTouch(100, 100)
                view.touchesBegan([tip], with: nil)
                sent = []
                end(menu, view, tip)
                let up = hold == .middle ? "middle-" : "key225-"
                XCTAssertEqual(told().filter { $0 == up }.count, 1, "\(hold) \(name)")
                menu.squeeze(.ended, at: CGPoint(x: 100, y: 100))
                XCTAssertFalse(told().contains(up), "\(hold) \(name)")
                view.removeFromSuperview()
                sent = []
            }
        }
    }

    /// Losing its deck, or its quick menu, ends it. Never having had one doesn't.
    func testAnEmptyQuickMenuDoesNotPreventHolds() {
        let menu = menu(), view = picture(menu)
        menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
        menu.places = []
        XCTAssertEqual(told(), ["middle+"])
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), ["middle-"])
        // One that takes no keys takes no other buttons.
        view.keyboardSupported = false
        menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), [])
    }

    func testTheReleaseGoesWhereItIsRepeated() {
        let menu = menu(), view = picture(menu)
        var released: [WireInputEvent] = []
        view.onRelease = { released += $0 }
        menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), ["middle+"])
        XCTAssertEqual(released.map(\.phase), [2])
    }

    func testADoubleTapHoldsNothingAndDoesNothingMeanwhile() {
        let menu = menu(), view = picture(menu)
        menu.doubleTap(at: CGPoint(x: 100, y: 100))
        XCTAssertEqual(told(), [])
        menu.places = [.init(id: 1, name: "1", symbol: "undo")]
        menu.perform = { _, _ in XCTFail("Something is held") }
        menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
        does = .action(.undo)
        menu.doubleTap(at: nil)
        does = .menu
        menu.doubleTap(at: nil)
        XCTAssertFalse(menu.isOpen)
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), ["middle+", "middle-"])
        XCTAssertFalse(view.isDrawing)
    }

    // MARK: On the graphics tablet

    func testItPansOnTheTablet() {
        for pen in [true, false] {
            let menu = menu(), pad = tablet(menu, pen: pen)
            menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
            let tip = TestTouch(110, 100)
            pad.touchesBegan([tip], with: nil)
            tip.move(200, 100)
            pad.touchesMoved([tip], with: nil)
            pad.rest()
            menu.squeeze(.ended, at: nil)
            XCTAssertTrue(sent.allSatisfy { $0.keycode == 7 && $0.buttons == 4 })
            XCTAssertEqual(Set(sent.map(\.modifiers)).count, 1, "One contact")
            let contact = sent.first?.modifiers
            XCTAssertEqual(told(), ["middle+", "middle>", "middle>", "middle-"])
            tip.move(300, 100)
            pad.touchesMoved([tip], with: nil)
            pad.touchesEnded([tip], with: nil)
            XCTAssertEqual(told(), [])
            let next = TestTouch(400, 400)
            pad.touchesBegan([next], with: nil)
            XCTAssertNotEqual(sent.last?.modifiers, contact)
            XCTAssertEqual(told(), [pen ? "pen+" : "left+"])
            pad.cancel()
            pad.removeFromSuperview()
            sent = []
        }
    }

    func testAnotherMappingLetsGoOnTheOldOne() {
        let menu = menu(), pad = tablet(menu)
        menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
        sent = []
        pad.configure(tool: .pencil, nativePen: true, moveOnly: false, mapping: 8, rect: frame, active: true)
        XCTAssertEqual(sent.map(\.keycode), [7])
        XCTAssertEqual(told(), ["middle-"])
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), [])
    }

    func testOldHostWithMenuKeepsDrawingAndLosingHoldSupportReleases() {
        let menu = menu(), view = picture(menu)
        menu.places = [.init(id: 1, name: "1", symbol: "undo")]
        view.supportsHolds = false
        let point = CGPoint(x: 100, y: 100)
        menu.squeeze(.began, at: point)
        let tip = TestTouch(100, 100)
        view.touchesBegan([tip], with: nil)
        view.touchesEnded([tip], with: nil)
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), ["pen+", "pen-"])
        view.supportsHolds = true
        menu.squeeze(.began, at: point)
        view.supportsHolds = false
        menu.squeeze(.ended, at: nil)
        XCTAssertEqual(told(), ["middle+", "middle-"])
    }

    func testMoveWithoutClickingPreventsMiddleButton() {
        let menu = menu(), pad = tablet(menu)
        pad.configure(tool: .pencil, nativePen: true, moveOnly: true, mapping: 7, rect: frame, active: true)
        menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
        let tip = TestTouch(100, 100)
        pad.touchesBegan([tip], with: nil)
        pad.touchesEnded([tip], with: nil)
        menu.squeeze(.ended, at: nil)
        XCTAssertFalse(sent.isEmpty)
        XCTAssertTrue(sent.allSatisfy { $0.buttons == 0 })
    }

    func testHardwareAndPencilEachKeepTheKeyUntilTheLastOwnerLetsGo() {
        for hold in [PencilHold.control, .shift, .space] {
            for mac in [true, false] {
                for pencilFirst in [true, false] {
                    for releasePencilFirst in [true, false] {
                        var keyboard = KeyboardRelayMachine()
                        var squeeze = PencilHoldMachine()
                        let usage = hold.usage(isMac: mac)!
                        func change(_ pencil: Bool, _ down: Bool) -> [WireInputEvent] {
                            if pencil {
                                return keyboard.pencil(down ? squeeze.began(hold, at: nil, isMac: mac) : squeeze.ended())
                            }
                            return keyboard.hardware(usage: usage, down: down, modifiers: 0, commandAsControl: !mac)
                        }
                        XCTAssertEqual(change(pencilFirst, true).map(\.phase), [0])
                        XCTAssertTrue(change(!pencilFirst, true).isEmpty)
                        XCTAssertTrue(change(releasePencilFirst, false).isEmpty)
                        XCTAssertEqual(change(!releasePencilFirst, false).map(\.phase), [2])
                        XCTAssertTrue(keyboard.cancel().isEmpty)
                    }
                }
            }
        }
    }

    func testStickyAndSoftwareKeysCannotReleaseASqueeze() {
        for hold in [PencilHold.control, .shift] {
            var keyboard = KeyboardRelayMachine()
            var squeeze = PencilHoldMachine()
            let usage = hold.usage(isMac: false)!
            XCTAssertEqual(keyboard.toggleSticky(usage).map(\.phase), [0])
            XCTAssertTrue(keyboard.pencil(squeeze.began(hold, at: nil, isMac: false)).isEmpty)
            let events = keyboard.tap(4)
            XCTAssertEqual(events.map(\.keycode), [4, 4])
            XCTAssertEqual(events.first?.modifiers, KeyboardRelayMachine.modifierBit(usage))
            XCTAssertTrue(keyboard.cancel().isEmpty)
            XCTAssertEqual(keyboard.pencil(squeeze.ended()).map(\.phase), [2])
        }
    }

    func testDelayedCopiesAreCancelledOnlyForTheControlThatChanged() {
        for hold in PencilHold.allCases {
            var sequence = InputEventSequencer()
            var squeeze = PencilHoldMachine()
            let point = TouchRelayMachine.Point(x: 12, y: 34)
            let press = squeeze.began(hold, at: point, isMac: false)
            let release = squeeze.ended()
            _ = sequence.packets(press, timeUs: 1)
            let copies = sequence.packets(release, timeUs: 2)
            XCTAssertEqual(copies.count, 2)
            XCTAssertEqual(Set(copies.map(\.eventId)).count, 1)
            var keyboard = KeyboardRelayMachine()
            for i in 0..<12 { _ = sequence.packets(keyboard.tap(4), timeUs: UInt64(i + 3)) }
            XCTAssertTrue(copies.allSatisfy(sequence.stillReleasing))
            _ = sequence.packets(press, timeUs: 20)
            XCTAssertTrue(copies.filter(sequence.stillReleasing).isEmpty)
            XCTAssertEqual(sequence.packets(release, timeUs: 21, reliable: true).count, 1)
        }
    }

    /// It would drop the button, and has no keys: the Pencil stays a pen.
    func testWhatATabletCannotHoldChangesNothing() {
        for (hold, supported) in [(PencilHold.middle, false), (.space, true)] {
            does = .hold(hold)
            let menu = menu(), pad = tablet(menu, holds: supported)
            menu.squeeze(.began, at: CGPoint(x: 100, y: 100))
            let tip = TestTouch(100, 100)
            pad.touchesBegan([tip], with: nil)
            pad.touchesEnded([tip], with: nil)
            menu.squeeze(.ended, at: nil)
            XCTAssertEqual(told(), ["pen+", "pen-"], hold.rawValue)
            pad.removeFromSuperview()
        }
    }
}

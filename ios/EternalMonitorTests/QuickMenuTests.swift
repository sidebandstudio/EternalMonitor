import XCTest
@testable import EternalMonitor

final class QuickMenuTests: XCTestCase {
    private let room = CGRect(x: 0, y: 0, width: 1000, height: 700)
    private let tip = CGPoint(x: 500, y: 350)

    private func opened(at tip: CGPoint? = nil, held: Bool = true, count: Int = 6) -> QuickMenu {
        var menu = QuickMenu()
        menu.open(QuickMenuShape(count: count), at: tip ?? self.tip, in: room, held: held, time: 10)
        return menu
    }

    private func beside(_ point: CGPoint, _ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: point.x + x, y: point.y + y) }

    // MARK: Where things are

    func testNoTwoActionsTouchEachOther() {
        for count in QuickMenuShape.fewest...QuickMenuShape.most {
            for scale in [1, 1.5] {
                let shape = QuickMenuShape(count: count, scale: scale)
                let frames = (0..<count).map { shape.frame($0, around: .zero).insetBy(dx: -2, dy: -2) }
                for a in 0..<count { for b in 0..<a { XCTAssertFalse(frames[a].intersects(frames[b]), "\(count): \(a) and \(b)") } }
                for frame in frames { XCTAssertFalse(frame.intersects(CGRect(x: -20, y: -20, width: 40, height: 40)), "\(count)") }
            }
        }
    }

    func testTheMenuStaysWhollyInTheRoom() {
        for count in QuickMenuShape.fewest...QuickMenuShape.most {
            let shape = QuickMenuShape(count: count)
            for tip in [CGPoint.zero, CGPoint(x: 1000, y: 0), CGPoint(x: 0, y: 700), CGPoint(x: 1000, y: 700), CGPoint(x: -50, y: 350)] {
                let middle = shape.middle(at: tip, in: room)
                for place in 0..<count { XCTAssertTrue(room.insetBy(dx: -0.01, dy: -0.01).contains(shape.frame(place, around: middle)), "\(count) at \(tip)") }
            }
            XCTAssertEqual(shape.middle(at: tip, in: room), tip)
        }
    }

    func testTheDirectionCountsAndNotTheDistance() {
        let shape = QuickMenuShape(count: 6)
        for place in 0..<6 {
            let offset = shape.offset(place)
            for far in [0.3, 1, 5] {
                XCTAssertEqual(shape.place(towards: CGPoint(x: offset.x * far, y: offset.y * far), from: .zero, held: nil), place)
            }
        }
        XCTAssertNil(shape.place(towards: CGPoint(x: 20, y: 10), from: .zero, held: 2))
    }

    /// On the border between two it doesn't change with every tremble.
    func testAChoiceIsHeldALittleBeyondItsBorder() {
        let shape = QuickMenuShape(count: 6)
        func at(_ degrees: Double) -> CGPoint { CGPoint(x: 100 * sin(degrees * .pi / 180), y: -100 * cos(degrees * .pi / 180)) }
        XCTAssertEqual(shape.place(towards: at(32), from: .zero, held: 0), 0)
        XCTAssertEqual(shape.place(towards: at(32), from: .zero, held: nil), 1)
        XCTAssertEqual(shape.place(towards: at(40), from: .zero, held: 0), 1)
        XCTAssertEqual(shape.place(towards: at(-32), from: .zero, held: 0), 0)
        XCTAssertEqual(shape.place(towards: at(-32), from: .zero, held: nil), 5)
    }

    // MARK: Squeeze and let go

    func testLettingGoWhereItBeganLeavesItOpenForATap() {
        var menu = opened()
        menu.hover(at: beside(tip, 8, -6), time: 10.1)
        XCTAssertNil(menu.release(time: 10.2))
        XCTAssertEqual(menu.phase, .waiting)
        let redo = beside(tip, menu.shape.offset(1).x, menu.shape.offset(1).y)
        menu.down(at: redo, isFinger: false, time: 12)
        XCTAssertEqual(menu.over, 1)
        XCTAssertEqual(menu.up(at: redo, time: 12.1), 1)
        XCTAssertFalse(menu.isOpen)
        XCTAssertNil(menu.up(at: redo, time: 12.2), "It runs once")
    }

    func testAFingerChoosesToo() {
        var menu = opened(held: false)
        let undo = beside(tip, menu.shape.offset(5).x, menu.shape.offset(5).y)
        menu.down(at: undo, isFinger: true, time: 12)
        XCTAssertEqual(menu.up(at: undo, time: 12.1), 5)
    }

    func testATapElsewhereClosesIt() {
        for away in [CGPoint(x: 0, y: 0), CGPoint(x: 260, y: 0)] {
            for isFinger in [false, true] {
                var menu = opened(held: false)
                let point = beside(tip, away.x, away.y)
                menu.down(at: point, isFinger: isFinger, time: 12)
                XCTAssertNil(menu.up(at: point, time: 12.1))
                XCTAssertFalse(menu.isOpen, "\(away) finger \(isFinger)")
            }
        }
    }

    /// A hand comes down beside the menu on the way to an action.
    func testAHandThatRestsClosesNothing() {
        var menu = opened(held: false)
        let hand = beside(tip, 250, 200)
        menu.down(at: hand, isFinger: true, time: 12)
        XCTAssertNil(menu.up(at: hand, time: 14))
        XCTAssertEqual(menu.phase, .waiting)
        menu.down(at: hand, isFinger: true, time: 15)
        let brush = beside(tip, 0, -100)
        menu.down(at: brush, isFinger: false, time: 15.2)
        XCTAssertEqual(menu.up(at: brush, time: 15.3), 0, "The tip counts while a hand rests")
    }

    func testATouchTakenAwayRunsNothing() {
        var menu = opened(held: false)
        menu.down(at: beside(tip, 0, -100), isFinger: true, time: 12)
        menu.cancelTouch()
        XCTAssertEqual(menu.phase, .waiting)
        XCTAssertNil(menu.over)
        XCTAssertNil(menu.up(at: beside(tip, 0, -100), time: 12.1))
    }

    // MARK: Squeeze, move, let go

    func testLettingGoOverAnActionRunsIt() {
        var menu = opened()
        menu.hover(at: beside(tip, 90, 60), time: 10.8)
        XCTAssertEqual(menu.over, 2)
        XCTAssertEqual(menu.release(time: 11), 2)
        XCTAssertFalse(menu.isOpen)
        XCTAssertNil(menu.release(time: 11.1), "The same squeeze ends once")
    }

    func testAFastFlickIsEnough() {
        var menu = opened()
        menu.hover(at: beside(tip, 0, 45), time: 10.05)
        XCTAssertEqual(menu.release(time: 10.1), 3)
    }

    func testBackInTheMiddleNothingRuns() {
        var menu = opened()
        menu.hover(at: beside(tip, 0, -90), time: 10.5)
        XCTAssertEqual(menu.over, 0)
        menu.hover(at: beside(tip, 5, -5), time: 11)
        XCTAssertNil(menu.over)
        XCTAssertNil(menu.release(time: 11.2))
        XCTAssertFalse(menu.isOpen, "It was used, so it doesn't stay open")
    }

    func testAStrokeDuringASqueezeClosesIt() {
        var menu = opened()
        menu.hover(at: beside(tip, 0, -90), time: 10.5)
        menu.down(at: beside(tip, 0, -90), isFinger: true, time: 10.6)
        XCTAssertTrue(menu.isOpen, "A hand may rest")
        menu.down(at: beside(tip, 0, -90), isFinger: false, time: 10.7)
        XCTAssertFalse(menu.isOpen)
        XCTAssertNil(menu.release(time: 11))
        XCTAssertNil(menu.up(at: beside(tip, 0, -90), time: 11))
    }

    // MARK: Near an edge

    func testAFlickAtAnEdgeCountsFromTheTip() {
        // The menu has moved in, and the tip lies on its left actions.
        let edge = CGPoint(x: 4, y: 350)
        var menu = opened(at: edge, count: 4)
        XCTAssertNotEqual(menu.middle, edge)
        menu.hover(at: beside(edge, 50, 0), time: 10.1)
        XCTAssertEqual(menu.release(time: 10.15), 1, "To the right")
        menu = opened(at: edge, count: 4)
        menu.hover(at: beside(edge, 50, 0), time: 10.1)
        menu.hover(at: beside(edge, 53, 2), time: 11)
        XCTAssertEqual(menu.release(time: 11.2), 1, "Holding still changes nothing")
    }

    func testAtAnEdgeWhatIsUnderTheTipCounts() {
        let corner = CGPoint(x: 2, y: 2)
        var menu = opened(at: corner)
        for place in 0..<6 where !menu.shape.frame(place, around: menu.middle).insetBy(dx: -30, dy: -30).contains(corner) {
            for time in [10.2, 11] {
                menu = opened(at: corner)
                let frame = menu.shape.frame(place, around: menu.middle)
                menu.hover(at: CGPoint(x: frame.midX, y: frame.midY), time: time)
                XCTAssertEqual(menu.over, place, "at \(time)")
            }
        }
        menu = opened(at: corner)
        menu.hover(at: menu.middle, time: 11)
        XCTAssertNil(menu.release(time: 11.1), "Its middle is the way out, wherever it is")
    }
}

@MainActor
final class QuickMenuModelTests: XCTestCase {
    private final class Pad: PencilPad {
        var place = CGRect(x: 0, y: 0, width: 1000, height: 700)
        var lastTip: CGPoint?
        var isDrawing = false
        var left = 0
        func leaveComputer() { left += 1 }
    }

    private var now = 100.0
    private let pad = Pad()
    private var ran: [(place: UInt32, at: CGPoint)] = []

    private func model() -> QuickMenuModel {
        let model = QuickMenuModel(clock: { [unowned self] in now })
        model.places = (1...6).map { .init(id: $0, name: "\($0)", symbol: "undo") }
        model.pad = pad
        model.screen = pad.place
        model.run = { [unowned self] in ran.append(($0.id, $1)) }
        return model
    }

    func testAnActionRunsOnceAndSaysWhereTheTipWas() {
        let menu = model(), tip = CGPoint(x: 300, y: 300)
        menu.squeeze(.began, at: tip)
        XCTAssertEqual(pad.left, 1, "The computer sees the Pencil leave")
        now += 0.1
        menu.squeeze(.changed, at: CGPoint(x: 300, y: 200))
        menu.squeeze(.ended, at: CGPoint(x: 300, y: 200))
        menu.squeeze(.ended, at: CGPoint(x: 300, y: 200))
        XCTAssertEqual(ran.map(\.place), [1])
        XCTAssertEqual(ran.first?.at, tip)
        XCTAssertEqual(menu.ring?.isOpen, false)
        XCTAssertEqual(menu.ring?.ran, 0)
    }

    func testAnotherSqueezeClosesIt() {
        let menu = model()
        menu.squeeze(.began, at: CGPoint(x: 300, y: 300))
        menu.squeeze(.ended, at: CGPoint(x: 300, y: 300))
        XCTAssertTrue(menu.isOpen)
        menu.squeeze(.began, at: CGPoint(x: 300, y: 200))
        menu.squeeze(.ended, at: CGPoint(x: 300, y: 200))
        XCTAssertFalse(menu.isOpen)
        XCTAssertTrue(ran.isEmpty)
        menu.squeeze(.began, at: CGPoint(x: 500, y: 300))
        XCTAssertEqual(menu.ring?.middle, CGPoint(x: 500, y: 300))
    }

    func testItOpensWhereTheTipWasSeenLast() {
        let menu = model()
        menu.squeeze(.began, at: nil)
        XCTAssertEqual(menu.ring?.start, CGPoint(x: 500, y: 350), "The middle of the pad")
        menu.close()
        pad.lastTip = CGPoint(x: 400, y: 200)
        menu.squeeze(.began, at: nil)
        XCTAssertEqual(menu.ring?.start, pad.lastTip)
    }

    func testNothingRunsAfterItWasClosedFromOutside() {
        let menu = model()
        menu.squeeze(.began, at: CGPoint(x: 300, y: 300))
        menu.hover(at: CGPoint(x: 300, y: 200))
        menu.close()
        menu.squeeze(.ended, at: CGPoint(x: 300, y: 200))
        menu.choose(0)
        XCTAssertTrue(ran.isEmpty)
        menu.squeeze(.began, at: CGPoint(x: 300, y: 300))
        menu.hover(at: CGPoint(x: 300, y: 200))
        menu.squeeze(.cancelled, at: nil)
        XCTAssertFalse(menu.isOpen)
        XCTAssertTrue(ran.isEmpty)
    }

    func testNoMenuWhileDrawingOrWithoutActions() {
        let menu = model()
        pad.isDrawing = true
        menu.squeeze(.began, at: nil)
        XCTAssertFalse(menu.isOpen)
        pad.isDrawing = false
        menu.places = []
        menu.squeeze(.began, at: nil)
        XCTAssertFalse(menu.isOpen)
        XCTAssertEqual(pad.left, 0)
    }

    /// The area can be smaller than the menu. Then the whole screen is its room.
    func testASmallPadBorrowsTheScreen() throws {
        pad.place = CGRect(x: 400, y: 300, width: 220, height: 130)
        let menu = model()
        menu.screen = CGRect(x: 0, y: 0, width: 1000, height: 700)
        menu.squeeze(.began, at: CGPoint(x: 410, y: 310))
        let ring = try XCTUnwrap(menu.ring)
        XCTAssertEqual(ring.middle, CGPoint(x: 410, y: 310))
    }

    func testBigTextMakesItBiggerAsFarAsThereIsRoom() throws {
        let menu = model()
        menu.scale = 1.5
        menu.squeeze(.began, at: nil)
        XCTAssertEqual(menu.ring?.shape.scale, 1.5)
        menu.close()
        pad.place = CGRect(x: 0, y: 0, width: 1000, height: 360)
        menu.squeeze(.began, at: nil)
        let ring = try XCTUnwrap(menu.ring)
        XCTAssertGreaterThan(ring.shape.scale, 1)
        XCTAssertTrue(ring.shape.fits(in: CGSize(width: 1000, height: 360)))
    }

    func testVoiceOverChoosesByName() {
        let menu = model()
        menu.toggle(at: CGPoint(x: 300, y: 300))
        menu.choose(3)
        XCTAssertEqual(ran.map(\.place), [4])
        XCTAssertFalse(menu.isOpen)
        menu.toggle(at: nil)
        menu.toggle(at: nil)
        XCTAssertFalse(menu.isOpen)
    }
}

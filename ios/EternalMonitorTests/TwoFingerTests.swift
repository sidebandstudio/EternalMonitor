import UIKit
import XCTest
@testable import EternalMonitor

/// Fingers that join or lift while two of them scroll. The picture is as
/// large as the PC's, so a point is a pixel.
@MainActor
final class TwoFingerTests: XCTestCase {
    private final class Finger: UITouch {
        var point: CGPoint
        var now: UITouch.Phase = .began
        init(_ x: CGFloat, _ y: CGFloat) { point = CGPoint(x: x, y: y); super.init() }
        override var type: UITouch.TouchType { .direct }
        override var phase: UITouch.Phase { now }
        override func location(in view: UIView?) -> CGPoint { point }
    }

    private final class Event: UIEvent {
        let touches: Set<UITouch>
        init(_ touches: Set<UITouch>) { self.touches = touches; super.init() }
        override var allTouches: Set<UITouch>? { touches }
    }

    /// The fingers on the glass, and what the PC is told of them.
    private final class Glass {
        let view = RelayTouchUIView(frame: CGRect(x: 0, y: 0, width: 1000, height: 1000))
        private var down: [Finger] = []
        private(set) var events: [WireInputEvent] = []

        init(video: CGSize = CGSize(width: 1000, height: 1000)) {
            view.videoSize = video
            view.onEvents = { [weak self] in self?.events += $0 }
        }

        var scrolled: [[Int]] { events.filter { $0.kind == 3 }.map { [Int($0.scrollDx), Int($0.scrollDy)] } }

        func land(_ fingers: Finger...) {
            down += fingers
            view.touchesBegan(Set(fingers), with: Event(Set(down)))
        }

        /// `lifting` lifts in the same event, as UIKit reports it: the moves first.
        func slide(_ fingers: Finger..., x: CGFloat = 0, y: CGFloat = 0, lifting: Finger? = nil) {
            // Past the relay's move interval.
            Thread.sleep(forTimeInterval: 0.006)
            for finger in fingers { finger.point.x += x; finger.point.y += y; finger.now = .moved }
            lifting?.now = .ended
            view.touchesMoved(Set(fingers), with: Event(Set(down)))
            if let lifting { lift(lifting) }
        }

        func lift(_ finger: Finger, cancelled: Bool = false) {
            finger.now = cancelled ? .cancelled : .ended
            let event = Event(Set(down))
            if cancelled { view.touchesCancelled([finger], with: event) } else { view.touchesEnded([finger], with: event) }
            down.removeAll { $0 === finger }
        }
    }

    /// One finger after the other, or both at once; either lifts first.
    func testAStraightSwipeStaysStraight() {
        for together in [true, false] {
            for leftLiftsFirst in [true, false] {
                let glass = Glass()
                let left = Finger(400, 300), right = Finger(600, 300)
                if together { glass.land(left, right) } else { glass.land(left); glass.land(right) }
                glass.slide(left, right, y: 11)
                let (first, last) = leftLiftsFirst ? (left, right) : (right, left)
                glass.lift(first)
                glass.slide(last, y: 1)
                glass.lift(last)
                XCTAssertEqual(glass.scrolled, [[0, 11], [0, 1]], "together=\(together) leftLiftsFirst=\(leftLiftsFirst)")
                XCTAssertEqual(glass.events.count, 2, "nothing but the scroll")
            }
        }
    }

    func testASidewaysSwipeKeepsItsLength() {
        let glass = Glass()
        let upper = Finger(300, 400), lower = Finger(300, 600)
        glass.land(upper)
        glass.land(lower)
        glass.slide(upper, lower, x: 20)
        glass.lift(upper)
        glass.slide(lower, x: 5)
        XCTAssertEqual(glass.scrolled, [[20, 0], [5, 0]])
    }

    func testAFingerThatIsCancelledOrComesBackMovesNothing() {
        let glass = Glass()
        let left = Finger(400, 300), right = Finger(600, 300), again = Finger(700, 500)
        glass.land(left)
        glass.land(right)
        glass.slide(left, right, y: 10)
        glass.lift(right, cancelled: true)
        glass.slide(left, y: 7)
        glass.land(again)
        glass.slide(left, again, y: 9)
        XCTAssertEqual(glass.scrolled, [[0, 10], [0, 7], [0, 9]])
    }

    func testADragJoinedByASecondFingerScrollsFromBothAtOnce() {
        let glass = Glass()
        let first = Finger(400, 300), second = Finger(600, 340)
        glass.land(first)
        glass.slide(first, y: 50)
        glass.land(second)
        glass.slide(first, second, y: 8)
        XCTAssertEqual(glass.scrolled, [[0, 8]])
    }

    /// The other finger moves in the very event that lifts one.
    func testALiftWithAMoveInTheSameEventMovesNothingSideways() {
        let glass = Glass()
        let left = Finger(400, 300), right = Finger(600, 300)
        glass.land(left)
        glass.land(right)
        glass.slide(left, right, y: 10)
        glass.slide(left, y: 3, lifting: right)
        glass.slide(left, y: 4)
        XCTAssertEqual(glass.scrolled.map { $0[0] }, glass.scrolled.map { _ in 0 }, "\(glass.scrolled)")
        XCTAssertEqual(glass.scrolled.last, [0, 4])
    }

    /// A 16:9 picture has bars above and below. The mean lies on one until the
    /// fingers come up onto the picture.
    func testFingersThatComeFromABarStartWhereTheyReachThePicture() {
        let glass = Glass(video: CGSize(width: 1000, height: 500))
        let left = Finger(400, 740), right = Finger(600, 860)
        glass.land(left)
        glass.land(right)
        glass.slide(left, right, y: -60)
        XCTAssertEqual(glass.scrolled, [])
        glass.slide(left, right, y: -10)
        XCTAssertEqual(glass.scrolled, [[0, -10]])
    }
}

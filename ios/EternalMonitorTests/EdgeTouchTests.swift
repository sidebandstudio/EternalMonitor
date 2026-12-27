import SwiftUI
import UIKit
import XCTest
@testable import EternalMonitor

/// Touches at the bottom edge, where the PC has its taskbar.
@MainActor
final class EdgeTouchTests: XCTestCase {
    private typealias Phase = TouchRelayMachine.Phase

    private final class TestTouch: UITouch {
        var point: CGPoint
        var time: TimeInterval = 1
        let touchType: UITouch.TouchType
        init(_ x: CGFloat, _ y: CGFloat, _ type: UITouch.TouchType) {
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

    /// What the PC has been told since the last look.
    private final class Screen {
        let view = RelayTouchUIView(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        private var events: [WireInputEvent] = []

        init(pen: Bool) {
            view.videoSize = CGSize(width: 1000, height: 1000)
            view.nativePenSupported = pen
            view.onEvents = { [weak self] in self?.events += $0 }
        }

        func told() -> [WireInputEvent] { defer { events = [] }; return events }
    }

    // MARK: The edge is the PC's

    private func shown(_ view: some View) async throws -> UIViewController {
        let manager = ConnectionManager()
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let page = UIHostingController(rootView: view.environmentObject(manager)
            .environmentObject(StreamControlsModel()).environmentObject(AppSettings()))
        window.rootViewController = page
        window.isHidden = false
        addTeardownBlock { await MainActor.run { manager.cancel(); window.isHidden = true } }
        let deadline = Date().addingTimeInterval(5)
        while !page.preferredScreenEdgesDeferringSystemGestures.contains(.bottom), Date() < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        return page
    }

    private func assertItsEdgesAreThePCsFirst(_ view: some View, line: UInt = #line) async throws {
        let page = try await shown(view)
        XCTAssertEqual(page.preferredScreenEdgesDeferringSystemGestures, [.left, .bottom, .right], line: line)
        XCTAssertFalse(page.prefersHomeIndicatorAutoHidden, line: line)
    }

    func testTheEdgesOfThePictureAreThePCsFirst() async throws { try await assertItsEdgesAreThePCsFirst(DisplayView()) }
    func testTheEdgesOfTheGraphicsTabletAreThePCsFirst() async throws { try await assertItsEdgesAreThePCsFirst(TabletView()) }

    // MARK: Nothing here waits with a lift

    func testAPencilTapThereLiftsAtOnceAndADoubleTapIsTwo() {
        let screen = Screen(pen: true)
        for _ in 0..<2 {
            let tip = TestTouch(50, 99.5, .pencil)
            screen.view.touchesBegan([tip], with: nil)
            XCTAssertEqual(screen.told().map(\.phase), [Phase.began])
            screen.view.touchesEnded([tip], with: nil)
            XCTAssertEqual(screen.told().map(\.phase), [Phase.ended])
        }
    }

    func testAFingersTapThereClicksAtOnceAndADoubleTapIsTwo() {
        let screen = Screen(pen: true)
        for _ in 0..<2 {
            let finger = TestTouch(50, 99.5, .direct)
            screen.view.touchesBegan([finger], with: nil)
            screen.view.touchesEnded([finger], with: nil)
            let told = screen.told().filter { $0.buttons != 0 || $0.phase == Phase.ended }
            XCTAssertEqual(told.first?.phase, Phase.began)
            XCTAssertEqual(told.last?.phase, Phase.ended)
        }
    }

    func testAStrokeFromTheEdgeAndOneThatEndsThereAreWhole() throws {
        for (from, to) in [(CGFloat(99.5), CGFloat(40)), (40, 99.5), (40, 130)] {
            let screen = Screen(pen: true)
            let tip = TestTouch(50, from, .pencil)
            screen.view.touchesBegan([tip], with: nil)
            for step in 1...4 {
                tip.move(50, from + (to - from) * CGFloat(step) / 4)
                screen.view.touchesMoved([tip], with: nil)
            }
            screen.view.touchesEnded([tip], with: nil)
            let told = screen.told()
            XCTAssertEqual(told.map(\.phase), [Phase.began] + Array(repeating: Phase.moved, count: 4) + [Phase.ended])
            let last = try XCTUnwrap(told.last)
            XCTAssertEqual(Double(last.yNorm), Double(min(to, 100)) / 100 * 65535, accuracy: 80)
        }
    }

    func testAFingersDragFromTheEdgeIsWhole() {
        let screen = Screen(pen: true)
        let finger = TestTouch(50, 99.5, .direct)
        screen.view.touchesBegan([finger], with: nil)
        for y in stride(from: CGFloat(90), through: 40, by: -10) {
            finger.move(50, y)
            screen.view.touchesMoved([finger], with: nil)
        }
        screen.view.touchesEnded([finger], with: nil)
        let held = screen.told().filter { $0.buttons != 0 || $0.phase == Phase.ended }
        XCTAssertEqual(held.first?.phase, Phase.began)
        XCTAssertGreaterThan(Double(held.first?.yNorm ?? 0), 0.99 * 65535)
        XCTAssertEqual(held.last?.phase, Phase.ended)
    }
}

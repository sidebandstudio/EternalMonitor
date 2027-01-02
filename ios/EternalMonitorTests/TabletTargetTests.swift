import XCTest
@testable import EternalMonitor

final class TabletTargetTests: XCTestCase {
    func testWholeScreenIsAnExactIdentity() {
        let target = TabletTarget()
        for value in stride(from: 0, through: 65535, by: 257) {
            let x = UInt16(value), y = UInt16.max - x
            XCTAssertEqual(target.point(x: x, y: y), .init(x: x, y: y))
        }
    }

    func testActiveAreaAndMonitorSelectionAreIndependent() {
        let target = TabletTarget(width: 0.5, height: 0.25, horizontal: 1, vertical: 0)
        let monitor = target.rect(in: CGSize(width: 3840, height: 2160))
        XCTAssertEqual(monitor, CGRect(x: 1920, y: 0, width: 1920, height: 540))
        let hand = TabletLayout(scale: 0.5, horizontal: 0, vertical: 1)
        let glass = hand.rect(in: CGSize(width: 1280, height: 960), display: monitor.size)
        XCTAssertEqual(glass, CGRect(x: 0, y: 780, width: 640, height: 180))
        XCTAssertEqual(target.point(x: 0, y: 0), .init(x: 32768, y: 0))
        XCTAssertEqual(target.point(x: .max, y: .max), .init(x: .max, y: 16384))
        XCTAssertEqual(target.point(x: 32768, y: 32768), .init(x: 49152, y: 8192))
    }

    func testLimitsAndRoundingKeepEveryTargetOnTheMonitor() {
        let bad = TabletTarget(width: -1, height: .infinity, horizontal: 20, vertical: .nan)
        XCTAssertEqual(bad.unitRect, CGRect(x: 0.95, y: 0, width: 0.05, height: 1))
        XCTAssertEqual(bad.point(x: .max, y: .max), .init(x: .max, y: .max))
        let slider = ControlPanel.Slider.targetWidth
        XCTAssertEqual(slider.rounded(0.1048, fine: true), 0.105)
        XCTAssertEqual(slider.rounded(0.1048, fine: false), 0.10)
        XCTAssertEqual(slider.rounded(0, fine: true), 0.05)
        XCTAssertEqual(ControlPanel.Slider.size.rounded(0, fine: true), 0.2)
        XCTAssertEqual(ControlPanel.Slider.targetY.rounded(1.05, fine: true), 1)
    }

    @MainActor
    func testChangingTargetEndsActiveContactInTheOldArea() {
        let pad = TabletPad(frame: CGRect(x: 0, y: 0, width: 800, height: 400))
        let target = TabletTarget(width: 0.5, height: 0.5, horizontal: 1, vertical: 1)
        let sample = PencilReading(point: .init(x: 0, y: 0), force: 0.5, maximumForce: 1,
                                   altitude: .pi / 2, azimuth: 0, timeUs: 100)
        for tool in [TabletTool.pencil, .finger] {
            var sent: [WireInputEvent] = []
            pad.send = { sent += $0 }
            func use(_ area: TabletTarget) {
                pad.configure(tool: tool, nativePen: true, moveOnly: false, mapping: 24, rect: pad.bounds, active: true, target: area)
            }
            use(target)
            pad.press(sample)
            use(TabletTarget())
            XCTAssertEqual(sent.map(\.phase), [0, 3])
            XCTAssertEqual(sent.map(\.xNorm), [32768, 32768])
            XCTAssertEqual(sent.map(\.yNorm), [32768, 32768])
            XCTAssertEqual(sent.map(\.keycode), [24, 24])
            XCTAssertEqual(sent.first?.pressureX1000, tool == .pencil ? 500 : 0)
            XCTAssertFalse(pad.isDrawing)
            sent = []
            pad.press(sample)
            XCTAssertEqual(sent.first?.xNorm, 0)
            pad.cancel()
        }
    }

    @MainActor
    func testHoverMenuAndMiddleDragLandAtTheSamePlace() throws {
        let pad = TabletPad(frame: CGRect(x: 0, y: 0, width: 400, height: 300))
        pad.supportsHolds = true
        var sent: [WireInputEvent] = []
        pad.send = { sent += $0 }
        pad.configure(tool: .pencil, nativePen: true, moveOnly: false, mapping: 11, rect: pad.bounds, active: true,
                      target: TabletTarget(width: 0.5, height: 0.5, horizontal: 1, vertical: 0))
        let centre = CGPoint(x: 200, y: 150)
        let expected = try XCTUnwrap(pad.tip(at: centre))
        XCTAssertEqual(expected.x, 49152)
        XCTAssertEqual(expected.y, 16384)
        pad.hover(centre, altitude: .pi / 2, azimuth: 0)
        XCTAssertEqual(sent.last?.xNorm, expected.x)
        XCTAssertEqual(sent.last?.yNorm, expected.y)
        XCTAssertTrue(pad.hold(.middle, at: centre, midStroke: false))
        XCTAssertEqual(sent.last?.xNorm, expected.x)
        XCTAssertEqual(sent.last?.yNorm, expected.y)
        pad.holdMoved(to: .zero)
        XCTAssertEqual(sent.last?.xNorm, 32768)
        XCTAssertEqual(sent.last?.yNorm, 0)
        pad.letGo()
    }

    @MainActor
    func testNewMappingAndSessionForgetCroppedTarget() {
        let controls = StreamControlsModel()
        controls.fineArea = true
        controls.editingMonitor = true
        controls.tabletTarget.width = 0.3
        controls.clearMonitorArea()
        XCTAssertEqual(controls.tabletTarget, TabletTarget())
        XCTAssertFalse(controls.editingMonitor)
        controls.tabletTarget.height = 0.2
        controls.reset()
        XCTAssertFalse(controls.fineArea)
        XCTAssertEqual(controls.tabletTarget, TabletTarget())
    }
}

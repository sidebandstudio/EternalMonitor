import XCTest
@testable import EternalMonitor

/// iPhone Duo takes only the USB-C Pencil: tilt, but no pressure and no hover.
/// The rule is the iPad's (see `PencilPressureTests`), but the app starts out
/// knowing that the sensor is missing, so it never waits to find out.
@MainActor
final class DuoPencilTests: XCTestCase {
    func testOnlyAnIPhoneStartsWithoutASensor() {
        XCTAssertEqual(PencilPressure.startingSensor, DeviceNoun.isPhone ? .missing : .unknown)
    }

    /// Whatever such a Pencil reports, and even when UIKit marks it as an
    /// estimate, the very first point is drawn at 500.
    func testTheFirstStrokeIsSteadyFromItsFirstPoint() {
        for expectsForce in [true, false] {
            for forces in [[1, 1, 1], [0, 0, 0], [0, 1, 1]] as [[CGFloat]] {
                for (name, events) in draw(forces, expectsForce: expectsForce) {
                    XCTAssertEqual(events.map(\.pressureX1000), [500, 500, 500, 0], "\(name) \(forces) \(expectsForce)")
                    XCTAssertEqual(events.map(\.phase), [0, 1, 1, 2], "\(name) \(forces) \(expectsForce)")
                    XCTAssertTrue(events.allSatisfy { $0.tiltX == 45 && $0.tiltY == 0 }, name)
                }
            }
        }
    }

    /// Should a later Pencil sense pressure on an iPhone, it is sent as
    /// measured from its first real force on.
    func testARealForceIsBelieved() {
        for (name, events) in draw([0, 2, 3], expectsForce: true) {
            XCTAssertEqual(events.map(\.pressureX1000), [500, 500, 750, 0], name)
        }
        for (name, events) in draw([2, 0.4, 0], expectsForce: true) {
            XCTAssertEqual(events.map(\.pressureX1000), [500, 100, 0, 0], name)
        }
    }

    func testHoverSendsNoPressure() {
        var pen = PencilRelayMachine()
        pen.pressure = missing()
        let hover = pen.hover(PencilReading(point: .init(x: 100, y: 200), force: 0, maximumForce: 1,
                                            altitude: .pi / 4, azimuth: 0, timeUs: 1))
        XCTAssertEqual(hover.map(\.pressureX1000), [0])
        XCTAssertEqual(hover.map(\.buttons), [0])
        XCTAssertEqual(pen.hover(nil).map(\.pressureX1000), [0])
    }

    private func missing() -> PencilPressure { PencilPressure(sensor: .missing, log: { _ in }) }

    /// The first stroke after the app starts, on the picture and on the
    /// graphics tablet.
    private func draw(_ forces: [CGFloat], expectsForce: Bool) -> [(String, [WireInputEvent])] {
        let frame = CGRect(x: 0, y: 0, width: 466, height: 678)
        var events: [WireInputEvent] = []
        let picture = RelayTouchUIView(frame: frame)
        picture.pressure = missing()
        picture.videoSize = CGSize(width: 1920, height: 1080)
        picture.nativePenSupported = true
        picture.onEvents = { events += $0 }
        let pad = TabletPad(frame: frame)
        pad.pressure = missing()
        pad.configure(tool: .pencil, nativePen: true, moveOnly: false, mapping: 1, rect: frame, active: true)
        pad.send = { events += $0 }
        return [("picture", picture), ("tablet", pad)].map { (name: String, view: UIView) in
            events = []
            let tip = Tip()
            tip.expectsForce = expectsForce
            for (index, force) in forces.enumerated() {
                tip.sampleForce = force
                tip.time += 1
                if index == 0 { view.touchesBegan([tip], with: nil) } else { view.touchesMoved([tip], with: nil) }
            }
            view.touchesEnded([tip], with: nil)
            return (name, events)
        }
    }
}

private final class Tip: UITouch {
    var sampleForce: CGFloat = 0
    var expectsForce = false
    var time: TimeInterval = 1
    override var type: UITouch.TouchType { .pencil }
    override var timestamp: TimeInterval { time }
    override var force: CGFloat { sampleForce }
    override var maximumPossibleForce: CGFloat { 4 }
    override var estimatedPropertiesExpectingUpdates: UITouch.Properties { expectsForce ? [.force] : [] }
    override var altitudeAngle: CGFloat { .pi / 4 }
    override func azimuthAngle(in view: UIView?) -> CGFloat { 0 }
    override func location(in view: UIView?) -> CGPoint { CGPoint(x: 233, y: 339) }
    override func preciseLocation(in view: UIView?) -> CGPoint { CGPoint(x: 233, y: 339) }
}

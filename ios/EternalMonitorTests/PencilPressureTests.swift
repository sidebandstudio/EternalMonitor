import XCTest
@testable import EternalMonitor

/// A Pencil without a pressure sensor draws at a steady 500. One with a sensor
/// sends exactly what it measures, from its first touch.
@MainActor
final class PencilPressureTests: XCTestCase {
    private nonisolated static let maximum: CGFloat = 25.0 / 6

    /// What UIKit reports for one stroke: each force, and whether it still
    /// expects to replace the estimate with a measured one.
    private struct Series {
        var forces: [CGFloat]
        var expectsForce = true
        var maximum = PencilPressureTests.maximum

        /// What every version of the app has sent for a Pencil with a sensor.
        var measured: [UInt16] { forces.map { UInt16((min(1, $0 / maximum) * 1000).rounded()) } }
    }

    /// Pencils with a sensor. The estimate comes first, then what was measured.
    private static let withSensor: [String: Series] = [
        "ordinary": Series(forces: [1.0 / 3, 1.0 / 3, 0.41, 0.62, 0.94, 1.3, 1.21, 0.7, 0.2, 0]),
        "soft first touch": Series(forces: [0, 0, 0, 0.004, 0.013, 0.021, 0.034, 0.02, 0]),
        "so soft that nothing is measured": Series(forces: Array(repeating: 0, count: 60)),
        "estimated as an average touch": Series(forces: [1, 1, 1, 0.08, 0.05, 0.06, 0.02]),
        "passes through an average touch": Series(forces: [0.8, 0.93, 1, 1, 1.07, 1.2]),
        "pressed to the limit": Series(forces: [1.0 / 3, 2.9] + Array(repeating: maximum, count: 60)),
        "tap": Series(forces: [1.0 / 3, 0]),
    ]

    /// Pencils without one: the constant seen on the USB-C Pencil, no force at
    /// all, and no maximum either.
    private static let withoutSensor: [String: Series] = [
        "constant": Series(forces: Array(repeating: 1, count: 12), expectsForce: false),
        "no force": Series(forces: Array(repeating: 0, count: 12), expectsForce: false),
        "no force before the constant": Series(forces: [0, 1, 1, 1, 1, 0], expectsForce: false),
        "no maximum": Series(forces: [0, 0, 0], expectsForce: false, maximum: 0),
        "tap": Series(forces: [1], expectsForce: false),
    ]

    private enum Surface: CaseIterable { case picture, drawingMode, tablet, mouse }

    /// The events each stroke sends from a real view, as the app starts.
    private func draw(_ strokes: [Series], on surface: Surface, altitude: CGFloat = .pi / 4,
                      log: @escaping (String) -> Void = { _ in }) -> [[WireInputEvent]] {
        let frame = CGRect(x: 0, y: 0, width: 400, height: 400)
        let pressure = PencilPressure(log: log)
        var events: [WireInputEvent] = []
        let view: UIView
        if surface == .tablet {
            let pad = TabletPad(frame: frame)
            pad.pressure = pressure
            pad.send = { events += $0 }
            pad.configure(tool: .pencil, nativePen: true, moveOnly: false, mapping: 1, rect: frame, active: true)
            view = pad
        } else {
            let relay = RelayTouchUIView(frame: frame)
            relay.pressure = pressure
            relay.videoSize = frame.size
            relay.nativePenSupported = surface != .mouse
            relay.drawingMode = surface == .drawingMode
            relay.onEvents = { events += $0 }
            view = relay
        }
        var time = 1.0
        return strokes.map { series in
            events = []
            let tip = Tip(series.maximum, altitude)
            for (index, force) in series.forces.enumerated() {
                time += 0.01
                (tip.sampleForce, tip.expectsForce, tip.time) = (force, series.expectsForce, time)
                if index == 0 { view.touchesBegan([tip], with: nil) } else { view.touchesMoved([tip], with: nil) }
                // The mouse path sends at most one move each 4 ms of real time.
                if surface == .mouse { Thread.sleep(forTimeInterval: 0.005) }
            }
            view.touchesEnded([tip], with: nil)
            return events
        }
    }

    private func pressures(_ events: [WireInputEvent]) -> [UInt16] {
        events.filter { $0.phase < 2 && $0.buttons == 1 }.map(\.pressureX1000)
    }

    /// The one that matters most: nobody's drawing changes.
    func testAPencilWithASensorSendsWhatItMeasures() {
        for surface in [Surface.picture, .drawingMode, .tablet] {
            for (name, series) in Self.withSensor {
                for events in draw([series, series, series], on: surface) {
                    XCTAssertEqual(pressures(events), series.measured, "\(name) on \(surface)")
                    XCTAssertTrue(events.allSatisfy { $0.tiltX == 45 && $0.tiltY == 0 }, "\(name) on \(surface)")
                }
            }
        }
    }

    func testAPencilWithASensorIsUnchangedAsAMouse() {
        for (name, series) in Self.withSensor {
            for events in draw([series, series], on: .mouse) {
                let moves = series.forces.dropFirst().map { UInt16($0 / series.maximum * 1000) }
                XCTAssertEqual(pressures(events), [0] + moves, name)
            }
        }
    }

    func testAPencilWithoutASensorDrawsSteadilyFromItsFirstPoint() {
        for surface in Surface.allCases {
            for (name, series) in Self.withoutSensor {
                for events in draw([series, series], on: surface) {
                    XCTAssertEqual(pressures(events), Array(repeating: 500, count: series.forces.count),
                                   "\(name) on \(surface)")
                    XCTAssertEqual(events.last?.phase, 2, "\(name) on \(surface)")
                    XCTAssertEqual(events.last?.pressureX1000, 0, "\(name) on \(surface)")
                }
            }
        }
    }

    /// After one real force, readings that look like no sensor are a radio
    /// that dropped out, not another Pencil.
    func testOneRealForceSettlesIt() throws {
        let real = try XCTUnwrap(Self.withSensor["ordinary"])
        for (name, series) in Self.withoutSensor where series.maximum > 0 {
            let strokes = draw([real, series], on: .picture)
            XCTAssertEqual(pressures(strokes[1]), series.measured, name)
        }
    }

    /// If UIKit ever leaves the first estimate unmarked, the stroke goes back
    /// to what is measured at the first real force, and stays there.
    func testARealForceEndsTheSteadyPressureAtOnce() {
        let series = Series(forces: [0, 0.05, 0, 0.09], expectsForce: false)
        let strokes = draw([series, series], on: .picture)
        XCTAssertEqual(pressures(strokes[0]), [500, 12, 0, 22])
        XCTAssertEqual(pressures(strokes[1]), series.measured)
    }

    /// A Pencil without a sensor whose constant is marked as an estimate shows
    /// itself in one stroke. A shorter or cancelled one says nothing.
    func testAConstantMarkedAsAnEstimateIsLearnedFromOneStroke() {
        let long = Series(forces: Array(repeating: 1, count: PencilPressure.constantReadings))
        var short = long
        short.forces.removeLast()
        XCTAssertEqual(draw([long, short], on: .picture).map { Set(pressures($0)) }, [[240], [500]])
        XCTAssertEqual(draw([short, short], on: .picture).map { Set(pressures($0)) }, [[240], [240]])

        let pressure = PencilPressure(log: { _ in })
        var pen = PencilRelayMachine()
        pen.pressure = pressure
        for time in 1...UInt64(PencilPressure.constantReadings) {
            let reading = PencilReading(point: .init(x: 1, y: 1), force: 1, maximumForce: 4, altitude: 1, azimuth: 0,
                                        timeUs: time, expectsForce: true)
            _ = time == 1 ? pen.began(reading) : pen.moved(reading)
        }
        _ = pen.cancel()
        XCTAssertEqual(pressure.sensor, .unknown)
    }

    func testTiltIsSentWhenItIsThereAndLeftOutWhenItIsNot() throws {
        let series = try XCTUnwrap(Self.withoutSensor["constant"])
        for surface in [Surface.picture, .tablet] {
            for (altitude, tilt) in [(CGFloat.pi / 4, 45), (.pi / 2, 0), (0, 0), (.nan, 0)] as [(CGFloat, Int16)] {
                let events = draw([series], on: surface, altitude: altitude)[0]
                XCTAssertEqual(Set(events.map(\.tiltX)), [tilt], "\(altitude) on \(surface)")
                XCTAssertEqual(Set(events.map(\.tiltY)), [0], "\(altitude) on \(surface)")
            }
        }
    }

    func testAFingerOnTheTabletSaysNothingAboutThePencil() {
        let pressure = PencilPressure(log: { _ in XCTFail("a finger was logged") })
        let pad = TabletPad(frame: CGRect(x: 0, y: 0, width: 400, height: 400))
        pad.pressure = pressure
        pad.configure(tool: .finger, nativePen: true, moveOnly: false, mapping: 1, rect: pad.bounds, active: true)
        let finger = Tip(4, .pi / 2, type: .direct)
        finger.sampleForce = 2
        pad.touchesBegan([finger], with: nil)
        pad.touchesEnded([finger], with: nil)
        XCTAssertEqual(pressure.sensor, .unknown)
        XCTAssertNil(pressure.report)
    }

    /// Forces that aren't numbers don't stop the app.
    func testReadingsThatAreNotNumbers() {
        let series = Series(forces: [.nan, .infinity, .nan], expectsForce: false)
        XCTAssertEqual(pressures(draw([series], on: .picture, altitude: .nan)[0]), [500, 500, 500])
    }

    func testDiagnosticsSayWhatThePencilReportsForTheFirstStrokes() throws {
        for surface in Surface.allCases {
            var lines: [String] = []
            let series = Series(forces: [1, 1, 1], expectsForce: false)
            _ = draw(Array(repeating: series, count: PencilPressure.strokesToLog + 2), on: surface) { lines.append($0) }
            XCTAssertEqual(lines.count, PencilPressure.strokesToLog, "\(surface)")
            XCTAssertEqual(lines.first, "force=1.000-1.000 first=1.000 maximum=4.167 angle=45-45 readings=3 "
                + "update_expected=false sensor=unknown sent=steady", "\(surface)")
        }
        var lines: [String] = []
        _ = draw([try XCTUnwrap(Self.withSensor["ordinary"])], on: .picture) { lines.append($0) }
        XCTAssertEqual(lines, ["force=0.000-1.300 first=0.333 maximum=4.167 angle=45-45 readings=10 "
            + "update_expected=true sensor=present sent=measured"])
    }
}

private final class Tip: UITouch {
    let maximum: CGFloat
    let altitude: CGFloat
    let touchType: UITouch.TouchType
    var sampleForce: CGFloat = 0
    var expectsForce = false
    var time: TimeInterval = 1
    init(_ maximum: CGFloat, _ altitude: CGFloat, type: UITouch.TouchType = .pencil) {
        self.maximum = maximum
        self.altitude = altitude
        touchType = type
        super.init()
    }
    override var type: UITouch.TouchType { touchType }
    override var timestamp: TimeInterval { time }
    override var force: CGFloat { sampleForce }
    override var maximumPossibleForce: CGFloat { maximum }
    override var estimatedPropertiesExpectingUpdates: UITouch.Properties { expectsForce ? [.force] : [] }
    override var altitudeAngle: CGFloat { altitude }
    override func azimuthAngle(in view: UIView?) -> CGFloat { 0 }
    override func location(in view: UIView?) -> CGPoint { CGPoint(x: 200, y: 200) }
    override func preciseLocation(in view: UIView?) -> CGPoint { CGPoint(x: 200, y: 200) }
}

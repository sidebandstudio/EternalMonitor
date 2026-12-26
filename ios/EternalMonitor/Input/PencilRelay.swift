import CoreGraphics
import UIKit

/// A measured Pencil sample. No predicted points are sent to a remote app:
/// Windows cannot retract an already-painted brush stroke.
struct PencilReading {
    var point: TouchRelayMachine.Point
    var pressure: UInt16
    var tiltX: Int16
    var tiltY: Int16
    /// As `WireInputEvent.roll`.
    var roll: UInt16?
    var timeUs: UInt64
    let force: CGFloat
    let maximumForce: CGFloat
    let altitude: CGFloat
    /// UIKit still expects to replace this estimated force with a measured one.
    let expectsForce: Bool

    init(point: TouchRelayMachine.Point, force: CGFloat, maximumForce: CGFloat,
         altitude: CGFloat, azimuth: CGFloat, roll: UInt16? = nil, timeUs: UInt64, expectsForce: Bool = false) {
        self.point = point
        self.force = force
        self.maximumForce = maximumForce
        self.altitude = altitude
        self.expectsForce = expectsForce
        // A device without a pressure sensor still draws at a fixed pressure.
        let normalized = maximumForce.isFinite && maximumForce > 0 && force.isFinite
            ? min(1, max(0, force / maximumForce)) : 0.5
        pressure = UInt16((normalized * 1000).rounded())
        // UIKit's azimuth is already in this view's coordinate system. Project
        // the shaft onto XZ/YZ planes, matching Windows' signed tilt axes.
        if altitude.isFinite && azimuth.isFinite {
            let elevation = min(CGFloat.pi / 2, max(0, altitude))
            let z = sin(elevation)
            let radial = cos(elevation)
            tiltX = Int16((atan2(cos(azimuth) * radial, z) * 180 / .pi).rounded())
            tiltY = Int16((atan2(sin(azimuth) * radial, z) * 180 / .pi).rounded())
        } else {
            tiltX = 0
            tiltY = 0
        }
        self.roll = roll
        self.timeUs = timeUs
    }

    func event(phase: UInt8, contact: Bool) -> WireInputEvent {
        WireInputEvent(inputVer: 2, kind: 1, phase: phase, buttons: contact ? 1 : 0,
            eventId: 0, xNorm: point.x, yNorm: point.y,
            pressureX1000: contact && phase < 2 ? pressure : 0,
            clientTimeUs: timeUs, tiltX: tiltX, tiltY: tiltY, roll: roll)
    }
}

/// How far the Pencil is turned around its own length, as the PC takes it.
///
/// UIKit gives radians from -π to π and counts them against the clock; a pen on
/// a PC counts degrees with it. A Pencil that can't tell always says 0, so the
/// PC hears of a turn from the first that isn't 0, until the app restarts.
final class PencilRoll {
    static let shared = PencilRoll()
    private var isThere = false

    func degrees(_ angle: CGFloat) -> UInt16? {
        guard angle.isFinite else { return nil }
        if angle != 0 { isThere = true }
        guard isThere else { return nil }
        let turned = Int((-angle * 180 / .pi).rounded()) % 360
        return UInt16(turned < 0 ? turned + 360 : turned)
    }

    func degrees(_ touch: UITouch) -> UInt16? {
        if #available(iOS 17.5, *) { degrees(touch.rollAngle) } else { nil }
    }

    func degrees(_ gesture: UIHoverGestureRecognizer) -> UInt16? {
        if #available(iOS 17.5, *) { degrees(gesture.rollAngle) } else { nil }
    }
}

/// Draws at a steady pressure with a Pencil that has no pressure sensor.
///
/// UIKit doesn't name the Pencil. One with a sensor sends its force by radio,
/// so UIKit marks the first force of every stroke as an estimate it expects to
/// update. One without a sensor has nothing to send. It was seen to report a
/// constant 1, UIKit's force of an average touch, which is only a quarter of
/// the maximum. 0 is treated the same way.
///
/// A Pencil with a sensor must never draw differently, so every doubt counts
/// as a sensor, and one real force settles it until the app restarts.
final class PencilPressure {
    static let shared = PencilPressure(sensor: startingSensor)
    /// An iPhone takes only the USB-C Pencil, which has no pressure sensor.
    static var startingSensor: Sensor { DeviceNoun.isPhone ? .missing : .unknown }
    static let steadyPressure: UInt16 = 500
    /// This many readings of exactly 1 in one stroke can't come from a sensor.
    static let constantReadings = 30
    static let strokesToLog = 8

    enum Sensor: String { case unknown, present, missing }

    private struct Stroke {
        let first: PencilReading
        var count = 0
        var force: (low: CGFloat, high: CGFloat)
        var altitude: (low: CGFloat, high: CGFloat)
    }

    private(set) var sensor: Sensor
    /// The stroke being drawn has no measured pressure.
    private(set) var isSteady = false
    /// What the Pencil reported for the last stroke. Never where it was.
    private(set) var report: String?
    private var stroke: Stroke?
    private var strokesLogged = 0
    private let log: (String) -> Void

    init(sensor: Sensor = .unknown, log: @escaping (String) -> Void = { SupportDiagnostics.shared.record("info", "pencil", $0) }) {
        self.sensor = sensor
        self.log = log
    }

    func began(_ reading: PencilReading) {
        stroke = Stroke(first: reading, force: (reading.force, reading.force),
                        altitude: (reading.altitude, reading.altitude))
        isSteady = sensor == .missing || (sensor == .unknown && !reading.expectsForce)
        observe(reading)
    }

    func moved(_ reading: PencilReading) { observe(reading) }

    func ended(completed: Bool) {
        guard let stroke else { return }
        if completed, sensor == .unknown, stroke.count >= Self.constantReadings,
           Self.isAverageTouch(stroke.force.low), Self.isAverageTouch(stroke.force.high) {
            sensor = .missing
        }
        let line = Self.describe(stroke, steady: isSteady, sensor: sensor)
        report = line
        if strokesLogged < Self.strokesToLog {
            strokesLogged += 1
            log(line)
        }
        self.stroke = nil
        isSteady = false
    }

    /// The reading as it is sent to the PC.
    func drawn(_ reading: PencilReading) -> PencilReading {
        guard isSteady else { return reading }
        var reading = reading
        reading.pressure = Self.steadyPressure
        // Lying flat on the glass it couldn't draw: this Pencil has no tilt.
        if reading.altitude <= 0 {
            reading.tiltX = 0
            reading.tiltY = 0
        }
        return reading
    }

    private func observe(_ reading: PencilReading) {
        if reading.force.isFinite, reading.maximumForce > 0, reading.force != 0, !Self.isAverageTouch(reading.force) {
            sensor = .present
            isSteady = false
        }
        guard var stroke else { return }
        stroke.count += 1
        stroke.force = (min(stroke.force.low, reading.force), max(stroke.force.high, reading.force))
        stroke.altitude = (min(stroke.altitude.low, reading.altitude), max(stroke.altitude.high, reading.altitude))
        self.stroke = stroke
    }

    private static func isAverageTouch(_ force: CGFloat) -> Bool { abs(force - 1) < 0.001 }

    private static func describe(_ stroke: Stroke, steady: Bool, sensor: Sensor) -> String {
        let degrees = 180 / CGFloat.pi
        return String(format: "force=%.3f-%.3f first=%.3f maximum=%.3f angle=%.0f-%.0f",
                      stroke.force.low, stroke.force.high, stroke.first.force, stroke.first.maximumForce,
                      stroke.altitude.low * degrees, stroke.altitude.high * degrees)
            + " readings=\(stroke.count) update_expected=\(stroke.first.expectsForce)"
            + " sensor=\(sensor.rawValue) sent=\(steady ? "steady" : "measured")"
    }
}

/// Independent from finger gestures, which must never end a Pencil stroke.
struct PencilRelayMachine {
    /// Nil for a finger, whose pressure isn't sent.
    var pressure: PencilPressure? = .shared
    private(set) var isDown = false
    private var last: PencilReading?

    mutating func began(_ reading: PencilReading) -> [WireInputEvent] {
        let releases = cancel()
        isDown = true
        pressure?.began(reading)
        let sample = pressure?.drawn(reading) ?? reading
        last = sample
        return releases + [sample.event(phase: 0, contact: true)]
    }

    mutating func moved(_ reading: PencilReading) -> [WireInputEvent] {
        guard isDown, reading.timeUs > (last?.timeUs ?? 0) else { return [] }
        pressure?.moved(reading)
        let sample = pressure?.drawn(reading) ?? reading
        last = sample
        return [sample.event(phase: 1, contact: true)]
    }

    mutating func ended(_ reading: PencilReading?, cancelled: Bool) -> [WireInputEvent] {
        guard isDown, let sample = reading.map({ pressure?.drawn($0) ?? $0 }) ?? last else { return [] }
        isDown = false
        last = nil
        pressure?.ended(completed: !cancelled)
        return [sample.event(phase: cancelled ? 3 : 2, contact: true)]
    }

    mutating func hover(_ reading: PencilReading?) -> [WireInputEvent] {
        guard !isDown else { return [] }
        if let reading {
            last = reading
            return [reading.event(phase: 1, contact: false)]
        }
        guard let sample = last else { return [] }
        last = nil
        return [sample.event(phase: 2, contact: false)]
    }

    mutating func cancel() -> [WireInputEvent] {
        if isDown { return ended(nil, cancelled: true) }
        return hover(nil)
    }
}

/// The preset is fixed at connection time, like input/audio negotiation.
struct DrawingProfile {
    let enabled: Bool
    let isUSB: Bool

    func preferredFPS(_ preference: Int, maximum: Int) -> UInt8 {
        if enabled && isUSB { return UInt8(clamping: min(120, maximum)) }
        return UInt8(clamping: preference == FrameRate.automatic ? maximum : preference)
    }
}

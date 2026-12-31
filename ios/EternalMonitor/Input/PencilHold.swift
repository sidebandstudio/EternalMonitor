import Foundation

/// What the computer holds down for as long as the Pencil is squeezed.
enum PencilHold: String, CaseIterable {
    case middle = "hold_middle", space = "hold_space", control = "hold_control", shift = "hold_shift"

    /// Where this device keeps whether a squeeze that begins during a stroke
    /// counts. At first it doesn't: a hand that draws hard can squeeze.
    static let midStrokeKey = "pencil.squeeze.midStroke"

    /// The key, as the keyboard sends it, or none for the mouse button. What
    /// Ctrl does on a PC, Command does on a Mac.
    func usage(isMac: Bool) -> UInt16? {
        switch self {
        case .middle: nil
        case .space: 0x2c
        case .control: isMac ? 0xe3 : 0xe0
        case .shift: 0xe1
        }
    }

    @MainActor func name(isMac: Bool) -> String {
        switch self {
        case .middle: L("Hold middle button")
        case .space: L("Hold Space")
        case .control: isMac ? L("Hold Command") : L("Hold Ctrl")
        case .shift: L("Hold Shift")
        }
    }

    var symbol: String {
        switch self {
        case .middle: "computermouse"
        case .space: "space"
        case .control: "control"
        case .shift: "shift"
        }
    }
}

/// One squeeze that holds a key or the middle mouse button, in the events
/// that a keyboard and a mouse send. What was pressed goes up once, however
/// the squeeze ends.
struct PencilHoldMachine {
    typealias Point = TouchRelayMachine.Point

    private(set) var what: PencilHold?
    /// The computer has the press.
    private(set) var isPressed = false
    private var usage: UInt16?
    private var last = Point(x: 0, y: 0)
    /// The tip was out of reach since `last`.
    private var wasAway = false

    /// The Pencil is the mouse, and no pen, for as long as this is.
    var isMouse: Bool { what == .middle }

    /// A tip that comes back farther away than this has not dragged there.
    static let reach: Int32 = 1300

    /// The button waits for a place when the tip has none: pressed where the
    /// tip isn't, it would drag from there.
    mutating func began(_ hold: PencilHold, at point: Point?, isMac: Bool) -> [WireInputEvent] {
        let before = ended()
        what = hold
        usage = hold.usage(isMac: isMac)
        guard usage != nil else { return before + moved(to: point) }
        isPressed = true
        return before + [event(TouchRelayMachine.Phase.began)]
    }

    mutating func moved(to point: Point?) -> [WireInputEvent] {
        guard isMouse, let point else { return [] }
        defer { (last, wasAway, isPressed) = (point, false, true) }
        guard isPressed else {
            last = point
            return [event(TouchRelayMachine.Phase.began)]
        }
        if wasAway, max(abs(Int32(point.x) - Int32(last.x)), abs(Int32(point.y) - Int32(last.y))) > Self.reach {
            // As a mouse that is lifted and put down elsewhere.
            let up = event(TouchRelayMachine.Phase.ended)
            last = point
            return [up, event(TouchRelayMachine.Phase.began)]
        }
        guard point != last else { return [] }
        last = point
        return [event(TouchRelayMachine.Phase.moved)]
    }

    /// The tip is out of reach, or it left the glass.
    mutating func left() { wasAway = true }

    mutating func ended() -> [WireInputEvent] {
        defer { self = PencilHoldMachine() }
        return isPressed ? [event(TouchRelayMachine.Phase.ended)] : []
    }

    private func event(_ phase: UInt8) -> WireInputEvent {
        guard let usage else {
            return WireInputEvent(kind: 2, phase: phase, buttons: 0b100, eventId: 0, xNorm: last.x, yNorm: last.y, clientTimeUs: 0)
        }
        return WireInputEvent(kind: 4, phase: phase, buttons: 0, eventId: 0, xNorm: 0, yNorm: 0, keycode: usage,
                              modifiers: phase == TouchRelayMachine.Phase.began ? KeyboardRelayMachine.modifierBit(usage) : 0,
                              clientTimeUs: 0)
    }
}

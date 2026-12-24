import CoreGraphics
import Foundation

/// Fingers as a Windows touchscreen's: keeps how each one is and says so for
/// all of them at once (`Fingers`), again and again while any is down and a
/// little after the last one lifted. So a lost message needs no answer.
/// Pure; `RelayTouchUIView` feeds it and has the clock. The connection keeps
/// it: touch switched off and on makes another view in the same session, and
/// the PC takes a number it already had for an old message.
final class FingerRelayMachine {
    /// Windows takes ten.
    static let maxDown = 10
    /// How long a finger that lifted is still named.
    static let namedAfterUs: UInt64 = 300_000
    /// How often the message is repeated while nothing changes. The PC gives
    /// up on fingers it hasn't heard of for five times this.
    static let repeatSeconds = 0.1

    private struct Contact {
        var touch: ObjectIdentifier?
        var finger: Finger
        var endedUs: UInt64?
    }

    private var contacts: [Contact] = []
    private var nextContact: UInt8 = 0
    private var number: UInt32 = 0
    /// The PC still has to hear that nothing is left.
    private(set) var needsRepeat = false

    /// Whether the touch counts: beside the picture, or as an eleventh, it
    /// doesn't, until it lifts.
    func began(_ touch: ObjectIdentifier, at point: TouchRelayMachine.Point?, radius: UInt16) -> Bool {
        guard let point, contacts.count(where: { $0.endedUs == nil }) < Self.maxDown else { return false }
        // One that rested through 256 others still has its number.
        while contacts.contains(where: { $0.finger.contact == nextContact }) { nextContact &+= 1 }
        contacts.append(Contact(touch: touch, finger: Finger(contact: nextContact, phase: .down, xNorm: point.x, yNorm: point.y, radius: radius)))
        nextContact &+= 1
        return true
    }

    func moved(_ touch: ObjectIdentifier, to point: TouchRelayMachine.Point?, radius: UInt16) -> Bool {
        guard let point, let at = contacts.firstIndex(where: { $0.touch == touch }) else { return false }
        (contacts[at].finger.xNorm, contacts[at].finger.yNorm, contacts[at].finger.radius) = (point.x, point.y, radius)
        return true
    }

    func ended(_ touch: ObjectIdentifier, at point: TouchRelayMachine.Point?, cancelled: Bool, timeUs: UInt64) -> Bool {
        guard let at = contacts.firstIndex(where: { $0.touch == touch }) else { return false }
        if let point { (contacts[at].finger.xNorm, contacts[at].finger.yNorm) = (point.x, point.y) }
        end(at, cancelled ? .cancelled : .lifted, timeUs)
        return true
    }

    /// Ends the fingers of these touches without a tap. Those still down count
    /// for nothing until they lift. False when none was down.
    func cancel(_ touches: Set<ObjectIdentifier>, timeUs: UInt64) -> Bool {
        let down = contacts.indices.filter { at in contacts[at].touch.map(touches.contains) ?? false }
        for at in down { end(at, .cancelled, timeUs) }
        return !down.isEmpty
    }

    /// For a new session, whose PC has heard nothing. What is still down
    /// counts again after it lifts.
    func startOver() {
        (contacts, nextContact, number, needsRepeat) = ([], 0, 0, false)
    }

    private func end(_ at: Int, _ phase: FingerPhase, _ timeUs: UInt64) {
        contacts[at].touch = nil
        contacts[at].finger.phase = phase
        contacts[at].endedUs = timeUs
    }

    /// How the fingers are now.
    func message(timeUs: UInt64) -> Fingers {
        contacts.removeAll { $0.endedUs.map { timeUs &- $0 > Self.namedAfterUs } ?? false }
        // Those that ended first go when there are too many.
        while contacts.count > Fingers.maxCount, let oldest = contacts.firstIndex(where: { $0.endedUs != nil }) {
            contacts.remove(at: oldest)
        }
        needsRepeat = !contacts.isEmpty
        number &+= 1
        return Fingers(number: number, clientTimeUs: timeUs, fingers: contacts.map(\.finger))
    }
}

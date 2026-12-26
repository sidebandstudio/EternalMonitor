import Foundation

/// A PC that turns this iPad down over the cable dials it again about a
/// second after each refusal, so the refusal would repeat for as long as the
/// cable stays in. Until something changes, the iPad stops answering the
/// cable: after Busy for a wait that grows with each Busy in a row, after a
/// version refusal until the user taps Try again or Connect USB, while it asks
/// the user something for as long, and after a
/// graphics tablet refusal for a fixed wait, since the PC may go back to
/// streaming to this iPad.
struct CableHold: Equatable {
    enum Reason: Equatable {
        case busy
        case version
        case tabletNeedsInput
        /// The user decides whether to pair with this PC.
        case question
    }

    let reason: Reason
    /// When the iPad answers the cable again; nil waits for the user.
    let until: Date?

    /// The wait after `count` Busy refusals in a row. The first is short: a PC
    /// up to 0.3 also says Busy while its app quits or updates, and is back in
    /// a moment. One that says it again has another device: 30 s, doubling
    /// each time, at most 5 minutes.
    static func busySeconds(_ count: Int) -> Double {
        count <= 1 ? 5 : min(30 * pow(2, Double(min(count, 16) - 2)), 300)
    }

    static let tabletSeconds = 30.0

    /// Whether the cable still goes unanswered at `now`.
    func holds(at now: Date) -> Bool {
        until.map { now < $0 } ?? true
    }
}

import Foundation
import os

/// A running session stopped. What this iPad found out about it so far, for
/// the screen that says why. Nothing here is a guess: each fact comes from a
/// check, a reconnect attempt or the PC itself.
struct LostPC: Equatable {
    /// Whether this iPad has a network to reach the PC over; nil until checked.
    var onNetwork: Bool?
    /// How this iPad is on it, as `MovedPC.Path` names it.
    var network: String?
    /// The PC's address is one of a home network, so both have to be on it.
    var isAtHome = true
    /// A check is under way.
    var isChecking = false
    /// Why the PC went away, once known.
    var reason: ConnectionProblem?

    init(reason: ConnectionProblem? = nil) { self.reason = reason }
}

/// The PCs that showed they hold their pairing, by address: only those can
/// be asked again before this iPad connects to them by itself. Each is kept
/// with a digest of the pairing it showed, in UserDefaults.
enum ProvenPCs {
    private static let key = "provenPCs"
    private static let kept = 16

    static func contains(_ address: String, pairing: Data) -> Bool {
        entries.contains([address, NoVideoPaths.digest(pairing)])
    }

    static func remember(_ address: String, pairing: Data) {
        guard !contains(address, pairing: pairing) else { return }
        let others = entries.filter { $0.first != address }
        UserDefaults.standard.set(Array((others + [[address, NoVideoPaths.digest(pairing)]]).suffix(kept)), forKey: key)
    }

    static func forgetAll() { UserDefaults.standard.removeObject(forKey: key) }

    private static var entries: [[String]] { UserDefaults.standard.array(forKey: key) as? [[String]] ?? [] }
}

/// Whether this iPad can send to an address at all.
enum LinkCheck {
    /// Opens `link` to `host` and closes it again without sending anything.
    /// The problem that stopped it, as a connection attempt would report it,
    /// or nil: it opened, or gave no answer in `seconds`.
    static func problem(host: String, link: any MediaLink, seconds: Double = 2) async -> ConnectionProblem? {
        await withCheckedContinuation { continuation in
            let done = OSAllocatedUnfairLock(initialState: false)
            let finish: @Sendable (ConnectionProblem?) -> Void = { problem in
                guard done.withLock({ finished in defer { finished = true }; return !finished }) else { return }
                link.controlQueue.async {
                    link.onListenerReady = nil
                    link.onError = nil
                    link.stop()
                }
                continuation.resume(returning: problem)
            }
            link.onListenerReady = { _ in finish(nil) }
            link.onError = { error in finish(.linkFailure(error, isUSB: false, host: host)) }
            DispatchQueue.global().asyncAfter(deadline: .now() + seconds) { finish(nil) }
            if !link.start(host: host) { finish(nil) }
        }
    }
}

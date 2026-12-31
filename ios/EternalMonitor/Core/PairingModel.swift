import Foundation
import Combine

/// The code the PC shows, as it is typed.
@MainActor
final class PairingModel: ObservableObject, Identifiable {
    static let length = 6
    let id = UUID()
    @Published private(set) var code = ""
    /// The code goes to a PC that can't seal it, and the screen says so.
    @Published private(set) var isOpen = false
    @Published private(set) var error: String?
    @Published private(set) var submitting = false
    @Published private(set) var blockedUntil: Date?
    /// Codes the PC turned down. Each one shakes the digits once.
    @Published private(set) var refusals = 0
    /// The code just turned down, for the moment it still shows. What is
    /// typed next takes its place at once.
    private(set) var refused = ""
    /// What asks for the code, if it said so.
    var kind: Computer.Kind?

    /// Typed, pasted or from a hardware keyboard: only digits count. Nothing
    /// changes while the PC checks a code.
    func enter(_ text: String) {
        guard !submitting else { return }
        let digits = text.compactMap(\.wholeNumberValue).map(String.init).joined()
        guard !digits.isEmpty else { return }
        // A whole code replaces what was there.
        code = String((digits.count >= Self.length ? digits : code + digits).prefix(Self.length))
        error = nil
    }

    func delete() {
        guard !submitting, !code.isEmpty else { return }
        code.removeLast()
    }

    /// The PC's answer: it wants a code, didn't take this one, or had too
    /// many. The digits clear, so the next code can be typed right away.
    func reject(_ status: HelloStatus, now: Date = Date()) {
        if status == .rateLimited {
            blockedUntil = now.addingTimeInterval(60)
            error = nil
            clear()
        } else if submitting {
            error = L("That isn't the code. Try again.")
            clear()
            refusals += 1
        }
        submitting = false
    }

    /// Whether the code goes to the PC as it is. One that was typed before the
    /// screen said so went nowhere: it is typed again, or not.
    func goes(open: Bool) {
        if open, !isOpen {
            submitting = false
            error = nil
            code = ""
        }
        isOpen = open
    }

    /// The PC has no code on its screen, so it didn't look at this one.
    func showsNoCode() {
        submitting = false
        error = L("This PC doesn't show a code right now. Open EternalMonitor on it, then type the code.", on: kind)
        clear()
    }

    /// The app goes away: what was typed goes with it.
    func forget() {
        code = ""
        refused = ""
    }

    private func clear() {
        refused = code
        code = ""
    }

    func remaining(at now: Date) -> Int {
        max(0, Int(ceil(blockedUntil?.timeIntervalSince(now) ?? 0)))
    }

    /// The code to send, once all six digits are there. None goes while one
    /// is being checked or during the wait.
    func submit(now: Date = Date()) -> UInt32? {
        guard isDue(now: now), let number = UInt32(code) else { return nil }
        error = nil
        submitting = true
        return number
    }

    /// Checked after each edit and when the wait ends.
    func isDue(now: Date = Date()) -> Bool {
        code.count == Self.length && !submitting && remaining(at: now) == 0
    }

    func timedOut() {
        submitting = false
        error = L("Your PC didn't answer. Type the code again.", on: kind)
        clear()
    }
}

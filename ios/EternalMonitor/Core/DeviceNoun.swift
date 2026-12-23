import Foundation

/// What the app calls this device: "iPad", or "iPhone" on an iPhone such as
/// iPhone Duo. On iPad every message reads exactly as before, and that is the
/// form SETUP.md and QUICKSTART.txt quote: scripts/check_messages.py reads
/// `\(DeviceNoun.current)` in a message as "iPad".
enum DeviceNoun {
    static let current = noun(forModel: Feedback.Context.modelIdentifier())
    static var isPhone: Bool { current == "iPhone" }
    static let system = isPhone ? "iOS" : "iPadOS"

    /// A translated text for this device; `L` applies it. The catalog holds
    /// the iPad's, and no language translates "iPad" or "iPadOS". Korean's
    /// particles follow the word's last sound, so they change with it.
    static func worded(_ text: String, phone: Bool = isPhone) -> String {
        guard phone else { return text }
        var text = text.replacingOccurrences(of: "iPadOS", with: "iOS")
        for (after, instead) in [("를", "을"), ("가", "이"), ("는", "은"), ("와", "과"), ("로", "으로")] {
            text = text.replacingOccurrences(of: "iPad" + after, with: "iPhone" + instead)
        }
        return text.replacingOccurrences(of: "iPad", with: "iPhone")
    }

    /// From the hardware identifier, such as iPhone14,4, which any thread can
    /// read. UIDevice's interface idiom is main-actor only, and these messages
    /// are built off it too.
    static func noun(forModel model: String) -> String {
        model.hasPrefix("iPhone") ? "iPhone" : "iPad"
    }
}

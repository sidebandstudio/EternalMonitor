import Foundation

/// What the app calls this device: "iPad", or "iPhone" on an iPhone such as
/// iPhone Duo. On iPad every message reads exactly as before, and that is the
/// form SETUP.md and QUICKSTART.txt quote: scripts/check_messages.py reads
/// `\(DeviceNoun.current)` in a message as "iPad".
enum DeviceNoun {
    static let current = noun(forModel: Feedback.Context.modelIdentifier())
    static var isPhone: Bool { current == "iPhone" }
    /// The scripted Pencil and its Settings page must use the same model.
    static let pencilModel: String = {
        #if DEBUG && targetEnvironment(simulator)
        let environment = ProcessInfo.processInfo.environment
        if environment["EM_UI_PENCIL"] != nil, let model = environment["EM_UI_PENCIL_MODEL"] {
            return model
        }
        #endif
        return Feedback.Context.modelIdentifier()
    }()
    /// Every iPad takes some Apple Pencil. Of the iPhones only the Duo does.
    static let takesPencil = takesPencil(model: pencilModel)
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

    static func takesPencil(model: String) -> Bool {
        noun(forModel: model) == "iPad" || model == "iPhone19,4"
    }

    /// From the hardware identifier, such as iPhone14,4, which any thread can
    /// read. UIDevice's interface idiom is main-actor only, and these messages
    /// are built off it too.
    static func noun(forModel model: String) -> String {
        model.hasPrefix("iPhone") ? "iPhone" : "iPad"
    }
}

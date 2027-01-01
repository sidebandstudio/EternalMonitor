import SwiftUI

// MARK: - Language
//
// The app's own language, chosen in Settings, or the device's when
// it is one of these. Strings come from that language's .lproj in
// Localizable.xcstrings, so a change redraws every screen at once, without
// a relaunch. The support log and what a report says about a problem stay
// English, as do the parts of Settings that aren't in the catalog yet.

enum AppLanguage: String, CaseIterable, Identifiable {
    case en, es, ar
    case zhHans = "zh-Hans"
    case hi, ru, ja
    case ptBR = "pt-BR"
    case fr, de, ko

    var id: String { rawValue }

    /// The name in the picker, in the language itself (i18n/glossary.md).
    var nativeName: String {
        switch self {
        case .en: "English"
        case .es: "Español"
        case .ar: "العربية"
        case .zhHans: "简体中文"
        case .hi: "हिन्दी"
        case .ru: "Русский"
        case .ja: "日本語"
        case .ptBR: "Português (Brasil)"
        case .fr: "Français"
        case .de: "Deutsch"
        case .ko: "한국어"
        }
    }

    var isRightToLeft: Bool { self == .ar }

    /// The first of `preferences` (device languages, most preferred first)
    /// the app has; English when none is. Any Portuguese reads pt-BR;
    /// Chinese only in Simplified script.
    static func matching(_ preferences: [String]) -> AppLanguage {
        for preference in preferences {
            let language = Locale.Language(identifier: preference)
            switch language.languageCode?.identifier {
            case "zh":
                let script = Locale.Language(identifier: language.maximalIdentifier).script
                if script == .hanSimplified { return .zhHans }
            case "pt":
                return .ptBR
            case let code?:
                if let match = AppLanguage(rawValue: code) { return match }
            case nil:
                break
            }
        }
        return .en
    }
}

/// The chosen language. `choice` nil follows the device.
final class LanguageStore: ObservableObject, @unchecked Sendable {
    static let shared = LanguageStore()
    static let defaultsKey = "appLanguage"
    private let defaults: UserDefaults

    @Published var choice: AppLanguage? {
        didSet {
            defaults.set(choice?.rawValue ?? "", forKey: Self.defaultsKey)
            resolve()
        }
    }

    /// The English strings, for what support reads.
    static let english: Bundle = Bundle.main.path(forResource: "en", ofType: "lproj").flatMap(Bundle.init(path:)) ?? .main

    /// The language on screen.
    private(set) var current: AppLanguage = .en
    /// Its .lproj, where `L` looks strings up.
    private(set) var bundle: Bundle = .main
    private(set) var locale = Locale(identifier: "en")

    var layoutDirection: LayoutDirection { current.isRightToLeft ? .rightToLeft : .leftToRight }

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        // The wrapper itself: assigning `choice` here would run didSet and
        // save a value that came from a launch argument.
        _choice = Published(initialValue: AppLanguage(rawValue: defaults.string(forKey: Self.defaultsKey) ?? ""))
        resolve()
    }

    /// Recheck iOS preferences when returning from Settings. Following the
    /// system never saves an inferred language as a picker selection.
    @MainActor func refreshSystemLanguage(preferences: [String] = Locale.preferredLanguages) {
        guard choice == nil else { return }
        let language = AppLanguage.matching(preferences)
        guard current != language else { return }
        objectWillChange.send()
        apply(language)
    }

    private func resolve() {
        apply(choice ?? AppLanguage.matching(Locale.preferredLanguages))
    }

    private func apply(_ language: AppLanguage) {
        current = language
        locale = Locale(identifier: current.rawValue)
        bundle = Bundle.main.path(forResource: current.rawValue, ofType: "lproj").flatMap(Bundle.init(path:)) ?? .main
    }
}

/// `key` in the app's language. Views that call this observe
/// `LanguageStore.shared`, so they redraw when it changes. The catalog says
/// "iPad"; an iPhone shows its own name there.
func L(_ key: String.LocalizationValue) -> String {
    let store = LanguageStore.shared
    return DeviceNoun.worded(String(localized: key, bundle: store.bundle, locale: store.locale))
}

/// `key`, a sentence about a PC, for the `kind` of computer it is about: about
/// a Mac from MacWords.xcstrings, and about a computer that doesn't say what it
/// is from ComputerWords.xcstrings. A sentence that isn't there is the same for
/// every computer.
func L(_ key: String.LocalizationValue, on kind: Computer.Kind?) -> String {
    let table = switch kind {
    case .windows: "Localizable"
    case .mac: "MacWords"
    case nil: "ComputerWords"
    }
    let store = LanguageStore.shared, sentence = LocalizedStringResource(key).key, missing = "\u{0}"
    guard store.bundle.localizedString(forKey: sentence, value: missing, table: table) != missing else { return L(key) }
    return DeviceNoun.worded(String(localized: key, table: table, bundle: store.bundle, locale: store.locale))
}

/// The chosen language's locale and layout direction. Sheets and covers
/// don't take the layout direction from the screen under them, so each
/// presented screen applies this too.
struct AppLanguageEnvironment: ViewModifier {
    @ObservedObject private var language = LanguageStore.shared

    func body(content: Content) -> some View {
        content
            .environment(\.locale, language.locale)
            .environment(\.layoutDirection, language.layoutDirection)
    }
}

extension View {
    func appLanguage() -> some View {
        modifier(AppLanguageEnvironment())
    }

    /// The streamed PC picture and everything that maps touches onto it
    /// stay left to right in every language: a tap on the left of the iPad
    /// clicks the left of the PC.
    func streamSurfaceDirection() -> some View {
        environment(\.layoutDirection, .leftToRight)
    }
}

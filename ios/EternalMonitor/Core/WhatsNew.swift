import Foundation

/// What is new in each release: `i18n/whats-new/<version>.json` at the
/// repository root, shared with the Windows and Mac app and checked by
/// `scripts/check_whats_new.py`. A big release has a page with at most five
/// things that are new or better. Fixes are one closed line. A small release
/// is one line on the connect screen.
struct WhatsNewRelease {
    enum Kind: String, Decodable { case new, better, fixed }
    enum Scene: String { case bar, text, pen, buttons, fingers, auto }

    struct Thing: Decodable, Identifiable {
        let id: String
        let kind: Kind
        let title: [String: String]
        private let text: [String: String]?
        private let scene: String?
        fileprivate let `for`: [String]

        /// The moving picture on its card. Without one it has no card.
        var picture: Scene? { kind == .fixed ? nil : scene.flatMap(Scene.init) }
        var detail: [String: String] { text ?? [:] }
    }

    private struct File: Decodable {
        enum Size: String, Decodable { case big, small, nothing }
        let size: Size
        let things: [Thing]?
    }

    let version: AppVersion
    /// As it is written, "0.4.0".
    let name: String
    let isBig: Bool
    let things: [Thing]

    init?(name: String, data: Data, app: String = DeviceNoun.isPhone ? "iphone" : "ipad") {
        guard let version = AppVersion(name), let file = try? JSONDecoder().decode(File.self, from: data) else { return nil }
        self.version = version
        self.name = name
        isBig = file.size == .big
        things = (file.things ?? []).filter { $0.for.contains(app) }
    }

    /// Every release with something to say, the newest first.
    static let all: [WhatsNewRelease] = {
        let folder = Bundle.main.url(forResource: "whats-new", withExtension: nil)
        let files = folder.flatMap { try? FileManager.default.contentsOfDirectory(at: $0, includingPropertiesForKeys: nil) }
        return (files ?? [])
            .compactMap { url in
                (try? Data(contentsOf: url)).flatMap { WhatsNewRelease(name: url.deletingPathExtension().lastPathComponent, data: $0) }
            }
            .filter { !$0.things.isEmpty }
            .sorted { $0.version > $1.version }
    }()
}

extension [WhatsNewRelease.Thing] {
    /// New things first, then what is better, each in the order of the release.
    var grouped: Self { [.new, .better, .fixed].flatMap { kind in filter { $0.kind == kind } } }
}

/// What a page or the line after an update shows.
struct WhatsNewSince {
    var cards: [WhatsNewRelease.Thing] = []
    var others: [WhatsNewRelease.Thing] = []
    var fixes: [WhatsNewRelease.Thing] = []

    var isEmpty: Bool { cards.isEmpty && others.isEmpty && fixes.isEmpty }

    init(_ releases: [WhatsNewRelease]) {
        for release in releases {
            for thing in release.things {
                if thing.kind == .fixed {
                    fixes.append(thing)
                } else if release.isBig {
                    if thing.picture != nil { cards.append(thing) }
                } else {
                    others.append(thing)
                }
            }
        }
        cards = Array(cards.prefix(5)).grouped
    }

    /// What came after `before`, up to `current`.
    static func after(_ before: String?, upTo current: String, in releases: [WhatsNewRelease] = WhatsNewRelease.all) -> WhatsNewSince {
        guard let current = AppVersion(current) else { return .init([]) }
        let there = releases.filter { $0.version <= current }
        // A version that never kept it: the newest release.
        guard let before = before.flatMap(AppVersion.init) else { return .init(Array(there.prefix(1))) }
        return .init(there.filter { $0.version > before })
    }

    /// The newest page, for Settings.
    static func latest(upTo current: String, in releases: [WhatsNewRelease] = WhatsNewRelease.all) -> WhatsNewSince {
        guard let current = AppVersion(current) else { return .init([]) }
        let there = releases.filter { $0.version <= current }
        let page = there.firstIndex(where: \.isBig).map { there.prefix($0 + 1) } ?? there[...]
        return .init(Array(page))
    }
}

/// "3 small things", the fixes, in the app's language (`i18n/whats-new/words.json`).
enum FixesCount {
    private static let forms: [String: [String: String]] = {
        guard let url = Bundle.main.url(forResource: "words", withExtension: "json", subdirectory: "whats-new"),
              let data = try? Data(contentsOf: url),
              let words = try? JSONDecoder().decode([String: [String: [String: String]]].self, from: data)
        else { return [:] }
        return words["fixes"] ?? [:]
    }()

    static func text(_ count: Int, language: AppLanguage = LanguageStore.shared.current) -> String {
        let forms = forms[language.rawValue] ?? forms["en"] ?? [:]
        return (forms[form(count, language)] ?? forms["other"] ?? "{n}").replacingOccurrences(of: "{n}", with: String(count))
    }

    /// The plural form a whole number takes, by its name in Unicode's CLDR.
    static func form(_ n: Int, _ language: AppLanguage) -> String {
        let (last, lastTwo) = (n % 10, n % 100)
        switch language {
        case .fr, .ptBR, .hi: return n < 2 ? "one" : "other"
        case .en, .es, .de: return n == 1 ? "one" : "other"
        case .ru:
            if last == 1, lastTwo != 11 { return "one" }
            return (2...4).contains(last) && !(12...14).contains(lastTwo) ? "few" : "many"
        case .ar:
            if n == 1 { return "one" }
            if n == 2 { return "two" }
            return (3...10).contains(lastTwo) ? "few" : lastTwo >= 11 ? "many" : "other"
        case .zhHans, .ja, .ko: return "other"
        }
    }
}

/// What this launch has to say about an update. Once per version, and never
/// on a new install.
@MainActor
final class WhatsNew: ObservableObject {
    static let shared = WhatsNew()
    nonisolated static let seenKey = "whatsNewSeen"

    /// The page, before the picture.
    @Published private(set) var page: WhatsNewSince?
    /// A small update, one line on the connect screen.
    @Published private(set) var line: WhatsNewSince?

    static let current = InstalledApp.current.version

    /// At launch. `isNew`: nobody has used the app here before.
    func start(isNew: Bool, defaults: UserDefaults = .standard) {
        #if DEBUG
        // UI tests and previews see it only when they ask for it, with the
        // version before. A test of a specific upgrade still works when a
        // later release adds a full page of its own.
        let environment = ProcessInfo.processInfo.environment
        guard let before = environment["EM_WHATS_NEW_FROM"] else { return }
        defaults.set(before, forKey: Self.seenKey)
        let current = environment["EM_WHATS_NEW_THROUGH"] ?? Self.current
        #else
        let current = Self.current
        #endif
        let since = Self.due(seen: defaults.string(forKey: Self.seenKey), current: current, isNew: isNew)
        defaults.set(current, forKey: Self.seenKey)
        guard let since, !since.isEmpty else { return }
        if since.cards.isEmpty { line = since } else { page = since }
    }

    nonisolated static func due(seen: String?, current: String, isNew: Bool,
                                in releases: [WhatsNewRelease] = WhatsNewRelease.all) -> WhatsNewSince? {
        guard seen != current, !(seen == nil && isNew) else { return nil }
        return .after(seen, upTo: current, in: releases)
    }

    func leave() { page = nil }
    func closeLine() { line = nil }
}

import Foundation

/// A computer as its owner knows it: what it is called, and whether it is a
/// Windows PC or a Mac. Only for showing. It is found, paired and connected
/// to again by its network name.
struct Computer: Codable, Equatable {
    enum Kind: String, Codable {
        case windows, mac

        /// From what a computer announces. Anything else is unknown.
        init?(platform: String?) {
            switch platform {
            case "windows": self = .windows
            case "macos": self = .mac
            default: return nil
            }
        }

        init?(_ wire: UInt8) {
            switch wire {
            case WireComputer.windows: self = .windows
            case WireComputer.mac: self = .mac
            default: return nil
            }
        }

        var words: String { self == .windows ? L("Windows PC") : L("Mac") }
        /// The same at the start of a longer line, as `inText`.
        var inText: String { Computer.isolated(words) }
        var symbol: String { self == .windows ? "display" : "laptopcomputer" }
    }

    var name: String
    /// nil for an older computer that doesn't say.
    var kind: Kind?

    /// The name for the middle of a sentence. A name that is written the
    /// other way than the sentence keeps its own order there.
    var inText: String { Self.isolated(name) }

    private static func isolated(_ text: String) -> String {
        let turned = isRightToLeft(text) || LanguageStore.shared.current.isRightToLeft
        return turned ? "\u{2068}\(text)\u{2069}" : text
    }

    /// Name and kind for VoiceOver.
    var spoken: String { [name, kind?.words].compactMap { $0 }.joined(separator: ", ") }

    private static func isRightToLeft(_ text: String) -> Bool {
        text.unicodeScalars.contains { (0x0590...0x08FF).contains($0.value) || (0xFB1D...0xFEFC).contains($0.value) }
    }

    static let maxCharacters = 40

    /// `name` as one line of at most `maxCharacters`, without anything that
    /// would change the text around it, or nil if nothing is left. One
    /// that is too long ends in "…". The computer does this too, but what
    /// comes over the network can be anything.
    static func clean(_ name: String?) -> String? {
        guard let name else { return nil }
        let kept = String(String.UnicodeScalarView(name.unicodeScalars.map { scalar -> Unicode.Scalar in
            scalar.properties.generalCategory == .control || scalar.properties.isWhitespace ? " " : scalar
        }.filter { scalar in
            switch scalar.value {
            case 0x061C, 0x200E, 0x200F, 0x202A...0x202E, 0x2066...0x2069: false
            default: true
            }
        }))
        let line = kept.split(separator: " ").joined(separator: " ")
        // By scalars, as the computer counts.
        guard line.unicodeScalars.count > maxCharacters else { return line.isEmpty ? nil : line }
        return String(String.UnicodeScalarView(line.unicodeScalars.prefix(maxCharacters - 1)))
            .trimmingCharacters(in: .whitespaces) + "…"
    }
}

/// What this iPad knows of the computers it has met, by their network name.
@MainActor
final class ComputerNames: ObservableObject {
    static let shared = ComputerNames(defaults: .standard)

    private struct Entry: Codable, Equatable {
        let network: String
        var name: String?
        var kind: Computer.Kind?
    }

    /// Latest news last.
    @Published private var entries: [Entry]
    private let defaults: UserDefaults
    private static let key = "computerNames"
    static let kept = 32

    init(defaults: UserDefaults) {
        self.defaults = defaults
        entries = defaults.data(forKey: Self.key).flatMap { try? JSONDecoder().decode([Entry].self, from: $0) } ?? []
        entries.compactMap(\.name).forEach(SupportDiagnostics.notePCName)
    }

    /// The computer `network` as it was last heard of. One that never said
    /// more goes by its network name.
    func computer(_ network: String) -> Computer {
        let entry = entries.last { $0.network == network }
        return Computer(name: entry?.name ?? network, kind: entry?.kind)
    }

    /// What a computer says about itself. Without a `name` it is an older
    /// one, known by its network name.
    func heard(_ network: String, name: String?, kind: Computer.Kind?) {
        guard !network.isEmpty else { return }
        let entry = Entry(network: network, name: Computer.clean(name), kind: kind)
        guard entries.last(where: { $0.network == network }) != entry else { return }
        if let name = entry.name { SupportDiagnostics.notePCName(name) }
        entries.removeAll { $0.network == network }
        entries.append(entry)
        if entries.count > Self.kept { entries.removeFirst(entries.count - Self.kept) }
        defaults.set(try? JSONEncoder().encode(entries), forKey: Self.key)
    }

    func forgetAll() {
        entries = []
        defaults.removeObject(forKey: Self.key)
    }
}

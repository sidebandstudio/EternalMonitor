import Foundation

/// A computer as its owner knows it: what it is called, and whether it is a
/// Windows PC, a Mac or a Linux computer. Only for showing. It is found, paired and connected
/// to again by its network name.
struct Computer: Codable, Equatable {
    enum Kind: String, Codable {
        case windows, mac, linux

        /// From what a computer announces. Anything else is unknown.
        init?(platform: String?) {
            switch platform {
            case "windows": self = .windows
            case "macos": self = .mac
            case "linux": self = .linux
            default: return nil
            }
        }

        init?(_ wire: UInt8) {
            switch wire {
            case WireComputer.windows: self = .windows
            case WireComputer.mac: self = .mac
            case WireComputer.linux: self = .linux
            default: return nil
            }
        }

        var words: String {
            switch self {
            case .windows: L("Windows PC")
            case .mac: L("Mac")
            case .linux: "Linux"
            }
        }
        /// The same at the start of a longer line, as `inText`.
        var inText: String { Computer.isolated(words) }
        var symbol: String { self == .mac ? "laptopcomputer" : "display" }
    }

    var name: String
    /// nil for an older computer that doesn't say.
    var kind: Kind?
    /// Its network name, when another computer this iPad knows has the same
    /// name, whatever kind it says it is.
    var network: String?

    /// The name for the middle of a sentence. A name that is written the
    /// other way than the sentence keeps its own order there.
    var inText: String { Self.isolated(name) }

    /// The same where nothing beside it says `kindWords`.
    var fullInText: String { network.map { Self.isolated("\(name) (\($0))") } ?? inText }

    /// What it is, with what tells it from another of the same name.
    var kindWords: String? {
        guard let network else { return kind?.words }
        guard let kind else { return network }
        return "\(kind.inText), \(Self.isolated(network))"
    }

    private static func isolated(_ text: String) -> String {
        let turned = isRightToLeft(text) || LanguageStore.shared.current.isRightToLeft
        return turned ? "\u{2068}\(text)\u{2069}" : text
    }

    private static func isRightToLeft(_ text: String) -> Bool {
        text.unicodeScalars.contains { (0x0590...0x08FF).contains($0.value) || (0xFB1D...0xFEFC).contains($0.value) }
    }

    /// The network name without the number Bonjour gives a second service of
    /// one name: "PC (2)" is what a computer called "PC" is listed as.
    static func withoutNumber(_ network: String) -> Substring {
        guard network.hasSuffix(")"), let open = network.range(of: " (", options: .backwards) else { return network[...] }
        let number = network[open.upperBound...].dropLast()
        return !number.isEmpty && number.allSatisfy(("0"..."9").contains) ? network[..<open.lowerBound] : network[...]
    }

    static let maxCharacters = 40

    /// `name` as one line of at most `maxCharacters`, without anything that
    /// would change the text around it, or nil if nothing of it could be
    /// seen. One that is too long, or of more than `maxBytes`, ends in "…".
    /// The computer has the same rule (`eternal_wire::name`), but what comes
    /// over the network can be anything.
    static func clean(_ name: String?, maxBytes: Int = .max) -> String? {
        guard let name else { return nil }
        let kept = String(String.UnicodeScalarView(name.unicodeScalars.map { scalar -> Unicode.Scalar in
            scalar.properties.generalCategory == .control || scalar.properties.isWhitespace ? " " : scalar
        }.filter { scalar in
            switch scalar.value {
            case 0x061C, 0x200E, 0x200F, 0x202A...0x202E, 0x2066...0x2069: false
            default: true
            }
        }))
        // By scalars, as the computer counts.
        let line = kept.unicodeScalars.split(separator: " ").map(String.init).joined(separator: " ")
        if line.unicodeScalars.allSatisfy({ $0 == " " || isInvisible($0) }) { return nil }
        guard line.unicodeScalars.count > maxCharacters || line.utf8.count > maxBytes else { return line }
        var start = line.unicodeScalars.prefix(maxCharacters - 1)
        while String(start).utf8.count > maxBytes - "…".utf8.count, !start.isEmpty { start.removeLast() }
        // Nor does it end in a joiner that waits for the rest of an emoji.
        while let last = start.last, last == " " || last == "\u{200D}" { start.removeLast() }
        return String(start) + "…"
    }

    /// Without the characters that draw nothing.
    static func visible(_ text: String) -> String {
        String(String.UnicodeScalarView(text.unicodeScalars.filter { !isInvisible($0) }))
    }

    /// Draws nothing by itself: Unicode's default ignorable characters and
    /// the empty Braille pattern.
    private static func isInvisible(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x00AD, 0x034F, 0x061C, 0x115F...0x1160, 0x17B4...0x17B5, 0x180B...0x180F, 0x200B...0x200F,
             0x202A...0x202E, 0x2060...0x206F, 0x2800, 0x3164, 0xFE00...0xFE0F, 0xFEFF, 0xFFA0, 0xFFF0...0xFFF8,
             0x1BCA0...0x1BCA3, 0x1D173...0x1D17A, 0xE0000...0xE0FFF: true
        default: false
        }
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
        return telling(Computer(name: entry?.name ?? network, kind: entry?.kind), network)
    }

    /// One of the computers the search lists: what it announces itself. Only
    /// one that announces nothing is as it was last heard of.
    func computer(_ host: DiscoveredHost, among listed: [DiscoveredHost]) -> Computer {
        let shown = { (host: DiscoveredHost) in host.announced ?? self.computer(host.pcName) }
        let own = shown(host), form = KnownPCs.form(own.name)
        let hasTwin = listed.contains { $0.id != host.id && KnownPCs.form(shown($0).name) == form }
        return telling(own, host.pcName, hasTwin: hasTwin)
    }

    /// With the network name if there is another of the same name. What kind
    /// each says it is proves nothing. A computer that Bonjour gave a number
    /// for a while is no other one. A private PC's name never stands alone for
    /// another computer.
    private func telling(_ computer: Computer, _ network: String, hasTwin: Bool = false) -> Computer {
        let own = Computer.withoutNumber(network), form = KnownPCs.form(computer.name)
        let twin = hasTwin || KnownPCs.isPrivate(computer.name, otherThan: network) || entries.contains {
            KnownPCs.form($0.name ?? $0.network) == form && Computer.withoutNumber($0.network) != own
        }
        return twin ? Computer(name: computer.name, kind: computer.kind, network: network) : computer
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

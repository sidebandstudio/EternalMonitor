import EternalTransportV3
import Foundation

/// Which PCs this iPad knows, and when it may connect to one without
/// encryption. The whole rule is here:
///
/// - A **private** PC paired with this iPad for sealed connections. It is known
///   by the names it gave inside of them, and connects sealed or not at all
///   until the person forgets it. Nothing else goes on under its name.
/// - An **older** PC has a key from before sealed connections, and so has this
///   iPad. It connects as it always did. The key counts for the name it was
///   saved with, and for no other, sealed or not.
/// - An **allowed** PC asks for no code, so there is no key. It is known by its
///   network name alone, once the person said yes, until 30 days after its
///   last connection.
/// - Any other PC is **unknown**. Over Wi-Fi it is asked for a sealed connection
///   first, whatever it announces. Only if nobody answers within
///   `questionWait` it may connect without one, after one step by the person:
///   they scan or type its code, or say yes to the question.
///
/// Over the cable a PC shows its key and the iPad compares. The iPad never says
/// one there, and any PC it doesn't know needs a yes.
///
/// What a PC says or announces unsealed never changes what is kept here. Nor
/// does a sealed connection give a PC the name of another one that is known
/// (`isAnothers`), unless the person paired it just now.
struct KnownPCs {
    /// How long an unknown PC has to answer the sealed question. A PC with an
    /// older version costs this once: from then on it is known.
    static let questionWait: Duration = .milliseconds(750)
    /// How long an allowed PC is known without a connection.
    static let allowedFor: TimeInterval = 30 * 24 * 60 * 60

    enum Kind: Equatable { case isPrivate, older, allowed, unknown }

    /// The PC an attempt goes to, before it answers.
    struct PC {
        /// Its network name, and the one it is shown with now.
        var names: [String] = []
        /// The key from before sealed connections that the attempt goes with.
        var key: Data?
        /// The person just scanned its code.
        var isScanned = false
    }

    /// What an unsealed session that a PC opened means.
    enum Opening: Equatable {
        case goesOn
        /// Only if the person says yes.
        case needsYes
        /// It has the name of a private PC.
        case never
    }

    private(set) var privateNames: Set<String> = []
    private var privatePCs: [Id16: Set<String>] = [:]
    private(set) var allowedNames: Set<String> = []
    /// The keys from before sealed connections, with the names of their PCs.
    private(set) var oldKeys: [Data: Set<String>] = [:]

    func isPrivate(_ names: [String]) -> Bool { names.contains { !Self.forms($0).isDisjoint(with: privateNames) } }

    func kind(of pc: PC) -> Kind {
        if isPrivate(pc.names) { return .isPrivate }
        if let key = pc.key { return PairingStore.privateHost(key) == nil ? .older : .isPrivate }
        return pc.names.contains(where: isAllowed) ? .allowed : .unknown
    }

    private func isAllowed(_ name: String) -> Bool { !Self.forms(name).isDisjoint(with: allowedNames) }

    /// The PC says it is called `name`. `shown` is the key it gives this iPad,
    /// `yes` says that the person took their step for it.
    func opening(by name: String, shown: Data?, to pc: PC, isUSB: Bool, yes: Bool = false) -> Opening {
        if isPrivate([name]) { return .never }
        // One that takes this iPad's key doesn't give it another. Over the
        // cable the key never went out.
        let key = shown ?? (isUSB ? nil : pc.key)
        return yes || isAllowed(name) || key.map { isOldKey($0, of: name) } == true ? .goesOn : .needsYes
    }

    /// Takes as long for any key.
    func isOldKey(_ key: Data, of name: String) -> Bool {
        let key = SecretBytes(copying: [UInt8](key))
        let names = oldKeys.reduce(into: Set<String>()) { names, old in
            if key.constantTimeEquals(SecretBytes(copying: [UInt8](old.key))) { names.formUnion(old.value) }
        }
        return !names.isDisjoint(with: Self.forms(name))
    }

    /// Whether `name` is the one of another PC than the private `hostId`. An
    /// older PC's isn't, once this one showed the key saved for it (`hasKey`).
    func isAnothers(_ name: String, than hostId: Id16, hasKey: Bool = false) -> Bool {
        let names = Self.forms(name), owners = privatePCs.filter { !$0.value.isDisjoint(with: names) }
        guard owners.isEmpty else { return owners[hostId] == nil }
        return !hasKey && oldKeys.values.contains { !$0.isDisjoint(with: names) }
    }

    // MARK: - What is kept

    /// By the PC's id, the names a private PC gave.
    private static let privateKey = "privatePCNames"
    /// By the network name, when the PC was connected last.
    private static let allowedKey = "allowedPCs"
    private static let namesKept = 8
    private static let allowedKept = 32

    /// `pairings`: what this iPad is paired with (`PairingStore.known`).
    /// `recents`: the PCs it showed the picture of. Those without a key are
    /// taken over once, from a version that asked no question about them. An
    /// iPad without any key asks: it may have lost them, as a restored one has.
    init(pairings: (privatePCs: [Id16: Set<String>], oldKeys: [Data: Set<String>], names: Set<String>), recents: [RecentConnection], now: Date = Date()) {
        for (id, names) in Self.privateKept { if let id = Self.id(id) { privatePCs[id] = Set(names.flatMap(Self.forms)) } }
        for (id, names) in pairings.privatePCs { privatePCs[id, default: []].formUnion(names.flatMap(Self.forms)) }
        privateNames = Set(privatePCs.values.joined())
        if !Self.hasTakenOver {
            let paired = Set(pairings.names.flatMap(Self.forms))
            let known = pairings.names.isEmpty ? [] : recents
            let names = known.compactMap { $0.isUSB ? $0.host : $0.name }.filter { paired.isDisjoint(with: Self.forms($0)) }
            Self.allowedKept(Dictionary(names.map { ($0, now) }) { first, _ in first })
        }
        allowedNames = Set(Self.allowed.filter { abs(now.timeIntervalSince($0.value)) < Self.allowedFor }.keys.flatMap(Self.forms))
        oldKeys = pairings.oldKeys.mapValues { Set($0.flatMap(Self.forms)) }
    }

    init(privateNames: [String] = [], allowedNames: [String] = [], oldKeys: [Data: [String]] = [:]) {
        self.privateNames = Set(privateNames.flatMap(Self.forms))
        self.allowedNames = Set(allowedNames.flatMap(Self.forms))
        self.oldKeys = oldKeys.mapValues { Set($0.flatMap(Self.forms)) }
    }

    /// What an earlier version left on this iPad was looked at. That happens
    /// once.
    static var hasTakenOver: Bool { UserDefaults.standard.object(forKey: allowedKey) != nil }

    /// The PC gave these names inside a sealed connection.
    static func connectedPrivately(_ hostId: Id16, names: [String]) {
        var all = privateKept
        let new = names.filter { !forms($0).isEmpty }
        let before = all["\(hostId)"] ?? []
        all["\(hostId)"] = (before.filter { !new.contains($0) } + new).suffix(namesKept)
        if all["\(hostId)"] != before { UserDefaults.standard.set(all, forKey: privateKey) }
        new.forEach(noLongerAllowed)
    }

    /// The PC `name`, which has no key, is connected without encryption: the
    /// person said yes to it, now or before.
    static func connectedWithoutKey(_ name: String, now: Date = Date()) {
        guard !forms(name).isEmpty else { return }
        var all = allowed
        all[name] = now
        while all.count > allowedKept, let oldest = all.min(by: { $0.value < $1.value }) { all[oldest.key] = nil }
        allowedKept(all)
    }

    /// It has a key now, or a sealed connection.
    static func noLongerAllowed(_ name: String) {
        let names = forms(name), all = allowed
        let left = all.filter { names.isDisjoint(with: forms($0.key)) }
        if left.count != all.count { allowedKept(left) }
    }

    /// The private PCs that go by one of `names`.
    static func privatePCs(called names: [String]) -> [Id16] {
        let names = Set(names.flatMap(forms))
        return privateKept.filter { !names.isDisjoint(with: $0.value.flatMap(forms)) }.keys.compactMap(id)
    }

    /// Whether a private PC goes by `name` that has another network name.
    static func isPrivate(_ name: String, otherThan network: String) -> Bool {
        privateKept.values.contains { kept in
            let kept = Set(kept.flatMap(forms))
            return !kept.isDisjoint(with: forms(name)) && kept.isDisjoint(with: forms(network))
        }
    }

    /// The names that this private PC gave, the last one at the end.
    static func names(of hostId: Id16) -> [String] { privateKept["\(hostId)"] ?? [] }

    /// The person forgets these PCs.
    static func forget(_ hostIds: [Id16], names: [String]) {
        UserDefaults.standard.set(privateKept.filter { kept in !hostIds.contains { "\($0)" == kept.key } }, forKey: privateKey)
        names.forEach(noLongerAllowed)
    }

    static func forgetAll() {
        UserDefaults.standard.removeObject(forKey: privateKey)
        allowedKept([:])
    }

    private static var privateKept: [String: [String]] { UserDefaults.standard.dictionary(forKey: privateKey) as? [String: [String]] ?? [:] }
    private static var allowed: [String: Date] { UserDefaults.standard.dictionary(forKey: allowedKey) as? [String: Date] ?? [:] }
    private static func allowedKept(_ all: [String: Date]) { UserDefaults.standard.set(all, forKey: allowedKey) }

    private static func id(_ text: String) -> Id16? {
        let bytes = stride(from: 0, to: text.count, by: 2).compactMap { UInt8(text.dropFirst($0).prefix(2), radix: 16) }
        return Id16(bytes)
    }

    /// `name` as it is compared: as it looks, and without the number Bonjour
    /// gives a second PC of one name.
    static func forms(_ name: String) -> Set<String> {
        let name = form(name)
        return Set([name, String(Computer.withoutNumber(name))]).subtracting([""])
    }

    /// As it looks, without what nobody sees.
    static func form(_ name: String) -> String {
        (Computer.clean(Computer.visible(name)) ?? "").folding(options: [.caseInsensitive, .widthInsensitive], locale: nil).precomposedStringWithCanonicalMapping
    }
}

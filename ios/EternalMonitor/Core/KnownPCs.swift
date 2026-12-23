import EternalTransportV3
import Foundation

/// Which PCs this iPad knows, and when it may connect to one without
/// encryption. The whole rule is here:
///
/// - A **private** PC finished a sealed connection with this iPad. It is known
///   by the names it gave inside of that, and connects sealed or not at all
///   until the person forgets it.
/// - An **older** PC has a key from before sealed connections, and so has this
///   iPad. It connects as it always did.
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
/// What a PC says or announces unsealed never changes what is kept here.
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
        /// Where it is.
        var address: Data?
        var port: UInt16 = 0
    }

    /// What an unsealed session that a PC opened means.
    enum Opening: Equatable {
        case goesOn
        /// Only if the person says yes.
        case needsYes
        /// It is a private PC, or uses the name of one.
        case never
    }

    private(set) var privateNames: Set<String> = []
    private(set) var allowedNames: Set<String> = []
    /// The keys from before sealed connections.
    private(set) var oldKeys: [Data] = []

    func isPrivate(_ names: [String]) -> Bool { names.contains { !Self.forms($0).isDisjoint(with: privateNames) } }

    func kind(of pc: PC) -> Kind {
        if isPrivate(pc.names) { return .isPrivate }
        if let key = pc.key { return PairingStore.privateHost(key) == nil ? .older : .isPrivate }
        return pc.names.contains(where: isAllowed) ? .allowed : .unknown
    }

    /// Whether only a sealed connection will do for the PC, and whether it is
    /// itself the private one: another may have its name, or a number that
    /// Bonjour added to it.
    enum Privacy: Equatable { case none, itself, namesake }

    func privacy(of pc: PC) -> Privacy {
        guard kind(of: pc) == .isPrivate else { return .none }
        return pc.names.first.map { Self.form($0) }.map(privateNames.contains) == false ? .namesake : .itself
    }

    private func isAllowed(_ name: String) -> Bool { !Self.forms(name).isDisjoint(with: allowedNames) }

    /// The PC says it is called `name`. `shown` is the key it gives this iPad,
    /// `yes` says that the person took their step for it. Another PC with the
    /// name of a private one has a key of its own: it shows that over the
    /// cable, and over Wi-Fi it proves it (`provesKey`).
    func opening(by name: String, shown: Data?, to pc: PC, isUSB: Bool, yes: Bool = false, provesKey: Bool = false) -> Opening {
        let hasKey = shown.map(isOldKey)
        if isPrivate([name]) && !provesKey && !(isUSB && hasKey == true) { return .never }
        if yes || hasKey == true || isAllowed(name) { return .goesOn }
        // One that takes this iPad's key doesn't give it another. Over the
        // cable the key never went out.
        return !isUSB && hasKey == nil && pc.key != nil ? .goesOn : .needsYes
    }

    /// Takes as long for any key.
    func isOldKey(_ key: Data) -> Bool {
        let key = SecretBytes(copying: [UInt8](key))
        return oldKeys.reduce(false) { found, old in key.constantTimeEquals(SecretBytes(copying: [UInt8](old))) || found }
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
    /// taken over once, from a version that asked no question about them.
    init(pairings: (privateNames: Set<String>, oldKeys: [Data], names: Set<String>), recents: [RecentConnection], now: Date = Date()) {
        let kept = Self.privateKept.values.joined()
        privateNames = Set(kept.flatMap(Self.forms)).union(pairings.privateNames.flatMap(Self.forms))
        if UserDefaults.standard.object(forKey: Self.allowedKey) == nil {
            let paired = Set(pairings.names.flatMap(Self.forms))
            let names = recents.compactMap { $0.isUSB ? $0.host : $0.name }.filter { paired.isDisjoint(with: Self.forms($0)) }
            Self.allowedKept(Dictionary(names.map { ($0, now) }) { first, _ in first })
        }
        allowedNames = Set(Self.allowed.filter { abs(now.timeIntervalSince($0.value)) < Self.allowedFor }.keys.flatMap(Self.forms))
        oldKeys = pairings.oldKeys
    }

    init(privateNames: [String] = [], allowedNames: [String] = [], oldKeys: [Data] = []) {
        self.privateNames = Set(privateNames.flatMap(Self.forms))
        self.allowedNames = Set(allowedNames.flatMap(Self.forms))
        self.oldKeys = oldKeys
    }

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

    /// The person forgets these PCs.
    static func forget(_ hostIds: [Id16], names: [String]) {
        UserDefaults.standard.set(privateKept.filter { kept in !hostIds.contains { "\($0)" == kept.key } }, forKey: privateKey)
        names.forEach(noLongerAllowed)
    }

    static func forgetAll() {
        UserDefaults.standard.removeObject(forKey: privateKey)
        if PrivateConnection.isOn { allowedKept([:]) }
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
        Set([name[...], Computer.withoutNumber(name)].map { form(String($0)) }).subtracting([""])
    }

    /// As it looks.
    static func form(_ name: String) -> String {
        (Computer.clean(name) ?? "").folding(options: [.caseInsensitive, .widthInsensitive], locale: nil).precomposedStringWithCanonicalMapping
    }
}

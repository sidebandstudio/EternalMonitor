import Foundation
import Combine
import EternalTransportV3
import Security

struct PairingRecord {
    let account: String
    let token: Data
}

protocol PairingStorage {
    func records() throws -> [PairingRecord]
    func save(account: String, token: Data) throws
    func remove(account: String?) throws
}

struct KeychainPairingStorage: PairingStorage {
    // Forgetting paired PCs clears both the address book and the keys for
    // private connections. A UI test needs its own copy of both across launches.
    private static let testSuffix: String = {
        #if DEBUG && targetEnvironment(simulator)
        if ProcessInfo.processInfo.environment["EM_UI_PAIRING"] == "1" { return ".ui-test" }
        #endif
        return ""
    }()
    static let service = "com.eternal.monitor.pairing" + testSuffix
    static var privateKeys: KeychainKeyStore {
        KeychainKeyStore(service: KeychainKeyStore.defaultService + testSuffix)
    }

    #if DEBUG && targetEnvironment(simulator)
    static func resetUITestPairings() throws {
        guard !testSuffix.isEmpty else { return }
        try privateKeys.deleteAll()
        try KeychainPairingStorage().remove(account: nil)
    }
    #endif

    struct Failure: Error { let status: OSStatus }
    private var query: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: Self.service]
    }

    func records() throws -> [PairingRecord] {
        var query = query
        query[kSecMatchLimit as String] = kSecMatchLimitAll
        query[kSecReturnAttributes as String] = true
        query[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return [] }
        guard status == errSecSuccess else { throw Failure(status: status) }
        return (result as? [[String: Any]] ?? []).compactMap { item in
            guard let account = item[kSecAttrAccount as String] as? String,
                  let token = item[kSecValueData as String] as? Data else { return nil }
            return PairingRecord(account: account, token: token)
        }
    }

    func save(account: String, token: Data) throws {
        var query = query
        query[kSecAttrAccount as String] = account
        // A reference is no secret, and the keys it stands for are readable as long.
        let values: [String: Any] = [kSecValueData as String: token,
            kSecAttrAccessible as String: PairingStore.privateHost(token) == nil
                ? kSecAttrAccessibleWhenUnlockedThisDeviceOnly : kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
        var status = SecItemUpdate(query as CFDictionary, values as CFDictionary)
        if status == errSecItemNotFound {
            query.merge(values) { _, new in new }
            status = SecItemAdd(query as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw Failure(status: status) }
    }

    func remove(account: String?) throws {
        var query = query
        if let account { query[kSecAttrAccount as String] = account }
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure(status: status) }
    }
}

@MainActor
final class PairingStore: ObservableObject {
    static let shared = PairingStore(storage: KeychainPairingStorage())
    @Published private(set) var revision = 0
    private let storage: any PairingStorage
    init(storage: any PairingStorage) { self.storage = storage }

    static func address(host: String, port: UInt16) -> String {
        let host = host.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return "\(host.contains(":") ? "[\(host)]" : host):\(port)"
    }

    nonisolated static func valid(_ token: Data) -> Bool {
        (token.count == 16 && token.contains(where: { $0 != 0 })) || privateHost(token) != nil
    }

    /// What stands for the pairing with a PC whose keys are in the app's
    /// `KeyStore`: the PC's id, after the version. It's no secret.
    nonisolated static func reference(_ hostId: Id16) -> Data { Data([V3.protocolVersion] + hostId.bytes) }

    nonisolated static func privateHost(_ token: Data) -> Id16? {
        token.count == 17 && token.first == V3.protocolVersion ? Id16(token.dropFirst()) : nil
    }

    /// Nil: this iPad has none for that address. It throws when it can't tell.
    func token(address: String) throws -> Data? {
        try storage.records().first { $0.account.hasSuffix("|\(address)") && Self.valid($0.token) }?.token
    }

    /// The name of the PC paired at `address`, if it gave one.
    func pcName(address: String) -> String? {
        guard let account = (try? storage.records())?.first(where: { $0.account.hasSuffix("|\(address)") && Self.valid($0.token) })?.account
        else { return nil }
        let name = String(account.dropLast(address.count + 1))
        return name.isEmpty ? nil : name
    }

    func isPaired(host: String, port: UInt16) -> Bool {
        (try? token(address: Self.address(host: host, port: port))) != nil
    }

    /// The names of the paired PCs, and the hosts they were paired at.
    var pairedNames: [String] {
        ((try? storage.records()) ?? []).flatMap { record -> [String] in
            let parts = record.account.split(separator: "|", omittingEmptySubsequences: false)
            let host = parts.last?.split(separator: ":").dropLast().joined(separator: ":") ?? ""
            return [parts.dropLast().joined(separator: "|"), host].filter { !$0.isEmpty }
        }
    }

    /// Any PC paired with this iPad.
    var hasPairings: Bool {
        (try? storage.records())?.contains { Self.valid($0.token) } ?? false
    }

    /// `replaces`: no other PC is at that address any more.
    func save(token: Data, hostName: String, address: String, replaces: Bool = true) throws {
        guard Self.valid(token) else { return }
        let account = "\(hostName)|\(address)"
        try storage.save(account: account, token: token)
        guard replaces else { return revision += 1 }
        // Replace provisional QR names and previous identities at this address.
        for record in try storage.records() where record.account != account && record.account.hasSuffix("|\(address)") {
            try storage.remove(account: record.account)
        }
        revision += 1
    }

    /// The PC of this name is private now, and showed it has the older key
    /// `old`: that key counts no more, and what it was saved for under this
    /// name goes with `pairing`. Another older key of that name may be
    /// another PC's, which nothing showed, and stays; so does every one when
    /// this PC showed none. The name is private either way, so none of them
    /// opens a connection without encryption under it.
    func moveOver(name: String, from old: Data?, to pairing: Data) throws {
        let names = KnownPCs.forms(name)
        if let old, Self.valid(old), Self.privateHost(old) == nil {
            for record in try storage.records() where record.token == old
                && !names.isDisjoint(with: KnownPCs.forms(Self.name(record))) {
                try storage.save(account: record.account, token: pairing)
            }
        }
        revision += 1
    }

    /// Up to 0.3.9 the key of a scanned code was saved without a name. It gets
    /// the one of the PC whose picture came from that address (`recents`), if
    /// no other pairing has it. `KnownPCs` asks for this once: from then on a
    /// key gets its name from the PC's own session.
    func nameScannedKeys(from recents: [RecentConnection]) throws {
        let records = try storage.records().filter { Self.valid($0.token) }.map { record in
            let recent = recents.first { !$0.isUSB && record.account == "|" + Self.address(host: $0.host, port: $0.port) }
            return (record, name: recent?.name ?? Self.name(record), isNew: recent != nil)
        }
        for (record, name, isNew) in records where isNew {
            let names = KnownPCs.forms(name)
            guard !names.isEmpty, KnownPCs.privatePCs(called: [name]).isEmpty,
                  !records.contains(where: { $0.0.token != record.token && !names.isDisjoint(with: KnownPCs.forms($0.name)) }) else { continue }
            try storage.save(account: name + record.account, token: record.token)
            try storage.remove(account: record.account)
        }
    }

    /// The PCs this iPad is paired with, for `KnownPCs`.
    func known() throws -> (privatePCs: [Id16: Set<String>], oldKeys: [Data: Set<String>], names: Set<String>) {
        var known: (privatePCs: [Id16: Set<String>], oldKeys: [Data: Set<String>], names: Set<String>) = ([:], [:], [])
        for record in try storage.records() where Self.valid(record.token) {
            let name = Self.name(record)
            known.names.insert(name)
            if let hostId = Self.privateHost(record.token) {
                known.privatePCs[hostId, default: []].insert(name)
            } else {
                known.oldKeys[record.token, default: []].insert(name)
            }
        }
        return known
    }

    private static func name(_ record: PairingRecord) -> String {
        record.account.split(separator: "|", omittingEmptySubsequences: false).dropLast().joined(separator: "|")
    }

    /// The private PCs that were paired by one of these names.
    func privateHosts(names: [String]) throws -> [Id16] {
        let names = Set(names.flatMap(KnownPCs.forms))
        return try storage.records().filter { !names.isDisjoint(with: KnownPCs.forms(Self.name($0))) }.compactMap { Self.privateHost($0.token) }
    }

    /// The person forgets these private PCs. An older one of the same name
    /// keeps its key.
    func forget(_ hostIds: [Id16]) throws {
        let references = hostIds.map(Self.reference)
        for record in try storage.records() where references.contains(record.token) {
            try storage.remove(account: record.account)
        }
        revision += 1
    }

    func remove(address: String) throws {
        for record in try storage.records() where record.account.hasSuffix("|\(address)") {
            try storage.remove(account: record.account)
        }
        revision += 1
    }

    func forgetAll() throws {
        try storage.remove(account: nil)
        revision += 1
    }
}

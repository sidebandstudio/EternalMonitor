import XCTest
@testable import EternalMonitor

/// What a computer is called and what it is: learned from it, remembered,
/// and never what it is found by.
@MainActor
final class ComputerTests: XCTestCase {
    private let suite = "ComputerTests"
    private var defaults: UserDefaults!

    override func setUp() async throws {
        defaults = UserDefaults(suiteName: suite)
        defaults.removePersistentDomain(forName: suite)
    }

    override func tearDown() async throws { defaults.removePersistentDomain(forName: suite) }

    private func txt(_ entries: [String: String]) -> Data {
        NetService.data(fromTXTRecord: entries.mapValues { Data($0.utf8) })
    }

    /// The names the computer's own tests go by (`eternal_wire::name`).
    func testANameIsCleanedAsOnTheComputer() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "names", withExtension: "txt", subdirectory: "testdata"))
        /// `\u{..}` stands for that character.
        func read(_ text: Substring) throws -> String {
            var parts = text.components(separatedBy: "\\u{")
            var out = parts.removeFirst()
            for part in parts {
                let end = try XCTUnwrap(part.firstIndex(of: "}"))
                let code = try XCTUnwrap(UInt32(part[..<end], radix: 16))
                out.unicodeScalars.append(try XCTUnwrap(Unicode.Scalar(code)))
                out += part[part.index(after: end)...]
            }
            return out
        }
        var count = 0
        for line in try String(contentsOf: url, encoding: .utf8).split(separator: "\n") where !line.hasPrefix("#") {
            let bar = try XCTUnwrap(line.firstIndex(of: "|"))
            let typed = try read(line[..<bar]), name = try read(line[line.index(after: bar)...])
            // By scalars: Swift takes some that differ for the same.
            XCTAssertEqual((Computer.clean(typed) ?? "").unicodeScalars.map(\.value), name.unicodeScalars.map(\.value), String(line))
            count += 1
        }
        XCTAssertGreaterThan(count, 20)
        XCTAssertNil(Computer.clean(nil))
        XCTAssertNil(Computer.clean("\u{3164}"), "nothing to see is no name")
        // Cut by bytes too, where a message has room for no more.
        for (typed, name) in [(String(repeating: "x", count: 40), String(repeating: "x", count: 40)),
                              (String(repeating: "ك", count: 40), String(repeating: "ك", count: 30) + "…"),
                              (String(repeating: "🖥", count: 17), String(repeating: "🖥", count: 15) + "…"),
                              (String(repeating: "🖥", count: 16), String(repeating: "🖥", count: 16))] {
            XCTAssertEqual(Computer.clean(typed, maxBytes: 64), name)
        }
    }

    func testAComputerIsRememberedByItsNetworkName() {
        let names = ComputerNames(defaults: defaults)
        XCTAssertEqual(names.computer("DESKTOP-7Q2"), Computer(name: "DESKTOP-7Q2", kind: nil), "nothing is guessed")
        names.heard("DESKTOP-7Q2", name: "Main PC", kind: .windows)
        names.heard("MacBook-Pro", name: "Sam's MacBook Pro", kind: .mac)
        let later = ComputerNames(defaults: defaults)
        XCTAssertEqual(later.computer("DESKTOP-7Q2"), Computer(name: "Main PC", kind: .windows))
        XCTAssertEqual(later.computer("MacBook-Pro").kind, .mac)
        later.heard("DESKTOP-7Q2", name: "Brother's PC", kind: .windows)
        XCTAssertEqual(later.computer("DESKTOP-7Q2").name, "Brother's PC")
        // It went back to a version without names.
        later.heard("DESKTOP-7Q2", name: nil, kind: .windows)
        XCTAssertEqual(later.computer("DESKTOP-7Q2").name, "DESKTOP-7Q2")
        later.forgetAll()
        XCTAssertNil(ComputerNames(defaults: defaults).computer("MacBook-Pro").kind)
    }

    func testOnlySoManyAreRemembered() {
        let names = ComputerNames(defaults: defaults)
        for index in 0..<100 { names.heard("PC-\(index)", name: "Name \(index)", kind: .windows) }
        XCTAssertEqual(names.computer("PC-99").name, "Name 99")
        XCTAssertEqual(names.computer("PC-0").name, "PC-0")
        XCTAssertEqual(names.computer("PC-\(100 - ComputerNames.kept)").name, "Name \(100 - ComputerNames.kept)")
    }

    func testAnAnnouncementSaysWhatItIsAndWhatItIsCalled() {
        func host(_ entries: [String: String]) -> DiscoveredHost {
            .resolved(name: "EternalMonitor (DESKTOP-7Q2)", port: 9876, addresses: [], txt: txt(entries))
        }
        let named = host(["version": "0.4.0", "proto": "2", "platform": "windows", "name": "Main PC 🖥️"])
        XCTAssertEqual(named.givenName, "Main PC 🖥️")
        XCTAssertEqual(named.kind, .windows)
        XCTAssertEqual(named.version, "0.4.0")
        XCTAssertEqual(named.pcName, "DESKTOP-7Q2", "it is found by the same name as before")
        XCTAssertEqual(host(["platform": "macos"]).kind, .mac)
        XCTAssertEqual(host(["platform": "linux"]).kind, .linux)
        XCTAssertEqual(Computer.Kind(WireComputer.linux), .linux)
        XCTAssertNil(host(["platform": "other"]).kind)
        XCTAssertNil(host([:]).kind)
        XCTAssertNil(host(["platform": "windows"]).givenName)
    }

    func testTheSearchRemembersWhatItHears() {
        let names = ComputerNames(defaults: defaults)
        let scanner = NetworkScanner(computers: names)
        scanner.merge(DiscoveredHost(name: "EternalMonitor (DESKTOP-7Q2)", address: "192.0.2.20", port: 9876, givenName: "Main PC", kind: .windows))
        XCTAssertEqual(names.computer("DESKTOP-7Q2"), Computer(name: "Main PC", kind: .windows))
        // A record that says nothing changes nothing.
        scanner.merge(DiscoveredHost(name: "EternalMonitor (DESKTOP-7Q2)", address: "192.0.2.21", port: 9876))
        XCTAssertEqual(names.computer("DESKTOP-7Q2").name, "Main PC")
    }

    private func service(_ name: String, _ last: Int, _ given: String? = nil, _ kind: Computer.Kind? = nil) -> DiscoveredHost {
        DiscoveredHost(name: "EternalMonitor (\(name))", address: "192.0.2.\(last)", port: 9876, givenName: given, kind: kind)
    }

    /// Everywhere, not only in the list: whichever screen names it.
    func testOneOfTwoWithOneNameHasItsNetworkNameBesideIt() {
        let names = ComputerNames(defaults: defaults)
        names.heard("A", name: "Sam's PC", kind: .windows)
        XCTAssertEqual(names.computer("A").kindWords, "Windows PC")
        XCTAssertEqual(names.computer("A").fullInText, "Sam's PC")
        // Any computer can say that it is a Mac, or say nothing.
        for kind in [Computer.Kind.mac, .windows, nil] {
            names.heard("C", name: "SAM'S PC", kind: kind)
            XCTAssertEqual(names.computer("A").kindWords, "Windows PC, A")
            XCTAssertEqual(names.computer("C").fullInText, "SAM'S PC (C)")
        }
        // Listed beside one that was only remembered.
        let host = service("D", 20, "Sam's PC", .windows)
        XCTAssertEqual(names.computer(host, among: [host]).network, "D")
        // Listed beside an older one that has the name on the network.
        let older = service("sam's pc", 21), new = service("E", 22, "Sam's PC", .windows)
        XCTAssertEqual([older, new].map { names.computer($0, among: [older, new]).network }, ["sam's pc", "E"])
        names.heard("C", name: "Main PC", kind: .windows)
        XCTAssertNil(names.computer("A").network, "one was renamed")
        // Bonjour can number a computer whose old service lingers.
        names.heard("A (2)", name: "Sam's PC", kind: .windows)
        XCTAssertNil(names.computer("A").network)
    }

    /// Also where this iPad has no note of what that PC is called.
    func testAPrivatePCsNameNeverStandsAloneForAnotherComputer() {
        let saved = UserDefaults.standard.object(forKey: "privatePCNames")
        defer { UserDefaults.standard.set(saved, forKey: "privatePCNames") }
        KnownPCs.connectedPrivately(id16(0xB0), names: ["DESKTOP-1", "Main PC"])
        let names = ComputerNames(defaults: defaults)
        for name in ["Main PC", "main pc", "DESKTOP-1"] {
            names.heard("LAPTOP", name: name, kind: .windows)
            XCTAssertEqual(names.computer("LAPTOP").fullInText, "\(name) (LAPTOP)")
        }
        let listed = service("LAPTOP", 20, "Main PC", .windows)
        XCTAssertEqual(names.computer(listed, among: [listed]).network, "LAPTOP")
        names.heard("LAPTOP", name: "Laptop", kind: .windows)
        XCTAssertNil(names.computer("LAPTOP").network)
        for network in ["DESKTOP-1", "DESKTOP-1 (2)"] {
            names.heard(network, name: "Main PC", kind: .windows)
            XCTAssertNil(names.computer(network).network, "the PC itself")
        }
    }

    func testTwoWithOneNameAreToldApartInTheList() {
        let now = Date()
        func kinds(_ pcs: [(network: String, name: String, kind: Computer.Kind, lastUsed: Date?)]) -> [String?] {
            let names = ComputerNames(defaults: defaults)
            names.forgetAll()
            let hosts = pcs.enumerated().map { service($1.network, $0 + 20, $1.name, $1.kind) }
            let list = zip(hosts, pcs).map { host, pc in
                HomePC(id: host.id, name: host.pcName, computer: names.computer(host, among: hosts), port: 9876, lastUsed: pc.lastUsed)
            }
            return list.map { $0.kindToTell(from: list, now: now) ?? $0.computer.kindWords }
        }
        XCTAssertEqual(kinds([("A", "Sam's PC", .windows, now), ("B", "Main PC", .windows, nil)]), ["Windows PC", "Windows PC"])
        XCTAssertEqual(kinds([("A", "Sam's PC", .windows, now), ("B", "Sam's PC", .windows, nil)]),
                       ["Windows PC, A, used today", "Windows PC, B, new here"])
        XCTAssertEqual(kinds([("A", "Sam's PC", .windows, now - 3 * 86_400), ("B", "Sam's PC", .windows, nil)]),
                       ["Windows PC, A, used before", "Windows PC, B, new here"])
        XCTAssertEqual(kinds([("A", "Sam's PC", .windows, nil), ("B", "Sam's PC", .windows, nil)]), ["Windows PC, A", "Windows PC, B"])
        XCTAssertEqual(kinds([("A", "Sam's", .windows, nil), ("B", "Sam's", .mac, nil)]), ["Windows PC, A", "Mac, B"])
    }

    /// Bonjour numbers the second of two with one network name; what that one
    /// answers with has no number.
    func testTheListShowsWhatEachComputerAnnounces() {
        let names = ComputerNames(defaults: defaults)
        let scanner = NetworkScanner(computers: names)
        scanner.merge(service("MacBook Pro", 20, "Home Mac", .mac))
        scanner.merge(service("MacBook Pro) (2", 21, "Work Mac", .mac))
        XCTAssertEqual(scanner.hosts.map(\.pcName).sorted(), ["MacBook Pro", "MacBook Pro (2)"])
        func shown() -> [String] {
            scanner.hosts.sorted { $0.address! < $1.address! }.map { names.computer($0, among: scanner.hosts).name }
        }
        names.heard("MacBook Pro", name: "Work Mac", kind: .mac)
        XCTAssertEqual(shown(), ["Home Mac", "Work Mac"])
        // Forget paired computers, and the search goes on.
        names.forgetAll()
        XCTAssertEqual(shown(), ["Home Mac", "Work Mac"])
        // One that announces nothing is as it was last heard of.
        names.heard("OLD-PC", name: "Main PC", kind: .windows)
        let silent = service("OLD-PC", 22)
        XCTAssertEqual(names.computer(silent, among: [silent]), Computer(name: "Main PC", kind: .windows))
    }

    /// Another computer can have the address of one that was used.
    func testAComputerWasUsedByItsNameNotItsAddress() {
        func recent(_ host: String, _ name: String?, _ ago: TimeInterval, cable: Bool = false) -> RecentConnection {
            RecentConnection(host: host, port: 9876, lastUsed: Date(timeIntervalSince1970: 1000 - ago), isUSB: cable, name: name)
        }
        let mac = service("Sams-Mac", 20, "Sam's MacBook Pro", .mac), pc = service("DESKTOP-7Q2", 30, "Main PC", .windows)
        func used(_ host: DiscoveredHost, _ recents: [RecentConnection], _ listed: [DiscoveredHost]? = nil) -> TimeInterval? {
            RecentConnection.lastUsed(host, in: recents, listed: listed ?? [mac, pc]).map { 1000 - $0.timeIntervalSince1970 }
        }
        let wasThere = [recent("192.0.2.20", "DESKTOP-7Q2", 5)]
        XCTAssertNil(used(mac, wasThere), "only its address was used")
        XCTAssertEqual(used(pc, wasThere), 5, "it has another address now")
        XCTAssertEqual(used(mac, [recent("192.0.2.20", nil, 6)]), 6, "saved before names were")
        XCTAssertEqual(used(pc, [recent("DESKTOP-7Q2", nil, 7, cable: true)]), 7, "a cable counts")
        XCTAssertNil(used(mac, [recent("DESKTOP-7Q2", nil, 7, cable: true)]))
        // Two with one network name: the one at the address.
        let first = service("MacBook Pro", 40), second = service("MacBook Pro) (2", 41)
        let work = [recent("192.0.2.41", "MacBook Pro", 8)]
        XCTAssertNil(used(first, work, [first, second]))
        XCTAssertEqual(used(second, work, [first, second]), 8)
    }

    /// In a sentence written the other way, a name keeps its own order.
    func testANameKeepsItsOrderInASentence() {
        let before = LanguageStore.shared.choice
        defer { LanguageStore.shared.choice = before }
        LanguageStore.shared.choice = .en
        XCTAssertEqual(Computer(name: "Main PC").inText, "Main PC")
        XCTAssertEqual(Computer(name: "كمبيوتر (2)").inText, "\u{2068}كمبيوتر (2)\u{2069}")
        LanguageStore.shared.choice = .ar
        XCTAssertEqual(Computer(name: "Main PC").inText, "\u{2068}Main PC\u{2069}")
    }

    // MARK: - Which computer an attempt is about

    /// `use` with a manager that has "Main PC" saved at the address where the
    /// fake computer answers.
    private func withAnotherPCSaved(_ use: (ConnectionManager, FakeUDPHost) async throws -> Void) async throws {
        let host = FakeUDPHost(), names = ComputerNames(defaults: defaults)
        names.heard("DESKTOP-7Q2", name: "Main PC", kind: .windows)
        names.heard("Sams-Mac", name: "Sam's MacBook Pro", kind: .mac)
        let store = RecentConnectionStore.shared
        let saved = store.connections, cable = UserDefaults.standard.object(forKey: "allowUSB")
        defer {
            store.connections = saved
            UserDefaults.standard.set(cable, forKey: "allowUSB")
        }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        store.connections = [RecentConnection(host: "127.0.0.1", port: host.port, lastUsed: .now, isUSB: false, name: "DESKTOP-7Q2", found: true)]
        let manager = ConnectionManager(udpReceiver: { UDPReceiver(port: $0) },
                                        pairingStore: PairingStore(storage: MemoryPairingStorage()), computers: names)
        let route = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0")
        manager.localRoute = { _, _ in route }
        manager.logPath = { _, _ in MovedPC.Path(kind: "wifi", route: route) }
        defer { manager.cancel() }
        try await use(manager, host)
    }

    private func until(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(30)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), what)
    }

    /// Its address was another computer's, or it is the same machine with its
    /// other system.
    func testTheComputerThatWasTappedIsTheOneOnEveryScreen() async throws {
        try await withAnotherPCSaved { manager, host in
            manager.connect(host: "127.0.0.1", port: host.port, found: true, name: "Sams-Mac")
            XCTAssertEqual(manager.attemptComputer, Computer(name: "Sam's MacBook Pro", kind: .mac), "while connecting")
            // Try again doesn't say whom it is for.
            manager.cancel()
            // The first try may have asked already, and its answer goes nowhere.
            _ = await Task.detached { host.received(within: 0.3) }.value
            manager.connect(host: "127.0.0.1", port: host.port)
            XCTAssertEqual(manager.attemptComputer?.name, "Sam's MacBook Pro", "on the next try")
            let answered = await Task.detached { host.acceptSession(status: .unauthorized, hostName: "Sams-Mac") }.value
            XCTAssertTrue(answered)
            try await until("the code is asked for") { manager.pairingPrompt != nil }
            XCTAssertEqual(manager.attemptComputer?.name, "Sam's MacBook Pro", "on the code screen")
        }
    }

    /// Typed, the address is all there is to go by until the computer there
    /// says who it is.
    func testAComputerThatRefusesSaysWhichItIs() async throws {
        try await withAnotherPCSaved { manager, host in
            manager.connect(host: "127.0.0.1", port: host.port)
            XCTAssertEqual(manager.attemptComputer?.name, "Main PC")
            let answered = await Task.detached { host.acceptSession(status: .unauthorized, hostName: "Sams-Mac") }.value
            XCTAssertTrue(answered)
            try await until("the code is asked for") { manager.pairingPrompt != nil }
            XCTAssertEqual(manager.attemptComputer, Computer(name: "Sam's MacBook Pro", kind: .mac))
        }
    }

    /// The name can tell who its owner is, so our statistics don't get it.
    func testANameStaysOutOfUploads() {
        ComputerNames(defaults: defaults).heard("DESKTOP-7Q2", name: "Zebulon's PC", kind: .windows)
        XCTAssertFalse(SupportDiagnostics.redactForUpload("Nothing came from Zebulon's PC today", category: "ctrl").contains("Zebulon"))
    }
}

private final class MemoryPairingStorage: PairingStorage {
    private var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }

    /// A device that shows only its buttons asks for the name, and for no
    /// picture, sound or mouse.
    func testButtonsAloneStillSayWhichComputerItIs() {
        let caps = ConnectionManager.featureCaps(wantsInput: true, wantsAudio: true, isUSB: false, onlyDeck: true)
        XCTAssertEqual(caps & Hello2.featureComputer, Hello2.featureComputer)
        XCTAssertEqual(caps & (Hello2.featureWantsInput | Hello2.featureWantsAudio | Hello2.featureScreenControls), 0)
    }
}

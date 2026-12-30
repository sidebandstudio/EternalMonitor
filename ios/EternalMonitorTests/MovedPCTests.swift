import Combine
import SwiftUI
import XCTest
@testable import EternalMonitor

/// Pairings kept in memory. `failSaves` makes every save fail, as a full
/// or locked Keychain does.
private final class MemoryPairingStorage: PairingStorage {
    var values: [String: Data] = [:]
    var failSaves = false
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws {
        if failSaves { throw KeychainPairingStorage.Failure(status: errSecNotAvailable) }
        values[account] = token
    }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

/// A saved PC whose address changed: a new lease from the router, or the
/// PC moved between its cable and Wi-Fi.
@MainActor
final class MovedPCTests: XCTestCase {
    nonisolated private static let token = Data(17...32)
    /// The choice tests' home network: documentation addresses stand in.
    private static let home: (String) -> Bool = { $0.hasPrefix("192.0.2.") || $0.hasPrefix("198.51.100.") }

    override func setUp() async throws {
        let store = RecentConnectionStore.shared
        let saved = store.connections
        let defaults = ["recentConnections", "lastHost", "lastPort"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    private func found(_ name: String, _ address: String?, port: UInt16 = 9876) -> DiscoveredHost {
        DiscoveredHost(name: name, address: address, port: port)
    }

    private static func endpoint(_ address: (host: String, port: UInt16)) -> String {
        PairingStore.address(host: address.host, port: address.port)
    }

    // MARK: - The choice

    func testEveryUsableLocalEndpointKeepsItsServiceOrderAndPort() {
        var service = found("EternalMonitor (Studio)", "192.168.1.20", port: 9900)
        service.alternatives = ["10.0.0.1", "100.64.0.2", "192.168.1.21"]
        let options = MovedPC.newAddresses(pcName: "Studio", host: "10.0.0.1", port: 9900, found: [service])
        XCTAssertEqual(options.map(Self.endpoint), ["192.168.1.20:9900", "192.168.1.21:9900"])
    }

    func testAStaleSavedAddressMovesToTheFreshBonjourAddress() {
        let fresh = [found("EternalMonitor (Office PC)", "192.0.2.40"), found("EternalMonitor (Studio PC)", "192.0.2.31")]
        let moved = MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.20", port: 9876, found: fresh, homeAddress: Self.home)
        XCTAssertEqual(moved.map(Self.endpoint), ["192.0.2.31:9876"])
        // A new port is a new address too.
        let port = MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.31", port: 9876,
                                      found: [found("EternalMonitor (Studio PC)", "192.0.2.31", port: 9900)], homeAddress: Self.home)
        XCTAssertEqual(port.map(Self.endpoint), ["192.0.2.31:9900"])
        // Still at the saved address: it is just not answering.
        XCTAssertTrue(MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.31", port: 9876, found: fresh, homeAddress: Self.home).isEmpty)
        XCTAssertTrue(MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.20", port: 9876, found: [], homeAddress: Self.home).isEmpty)
    }

    /// Only a paired PC that Bonjour listed, on a home network address,
    /// moves by itself. Typed, scanned and older entries, and VPN or
    /// Tailscale addresses on either side, never do.
    func testOnlyAPairedPCFoundWithBonjourOnAHomeAddressIsLookedUp() throws {
        XCTAssertTrue(MovedPC.canLookUp(host: "192.0.2.20", pcName: "Studio PC", found: true, paired: true, homeAddress: Self.home))
        XCTAssertFalse(MovedPC.canLookUp(host: "192.0.2.20", pcName: "Studio PC", found: false, paired: true, homeAddress: Self.home))
        XCTAssertFalse(MovedPC.canLookUp(host: "192.0.2.20", pcName: "Studio PC", found: true, paired: false, homeAddress: Self.home))
        XCTAssertFalse(MovedPC.canLookUp(host: "192.0.2.20", pcName: nil, found: true, paired: true, homeAddress: Self.home))
        XCTAssertFalse(MovedPC.canLookUp(host: "203.0.113.20", pcName: "Studio PC", found: true, paired: true, homeAddress: Self.home))

        for home in ["10.0.0.1", "10.255.255.254", "172.16.0.1", "172.31.255.254", "192.168.0.1", "192.168.255.254", "169.254.0.1"] {
            XCTAssertTrue(MovedPC.isHomeAddress(home), home)
        }
        for other in ["100.64.0.1", "100.127.255.254", "172.15.255.254", "172.32.0.1", "127.0.0.1", "192.0.2.1",
                      "studio-pc.local", "fe80::1", "192.168.1"] {
            XCTAssertFalse(MovedPC.isHomeAddress(other), other)
            XCTAssertFalse(MovedPC.canLookUp(host: other, pcName: "Studio PC", found: true, paired: true), other)
        }
        // Bonjour giving a VPN address is no move either.
        XCTAssertTrue(MovedPC.newAddresses(pcName: "Studio PC", host: "10.255.255.254", port: 9876,
                                        found: [found("EternalMonitor (Studio PC)", "100.64.0.9")]).isEmpty)

        // An entry saved before this version doesn't say where it came from.
        let legacy = #"[{"host":"192.0.2.20","port":9876,"lastUsed":0,"isUSB":false}]"#
        let decoded = try JSONDecoder().decode([RecentConnection].self, from: Data(legacy.utf8))
        XCTAssertNil(decoded.first?.found)

        let store = RecentConnectionStore.shared
        store.connections = []
        store.add(host: "192.0.2.20", port: 9876, isUSB: false, name: "Studio PC", found: true)
        store.add(host: "192.0.2.20", port: 9876, isUSB: false)
        XCTAssertEqual(store.entry(host: "192.0.2.20", port: 9876)?.found, true, "picked again from Recent, still found")
        XCTAssertEqual(store.entry(host: "192.0.2.20", port: 9876)?.name, "Studio PC")
        store.add(host: "192.0.2.21", port: 9876, isUSB: false, name: "Studio PC")
        XCTAssertEqual(store.entry(host: "192.0.2.21", port: 9876)?.found, false)

        store.moved(from: ("192.0.2.20", 9876), to: ("192.0.2.31", 9876), name: "Studio PC", replacesOld: false)
        XCTAssertNotNil(store.entry(host: "192.0.2.20", port: 9876))
        store.moved(from: ("192.0.2.20", 9876), to: ("192.0.2.32", 9876), name: "Studio PC", replacesOld: true)
        XCTAssertNil(store.entry(host: "192.0.2.20", port: 9876))
        XCTAssertEqual(store.connections.first?.host, "192.0.2.32")
        XCTAssertEqual(store.connections.first?.found, true)
    }

    func testTwoPCsWithTheSameNameAreNeverConfused() {
        let ours = found("EternalMonitor (Studio PC)", "192.0.2.31")
        // Bonjour renamed the second service: either one may be the saved PC.
        let renamed = found("EternalMonitor (Studio PC) (2)", "192.0.2.40")
        let choose = { MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.20", port: 9876, found: $0, homeAddress: Self.home) }
        XCTAssertTrue(choose([ours, renamed]).isEmpty)
        XCTAssertTrue(choose([renamed]).isEmpty)
        XCTAssertTrue(choose([ours, found("EternalMonitor (Studio PC) (2)", nil)]).isEmpty)
        // Other PCs, however alike their names, are no claim.
        let others = [found("EternalMonitor (Studio PC 2)", "192.0.2.41"), found("EternalMonitor (Studio)", "192.0.2.42")]
        XCTAssertTrue(choose(others).isEmpty)
        XCTAssertEqual(choose(others + [ours]).map(Self.endpoint), ["192.0.2.31:9876"])
    }

    /// Each home network address the one service gave is a candidate, the
    /// best first, for the PC's proof to decide: not the saved address, not
    /// a VPN's, each once, and only so many.
    func testEveryAddressOfTheOneServiceIsACandidateForItsProof() {
        var pc = found("EternalMonitor (Studio PC)", "192.0.2.31")
        pc.alternatives = ["192.0.2.20", "10.8.0.1", "192.0.2.35", "192.0.2.31", "198.51.100.4", "192.0.2.36"]
        let tried = MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.20", port: 9876, found: [pc], homeAddress: Self.home)
        XCTAssertEqual(tried.map { $0.host }, ["192.0.2.31", "192.0.2.35", "198.51.100.4"])
        XCTAssertEqual(tried.map { $0.port }, [9876, 9876, 9876])
        XCTAssertEqual(MovedPC.candidatesTried, 3)
        // A cached lease answered first with the saved address: the next one is tried.
        var stale = found("EternalMonitor (Studio PC)", "192.0.2.20")
        stale.alternatives = ["192.0.2.35"]
        XCTAssertEqual(MovedPC.newAddress(pcName: "Studio PC", host: "192.0.2.20", port: 9876, found: [stale],
                                          homeAddress: Self.home)?.host, "192.0.2.35")
        // Another service of the name: no address of either is tried.
        XCTAssertTrue(MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.20", port: 9876,
                                           found: [pc, found("EternalMonitor (Studio PC) (2)", nil)], homeAddress: Self.home).isEmpty)
    }

    /// The real scanner: a second service still resolving when the lookup
    /// ends has no address yet, and still makes the choice ambiguous.
    func testAServiceStillResolvingCountsAsAClaim() async throws {
        let scanner = NetworkScanner()
        defer { scanner.stopScan() }
        let choose = { MovedPC.newAddresses(pcName: "Studio PC", host: "192.0.2.20", port: 9876, found: scanner.claims,
                                          homeAddress: Self.home) }
        scanner.merge(found("EternalMonitor (Studio PC)", "192.0.2.31"))
        XCTAssertEqual(choose().map(Self.endpoint), ["192.0.2.31:9876"])
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: NetService(domain: "local.", type: "_eternaldisplay._udp.",
                                                                          name: "EternalMonitor (Studio PC) (2)"), moreComing: false)
        let deadline = Date().addingTimeInterval(5)
        while scanner.claims.count < 2, Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertEqual(scanner.hosts.map(\.name), ["EternalMonitor (Studio PC)"], "not listed: no address yet")
        XCTAssertEqual(scanner.claims.map(\.name), ["EternalMonitor (Studio PC)", "EternalMonitor (Studio PC) (2)"])
        XCTAssertTrue(choose().isEmpty)
    }

    /// The same known answer as the host's pairing tests and the wire's
    /// golden `identity` vector. The proof signs the PC's port and addresses.
    func testTheIdentityProofIsTheSharedKnownAnswer() {
        let addresses = [Data([192, 0, 2, 10]), Data([198, 51, 100, 10])]
        let proof = { (token: Data, port: UInt16, addresses: [Data]) in
            MovedPC.proof(token: token, nonce: Data(0xA0...0xAF), port: port, addresses: addresses)
        }
        let known = proof(Data(1...16), 9876, addresses)
        XCTAssertEqual(known.map { String(format: "%02x", $0) }.joined(),
                       "18fb81d76bbb96e91101119775ad9766b0c332b2c49441e6f07ec33be1c6d94e")
        XCTAssertNotEqual(proof(Data(2...17), 9876, addresses), known)
        XCTAssertNotEqual(proof(Data(1...16), 9877, addresses), known)
        XCTAssertNotEqual(proof(Data(1...16), 9876, [addresses[0]]), known)
    }

    /// Only an address this iPad reaches directly, over Wi-Fi or Ethernet
    /// and in that network's subnet, may be a moved PC. A VPN in a home
    /// network range is not.
    func testOnlyAnAddressOnTheLocalNetworkIsLocal() {
        let wifi = MovedPC.Route(interface: "en0", direct: true, address: "192.168.1.23", netmask: "255.255.255.0")
        XCTAssertTrue(MovedPC.isLocal("192.168.1.40", over: wifi))
        XCTAssertFalse(MovedPC.isLocal("192.168.2.40", over: wifi), "another subnet")
        XCTAssertFalse(MovedPC.isLocal("10.0.0.40", over: wifi))
        XCTAssertFalse(MovedPC.isLocal("studio-pc.local", over: wifi))
        let wide = MovedPC.Route(interface: "en0", direct: true, address: "10.20.0.5", netmask: "255.255.0.0")
        XCTAssertTrue(MovedPC.isLocal("10.20.200.9", over: wide))

        // A VPN in a home network range: the path isn't Wi-Fi or Ethernet,
        // or the interface is a tunnel, or it is a point-to-point address.
        let vpn = MovedPC.Route(interface: "utun4", direct: false, address: "10.8.0.6", netmask: "255.255.255.0")
        XCTAssertFalse(MovedPC.isLocal("10.8.0.1", over: vpn))
        XCTAssertFalse(MovedPC.isLocal("10.8.0.1", over: MovedPC.Route(interface: "utun4", direct: true, address: "10.8.0.6",
                                                                       netmask: "255.255.255.0")))
        XCTAssertFalse(MovedPC.isLocal("192.168.1.40", over: MovedPC.Route(interface: "ipsec0", direct: true,
                                                                           address: "192.168.1.23", netmask: "255.255.255.0")))
        XCTAssertFalse(MovedPC.isLocal("192.168.1.23", over: MovedPC.Route(interface: "en0", direct: true,
                                                                           address: "192.168.1.23", netmask: "255.255.255.255")))
        XCTAssertFalse(MovedPC.isLocal("192.168.1.40", over: MovedPC.Route(interface: "en0", direct: false,
                                                                           address: "192.168.1.23", netmask: "255.255.255.0")))
    }

    // MARK: - Connecting

    private struct Setup {
        let manager: ConnectionManager
        let storage: MemoryPairingStorage
        let pairings: PairingStore
        let asked: () -> [String]
    }

    /// A saved PC named "Test PC" at `old`, Bonjour-found unless `found` says
    /// otherwise, paired with `token`; Bonjour has it at `new`. Loopback
    /// counts as a home address here.
    private func setUp(old: FakeUDPHost, new: FakeUDPHost, token: Data?, found: Bool? = true,
                       route: MovedPC.Route? = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.1",
                                                             netmask: "255.0.0.0"),
                       connectTimeout: Double) throws -> Setup {
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "127.0.0.1", port: old.port, lastUsed: .now, isUSB: false, name: "Test PC", found: found),
        ]
        let storage = MemoryPairingStorage()
        let pairings = PairingStore(storage: storage)
        if let token { try pairings.save(token: token, hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: old.port)) }
        let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: connectTimeout, reconnectGraceSeconds: 0.1,
                                                      reconnectBackoffSeconds: { _ in 0.05 }), pairingStore: pairings)
        manager.homeAddress = { _ in true }
        manager.localRoute = { _, _ in route }
        var asked: [String] = []
        manager.findPCs = { name in
            asked.append(name)
            return [DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: new.port)]
        }
        return Setup(manager: manager, storage: storage, pairings: pairings, asked: { asked })
    }

    private func until(_ description: String, seconds: Double, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    private func address(_ host: FakeUDPHost) -> String { PairingStore.address(host: "127.0.0.1", port: host.port) }

    private func stream(_ setup: Setup, from new: FakeUDPHost) async throws {
        let accepted = await Task.detached { new.answerIdentify(token: Self.token) && new.acceptSession(authToken: Self.token) }.value
        XCTAssertTrue(accepted, "the iPad never checked and tried the new address")
        try await until("handshake", seconds: 60) { setup.manager.hostInfo != nil }
        new.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming", seconds: 60) { setup.manager.state == .connected }
    }

    func testAnUnreachableFirstAddressDoesNotEndTheSearch() async throws {
        let host = FakeUDPHost()
        var tries = 0
        let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 4), udpReceiver: { port in
            tries += 1
            if tries == 1 { return UnreachableLink() }
            return UDPReceiver(port: port)
        }, pairingStore: PairingStore(storage: MemoryPairingStorage()))
        defer { manager.cancel() }
        manager.homeAddress = { _ in true }
        manager.localRoute = { _, _ in .init(interface: "en0", direct: true, address: "127.0.0.7", netmask: "255.0.0.0") }
        manager.connect(host: "127.0.0.2", port: host.port, found: true, name: "Studio", alternatives: ["127.0.0.1"])
        let hellos = await Task.detached { host.helloAttempts(within: 3.5) }.value
        XCTAssertGreaterThan(hellos, 0)
    }

    func testAnUnpairedRecentStillTriesAllAddressesOfItsService() async throws {
        let host = FakeUDPHost()
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "127.0.0.2", port: host.port, lastUsed: .now, isUSB: false, name: "Studio", found: true)]
        let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 4),
                                            pairingStore: PairingStore(storage: MemoryPairingStorage()))
        defer { manager.cancel() }
        manager.homeAddress = { _ in true }
        manager.localRoute = { _, _ in .init(interface: "en0", direct: true, address: "127.0.0.7", netmask: "255.0.0.0") }
        manager.connect(host: "127.0.0.2", port: host.port, found: true, name: "Studio", alternatives: ["127.0.0.1"])
        let hellos = await Task.detached { host.helloAttempts(within: 5) }.value
        XCTAssertGreaterThan(hellos, 0)
    }

    func testCancelDuringLocalRouteLookupDoesNotDialTheNextAddress() async throws {
        let host = FakeUDPHost()
        let manager = ConnectionManager(pairingStore: PairingStore(storage: MemoryPairingStorage()))
        defer { manager.cancel() }
        manager.homeAddress = { _ in true }
        var pending: CheckedContinuation<MovedPC.Route?, Never>?
        manager.localRoute = { _, _ in await withCheckedContinuation { pending = $0 } }
        manager.connect(host: "127.0.0.2", port: host.port, found: true, name: "Studio", alternatives: ["127.0.0.1"])
        try await until("request", seconds: 5) { pending != nil }
        manager.cancel()
        pending?.resume(returning: .init(interface: "en0", direct: true, address: "127.0.0.7", netmask: "255.0.0.0"))
        let hellos = await Task.detached { host.helloAttempts(within: 1.0) }.value
        XCTAssertEqual(hellos, 0)
        XCTAssertEqual(manager.state, .disconnected)
    }

    func testTheExactComputerAppearingBeforeOrAfterTimeoutGetsOneRetry() async throws {
        let defaults = UserDefaults.standard
        let saved = ["hasReachedComputer", "autoReconnect", "didSeeOnboarding", "allowUSB", "playPCaudio"]
            .map { ($0, defaults.object(forKey: $0)) }
        defer { for (name, value) in saved { defaults.set(value, forKey: name) } }
        defaults.set(false, forKey: "hasReachedComputer")
        defaults.set(true, forKey: "autoReconnect")
        defaults.set(true, forKey: "didSeeOnboarding")
        defaults.set(false, forKey: "allowUSB")
        defaults.set(false, forKey: "playPCaudio")
        enum Arrival: String, CaseIterable { case starting, waiting, timedOut, differentName }
        for phase in Arrival.allCases {
            RecentConnectionStore.shared.connections = []
            let host = FakeUDPHost()
            let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 4),
                                            pairingStore: PairingStore(storage: MemoryPairingStorage()))
            let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
            let window = UIWindow(windowScene: scene)
            let root = ContentView().environmentObject(manager).environmentObject(AppSettings()).environment(\.scenePhase, .active)
            window.rootViewController = UIHostingController(rootView: root)
            window.isHidden = false
            defer { manager.cancel(); window.isHidden = true; window.rootViewController = nil }
            try await until("connect screen", seconds: 6) { manager.discoveryForHelp != nil }
            let scanner = try XCTUnwrap(manager.discoveryForHelp)
            scanner.stopScan()
            let route = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.7", netmask: "255.0.0.0")
            manager.localRoute = { _, _ in route }
            manager.logPath = { _, _ in .init(kind: "wifi", route: route) }
            var attempts = 0
            let watch = manager.$state.sink { if $0 == .connecting { attempts += 1 } }
            defer { watch.cancel() }
            manager.connect(host: "127.0.0.1", port: host.port, found: phase == .differentName,
                            name: phase == .differentName ? "Kitchen" : nil)
            if phase == .waiting {
                try await until("initial hellos sent", seconds: 6) { manager.debugState.helloAttempts == 8 }
                XCTAssertEqual(manager.state, .connecting)
            } else if phase == .timedOut {
                try await until("first timeout", seconds: 8) { manager.firstContact }
            }
            let listing = found("EternalMonitor (Studio)", "127.0.0.1", port: host.port)
            scanner.merge(listing)
            if phase != .differentName {
                try await until("retry after listing", seconds: 8) { attempts == 2 }
                if phase == .timedOut {
                    // The same service can disappear and return during the retry.
                    scanner.hosts = []
                    try await until("retry sent", seconds: 3) { manager.debugState.helloAttempts >= 2 }
                    scanner.merge(listing)
                }
            }
            try await until("attempt finished", seconds: 8) { manager.state == .disconnected }
            let hellos = await Task.detached { host.helloAttempts(within: 0.4) }.value
            let expected = phase == .differentName ? 1 : 2
            XCTAssertEqual(hellos, expected, phase.rawValue)
            XCTAssertEqual(attempts, expected, phase.rawValue)
        }
    }

    func testAnOldOrUnresolvedListingStillLooksForThePairedPC() async throws {
        for stale in ["127.0.0.1", nil, "192.0.2.4"] {
            let old = FakeUDPHost(), new = FakeUDPHost()
            let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 10)
            let manager = setup.manager
            defer { manager.cancel() }
            let scanner = NetworkScanner()
            scanner.hosts = [DiscoveredHost(name: "EternalMonitor (Test PC)", address: stale, port: old.port, finding: stale == nil)]
            manager.discoveryForHelp = scanner
            manager.makePCBrowser = { FakePCBrowser() }
            manager.connect(host: "127.0.0.1", port: old.port)
            try await until("fresh search", seconds: 6) { !setup.asked().isEmpty }
            guard !setup.asked().isEmpty else { continue }
            try await stream(setup, from: new)
            XCTAssertEqual(setup.asked(), ["EternalMonitor (Test PC)"])
            XCTAssertFalse(new.helloBeforeIdentify)
        }
    }

    func testThreeStaleAddressesCannotCrowdOutTheCurrentBonjourAnswer() async throws {
        let network = ScriptedNetwork(real: "192.0.2.40", token: Self.token)
        var searches = 0
        let manager = try scriptedManager(network, timing: .init()) {
            searches += 1
            return [DiscoveredHost(name: "EternalMonitor (Test PC)", address: "192.0.2.40", port: 9876)]
        }
        defer { manager.cancel() }
        let scanner = NetworkScanner()
        var stale = found("EternalMonitor (Test PC)", "192.0.2.31")
        stale.alternatives = ["192.0.2.32", "192.0.2.33"]
        scanner.hosts = [stale]
        manager.discoveryForHelp = scanner
        manager.makePCBrowser = { FakePCBrowser() }
        manager.connect(host: "192.0.2.20", port: 9876)
        try await until("the fresh address answers", seconds: 24) { network.heard("192.0.2.40").contains(.hello2) }
        XCTAssertEqual(searches, 1)
        XCTAssertEqual(network.heard("192.0.2.40").first, .identify)
        XCTAssertTrue(network.heard("192.0.2.33").isEmpty, "only three addresses are checked")
        XCTAssertTrue(network.heard("192.0.2.31").allSatisfy { $0 == .identify })
        XCTAssertTrue(network.heard("192.0.2.32").allSatisfy { $0 == .identify })
    }

    func testANumberedTwinStillNeedsAChoice() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 10)
        let manager = setup.manager
        defer { manager.cancel() }
        let scanner = NetworkScanner()
        scanner.hosts = [found("EternalMonitor (Test PC)", nil), found("EternalMonitor (Test PC) (2)", nil)]
        manager.discoveryForHelp = scanner
        manager.makeUDPLink = { _ in UnreachableLink() }
        manager.connect(host: "127.0.0.1", port: old.port)
        try await until("failed address", seconds: 2) { manager.problem != nil }
        XCTAssertEqual(setup.asked(), [])
    }

    func testSilenceAndALinkErrorShareTheSameSearch() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 10)
        let manager = setup.manager, link = UDPReceiver(port: old.port)
        defer { manager.cancel() }
        manager.makeUDPLink = { $0 == old.port ? link : UDPReceiver(port: $0) }
        var searches = 0
        var pending: CheckedContinuation<[DiscoveredHost], Never>?
        manager.findPCs = { _ in
            searches += 1
            guard searches == 1 else { return [] }
            return await withCheckedContinuation { pending = $0 }
        }
        manager.connect(host: "127.0.0.1", port: old.port)
        try await until("search after silence", seconds: 6) { pending != nil }
        link.onError?(LinkError(.connectionFailed, "host unreachable", underlying: POSIXError(.EHOSTUNREACH)))
        try await until("link error", seconds: 2) { manager.diagnostics.contains { $0.message.contains("host unreachable") } }
        pending?.resume(returning: [found("EternalMonitor (Test PC)", "127.0.0.1", port: new.port)])
        try await stream(setup, from: new)
        XCTAssertEqual(searches, 1)
        XCTAssertFalse(new.helloBeforeIdentify)
    }

    func testEndingAnAttemptStopsIdentityRequestsAlreadyUnderWay() async throws {
        enum End: CaseIterable { case cancel, background, anotherPC, cardTap }
        for end in End.allCases {
            let old = FakeUDPHost(), new = FakeUDPHost(), other = FakeUDPHost()
            let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 10)
            let manager = setup.manager, probe = IdentityLink()
            defer { manager.cancel() }
            manager.makeUDPLink = { port in
                if port == old.port { return UnreachableLink() }
                if port == new.port { return probe }
                return UDPReceiver(port: port)
            }
            manager.connect(host: "127.0.0.1", port: old.port)
            // Selecting another PC and tapping the error card only work
            // once the old socket is gone. The real probe may already have
            // sent several questions before the main actor shows the card.
            try await until("search behind the error card", seconds: 6) {
                manager.state == .disconnected && probe.questions > 0
            }
            XCTAssertFalse(probe.stopped, "\(end) must interrupt a live search")
            switch end {
            case .cancel: manager.cancel()
            case .background: manager.handleAppBackgrounded()
            case .cardTap: manager.stopCardSearch()
            case .anotherPC:
                manager.connect(host: "127.0.0.1", port: other.port)
            }
            // Observe sends at their source. A packet already in a socket
            // buffer before cancellation can still arrive afterwards.
            let sent = probe.questions
            XCTAssertTrue(probe.stopped, "\(end) did not close the probe")
            try await Task.sleep(for: .milliseconds(800))
            XCTAssertEqual(probe.questions, sent, "\(end) kept asking")
        }
    }

    func testTheFailedAddressIsShownWhileTheSearchCanStillFindThePairedPC() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 10)
        let manager = setup.manager
        defer { manager.cancel() }
        manager.makePCBrowser = { FakePCBrowser() }
        var pending: CheckedContinuation<[DiscoveredHost], Never>?
        manager.findPCs = { _ in await withCheckedContinuation { pending = $0 } }
        manager.makeUDPLink = { port in
            if port == old.port { return UnreachableLink() }
            return UDPReceiver(port: port)
        }
        manager.connect(host: "127.0.0.1", port: old.port)
        try await until("unreachable card", seconds: 2) { ConnectFacts(manager).screen == .trouble }
        XCTAssertEqual(manager.problem, .couldNotConnect)
        XCTAssertEqual(manager.failedAddress, "127.0.0.1")
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertNotNil(pending)
        pending?.resume(returning: [found("EternalMonitor (Test PC)", "127.0.0.1", port: new.port)])
        try await stream(setup, from: new)
        XCTAssertFalse(new.helloBeforeIdentify)
    }

    func testTheFailedAddressDoesNotExtendTheSearchDeadline() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 1.5)
        let manager = setup.manager
        defer { manager.cancel() }
        manager.makePCBrowser = { FakePCBrowser() }
        var stopped = false
        manager.findPCs = { _ in
            try? await Task.sleep(for: .seconds(4))
            stopped = Task.isCancelled
            return []
        }
        manager.makeUDPLink = { _ in UnreachableLink() }
        manager.connect(host: "127.0.0.1", port: old.port)
        try await until("unreachable", seconds: 1) { manager.problem == .couldNotConnect }
        XCTAssertFalse(stopped)
        try await until("original deadline", seconds: 2) { stopped }
        XCTAssertEqual(manager.problem, .couldNotConnect)
    }

    func testWiFiOffIsShownWithoutLookingUpThePairedPC() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, found: true, route: nil, connectTimeout: 10)
        defer { setup.manager.cancel() }
        setup.manager.makeUDPLink = { _ in OfflineLink() }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        try await until("Wi-Fi off", seconds: 1) { setup.manager.problem == .wifiOff }
        XCTAssertEqual(setup.manager.state, .disconnected)
        XCTAssertEqual(setup.asked(), [])
    }

    func testAnUnreachableSavedAddressStillRequiresProofAtTheNextAddress() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 10)
        defer { setup.manager.cancel() }
        let oldPort = old.port
        setup.manager.makeUDPLink = { port in
            if port == oldPort { return UnreachableLink() }
            return UDPReceiver(port: port)
        }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        try await stream(setup, from: new)
        XCTAssertFalse(new.helloBeforeIdentify)
        XCTAssertEqual(new.lastAuthToken, Self.token)
    }

    func testAPrivateInvitationTriesItsOtherLocalAddress() async throws {
        let enabled = UserDefaults.standard.object(forKey: "privateConnection")
        defer { UserDefaults.standard.set(enabled, forKey: "privateConnection") }
        UserDefaults.standard.set(true, forKey: "privateConnection")
        let host = FakeUDPHost()
        let hex = String(repeating: "01", count: 16)
        let link = "eternaldisplay://127.0.0.2:\(host.port)?t=\(hex)&v=3&h=\(hex)&n=\(hex)&s=\(hex)\(hex)&hv=0.4.1"
        let scan = try PairingCode.parse(link).get()
        XCTAssertNotNil(scan.scan)
        let manager = ConnectionManager(pairingStore: PairingStore(storage: MemoryPairingStorage()))
        defer { manager.cancel() }
        manager.homeAddress = { _ in true }
        manager.localRoute = { _, _ in .init(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0") }
        manager.connect(host: scan.host, port: scan.port, token: scan.token, scan: scan.scan, alternatives: ["127.0.0.1"])
        try await until("other local address of the invitation", seconds: 9) { manager.debugState.host == "127.0.0.1" }
        XCTAssertTrue(manager.attemptPCKnown)
        // The private pairing message uses a HELLO2 shell.
        let hellos = await Task.detached {
            host.receivedMessages(within: 0.5).compactMap { message -> Hello2? in
                if case .hello2(let hello) = message { return hello }
                return nil
            }
        }.value
        XCTAssertFalse(hellos.isEmpty)
        for hello in hellos {
            XCTAssertEqual(hello.protoMin, 3)
            XCTAssertEqual(hello.protoMax, 3)
            XCTAssertEqual(hello.authToken, Data(count: 16))
        }
    }

    func testASecondAddressOfTheTappedServiceCanAnswer() async throws {
        let host = FakeUDPHost()
        let manager = ConnectionManager(pairingStore: PairingStore(storage: MemoryPairingStorage()))
        defer { manager.cancel() }
        manager.homeAddress = { _ in true }
        manager.localRoute = { _, _ in .init(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0") }
        manager.connect(host: "127.0.0.2", port: host.port, found: true, name: "Test PC",
                        alternatives: ["192.0.2.1", "127.0.0.1"])
        try await until("second local address", seconds: 9) { manager.debugState.host == "127.0.0.1" }
        let accepted = await Task.detached { host.acceptSession(status: .unauthorized) }.value
        XCTAssertTrue(accepted)
        try await until("pairing", seconds: 5) { manager.pairingPrompt != nil }
    }

    /// The saved address stays silent. Bonjour has the same PC at another
    /// port; it shows it holds the pairing before the token goes anywhere,
    /// and the iPad streams from there with no tap.
    func testASilentSavedAddressReconnectsOnceThePCShowsItIsTheSame() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 60)
        defer { setup.manager.cancel() }
        // Every line logged: the new attempt clears Connection details.
        var lines: [String] = []
        let log = setup.manager.$diagnostics.sink { if let line = $0.last?.message { lines.append(line) } }
        defer { log.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        try await stream(setup, from: new)
        XCTAssertEqual(setup.asked(), ["EternalMonitor (Test PC)"])
        XCTAssertFalse(new.helloBeforeIdentify, "nothing with the token before the PC showed it is the same")
        XCTAssertEqual(new.lastAuthToken, Self.token, "then the saved pairing went along")
        XCTAssertTrue(lines.contains("Disconnect state=connecting reason=pcMoved"), lines.joined(separator: "\n"))
        let summary = lines.first { $0.hasPrefix("session_summary ") } ?? ""
        XCTAssertTrue(summary.contains(" stage=hello_sent outcome=no_reply failure=no_reply fallback=none end=superseded "), summary)

        let saved = RecentConnectionStore.shared.connections.first
        XCTAssertEqual(saved?.port, new.port)
        XCTAssertEqual(saved?.name, "Test PC")
        XCTAssertEqual(saved?.found, true)
        XCTAssertNil(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: old.port))
        XCTAssertEqual(try setup.pairings.token(address: address(new)), Self.token)
        XCTAssertNil(try setup.pairings.token(address: address(old)))
        XCTAssertEqual(UserDefaults.standard.integer(forKey: "lastPort"), Int(new.port))
    }

    /// The same PC at its new address takes sealed connections only by now.
    func testAMovedPCThatTakesOnlySealedConnectionsAsksForItsCode() async throws {
        UserDefaults.standard.set(true, forKey: "privateConnection")
        defer { UserDefaults.standard.removeObject(forKey: "privateConnection") }
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 60)
        defer { setup.manager.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        let refused = await Task.detached {
            new.answerIdentify(token: Self.token) && new.acceptSession(status: .versionUnsupported, acceptedVersion: 3) && new.answerWho()
        }.value
        XCTAssertTrue(refused, "the iPad never checked and tried the new address")
        try await until("the code screen", seconds: 10) { ConnectFacts(setup.manager).screen == .pairing }
        XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token)
    }

    /// A PC that gives a wrong answer, or none (a PC before 0.3.5), gets
    /// nothing more: no HELLO2, no token. The attempt ends as it always did.
    func testAPCThatDoesNotShowItIsTheSameIsLeftAlone() async throws {
        for answer in ["wrong proof", "no answer"] {
            let old = FakeUDPHost(), new = FakeUDPHost()
            let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 7)
            defer { setup.manager.cancel() }
            setup.manager.connect(host: "127.0.0.1", port: old.port)
            let types = await Task.detached { () -> [Wire.PacketType] in
                if answer == "wrong proof", !new.answerIdentify(token: Data(2...17)) { return [] }
                return new.received(within: 6)
            }.value
            XCTAssertFalse(types.contains(.hello2), answer)
            XCTAssertFalse(new.helloBeforeIdentify, answer)
            if answer == "no answer" { XCTAssertEqual(Set(types), [.identify], answer) }
            try await until("timed out: \(answer)", seconds: 15) { setup.manager.state == .disconnected }
            XCTAssertEqual(setup.asked().count, 1, answer)
            XCTAssertEqual(setup.manager.problem, .noReply(usb: false), answer)
            XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token, answer)
            XCTAssertNotNil(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: old.port), answer)
        }
    }

    /// An answer without the pairing ends the question at once, as it always
    /// did. Only an iPad with private connections waits for a better one.
    func testOnlyWithPrivateConnectionsDoesTheIPadWaitForABetterAnswer() async {
        defer { UserDefaults.standard.removeObject(forKey: "privateConnection") }
        for on in [false, true] {
            UserDefaults.standard.set(on, forKey: "privateConnection")
            let answer = await MovedPC.ask(host: "127.0.0.1", port: 9876, token: Self.token,
                                           link: IdentityLink(tokens: [Data(2...17), Self.token]))
            switch answer {
            case .other: XCTAssertFalse(on)
            case .same: XCTAssertTrue(on)
            default: XCTFail("\(answer)")
            }
        }
    }

    /// The answer at the address Bonjour gave comes from the saved PC at
    /// another address, and says so: it isn't the saved PC at this address.
    /// No HELLO2, no token.
    func testAnAnswerFromAnotherAddressIsNotTheSamePC() async throws {
        let old = FakeUDPHost(), forwarder = FakeUDPHost(), pc = FakeUDPHost()
        let setup = try setUp(old: old, new: forwarder, token: Self.token, connectTimeout: 7)
        defer { setup.manager.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        async let answered = Task.detached { pc.answerIdentify(token: Self.token) }.value
        let types = await Task.detached { () -> [Wire.PacketType] in
            guard forwarder.forwardIdentify(to: pc) else { return [] }
            return forwarder.received(within: 4)
        }.value
        let pcAnswered = await answered
        XCTAssertTrue(pcAnswered, "the request reached the saved PC")
        XCTAssertFalse(types.isEmpty, "the iPad asked the forwarder")
        XCTAssertFalse(types.contains(.hello2), "\(types)")
        XCTAssertFalse(forwarder.helloBeforeIdentify)
        try await until("timed out", seconds: 15) { setup.manager.state == .disconnected }
        XCTAssertEqual(setup.manager.problem, .noReply(usb: false))
        XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token)
        XCTAssertNil(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: forwarder.port))
    }

    /// The PC at the address and port asked proves it holds the pairing but
    /// signs other addresses, or none: it isn't the saved PC at this
    /// address. No HELLO2, no token, and the pairing stays.
    func testAnAnswerSigningOtherAddressesIsNotTheSamePC() async throws {
        for signed in [[Data([192, 0, 2, 7])], []] {
            let old = FakeUDPHost(), new = FakeUDPHost()
            let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 7)
            defer { setup.manager.cancel() }
            setup.manager.connect(host: "127.0.0.1", port: old.port)
            let types = await Task.detached { () -> [Wire.PacketType] in
                guard new.answerIdentify(token: Self.token, addresses: signed) else { return [] }
                return new.received(within: 4)
            }.value
            XCTAssertFalse(types.isEmpty, "\(signed): the iPad kept asking")
            XCTAssertFalse(types.contains(.hello2), "\(signed): \(types)")
            XCTAssertFalse(new.helloBeforeIdentify, "\(signed)")
            try await until("timed out", seconds: 15) { setup.manager.state == .disconnected }
            XCTAssertEqual(setup.manager.problem, .noReply(usb: false), "\(signed)")
            XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token, "\(signed)")
            XCTAssertNil(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: new.port), "\(signed)")
        }
    }

    /// Bonjour has the PC at a home network address that this iPad reaches
    /// over a VPN, or by no ready path: it isn't asked anything.
    func testAPCReachedOverAVPNIsNeverAsked() async throws {
        let vpn = MovedPC.Route(interface: "utun4", direct: false, address: "127.0.0.2", netmask: "255.0.0.0")
        for route: MovedPC.Route? in [vpn, nil] {
            let old = FakeUDPHost(), new = FakeUDPHost()
            let setup = try setUp(old: old, new: new, token: Self.token, route: route, connectTimeout: 6)
            defer { setup.manager.cancel() }
            setup.manager.connect(host: "127.0.0.1", port: old.port)
            let types = await Task.detached { new.received(within: 5) }.value
            XCTAssertEqual(types, [], "\(String(describing: route))")
            try await until("timed out", seconds: 15) { setup.manager.state == .disconnected }
            XCTAssertEqual(setup.asked().count, 1)
            XCTAssertEqual(setup.manager.problem, .noReply(usb: false))
            XCTAssertTrue(setup.manager.diagnostics.contains { $0.message.contains("not on this iPad's local network") })
            XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token)
        }
    }

    /// Unpaired, nothing proves which PC is which: with the saved PC gone, a
    /// same-named PC with pairing off isn't even looked for.
    func testAnUnpairedSavedPCIsNeverMoved() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: nil, connectTimeout: 5)
        defer { setup.manager.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        let types = await Task.detached { new.received(within: 4) }.value
        XCTAssertEqual(types, [])
        try await until("timed out", seconds: 15) { setup.manager.state == .disconnected }
        XCTAssertEqual(setup.asked(), [])
        XCTAssertEqual(setup.manager.problem, .noReply(usb: false))
        XCTAssertNil(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: new.port))
    }

    /// Entries that didn't come from Bonjour's list: typed, scanned, or saved
    /// by an older version, which doesn't say.
    func testAnEntryNotFoundWithBonjourIsNeverLookedUp() async throws {
        for found: Bool? in [nil, false] {
            let old = FakeUDPHost(), new = FakeUDPHost()
            let setup = try setUp(old: old, new: new, token: Self.token, found: found, connectTimeout: 4)
            defer { setup.manager.cancel() }
            setup.manager.connect(host: "127.0.0.1", port: old.port)
            try await until("timed out", seconds: 15) { setup.manager.state == .disconnected }
            XCTAssertEqual(setup.asked(), [], "\(String(describing: found))")
            XCTAssertEqual(setup.manager.problem, .noReply(usb: false))
        }
    }

    /// A live listing can prove an alternate route to a PC even when
    /// this iPad never found the original address through Bonjour.
    func testAnAlternateRouteLeavesTheTypedAddressAndPairingInPlace() async throws {
        for listed: Bool? in [false, nil] {
            let old = FakeUDPHost(), new = FakeUDPHost()
            let setup = try setUp(old: old, new: new, token: Self.token, found: listed, connectTimeout: 12)
            defer { setup.manager.cancel() }
            let scanner = NetworkScanner()
            scanner.hosts = [found("EternalMonitor (Test PC)", "127.0.0.1", port: new.port)]
            setup.manager.discoveryForHelp = scanner
            setup.manager.makePCBrowser = { FakePCBrowser() }
            setup.manager.connect(host: "127.0.0.1", port: old.port)
            try await stream(setup, from: new)
            XCTAssertTrue(setup.asked().isEmpty)
            XCTAssertFalse(new.helloBeforeIdentify)
            XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token)
            XCTAssertEqual(try setup.pairings.token(address: address(new)), Self.token)
            let original = try XCTUnwrap(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: old.port))
            XCTAssertEqual(original.found, listed)
            XCTAssertEqual(RecentConnectionStore.shared.connections.first?.port, new.port)
        }
    }

    func testCancelDuringStartupStopsTheProofBeforeCheckingTheRoute() async throws {
        let defaults = UserDefaults.standard
        let saved = ["returnToLastPC", "returnByCable", "autoReconnect", "provenPCs"]
            .map { ($0, defaults.object(forKey: $0)) }
        defer { for (key, value) in saved { defaults.set(value, forKey: key) } }
        let host = FakeUDPHost()
        let setup = try setUp(old: host, new: FakeUDPHost(), token: Self.token, connectTimeout: 8)
        defaults.set(true, forKey: "returnToLastPC")
        defaults.set(false, forKey: "returnByCable")
        defaults.set(true, forKey: "autoReconnect")
        defaults.set("127.0.0.1", forKey: "lastHost")
        defaults.set(Int(host.port), forKey: "lastPort")
        ProvenPCs.remember(address(host), pairing: Self.token)
        let link = IdentityLink()
        var links = 0
        setup.manager.makeUDPLink = { _ in
            links += 1
            return link
        }
        setup.manager.returnToLastPC()
        try await until("asked once", seconds: 3) { link.questions > 0 }
        setup.manager.cancel()
        try await until("proof cancelled", seconds: 1) { link.stopped }
        XCTAssertEqual(links, 1, "no path check after cancel")
        XCTAssertEqual(setup.manager.state, .disconnected)
        XCTAssertNil(setup.manager.problem)
    }

    /// The PC at the new address showed it holds the pairing, then wasn't
    /// the saved PC by name. Try again goes back to the saved address and
    /// checks again; it never goes straight to the other PC.
    func testTryAgainAfterARefusalGoesBackToTheSavedAddress() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 60)
        defer { setup.manager.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        let accepted = await Task.detached {
            new.answerIdentify(token: Self.token) && new.acceptSession(hostName: "Other PC", authToken: Data(repeating: 0, count: 16))
        }.value
        XCTAssertTrue(accepted)
        try await until("left it", seconds: 30) { setup.manager.state == .disconnected }
        XCTAssertEqual(setup.manager.problem, .noReply(usb: false))

        setup.manager.retry()
        let (atOld, atNew) = await Task.detached {
            (old.helloAttempts(within: 1.5), new.received(within: 1))
        }.value
        XCTAssertGreaterThan(atOld, 0, "Try again goes to the saved address")
        XCTAssertFalse(atNew.contains(.hello2), "and not straight to the other PC")
        XCTAssertNil(setup.manager.pairingPrompt)
        XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token)
    }

    /// The new address's pairing can't be saved: the stream goes on, and the
    /// saved entry and pairing stay where they were.
    func testTheSavedEntryStaysWhenTheNewPairingCantBeSaved() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 60)
        defer { setup.manager.cancel() }
        UserDefaults.standard.set("127.0.0.1", forKey: "lastHost")
        UserDefaults.standard.set(Int(old.port), forKey: "lastPort")
        setup.storage.failSaves = true
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        try await stream(setup, from: new)
        XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token)
        XCTAssertNil(try setup.pairings.token(address: address(new)))
        XCTAssertNotNil(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: old.port))
        XCTAssertNil(RecentConnectionStore.shared.entry(host: "127.0.0.1", port: new.port))
        XCTAssertEqual(UserDefaults.standard.integer(forKey: "lastPort"), Int(old.port))
        XCTAssertTrue(setup.manager.diagnostics.contains { $0.message.hasPrefix("The PC's new address wasn't saved") })
    }

    /// Bonjour's first address for the saved PC is a cached lease: nobody
    /// there shows the pairing, and it gets nothing else. The service's next
    /// address shows it, and the attempt moves there.
    func testAnAddressThatDoesNotShowThePairingGivesWayToTheServicesNext() async throws {
        let network = ScriptedNetwork(real: "192.0.2.35", token: Self.token)
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "192.0.2.20", port: 9876, lastUsed: .now, isUSB: false, name: "Test PC", found: true),
        ]
        let pairings = PairingStore(storage: MemoryPairingStorage())
        try pairings.save(token: Self.token, hostName: "Test PC", address: "192.0.2.20:9876")
        let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 60, reconnectGraceSeconds: 0.1,
                                                      reconnectBackoffSeconds: { _ in 0.05 }), pairingStore: pairings)
        defer { manager.cancel() }
        manager.makeUDPLink = { ScriptedLink(network: network, port: $0) }
        manager.homeAddress = { _ in true }
        manager.logPath = { _, _ in nil }
        manager.localRoute = { _, _ in MovedPC.Route(interface: "en0", direct: true, address: "192.0.2.7", netmask: "255.255.255.0") }
        manager.findPCs = { _ in
            var pc = DiscoveredHost(name: "EternalMonitor (Test PC)", address: "192.0.2.31", port: 9876)
            pc.alternatives = ["192.0.2.35"]
            return [pc]
        }
        // Every line logged: the new attempt clears Connection details.
        var lines: [String] = []
        let log = manager.$diagnostics.sink { if let line = $0.last?.message { lines.append(line) } }
        defer { log.cancel() }
        manager.connect(host: "192.0.2.20", port: 9876)
        try await until("the attempt moved", seconds: 30) { network.heard("192.0.2.35").contains(.hello2) }
        XCTAssertEqual(Set(network.heard("192.0.2.31")), [.identify], "an address that showed nothing gets nothing else")
        XCTAssertEqual(network.heard("192.0.2.35").first, .identify, "the pairing only after the proof")
        XCTAssertTrue(lines.contains("The PC there didn't show it is the saved one: trying its next address"), lines.joined(separator: "\n"))
        XCTAssertTrue(lines.contains("It is the saved PC: connecting there"))
    }

    /// A saved PC "Test PC" at 192.0.2.20, where nothing answers, on a
    /// scripted network; `found` is what Bonjour says.
    private func scriptedManager(_ network: ScriptedNetwork, timing: ConnectionManager.Timing,
                                 found: @escaping () async -> [DiscoveredHost]) throws -> ConnectionManager {
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "192.0.2.20", port: 9876, lastUsed: .now, isUSB: false, name: "Test PC", found: true),
        ]
        let pairings = PairingStore(storage: MemoryPairingStorage())
        try pairings.save(token: Self.token, hostName: "Test PC", address: "192.0.2.20:9876")
        let manager = ConnectionManager(timing: timing, pairingStore: pairings)
        manager.makeUDPLink = { ScriptedLink(network: network, port: $0) }
        manager.homeAddress = { _ in true }
        manager.logPath = { _, _ in nil }
        manager.localRoute = { _, _ in MovedPC.Route(interface: "en0", direct: true, address: "192.0.2.7", netmask: "255.255.255.0") }
        manager.findPCs = { _ in await found() }
        return manager
    }

    func testAValidAnswerAfterTheAttemptEndsDoesNotSaveItsProof() async throws {
        let target = "192.0.2.83"
        let address = PairingStore.address(host: target, port: 9876)
        let network = ScriptedNetwork(real: target, token: Self.token)
        let manager = try scriptedManager(network, timing: .init()) { [] }
        defer { manager.cancel() }
        let before = UserDefaults.standard.object(forKey: "provenPCs")
        defer { UserDefaults.standard.set(before, forKey: "provenPCs") }
        ProvenPCs.forgetAll()
        let stale = await manager.ask(host: target, port: 9876, token: Self.token, while: { false })
        guard case .silent = stale else { return XCTFail("A stale answer can't move the attempt") }
        XCTAssertEqual(network.heard(target).first, .identify)
        XCTAssertFalse(ProvenPCs.contains(address, pairing: Self.token))
        let active = await manager.ask(host: target, port: 9876, token: Self.token, while: { true })
        guard case .same = active else { return XCTFail("The same answer belongs to an active attempt") }
        XCTAssertTrue(ProvenPCs.contains(address, pairing: Self.token))
    }

    /// With the app's own waits: a search as long as Bonjour's, then the
    /// first two addresses it gave stay silent through their whole question.
    /// The attempt waits for the third, which shows the pairing, and moves
    /// there.
    func testTheAttemptWaitsForEachAddressItsLookTriesWithTheAppsOwnTiming() async throws {
        let network = ScriptedNetwork(real: "192.0.2.36", token: Self.token)
        let timing = ConnectionManager.Timing(connectTimeoutSeconds: Double(ConnectionManager.connectionTimeoutSeconds))
        XCTAssertEqual(timing.movedLookupSeconds, MovedPC.lookupSeconds)
        XCTAssertGreaterThanOrEqual(MovedPC.lookupSeconds,
                                    MovedPC.findSeconds + Double(MovedPC.candidatesTried) * (MovedPC.routeSeconds + MovedPC.probeSeconds()))
        let manager = try scriptedManager(network, timing: timing) {
            try? await Task.sleep(for: .seconds(MovedPC.findSeconds))
            var pc = DiscoveredHost(name: "EternalMonitor (Test PC)", address: "192.0.2.31", port: 9876)
            pc.alternatives = ["192.0.2.35", "192.0.2.36"]
            return [pc]
        }
        defer { manager.cancel() }
        var lines: [String] = []
        let log = manager.$diagnostics.sink { if let line = $0.last?.message { lines.append(line) } }
        defer { log.cancel() }
        manager.connect(host: "192.0.2.20", port: 9876)
        try await until("the attempt moved to the third address", seconds: 30) { network.heard("192.0.2.36").contains(.hello2) }
        XCTAssertEqual(Set(network.heard("192.0.2.31")), [.identify])
        XCTAssertEqual(Set(network.heard("192.0.2.35")), [.identify])
        XCTAssertEqual(network.heard("192.0.2.36").first, .identify, "the pairing only after the proof")
        XCTAssertFalse(lines.contains("Disconnect state=connecting reason=connectTimeout"), lines.joined(separator: "\n"))
        XCTAssertTrue(lines.contains("Disconnect state=connecting reason=pcMoved"), lines.joined(separator: "\n"))
    }

    /// A look that doesn't end holds the attempt for the look's time only,
    /// and is cancelled with it.
    func testALookThatDoesNotEndHoldsTheAttemptForItsTimeOnly() async throws {
        let network = ScriptedNetwork(real: "192.0.2.99", token: Self.token)
        var cancelled: Bool?
        let manager = try scriptedManager(network, timing: .init(connectTimeoutSeconds: 3, reconnectGraceSeconds: 0.1,
                                                                 reconnectBackoffSeconds: { _ in 0.05 }, movedLookupSeconds: 3)) {
            try? await Task.sleep(for: .seconds(60))
            cancelled = Task.isCancelled
            return []
        }
        defer { manager.cancel() }
        let began = ContinuousClock.now
        manager.connect(host: "192.0.2.20", port: 9876)
        // HELLO2 goes unanswered for about 2 s; the look then has 3 s, past the attempt's own 3 s.
        try await Task.sleep(for: .milliseconds(4000))
        XCTAssertEqual(manager.state, .connecting, "the attempt waits for its look")
        try await until("timed out", seconds: 10) { manager.state == .disconnected }
        XCTAssertLessThan(began.duration(to: .now), .seconds(8), "and no longer than the look's time")
        XCTAssertEqual(manager.problem, .noReply(usb: false))
        try await until("the look was cancelled", seconds: 5) { cancelled != nil }
        XCTAssertEqual(cancelled, true)
    }

    /// A look that finds nothing leaves the attempt's own wait as it was.
    func testALookThatFindsNothingLeavesTheAttemptsOwnWait() async throws {
        let network = ScriptedNetwork(real: "192.0.2.99", token: Self.token)
        let manager = try scriptedManager(network, timing: .init(connectTimeoutSeconds: 4, reconnectGraceSeconds: 0.1,
                                                                 reconnectBackoffSeconds: { _ in 0.05 }, movedLookupSeconds: 60)) { [] }
        defer { manager.cancel() }
        let began = ContinuousClock.now
        manager.connect(host: "192.0.2.20", port: 9876)
        try await until("timed out", seconds: 15) { manager.state == .disconnected }
        XCTAssertLessThan(began.duration(to: .now), .seconds(6))
        XCTAssertEqual(manager.problem, .noReply(usb: false))
    }

    /// The attempt ends while the iPad looks for the PC elsewhere: the look
    /// is cancelled, and its answer, however late, moves nothing.
    func testTheLookForTheMovedPCEndsWithItsAttempt() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 60)
        defer { setup.manager.cancel() }
        var release: CheckedContinuation<Void, Never>?
        var cancelled: Bool?
        var routes = 0
        setup.manager.localRoute = { _, _ in
            routes += 1
            return MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0")
        }
        setup.manager.findPCs = { _ in
            await withCheckedContinuation { release = $0 }
            cancelled = Task.isCancelled
            return [DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: new.port)]
        }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        try await until("looking", seconds: 15) { release != nil }
        setup.manager.disconnect()
        release?.resume()
        try await until("the look answered", seconds: 5) { cancelled != nil }
        XCTAssertEqual(cancelled, true, "the attempt's end cancels its look")
        let types = await Task.detached { new.received(within: 1) }.value
        XCTAssertEqual(types, [], "nothing goes to the address it found")
        XCTAssertEqual(routes, 0)
        XCTAssertEqual(setup.manager.state, .disconnected)
        XCTAssertEqual(try setup.pairings.token(address: address(old)), Self.token)
    }

    /// The PC showed it is the same at its new address, then didn't answer
    /// HELLO2 there either: the card says where the iPad found it.
    func testNoAnswerAtTheNewAddressSaysWhereItLooked() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let setup = try setUp(old: old, new: new, token: Self.token, connectTimeout: 7)
        defer { setup.manager.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: old.port)
        let answered = await Task.detached { new.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(answered)
        let tried = await Task.detached { new.helloAttempts(within: 3) }.value
        XCTAssertGreaterThan(tried, 0)
        try await until("timed out", seconds: 15) { setup.manager.state == .disconnected }
        XCTAssertEqual(setup.asked().count, 1, "looked once, not again from the new address")
        XCTAssertEqual(setup.manager.problem, .noReplyAtNewAddress("127.0.0.1"))
    }
}

/// Stays silent or answers each question with a proof for each token.
private final class IdentityLink: MediaLink {
    let datagrams = MediaDatagrams()
    let controlQueue = DispatchQueue(label: "test.identity")
    var onConnectionEstablished: (() -> Void)?
    var onError: ((LinkError) -> Void)?
    var onListenerReady: ((UInt16) -> Void)?
    var onClosed: (() -> Void)?
    private let tokens: [Data]
    private var sent = 0
    private var closed = false
    var questions: Int { controlQueue.sync { sent } }
    var stopped: Bool { controlQueue.sync { closed } }
    init(tokens: [Data] = []) { self.tokens = tokens }
    func start(host: String) -> Bool { onListenerReady?(9876); return true }
    func send(_ data: Data) {
        guard case .identify(let request)? = Wire.parseControl(data)?.message else { return }
        sent += 1
        let addresses = [Data([127, 0, 0, 1])]
        for token in tokens {
            onControlDatagram?(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                nonce: request.nonce, port: 9876, addresses: addresses,
                proof: MovedPC.proof(token: token, nonce: request.nonce, port: 9876, addresses: addresses)))))
        }
    }
    func stop() { closed = true }
}

private final class UnreachableLink: MediaLink {
    let datagrams = MediaDatagrams()
    let controlQueue = DispatchQueue(label: "test.offline-link")
    var onConnectionEstablished: (() -> Void)?
    var onError: ((LinkError) -> Void)?
    var onListenerReady: ((UInt16) -> Void)?
    var onClosed: (() -> Void)?
    func start(host: String) -> Bool {
        controlQueue.async { [weak self] in
            self?.onError?(LinkError(.connectionFailed, "host unreachable", underlying: POSIXError(.EHOSTUNREACH)))
        }
        return true
    }
    func send(_ data: Data) {}
    func stop() {}
}

/// Documentation addresses, where only the PC at `real` answers, and only
/// the question who it is, with the proof of `token`. Notes what each
/// address heard.
private final class ScriptedNetwork: @unchecked Sendable {
    let real: String
    let token: Data
    private let lock = NSLock()
    private var heardBy: [String: [Wire.PacketType]] = [:]
    init(real: String, token: Data) {
        self.real = real
        self.token = token
    }

    func note(_ data: Data, to host: String) {
        guard let type = Wire.parseControl(data)?.message.packetType else { return }
        lock.withLock { heardBy[host, default: []].append(type) }
    }

    func heard(_ host: String) -> [Wire.PacketType] { lock.withLock { heardBy[host] ?? [] } }
}

private final class ScriptedLink: MediaLink, @unchecked Sendable {
    let datagrams = MediaDatagrams()
    let controlQueue = DispatchQueue(label: "scripted-link")
    var onConnectionEstablished: (() -> Void)?
    var onError: ((LinkError) -> Void)?
    var onListenerReady: ((UInt16) -> Void)?
    var onClosed: (() -> Void)?
    private let network: ScriptedNetwork
    private let port: UInt16
    private var host = ""
    init(network: ScriptedNetwork, port: UInt16) {
        self.network = network
        self.port = port
    }

    func start(host: String) -> Bool {
        self.host = host
        controlQueue.async { [weak self] in self?.onListenerReady?(50000) }
        return true
    }

    func send(_ data: Data) {
        controlQueue.async { [self] in
            network.note(data, to: host)
            guard host == network.real, case .identify(let request)? = Wire.parseControl(data)?.message else { return }
            let addresses = [Data(host.split(separator: ".").compactMap { UInt8($0) })]
            onControlDatagram?(Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                nonce: request.nonce, port: port, addresses: addresses,
                proof: MovedPC.proof(token: network.token, nonce: request.nonce, port: port, addresses: addresses)))))
        }
    }

    func stop() {}
}

import Combine
import XCTest
@testable import EternalMonitor

/// Bonjour's list as a test hands it over. A search that starts lists
/// what Bonjour knows already, as a real one does in its first moments.
@MainActor
final class FakePCBrowser: PCBrowser {
    var onHosts: (([DiscoveredHost]) -> Void)?
    var onSearchFailed: ((NetworkScanner.SearchProblem) -> Void)?
    /// What Bonjour has now.
    var current: [DiscoveredHost] = []
    private(set) var starts = 0
    private(set) var stops = 0
    var running: Bool { starts > stops }
    func start() {
        starts += 1
        onHosts?(current)
    }
    func stop() { stops += 1 }
    func list(_ hosts: [DiscoveredHost]) {
        current = hosts
        onHosts?(hosts)
    }
    /// Bonjour can't search, as with Local Network off.
    func fail(_ problem: NetworkScanner.SearchProblem = .localNetworkOff) { onSearchFailed?(problem) }
}

/// The iPad shows "didn't answer" because the PC app wasn't running yet.
/// When the PC's service then shows up on the network, it connects once by
/// itself, while the card is up, in the foreground, for a few minutes, and
/// only to the PC that proves it holds the saved pairing.
@MainActor
final class PCReturnTests: XCTestCase {
    nonisolated private static let token = Data(17...32)
    private let start = Date(timeIntervalSince1970: 1_000_000)

    private func pc(_ name: String = "EternalMonitor (Test PC)", _ address: String? = "127.0.0.1", port: UInt16,
                    version: String? = "0.3.5") -> DiscoveredHost {
        DiscoveredHost(name: name, address: address, port: port, version: version)
    }

    // MARK: - Which listings are asked

    func testEachListingOfThePCGetsOneTry() {
        var watch = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        let listed = pc(port: 9876)
        XCTAssertTrue(watch.heard([listed]), "asked at once")
        // Not proved yet: asked again, every few seconds.
        XCTAssertFalse(watch.heard([listed]))
        XCTAssertEqual(watch.candidates.first, listed)
        watch.didTry(listed)
        XCTAssertNil(watch.candidates.first, "one try per listing")
        XCTAssertFalse(watch.heard([listed]))
        XCTAssertNil(watch.candidates.first)
        // It leaves (the app closed) and comes back.
        XCTAssertFalse(watch.heard([]))
        XCTAssertTrue(watch.heard([listed]))
        XCTAssertEqual(watch.candidates.first, listed)
        watch.didTry(listed)
        // A change is a new listing, and the try goes where the PC is now.
        XCTAssertTrue(watch.heard([pc(port: 9877)]))
        XCTAssertEqual(watch.candidates.first?.port, 9877, "a new port")
        watch.didTry(pc(port: 9877))
        XCTAssertTrue(watch.heard([pc(port: 9877, version: "0.3.6")]))
        XCTAssertEqual(watch.candidates.first?.version, "0.3.6", "a new version")
    }

    /// A listing that never answers stays to be asked, beside the others.
    func testEveryUntriedListingIsAsked() {
        var watch = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        let stale = pc("EternalMonitor (Another PC)", "192.0.2.20", port: 9876)
        let moved = pc("EternalMonitor (Test PC)", "192.0.2.40", port: 9876)
        XCTAssertTrue(watch.heard([stale, moved]))
        XCTAssertEqual(watch.candidates, [stale, moved])
        XCTAssertTrue(watch.awaits(moved))
        watch.didTry(moved)
        XCTAssertEqual(watch.candidates, [stale])
        XCTAssertFalse(watch.awaits(moved))
        XCTAssertFalse(watch.heard([stale]))
        XCTAssertFalse(watch.awaits(moved), "no longer listed")
    }

    func testOnlyThisPCCounts() {
        var named = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        var unnamed = PCReturn(name: nil, host: "192.0.2.20", port: 9876)
        let others = [pc("EternalMonitor (Other PC)", "192.0.2.30", port: 9876),
                      pc("EternalMonitor (Test PC 2)", "192.0.2.31", port: 9876),
                      pc("EternalMonitor (Other PC)", "192.0.2.20", port: 9900),
                      pc("EternalMonitor (Test PC)", nil, port: 9876)]
        XCTAssertFalse(named.heard(others))
        XCTAssertFalse(unnamed.heard(others))
        XCTAssertNil(named.candidates.first)
        XCTAssertNil(unnamed.candidates.first)
        // By name at another address, or by the address tried.
        XCTAssertTrue(named.heard(others + [pc("EternalMonitor (Test PC)", "192.0.2.40", port: 9876)]))
        XCTAssertEqual(named.candidates.first?.address, "192.0.2.40")
        XCTAssertTrue(unnamed.heard(others + [pc("EternalMonitor (Any)", "192.0.2.20", port: 9876)]))
        XCTAssertEqual(unnamed.candidates.first?.name, "EternalMonitor (Any)")
    }

    func testTheTimeLimitStartsWhenTheCardGoesUp() {
        var watch = PCReturn(name: nil, host: "192.0.2.20", port: 9876)
        XCTAssertFalse(watch.expired(at: start.addingTimeInterval(1_000), limit: 180), "not armed yet")
        watch.arm(at: start.addingTimeInterval(10))
        watch.arm(at: start.addingTimeInterval(100))
        XCTAssertFalse(watch.expired(at: start.addingTimeInterval(189), limit: 180))
        XCTAssertTrue(watch.expired(at: start.addingTimeInterval(190), limit: 180), "a second card keeps the first limit")
    }

    // MARK: - What the support log records at a no-reply

    private static let wifi = MovedPC.Path(kind: "wifi",
        route: MovedPC.Route(interface: "en0", direct: true, address: "192.0.2.23", netmask: "255.255.255.0"))

    private func facts(_ watch: PCReturn?, host: String = "192.0.2.20", path: MovedPC.Path? = PCReturnTests.wifi) -> String {
        NoReplyFacts.line(when: "timeout", watch: watch, host: host, port: 9876, path: path)
    }

    func testTheFactsSayWhetherAndWhereThePCWasListed() {
        var watch = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        _ = watch.heard([pc("EternalMonitor (Other PC)", "192.0.2.30", port: 9876)])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=no listed_at_tried=- same_subnet=yes path=wifi")
        _ = watch.heard([pc("EternalMonitor (Test PC)", "192.0.2.40", port: 9876)])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=yes listed_at_tried=no same_subnet=yes path=wifi")
        // It left: it was still listed during the watch.
        _ = watch.heard([])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=yes listed_at_tried=no same_subnet=yes path=wifi")
        _ = watch.heard([pc("EternalMonitor (Test PC)", "192.0.2.20", port: 9876)])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=yes listed_at_tried=yes same_subnet=yes path=wifi")

        // At another port only, the address tried isn't where it was listed.
        var moved = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        _ = moved.heard([pc("EternalMonitor (Test PC)", "192.0.2.20", port: 9900)])
        XCTAssertEqual(facts(moved), "no_reply_facts when=timeout listed=yes listed_at_tried=no same_subnet=yes path=wifi")
    }

    /// No search ran, Bonjour gave no list yet, or it couldn't search.
    func testTheFactsSayUnknownWithoutASearch() {
        XCTAssertEqual(facts(nil), "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=yes path=wifi")
        var watch = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=yes path=wifi")
        _ = watch.heard([])
        watch.couldNotSearch()
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=yes path=wifi")
        // A listing seen before the search failed still counts.
        var seen = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        _ = seen.heard([pc("EternalMonitor (Test PC)", "192.0.2.20", port: 9876)])
        seen.couldNotSearch()
        XCTAssertEqual(facts(seen), "no_reply_facts when=timeout listed=yes listed_at_tried=yes same_subnet=yes path=wifi")
    }

    func testTheFactsSayWhetherTheAddressTriedIsOnThisIPadsNetwork() {
        var watch = PCReturn(name: nil, host: "198.51.100.20", port: 9876)
        _ = watch.heard([])
        XCTAssertEqual(facts(watch, host: "198.51.100.20"),
                       "no_reply_facts when=timeout listed=no listed_at_tried=- same_subnet=no path=wifi")
        let wired = MovedPC.Path(kind: "wired",
            route: MovedPC.Route(interface: "en1", direct: true, address: "198.51.100.5", netmask: "255.255.255.0"))
        XCTAssertEqual(facts(watch, host: "198.51.100.20", path: wired),
                       "no_reply_facts when=timeout listed=no listed_at_tried=- same_subnet=yes path=wired")
        let cellular = MovedPC.Path(kind: "cellular",
            route: MovedPC.Route(interface: "pdp_ip0", direct: false, address: "198.51.100.5",
                                     netmask: "255.255.255.0"))
        XCTAssertEqual(facts(watch, host: "198.51.100.20", path: cellular),
                       "no_reply_facts when=timeout listed=no listed_at_tried=- same_subnet=unknown path=cellular")
        // No path within the wait, or a name instead of an address.
        XCTAssertEqual(facts(watch, host: "198.51.100.20", path: nil),
                       "no_reply_facts when=timeout listed=no listed_at_tried=- same_subnet=unknown path=unknown")
        XCTAssertEqual(facts(nil, host: "test-pc.local"),
                       "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=unknown path=wifi")
    }

    /// Only a direct Wi-Fi or Ethernet path's own address and mask tell:
    /// a VPN's tunnel says nothing about the Wi-Fi network, even with the
    /// address tried inside the Wi-Fi subnet.
    func testTheFactsKnowTheSubnetOnlyOverADirectPath() {
        let tunnel = MovedPC.Path(kind: "other",
            route: MovedPC.Route(interface: "utun4", direct: false, address: "10.8.0.6", netmask: "255.255.255.0"))
        XCTAssertEqual(facts(nil, path: tunnel),
                       "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=unknown path=other")
        let namedDirect = MovedPC.Path(kind: "wifi",
            route: MovedPC.Route(interface: "utun4", direct: true, address: "10.8.0.6", netmask: "255.255.255.0"))
        XCTAssertEqual(facts(nil, path: namedDirect),
                       "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=unknown path=wifi")
        for mask in ["255.255.255.255", "0.0.0.0", "not-a-mask"] {
            let route = MovedPC.Path(kind: "wifi",
                route: MovedPC.Route(interface: "en0", direct: true, address: "198.51.100.5", netmask: mask))
            XCTAssertEqual(facts(nil, path: route),
                           "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=unknown path=wifi", mask)
        }
    }

    /// A Wi-Fi path with no IPv4 address (an IPv6-only network, reached
    /// by name) or no netmask for it still logs its kind; only the subnet
    /// isn't known. The route stays nil for the other callers.
    func testThePathKeepsItsKindWithoutAnIPv4Subnet() {
        let mask: (String, String) -> String? = { _, _ in "255.255.255.0" }
        let ipv6 = MovedPC.path(kind: "wifi", interface: "en0", direct: true, localIPv4: nil, netmask: mask)
        XCTAssertEqual(ipv6, MovedPC.Path(kind: "wifi", route: nil))
        XCTAssertEqual(facts(nil, host: "test-pc.local", path: ipv6),
                       "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=unknown path=wifi")
        let noMask = MovedPC.path(kind: "wired", interface: "en1", direct: true, localIPv4: "192.0.2.23", netmask: { _, _ in nil })
        XCTAssertEqual(noMask, MovedPC.Path(kind: "wired", route: nil))
        XCTAssertEqual(facts(nil, path: noMask),
                       "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=unknown path=wired")
        let noInterface = MovedPC.path(kind: "wifi", interface: nil, direct: true, localIPv4: "192.0.2.23", netmask: mask)
        XCTAssertEqual(noInterface, MovedPC.Path(kind: "wifi", route: nil))
        XCTAssertEqual(MovedPC.path(kind: "wifi", interface: "en0", direct: true, localIPv4: "192.0.2.23", netmask: mask),
                       MovedPC.Path(kind: "wifi", route: MovedPC.Route(interface: "en0", direct: true, address: "192.0.2.23",
                                                                       netmask: "255.255.255.0")))
    }

    /// The PC's service listed with no IPv4 address (only IPv6, or still
    /// resolving) is listed; where isn't known.
    func testTheFactsCountAListingWithoutAnAddress() {
        var watch = PCReturn(name: "Test PC", host: "192.0.2.20", port: 9876)
        _ = watch.heard([pc("EternalMonitor (Other PC)", nil, port: 9876)])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=no listed_at_tried=- same_subnet=yes path=wifi",
                       "another PC's service is no listing of this one")
        _ = watch.heard([pc("EternalMonitor (Test PC)", nil, port: 9876)])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=yes listed_at_tried=unknown same_subnet=yes path=wifi")
        _ = watch.heard([pc("EternalMonitor (Test PC)", "192.0.2.40", port: 9876)])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=yes listed_at_tried=unknown same_subnet=yes path=wifi")
        _ = watch.heard([pc("EternalMonitor (Test PC)", "192.0.2.20", port: 9876)])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=yes listed_at_tried=yes same_subnet=yes path=wifi")

        // Without the PC's name, any service without an address may be it.
        var unnamed = PCReturn(name: nil, host: "192.0.2.20", port: 9876)
        _ = unnamed.heard([pc("EternalMonitor (Any)", nil, port: 9876)])
        XCTAssertEqual(facts(unnamed), "no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=yes path=wifi")
    }

    /// The real scanner's list for the watch has a service still resolving,
    /// before it has any address, so the watch sees the PC listed.
    func testBonjoursListHasAServiceStillResolving() async throws {
        let scanner = NetworkScanner()
        defer { scanner.stopScan() }
        var lists: [[DiscoveredHost]] = []
        let feed = BonjourPCBrowser.listings(of: scanner).sink { lists.append($0) }
        defer { feed.cancel() }
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: NetService(domain: "local.", type: "_eternaldisplay._udp.",
                                                                          name: "EternalMonitor (Example PC)"), moreComing: false)
        let deadline = Date().addingTimeInterval(5)
        while lists.last?.isEmpty != false, Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertEqual(lists.last?.map(\.name), ["EternalMonitor (Example PC)"])
        XCTAssertEqual(lists.last?.first?.address, nil)
        var watch = PCReturn(name: "Example PC", host: "192.0.2.20", port: 9876)
        _ = watch.heard(lists.last ?? [])
        XCTAssertEqual(facts(watch), "no_reply_facts when=timeout listed=yes listed_at_tried=unknown same_subnet=yes path=wifi")
    }

    // MARK: - Connecting

    private final class Setup {
        let manager: ConnectionManager
        let browser: FakePCBrowser
        let host: FakeUDPHost
        let pairings: PairingStore
        var lines: [String] = []
        var log: AnyCancellable?
        var clock: Date

        init(manager: ConnectionManager, browser: FakePCBrowser, host: FakeUDPHost, pairings: PairingStore, clock: Date) {
            self.manager = manager
            self.browser = browser
            self.host = host
            self.pairings = pairings
            self.clock = clock
        }

        var tries: Int { lines.filter { $0 == "pc_return result=tried" }.count }
        func facts(_ when: String) -> [String] { lines.filter { $0.hasPrefix("no_reply_facts when=\(when) ") } }
        var attempts: Int { lines.filter { $0.hasPrefix("Starting connection attempt=") }.count }
        var listing: DiscoveredHost { DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: host.port) }
    }

    override func setUp() async throws {
        let store = RecentConnectionStore.shared
        let saved = store.connections
        let defaults = ["recentConnections", "lastHost", "lastPort", "allowUSB", "autoReconnect"]
            .map { ($0, UserDefaults.standard.object(forKey: $0)) }
        // No cable listener in these tests.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    /// A paired PC at loopback, saved under its name unless `named` is
    /// false, that doesn't answer. Loopback counts as a home address here.
    /// `saved`: where it was, if not at the address it is listed with.
    private func paired(named: Bool = true, at saved: String = "127.0.0.1") throws -> Setup {
        let host = FakeUDPHost()
        let name = named ? "Test PC" : ""
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: saved, port: host.port, lastUsed: .now, isUSB: false,
                             name: named ? name : nil, found: false),
        ]
        let pairings = PairingStore(storage: MemoryPairingStorage())
        try pairings.save(token: Self.token, hostName: name, address: PairingStore.address(host: saved, port: host.port))
        let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 4, reconnectGraceSeconds: 0.1,
                                                      reconnectBackoffSeconds: { _ in 0.05 }, pcReturnDebounceSeconds: 0.1,
                                                      pcReturnProbeSeconds: 0.5),
                                        pairingStore: pairings)
        manager.homeAddress = { _ in true }
        let route = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0")
        manager.localRoute = { _, _ in route }
        manager.logPath = { _, _ in MovedPC.Path(kind: "wifi", route: route) }
        manager.findPCs = { _ in [] }
        let browser = FakePCBrowser()
        manager.makePCBrowser = { browser }
        let setup = Setup(manager: manager, browser: browser, host: host, pairings: pairings, clock: start)
        manager.now = { [unowned setup] in setup.clock }
        setup.log = manager.$diagnostics.sink { [unowned setup] in
            if let line = $0.last?.message { setup.lines.append(line) }
        }
        return setup
    }

    /// The "didn't answer" card is up for `paired()`'s PC, and its watch armed.
    private func noReply(named: Bool = true) async throws -> Setup {
        let setup = try paired(named: named)
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        XCTAssertTrue(setup.browser.running, "the search runs from the attempt's start")
        // Bonjour has nothing for the PC: its app isn't open.
        try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        XCTAssertTrue(setup.manager.watchingForPC)
        XCTAssertTrue(setup.browser.running, "the search runs while the card is up")
        // Drop the unanswered HELLO2s, so only a new attempt's count.
        _ = await Task.detached { [host = setup.host] in host.helloAttempts(within: 0.4) }.value
        return setup
    }

    private func until(_ description: String, seconds: Double, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    private func settle(_ seconds: Double = 1) async throws {
        try await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
    }

    /// The PC proves the pairing, then accepts and streams. As a real PC
    /// does, it gives the pairing back only when it is new: not here.
    private func stream(_ setup: Setup, from pc: FakeUDPHost) async throws {
        let accepted = await Task.detached {
            pc.answerIdentify(token: Self.token) && pc.acceptSession(authToken: Data(repeating: 0, count: 16))
        }.value
        XCTAssertTrue(accepted, "no automatic attempt reached the PC")
        XCTAssertFalse(pc.helloBeforeIdentify, "nothing with the pairing before the PC proved it holds it")
        try await until("handshake", seconds: 15) { setup.manager.hostInfo != nil }
        pc.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming", seconds: 30) { setup.manager.state == .connected }
    }

    /// No answer; the PC app opens and its service shows up; the iPad
    /// connects once, by itself, and streams.
    func testThePCShowingUpConnectsOnceByItself() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        XCTAssertEqual(setup.attempts, 1)
        setup.browser.list([setup.listing])
        // Updates while it waits count as the same appearance.
        setup.browser.list([setup.listing])
        try await stream(setup, from: setup.host)
        XCTAssertEqual(setup.tries, 1)
        XCTAssertEqual(setup.attempts, 2)
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertFalse(setup.browser.running, "streaming ends the watch")
    }

    /// The PC opened just after the attempt's HELLO2s stopped, before the
    /// card: its listing is asked once the card is up.
    func testAPCOpenedJustAfterTheHellosIsNotMissed() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        setup.browser.list([setup.listing])
        try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        _ = await Task.detached { [host = setup.host] in host.helloAttempts(within: 0.2) }.value
        try await stream(setup, from: setup.host)
        XCTAssertEqual(setup.tries, 1)
    }

    /// The PC closed without a goodbye, so Bonjour still lists it, the
    /// same as before, when its app opens again. The listing is asked
    /// until the PC answers, with nothing sent that needs the pairing.
    func testAPCStillListedFromBeforeIsAskedUntilItAnswers() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        setup.browser.current = [setup.listing]
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        _ = await Task.detached { [host = setup.host] in host.helloAttempts(within: 0.05) }.value
        let asked = await Task.detached { [host = setup.host] in host.received(within: 6) }.value
        XCTAssertGreaterThan(Set(asked).count, 0)
        XCTAssertFalse(asked.contains(.hello2), "\(asked)")
        XCTAssertGreaterThan(asked.filter { $0 == .identify }.count, 8, "asked more than once")
        XCTAssertEqual(setup.tries, 0)
        try await stream(setup, from: setup.host)
        XCTAssertEqual(setup.tries, 1)
    }

    /// Bonjour has the saved PC at a new port: the try goes there, after the
    /// PC there proves the pairing, and the saved entry moves with it.
    func testAPCBackAtANewPortIsTriedThere() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        let moved = FakeUDPHost()
        setup.browser.list([DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: moved.port)])
        try await stream(setup, from: moved)
        let atOld = await Task.detached { [host = setup.host] in host.helloAttempts(within: 0.3) }.value
        XCTAssertEqual(atOld, 0, "nothing went to the old port")
        XCTAssertEqual(RecentConnectionStore.shared.connections.first?.port, moved.port)
        XCTAssertEqual(try setup.pairings.token(address: PairingStore.address(host: "127.0.0.1", port: moved.port)), Self.token)
    }

    /// This iPad just joined the Wi-Fi: the way to the PC's new address isn't
    /// there for a round or two. The unchanged listing is asked once it is.
    func testAPCAtANewAddressIsAskedOnceThereIsAWayToIt() async throws {
        let setup = try paired(at: "127.0.0.2")
        defer { setup.manager.cancel() }
        let route = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0")
        var lookups = 0
        setup.manager.localRoute = { _, _ in
            lookups += 1
            return lookups > 2 ? route : nil
        }
        setup.browser.current = [setup.listing]
        setup.manager.connect(host: "127.0.0.2", port: setup.host.port)
        try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        try await until("looked for a way", seconds: 5) { lookups > 0 }
        XCTAssertEqual(setup.tries, 0)
        try await stream(setup, from: setup.host)
        XCTAssertGreaterThanOrEqual(lookups, 3)
        XCTAssertEqual(setup.tries, 1)
    }

    /// Without a way, or with one that isn't this iPad's own network, nothing
    /// goes to the new address. The second is settled at the first look.
    func testAPCAtANewAddressIsAskedOnlyOnThisNetwork() async throws {
        let elsewhere = MovedPC.Route(interface: "en0", direct: true, address: "10.0.0.5", netmask: "255.255.255.0")
        for route in [nil, elsewhere] {
            let setup = try paired(at: "127.0.0.2")
            defer { setup.manager.cancel() }
            var lookups = 0
            setup.manager.localRoute = { _, _ in lookups += 1; return route }
            setup.browser.current = [setup.listing]
            setup.manager.connect(host: "127.0.0.2", port: setup.host.port)
            try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
            let received = await Task.detached { [host = setup.host] in host.received(within: 3) }.value
            XCTAssertEqual(received, [])
            XCTAssertEqual(setup.tries, 0)
            if route == nil { XCTAssertGreaterThan(lookups, 2) } else { XCTAssertEqual(lookups, 1) }
        }
    }

    /// The PC is gone from the list by the time there is a way to it.
    func testAPCThatLeftTheListDuringTheLookIsNotAsked() async throws {
        let setup = try paired(at: "127.0.0.2")
        defer { setup.manager.cancel() }
        let route = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0")
        var looking: CheckedContinuation<Void, Never>?
        setup.manager.localRoute = { _, _ in
            await withCheckedContinuation { looking = $0 }
            return route
        }
        setup.browser.current = [setup.listing]
        setup.manager.connect(host: "127.0.0.2", port: setup.host.port)
        try await until("looking for a way", seconds: 15) { looking != nil }
        setup.browser.list([])
        looking?.resume()
        let received = await Task.detached { [host = setup.host] in host.received(within: 1.5) }.value
        XCTAssertEqual(received, [])
        XCTAssertEqual(setup.tries, 0)
    }

    /// Another PC sits at the saved address and never answers; Bonjour has
    /// the saved PC at a new port too, and that listing sorts after it. Both
    /// are asked in turn, so the PC streams from its new port.
    func testASilentListingDoesNotKeepThePCFromBeingAsked() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        let moved = FakeUDPHost()
        let stale = DiscoveredHost(name: "EternalMonitor (Another PC)", address: "127.0.0.1", port: setup.host.port)
        let pc = DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: moved.port)
        setup.browser.list([stale, pc])
        try await stream(setup, from: moved)
        let atStale = await Task.detached { [host = setup.host] in host.received(within: 0.3) }.value
        XCTAssertFalse(atStale.contains(.hello2), "\(atStale)")
        XCTAssertEqual(setup.tries, 1)
    }

    /// Another PC took the saved address, with pairing off: it can't prove
    /// the pairing, so nothing is sent to it. A session that gets past that
    /// from a PC with another name, or that gives another pairing back, is
    /// dropped before a picture, and the saved pairing stays.
    func testADifferentPCAtTheSavedAddressGetsNoAutomaticSession() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        let other = DiscoveredHost(name: "EternalMonitor (Other PC)", address: "127.0.0.1", port: setup.host.port)
        setup.browser.list([other])
        let types = await Task.detached { [host = setup.host] in host.received(within: 4) }.value
        XCTAssertTrue(types.contains(.identify), "\(types)")
        XCTAssertFalse(types.contains(.hello2), "\(types)")
        XCTAssertEqual(setup.tries, 0)
        XCTAssertEqual(setup.attempts, 1)
        XCTAssertEqual(setup.manager.problem, .noReply(usb: false))

        for (round, (name, pairing)) in [("Other PC", Data(repeating: 0, count: 16)), ("Test PC", Data(1...16))].enumerated() {
            if round > 0 {
                setup.browser.list([])
                setup.browser.list([other])
            }
            let accepted = await Task.detached { [host = setup.host] in
                host.answerIdentify(token: Self.token) && host.acceptSession(hostName: name, authToken: pairing)
            }.value
            XCTAssertTrue(accepted, name)
            try await until("dropped: \(name)", seconds: 15) {
                setup.lines.filter { $0 == "pc_return result=other_pc" }.count == round + 1
            }
            XCTAssertEqual(setup.manager.state, .disconnected, name)
            XCTAssertNil(setup.manager.hostInfo, name)
            XCTAssertEqual(setup.manager.problem, .noReply(usb: false), name)
        }
        XCTAssertEqual(try setup.pairings.token(address: PairingStore.address(host: "127.0.0.1", port: setup.host.port)), Self.token)
        XCTAssertFalse(setup.lines.contains { $0.hasPrefix("Connected to") })
    }

    /// The automatic try gets no answer either: the card comes back and
    /// waits for the PC to show up again. The same listing never brings
    /// another try.
    func testOneTryPerAppearance() async throws {
        let setup = try await noReply(named: false)
        defer { setup.manager.cancel() }
        let listing = DiscoveredHost(name: "EternalMonitor (Unknown)", address: "127.0.0.1", port: setup.host.port)
        setup.browser.list([listing])
        let proved = await Task.detached { [host = setup.host] in host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(proved)
        try await until("tried", seconds: 5) { setup.attempts == 2 }
        try await until("didn't answer again", seconds: 15) {
            setup.manager.state == .disconnected && setup.manager.problem == .noReply(usb: false)
        }
        XCTAssertTrue(setup.manager.watchingForPC, "still waiting for the PC")
        // The same listing isn't asked again.
        setup.browser.list([listing])
        let after = await Task.detached { [host = setup.host] in host.received(within: 2) }.value
        XCTAssertFalse(after.contains(.identify), "\(after)")
        XCTAssertEqual(setup.tries, 1)
        XCTAssertEqual(setup.attempts, 2)
        // It leaves and comes back: one more try.
        setup.browser.list([])
        setup.browser.list([listing])
        let again = await Task.detached { [host = setup.host] in host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(again)
        try await until("tried again", seconds: 5) { setup.tries == 2 }
    }

    func testNoTryAfterTheCardIsDismissed() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.manager.problem = nil
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertFalse(setup.browser.running)
        setup.browser.list([setup.listing])
        let asked = await Task.detached { [host = setup.host] in host.received(within: 1.5) }.value
        XCTAssertEqual(asked, [])
        XCTAssertEqual(setup.tries, 0)
    }

    func testNoTryAfterTheTimeLimit() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.clock = setup.clock.addingTimeInterval(ConnectionManager.Timing().pcReturnLimitSeconds)
        setup.browser.list([setup.listing])
        try await settle()
        XCTAssertEqual(setup.tries, 0)
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertFalse(setup.browser.running)
        XCTAssertTrue(setup.lines.contains("pc_return result=expired"))
    }

    /// The time limit passes during the watch's own try: no second watch.
    func testTheTimeLimitHoldsDuringATry() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        setup.manager.timing.pcReturnLimitSeconds = 3
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        _ = await Task.detached { [host = setup.host] in host.helloAttempts(within: 0.4) }.value
        setup.browser.list([setup.listing])
        let proved = await Task.detached { [host = setup.host] in host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(proved)
        try await until("its try", seconds: 15) { setup.tries == 1 && setup.manager.state == .connecting }
        try await until("expired", seconds: 15) { setup.lines.contains("pc_return result=expired") }
        XCTAssertEqual(setup.manager.state, .connecting, "the limit passed during the try")
        try await until("didn't answer again", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertFalse(setup.browser.running)
    }

    /// Nothing starts in the background. Back in the foreground, a PC that
    /// showed up meanwhile gets its try.
    func testNoTryInTheBackground() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.manager.handleAppBackgrounded()
        XCTAssertFalse(setup.browser.running, "no search in the background")
        setup.browser.current = [setup.listing]
        let asked = await Task.detached { [host = setup.host] in host.received(within: 1.5) }.value
        XCTAssertEqual(asked, [], "nothing asked in the background")
        setup.manager.handleAppForegrounded()
        XCTAssertTrue(setup.browser.running)
        let proved = await Task.detached { [host = setup.host] in host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(proved)
        try await until("tried on return", seconds: 5) { setup.tries == 1 }
    }

    /// The PC wasn't listed: the no-reply's line says so, as does the line
    /// when the watch ends, each with the route to the address tried.
    func testAStaleRouteCannotChangeTheNextTimeoutHint() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        setup.browser.current = [setup.listing]
        var pending: CheckedContinuation<MovedPC.Path?, Never>?
        setup.manager.logPath = { _, _ in
            guard setup.manager.problem == .noReply(usb: false), pending == nil else { return nil }
            return await withCheckedContinuation { pending = $0 }
        }
        defer { setup.manager.logPath = { _, _ in nil } }
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        try await until("timeout route", seconds: 12) { pending != nil }
        setup.manager.problem = nil
        setup.manager.problem = .noReply(usb: false)
        let route = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.7", netmask: "255.0.0.0")
        pending?.resume(returning: .init(kind: "wifi", route: route))
        try await until("old timeout logged", seconds: 5) { !setup.facts("timeout").isEmpty }
        XCTAssertNil(setup.manager.connectionHelp)
        XCTAssertNil(setup.manager.feedbackContext.help)
    }

    func testTheNoReplyRecordsThatThePCWasNotListed() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        try await until("timeout facts", seconds: 5) { !setup.facts("timeout").isEmpty }
        XCTAssertEqual(setup.facts("timeout"),
                       ["no_reply_facts when=timeout listed=no listed_at_tried=- same_subnet=yes path=wifi"])
        XCTAssertEqual(setup.facts("watch_end"), [])
        setup.browser.list([setup.listing])
        setup.manager.problem = nil
        try await until("watch end facts", seconds: 5) { !setup.facts("watch_end").isEmpty }
        XCTAssertEqual(setup.facts("watch_end"),
                       ["no_reply_facts when=watch_end listed=yes listed_at_tried=yes same_subnet=yes path=wifi"])
    }

    func testTheNoReplyRecordsAListingAtTheAddressTried() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        setup.browser.current = [setup.listing]
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        try await until("timeout facts", seconds: 15) { !setup.facts("timeout").isEmpty }
        XCTAssertEqual(setup.facts("timeout"),
                       ["no_reply_facts when=timeout listed=yes listed_at_tried=yes same_subnet=yes path=wifi"])
        XCTAssertEqual(setup.manager.connectionHelp, .visible)
        XCTAssertEqual(setup.manager.feedbackContext.help, .visible)
        XCTAssertEqual(setup.manager.feedbackContext.attempts, 1)
    }

    func testNoReplyKeepsDiagnosticsWithoutConnectingWhenReconnectIsOff() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        setup.browser.current = [setup.listing]
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        try await until("timeout facts", seconds: 15) { !setup.facts("timeout").isEmpty }
        XCTAssertEqual(setup.manager.connectionHelp, .visible)
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertFalse(setup.browser.running)
        XCTAssertEqual(setup.attempts, 1)
        XCTAssertFalse(setup.lines.contains("pc_return result=watching"))
    }

    func testTurningOffReconnectCancelsNoReplySearchRetry() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.browser.fail(.couldNotSearch)
        let starts = setup.browser.starts
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        XCTAssertFalse(setup.manager.watchingForPC)
        setup.browser.current = [setup.listing]
        try await settle(0.8)
        XCTAssertFalse(setup.browser.running)
        XCTAssertEqual(setup.browser.starts, starts)
        XCTAssertEqual(setup.manager.problem, .noReply(usb: false))
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        XCTAssertTrue(setup.manager.watchingForPC)
        try await stream(setup, from: setup.host)
        XCTAssertEqual(setup.tries, 1)
    }

    func testTurningOffReconnectStopsATryUnderWay() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.browser.list([setup.listing])
        let proved = await Task.detached { [host = setup.host] in host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(proved)
        try await until("its try", seconds: 15) { setup.tries == 1 && setup.manager.state == .connecting }
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        XCTAssertEqual(setup.manager.state, .disconnected)
        XCTAssertEqual(setup.manager.problem, .noReply(usb: false))
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertFalse(setup.browser.running)
    }

    /// The QR scanner is open: the watched PC doesn't take over meanwhile.
    func testNoTryWhileAnotherPCIsBeingPicked() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.manager.choosingPC = true
        setup.browser.list([setup.listing])
        let asked = await Task.detached { [host = setup.host] in host.received(within: 1.5) }.value
        XCTAssertEqual(asked, [], "the PC is not even asked")
        XCTAssertEqual(setup.tries, 0)
        XCTAssertEqual(setup.manager.state, .disconnected)
        setup.manager.choosingPC = false
        try await stream(setup, from: setup.host)
        XCTAssertEqual(setup.tries, 1)
    }

    /// A stream that starts with the scanner open takes the screen away.
    /// The next card watches again.
    func testAStreamEndsPicking() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.manager.choosingPC = true
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        let accepted = await Task.detached { [host = setup.host] in
            host.acceptSession(authToken: Data(repeating: 0, count: 16))
        }.value
        XCTAssertTrue(accepted)
        try await until("handshake", seconds: 15) { setup.manager.hostInfo != nil }
        setup.host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming", seconds: 30) { setup.manager.state == .connected }
        XCTAssertFalse(setup.manager.choosingPC)
    }

    /// The watch's try got no reply and moved to where Bonjour has the PC:
    /// turning reconnect off stops it there too.
    func testTurningOffReconnectStopsATryThatMoved() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        let moved = FakeUDPHost()
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "127.0.0.1", port: setup.host.port, lastUsed: .now, isUSB: false,
                             name: "Test PC", found: true),
        ]
        let found = pc(port: moved.port)
        setup.manager.findPCs = { _ in [found] }
        setup.browser.list([setup.listing])
        let proved = await Task.detached { [host = setup.host] in host.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(proved)
        let provedThere = await Task.detached { moved.answerIdentify(token: Self.token) }.value
        XCTAssertTrue(provedThere)
        try await until("moved", seconds: 15) { setup.attempts == 3 && setup.manager.state == .connecting }
        XCTAssertEqual(setup.tries, 1)
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        XCTAssertEqual(setup.manager.state, .disconnected)
        XCTAssertFalse(setup.browser.running)
    }

    func testReconnectTurnedBackOnDuringAnAttemptStillWatches() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        XCTAssertFalse(setup.browser.running, "off, nothing is looked for")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        XCTAssertTrue(setup.manager.watchingForPC)
        _ = await Task.detached { [host = setup.host] in host.helloAttempts(within: 0.4) }.value
        setup.browser.list([setup.listing])
        try await stream(setup, from: setup.host)
        XCTAssertEqual(setup.tries, 1)
    }

    func testNoReplyChecksTheSettingBeforeAskingForProof() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        // The new setting is saved before SwiftUI delivers onChange.
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        setup.browser.list([setup.listing])
        let packets = await Task.detached { [host = setup.host] in host.received(within: 1) }.value
        XCTAssertEqual(packets, [])
        XCTAssertEqual(setup.tries, 0)
    }

    func testOfflinePairedPCReturnsOnlyAfterProofAndOnlyWhileCardIsVisible() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        let defaults = UserDefaults.standard
        let previous = defaults.object(forKey: "autoReconnect")
        defer { defaults.set(previous, forKey: "autoReconnect") }
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        setup.manager.disconnect(.noNetwork)
        defaults.set(false, forKey: "autoReconnect")
        setup.manager.problem = .wifiOff
        XCTAssertFalse(setup.manager.watchingForPC)
        defaults.set(true, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        XCTAssertEqual(setup.manager.connectionHelp, .offline)
        XCTAssertTrue(setup.manager.watchingForPC)
        setup.browser.fail(.couldNotSearch)
        defaults.set(false, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        let starts = setup.browser.starts
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertEqual(setup.manager.connectionHelp, .offline)
        try await settle(0.8)
        XCTAssertFalse(setup.browser.running)
        XCTAssertEqual(setup.browser.starts, starts)
        defaults.set(true, forKey: "autoReconnect")
        setup.manager.automaticReconnectChanged()
        XCTAssertTrue(setup.manager.watchingForPC)
        setup.manager.problem = nil
        XCTAssertFalse(setup.manager.watchingForPC)
        setup.manager.problem = .wifiOff
        // The first attempt may have sent its HELLO2 before it was ended.
        _ = await Task.detached { [host = setup.host] in host.helloAttempts(within: 0.4) }.value
        setup.browser.list([setup.listing])
        try await stream(setup, from: setup.host)
        XCTAssertNil(setup.manager.connectionHelp)
        XCTAssertFalse(setup.manager.watchingForPC)
    }

    func testOfflineDiscoveryRetriesTransientFailureButNotDeniedPermission() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        let defaults = UserDefaults.standard
        let old = defaults.object(forKey: "autoReconnect")
        defer { defaults.set(old, forKey: "autoReconnect") }
        defaults.set(true, forKey: "autoReconnect")
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        setup.manager.disconnect(.noNetwork)
        setup.manager.problem = .wifiOff
        let starts = setup.browser.starts
        setup.browser.fail(.couldNotSearch)
        XCTAssertFalse(setup.browser.running)
        try await until("restart discovery", seconds: 3) { setup.browser.starts > starts }
        XCTAssertTrue(setup.manager.watchingForPC)
        XCTAssertEqual(setup.browser.starts, starts + 1)
        setup.browser.fail(.localNetworkOff)
        XCTAssertFalse(setup.manager.watchingForPC)
        try await settle(0.8)
        XCTAssertFalse(setup.browser.running)
        XCTAssertEqual(setup.browser.starts, starts + 1)
    }

    func testInvalidScannedCodeReplacesTimeoutAndCancelsDiscoveryRetry() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        let starts = setup.browser.starts
        setup.browser.fail(.couldNotSearch)
        setup.manager.reportQRFailure(.wrongScheme)
        XCTAssertNil(setup.manager.problem)
        XCTAssertNil(setup.manager.connectionHelp)
        XCTAssertTrue(setup.manager.connectionError?.contains("isn't from EternalMonitor") == true)
        XCTAssertFalse(setup.manager.watchingForPC)
        setup.manager.reportQRFailure(.missingOrInvalidPort)
        XCTAssertTrue(setup.manager.connectionError?.contains("couldn't be read") == true)
        try await settle(0.8)
        XCTAssertEqual(setup.browser.starts, starts)
        XCTAssertFalse(setup.browser.running)
    }

    /// The code is another computer's, so nothing goes to the one tried
    /// before: the ways on are the camera and the address.
    func testAFailedScanLeadsToTheCameraOrTheAddress() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        for error in [PairingCode.ParseError.wrongScheme, .thisApp, .missingHost, .missingOrInvalidPort, .invalidToken] {
            setup.manager.reportQRFailure(error)
            let message = try XCTUnwrap(setup.manager.connectionError)
            let trouble = Trouble(message: message, scanFailed: setup.manager.scanFailed)
            XCTAssertEqual(trouble.detail.text, message)
            XCTAssertEqual(trouble.action, .scan, "\(error)")
            XCTAssertEqual(trouble.otherwise, .editAddress, "\(error)")
        }
        let received = await Task.detached { [host = setup.host] in host.received(within: 1) }.value
        XCTAssertEqual(received, [])
        XCTAssertEqual(setup.attempts, 1)
        // What ends a connection later is tried again as ever.
        setup.manager.connectionError = "Something else"
        XCTAssertFalse(setup.manager.scanFailed)
        XCTAssertEqual(Trouble(message: "Something else").action, .retry)
        setup.manager.connectionError = nil
        XCTAssertFalse(setup.manager.scanFailed)
    }

    func testDismissingACardInvalidatesItsSlowRouteLookup() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        let path = setup.manager.logPath
        setup.manager.logPath = { host, port in
            try? await Task.sleep(for: .milliseconds(300))
            return await path(host, port)
        }
        setup.browser.current = [setup.listing]
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        try await until("timeout", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        setup.manager.problem = .localNetworkBlocked
        try await until("timeout facts", seconds: 5) { !setup.facts("timeout").isEmpty }
        XCTAssertEqual(setup.manager.connectionHelp, .localNetwork)
    }

    func testTheNoReplyRecordsAListingAtAnotherAddress() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        // Not a home address here, so nothing is sent there.
        setup.manager.homeAddress = { $0 == "127.0.0.1" }
        setup.browser.current = [DiscoveredHost(name: "EternalMonitor (Test PC)", address: "192.0.2.40", port: setup.host.port)]
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        try await until("timeout facts", seconds: 15) { !setup.facts("timeout").isEmpty }
        XCTAssertEqual(setup.facts("timeout"),
                       ["no_reply_facts when=timeout listed=yes listed_at_tried=no same_subnet=yes path=wifi"])
    }

    /// Bonjour couldn't search (Local Network off): whether the PC is
    /// listed isn't known. The path there is asked for the address tried.
    func testTheNoReplyRecordsAFailedSearchAsUnknown() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        final class Asked { var hosts: [String] = [] }
        let asked = Asked()
        setup.manager.logPath = { host, _ in
            asked.hosts.append(host)
            return MovedPC.Path(kind: "wifi", route: MovedPC.Route(interface: "en0", direct: true, address: "192.0.2.23",
                                                                   netmask: "255.255.255.0"))
        }
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        setup.browser.fail()
        try await until("timeout facts", seconds: 15) { !setup.facts("timeout").isEmpty }
        XCTAssertEqual(setup.facts("timeout"),
                       ["no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=no path=wifi"])
        XCTAssertEqual(asked.hosts, ["127.0.0.1"])
    }

    /// An unpaired PC can't prove it is the same one: it isn't watched for.
    func testAnUnpairedPCIsNotWatchedFor() async throws {
        let setup = try paired()
        defer { setup.manager.cancel() }
        try setup.pairings.forgetAll()
        setup.manager.connect(host: "127.0.0.1", port: setup.host.port)
        XCTAssertEqual(setup.browser.starts, 0)
        try await until("didn't answer", seconds: 15) { setup.manager.problem == .noReply(usb: false) }
        XCTAssertFalse(setup.manager.watchingForPC)
        XCTAssertEqual(setup.browser.starts, 0)
        try await until("timeout facts", seconds: 5) { !setup.facts("timeout").isEmpty }
        XCTAssertEqual(setup.facts("timeout"),
                       ["no_reply_facts when=timeout listed=unknown listed_at_tried=- same_subnet=yes path=wifi"])
    }

    func testPickingAnotherPCEndsTheWatch() async throws {
        let setup = try await noReply()
        let other = FakeUDPHost()
        setup.manager.connect(host: "127.0.0.1", port: other.port)
        defer { setup.manager.cancel() }
        XCTAssertFalse(setup.browser.running)
        setup.browser.list([setup.listing])
        try await settle()
        XCTAssertEqual(setup.tries, 0)
    }

    /// A PC that turns the automatic try down (busy here) ends the watch:
    /// it never loops.
    func testARefusalEndsTheWatch() async throws {
        let setup = try await noReply()
        defer { setup.manager.cancel() }
        setup.browser.list([setup.listing])
        let refused = await Task.detached { [host = setup.host] in
            host.answerIdentify(token: Self.token) && host.acceptSession(status: .busy)
        }.value
        XCTAssertTrue(refused)
        try await until("busy", seconds: 15) { setup.manager.problem == .pcBusy }
        XCTAssertFalse(setup.browser.running)
        setup.browser.list([])
        setup.browser.list([setup.listing])
        try await settle()
        XCTAssertEqual(setup.tries, 1)
    }
}

/// Pairings kept in memory.
private final class MemoryPairingStorage: PairingStorage {
    var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

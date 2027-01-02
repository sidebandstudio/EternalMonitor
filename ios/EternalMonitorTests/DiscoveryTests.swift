import Darwin
import XCTest
@testable import EternalMonitor

/// A PC is only offered once it has an address the host's IPv4 listener
/// answers on, and saved PCs stay visible next to what discovery finds.
@MainActor
final class DiscoveryTests: XCTestCase {
    private func ipv4(_ text: String) -> Data {
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        inet_pton(AF_INET, text, &addr.sin_addr)
        return withUnsafeBytes(of: &addr) { Data($0) }
    }

    private func ipv6(_ text: String) -> Data {
        var addr = sockaddr_in6()
        addr.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
        addr.sin6_family = sa_family_t(AF_INET6)
        inet_pton(AF_INET6, text, &addr.sin6_addr)
        return withUnsafeBytes(of: &addr) { Data($0) }
    }

    func testLinkLocalIPv6AloneIsNotOfferedAsAnAddress() {
        // The case seen on the reference PC: Bonjour answered with only an
        // unscoped fe80:: address first.
        let host = DiscoveredHost.resolved(name: "EternalMonitor (STUDIO)", port: 9876,
            addresses: [ipv6("fe80::b38d:6347:a022:8ec5")])
        XCTAssertNil(host.address)
        XCTAssertTrue(host.finding)
        XCTAssertEqual(host.pcName, "STUDIO")

        let global = DiscoveredHost.resolved(name: "PC", port: 9876, addresses: [ipv6("2001:db8::20")])
        XCTAssertNil(global.address, "the host listens on IPv4 only")
    }

    func testIPv4IsPreferredWhateverOrderBonjourAnswers() {
        let host = DiscoveredHost.resolved(name: "PC", port: 9876,
            addresses: [ipv6("fe80::1"), ipv4("192.168.1.20"), ipv6("2001:db8::20")])
        XCTAssertEqual(host.address, "192.168.1.20")
        XCTAssertFalse(host.finding)
        XCTAssertEqual(DiscoveredHost.resolved(name: "PC", port: 0, addresses: [ipv4("10.0.0.5")]).port, 9876)
    }

    func testEveryAddressOfOneServiceCanBringThePCBack() {
        let host = DiscoveredHost.resolved(name: "EternalMonitor (Studio)", port: 9876,
            addresses: [ipv4("192.168.1.20"), ipv4("192.168.1.20"), ipv4("192.168.1.21")])
        var watch = PCReturn(name: "Studio", host: "192.168.1.20", port: 9876)
        _ = watch.heard([host])
        XCTAssertEqual(watch.candidates.compactMap(\.address).sorted(), ["192.168.1.20", "192.168.1.21"])
        XCTAssertTrue(watch.isListed(host: "192.168.1.21", port: 9876))
    }

    func testBonjourSkipsLoopbackAndKeepsLookingForThePC() {
        let unusable = [Data([1, 2]), ipv4("127.0.0.1"), ipv4("127.2.3.4"), ipv4("0.0.0.0")]
        let pending = DiscoveredHost.resolved(name: "PC", port: 9876, addresses: unusable)
        XCTAssertNil(pending.address)
        XCTAssertTrue(pending.finding)
        let resolved = DiscoveredHost.resolved(name: "PC", port: 9988, addresses: unusable + [ipv4("10.0.0.7")])
        XCTAssertEqual(resolved.address, "10.0.0.7")
        XCTAssertEqual(resolved.port, 9988)
        XCTAssertFalse(resolved.finding)
        XCTAssertEqual(NetworkScanner.ipv4Addresses(hostName: "127.0.0.1"), [])
        XCTAssertEqual(NetworkScanner.ipv4Addresses(hostName: "192.0.2.4"), ["192.0.2.4"])
    }

    func testDiscoveryPrefersTheLocalAdapterUsingItsRealMask() {
        let wifi = NetworkScanner.Subnet(address: "192.168.39.5", mask: "255.255.240.0")
        let wired = NetworkScanner.Subnet(address: "10.0.0.102", mask: "255.255.255.224")
        let vpn = ipv4("100.64.0.36")
        let docker = ipv4("172.17.0.1")
        let other = ipv4("10.0.0.10")
        func address(_ answers: [Data]) -> String? {
            DiscoveredHost.resolved(name: "PC", port: 9876, addresses: answers, networks: [wifi, wired]).address
        }
        // A /20 can reach another third octet. A /27 cannot reach all
        // addresses with the same first three octets.
        XCTAssertEqual(address([vpn, docker, other, ipv4("192.168.40.90")]), "192.168.40.90")
        XCTAssertEqual(address([other, vpn, ipv4("10.0.0.100")]), "10.0.0.100")
        // Keep Bonjour's order for two equally good answers or no local match.
        XCTAssertEqual(address([ipv4("10.0.0.117"), ipv4("192.168.40.90")]), "10.0.0.117")
        XCTAssertEqual(address([vpn, docker]), "100.64.0.36")
        XCTAssertEqual(address([vpn]), "100.64.0.36")
        XCTAssertNil(address([ipv4("224.0.0.251"), ipv4("255.255.255.255"), ipv4("0.1.2.3")]))
    }

    func testIPv6FirstLookupKeepsEveryAddressForTheSavedComputer() async throws {
        let suite = "DiscoveryTests-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let scanner = NetworkScanner(computers: ComputerNames(defaults: defaults))
        scanner.networks = { [.init(address: "192.168.1.17", mask: "255.255.255.240")] }
        scanner.resolveIPv4 = { _ in ["10.0.0.8", "10.0.0.8", "192.168.1.20", "10.0.0.8"] }
        let service = DiscoveredHost(name: "EternalMonitor (Studio)", address: nil, port: 9876,
                                     finding: true, version: "0.4.1", givenName: "Desk")
        scanner.merge(service)
        scanner.lookUpIPv4(hostName: "studio.local.", service: service)
        let deadline = Date().addingTimeInterval(10)
        while scanner.hosts.first?.address == nil, Date() < deadline { try await Task.sleep(for: .milliseconds(10)) }

        let host = try XCTUnwrap(scanner.hosts.first)
        XCTAssertFalse(host.finding)
        XCTAssertEqual(host.address, "192.168.1.20")
        XCTAssertEqual(host.alternatives, ["10.0.0.8"])
        XCTAssertEqual(host.version, service.version)
        XCTAssertEqual(host.givenName, service.givenName)
        var watch = PCReturn(name: "Studio", host: "192.168.1.20", port: 9876)
        XCTAssertTrue(watch.heard(scanner.claims))
        XCTAssertTrue(watch.isListed(host: "192.168.1.20", port: 9876))
        XCTAssertTrue(watch.isListed(host: "10.0.0.8", port: 9876))
        XCTAssertEqual(watch.candidates.count, 2)
    }

    func testDifferentPortsAtOneAddressRemainAvailableDuringLookup() {
        let scanner = NetworkScanner()
        let name = MovedPC.serviceName(pcName: "Studio")
        let saved = DiscoveredHost(name: name, address: "192.168.1.20", port: 9888)
        scanner.merge(saved)
        scanner.merge(DiscoveredHost(name: "Another app", address: "192.168.1.20", port: 9876))
        let moved = MovedPC.newAddresses(pcName: "Studio", host: "192.168.1.20", port: 9876, found: scanner.claims)
        XCTAssertEqual(moved.map { PairingStore.address(host: $0.host, port: $0.port) }, ["192.168.1.20:9888"])
        XCTAssertEqual(scanner.hosts.count, 2)
        scanner.merge(DiscoveredHost(name: name, address: "192.168.1.21", port: 9899))
        XCTAssertEqual(scanner.hosts.count, 2)
        XCTAssertFalse(scanner.hosts.contains(saved))
    }

    func testAPCStillBeingFoundNeverReplacesOneWithAnAddress() {
        let scanner = NetworkScanner()
        scanner.merge(DiscoveredHost.resolved(name: "PC", port: 9876, addresses: [ipv6("fe80::1")]))
        XCTAssertEqual(scanner.hosts.map(\.address), [nil])
        scanner.merge(DiscoveredHost(name: "PC", address: "192.168.1.20", port: 9876))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.20"])
        // A later IPv6-only answer for the same PC keeps the IPv4 entry.
        scanner.merge(DiscoveredHost.resolved(name: "PC", port: 9876, addresses: [ipv6("fe80::1")]))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.20"])
    }

    func testAPCIsShownByItsOwnName() {
        func name(_ service: String) -> String { DiscoveredHost(name: service, address: nil, port: 9876).pcName }
        XCTAssertEqual(name("EternalMonitor (STUDIO)"), "STUDIO")
        XCTAssertEqual(name("EternalMonitor (Desk (old))"), "Desk (old)")
        XCTAssertEqual(name("EternalMonitor (STUDIO) (2)"), "STUDIO (2)")
        XCTAssertEqual(name("Living room"), "Living room")
    }

    /// A slow IPv4 lookup can't bring back a PC that left the network, or
    /// replace the address a newer scan found.
    func testALateIPv4LookupCannotBringBackOrOverwriteAPC() async throws {
        let lookup = HeldLookup()
        let scanner = NetworkScanner()
        scanner.resolveIPv4 = { lookup.resolve($0) }
        // A lookup still wanted gives its PC the address.
        let other = DiscoveredHost.resolved(name: "Other", port: 9876, addresses: [ipv6("fe80::2")])
        scanner.merge(other)
        scanner.lookUpIPv4(hostName: "other.local.", service: other)
        lookup.answer("192.168.1.30")
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.30"])

        // The PC leaves the network while its lookup runs.
        let found = DiscoveredHost.resolved(name: "PC", port: 9876, addresses: [ipv6("fe80::1")])
        scanner.merge(found)
        scanner.lookUpIPv4(hostName: "studio.local.", service: found)
        scanner.netServiceBrowser(NetServiceBrowser(),
            didRemove: NetService(domain: "local.", type: "_eternaldisplay._udp.", name: "PC"), moreComing: false)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(scanner.hosts.map(\.name), ["Other"])
        lookup.answer("192.168.1.20")
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(scanner.hosts.map(\.name), ["Other"], "a PC that left must not come back")

        // A new scan finds the PC at a newer address before an older lookup answers.
        scanner.merge(found)
        scanner.lookUpIPv4(hostName: "studio.local.", service: found)
        scanner.startScan()
        scanner.merge(DiscoveredHost(name: "PC", address: "192.168.1.21", port: 9876))
        // Stop the real Bonjour browse before the run loop can deliver
        // anything from it: a PC running EternalMonitor on this network
        // would otherwise join the list. The old lookup still belongs to
        // the previous scan.
        scanner.stopScan()
        lookup.answer("192.168.1.20")
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.21"])
    }

    /// Bonjour can answer a resolve after its PC left or a new scan began.
    /// That answer can't list the PC again or start a lookup for it.
    func testALateResolveCannotBringBackAPC() async throws {
        let lookups = CountedLookup()
        let scanner = NetworkScanner()
        scanner.resolveIPv4 = { lookups.resolve($0) }
        let service = HeldService(name: "PC", hostName: "studio.local.")
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: service, moreComing: false)
        try await Task.sleep(for: .milliseconds(100))

        // The browser reports the removal with its own NetService object.
        scanner.netServiceBrowser(NetServiceBrowser(),
            didRemove: NetService(domain: "local.", type: "_eternaldisplay._udp.", name: "PC"), moreComing: false)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(service.stopped, "removing a PC stops its resolve")
        XCTAssertNil(service.delegate)
        service.addresses = [ipv6("fe80::1")]
        scanner.netServiceDidResolveAddress(service)
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(scanner.hosts.map(\.name), [], "a PC that left must not come back")
        XCTAssertEqual(lookups.count, 0)

        // A resolve started by the previous scan doesn't count in a new one.
        let earlier = HeldService(name: "PC", hostName: "studio.local.")
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: earlier, moreComing: false)
        try await Task.sleep(for: .milliseconds(100))
        scanner.startScan()
        defer { scanner.stopScan() }
        earlier.addresses = [ipv4("192.168.1.20")]
        scanner.netServiceDidResolveAddress(earlier)
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertFalse(scanner.hosts.contains { $0.name == "PC" })
    }

    /// Sol's sequence: a lookup starts, Bonjour then answers with IPv4
    /// directly, and the lookup's older answer arrives last.
    func testADirectIPv4AnswerBeatsAnOlderLookup() async throws {
        let lookup = HeldLookup()
        let scanner = NetworkScanner()
        scanner.resolveIPv4 = { lookup.resolve($0) }
        let service = HeldService(name: "PC", hostName: "studio.local.")
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: service, moreComing: false)
        try await Task.sleep(for: .milliseconds(100))
        service.addresses = [ipv6("fe80::1")]
        scanner.netServiceDidResolveAddress(service)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(scanner.hosts.map(\.address), [nil])

        service.addresses = [ipv6("fe80::1"), ipv4("192.168.1.21")]
        scanner.netServiceDidResolveAddress(service)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.21"])
        lookup.answer("192.168.1.20")
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.21"], "a tap must reach the current address")
    }

    /// Only a Local Network denial sends the user to Settings. Any other
    /// Bonjour failure keeps Search again.
    func testOnlyALocalNetworkDenialSendsYouToSettings() async throws {
        func problem(_ code: Int) -> NetworkScanner.SearchProblem {
            NetworkScanner.SearchProblem(errorDict: [NetService.errorCode: NSNumber(value: code), NetService.errorDomain: 10])
        }
        // kDNSServiceErr_PolicyDenied and kDNSServiceErr_NoAuth.
        XCTAssertEqual(problem(-65570), .localNetworkOff)
        XCTAssertEqual(problem(-65555), .localNetworkOff)
        // Unknown, busy, bad argument, missing Info.plist entries, no daemon, no router.
        for code in [-72000, -72003, -72004, -72008, -65563, -65566] {
            XCTAssertEqual(problem(code), .couldNotSearch, "\(code)")
        }
        XCTAssertEqual(NetworkScanner.SearchProblem(errorDict: [:]), .couldNotSearch)

        let scanner = NetworkScanner()
        scanner.netServiceBrowser(NetServiceBrowser(), didNotSearch: [NetService.errorCode: -72000, NetService.errorDomain: 10])
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(scanner.searchProblem, .couldNotSearch)
        scanner.netServiceBrowser(NetServiceBrowser(), didNotSearch: [NetService.errorCode: -65570, NetService.errorDomain: 10])
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(scanner.searchProblem, .localNetworkOff)

    }

    func testSavedPCsStayVisibleUnlessDiscoveryListsTheSameOne() {
        let saved = [
            RecentConnection(host: "192.168.1.20", port: 9876, lastUsed: .now, isUSB: false),
            RecentConnection(host: "100.80.149.7", port: 9876, lastUsed: .now, isUSB: false),
            RecentConnection(host: "Studio PC", port: 9877, lastUsed: .now, isUSB: true),
        ]
        // Someone else's PC on a shared network hides nothing.
        let neighbour = [DiscoveredHost(name: "EternalMonitor (NEIGHBOUR)", address: "192.168.1.44", port: 9876)]
        XCTAssertEqual(RecentConnection.unlisted(saved, discovered: neighbour).map(\.host),
            ["192.168.1.20", "100.80.149.7", "Studio PC"])
        // The user's own PC found again is listed once, under Found.
        let mine = neighbour + [DiscoveredHost(name: "EternalMonitor (STUDIO)", address: "192.168.1.20", port: 9876)]
        XCTAssertEqual(RecentConnection.unlisted(saved, discovered: mine).map(\.host), ["100.80.149.7", "Studio PC"])
        // Same address on another port is a different entry.
        let otherPort = [DiscoveredHost(name: "PC", address: "192.168.1.20", port: 9900)]
        XCTAssertEqual(RecentConnection.unlisted(saved, discovered: otherPort).count, 3)
        // A PC still being found matches nothing.
        let finding = [DiscoveredHost(name: "PC", address: nil, port: 9876, finding: true)]
        XCTAssertEqual(RecentConnection.unlisted(saved, discovered: finding).count, 3)
    }
}

/// A host-name lookup that answers when the test says so, as a slow
/// multicast DNS reply would. One lookup runs at a time.
private final class HeldLookup: @unchecked Sendable {
    private let answered = DispatchSemaphore(value: 0)
    private var addresses: [String] = []

    func resolve(_ hostName: String) -> [String] {
        answered.wait()
        return addresses
    }

    func answer(_ addresses: String...) {
        self.addresses = addresses
        answered.signal()
    }
}

/// A host-name lookup that finds nothing and counts how often it ran.
private final class CountedLookup: @unchecked Sendable {
    private let lock = NSLock()
    private var runs = 0

    var count: Int { lock.withLock { runs } }

    func resolve(_ hostName: String) -> [String] {
        lock.withLock { runs += 1 }
        return []
    }
}

/// A Bonjour service whose resolve answers only when the test calls the
/// delegate method itself.
private final class HeldService: NetService, @unchecked Sendable {
    private let heldHostName: String
    private var heldAddresses: [Data]?
    private(set) var stopped = false

    init(name: String, hostName: String) {
        heldHostName = hostName
        super.init(domain: "local.", type: "_eternaldisplay._udp.", name: name, port: 9876)
    }

    override var addresses: [Data]? {
        get { heldAddresses }
        set { heldAddresses = newValue }
    }
    override var hostName: String? { heldHostName }
    override var port: Int { 9876 }
    override func resolve(withTimeout timeout: TimeInterval) {}
    override func stop() { stopped = true }
}

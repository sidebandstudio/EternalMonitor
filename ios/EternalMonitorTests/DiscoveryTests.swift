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

    func testAPartialBonjourAnswerNeedsBothAnIPv4AddressAndTheAdvertisedPort() async throws {
        let name = MovedPC.serviceName(pcName: "Drawing")
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.resolveIPv4 = { _ in [] }
        scanner.retriesWhenEmpty = false
        defer { scanner.stopScan() }
        let pc = HeldService(name: name, hostName: "drawing.local.")
        let browser = NetServiceBrowser()
        scanner.netServiceBrowser(browser, didFind: pc, moreComing: false)
        try await Task.sleep(for: .milliseconds(100))
        pc.reportedPort = -1
        pc.addresses = [ipv4("192.168.1.32")]
        scanner.readPendingAddresses()
        XCTAssertTrue(scanner.hosts.isEmpty)
        pc.reportedPort = 53722
        pc.addresses = [ipv6("fe80::1"), ipv4("127.0.0.1")]
        scanner.readPendingAddresses()
        XCTAssertTrue(scanner.hosts.isEmpty)
        XCTAssertFalse(pc.stopped)
        pc.addresses = [ipv4("100.64.0.50")]
        scanner.readPendingAddresses()
        XCTAssertTrue(scanner.hosts.isEmpty, "a VPN answered while Wi-Fi was pending")
        XCTAssertFalse(pc.stopped)
        pc.addresses = [ipv4("100.64.0.50"), ipv6("fe80::1"), ipv4("192.168.1.32")]
        // No didResolveAddress callback. The SRV and A records are there.
        scanner.readPendingAddresses()
        XCTAssertFalse(pc.stopped, "listed, and still resolving: the answer is provisional")
        let moved = MovedPC.newAddress(pcName: "Drawing", host: "192.168.1.32", port: 9876, found: scanner.claims)
        XCTAssertEqual(moved?.host, "192.168.1.32")
        XCTAssertEqual(moved?.port, 53722)

        // The lookup only resolves Drawing, but a numbered duplicate
        // must still make an automatic move ambiguous.
        let duplicate = HeldService(name: name + " (2)", hostName: "other.local.")
        scanner.netServiceBrowser(browser, didFind: duplicate, moreComing: false)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertNil(duplicate.delegate)
        XCTAssertEqual(scanner.claims.count, 2)
        XCTAssertNil(MovedPC.newAddress(pcName: "Drawing", host: "192.168.1.32", port: 9876, found: scanner.claims))
    }

    func testSavedPCWithNoBrowseRecordNeedsAFreshReplyToCount() {
        let name = MovedPC.serviceName(pcName: "Drawing")
        let pc = HeldService(name: name, hostName: "drawing.local.")
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { requested in
            XCTAssertEqual(requested, name)
            return pc
        }
        scanner.resolveIPv4 = { _ in [] }
        scanner.retriesWhenEmpty = false
        scanner.startScan()
        defer { scanner.stopScan() }
        // No run loop turn, so the browser cannot contribute a listing.
        XCTAssertTrue(pc.delegate === scanner)
        scanner.readPendingAddresses()
        XCTAssertTrue(scanner.claims.isEmpty)
        pc.addresses = [ipv4("192.168.1.36")]
        pc.reportedPort = 53216
        scanner.readPendingAddresses()
        XCTAssertTrue(scanner.serviceNames.isEmpty)
        XCTAssertEqual(scanner.claims, [DiscoveredHost(name: name, address: "192.168.1.36", port: 53216)])
    }

    /// A saved PC's first answer can be a cached lease, or a VPN in the home
    /// network's range: it is listed, and the resolve goes on. The address the
    /// same service gives later comes first, and the earlier one stays a
    /// candidate, for the PC's proof alone. The full answer ends the resolve.
    func testAProvisionalAnswerGivesWayToTheSameServicesLaterAddress() async throws {
        let name = MovedPC.serviceName(pcName: "Drawing")
        let pc = HeldService(name: name, hostName: "drawing.local.")
        pc.reportedPort = 53722
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { _ in [] }
        scanner.retriesWhenEmpty = false
        scanner.startScan()
        defer { scanner.stopScan() }
        pc.addresses = [ipv4("192.168.1.32")]
        scanner.readPendingAddresses()
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.32"])
        XCTAssertFalse(pc.stopped)
        pc.addresses = [ipv4("192.168.1.45")]
        scanner.readPendingAddresses()
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.45"])
        XCTAssertEqual(scanner.hosts.first?.alternatives, ["192.168.1.32"])
        XCTAssertFalse(pc.stopped)
        XCTAssertEqual(MovedPC.newAddresses(pcName: "Drawing", host: "192.168.1.20", port: 9876, found: scanner.claims).map { $0.host },
                       ["192.168.1.45", "192.168.1.32"])
        scanner.netServiceDidResolveAddress(pc)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(pc.stopped)
        XCTAssertEqual(scanner.hosts.first?.alternatives, ["192.168.1.32"])
        // Nothing from the finished resolve counts.
        pc.addresses = [ipv4("192.168.1.99")]
        scanner.readPendingAddresses()
        scanner.netServiceDidResolveAddress(pc)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.45"])
    }

    /// A saved PC's service with its host name and port and no IPv4 yet: the
    /// look asks for the name's address at once. Keep checking the SRV
    /// record until it finishes in case the cached address is out of date.
    func testASavedPCsHostNameIsLookedUpWithinTheSearch() async throws {
        let name = MovedPC.serviceName(pcName: "Studio")
        let pc = HeldService(name: name, hostName: "studio.local.")
        pc.reportedPort = 55771
        pc.addresses = [ipv6("fe80::1")]
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { $0 == "studio.local." ? ["192.168.1.42"] : [] }
        scanner.retriesWhenEmpty = false
        let began = ContinuousClock.now
        var elapsed = Duration.zero
        let found = await MovedPC.find(name, seconds: 4, using: scanner, now: { began + elapsed }) { interval in
            elapsed += interval
            guard elapsed == .seconds(1) else { return }
            // The detached IPv4 lookup runs on a real worker. Only advance
            // the search clock after its callback and the stop have arrived.
            let deadline = ContinuousClock.now + .seconds(3)
            while scanner.hosts.first?.address == nil && ContinuousClock.now < deadline {
                await Task.yield()
            }
            XCTAssertEqual(scanner.hosts.first?.address, "192.168.1.42")
            XCTAssertFalse(scanner.hasSettledAddress(name))
            scanner.netServiceDidStop(pc)
            while !scanner.hasSettledAddress(name) && ContinuousClock.now < deadline {
                await Task.yield()
            }
            XCTAssertTrue(scanner.hasSettledAddress(name))
        }
        XCTAssertEqual(found.first { $0.name == name }?.address, "192.168.1.42")
        XCTAssertEqual(found.first { $0.name == name }?.port, 55771)
        XCTAssertEqual(elapsed, .milliseconds(1750), "wait 750 ms after resolution ends, within the search")
        XCTAssertEqual(MovedPC.newAddress(pcName: "Studio", host: "192.168.1.20", port: 9876, found: found)?.host, "192.168.1.42")
    }

    func testAnAdvertisedNameOutsideLocalNeverGoesToTheResolver() async throws {
        let counter = CountedLookup()
        for hostName in ["example.com.", "studio.local.example.", "studio.local", ".local.", "example.com.\0.local."] {
            let pc = HeldService(name: "Studio", hostName: hostName)
            pc.addresses = [ipv6("fe80::1")]
            let scanner = NetworkScanner(resolvingOnly: pc.name)
            scanner.browse = { _ in }
            scanner.serviceNamed = { _ in pc }
            scanner.resolveIPv4 = { counter.resolve($0) }
            scanner.retriesWhenEmpty = false
            scanner.startScan()
            scanner.readPendingAddresses()
            scanner.netServiceDidResolveAddress(pc)
            try await Task.sleep(for: .milliseconds(100))
            scanner.stopScan()
        }
        XCTAssertEqual(counter.count, 0)
    }

    func testACachedHostnameReplyDoesNotHideALaterBonjourAddress() async throws {
        let name = MovedPC.serviceName(pcName: "Studio")
        let pc = HeldService(name: name, hostName: "studio.LOCAL.")
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { _ in ["192.168.1.41"] }
        let search = Task { await MovedPC.find(name, seconds: 4, using: scanner) }
        try await Task.sleep(for: .seconds(2))
        XCTAssertTrue(scanner.isScanning)
        XCTAssertFalse(scanner.hasSettledAddress(name))
        XCTAssertEqual(scanner.hosts.first?.address, "192.168.1.41")
        pc.addresses = [ipv4("192.168.1.42")]
        scanner.netServiceDidResolveAddress(pc)
        let found = await search.value
        XCTAssertEqual(found.first?.address, "192.168.1.42")
        XCTAssertEqual(found.first?.alternatives, ["192.168.1.41"])
    }

    func testTheHostnameLookupCanStillAddCandidatesAfterAPartialAddress() async throws {
        let name = MovedPC.serviceName(pcName: "Studio")
        let pc = HeldService(name: name, hostName: "studio.local.")
        let lookup = HeldLookup()
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { lookup.resolve($0) }
        let search = Task { await MovedPC.find(name, seconds: 4, using: scanner) }
        try await Task.sleep(for: .milliseconds(500))
        pc.addresses = [ipv4("192.168.1.41")]
        scanner.readPendingAddresses()
        XCTAssertEqual(scanner.hosts.first?.address, "192.168.1.41")
        lookup.answer("192.168.1.42", "192.168.1.41", "192.168.1.43")
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertFalse(scanner.hasSettledAddress(name))
        scanner.netServiceDidResolveAddress(pc)
        let found = await search.value
        XCTAssertEqual(found.first?.address, "192.168.1.41")
        XCTAssertEqual(found.first?.alternatives, ["192.168.1.42", "192.168.1.43"])
    }

    /// The look is cancelled while the host name's lookup runs: it ends at
    /// once with nothing, and stops its resolve, without waiting for the
    /// lookup.
    func testCancelingASavedPCLookupWhileItsHostNameIsLookedUp() async throws {
        let name = MovedPC.serviceName(pcName: "Studio")
        let pc = HeldService(name: name, hostName: "studio.local.")
        pc.reportedPort = 55771
        let lookup = HeldLookup()
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { lookup.resolve($0) }
        scanner.retriesWhenEmpty = false
        let search = Task { await MovedPC.find(name, seconds: 20, using: scanner) }
        try await Task.sleep(for: .milliseconds(600))
        search.cancel()
        let began = ContinuousClock.now
        let found = await search.value
        XCTAssertTrue(found.isEmpty)
        XCTAssertLessThan(began.duration(to: .now), .seconds(1))
        XCTAssertFalse(scanner.isScanning)
        XCTAssertTrue(pc.stopped)
        // Lets the lookup's thread go.
        lookup.answer("192.168.1.42")
    }

    /// A saved PC's first answer is provisional: a cached lease or a VPN can
    /// give it. The look goes on past the wait for a second service, and the
    /// full answer the same service gives later leads, with the provisional
    /// address after it.
    func testASavedPCLookupWaitsForTheFullAnswerAfterAProvisionalOne() async throws {
        let name = MovedPC.serviceName(pcName: "Drawing")
        let pc = HeldService(name: name, hostName: "drawing.local.")
        pc.reportedPort = 53722
        pc.addresses = [ipv4("192.168.1.32")]
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { _ in [] }
        // Deliver the full answer at a known instant. Simulator scheduling
        // delays must not consume the search or duplicate-name window.
        let began = ContinuousClock.now
        var elapsed = Duration.zero
        let found = await MovedPC.find(name, seconds: 4, using: scanner, now: { began + elapsed }) { interval in
            elapsed += interval
            guard elapsed == .milliseconds(1500) else { return }
            XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.32"], "the provisional answer is listed")
            XCTAssertTrue(scanner.isScanning, "the search continued past the duplicate-name interval")
            pc.addresses = [self.ipv4("192.168.1.45")]
            scanner.netServiceDidResolveAddress(pc)
            let timeout = ContinuousClock.now + .seconds(3)
            while !scanner.hasSettledAddress(name) && ContinuousClock.now < timeout {
                await Task.yield()
            }
            XCTAssertTrue(scanner.hasSettledAddress(name))
        }
        XCTAssertEqual(found.first { $0.name == name }?.address, "192.168.1.45")
        XCTAssertEqual(found.first { $0.name == name }?.alternatives, ["192.168.1.32"])
        XCTAssertEqual(elapsed, .milliseconds(2250), "wait exactly 750 ms after the full answer")
        XCTAssertEqual(MovedPC.newAddresses(pcName: "Drawing", host: "192.168.1.20", port: 9876, found: found).map { $0.host },
                       ["192.168.1.45", "192.168.1.32"])
    }

    /// A second service of the saved PC's name shows up after a provisional
    /// answer: the look is still open for it, and no address is tried.
    func testASecondServiceAfterAProvisionalAnswerMakesTheLookAmbiguous() async throws {
        let name = MovedPC.serviceName(pcName: "Drawing")
        let pc = HeldService(name: name, hostName: "drawing.local.")
        pc.reportedPort = 53722
        pc.addresses = [ipv4("192.168.1.32")]
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { _ in [] }
        let search = Task { await MovedPC.find(name, seconds: 3, using: scanner) }
        try await Task.sleep(for: .milliseconds(1500))
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: NetService(domain: "local.", type: "_eternaldisplay._udp.",
                                                                          name: name + " (2)"), moreComing: false)
        let found = await search.value
        XCTAssertEqual(Set(found.map(\.name)), [name, name + " (2)"])
        XCTAssertTrue(MovedPC.newAddresses(pcName: "Drawing", host: "192.168.1.20", port: 9876, found: found).isEmpty)
    }

    /// A saved-PC look that was cancelled takes nothing that comes after:
    /// not its host name's lookup, its resolve, or the browser. Nothing is
    /// listed or remembered.
    func testACancelledSavedPCLookTakesNoLateAnswer() async throws {
        let suite = "DiscoveryTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let names = ComputerNames(defaults: defaults)
        let name = MovedPC.serviceName(pcName: "Studio")
        let pc = HeldService(name: name, hostName: "studio.local.")
        pc.reportedPort = 55771
        pc.addresses = [ipv6("fe80::1")]
        pc.txt = NetService.data(fromTXTRecord: ["name": Data("Studio Desk".utf8), "platform": Data("windows".utf8)])
        let lookup = HeldLookup()
        let scanner = NetworkScanner(computers: names, resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { lookup.resolve($0) }
        let search = Task { await MovedPC.find(name, seconds: 20, using: scanner) }
        try await Task.sleep(for: .milliseconds(100))
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: pc, moreComing: false)
        try await Task.sleep(for: .milliseconds(500))
        search.cancel()
        let found = await search.value
        XCTAssertTrue(found.isEmpty)
        let (hosts, claims) = (scanner.hosts, scanner.claims)
        XCTAssertEqual(claims.map(\.name), [name], "heard of, with no address")

        lookup.answer("192.168.1.42", "192.168.1.43")
        pc.addresses = [ipv4("192.168.1.44")]
        scanner.netServiceDidResolveAddress(pc)
        scanner.netServiceDidStop(pc)
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: NetService(domain: "local.", type: "_eternaldisplay._udp.",
                                                                          name: name + " (2)"), moreComing: false)
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: pc, moreComing: false)
        scanner.netServiceBrowser(NetServiceBrowser(), didRemove: NetService(domain: "local.", type: "_eternaldisplay._udp.",
                                                                            name: name), moreComing: false)
        try await Task.sleep(for: .milliseconds(800))
        XCTAssertEqual(scanner.hosts, hosts)
        XCTAssertEqual(scanner.claims, claims)
        XCTAssertFalse(scanner.isScanning)
        XCTAssertFalse(scanner.hasSettledAddress(name))
        XCTAssertNil(defaults.data(forKey: "computerNames"), "nothing remembered")
        XCTAssertEqual(names.computer("Studio").name, "Studio")
        XCTAssertNil(names.computer("Studio").kind)
    }

    /// A saved PC's host name with several IPv4 addresses: each once, those
    /// on the iPad's network first, and each a candidate for the PC's proof.
    func testEveryAddressOfASavedPCsHostNameIsACandidate() async throws {
        let name = MovedPC.serviceName(pcName: "Studio")
        let pc = HeldService(name: name, hostName: "studio.local.")
        pc.reportedPort = 55771
        pc.addresses = [ipv6("fe80::1")]
        let scanner = NetworkScanner(resolvingOnly: name)
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        scanner.browse = { _ in }
        scanner.serviceNamed = { _ in pc }
        scanner.resolveIPv4 = { _ in ["100.64.0.5", "192.168.1.42", "10.0.0.9", "192.168.1.43", "192.168.1.42"] }
        let found = await MovedPC.find(name, seconds: 4, using: scanner)
        let pcFound = try XCTUnwrap(found.first { $0.name == name })
        XCTAssertEqual(pcFound.address, "192.168.1.42")
        XCTAssertEqual(pcFound.alternatives, ["192.168.1.43", "100.64.0.5", "10.0.0.9"])
        XCTAssertEqual(MovedPC.newAddresses(pcName: "Studio", host: "192.168.1.20", port: 9876, found: found).map { $0.host },
                       ["192.168.1.42", "192.168.1.43", "10.0.0.9"], "a VPN address is no candidate")
    }

    func testServiceWithOnlyALocalHostNameCanFinishThroughTheIPv4Resolver() async throws {
        let scanner = NetworkScanner(resolvingOnly: "Studio")
        scanner.resolveIPv4 = { $0 == "studio.local." ? ["192.168.1.42"] : [] }
        scanner.retriesWhenEmpty = false
        defer { scanner.stopScan() }
        let pc = HeldService(name: "Studio", hostName: "studio.local.")
        pc.reportedPort = 55771
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: pc, moreComing: false)
        try await Task.sleep(for: .milliseconds(100))
        scanner.netServiceDidStop(pc)
        let deadline = Date().addingTimeInterval(2)
        while scanner.hosts.first?.address == nil && Date() < deadline { try await Task.sleep(for: .milliseconds(20)) }
        XCTAssertEqual(scanner.hosts, [DiscoveredHost(name: "Studio", address: "192.168.1.42", port: 55771)])
    }

    func testCancelingASavedPCLookupStopsBrowsing() async {
        let lookup = Task { await MovedPC.find("EternalMonitor (No such service)", seconds: 20) }
        lookup.cancel()
        let began = ContinuousClock.now
        let answers = await lookup.value
        XCTAssertTrue(answers.isEmpty)
        XCTAssertLessThan(began.duration(to: .now), .seconds(2))
    }

    func testLiveScanListsAnIPv4AnswerWithoutWaitingForTheLastInterface() async throws {
        let scanner = NetworkScanner()
        scanner.searchesUntilStopped = true
        scanner.networks = { [.init(address: "192.168.1.7", mask: "255.255.255.0")] }
        defer { scanner.stopScan() }
        let pc = HeldService(name: "Studio", hostName: "studio.local.")
        pc.addresses = [ipv6("fe80::1"), ipv4("192.168.1.42")]
        pc.reportedPort = 9877
        scanner.netServiceBrowser(NetServiceBrowser(), didFind: pc, moreComing: false)
        let deadline = Date().addingTimeInterval(2)
        while scanner.hosts.isEmpty && Date() < deadline { try await Task.sleep(for: .milliseconds(20)) }
        XCTAssertEqual(scanner.hosts.first?.address, "192.168.1.42")
        XCTAssertEqual(scanner.hosts.first?.port, 9877)
        XCTAssertTrue(pc.stopped)
        // A later callback from the finished lookup cannot move the entry.
        pc.addresses = [ipv4("192.168.1.43")]
        scanner.netServiceDidResolveAddress(pc)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(scanner.hosts.map(\.address), ["192.168.1.42"])
    }

    func testEndingAResolveUsesItsPendingAddressUnlessAccessWasDenied() async throws {
        let scanner = NetworkScanner(resolvingOnly: "Studio")
        scanner.retriesWhenEmpty = false
        defer { scanner.stopScan() }
        let browser = NetServiceBrowser()
        for denied in [true, false] {
            let pc = HeldService(name: "Studio", hostName: "studio.local.")
            scanner.netServiceBrowser(browser, didFind: pc, moreComing: false)
            try await Task.sleep(for: .milliseconds(100))
            pc.addresses = [ipv4("192.168.1.52")]
            if denied {
                scanner.netService(pc, didNotResolve: [NetService.errorCode: -65570])
            } else {
                scanner.netServiceDidStop(pc)
            }
            try await Task.sleep(for: .milliseconds(100))
            XCTAssertEqual(scanner.hosts.first?.address, denied ? nil : "192.168.1.52")
        }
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
    var reportedPort = 9876
    override var port: Int { reportedPort }
    var txt: Data?
    override func txtRecordData() -> Data? { txt }
    override func startMonitoring() {}
    override func stopMonitoring() {}
    override func resolve(withTimeout timeout: TimeInterval) {}
    override func stop() { stopped = true }
}

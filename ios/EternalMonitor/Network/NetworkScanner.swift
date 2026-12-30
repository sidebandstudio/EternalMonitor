import Foundation

/// Discovered host on the local network.
struct DiscoveredHost: Identifiable, Equatable {
    var id: String { "\(name)|\(port)" }
    let name: String
    /// The PC's IPv4 address. The host listens on IPv4 only, and Bonjour's
    /// IPv6 answers are often link-local without their interface scope, so
    /// an IPv6-only answer leaves this nil until IPv4 resolves.
    private(set) var address: String?
    /// More IPv4 answers for this service, with local addresses first.
    var alternatives: [String] = []

    var endpoints: [DiscoveredHost] {
        guard let address else { return [] }
        return ([address] + alternatives).map { ip in
            var endpoint = self
            endpoint.address = ip
            endpoint.alternatives = []
            return endpoint
        }
    }

    let port: UInt16
    /// The PC's own name, without what every service name starts with.
    var pcName: String {
        let prefix = "EternalMonitor ("
        guard name.hasPrefix(prefix), let end = name.dropFirst(prefix.count).lastIndex(of: ")") else { return name }
        let inner = name[name.index(name.startIndex, offsetBy: prefix.count)...]
        // Bonjour numbers a second service with one name: "EternalMonitor (PC) (2)".
        if let split = inner.range(of: ") (") { return "\(inner[..<split.lowerBound]) (\(inner[split.upperBound..<end]))" }
        return String(inner[..<end])
    }
    /// Still resolving. False once resolution gave up without IPv4.
    var finding = false
    /// The `version` this service's own TXT record announced.
    var version: String?
    /// The name its owner gave it, and what it is. Announced from 0.4 on;
    /// older ones say only what they are.
    var givenName: String?
    var kind: Computer.Kind?
    /// The computer as this service announces it, or nil when it says nothing.
    var announced: Computer? {
        kind == nil && givenName == nil ? nil : Computer(name: Computer.clean(givenName) ?? pcName, kind: kind)
    }

    init(name: String, address: String?, port: UInt16, finding: Bool = false, version: String? = nil,
         givenName: String? = nil, kind: Computer.Kind? = nil) {
        self.name = name
        self.address = address
        self.port = port
        self.finding = finding
        self.version = version
        self.givenName = givenName
        self.kind = kind
    }

    /// Takes in the service's TXT record.
    mutating func read(txt data: Data?) {
        guard let data else { return }
        let entries = NetService.dictionary(fromTXTRecord: data).compactMapValues { String(data: $0, encoding: .utf8) }
        version = PCVersions.version(fromTXT: data)
        givenName = entries["name"]
        kind = Computer.Kind(platform: entries["platform"])
    }

    /// Prefer the address on the iPad's network when Bonjour also
    /// advertises a VPN, a virtual adapter or another physical network.
    static func resolved(name: String, port: Int, addresses: [Data], txt: Data? = nil,
                         networks: [NetworkScanner.Subnet]? = nil) -> DiscoveredHost {
        let port = port > 0 ? UInt16(clamping: port) : 9876
        let ranked = NetworkScanner.rankedAddresses(addresses.compactMap(NetworkScanner.pcAddress), on: networks)
        var host = DiscoveredHost(name: name, address: ranked.first, port: port, finding: ranked.isEmpty)
        host.alternatives = Array(ranked.dropFirst())
        host.read(txt: txt)
        return host
    }
}

/// Scans the local network for EternalMonitor hosts using Bonjour service discovery.
@MainActor
final class NetworkScanner: NSObject, ObservableObject {
    @Published var hosts: [DiscoveredHost] = []
    @Published var isScanning = false
    /// The search has looked for a while and there is no PC.
    @Published private(set) var foundNone = false
    /// Why Bonjour couldn't search, or nil while it can.
    @Published var searchProblem: SearchProblem?

    enum SearchProblem: Equatable {
        /// Local Network access is off for EternalMonitor.
        case localNetworkOff
        /// Any other Bonjour failure. Searching again may work.
        case couldNotSearch

        /// Only a policy denial means Local Network access is off.
        init(errorDict: [String: NSNumber]) {
            switch errorDict[NetService.errorCode]?.intValue {
            // kDNSServiceErr_PolicyDenied, kDNSServiceErr_NoAuth
            case -65570, -65555: self = .localNetworkOff
            default: self = .couldNotSearch
            }
        }
    }

    // A saved-PC check still needs every service name to spot duplicates,
    // but only needs an address for the PC that stopped answering.
    private let resolvingOnly: String?
    private static let serviceType = "_eternaldisplay._udp."
    var serviceNamed: (String) -> NetService = {
        NetService(domain: "local.", type: NetworkScanner.serviceType, name: $0)
    }
    var networks: () -> [Subnet] = { NetworkScanner.localNetworks() }
    private let browser = NetServiceBrowser()
    var browse: (NetServiceBrowser) -> Void = {
        $0.searchForServices(ofType: NetworkScanner.serviceType, inDomain: "local.")
    }
    private var resolvingServices: [String: NetService] = [:]
    /// Services that have their address, watched for a new name.
    private var watchedServices: [String: NetService] = [:]
    /// Every service name this search heard of, until it leaves.
    @Published private(set) var serviceNames = Set<String>()
    /// Services whose IPv4 address is being looked up by host name, each
    /// with the lookup whose answer still counts. A removed service, a new
    /// scan or a newer address drops its entry, so a late answer can't list
    /// that PC again or replace the address it has now.
    private var ipv4Lookups: [String: UUID] = [:]
    /// Looks up a host name's IPv4 addresses off the main actor. Tests
    /// replace it to answer late.
    var resolveIPv4: @Sendable (String) -> [String] = { NetworkScanner.ipv4Addresses(hostName: $0) }
    /// Resolved addresses. A cached hostname reply can arrive before a
    /// service finishes resolving, so it alone never shortens the search.
    private var settled = Set<String>()
    /// `stopScan` ended this search: callbacks still on their way change
    /// nothing. A new search clears it.
    private var stopped = false
    private var scanTask: Task<Void, Never>?
    // track auto-retry state so we don't bounce forever when discovery is broken.
    private var didAutoRetry = false
    /// Search once more when a search finds nothing. Off for a one-off
    /// lookup that stops the search itself.
    var retriesWhenEmpty = true
    /// How long a search that goes on finds nothing before it says so.
    static let emptyAfterSeconds = 6.0
    /// Keep searching until `stopScan`, for a watch rather than a lookup.
    var searchesUntilStopped = false

    private let computers: ComputerNames

    init(computers: ComputerNames? = nil, resolvingOnly: String? = nil) {
        self.resolvingOnly = resolvingOnly
        self.computers = computers ?? .shared
        super.init()
        browser.delegate = self
    }

    func startScan() {
        guard !isScanning else { return }
        didAutoRetry = false
        beginScan()
    }

    private func beginScan() {
        isScanning = true
        stopped = false
        searchProblem = nil
        hosts = []
        settled.removeAll()
        resolvingServices.removeAll()
        stopWatching()
        serviceNames.removeAll()
        ipv4Lookups.removeAll()
        foundNone = false

        #if DEBUG
        if let code = UIPreview.searchErrorCode {
            netServiceBrowser(browser, didNotSearch: [NetService.errorCode: NSNumber(value: code)])
            return
        }
        if let previewed = UIPreview.hosts {
            previewed.forEach(merge)
            foundNone = UIPreview.findsNoPC
            return
        }
        #endif
        browse(browser)
        if let name = resolvingOnly {
            // The old host's goodbye can remove the browse (PTR) record
            // even while the new host answers for its service and address.
            // Keep browsing for duplicates. Only an answer, never the fact
            // we asked, counts as a listing.
            resolve(serviceNamed(name))
        }
        if searchesUntilStopped {
            // Nothing yet: say so, and keep looking.
            scanTask = Task { @MainActor in
                try? await Task.sleep(for: .seconds(Self.emptyAfterSeconds))
                if !Task.isCancelled && hosts.isEmpty { foundNone = true }
            }
            return
        }

        scanTask = Task { @MainActor in
            // 10s timeout — many routers are slow to forward the first mDNS
            // response, especially right after Wi-Fi reconnect. The brief raised this from 5s.
            try? await Task.sleep(nanoseconds: 10_000_000_000)
            if !Task.isCancelled {
                stopScan()
            }
        }
    }

    /// Every PC this search heard of: those listed, and those whose address
    /// never came or is still coming, without one. A lookup that must not
    /// mistake one PC for another counts them all.
    var claims: [DiscoveredHost] {
        hosts + serviceNames.filter { name in !hosts.contains { $0.name == name } }.sorted()
            .map { DiscoveredHost(name: $0, address: nil, port: 0, finding: true) }
    }

    func stopScan() {
        browser.stop()
        resolvingServices.values.forEach { service in
            service.stop()
            service.delegate = nil
        }
        resolvingServices.removeAll()
        stopWatching()
        scanTask?.cancel()
        scanTask = nil
        isScanning = false
        stopped = true
        // A saved-PC check that ended takes no late answer: its result is
        // already given, and a late one must not remember anything either.
        // The list's own search still takes a lookup that was running.
        if resolvingOnly != nil { ipv4Lookups.removeAll() }
        for index in hosts.indices where hosts[index].address == nil && ipv4Lookups[hosts[index].name] == nil {
            hosts[index].finding = false
        }

        // A search that goes on until it is stopped stays stopped.
        if hosts.isEmpty && !searchesUntilStopped {
            if !didAutoRetry && retriesWhenEmpty {
                // auto-retry once after 2s. Bonjour browse occasionally
                // misses the first multicast burst.
                didAutoRetry = true
                Task { @MainActor in
                    try? await Task.sleep(nanoseconds: 2_000_000_000)
                    if self.hosts.isEmpty && !self.isScanning {
                        self.beginScan()
                    }
                }
            } else {
                foundNone = true
            }
        }
    }
}

extension NetworkScanner: NetServiceBrowserDelegate, NetServiceDelegate {
    private func resolve(_ service: NetService) {
        let key = Self.serviceKey(service)
        guard resolvingServices[key] == nil else { return }
        stopWatching(key)
        service.delegate = self
        resolvingServices[key] = service
        service.resolve(withTimeout: 4)
    }

    nonisolated func netServiceBrowser(
        _ browser: NetServiceBrowser,
        didFind service: NetService,
        moreComing: Bool
    ) {
        Task { @MainActor in
            guard !stopped else { return }
            serviceNames.insert(service.name)
            guard resolvingOnly == nil || resolvingOnly == service.name else { return }
            resolve(service)
            // A saved-PC check reads pending answers as it waits. For the
            // normal list, check once before the delegate's full answer.
            if resolvingOnly == nil {
                try? await Task.sleep(for: .milliseconds(350))
                readAddress(service, .partial)
            }
        }
    }

    nonisolated func netServiceBrowser(
        _ browser: NetServiceBrowser,
        didRemove service: NetService,
        moreComing: Bool
    ) {
        Task { @MainActor in
            guard !stopped else { return }
            let key = Self.serviceKey(service)
            // Stop its resolve, so it can't answer for a PC that left.
            if let resolving = resolvingServices.removeValue(forKey: key) {
                resolving.delegate = nil
                resolving.stop()
            }
            stopWatching(key)
            ipv4Lookups.removeValue(forKey: service.name)
            settled.remove(service.name)
            serviceNames.remove(service.name)
            hosts.removeAll { $0.name == service.name }
            if isScanning && resolvingOnly == service.name {
                // A goodbye can also arrive during a saved-PC check.
                // Discard the old reply and ask the current owner afresh.
                resolve(serviceNamed(service.name))
            }

            if !moreComing && hosts.isEmpty { foundNone = true }
        }
    }

    nonisolated func netServiceBrowser(
        _ browser: NetServiceBrowser,
        didNotSearch errorDict: [String: NSNumber]
    ) {
        let problem = SearchProblem(errorDict: errorDict)
        print("[mDNS] Search failed: \(errorDict)")
        Task { @MainActor in
            guard resolvingOnly == nil || !stopped else { return }
            stopScan()
            searchProblem = problem
        }
    }

    nonisolated func netServiceDidResolveAddress(_ sender: NetService) {
        Task { @MainActor in readAddress(sender, .resolved) }
    }

    /// On a computer with several adapters NetService can already have
    /// the port and IPv4 records while it waits for more answers. The
    /// delegate callback can arrive after the search deadline.
    func readPendingAddresses() {
        for service in Array(resolvingServices.values) {
            readAddress(service, .partial)
        }
    }

    private enum Answer { case partial, resolved, ending }

    private func readAddress(_ service: NetService, _ answer: Answer) {
        // Never guess the port of a service whose SRV record is pending.
        guard isCurrent(service), (1...65535).contains(service.port) else { return }
        let addresses = service.addresses ?? []
        let subnets = networks()
        var host = DiscoveredHost.resolved(name: service.name, port: service.port, addresses: addresses,
                                           txt: service.txtRecordData(), networks: subnets)
        if answer == .partial {
            // An early VPN or container address can arrive before Wi-Fi.
            // Leave the resolve running for the LAN address. A full reply
            // or timeout can still list a host on another network.
            guard let ip = host.address, subnets.isEmpty || subnets.contains(where: { $0.contains(ip) }) else {
                // A saved-PC check has seconds: with the host name and port
                // and no IPv4 yet, ask for the name's address now, not once
                // the resolve gives up.
                if resolvingOnly != nil, host.address == nil, let hostName = service.hostName,
                   !hosts.contains(where: { $0.name == host.name && $0.address != nil }) {
                    lookUpIPv4(hostName: hostName, service: host)
                }
                return
            }
        } else if addresses.isEmpty {
            guard let name = service.hostName, name.lowercased().hasSuffix(".local.") else { return }
        }
        host = keepingEarlier(host)
        // The same provisional answer again, at the next look.
        if answer == .partial, hosts.contains(host) { return }
        print("[mDNS] Found: \(host.name) at \(host.address ?? "no IPv4 yet"):\(host.port)")
        if let version = host.version {
            PCVersions.record(version, name: host.name, address: host.address)
        }
        merge(host)
        if host.address != nil {
            // For a saved-PC check a partial answer is provisional: a cached
            // lease or a VPN can answer before the PC's address now, under
            // the same service. The resolve goes on until its full answer.
            if answer == .partial, resolvingOnly != nil {
                settled.remove(host.name)
                return
            }
            settled.insert(host.name)
            let key = Self.serviceKey(service)
            resolvingServices.removeValue(forKey: key)
            service.stop()
            if searchesUntilStopped { watch(service, key) }
        } else if let hostName = service.hostName {
            // No usable IPv4 yet. Keep the resolve running for more answers,
            // and ask for the name's IPv4 address directly as well.
            lookUpIPv4(hostName: hostName, service: host)
        }
    }

    /// Bonjour tells when the service's TXT record changes: the computer has
    /// a new name.
    private func watch(_ service: NetService, _ key: String) {
        watchedServices[key] = service
        service.delegate = self
        service.startMonitoring()
    }

    private func stopWatching(_ key: String) {
        guard let service = watchedServices.removeValue(forKey: key) else { return }
        service.delegate = nil
        service.stopMonitoring()
    }

    private func stopWatching() { watchedServices.keys.forEach(stopWatching) }

    nonisolated func netService(_ sender: NetService, didUpdateTXTRecord data: Data) {
        Task { @MainActor in
            guard watchedServices[Self.serviceKey(sender)] === sender,
                  let index = hosts.firstIndex(where: { $0.name == sender.name }) else { return }
            var host = hosts[index]
            host.read(txt: data)
            guard host != hosts[index] else { return }
            hosts[index] = host
            remember(host)
        }
    }

    /// For a saved-PC check, the addresses heard before for this service
    /// stay candidates, after `host`'s.
    private func keepingEarlier(_ host: DiscoveredHost) -> DiscoveredHost {
        guard resolvingOnly != nil, let ip = host.address, let earlier = hosts.first(where: { $0.name == host.name }) else { return host }
        var host = host
        var seen: Set = [ip]
        host.alternatives = (host.alternatives + [earlier.address].compactMap { $0 } + earlier.alternatives)
            .filter { seen.insert($0).inserted }
        return host
    }

    /// Whether the service `name` is listed with an address from a full
    /// answer (see `settled`).
    func hasSettledAddress(_ name: String) -> Bool {
        settled.contains(name) && ipv4Lookups[name] == nil
            && !resolvingServices.values.contains { $0.name == name }
            && hosts.contains { $0.name == name && $0.address != nil }
    }

    /// Keeps what the computer says about itself, for the times it isn't
    /// there.
    func remember(_ host: DiscoveredHost) {
        guard host.kind != nil || host.givenName != nil else { return }
        computers.heard(host.pcName, name: host.givenName, kind: host.kind)
    }

    /// Adds or updates one PC. A PC still being found never replaces one
    /// that already has an address.
    func merge(_ host: DiscoveredHost) {
        if host.address == nil, hosts.contains(where: { $0.name == host.name && $0.address != nil }) { return }
        // A tap in the normal list uses the current Bonjour answer. A
        // saved-PC search checks every candidate, including late ones.
        if host.address != nil, resolvingOnly == nil { ipv4Lookups.removeValue(forKey: host.name) }
        // Two services on one IP can have different ports. Resolving one
        // must not discard the other while a saved PC is being looked up.
        hosts.removeAll {
            $0.name == host.name || (host.address != nil && $0.address == host.address && $0.port == host.port)
        }
        hosts.append(host)
        remember(host)
        // Read the interface list once, outside the sort comparator.
        let subnets = networks()
        hosts.sort { Self.hostQualityCompare($0, $1, networks: subnets) }
        foundNone = false
    }

    func lookUpIPv4(hostName: String, service: DiscoveredHost) {
        // Never hand an advertised Internet name to the system resolver.
        // Require the absolute .local. suffix, also for partial SRV replies.
        guard hostName.lowercased().hasSuffix(".local."), hostName.utf8.count > 7,
              !hostName.utf8.contains(0), ipv4Lookups[service.name] == nil else { return }
        let lookup = UUID()
        ipv4Lookups[service.name] = lookup
        let resolve = resolveIPv4
        Task.detached {
            let addresses = resolve(hostName)
            await MainActor.run {
                guard self.ipv4Lookups[service.name] == lookup else { return }
                self.ipv4Lookups.removeValue(forKey: service.name)
                // Every address the name has, best first, as from Bonjour:
                // a saved PC's move tries each with its proof.
                let ranked = NetworkScanner.rankedAddresses(addresses, on: self.networks())
                if let address = ranked.first {
                    var host = DiscoveredHost(name: service.name, address: address, port: service.port, version: service.version,
                                              givenName: service.givenName, kind: service.kind)
                    host.alternatives = Array(ranked.dropFirst())
                    if self.resolvingOnly != nil, var current = self.hosts.first(where: { $0.name == service.name }),
                       let direct = current.address {
                        // Preserve the direct address, TXT and SRV port. A
                        // pending lookup can add options for this service,
                        // never overwrite a newer answer or change its port.
                        guard current.port == service.port else { return }
                        var seen: Set = [direct]
                        current.alternatives = (current.alternatives + ranked).filter { seen.insert($0).inserted }
                        host = current
                    }
                    self.merge(self.keepingEarlier(host))
                    self.settled.insert(service.name)
                } else if !self.isScanning, let index = self.hosts.firstIndex(where: { $0.name == service.name && $0.address == nil }) {
                    self.hosts[index].finding = false
                }
            }
        }
    }

    /// The host name's IPv4 addresses through the system resolver, which
    /// answers `.local` names over multicast DNS. Each once, in its order.
    nonisolated static func ipv4Addresses(hostName: String) -> [String] {
        var hints = addrinfo()
        hints.ai_family = AF_INET
        hints.ai_socktype = SOCK_DGRAM
        var result: UnsafeMutablePointer<addrinfo>?
        guard getaddrinfo(hostName, nil, &hints, &result) == 0, let first = result else { return [] }
        defer { freeaddrinfo(first) }
        var addresses: [String] = []
        for entry in sequence(first: first, next: { $0.pointee.ai_next }) {
            guard let address = entry.pointee.ai_addr else { continue }
            let data = Data(bytes: address, count: Int(entry.pointee.ai_addrlen))
            if let ip = pcAddress(from: data), !addresses.contains(ip) { addresses.append(ip) }
        }
        return addresses
    }

    /// Bonjour can return a PC's loopback record before its LAN address.
    /// Dialing that record would reach the iPad itself. Keep resolving when
    /// it is the only answer, just as we do for an IPv6-only result.
    nonisolated static func pcAddress(from data: Data) -> String? {
        guard let ip = ipAddress(from: data, family: AF_INET),
              let first = ip.split(separator: ".").first.flatMap({ UInt8($0) }),
              (1...223).contains(first), first != 127 else { return nil }
        return ip
    }

    /// Only a preference among addresses from the same advertisement.
    /// Reconnecting to a moved PC still checks its actual route and proof.
    struct Subnet {
        let address: String
        let mask: String

        func contains(_ ip: String) -> Bool {
            MovedPC.sharesSubnet(ip, address: address, mask: mask) == true
        }
    }

    /// `addresses` once each, those on the iPad's networks first.
    nonisolated static func rankedAddresses(_ addresses: [String], on networks: [Subnet]? = nil) -> [String] {
        var seen = Set<String>()
        let addresses = addresses.filter { seen.insert($0).inserted }
        guard addresses.count > 1 else { return addresses }
        let local = networks ?? localNetworks()
        let isLocal = { (ip: String) in local.contains { $0.contains(ip) } }
        return addresses.filter(isLocal) + addresses.filter { !isLocal($0) }
    }

    private static func hostQualityCompare(_ a: DiscoveredHost, _ b: DiscoveredHost, networks: [Subnet]) -> Bool {
        if (a.address == nil) != (b.address == nil) { return a.address != nil }
        let aSame = a.address.map { ip in networks.contains { $0.contains(ip) } } ?? false
        let bSame = b.address.map { ip in networks.contains { $0.contains(ip) } } ?? false
        if aSame != bSame { return aSame }
        return a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending
    }

    nonisolated private static func localNetworks() -> [Subnet] {
        MovedPC.ipv4Interfaces().compactMap { item in
            // Wi-Fi and Ethernet devices on iOS use en*. Do not give a
            // tunnel's subnet priority over the physical LAN.
            guard item.active, item.name.hasPrefix("en") else { return nil }
            return Subnet(address: item.address, mask: item.mask)
        }
    }

    nonisolated func netService(_ sender: NetService, didNotResolve errorDict: [String: NSNumber]) {
        let denied = SearchProblem(errorDict: errorDict) == .localNetworkOff
        Task { @MainActor in finishResolving(sender, usePending: !denied) }
    }

    nonisolated func netServiceDidStop(_ sender: NetService) {
        Task { @MainActor in finishResolving(sender, usePending: true) }
    }

    private func finishResolving(_ service: NetService, usePending: Bool) {
        if usePending { readAddress(service, .ending) }
        guard isCurrent(service) else { return }
        resolvingServices.removeValue(forKey: Self.serviceKey(service))
        resolveEnded(name: service.name)
    }

    /// The resolve timed out or stopped. A PC that never gave an IPv4
    /// address, with no lookup left running, stops showing as being found.
    private func resolveEnded(name: String) {
        guard ipv4Lookups[name] == nil,
              let index = hosts.firstIndex(where: { $0.name == name && $0.address == nil }) else { return }
        hosts[index].finding = false
    }

    /// Whether a callback comes from the service this scan is resolving.
    /// Each scan starts with none, and a service that left or already gave
    /// its IPv4 address is dropped, so their late answers are ignored.
    private func isCurrent(_ service: NetService) -> Bool {
        resolvingServices[Self.serviceKey(service)] === service
    }

    private static func serviceKey(_ service: NetService) -> String {
        "\(service.name)|\(service.type)|\(service.domain)"
    }

    nonisolated static func ipAddress(from data: Data, family expectedFamily: Int32? = nil) -> String? {
        data.withUnsafeBytes { rawBuffer in
            guard rawBuffer.count >= MemoryLayout<sockaddr>.size else { return nil }
            let family = Int32(rawBuffer.loadUnaligned(as: sockaddr.self).sa_family)

            if let expectedFamily, family != expectedFamily {
                return nil
            }

            switch family {
            case AF_INET:
                guard rawBuffer.count >= MemoryLayout<sockaddr_in>.size else { return nil }
                var addr = rawBuffer.loadUnaligned(as: sockaddr_in.self).sin_addr
                var buffer = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
                guard inet_ntop(AF_INET, &addr, &buffer, socklen_t(buffer.count)) != nil else {
                    return nil
                }
                return String(cString: buffer)
            case AF_INET6:
                guard rawBuffer.count >= MemoryLayout<sockaddr_in6>.size else { return nil }
                var addr = rawBuffer.loadUnaligned(as: sockaddr_in6.self).sin6_addr
                var buffer = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
                guard inet_ntop(AF_INET6, &addr, &buffer, socklen_t(buffer.count)) != nil else {
                    return nil
                }
                return String(cString: buffer)
            default:
                return nil
            }
        }
    }
}

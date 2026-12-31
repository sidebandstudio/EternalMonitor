import CryptoKit
import EternalTransportV3
import Foundation
import Network
import os

/// Finding a saved PC again after its address changed: the router gave it a
/// new one, or it moved between a cable and Wi-Fi. Only a paired PC that this
/// iPad found with Bonjour, on a home network address that the iPad reaches
/// directly over Wi-Fi or Ethernet, moves by itself; the iPad checks that it
/// is the same PC, at that address, before reconnecting.
enum MovedPC {
    /// The Bonjour service a PC named `pcName` advertises.
    static func serviceName(pcName: String) -> String { "EternalMonitor (\(pcName))" }

    /// Whether an attempt at `host` that got no answer may look for its PC
    /// by name: the PC has a name and a pairing, and its address came from
    /// Bonjour (`found`), not from typing, a QR code or an older version.
    static func canLookUp(host: String, pcName: String?, found: Bool, paired: Bool,
                          homeAddress: (String) -> Bool = isHomeAddress) -> Bool {
        guard found, paired, let pcName, !pcName.isEmpty else { return false }
        return homeAddress(host)
    }

    /// Where Bonjour found the PC named `pcName` instead of `host:port`, or
    /// nil: not found, found at the same address, not on a home network
    /// address, or not one PC. Another PC with the same name makes Bonjour
    /// rename one of the two services, so any other service named for it,
    /// resolved or not, makes it ambiguous.
    static func newAddress(pcName: String, host: String, port: UInt16, found: [DiscoveredHost],
                           homeAddress: (String) -> Bool = isHomeAddress) -> (host: String, port: UInt16)? {
        newAddresses(pcName: pcName, host: host, port: port, found: found, homeAddress: homeAddress).first
    }

    /// How many of the PC's addresses a move tries, each with its proof.
    static let candidatesTried = 3

    /// As `newAddress`, with the service's other home network addresses
    /// after it, best first: a cached lease or a VPN can answer beside the
    /// PC's address now. Nothing says which is the PC; its proof does.
    static func newAddresses(pcName: String, host: String, port: UInt16, found: [DiscoveredHost],
                             homeAddress: (String) -> Bool = isHomeAddress) -> [(host: String, port: UInt16)] {
        let name = serviceName(pcName: pcName)
        let claims = found.filter { $0.name == name || $0.name.hasPrefix(name + " (") }
        guard claims.count == 1, let pc = claims.first, pc.name == name, let address = pc.address else { return [] }
        var seen = Set<String>()
        return ([address] + pc.alternatives)
            .filter { homeAddress($0) && ($0 != host || pc.port != port) && seen.insert($0).inserted }
            .prefix(candidatesTried).map { (host: $0, port: pc.port) }
    }

    /// A home network address, which the router hands out and may hand to
    /// another device in time. VPN and Tailscale addresses never move; a VPN
    /// in these ranges is caught by `isLocal`.
    static func isHomeAddress(_ host: String) -> Bool {
        guard host.split(separator: ".").count == 4, let bytes = IPv4Address(host)?.rawValue, bytes.count == 4 else { return false }
        return bytes[0] == 10 || (bytes[0] == 172 && (16...31).contains(bytes[1])) || (bytes[0] == 192 && bytes[1] == 168)
            || (bytes[0] == 169 && bytes[1] == 254)
    }

    /// How long `find` looks with Bonjour.
    static let findSeconds = 4.0
    /// How long `route(to:port:)` waits for a path.
    static let routeSeconds = 2.0
    /// How long `ask` takes when nobody answers.
    static func probeSeconds(attempts: Int = 8, interval: Double = 0.25) -> Double { interval * Double(attempts) + 0.5 }
    /// The longest a move takes: the search, then for each address tried a
    /// path that is never ready and a question nobody answers, with a
    /// moment for the look's own steps.
    static let lookupSeconds = findSeconds + 0.5 + Double(candidatesTried) * (routeSeconds + probeSeconds())

    /// Looks for EternalMonitor PCs for up to `seconds`, stopping soon after
    /// the service `name` has an address from a full answer. A partial one
    /// can be a cached lease or a VPN: the look goes on for the same
    /// service's later address, or a second service of the name, until the
    /// full answer or `seconds`. The wait after it lets a second service with
    /// the same name show up. Services still resolving count.
    /// `scanner`: tests give one that resolves `name` with fakes.
    @MainActor
    static func find(_ name: String, seconds: Double = findSeconds, using scanner: NetworkScanner? = nil,
                     now: () -> ContinuousClock.Instant = { .now },
                     pause: @MainActor (Duration) async throws -> Void = { try await Task.sleep(for: $0) }) async -> [DiscoveredHost] {
        let scanner = scanner ?? NetworkScanner(resolvingOnly: name)
        scanner.retriesWhenEmpty = false
        scanner.startScan()
        defer { scanner.stopScan() }
        let deadline = now() + .seconds(seconds)
        var foundAt: ContinuousClock.Instant?
        while now() < deadline {
            do { try await pause(.milliseconds(250)) } catch { return [] }
            guard !Task.isCancelled else { return [] }
            guard scanner.searchProblem == nil else { return [] }
            scanner.readPendingAddresses()
            if scanner.hasSettledAddress(name) {
                if let foundAt {
                    if now() - foundAt >= .milliseconds(750) { break }
                } else {
                    foundAt = now()
                }
            } else {
                foundAt = nil
            }
        }
        return scanner.claims
    }

    /// How the iPad reaches an address: the interface it sends from, whether
    /// the path is Wi-Fi or wired Ethernet and nothing else, and that
    /// interface's IPv4 address and netmask.
    struct Route: Equatable {
        var interface: String
        var direct: Bool
        var address: String
        var netmask: String
    }

    /// The path to an address for the support log: its kind (`wifi`,
    /// `wired`, `cellular`, or `other`, a tunnel too), known even when the
    /// path has no IPv4 address or netmask, and the route when it has both.
    struct Path: Equatable {
        var kind: String
        var route: Route?
    }

    /// Interfaces that are tunnels, whatever the path calls them.
    private static let tunnels = ["utun", "ipsec", "ppp", "tun", "tap", "wg"]

    /// Whether `host` is on the local network `route` sends from: a direct
    /// Wi-Fi or Ethernet path, not a tunnel, with `host` in its subnet. A
    /// VPN that uses home network ranges fails here.
    static func isLocal(_ host: String, over route: Route) -> Bool {
        onSubnet(host, over: route) == true
    }

    /// Whether `host` is in the subnet of `route`'s interface, or nil when
    /// that can't be told: not a direct Wi-Fi or Ethernet path, a tunnel,
    /// an unusable netmask, or `host` isn't an IPv4 address.
    static func onSubnet(_ host: String, over route: Route) -> Bool? {
        guard route.direct, !tunnels.contains(where: route.interface.hasPrefix) else { return nil }
        return sharesSubnet(host, address: route.address, mask: route.netmask)
    }

    static func sharesSubnet(_ host: String, address: String, mask: String) -> Bool? {
        let ipv4 = { (text: String) -> UInt32? in
            guard text.split(separator: ".").count == 4, let bytes = IPv4Address(text)?.rawValue, bytes.count == 4 else { return nil }
            return bytes.reduce(0) { $0 << 8 | UInt32($1) }
        }
        guard let address = ipv4(address), let mask = ipv4(mask), let candidate = ipv4(host),
              mask != 0, mask != .max else { return nil }
        return address & mask == candidate & mask
    }

    /// The other home network addresses `identity` signed, in the PC's
    /// order (those with a default gateway first), without `asked`.
    static func otherAddresses(_ identity: WireIdentity, asked: String,
                               homeAddress: (String) -> Bool = isHomeAddress) -> [String] {
        identity.addresses.map { $0.map(String.init).joined(separator: ".") }
            .filter { $0 != asked && homeAddress($0) }
    }

    /// How this iPad reaches `host:port` now, from a UDP path to it that
    /// sends nothing; nil if no path is ready within 2 s, or it has no IPv4
    /// address with a netmask.
    static func route(to host: String, port: UInt16) async -> Route? {
        await path(to: host, port: port)?.route
    }

    /// The path to `host:port` now, as `route(to:port:)` finds it; nil if
    /// no path is ready within 2 s.
    static func path(to host: String, port: UInt16) async -> Path? {
        guard let remotePort = NWEndpoint.Port(rawValue: port) else { return nil }
        let connection = NWConnection(to: .hostPort(host: NWEndpoint.Host(host), port: remotePort), using: .udp)
        let queue = DispatchQueue(label: "com.eternal.moved-pc.route")
        let path: NWPath? = await withCheckedContinuation { continuation in
            let done = OSAllocatedUnfairLock(initialState: false)
            let finish: @Sendable (NWPath?) -> Void = { path in
                guard done.withLock({ finished in defer { finished = true }; return !finished }) else { return }
                connection.stateUpdateHandler = nil
                connection.cancel()
                continuation.resume(returning: path)
            }
            connection.stateUpdateHandler = { [weak connection] state in
                switch state {
                case .ready: finish(connection?.currentPath)
                case .failed, .cancelled: finish(nil)
                default: break
                }
            }
            queue.asyncAfter(deadline: .now() + routeSeconds) { finish(nil) }
            connection.start(queue: queue)
        }
        guard let path else { return nil }
        let interface = path.availableInterfaces.first?.name
        let direct = (path.usesInterfaceType(.wifi) || path.usesInterfaceType(.wiredEthernet))
            && !path.usesInterfaceType(.other) && !path.usesInterfaceType(.cellular)
        let kind = path.usesInterfaceType(.other) ? "other" : path.usesInterfaceType(.wifi) ? "wifi"
            : path.usesInterfaceType(.wiredEthernet) ? "wired" : path.usesInterfaceType(.cellular) ? "cellular" : "other"
        var local: String?
        if case .hostPort(.ipv4(let address), _)? = path.localEndpoint {
            local = address.rawValue.map { String($0) }.joined(separator: ".")
        }
        #if targetEnvironment(simulator)
        if path.usesInterfaceType(.loopback), let stand = E2E.loopbackRoute {
            return Self.path(kind: "wifi", interface: stand.interface, direct: true, localIPv4: stand.address ?? local,
                             netmask: { netmask(interface: $0, address: $1) })
        }
        #endif
        return Self.path(kind: kind, interface: interface, direct: direct, localIPv4: local,
                         netmask: { netmask(interface: $0, address: $1) })
    }

    /// A path of `kind`, with its route when it has an interface, an IPv4
    /// address (`localIPv4`) and that address's netmask on the interface.
    static func path(kind: String, interface: String?, direct: Bool, localIPv4: String?,
                     netmask: (String, String) -> String?) -> Path {
        guard let interface, let localIPv4, let mask = netmask(interface, localIPv4) else { return Path(kind: kind, route: nil) }
        return Path(kind: kind, route: Route(interface: interface, direct: direct, address: localIPv4, netmask: mask))
    }

    /// The netmask of `address` on `interface`, from the interface list.
    private static func netmask(interface: String, address: String) -> String? {
        ipv4Interfaces().first { $0.name == interface && $0.address == address }?.mask
    }

    struct IPv4Interface {
        let name: String
        let address: String
        let mask: String
        let active: Bool
    }

    static func ipv4Interfaces() -> [IPv4Interface] {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return [] }
        defer { freeifaddrs(first) }
        func text(_ pointer: UnsafeMutablePointer<sockaddr>) -> String? {
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(pointer, socklen_t(pointer.pointee.sa_len), &host, socklen_t(host.count),
                              nil, 0, NI_NUMERICHOST) == 0 else { return nil }
            return String(cString: host)
        }
        return sequence(first: first, next: { $0.pointee.ifa_next }).compactMap { entry in
            let item = entry.pointee
            guard let addr = item.ifa_addr, addr.pointee.sa_family == sa_family_t(AF_INET),
                  let ip = text(addr), let rawMask = item.ifa_netmask, let mask = text(rawMask) else { return nil }
            let flags = Int32(bitPattern: item.ifa_flags)
            return IPv4Interface(name: String(cString: item.ifa_name), address: ip, mask: mask,
                                 active: flags & (IFF_UP | IFF_LOOPBACK | IFF_POINTOPOINT) == IFF_UP)
        }
    }

    /// What the PC holding `token` answers to `nonce`, receiving at `port`
    /// on `addresses` (4 bytes each).
    static func proof(token: Data, nonce: Data, port: UInt16, addresses: [Data]) -> Data {
        Data(HMAC<SHA256>.authenticationCode(for: WireIdentity.message(nonce: nonce, port: port, addresses: addresses),
                                             using: SymmetricKey(data: token)))
    }

    /// Asks the PC at `host:port`, over `link` and nothing else, to show it
    /// is the PC that `token` paired with, receiving at `host:port`. True
    /// once its answer checks out and names that address; false after
    /// `attempts` requests go without one, as from a PC before 0.3.5, or a
    /// wrong proof. The token itself is never sent.
    static func confirm(host: String, port: UInt16, token: Data, link: any MediaLink, attempts: Int = 8,
                        interval: Double = 0.25) async -> Bool {
        await identify(host: host, port: port, token: token, link: link, attempts: attempts, interval: interval) != nil
    }

    /// As `confirm`, with the PC's signed answer: the port it receives the
    /// stream on and its home network addresses, one of them `host`.
    static func identify(host: String, port: UInt16, token: Data, key: ClientKey? = nil, link: any MediaLink, attempts: Int = 8,
                         interval: Double = 0.25) async -> WireIdentity? {
        guard case .same(let identity) = await ask(host: host, port: port, token: token, key: key, link: link, attempts: attempts,
                                                   interval: interval) else { return nil }
        return identity
    }

    /// What came of asking a PC to show it holds a pairing.
    enum Answer {
        /// It does, and signed where it receives the stream.
        case same(WireIdentity)
        /// EternalMonitor answered and can't: another PC, or this one after
        /// its pairings were reset or this iPad was removed.
        case other
        case silent
        /// This iPad can't read what the PC has to show.
        case unreadable
    }

    /// `key` is what to prove when `token` stands for a PC with a sealed
    /// connection.
    static func ask(host: String, port: UInt16, token: Data, key: ClientKey? = nil, link: any MediaLink, attempts: Int = 8,
                    interval: Double = 0.25) async -> Answer {
        if PairingStore.privateHost(token) != nil, key == nil { return .other }
        let question = key.map { ProofQuestion(key: $0) } ?? ProofQuestion(token: token)
        let asked = IPv4Address(host)?.rawValue
        let box = LinkBox(link)
        // The caller no longer needs the answer: nothing more is sent.
        let stop = OSAllocatedUnfairLock<(@Sendable () -> Void)?>(initialState: nil)
        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                let done = OSAllocatedUnfairLock(initialState: false)
                let finish: @Sendable (Answer) -> Void = { result in
                    guard done.withLock({ finished in defer { finished = true }; return !finished }) else { return }
                    box.link.controlQueue.async {
                        box.link.onControlDatagram = nil
                        box.link.onListenerReady = nil
                        box.link.onError = nil
                        box.link.stop()
                    }
                    continuation.resume(returning: result)
                }
                stop.withLock { $0 = { finish(.silent) } }
                let doubted = OSAllocatedUnfairLock(initialState: false)
                let (seconds, attoseconds) = PrivateConnection.patience.components
                let patience = Double(seconds) + Double(attoseconds) / 1e18
                link.onControlDatagram = { data in
                    guard let (identity, isProof) = question.read(data) else { return }
                    guard isProof else {
                        guard PrivateConnection.isOn else { return finish(.other) }
                        // Anyone could say that. The PC itself may still answer.
                        if doubted.withLock({ doubted in defer { doubted = true }; return doubted }) { return }
                        return box.link.controlQueue.asyncAfter(deadline: .now() + patience) { finish(.other) }
                    }
                    // The PC signs where it receives the stream. An answer for
                    // another address isn't the saved PC at this one.
                    if identity.port == port, let asked, identity.addresses.contains(asked) { finish(.same(identity)) }
                }
                link.onError = { _ in finish(.silent) }
                link.onListenerReady = { _ in
                    for attempt in 0..<attempts {
                        box.link.controlQueue.asyncAfter(deadline: .now() + interval * Double(attempt)) {
                            guard !done.withLock({ $0 }) else { return }
                            box.link.send(question.datagram)
                        }
                    }
                }
                // A link that never gets ready ends here too.
                DispatchQueue.global().asyncAfter(deadline: .now() + probeSeconds(attempts: attempts, interval: interval)) { finish(.silent) }
                if Task.isCancelled || !link.start(host: host) { finish(.silent) }
            }
        } onCancel: {
            stop.withLock { $0 }?()
        }
    }

    /// The probe's link, handed to the queues that finish it.
    private final class LinkBox: @unchecked Sendable {
        let link: any MediaLink
        init(_ link: any MediaLink) { self.link = link }
    }
}

/// Asks a PC to show that it holds this iPad's pairing, and reads its answers.
/// One without the pairing answers with a proof that is none, which anyone
/// else could send as well.
struct ProofQuestion {
    let datagram: Data
    private let nonce: Data
    private let proves: (_ proof: Data, _ message: Data) -> Bool

    init(key: ClientKey) {
        self.init(devId: Data(key.devId.bytes)) { key.proves($0, of: $1) }
    }

    /// A pairing from before v3.
    init(token: Data) { self.init(token: token, nonce: Self.random(16)) }

    /// The question to a PC on the cable, one for each of `tokens`: they all
    /// are the same datagram.
    static func overCable(_ tokens: [Data]) -> [(key: Data, asks: ProofQuestion)] {
        let nonce = random(16)
        return tokens.map { ($0, ProofQuestion(token: $0, nonce: nonce)) }
    }

    private init(token: Data, nonce: Data) {
        self.init(nonce: nonce, devId: nil) {
            HMAC<SHA256>.isValidAuthenticationCode($0, authenticating: $1, using: SymmetricKey(data: token))
        }
    }

    private static func random(_ count: Int) -> Data {
        var generator = SystemRandomNumberGenerator()
        return Data((0..<count).map { _ in UInt8.random(in: .min ... .max, using: &generator) })
    }

    private init(nonce: Data = Self.random(16), devId: Data?, proves: @escaping (Data, Data) -> Bool) {
        self.nonce = nonce
        datagram = Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .identify(WireIdentify(nonce: nonce, devId: devId)))
        self.proves = proves
    }

    /// Nil for anything but an answer to this question.
    func read(_ data: Data) -> (identity: WireIdentity, isProof: Bool)? {
        guard case .identity(let identity)? = Wire.parseControl(data)?.message,
              identity.version == WireIdentify.version, identity.nonce == nonce else { return nil }
        let signed = WireIdentity.message(nonce: nonce, port: identity.port, addresses: identity.addresses)
        return (identity, proves(identity.proof, signed))
    }

    func isProof(_ data: Data) -> Bool? { read(data)?.isProof }

    /// Whether it is the proof of a PC that receives at `address:port`. Over
    /// the cable there is neither.
    func isProof(_ data: Data, address: Data?, port: UInt16) -> Bool {
        guard let (identity, isProof) = read(data), isProof, identity.port == port else { return false }
        return address.map(identity.addresses.contains) ?? identity.addresses.isEmpty
    }

    /// What an iPad with `token` says over the cable instead of it, in the
    /// HELLO2 with this nonce.
    static func cableWord(_ token: Data, clientNonce: UInt32) -> Data {
        let nonce = withUnsafeBytes(of: clientNonce.littleEndian) { Data($0) }
        return Data(HMAC<SHA256>.authenticationCode(for: Data("EM v3 cable".utf8) + nonce, using: SymmetricKey(data: token)).prefix(16))
    }
}

import Darwin
import Foundation
import Network

/// Sent only inside a paired session, in presentation byte order.
struct WakeCard: Equatable {
    static let packetType: UInt8 = 0x28
    let bytes: Data

    init?(_ payload: Data) {
        guard payload.count == 12 else { return nil }
        let data = Data(payload)
        guard data[0] <= 3, data[1] <= 32 else { return nil }
        bytes = data
    }

    var host: String { bytes[2..<6].map(String.init).joined(separator: ".") }

    var canWake: Bool {
        guard bytes[0] == 3, (1...30).contains(bytes[1]), bytes[6] & 1 == 0, bytes.suffix(6).contains(where: { $0 != 0 }),
              MovedPC.isHomeAddress(host), !host.hasPrefix("169.254.") else { return false }
        let ip = bytes[2..<6].reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        let hostBits = UInt32.max >> bytes[1]
        return ip & hostBits != 0 && ip & hostBits != hostBits
    }

    /// Both the computer and this device must consider each other local.
    func reachable(over route: MovedPC.Route) -> Bool {
        guard canWake, route.address != host, MovedPC.isLocal(host, over: route),
              let local = IPv4Address(route.address), let mask = IPv4Address(route.netmask) else { return false }
        let ip = bytes[2..<6].reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        let own = local.rawValue.reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        let hostBits = ~mask.rawValue.reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        return ip & hostBits != 0 && ip & hostBits != hostBits && (ip ^ own) <= UInt32.max >> bytes[1]
    }

    var magicPacket: Data {
        var packet = Data(repeating: 0xff, count: 6)
        for _ in 0..<16 { packet.append(bytes.suffix(6)) }
        return packet
    }

    /// Unicast only. The router or this device still needs to know how
    /// to reach the sleeping adapter. A successful send promises no reply.
    func send(over route: MovedPC.Route) -> Bool {
        guard reachable(over: route) else { return false }
        let fd = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP)
        guard fd >= 0 else { return false }
        defer { close(fd) }
        var index = if_nametoindex(route.interface)
        guard index > 0, setsockopt(fd, IPPROTO_IP, IP_BOUND_IF, &index, socklen_t(MemoryLayout<UInt32>.size)) == 0 else { return false }
        var target = sockaddr_in()
        target.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        target.sin_family = sa_family_t(AF_INET)
        target.sin_port = UInt16(9).bigEndian
        guard inet_pton(AF_INET, host, &target.sin_addr) == 1 else { return false }
        return withUnsafePointer(to: &target) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { address in
                magicPacket.withUnsafeBytes { data in
                    sendto(fd, data.baseAddress, data.count, MSG_DONTWAIT, address, socklen_t(MemoryLayout<sockaddr_in>.size)) == data.count
                }
            }
        }
    }
}

/// Keep adapter information with the pairing, independent of its last
/// network address. An empty or disabled report replaces the previous one.
enum WakeCards {
    static let key = "wakeCards"

    static func card(for pairing: Data) -> WakeCard? {
        guard PairingStore.privateHost(pairing) != nil,
              let bytes = UserDefaults.standard.dictionary(forKey: key)?[NoVideoPaths.digest(pairing)] as? Data else { return nil }
        return WakeCard(bytes)
    }

    static func save(_ card: WakeCard?, for pairing: Data) {
        guard PairingStore.privateHost(pairing) != nil else { return }
        var cards = UserDefaults.standard.dictionary(forKey: key) as? [String: Data] ?? [:]
        let id = NoVideoPaths.digest(pairing)
        let value = card?.bytes == Data(count: 12) ? nil : card?.bytes
        guard cards[id] != value else { return }
        cards[id] = value
        UserDefaults.standard.set(cards, forKey: key)
    }

    static func forgetAll() { UserDefaults.standard.removeObject(forKey: key) }
}

import EternalTransportV3
import Foundation

/// Parses the `eternaldisplay://host:port` pairing links the host renders as
/// QR codes. Pure and unit-tested — the old inline `split(separator: ":")`
/// broke on IPv6 addresses and trailing slashes.
enum PairingCode {
    enum ParseError: Error, Equatable {
        case wrongScheme
        /// It leads to this app, for those who don't have it yet.
        case thisApp
        case missingHost
        case missingOrInvalidPort
        case invalidToken
    }

    static let scheme = "eternaldisplay"

    /// The computer shows this code before the one that connects.
    private static func isThisApp(_ value: String) -> Bool {
        [Distribution.appStoreURL, UpdateChecker.joinURL].contains { value.hasPrefix($0.absoluteString) }
    }

    /// Where the PC is and what to pair with: the code's key, or for a PC
    /// that seals its connection `scan`, with `token` naming the PC
    /// (`PairingStore.reference`).
    static func parse(_ value: String, privately: Bool = PrivateConnection.isOn)
        -> Result<(host: String, port: UInt16, token: Data?, scan: Invitation?, alternatives: [String]), ParseError> {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let components = URLComponents(string: trimmed),
              components.scheme?.lowercased() == scheme
        else {
            return .failure(isThisApp(trimmed) ? .thisApp : .wrongScheme)
        }
        // URLComponents keeps the brackets on IPv6 literals ("[fe80::1]");
        // NWConnection wants the bare address.
        guard var host = components.host, !host.isEmpty else {
            return .failure(.missingHost)
        }
        if host.hasPrefix("["), host.hasSuffix("]") {
            host = String(host.dropFirst().dropLast())
        }
        guard !host.isEmpty else { return .failure(.missingHost) }
        guard let rawPort = components.port, (1...65_535).contains(rawPort) else {
            return .failure(.missingOrInvalidPort)
        }
        let tokens = components.queryItems?.filter { $0.name == "t" } ?? []
        var token: Data?
        if !tokens.isEmpty {
            guard tokens.count == 1, let text = tokens[0].value, text.utf8.count == 32,
                  text.utf8.allSatisfy({ (48...57).contains($0) || (65...70).contains($0) || (97...102).contains($0) }) else {
                return .failure(.invalidToken)
            }
            let characters = Array(text)
            token = Data(stride(from: 0, to: 32, by: 2).compactMap { UInt8(String(characters[$0...$0 + 1]), radix: 16) })
            guard let token, token.contains(where: { $0 != 0 }) else { return .failure(.invalidToken) }
        }
        let scan = privately ? Invitation(qr: trimmed) : nil
        // Only the private invitation identifies the computer at a second
        // address. A legacy code stays at the address it was made for.
        var alternatives: [String] = []
        if scan != nil, let list = components.queryItems?.first(where: { $0.name == "alt" })?.value {
            for ip in list.split(separator: ",").prefix(3).map(String.init)
                where ip != host && MovedPC.isHomeAddress(ip) && !alternatives.contains(ip) {
                alternatives.append(ip)
            }
        }
        return .success((host, UInt16(rawPort), scan.map { PairingStore.reference($0.hostId) } ?? token, scan, alternatives))
    }
}

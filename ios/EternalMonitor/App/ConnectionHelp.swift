import Foundation
import Network

/// Only a single colon or a bracketed IPv6 literal introduces a port.
/// Leave bare IPv6 intact, even when its last group looks like a port.
enum ManualAddress: Equatable {
    case ready(host: String, port: UInt16)
    case choose(host: String, pasted: UInt16, current: UInt16)
    /// `invalidPastedPort`: the port after the address, not the Port field.
    case empty, invalidAddress, invalidPort, invalidPastedPort

    init(_ address: String, port field: String) {
        let input = address.trimmingCharacters(in: .whitespacesAndNewlines)
        let field = field.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !input.isEmpty else { self = .empty; return }
        guard !input.contains(where: { "/?#@".contains($0) }) else { self = .invalidAddress; return }
        let host: String
        var pasted: String?
        // Keep the pairing-code explanation for the two groups of three
        // digits Windows shows. ConnectionManager rejects it before dialing.
        if ConnectionProblem.typedAddress(input) == .pairingCodeAsAddress {
            host = input.filter { !$0.isWhitespace }
        } else if input.hasPrefix("["), let close = input.firstIndex(of: "]") {
            host = String(input[input.index(after: input.startIndex)..<close])
            let suffix = input[input.index(after: close)...]
            guard IPv6Address(host) != nil, suffix.isEmpty || suffix.first == ":" else {
                self = .invalidAddress
                return
            }
            if !suffix.isEmpty { pasted = String(suffix.dropFirst()) }
        } else if input.filter({ $0 == ":" }).count == 1, let separator = input.firstIndex(of: ":") {
            host = String(input[..<separator])
            pasted = String(input[input.index(after: separator)...])
        } else {
            host = input
            if host.contains(":"), IPv6Address(host) == nil { self = .invalidAddress; return }
        }
        // "studio.local: 9876", or a colon with nothing after it.
        pasted = pasted?.trimmingCharacters(in: .whitespaces)
        if pasted?.isEmpty == true { pasted = nil }
        guard !host.isEmpty, !host.contains(where: { $0.isWhitespace || "[]".contains($0) }) else {
            self = .invalidAddress
            return
        }
        func valid(_ value: String) -> UInt16? {
            guard value.utf8.allSatisfy({ (48...57).contains($0) }), let port = UInt16(value), port > 0 else { return nil }
            return port
        }
        guard let port = valid(pasted ?? field) else {
            self = pasted == nil ? .invalidPort : .invalidPastedPort
            return
        }
        if pasted != nil, let current = valid(field), current != 9876, current != port {
            self = .choose(host: host, pasted: port, current: current)
        } else {
            self = .ready(host: host, port: port)
        }
    }
}

/// No addresses or host names. The card and feedback use the same result.
/// A timeout alone is never evidence of a firewall block.
enum ConnectionHelp: String, Equatable {
    case visible = "pc_visible"
    case otherNetwork = "other_network"
    case offline = "no_network"
    case pathUnavailable = "path_unavailable"
    case usb = "usb_no_reply"
    case localNetwork = "local_network_denied"
    case noPicture = "no_picture"

    static func timeout(watch: PCReturn?, host: String, port: UInt16, path: MovedPC.Path?) -> Self? {
        guard let path, ["wifi", "wired"].contains(path.kind), let route = path.route,
              let local = MovedPC.onSubnet(host, over: route) else { return nil }
        if local && watch?.isListed(host: host, port: port) == true { return .visible }
        if !local && watch?.listedFact == "no" { return .otherNetwork }
        return nil
    }

    static func forProblem(_ problem: ConnectionProblem?) -> Self? {
        switch problem {
        case .wifiOff: return .offline
        case .noNetwork: return .pathUnavailable
        case .usbFailed, .noReply(usb: true): return .usb
        case .localNetworkBlocked: return .localNetwork
        case .noPicture: return .noPicture
        default: return nil
        }
    }

    var title: String {
        switch self {
        case .visible: return "We found your PC, but it didn't answer"
        case .otherNetwork: return "Check the network first"
        case .offline: return "Your \(DeviceNoun.current) is offline"
        case .pathUnavailable: return "Check the network connection"
        case .usb: return "Your PC didn't answer over USB"
        case .localNetwork: return ConnectionProblem.localNetworkBlocked.title
        case .noPicture: return "Your PC answered, but no picture arrived"
        }
    }

    var detail: String {
        switch self {
        case .visible: return "Open Stream in EternalMonitor on your PC. Look for a firewall warning and choose Fix it if offered. Then try again."
        case .otherNetwork: return "This address looks like it's on another network. Join the same network as your PC, then scan the QR code on its Stream page."
        case .offline, .pathUnavailable: return "Join the same Wi-Fi network as your PC, or use a USB cable."
        case .usb: return "Open EternalMonitor on your PC, then unplug the cable and plug it in again. If that doesn't help, open Apple Devices on your PC and check that it shows your \(DeviceNoun.current). If asked, tap Trust on your \(DeviceNoun.current)."
        case .localNetwork: return ConnectionProblem.localNetworkBlocked.detail
        case .noPicture: return ConnectionProblem.noPicture.detail
        }
    }

    var evidence: String {
        switch self {
        case .visible: return "PC listed at the tried address on the same network. No reply."
        case .otherNetwork: return "PC not listed. Address outside the local subnet."
        case .offline: return "No usable network path on the \(DeviceNoun.current)."
        case .pathUnavailable: return "The \(DeviceNoun.current) couldn't reach that address. Network state unconfirmed."
        case .usb: return "USB connection failed. Check Apple Devices on the PC."
        case .localNetwork: return "\(DeviceNoun.system) denied Local Network access."
        case .noPicture: return "No complete picture reached the \(DeviceNoun.current)."
        }
    }
}

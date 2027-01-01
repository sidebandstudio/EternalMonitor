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

/// What this iPad found out about a PC that didn't answer. No addresses or
/// host names. The screen (`Trouble`) and feedback use the same result.
/// A timeout alone is never evidence of a firewall block.
enum ConnectionHelp: String, Equatable {
    case visible = "pc_visible"
    case unlisted = "pc_unlisted"
    case virtualAddress = "possible_virtual_address"
    case otherNetwork = "other_network"
    case offline = "no_network"
    case mobileData = "mobile_data"
    case pathUnavailable = "path_unavailable"
    case usb = "usb_no_reply"
    case localNetwork = "local_network_denied"
    case noPicture = "no_picture"
    /// No complete starting picture arrived, even if smaller delta frames did.
    case videoLost = "video_lost"
    case videoNotDecoded = "video_not_decoded"

    static func missingPicture(_ frames: FrameAssembler.Counters, isUSB: Bool,
                               sentVideo: Bool, assembledFrames: Int) -> Self {
        if frames.keyframesComplete > 0 { return .videoNotDecoded }
        if !isUSB, frames.missingKeyframe || (sentVideo && assembledFrames == 0) { return .videoLost }
        return .noPicture
    }

    static func timeout(watch: PCReturn?, host: String, port: UInt16, path: MovedPC.Path?,
                        homeAddress: (String) -> Bool = MovedPC.isHomeAddress) -> Self? {
        if path?.kind == "cellular", homeAddress(host) { return .mobileData }
        guard let path, ["wifi", "wired"].contains(path.kind), let route = path.route,
              let local = MovedPC.onSubnet(host, over: route) else { return nil }
        if local && watch?.isListed(host: host, port: port) == true { return .visible }
        if watch?.listedFact == "no" {
            if local { return .unlisted }
            if let ip = IPv4Address(host)?.rawValue,
               (ip[0] == 100 && (64...127).contains(ip[1])) || ip.prefix(3) == Data([192, 168, 56])
                || ip.prefix(3) == Data([10, 0, 2]) { return .virtualAddress }
            if homeAddress(host) { return .otherNetwork }
        }
        return nil
    }

    static func forProblem(_ problem: ConnectionProblem?) -> Self? {
        switch problem {
        case .wifiOff: return .offline
        case .noNetwork: return .pathUnavailable
        case .usbFailed, .noReply(usb: true): return .usb
        case .localNetworkBlocked: return .localNetwork
        case .otherNetwork: return .otherNetwork
        case .noPicture: return .noPicture
        default: return nil
        }
    }

    var evidence: String {
        switch self {
        case .unlisted: return "Address on the local network. PC not listed."
        case .virtualAddress: return "Address outside the local subnet, in a range also used by virtual networks."
        case .visible: return "PC listed at the tried address on the same network. No reply."
        case .otherNetwork: return "PC not listed. Address outside the local subnet."
        case .offline: return "No usable network path on the \(DeviceNoun.current)."
        case .mobileData: return "The \(DeviceNoun.current) uses mobile data. The address is one of a home network."
        case .pathUnavailable: return "The \(DeviceNoun.current) couldn't reach that address. Network state unconfirmed."
        case .usb: return "USB connection failed."
        case .localNetwork: return "\(DeviceNoun.system) denied Local Network access."
        case .noPicture: return "No complete picture reached the \(DeviceNoun.current)."
        case .videoLost: return "The PC sent video. No complete keyframe reached the \(DeviceNoun.current)."
        case .videoNotDecoded: return "A complete keyframe arrived, but no picture was decoded."
        }
    }
}

import Foundation

/// Why the PC and this iPad could not connect, when their versions differ, and
/// which side must update. Uses what the handshake already carries: the
/// protocol range this app sends in HELLO2 and the protocol a rejecting host
/// reports in HELLO_ACK's accepted_version (2 for every 0.2 and 0.3 host).
enum VersionMismatch: Equatable {
    case iPadOlder
    case pcOlder
    /// A v0.1.x host, which has no in-app update.
    case pcLegacy

    static func classify(hostProtocol: UInt8, iPadMin: UInt8, iPadMax: UInt8) -> VersionMismatch? {
        if hostProtocol > iPadMax { return .iPadOlder }
        if hostProtocol < iPadMin { return .pcOlder }
        return nil
    }

    /// For the support log; `Trouble` words it for the screen.
    var message: String {
        switch self {
        case .iPadOlder: return "The iPad app is older than the PC's: they can't connect"
        case .pcOlder: return "EternalMonitor on the PC is older than this app: they can't connect"
        case .pcLegacy: return "EternalMonitor on the PC is too old to connect"
        }
    }

    /// Used when the host gave no usable version.
    static var unknownMessage: String { L("This app and EternalMonitor on your computer are different versions. Update both, then try again.") }
}

import Foundation
import Network

/// What stopped a connection. `Trouble` says it in plain words, with the one
/// thing to do about it; the technical detail stays in the support log.
enum ConnectionProblem: Equatable {
    /// Nothing came back from the address (PC closed, asleep, other network,
    /// blocked by a firewall or the router).
    case noReply(usb: Bool)
    /// The saved address didn't answer, and Bonjour found the PC at this
    /// new one, which didn't answer either.
    case noReplyAtNewAddress(String)
    /// The PC answered, but no picture could be shown.
    case noPicture
    /// This iPad could not open its side of the connection.
    case receiverNotReady
    case badAddress(String)
    /// The typed address is a six-digit number: the pairing code.
    case pairingCodeAsAddress
    /// Nothing answered at a home network address ending in .1, which is
    /// usually the router.
    case routerAddress
    case noNetwork
    /// iPadOS called the path unsatisfied for want of any usable network:
    /// Wi-Fi is off, or joined to no network.
    case wifiOff
    case localNetworkBlocked
    /// This iPad has a network, and the PC's address isn't on it.
    case otherNetwork
    case couldNotConnect
    /// The cable connection failed after it had opened.
    case usbFailed
    /// A live session stopped: heartbeats ran out or the cable came out.
    case lost(LostReason)
    case reconnecting(attempt: Int, of: Int)
    case reconnectFailed
    case pcEndedSession
    /// The PC ended the session on an error: it stopped hearing this iPad (a
    /// Wi-Fi stall) or hit a problem of its own. Nobody stopped the stream.
    case pcEndedSessionOnError
    /// The PC said it is going to sleep.
    case pcAsleep
    /// The PC said it is shutting down, restarting or signing out.
    case pcPoweringOff
    /// The PC is streaming to another device, or still to this iPad's cable.
    case pcBusy
    /// The PC stopped the stream to install an update and restarts on it.
    case pcUpdating(UpdateWait)
    /// The PC answered but isn't streaming. This iPad keeps asking and
    /// connects as soon as it is.
    case pcNotStreaming(StreamWait)
    /// The PC answered, but Windows won't let it capture its screen from the
    /// graphics card EternalMonitor runs on, as on some laptops with two.
    case pcGraphicsCard(PCGraphicsCard)
    /// The PC takes none of this iPad's keys, as after Remove there.
    case notRecognized
    /// Nobody answered the typed code the private way, and nothing says that
    /// the PC knows it.
    case mayBeOlder
    /// The PC paired and then didn't know the key it had just made.
    case notPaired
    /// Something answers for a PC this iPad connected to privately as a
    /// version from before that does.
    case pcWentBack
    /// A PC on the cable, by its name, that this iPad isn't paired with.
    case newPC(String)
    /// This iPad can't read its pairings or keys.
    case pairingsUnreadable

    enum StreamWait: Equatable {
        /// Someone clicked Stop on the PC.
        case stopped
        case restarting
        /// The PC stopped after repeated errors, for the reason it gave (a
        /// token; one this iPad doesn't know is no reason).
        case failed(String)

        /// What the PC's answer means, if it is one of these.
        init?(_ status: HelloStatus, reason: String) {
            switch status {
            case .stopped: self = .stopped
            case .restarting: self = .restarting
            case .failed: self = .failed(reason)
            default: return nil
            }
        }

        /// The PC's reason for `.failed`, in words, if this iPad knows it.
        static func failedReason(_ token: String) -> String.LocalizationValue? {
            switch token {
            case "capture": return "Capturing the screen kept failing."
            case "encoder": return "Making the video kept failing."
            case "transport": return "Sending the video kept failing."
            case "secure_desktop": return "It shows the lock screen or a permission prompt."
            case "display_changing": return "Windows is changing the display."
            case "no_display": return "None of its screens are on."
            case "unsupported_gpu": return "Windows won't share the screen from this graphics card."
            case "too_many_capture_apps": return "Another app is recording or sharing the screen."
            case "session_disconnected": return "Nobody is signed in to Windows right now."
            case "driver_not_responding": return "The graphics driver isn't responding."
            case "locked": return "It is locked."
            default: return nil
            }
        }
    }

    /// What this iPad does while the PC updates.
    enum UpdateWait: Equatable {
        /// Automatic attempts are running or about to.
        case reconnecting
        /// Auto-reconnect is off: the user connects again.
        case manual
        /// Every automatic attempt ran out.
        case notBack
    }

    enum LostReason: Equatable {
        case pcStoppedResponding
        case cableUnplugged
        case usbTurnedOff
    }

    /// This iPad's own network is what stands in the way.
    var isAboutTheNetwork: Bool {
        switch self {
        case .noNetwork, .wifiOff, .localNetworkBlocked, .otherNetwork: return true
        default: return false
        }
    }

    /// It is about the cable, which needs no network.
    var isAboutTheCable: Bool {
        switch self {
        case .noReply(usb: true), .usbFailed, .lost(.cableUnplugged): return true
        default: return false
        }
    }

    /// The PC said so, or showed it: no guess of this iPad replaces it.
    var isAnswer: Bool {
        switch self {
        case .noPicture, .pcEndedSession, .pcAsleep, .pcPoweringOff, .pcBusy, .pcUpdating, .pcNotStreaming, .pcGraphicsCard,
             .notRecognized, .notPaired, .mayBeOlder, .pcWentBack, .newPC, .pairingsUnreadable:
            return true
        default: return false
        }
    }

    /// Why a connect attempt timed out, from how far it got.
    /// A PC that accepted the handshake did answer: no picture after that is
    /// a problem on the PC (screen capture or video encoding), not the network.
    static func timeout(listenerReady: Bool, helloAttempts: Int, handshakeDone: Bool,
                        datagramsReceived: Int, isUSB: Bool, host: String = "") -> ConnectionProblem {
        if handshakeDone { return .noPicture }
        if !listenerReady || helloAttempts == 0 { return .receiverNotReady }
        if datagramsReceived > 0 { return .noPicture }
        if !isUSB && isRouterAddress(host) { return .routerAddress }
        return .noReply(usb: isUSB)
    }

    /// A problem with the typed address found before connecting. The pairing
    /// code would otherwise be read as a numeric IPv4 address that never answers.
    static func typedAddress(_ host: String) -> ConnectionProblem? {
        let text = host.filter { !$0.isWhitespace }
        return text.count == 6 && text.allSatisfy({ ("0"..."9").contains($0) }) ? .pairingCodeAsAddress : nil
    }

    /// A private IPv4 address ending in .1, where home routers sit. A PC can
    /// have one, so this only changes the advice once nothing answered.
    static func isRouterAddress(_ host: String) -> Bool {
        guard host.split(separator: ".").count == 4, let bytes = IPv4Address(host)?.rawValue, bytes.count == 4,
              bytes[3] == 1 else { return false }
        return bytes[0] == 10 || (bytes[0] == 172 && (16...31).contains(bytes[1])) || (bytes[0] == 192 && bytes[1] == 168)
    }

    /// The banner once automatic reconnecting gives up. A last attempt that
    /// failed for a specific reason keeps that advice; otherwise the PC just
    /// never answered.
    static func afterReconnecting(lastAttempt: ConnectionProblem?) -> ConnectionProblem {
        switch lastAttempt {
        case .localNetworkBlocked, .noNetwork, .wifiOff, .badAddress, .usbFailed, .noPicture, .pcBusy, .pcEndedSession,
             .pcEndedSessionOnError, .pcUpdating, .pcGraphicsCard:
            return lastAttempt ?? .reconnectFailed
        default:
            return .reconnectFailed
        }
    }

    /// The failure a reconnect cycle keeps after one more attempt. While the
    /// PC updates it turns sessions away (Busy), then stops answering until
    /// the new version starts; neither replaces the update as the reason.
    static func kept(_ kept: ConnectionProblem?, after attempt: ConnectionProblem?) -> ConnectionProblem? {
        // The cable came out or failed: that this iPad has no Wi-Fi either
        // isn't what to do something about.
        if kept?.isAboutTheCable == true, attempt?.isAboutTheNetwork == true { return kept }
        if case .pcUpdating = kept, [.pcBusy, .noReply(usb: false), .pcEndedSession, .pcEndedSessionOnError].contains(attempt) {
            return kept
        }
        return afterReconnecting(lastAttempt: attempt) != .reconnectFailed ? attempt : kept
    }

    /// The problem a goodbye from the PC leaves. Only an update sends
    /// `hostShuttingDown`; the PC sends `error` when it stopped hearing this
    /// iPad, so that one must not say someone stopped the stream.
    static func pcGoodbye(_ reason: ByeReason) -> ConnectionProblem {
        switch reason {
        case .hostShuttingDown: return .pcUpdating(.reconnecting)
        case .error: return .pcEndedSessionOnError
        case .userDisconnect, .hostDisconnected, .superseded, .appBackground: return .pcEndedSession
        case .hostSleeping: return .pcAsleep
        case .hostPoweringOff: return .pcPoweringOff
        }
    }

    /// The problem to show when no automatic attempt will run (Auto-reconnect
    /// is off): it must not promise a reconnect.
    var withoutReconnecting: ConnectionProblem {
        if case .pcUpdating = self { return .pcUpdating(.manual) }
        return self
    }

    /// The problem to show once every automatic attempt ran out.
    var afterTheCycle: ConnectionProblem {
        if case .pcUpdating = self { return .pcUpdating(.notBack) }
        return self
    }

    /// What a link failure means for the user. The raw error stays in the
    /// support log; nothing here shows it.
    static func linkFailure(_ error: LinkError, isUSB: Bool, host: String) -> ConnectionProblem {
        // The cable is a local tunnel: Wi-Fi, DNS and Local Network don't apply.
        if isUSB { return .usbFailed }
        if error.kind == .localNetworkDenied { return .localNetworkBlocked }
        if error.pathUnsatisfied { return .wifiOff }
        if let nw = error.underlying as? NWError {
            switch nw {
            case .dns(let code):
                // kDNSServiceErr_PolicyDenied: Local Network access is off.
                return code == -65570 ? .localNetworkBlocked : .badAddress(host)
            case .posix(let code) where offline.contains(code):
                return .noNetwork
            default:
                break
            }
        }
        if let posix = error.underlying as? POSIXError, offline.contains(posix.code) { return .noNetwork }
        switch error.kind {
        case .resolve: return .badAddress(host)
        case .pathUnavailable: return .noNetwork
        default: return .couldNotConnect
        }
    }

    /// This iPad's own network is down. No route to a host or network
    /// (EHOSTUNREACH, ENETUNREACH) usually means the PC is asleep or
    /// elsewhere while Wi-Fi works, so it gets the general advice.
    private static let offline: Set<POSIXErrorCode> = [.ENETDOWN]
}

/// Connect attempts in a row that one PC answered and that ended without a
/// picture. A PC on 0.3.1 or 0.3.2 in Second screen mode answers, then can
/// take longer than this iPad waits to send its first picture, and every new
/// attempt restarts its second screen; on 0.3.1 that restart also closes the
/// cable a few seconds in. Over the cable the PC connects again by itself a
/// second later, so without a limit the attempts never end and the PC's
/// screen blinks with each one.
struct NoPictureStreak: Equatable {
    /// Attempts that start by themselves stop at this many attempts without
    /// a picture. One more attempt lets a PC that was only slow the first
    /// time (a busy PC, a second screen that starts once) show its picture;
    /// a second one means it fails the same way every time.
    static let limit = 2

    /// A PC by its pairing token, which it keeps across restarts and gives
    /// over Wi-Fi and the cable alike. With pairing off it gives none, so
    /// the name it gave, or its address if it gave none either.
    enum PC: Equatable {
        case paired(Data)
        case named(String)
    }

    /// The PC that answered.
    private(set) var pc: PC?
    /// Where that PC last answered over Wi-Fi, as "address:port". The cable
    /// doesn't say where the PC is on Wi-Fi, so an answer over it keeps this.
    private(set) var address: String?
    private(set) var timeouts = 0
    /// Attempts at that PC without a picture in this series, those before a
    /// Try again too.
    private(set) var failures = 0
    /// That PC answered and sent no picture in this series.
    var answeredWithoutPicture: Bool { failures > 0 }

    var stopsReconnecting: Bool { timeouts >= Self.limit }

    /// The PC `name` with pairing token `pairingToken` answered at `address`
    /// (nil over the cable). Another PC starts a new series.
    mutating func answered(by name: String, pairingToken: Data, at address: String?) {
        let pc: PC = PairingStore.valid(pairingToken) ? .paired(pairingToken)
            : .named(name.isEmpty ? address ?? "USB" : name)
        if pc != self.pc {
            self = NoPictureStreak()
            self.pc = pc
        }
        if let address { self.address = address }
    }

    /// The attempt the PC answered ended without a picture: the timeout
    /// fired, or the PC closed the connection first.
    mutating func endedWithoutPicture() {
        guard pc != nil else { return }
        timeouts += 1
        failures += 1
    }

    /// The problem to show for a timeout at `address` (nil over the cable).
    /// A PC that answered there earlier in the series and is silent now is
    /// most likely restarting EternalMonitor, so it keeps the advice about
    /// the picture.
    func shown(_ problem: ConnectionProblem, at address: String?) -> ConnectionProblem {
        switch problem {
        case .noReply(usb: false), .routerAddress:
            return answeredWithoutPicture && address != nil && address == self.address ? .noPicture : problem
        default:
            return problem
        }
    }

    /// Try again: the user starts a new count. The PC still answered before.
    mutating func restartCount() {
        timeouts = 0
    }
}

/// What the USB cable card says for each listener status.
enum USBStatusText {
    /// `appleDevicesUnreachable`: when this iPad last connected, the PC
    /// couldn't reach Apple's USB service. That was one sample, and a host
    /// may leave the capability out for other reasons, so the card gives
    /// it as what happened and what to try, not as the current state.
    static func describe(_ status: String, appleDevicesUnreachable: Bool = false) -> String {
        switch status {
        case "USB: off": return L("Off. Turn on to connect with a cable.")
        case "USB: waiting for a cable" where appleDevicesUnreachable:
            return L("Last time, your PC couldn't reach Apple Devices. Open it on the PC, or get it from the Microsoft Store.")
        case "USB: waiting for a cable", "USB: disconnected": return L("Plug in the cable and open EternalMonitor on your PC.")
        case "USB: connecting": return L("Connecting over the cable…")
        case "USB: unavailable": return L("The cable can't be used right now. Wi-Fi still works.")
        default:
            if status.hasPrefix("USB: connected to ") {
                let name = String(status.dropFirst("USB: connected to ".count))
                return L("Connected to \(name) over the cable.")
            }
            return status
        }
    }
}

/// Which screen Windows won't let the PC capture from its graphics card, as
/// its heartbeats say.
enum PCGraphicsCard: Equatable {
    /// The screen it mirrors.
    case screen
    /// The main screen, in Second screen mode after the second screen
    /// failed to start.
    case secondScreen

    /// From a heartbeat's notice; nil for any other.
    init?(notice: UInt8) {
        switch notice {
        case Heartbeat.noticeUnsupportedGPU: self = .screen
        case Heartbeat.noticeSecondScreenUnsupportedGPU: self = .secondScreen
        default: return nil
        }
    }

    /// What the iPad says while it waits, and over a held picture.
    var short: String {
        switch self {
        case .screen: return L("Your PC can't share its screen from its current graphics card. Check the PC.")
        case .secondScreen:
            return L("The second screen didn't start, and your PC can't share its main screen from its current graphics card. Check the PC.")
        }
    }
}

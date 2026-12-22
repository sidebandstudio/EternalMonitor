import Foundation
import Network

/// A connection problem told in plain words: what happened, what to do, and
/// the button that does it. The technical detail stays in Connection details
/// and the support log.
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
        /// The PC's Stream page says the same.
        static func failedReason(_ token: String) -> String? {
            switch token {
            case "capture": return "Capturing your screen kept failing"
            case "encoder": return "Encoding the video kept failing"
            case "transport": return "Sending the video kept failing"
            case "secure_desktop": return "Your PC is showing the lock screen or a permission prompt"
            case "display_changing": return "Windows is changing the display"
            case "no_display": return "No display is on"
            case "unsupported_gpu": return "Windows won't share this screen from the graphics card EternalMonitor uses"
            case "too_many_capture_apps": return "Another app is recording or sharing your screen"
            case "session_disconnected": return "This Windows session is disconnected"
            case "driver_not_responding": return "The graphics driver isn't responding"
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

    enum Action: Equatable {
        case retry
        case openSettings
    }

    var title: String {
        switch self {
        case .noReply(usb: false): return "Your PC didn't answer"
        case .noReply(usb: true): return "Your PC didn't answer over the cable"
        case .noReplyAtNewAddress: return "Your PC didn't answer at its new address"
        case .noPicture: return "Your PC answered, but no picture arrived"
        case .receiverNotReady: return "This \(DeviceNoun.current) couldn't start the connection"
        case .badAddress: return "That address doesn't look right"
        case .pairingCodeAsAddress: return "That looks like the pairing code, not the PC's address"
        case .routerAddress: return "That looks like your router's address, not your PC's"
        case .noNetwork: return "This \(DeviceNoun.current) isn't connected to a network"
        case .wifiOff: return "Wi-Fi is off"
        case .localNetworkBlocked: return "Local Network is turned off for EternalMonitor"
        case .couldNotConnect: return "Couldn't connect to your PC"
        case .usbFailed: return "The connection over the cable stopped"
        case .lost(.pcStoppedResponding): return "Lost the connection to your PC"
        case .lost(.cableUnplugged): return "The USB cable was disconnected"
        case .lost(.usbTurnedOff): return "USB connections were turned off"
        case .reconnecting: return "Reconnecting to your PC…"
        case .reconnectFailed: return "Couldn't reconnect to your PC"
        case .pcEndedSession: return "Your PC ended the session"
        // Also what a PC that restarts by itself sends: true for both.
        case .pcEndedSessionOnError: return "The connection to your PC ended"
        case .pcAsleep: return "Your PC went to sleep"
        case .pcPoweringOff: return "Your PC is shutting down or signing out"
        case .pcBusy: return "Your PC is already streaming to another device"
        case .pcUpdating(.reconnecting), .pcUpdating(.manual): return "Your PC is updating EternalMonitor"
        case .pcUpdating(.notBack): return "Your PC hasn't come back from its update yet"
        case .pcNotStreaming(.stopped): return "Your PC isn't streaming"
        case .pcNotStreaming(.restarting): return "Your PC is restarting the stream…"
        case .pcNotStreaming(.failed): return "Your PC stopped streaming after repeated errors"
        case .pcGraphicsCard(.screen): return "Your PC can't share its screen from its current graphics card"
        case .pcGraphicsCard(.secondScreen): return "The second screen didn't start, and your PC can't share its main screen"
        }
    }

    var detail: String {
        switch self {
        case .noReply(usb: false):
            return "Check that EternalMonitor is open on the PC and says Ready for your iPad, that the PC is awake, "
                + "and that both are on the same Wi-Fi, not a guest network. If all of that is right, Windows Firewall "
                + "or security software on the PC may be blocking EternalMonitor: run the PC installer again, or connect with a USB cable."
        case .noReplyAtNewAddress(let address):
            return "This \(DeviceNoun.current) found your PC on the network at a new address, \(address), but EternalMonitor didn't answer there. "
                + "Check that the PC says Ready for your iPad. If it does, Windows Firewall or security software on the PC "
                + "may be blocking EternalMonitor: run the PC installer again, or connect with a USB cable."
        case .noReply(usb: true):
            return "Check that EternalMonitor and Apple Devices are both open on the PC, then unplug the cable and plug it in again."
        case .noPicture:
            return "Open Stream in EternalMonitor on your PC. If you're using Second screen, choose Mirror my screen "
                + "(Main display (mirror) in 0.3.1) and try again. If you're already mirroring, click Restart on the Stream page."
        case .receiverNotReady:
            return "Close EternalMonitor on this \(DeviceNoun.current) and open it again."
        case .badAddress(let host):
            return "This \(DeviceNoun.current) couldn't find \"\(host)\". Type the Address exactly as the PC window shows it, for example 192.168.1.20."
        case .pairingCodeAsAddress:
            return "Type the Address shown in the EternalMonitor window on the PC, for example 192.168.1.20. "
                + "This \(DeviceNoun.current) asks for the pairing code after it connects."
        case .routerAddress:
            return "Addresses ending in .1 usually belong to the Wi-Fi router. Type the Address shown in the "
                + "EternalMonitor window on the PC, for example 192.168.1.20."
        case .noNetwork, .wifiOff:
            return "Turn on Wi-Fi and join the same network as your PC, or connect with a USB cable."
        case .localNetworkBlocked:
            return "\(DeviceNoun.system) is stopping this app from reaching your PC over Wi-Fi. "
                + Self.localNetworkSteps(then: "Try again") + " A USB cable works without this setting."
        case .couldNotConnect:
            return "Check that this \(DeviceNoun.current) and your PC are on the same Wi-Fi and that EternalMonitor is open on the PC, then try again."
        case .usbFailed:
            return "Keep EternalMonitor and Apple Devices open on the PC, unlock this \(DeviceNoun.current), then unplug the cable and plug it in again."
        case .lost(.pcStoppedResponding):
            return "The PC may have gone to sleep, closed EternalMonitor, or lost its network. Wake the PC, check EternalMonitor is open, then try again."
        case .lost(.cableUnplugged):
            return "Plug the cable back in. This \(DeviceNoun.current) reconnects by itself."
        case .lost(.usbTurnedOff):
            return "Turn on Allow USB connections in Settings to use the cable again."
        case .reconnecting(let attempt, let total):
            return "Attempt \(attempt) of \(total). Keep EternalMonitor open on the PC."
        case .reconnectFailed:
            return "Check that the PC is awake and EternalMonitor is open on it, then try again."
        case .pcEndedSession:
            return "Someone clicked Stop on the PC, changed a setting that restarts the stream, or closed EternalMonitor. Try again when the PC says Ready for your iPad."
        case .pcEndedSessionOnError:
            return "The connection to your PC dropped, or the PC ran into a problem. Tap Try again to reconnect."
        case .pcAsleep:
            return "Wake the PC, then tap Try again."
        case .pcPoweringOff:
            return "Tap Try again once the PC is on, someone has signed in, and EternalMonitor is open."
        case .pcUpdating(.reconnecting):
            return "This \(DeviceNoun.current) reconnects when it's back. If it doesn't, check that EternalMonitor opened again on the PC, then try again."
        case .pcUpdating(.manual):
            return "Tap Try again once EternalMonitor has opened again on the PC."
        case .pcUpdating(.notBack):
            return "Check that EternalMonitor opened again on the PC, then try again. Windows may still be waiting for you to approve the update there."
        case .pcBusy:
            // The other device may be either kind.
            return DeviceNoun.isPhone ? "Disconnect the other device first, then try again."
                : "Disconnect the other iPad first, then try again."
        case .pcNotStreaming(.stopped):
            return "Click Start streaming in EternalMonitor on the PC. This \(DeviceNoun.current) connects as soon as it starts."
        case .pcNotStreaming(.restarting):
            return "This \(DeviceNoun.current) connects as soon as it's back."
        case .pcNotStreaming(.failed(let token)):
            let start = "Click Start streaming in EternalMonitor on the PC to try again. This \(DeviceNoun.current) connects as soon as it starts."
            return StreamWait.failedReason(token).map { "\($0). \(start)" } ?? start
        case .pcGraphicsCard(.screen):
            return "Windows won't let EternalMonitor share the screen from the graphics card it runs on. "
                + "The EternalMonitor window on the PC says how to switch it. Then try again."
        case .pcGraphicsCard(.secondScreen):
            return "Windows won't let EternalMonitor share the PC's main screen from the graphics card it runs on, "
                + "so it can't mirror it instead. The EternalMonitor window on the PC says how to switch the card. Then try again."
        }
    }

    /// Where Local Network is turned on, then the button to tap. The
    /// switch is on the app's own Settings page (Open Settings) once iPadOS
    /// has asked for it, and always in Privacy & Security.
    static func localNetworkSteps(then button: String) -> String {
        "Tap Open Settings and turn on Local Network, or go to Settings > Privacy & Security > Local Network "
            + "and turn on EternalMonitor. Then tap \(button)."
    }

    /// Whether the card offers Report this problem. Not on cards that only
    /// say what is happening or what the user did: a reconnect or an update
    /// still under way, the cable pulled out, USB turned off, the PC busy
    /// with another device, or the pairing code typed as the address.
    var canReport: Bool {
        switch self {
        case .reconnecting, .pcUpdating(.reconnecting), .pcUpdating(.manual),
             .lost(.cableUnplugged), .lost(.usbTurnedOff), .pcBusy, .pairingCodeAsAddress,
             .pcNotStreaming(.stopped), .pcNotStreaming(.restarting), .pcAsleep, .pcPoweringOff:
            return false
        default:
            return true
        }
    }

    var actions: [Action] {
        switch self {
        case .localNetworkBlocked: return [.openSettings, .retry]
        case .reconnecting, .lost(.cableUnplugged), .lost(.usbTurnedOff), .receiverNotReady, .pairingCodeAsAddress,
             .pcNotStreaming: return []
        default: return [.retry]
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
        case .userDisconnect, .superseded, .appBackground: return .pcEndedSession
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
    /// That PC answered and sent no picture in this series.
    private(set) var answeredWithoutPicture = false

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
        answeredWithoutPicture = true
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
            // A problem: stays English, like the other problem text.
            return "Last time this \(DeviceNoun.current) connected, your PC couldn't reach Apple Devices. If the cable doesn't connect, "
                + "open Apple Devices on the PC, or install it from the Microsoft Store. Wi-Fi still works."
        case "USB: waiting for a cable": return DeviceNoun.worded(L("Plug this iPad into your PC. Keep Apple Devices open on the PC."))
        case "USB: disconnected": return L("Paused. Tap Connect USB to use the cable again.")
        case "USB: connecting": return L("Connecting over the cable…")
        // A problem: stays English, like the other problem text.
        case "USB: unavailable": return "The cable can't be used right now. Wi-Fi still works."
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

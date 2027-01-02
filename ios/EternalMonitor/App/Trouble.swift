import SwiftUI

/// Text for a screen: in the app's language, or in English for a report.
struct Phrase: Equatable {
    let key: String.LocalizationValue
    /// The computer it is about, for the right word on the screen.
    var kind: Computer.Kind?
    init(_ key: String.LocalizationValue) { self.key = key }
    var text: String { L(key, on: kind) }
    var english: String {
        DeviceNoun.worded(String(localized: key, bundle: LanguageStore.english, locale: Locale(identifier: "en")))
    }
}

/// What a connect screen says when something is in the way: what happened,
/// then one thing to do.
struct Trouble: Equatable {
    enum Action: Equatable {
        case wake, enableInput, retry, useCable, useWiFi, openSettings, editAddress, updateThisApp, pairAgain, pair, connect, forgetPC, forgetAll, scan
    }

    /// The first instruction uses the usual detail. Further ones apply
    /// only when discovery and the route support them.
    var download = false
    var stepSymbol: String?
    var nextStep: Phrase?
    let symbol: String
    /// Without the PC's name, as a report says it.
    private(set) var title: Phrase
    private(set) var detail: Phrase
    /// What else it may be, for a PC that connects only privately.
    private(set) var hint: Phrase?
    /// What this iPad is waiting for, while it connects by itself.
    var waiting: Phrase?
    /// The one main button. None while nothing but waiting helps.
    var action: Action?
    /// A second way forward, such as retrying without granting input.
    private(set) var otherwise: Action?
    /// The PC this is about, and the title with its name.
    private(set) var pc: Computer?
    private var named: Phrase?
    /// What it is, also where nothing says its name.
    private(set) var kind: Computer.Kind?

    var shownTitle: String { (named ?? title).text }

    /// The symbol without a PC of its own, for the corner of the PC's picture.
    var badge: String { symbol == Self.noAnswer ? "exclamationmark.triangle" : symbol }
    private static let noAnswer = "desktopcomputer.trianglebadge.exclamationmark"

    /// `named`: the title with the name of the PC it is about.
    private init(_ symbol: String, _ title: String.LocalizationValue, _ detail: String.LocalizationValue,
                 waiting: String.LocalizationValue? = nil, action: Action? = .retry, otherwise: Action? = nil,
                 pc: Computer? = nil, named: ((String) -> String.LocalizationValue)? = nil) {
        self.symbol = symbol
        self.title = Phrase(title)
        self.detail = Phrase(detail)
        self.waiting = waiting.map(Phrase.init)
        self.action = action
        self.otherwise = otherwise
        if let pc, let named {
            self.pc = pc
            self.named = Phrase(named(pc.inText))
        }
    }

    /// `help`: what this iPad found out about a PC that didn't answer. `pc`:
    /// the PC, if this iPad knows it. `known`: it was used before. `comesBack`: this iPad
    /// connects by itself once the PC is there. No Try again is needed then,
    /// unless nothing asks the PC meanwhile (`tryAgain`). `cable`: the PC was
    /// on the cable. `again`: it sent no picture before either. `isPrivate`:
    /// whether only a private connection will do.
    init(_ problem: ConnectionProblem, help: ConnectionHelp? = nil, pc: Computer? = nil, known: Bool = true,
         firstTry: Bool = false, wake: ConnectionManager.WakeState? = nil, onlyDeck: Bool = false, comesBack: Bool = false,
         tryAgain: Bool = false, cable: Bool = false, again: Bool = false, isPrivate: Bool = false) {
        let waiting: String.LocalizationValue? = !comesBack ? nil : pc.map { "Waiting for \($0.inText)" } ?? "Waiting for your PC"
        let retry: Action? = comesBack && !tryAgain ? nil : .retry
        switch problem {
        case .noReply(usb: false) where help == .virtualAddress:
            self.init("network", "This may be a VPN or virtual address",
                      "Try the Wi-Fi or Ethernet address shown in EternalMonitor on your computer.", action: .editAddress)
            stepSymbol = "number"
        case .noReply(usb: false) where help == .otherNetwork, .otherNetwork:
            self.init("wifi", "That address is outside this network",
                      "Join the Wi-Fi your PC is on. Then come back here.", waiting: waiting, action: .openSettings)
            stepSymbol = "wifi"
            nextStep = Phrase("Check the address shown in EternalMonitor on your computer.")
        case .noReply(usb: false) where help == .mobileData:
            self.init("antenna.radiowaves.left.and.right", "You're using mobile data",
                      "Join the Wi-Fi your PC is on. Then come back here.", action: .openSettings)
        case .noNetwork:
            self.init("wifi.slash", "We can't reach that address", "Join the Wi-Fi your PC is on. Then come back here.",
                      waiting: waiting, action: .openSettings)
            stepSymbol = "wifi"
            nextStep = Phrase("Check the address shown in EternalMonitor on your computer.")
        case .wifiOff:
            self.init("wifi.slash", "This iPad isn't on Wi-Fi", "Join the Wi-Fi your PC is on. Then come back here.",
                      waiting: waiting, action: .openSettings)
        case .noReply(usb: false) where help == .visible, .noReplyAtNewAddress:
            let step: String.LocalizationValue = switch pc?.kind {
            case .windows: "Look at EternalMonitor on your PC. If it warns about the firewall, choose Fix it."
            case .mac: retry == nil ? "EternalMonitor should be open there" : "Open EternalMonitor on your PC, then try again."
            case nil: "On Windows, open EternalMonitor. If you see a firewall warning, choose Fix it."
            }
            self.init(Self.noAnswer, "Your computer is listed but didn't answer", step, waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) is listed but didn't answer" })
            if pc?.kind != .mac {
                stepSymbol = "shield"
                nextStep = Phrase("In EternalMonitor on Windows, open Help and choose Check connection.")
            }
        case .noReply(usb: false) where firstTry && !known:
            self.init("desktopcomputer", "Is EternalMonitor open on your computer?",
                      "If you need the app, get it on your computer at eternalmonitor.dev.", action: .editAddress)
            download = true
        case .noReply(usb: false) where help == .unlisted:
            self.init(Self.noAnswer, "We can't reach that PC",
                      "Wake it up, and check that EternalMonitor is open.", waiting: waiting,
                      action: known ? retry : .editAddress, pc: pc, named: { "\($0) isn't answering" })
            stepSymbol = "desktopcomputer"
            nextStep = Phrase("Guest Wi-Fi can keep devices apart. Try your main Wi-Fi or a cable.")
        case .noReply(usb: false) where !known:
            self.init(Self.noAnswer, "We can't reach that PC",
                      "Check the address, and that EternalMonitor is open on the PC.", waiting: waiting, action: .editAddress)
        // A private PC that did answer over the cable isn't the cable's trouble.
        case .noReply(usb: true) where isPrivate,
             .noReply(usb: false), .lost(.pcStoppedResponding), .reconnectFailed, .reconnecting:
            self.init(Self.noAnswer, "Your PC isn't answering",
                      "Wake it up, and check that EternalMonitor is open.", waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) isn't answering" })
        case .pcAsleep:
            self.init("moon.zzz", "Your PC went to sleep",
                      comesBack ? "Press a key on it. We'll connect as soon as it wakes." : "Press a key on it, then try again.",
                      waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) went to sleep" })
        case .pcPoweringOff:
            self.init("power", "Your PC is shutting down",
                      comesBack ? "We'll connect once it's back and EternalMonitor is open."
                          : "Turn it on and open EternalMonitor, then try again.",
                      waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) is shutting down" })
        case .localNetworkBlocked:
            self.init("gearshape", "One switch is off",
                      "In Settings, turn on Local Network for EternalMonitor. Then come back here.", action: .openSettings)
        case .noReply(usb: true), .usbFailed:
            self.init("cable.connector", "The cable isn't working yet",
                      "Open EternalMonitor on your PC. Then unplug the cable and plug it in again.",
                      waiting: waiting, action: retry, otherwise: .useWiFi)
        case .lost(.cableUnplugged):
            self.init("cable.connector.slash", "The cable came out", "Plug it back in and we'll carry on.",
                      waiting: comesBack ? "Waiting for the cable" : nil, action: comesBack ? nil : .retry, otherwise: .useWiFi)
        case .lost(.usbTurnedOff):
            // Try again would only answer the cable, which is off.
            self.init("cable.connector.slash", "The cable is turned off", "To use it again, tap Use a cable.",
                      waiting: waiting, action: .useCable)
        case .noPicture where help == .videoLost:
            self.init("rectangle.slash", "Your PC answered, but no picture came",
                      "The picture got lost on the way to this iPad. Use a cable, or try another Wi-Fi network.",
                      pc: pc, named: { "\($0) answered, but no picture came" })
        case .noPicture where help == .videoNotDecoded:
            self.init("rectangle.slash", "Your PC answered, but no picture came",
                      "Video arrived but couldn’t play. Restart EternalMonitor on both devices, then try again.",
                      pc: pc, named: { "\($0) answered, but no picture came" })
        case .noPicture where again:
            self.init("rectangle.slash", "Your PC answered, but no picture came",
                      "Close EternalMonitor on your PC and open it again. Then try again.",
                      pc: pc, named: { "\($0) answered, but no picture came" })
        case .noPicture:
            self.init("rectangle.slash", "Your PC answered, but no picture came",
                      "Open EternalMonitor on your PC, then try again.",
                      pc: pc, named: { "\($0) answered, but no picture came" })
        case .pcGraphicsCard(.screen):
            self.init("rectangle.slash", "Your PC can't share its screen yet",
                      "Windows won't share it from this graphics card. EternalMonitor on the PC shows how to change it.",
                      waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) can't share its screen yet" })
        case .pcGraphicsCard(.secondScreen):
            self.init("rectangle.slash", "The second screen didn't start",
                      "Windows won't share the PC's screen from this graphics card. EternalMonitor on the PC shows how to change it.",
                      waiting: waiting, action: retry)
        case .receiverNotReady:
            self.init("exclamationmark.triangle", "Something went wrong on this iPad",
                      "Close EternalMonitor here and open it again.", action: nil)
        case .badAddress(let address):
            self.init("questionmark.circle", "We can't find that address",
                      "Check \(address) against the address on your PC.", action: .editAddress)
        case .pairingCodeAsAddress:
            self.init("questionmark.circle", "That's the code, not the address",
                      "Type the address your PC shows, like 192.168.1.20. We'll ask for the code after that.", action: .editAddress)
        case .routerAddress:
            self.init("questionmark.circle", "That looks like your router",
                      "Type the address your PC shows, like 192.168.1.20.", action: .editAddress)
        case .couldNotConnect:
            self.init("exclamationmark.triangle", "We couldn't connect",
                      "Open EternalMonitor on your PC, then try again.")
        case .pcEndedSession where cable:
            // The PC leaves a cable alone from here on.
            self.init("stop.circle", "It was stopped on your PC",
                      "To carry on, connect again on your PC, or unplug the cable and plug it in again.",
                      pc: pc, named: { "It was stopped on \($0)" })
        case .pcEndedSession:
            self.init("stop.circle", "It was stopped on your PC", "Try again when you want your screen back.",
                      pc: pc, named: { "It was stopped on \($0)" })
        case .pcEndedSessionOnError:
            self.init("exclamationmark.triangle", "The connection ended", "Try again to carry on where you were.")
        case .tabletNeedsInput:
            self.init("hand.tap", "Graphics tablet needs touch controls",
                      onlyDeck ? "Switch from Deck to Graphics tablet and let touch control your computer."
                          : "To keep touch off, choose Mirror or Second screen on your computer, then try again.",
                      action: .enableInput, otherwise: onlyDeck ? nil : .retry)
        case .pcBusy:
            self.init("rectangle.on.rectangle", "Your PC is busy with another screen",
                      "Disconnect that one first, then try again.",
                      pc: pc, named: { "\($0) is busy with another screen" })
        case .pcUpdating(.reconnecting) where comesBack:
            self.init("arrow.triangle.2.circlepath", "Your PC is updating EternalMonitor",
                      "We'll connect as soon as it's back.", waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) is updating EternalMonitor" })
        case .pcUpdating(.reconnecting), .pcUpdating(.manual):
            self.init("arrow.triangle.2.circlepath", "Your PC is updating EternalMonitor",
                      "Try again once EternalMonitor is open on it.",
                      pc: pc, named: { "\($0) is updating EternalMonitor" })
        case .pcUpdating(.notBack):
            self.init("arrow.triangle.2.circlepath", "Your PC isn't back from its update yet",
                      "See if the PC is asking you to allow it, then try again.", waiting: waiting,
                      pc: pc, named: { "\($0) isn't back from its update yet" })
        case .pcNotStreaming(.stopped):
            self.init("play.circle", "Your PC isn't sharing its screen",
                      "Start it again in EternalMonitor on the PC. We'll connect as soon as it does.", waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) isn't sharing its screen" })
        case .pcNotStreaming(.restarting):
            self.init("arrow.triangle.2.circlepath", "Your PC is starting again",
                      "We'll connect as soon as it's back.", waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) is starting again" })
        case .pcNotStreaming(.failed("locked")):
            self.init("lock", "Your PC is locked", "Unlock it to pair this iPad over the cable.", waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) is locked" })
        case .pcNotStreaming(.failed(let token)):
            let reason = ConnectionProblem.StreamWait.failedReason(token).map { L($0) }
            self.init("exclamationmark.triangle", "Your PC had to stop sharing its screen",
                      reason.map { "\($0) Start it again in EternalMonitor on the PC." }
                          ?? "Start it again in EternalMonitor on the PC. We'll connect as soon as it does.",
                      waiting: waiting, action: retry,
                      pc: pc, named: { "\($0) had to stop sharing its screen" })
        case .notRecognized:
            self.init("lock.slash", "This PC doesn't recognize this iPad",
                      cable ? "It may have been removed there. Pair it again only if this is your PC."
                          : "It may have been removed there, or somebody else is signed in on that PC. To pair it again, type the code your PC shows.",
                      action: .pairAgain,
                      pc: pc, named: { "\($0) doesn't recognize this iPad" })
        case .notPaired:
            self.init("lock.slash", "Pairing didn't work", "Your PC didn't keep it. Restart EternalMonitor there, then pair again.",
                      action: .pairAgain)
        case .notPrivate(let name):
            self.init("lock.slash", "Connect to this PC?",
                      "The connection isn't private: others on your network could look on. Update EternalMonitor on the PC to make it private.",
                      action: .connect,
                      pc: Computer.clean(name).map { Computer(name: $0) }, named: { "Connect to \($0)?" })
        case .newPC(let name):
            self.init("cable.connector", "Pair with this PC?",
                      "This iPad doesn't know the PC on the cable. Pair only with a PC you trust.", action: .pair,
                      pc: Computer.clean(name).map { Computer(name: $0) }, named: { "Pair with \($0)?" })
        case .pairingsUnreadable:
            self.init("exclamationmark.triangle", "This iPad can't read its paired PCs",
                      "Restart the iPad and try again. If that doesn't help, forget your paired PCs. Then pair again with the code your PC shows.",
                      otherwise: .forgetAll)
        }
        // The one on the cable isn't the one it was looking for.
        if case .newPC = problem {} else { isAbout(pc?.kind) }
        // A listing already points the user to Check connection.
        let listed = problem == .noReply(usb: false) && help == .visible
        if let wake, wake != .ready || !listed {
            switch wake {
            case .ready:
                if problem == .pcAsleep {
                    detail = Phrase("If it doesn't wake, press a key on your computer.")
                }
                action = .wake
                otherwise = .retry
            case .waiting:
                self = Trouble("moon.zzz", "Trying to wake your computer", "This can take up to a minute.",
                               waiting: pc.map { "Waiting for \($0.inText)" } ?? "Waiting for your PC", action: nil)
            case .timedOut:
                self = Trouble("moon.zzz", "No answer after a minute", "Wake your computer, then try again.")
            case .failed:
                self = Trouble("wifi.slash", "Couldn't send the wake request", "Wake your computer, then try again.")
            }
            if isPrivate, wake == .timedOut || wake == .failed {
                otherwise = .forgetPC
                isAbout(pc?.kind)
            }
            return
        }
        // Not while this iPad still tries after a drop.
        switch problem {
        case .lost, .reconnecting: return
        default: guard isPrivate, symbol == Self.noAnswer else { return }
        }
        if stepSymbol != nil {
            otherwise = .forgetPC
            return
        }
        hint = Phrase("If it was set up again or went back to an older version, forget this PC here, then pair it again. If it's another PC with the same name, rename one of them or update the one with the older version.")
        hint?.kind = kind
        (action, otherwise) = (.retry, .forgetPC)
    }

    private mutating func isAbout(_ kind: Computer.Kind?) {
        self.kind = kind
        title.kind = kind
        detail.kind = kind
        waiting?.kind = kind
    }

    /// Not when the question is about the PC on the cable, when that is the
    /// one thing to do, or when it is the cable that doesn't work.
    var offersCable: Bool { action != .enableInput && action != .pair && action != .useCable && otherwise != .useWiFi }

    /// The PC and this app are different versions.
    init(_ mismatch: VersionMismatch, pc: Computer? = nil) {
        switch mismatch {
        case .iPadOlder:
            self.init("arrow.up.circle", "This app needs an update", "Update it here, then connect again.", action: .updateThisApp)
        case .pcOlder:
            self.init("arrow.up.circle", "Your PC needs an update",
                      "Click Update now in EternalMonitor on the PC. You can also get it from eternalmonitor.dev.",
                      pc: pc, named: { "\($0) needs an update" })
        case .pcLegacy:
            self.init("arrow.up.circle", "Your PC needs an update",
                      "On the PC, download the new version from eternalmonitor.dev.",
                      pc: pc, named: { "\($0) needs an update" })
        }
        isAbout(pc?.kind)
    }

    /// Anything else that ended a connection, in the words it came with.
    init(message: String, scanFailed: Bool = false) {
        // The code is another computer's than the one tried before.
        self.init("exclamationmark.triangle", "We couldn't connect", "\(message)", action: scanFailed ? .scan : .retry,
                  otherwise: scanFailed ? .editAddress : nil)
    }
}

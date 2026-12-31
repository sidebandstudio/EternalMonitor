import EternalTransportV3
import Foundation
import struct Network.IPv4Address
@preconcurrency import CoreVideo
import QuartzCore
import Combine
import os
import UIKit
#if DEBUG
import notify
#endif

enum ConnectionTarget {
    case udp(host: String, port: UInt16)
    case usb(FramedLink)
}

enum ConnectionState: Equatable {
    case disconnected
    case connecting
    case connected
}

enum DiagnosticLevel: String {
    case info = "INFO"
    case warning = "WARN"
    case error = "ERROR"
}

struct DiagnosticEntry: Identifiable {
    let id = UUID()
    let timestamp = Date()
    let level: DiagnosticLevel
    let category: String
    let message: String
}

struct ConnectionDebugState {
    var attemptID: UUID?
    var host = ""
    var port: UInt16 = 0
    var listenerReadyPort: UInt16?
    var helloAttempts = 0
    var datagramsReceived = 0
    var datagramBytesReceived = 0
    var assembledFrames = 0
    var assembledFrameBytes = 0
    var decodePackets = 0
    var decodedFrames = 0
    var lastDecodedTimestampUs: UInt64 = 0

    mutating func add(_ snapshot: StreamCounters.Snapshot) {
        datagramsReceived += snapshot.datagrams
        datagramBytesReceived += snapshot.datagramBytes
        assembledFrames += snapshot.assembled
        assembledFrameBytes += snapshot.assembledBytes
        decodePackets += snapshot.parsed
    }

    /// For the support log. `handshakeDone` says the PC accepted the session.
    func timeoutSummary(handshakeDone: Bool) -> String {
        if listenerReadyPort == nil {
            return "Receiver never became ready."
        }
        if helloAttempts == 0 {
            return "Listener came up, but HELLO registration never sent."
        }
        if datagramsReceived == 0 {
            if handshakeDone {
                return "Session accepted by \(host):\(port), but no video datagrams arrived."
            }
            return "HELLO sent \(helloAttempts)x to \(host):\(port), but no datagrams came back."
        }
        if assembledFrames == 0 {
            return "Received \(datagramsReceived) datagrams (\(datagramBytesReceived) bytes), but no complete frame was reassembled."
        }
        if decodePackets == 0 {
            return "Reassembled \(assembledFrames) frame payloads, but none could be parsed as FramePacket."
        }
        if decodedFrames == 0 {
            return "Parsed \(decodePackets) packets and assembled \(assembledFrames) payloads, but VideoToolbox produced no frames."
        }
        return "Received \(decodedFrames) decoded frames, but the connection did not transition cleanly."
    }

    /// The timeout line's level. A HELLO no one answered is a warning (a PC
    /// that is off, asleep or elsewhere) unless the PC at this address
    /// accepted a session earlier in this launch.
    func timeoutLevel(handshakeDone: Bool, answeredHereBefore: Bool) -> DiagnosticLevel {
        let unanswered = listenerReadyPort != nil && helloAttempts > 0 && datagramsReceived == 0 && !handshakeDone
        return unanswered && !answeredHereBefore ? .warning : .error
    }
}

@MainActor
final class ConnectionManager: ObservableObject {
    /// Only a private connection carries it: see `cameraWay`.
    let camera: CameraModel
    let microphone: MicCapture
    @Published var state: ConnectionState = .disconnected {
        didSet {
            #if DEBUG
            if state == .connected && oldValue != .connected { UITestProbe.shared.connected() }
            #endif
            if state != .connected, oldValue == .connected { microphone.invalidate() }
            if state == .connected, isSwitchingDeck {
                switchingDeck?.cancel()
                isSwitchingDeck = false
            }
        }
    }
    @Published var fps: Double = 0
    @Published var transportMode: String = "WiFi"
    @Published var connectionError: String?
    /// `connectionError` as a scan left it.
    private var scanError: String?
    /// What is in the way is a code that led nowhere, not a computer.
    var scanFailed: Bool { connectionError != nil && connectionError == scanError }
    /// A connection problem in plain words, with its next action. Shown in
    /// place of `connectionError` when set.
    @Published var problem: ConnectionProblem? {
        didSet { problemChanged() }
    }
    /// An async route lookup belongs only to the card that requested it.
    @Published private(set) var connectionHelp: ConnectionHelp?
    private var problemID = UUID()
    private(set) var firstContact = false
    private var hasReachedComputer = UserDefaults.standard.bool(forKey: "hasReachedComputer")

    private func reachedComputer() {
        guard !hasReachedComputer else { return }
        hasReachedComputer = true
        UserDefaults.standard.set(true, forKey: "hasReachedComputer")
    }
    private var recentAttempts = 0
    /// A paired PC is being watched for and this iPad connects by itself when
    /// the PC shows up on the network (see `PCReturn`).
    @Published private(set) var watchingForPC = false
    /// What the connect screens say about the attempt, from what really
    /// happened: the PC's name, once this iPad knows it, and how far it got.
    @Published private(set) var attemptPCName: String?
    /// The same computer as its owner knows it, for showing.
    var attemptComputer: Computer? { attemptPCName.map(computers.computer) }
    /// The computer that accepted the session.
    var sessionComputer: Computer? { hostInfo.map { computers.computer(attemptPCName ?? $0.hostName) } }
    /// The computer the buttons are from, also while it is away and another
    /// one is asked.
    var deckComputer: Computer? {
        sessionComputer ?? (deck.deck.computer.isEmpty ? attemptComputer : computers.computer(deck.deck.computer))
    }
    /// The name of the PC that was tapped last or answered since, and its
    /// address. Another one may be saved for that address.
    private var knownBy: (address: String, name: String)?
    /// The PC was used or paired before, so it is worth waiting for.
    @Published private(set) var attemptPCKnown = false
    /// The private PCs of its name, if any: it connects sealed or not at all.
    /// These are the ones that `forgetThisPC` forgets.
    @Published private(set) var attemptPrivatePCs: [Id16] = []
    @Published private(set) var pcSeen = false
    /// Bonjour lists the PC being waited for, and it is asked whether it is
    /// back. One that isn't asked can't be noticed, and Try again stays.
    @Published private(set) var isAskingPC = false
    /// The PC answered a while ago and is still there, without a picture.
    @Published private(set) var pictureIsSlow = false
    /// The attempt puts back what was there before, without a tap.
    @Published private(set) var isReturning = false
    private var startingReturn = false
    /// A running session stopped, and this iPad is finding out why.
    @Published private(set) var lostPC: LostPC?
    private var lostCheck: Task<Void, Never>?
    /// The PC of the current or last attempt showed before that it holds its
    /// pairing, so this iPad can ask it again and connect by itself.
    @Published private(set) var attemptPCProves = false
    /// The attempt's address is one of a home network.
    @Published private(set) var attemptIsAtHome = true
    /// Waiting for the cable: the user asked for it, or used it last.
    @Published private(set) var cableWait: CableWait?
    enum CableWait { case asked, returning }
    /// The cable just took over from Wi-Fi.
    @Published private(set) var nowUsingCable = false
    private var cableTookOver = false
    /// The PC whose picture the cable took over, until the cable has one.
    private var wifiBeforeCable: (host: String, port: UInt16)?
    private var cableNotice: Task<Void, Never>?
    /// The link failure classified for the current attempt. A link's close
    /// callback that follows its own failure reports this, not a removed cable.
    private var linkFailure: ConnectionProblem?
    /// Set with `connectionError` when the PC and iPad versions differ.
    @Published var versionMismatch: VersionMismatch?
    @Published var pairingPrompt: PairingModel? { didSet { if pairingPrompt != nil { releasePicture() } } }

    /// HELLO2 feature bits. Every build says it checks for its own updates,
    /// so the PC tells only older iPad apps to update, and that it
    /// understands why a PC isn't streaming and why it went down. It draws
    /// the PC's pointer itself, so pointer motion needs no video frame.
    /// A device that shows only its buttons asks for nothing else.
    nonisolated static func featureCaps(wantsInput: Bool, wantsAudio: Bool, isUSB: Bool, onlyDeck: Bool = false) -> UInt16 {
        if onlyDeck {
            return Hello2.featureDeck | Hello2.featureOnlyDeck | Hello2.featureChecksUpdates
                | Hello2.featureStandbyStatus | Hello2.featurePowerBye | Hello2.featureComputer | Hello2.featureWake
        }
        return (wantsInput ? Hello2.featureWantsInput : 0) | (wantsAudio ? Hello2.featureWantsAudio : 0)
            | (isUSB ? 0 : Hello2.featureSupportsNack | Hello2.featureMediaSize) | Hello2.featureChecksUpdates
            | Hello2.featureStandbyStatus | Hello2.featurePowerBye | Hello2.featureTablet | Hello2.featureLiveHostCaps
            | Hello2.featureScreenControls | Hello2.featureDeviceSettings | Hello2.featureComputer | Hello2.featureWake | Hello2.featureDeck
            | (E2E.drawsPointer ? Hello2.featureDrawsPointer : 0)
    }
    private var awaitingPairing = false
    /// The PC answered that it isn't streaming; the attempt waits for it.
    private var waitingForStream = false
    private var explicitPairingToken: Data?
    /// Untried addresses of one tapped service or private invitation.
    private var alternatives: [String] = []
    /// Silence and a route failure can arrive together. Even a finished
    /// search belongs to this attempt until it ends.
    private var movedLookup: Task<Void, Never>?
    /// A failed link is closed while its search finishes behind the card.
    private var searchBehindCard: UUID?
    var failedAddress: String? {
        guard problem == .couldNotConnect || problem == .noNetwork,
              !debugState.host.isEmpty, transportMode != "USB" else { return nil }
        return debugState.host
    }
    /// See `unansweredScan`.
    private var scannedKey: (address: String, key: Data, scan: Invitation?, at: Date)?
    /// As long as a PC shows one QR code.
    private static let scanSeconds = 600.0
    private let pairingStore: PairingStore
    /// The keys for PCs with a sealed connection.
    private let privateKeys: any KeyStore
    private let computers: ComputerNames
    @Published private(set) var diagnostics: [DiagnosticEntry] = []
    /// Live stream health for the HUD, recomputed at the 4 Hz flush.
    @Published private(set) var stats = StreamStats()
    /// Host heartbeats/frames stopped arriving; the frozen frame is stale.
    @Published private(set) var signalLost = false {
        didSet { if signalLost { microphone.invalidate() } }
    }
    /// The PC's screen, as this iPad may change it.
    @Published private(set) var screen = ScreenControls() { didSet { watchTheChange() } }
    /// The PC couldn't do what was asked, for as long as the iPad says so.
    @Published private(set) var screenFailure: ScreenControls.Failure?
    private var screenFailureTask: Task<Void, Never>?
    private var modeChangeTask: Task<Void, Never>?
    private var changeWatch: Task<Void, Never>?
    /// Frames still arrive, but the picture has been held for over a second
    /// waiting for the keyframe that replaces a lost frame.
    @Published var pictureRestoring = false
    /// The pictures come late because the Wi-Fi is weak (see ``WeakWiFi``).
    @Published var wifiIsWeak = false
    /// The PC is locked or shows a permission prompt, so it can't capture and
    /// the picture is held. Its heartbeats say so until capture works again.
    @Published var pcLocked = false {
        didSet { if pcLocked { microphone.invalidate() } }
    }
    /// The Mac isn't allowed to show its screen yet; its picture says so.
    @Published var macNeedsScreenRecording = false
    @Published private(set) var linuxScreenNotice: UInt8?
    /// The PC has no display turned on, so there is nothing to capture and
    /// the picture is held. Its heartbeats say so until one comes back.
    @Published var pcNoDisplay = false
    /// The PC's heartbeats say Windows won't let it capture from its
    /// graphics card, and which screen.
    @Published var pcGraphicsCard: PCGraphicsCard?
    /// The PC's heartbeats counted video frames sent this attempt.
    private var pcSentVideo = false
    /// The PC is restarting its stream and kept this session, and no new
    /// frame has come for `Timing.restartNoticeSeconds`. The first new frame
    /// clears it.
    @Published private(set) var pcRestarting = false
    /// When the last frame was decoded, by the system uptime clock.
    private(set) var lastFrameAt: TimeInterval?
    /// Shows the restarting pill once the picture has been held long enough.
    private var restartNoticeTask: Task<Void, Never>?
    /// Second screen needs Windows 11, so the PC mirrors its main screen.
    /// Its heartbeats say so for a few seconds after the session starts.
    @Published var secondScreenNeedsWindows11 = false
    /// Nonzero while an automatic reconnect cycle is running.
    @Published private(set) var reconnectAttempt = 0

    /// Settled on the Connect screen: no attempt under way, no reconnect
    /// cycle waiting between attempts, and no problem card or error. An
    /// error such as a version mismatch says what to do, so it stays in view.
    var isIdleOnConnect: Bool {
        state == .disconnected && problem == nil && connectionError == nil && reconnectAttempt == 0
    }
    /// Decoded video dimensions in pixels — the touch relay maps gestures
    /// through the same aspect-fit rect the renderer draws.
    @Published private(set) var videoSize: CGSize = .zero
    /// Whether the host relays input in this session. It follows the switch,
    /// except with a PC from before `HelloAck.hostCapDeviceSettings`: that
    /// one hears of it only when the session starts.
    @Published private(set) var sessionWantsInput = false
    @Published private(set) var sessionDrawingMode = false
    /// This session was asked for the buttons alone, without a picture.
    @Published private(set) var sessionWantsOnlyDeck = false
    /// From the screen to nothing but buttons or back, until the computer is
    /// there again.
    @Published private(set) var isSwitchingDeck = false
    private var switchingDeck: Task<Void, Never>?
    /// The chosen frame rate the PC knows of.
    @Published private(set) var sessionFrameRate = UserDefaults.standard.frameRatePreference()
    @Published private(set) var sessionWantsAudio = false
    /// What this session's PC was told last: whether this device plays its sound.
    private var soundTold: Bool?
    @Published private(set) var audioStats = AudioStats()
    /// The host's HELLO_ACK identity (name, negotiated timing) for Settings.
    @Published private(set) var hostInfo: ControlChannel.SessionInfo?
    /// Why the session isn't sealed. Nil also while this iPad doesn't know
    /// sealed sessions itself.
    @Published private(set) var notPrivate: NotPrivate?
    /// The one-time feedback card's progress, kept in UserDefaults.
    @Published private(set) var feedbackAsk = FeedbackAsk()
    /// The question about a GitHub star, and whether the star was tapped.
    @Published private(set) var starAsk = StarAsk()
    /// When a stream with a picture was ended here, until something else
    /// happens to the connection. Nobody who lost one is asked anything.
    @Published private(set) var streamEndedHere: Date?
    /// When the current session's first frame arrived.
    private var streamingSince: Date?
    /// The host's live stream parameters — from the ACK, then refreshed by
    /// every heartbeat (so ABR bitrate changes and codec switches show up).
    @Published private(set) var hostStreamConfig: StreamConfig?

    @Published private(set) var usbStatus = "USB: waiting for a cable"
    /// A PC left the USB capability out of its HELLO_ACK: when it was
    /// sampled, that PC couldn't reach Apple's USB service. Kept only for
    /// the PC at that target, and only until `until`; see `USBStatusText`.
    struct AppleDevicesSighting: Equatable {
        static let lifetime: TimeInterval = 30 * 60
        /// "host:port" of the PC over Wi-Fi, or "USB".
        let target: String
        let at: Date
        let until: Date

        func applies(now: Date) -> Bool { now >= at && now < until }
    }
    /// Cleared when it expires, so an idle Connect screen drops the hint too.
    @Published private(set) var appleDevicesUnreachable: AppleDevicesSighting?
    private var appleDevicesExpiry: Task<Void, Never>?
    /// The wall clock for the Apple Devices sighting. Tests replace it.
    var now: () -> Date = { Date() }
    /// Hears, from each accepted HELLO_ACK, whether the PC is older than 0.3.4.
    var oldPCPrompt = OldPCPrompt.shared
    private var mediaLink: (any MediaLink)?
    private var privateConnection: PrivateConnection?
    /// What the person decided, for the next attempt over Wi-Fi.
    private var decision = PrivateConnection.Decision.none
    /// The PC on the cable that the person was asked about, and then paired
    /// with, for the next attempt over it.
    private var cablePC: Id16?
    /// What the person was asked last.
    private var lastQuestion: ConnectionProblem?
    private var cableDecision = PrivateConnection.Decision.none
    private var usbListener: USBListener?
    private var isForeground = true
    /// The PC's calls over the cable aren't answered. The listener stays
    /// open and holds the PC's link without a word: it says that a cable is
    /// in, and the PC, whose call was taken, doesn't call again.
    private var usbPaused = false
    private var heldCable: FramedLink?
    private var heldCableTask: Task<Void, Never>?
    /// A cable is in, paused: the first screen offers it.
    @Published private(set) var cableIsIn = false
    /// From when on, by the uptime clock, a call over the paused cable means
    /// that the cable is back. None while the PC's link is held.
    private var cableBackFrom: TimeInterval?
    /// The cable stopped after attempts without a picture. Such a PC closes
    /// and opens its links by itself, so only the user starts it again.
    private var usbStoppedForNoPicture = false
    /// The PC turned the cable down: it isn't answered until the hold ends
    /// (see `CableHold`). Busy refusals in a row set the wait.
    private var cableHold: CableHold?
    /// The line that was held for it ended at the other end: the cable came
    /// out, or that PC closed.
    private var cableWentOut = false
    private var cableBusyInARow = 0
    private var cableHoldTask: Task<Void, Never>?
    private let currentAttempt = OSAllocatedUnfairLock<UUID?>(initialState: nil)
    private var frameAssembler: FrameAssembler?
    private var controlChannel: ControlChannel?
    private(set) var videoDecoder: VideoDecoder?
    private var audioPlayer: AudioPlayer?
    private var audioPreference: Bool?
    private var timeoutTask: Task<Void, Never>?
    /// When `timeoutTask` fires, in system uptime.
    private var timeoutDeadline: TimeInterval?
    private var statsFlushTask: Task<Void, Never>?
    /// Hot-path counters written on the link queue and drained at 4 Hz — the
    /// old per-datagram MainActor Task (~2 per datagram, ~2,800 hops/s at
    /// 1080p60) throttled the whole receive path.
    private var streamCounters = StreamCounters()
    private(set) var debugState = ConnectionDebugState()
    // Whether we've already granted the one-time timeout extension that fires when datagrams
    // start arriving (so a slow/jittery network gets a fresh window to finish reassembly+decode).
    private var didExtendTimeout = false
    private var waitedForFirstRestart = false
    /// No-picture timeouts in a row at one PC; at the limit, attempts that
    /// start by themselves stop.
    private var noPictureStreak = NoPictureStreak()
    /// "host:port" of each PC that accepted a session in this launch.
    private var acceptedAddresses = Set<String>()
    /// System uptime when the current attempt started, and when its PC
    /// accepted the session, for the support log's timings.
    private var attemptStartedAt: TimeInterval = 0
    private var sessionAcceptedAt: TimeInterval?
    private var firstFrameAt: TimeInterval?
    /// When the HELLO2 the next summary describes was started: the attempt's
    /// start, or the latest pairing code's.
    private var summaryStartedAt: TimeInterval = 0
    /// The latest nonces that have their summary.
    private var summarizedNonces: [UInt32] = []

    /// The buttons this device shows for the computer.
    let deck = DeckModel()
    /// What a squeeze of the Pencil opens.
    let quickMenu = QuickMenuModel()
    let frameSlot = FrameSlot()
    /// The PC's pointer, drawn by `MetalView` when the PC sends it apart.
    let pointerOverlay = PointerOverlay()
    /// Lets hot-path closures reach the CURRENT control channel without
    /// retaining self (rebuilt each connect).
    private let controlChannelBox = ControlChannelBox()
    private var fpsCounter = FPSCounter()
    // Frame measurements are published with the other HUD stats at 4 Hz.
    private var lagMs: Double = 0
    private var weakWiFi = WeakWiFi()
    private var lastTarget: (host: String, port: UInt16)?
    private var livenessTimeoutUs: UInt64 = 3_000_000
    /// Since when the PC's graphics card is no longer in the way of the
    /// picture this attempt still waits for (see `waitForGraphicsCard`).
    private var graphicsCardFreeAt: TimeInterval?
    /// The PC's last heartbeat said that it is restarting its stream.
    private var saysItRestarts = false
    // The normal heartbeat can beat the first keyframe after a restart.
    private var restartDuringHold = false
    // Keep asking on live heartbeats until the control channel can send
    // one resume for this hold, even if the last decoder retry was recent.
    private var deferredStall: UUID?
    private var degradedSinceUs: UInt64?
    private var reconnectTask: Task<Void, Never>?
    /// The automatic reconnect cycle allowed to write state. A cycle checks
    /// this after every wait and stops once a newer cycle, or a connection
    /// the user or a cable started, has replaced it.
    private var reconnectCycleID: UUID?
    /// The classified failure the current cycle shows if every attempt fails.
    private var reconnectFailure: ConnectionProblem?
    private var prevCounters = FrameAssembler.Counters()
    /// True when backgrounding ended a live session — foregrounding may resume it.
    private var resumeOnForeground = false
    /// That session was over the cable.
    private var resumeByCable = false
    private var backgroundGoodbyeTask: UIBackgroundTaskIdentifier = .invalid

    static let connectionTimeoutSeconds: UInt64 = 10

    /// Connect and reconnect timing. The app uses the defaults, with the
    /// first-picture wait the update manifest may set (10–20 s); tests pass
    /// shorter ones when they create the manager, and may shorten them once
    /// a session streams, so a slow machine's first connect isn't cut off.
    struct Timing {
        var connectTimeoutSeconds = Double(RemoteConfig.launch.firstFrameTimeoutSeconds
            ?? Int(ConnectionManager.connectionTimeoutSeconds))
        var reconnectGraceSeconds = 2.0
        var reconnectBackoffSeconds: (Int) -> Double = { attempt in Double(min(1 << (attempt - 1), 15)) }
        var appleDevicesNoteSeconds = AppleDevicesSighting.lifetime
        /// How long video the PC says it sent may go missing before the
        /// next no-video step (see `NoVideoFallback`).
        var noVideoStepSeconds = 1.5
        /// How long the cable goes unanswered after the given number of
        /// Busy refusals in a row (see `CableHold`).
        var cableBusyHoldSeconds: (Int) -> Double = CableHold.busySeconds
        /// Waits out a cable hold. Tests replace it to end the wait when
        /// they choose.
        var cableHoldSleep: (Double) async -> Void = { try? await Task.sleep(for: .seconds($0)) }
        /// How long the picture is held through a PC's stream restart before
        /// the iPad says so. A quick restart shows nothing.
        var restartNoticeSeconds = 1.5
        /// How long after the PC that didn't answer shows up on the network
        /// it is asked, so a few Bonjour updates count as one.
        var pcReturnDebounceSeconds = 1.0
        /// How often a listing of the PC that hasn't proved the pairing yet
        /// is asked again while the card is up.
        var pcReturnProbeSeconds = 5.0
        /// How long the "didn't answer" card watches for the PC.
        var pcReturnLimitSeconds: TimeInterval = 180
        /// How long a PC that said it is going down is left alone: it still
        /// answers while it closes.
        var pcGoingDownSeconds = 10.0
        var wakeLimitSeconds = 60.0
        /// How long a PC that answered may take before the iPad says so.
        var slowPictureSeconds = 4.0
        /// The pause between two rounds of asking a PC that went away.
        var reconnectAskSeconds = 1.0
        /// How long an attempt waits for its look for the PC at another
        /// address, when that outlasts its own wait (see `MovedPC.lookupSeconds`).
        var movedLookupSeconds = MovedPC.lookupSeconds
        /// A PC calls again a second after its link closed. Over a paused
        /// cable, a call after this long means that the cable went out and in
        /// again, or that someone asked for this iPad on the PC.
        var cableOutSeconds = 2.5
        /// The same once this app is open again. A PC whose cable stayed in
        /// can take about five seconds to call then.
        var cableOutAtOpeningSeconds = 7.0
        /// How long the PC has to answer that this iPad is disconnected. An
        /// older one never does.
        var cableAnswerSeconds = 1.0
        /// How long the PC on the cable has to call again after a change of
        /// mode, before Wi-Fi is tried.
        var cableModeSeconds = 6.0
        /// How long a PC may restart its stream once its graphics card is no
        /// longer in the way.
        var restartAfterCardSeconds = ScreenControls.secondsWhileBusy
        /// How long the PC has to be back in its new mode, on either link.
        var modeChangeSeconds = ScreenControls.secondsToChange
        /// How long the sentence about a change that didn't work shows.
        var screenFailureSeconds = 6.0
        /// How long the note shows after the PC turned touch or Drawing mode
        /// on, and after it went off.
        var noteOnSeconds = 6.0
        var noteOffSeconds = 3.0
        /// How long "Now using the cable" shows.
        var cableNoticeSeconds = 4.0
    }
    var timing: Timing
    /// The Wi-Fi link to a host's port. Tests pass a fake one, or replace it
    /// to fail a lookup without asking DNS.
    var makeUDPLink: (UInt16) -> any MediaLink
    /// Looks for PCs with Bonjour, given the service name wanted. Tests
    /// replace it.
    var findPCs: (String) async -> [DiscoveredHost] = { await MovedPC.find($0) }
    /// Which addresses a saved PC may move from and to. Tests on loopback
    /// widen it.
    var homeAddress: (String) -> Bool = MovedPC.isHomeAddress
    /// How this iPad reaches an address. Tests replace it.
    var localRoute: (String, UInt16) async -> MovedPC.Route? = { await MovedPC.route(to: $0, port: $1) }
    /// The same, with the path's kind, for the support log. Tests replace it.
    // The Connect screen's completed discovery result can explain a first
    // attempt too. An unpaired PC never enters the automatic retry watch.
    weak var discoveryForHelp: NetworkScanner?
    var logPath: (String, UInt16) async -> MovedPC.Path? = { await MovedPC.path(to: $0, port: $1) }
    /// Where the iPad sends to reach a PC address it was given. Tests on
    /// loopback point the addresses a fake signs at other fakes.
    var dialAddress: (String, UInt16) -> (host: String, port: UInt16) = { ($0, $1) }
    /// How many pictures a second the screen can show. Tests replace it.
    var maximumFPS: (UIScreen) -> Int = { $0.maximumFramesPerSecond }
    /// "host:port" of each address picked from Bonjour's list in this
    /// launch. Saved entries keep the mark once they show a picture.
    private var foundAddresses = Set<String>()
    /// A saved PC that didn't answer at its address and showed it is the
    /// same PC at another.
    private struct Move {
        let from: (host: String, port: UInt16)
        let name: String
        /// Its pairing token, which the PC proved it holds.
        var token: Data
        /// The PC's video didn't arrive at `from`; it still answers there.
        var noVideo = false
    }
    /// The move the next attempt makes, and the one the current attempt made.
    private var pendingMove: Move?
    private var attemptMove: Move?
    /// The PC's video didn't arrive at the address asked for before, and did
    /// at another: the next attempt goes there first, and back to the address
    /// asked for (kept here) if the PC doesn't answer there.
    private var pendingRedirect: (host: String, port: UInt16)?
    private var attemptRedirect: (host: String, port: UInt16)?
    /// Cancel also stops the proof at startup or before trying a
    /// remembered address, including any pending local route lookup.
    private var redirectCheck: Task<Void, Never>?
    /// The current session's no-video steps, with a PC that takes them, and
    /// the step whose result isn't known yet, as its log line names it.
    private var noVideoFallback: NoVideoFallback?
    private var noVideoStep: String?
    /// The media size the current session runs at, when smaller than the
    /// PC's own; whether a step this session asked for it, rather than the
    /// size kept for this path; and where it is kept (see `NoVideoSizes`).
    private var sessionMediaSize: UInt16?
    private var mediaSizeFromStep = false
    private var mediaSizeKey: NoVideoSizes.Key?
    /// Watches Bonjour for the PC that didn't answer. Tests pass a fake.
    var makePCBrowser: () -> any PCBrowser = { BonjourPCBrowser() }
    /// The PC watched for, its search (stopped in the background), the
    /// task asking its listings, and the time limit.
    private var pcReturn: PCReturn? {
        didSet {
            let asking = pcReturn?.candidates.isEmpty == false
            if isAskingPC != asking { isAskingPC = asking }
        }
    }
    private var pcReturnBrowser: (any PCBrowser)?
    private var pcReturnPaused = false
    private var pcReturnTry: Task<Void, Never>?
    private var pcReturnLimit: Task<Void, Never>?
    private var pcReturnRetry: Task<Void, Never>?
    /// The time limit ended the last watch. A new watch clears it.
    private var pcReturnExpired = false
    /// Listings aren't asked before this.
    private var pcReturnQuietUntil: Date?
    /// The PC an automatic try's session must be, for the next attempt and
    /// the current one. The PC proved the pairing just before; a PC gives
    /// the pairing back only when it is new, so the session must give the
    /// saved PC's name, when this iPad knows it, and no other pairing.
    private struct ExpectedPC {
        let pairing: Data
        let name: String?
        /// The PC answered and couldn't show the pairing, which wasn't sent
        /// to it: it may have been reset, so it may ask for its code.
        var mayAskForCode = false

        func accepts(_ info: ControlChannel.SessionInfo) -> Bool {
            (!PairingStore.valid(info.authToken) || info.authToken == pairing) && (name == nil || info.hostName == name)
        }
    }
    private var pendingPC: ExpectedPC?
    private var attemptPC: ExpectedPC?
    /// The automatic try is starting: the attempt it starts doesn't end the watch.
    private var startingPCReturnTry = false

    init(timing: Timing = Timing(), udpReceiver: @escaping (UInt16) -> any MediaLink = { UDPReceiver(port: $0) },
         pairingStore: PairingStore? = nil, computers: ComputerNames? = nil, privateKeys: any KeyStore = KeychainPairingStorage.privateKeys,
         camera: CameraModel? = nil, microphone: MicCapture? = nil) {
        self.camera = camera ?? .make()
        self.microphone = microphone ?? .make()
        self.privateKeys = privateKeys
        self.timing = timing
        self.makeUDPLink = udpReceiver
        self.pairingStore = pairingStore ?? .shared
        self.computers = computers ?? .shared
        connectQuickMenu()
    }

    private var quickMenuPlaces: AnyCancellable?

    /// The menu has what the computer says is in it, and nothing without it.
    private func connectQuickMenu() {
        quickMenuPlaces = deck.$deck.map(\.pencil).combineLatest(deck.$isConnected, deck.$pictures) { buttons, isConnected, pictures in
            isConnected ? QuickMenuNames.places(buttons ?? [], pictures) : []
        }
            .removeDuplicates()
            .sink { [weak self] places in MainActor.assumeIsolated { self?.quickMenu.places = places } }
        quickMenu.run = { [weak self] place, at in self?.draw(.place(place.id), at: at) }
        quickMenu.perform = { [weak self] action, at in self?.draw(.action(action.rawValue), at: at) }
        quickMenu.onOpen = { [weak self] open in self?.deck.look(open, for: .menu) }
        deck.onPencilFailure = { [weak self] in self?.quickMenu.tell($0) }
    }

    /// This computer's program is from before the quick menu.
    var pcIsBeforeQuickMenu: Bool {
        guard state == .connected, !sessionOnlyDeck, notPrivate == nil else { return false }
        return deck.deck.pencil == nil && (!sessionHasDeck || deck.deck.pages != nil)
    }

    /// `at`: where the tip was, in the window.
    private func draw(_ drawing: DeckModel.Drawing, at point: CGPoint) {
        deck.draw(drawing, tip: quickMenu.pad?.tip(at: point))
    }

    /// What's new is on screen: the picture comes after it.
    var waitsForWhatsNew = false

    /// What's new was read, and the app goes on as at every launch.
    func goOnAfterWhatsNew() {
        waitsForWhatsNew = false
        refreshUSBAvailability()
        returnToLastPC()
    }

    func refreshUSBAvailability() {
        let allowed = UserDefaults.standard.flag(forKey: "allowUSB")
        guard allowed, isForeground, !waitsForWhatsNew else {
            usbListener?.stop()
            usbListener = nil
            letGoOfCable()
            usbStatus = allowed ? "USB: disconnected" : "USB: off"
            if !allowed {
                cableWait = nil
                if mediaLink?.isUSB == true { beginReconnect(.usbTurnedOff) }
            }
            return
        }
        if usbPaused {
            usbStatus = "USB: disconnected"
            if heldCable == nil && cableBackFrom == nil { expectCable(after: timing.cableOutAtOpeningSeconds) }
        } else {
            if ["USB: disconnected", "USB: off"].contains(usbStatus) { usbStatus = "USB: waiting for a cable" }
            if let link = heldCable {
                heldCable = nil
                letGoOfCable()
                link.onClosed = nil
                acceptUSBLink(link)
            }
        }
        guard usbListener == nil else { return }
        let listener = USBListener(port: E2E.usbListenPort)
        usbListener = listener
        listener.onState = { [weak self, weak listener] state in
            Task { @MainActor in
                guard let self, let listener, self.usbListener === listener else { return }
                if self.mediaLink?.isUSB == true || self.usbPaused { return }
                switch state {
                case .listening: self.usbStatus = "USB: waiting for a cable"
                case .failed(let message): self.usbStatus = "USB: unavailable"; self.record(.warning, "usb", message)
                case .stopped: self.usbStatus = "USB: disconnected"
                }
            }
        }
        listener.onAccepted = { [weak self, weak listener] link in
            Task { @MainActor in
                guard let self, let listener, self.usbListener === listener else { link.stop(); return }
                self.acceptUSBLink(link)
            }
        }
        listener.start()
    }

    /// A cable the listener accepted. It takes over from Wi-Fi, including an
    /// automatic reconnect cycle and any attempt that cycle has running.
    func acceptUSBLink(_ link: FramedLink) {
        guard isForeground, mediaLink?.isUSB != true else { link.stop(); return }
        if usbPaused { return hold(link) }
        // The same PC, back after a change of mode, took nothing over.
        cableTookOver = (state != .disconnected || reconnectCycleID != nil) && screen.changingTo == nil
        let returning = (isReturning && state == .connecting) || cableWait == .returning
        holdPicture()
        let deckStays = showsOnlyDeck
        endReconnectCycle()
        wifiBeforeCable = PrivateConnection.isOn && state == .connected ? lastTarget : nil
        if state != .disconnected {
            E2E.linkSwitch(from: "udp", to: "usb")
            disconnect(.superseded)
        }
        isReturning = returning
        connect(target: .usb(link))
        deckStaysForCable = deckStays
    }

    /// The PC on the cable doesn't take this iPad. If the cable came in while
    /// there was a picture over Wi-Fi, that goes on, and the cable waits for
    /// the user. False if there was none.
    private func goesOnOverWiFi() -> Bool {
        guard mediaLink?.isUSB == true, hostInfo == nil, let target = wifiBeforeCable else { return false }
        wifiBeforeCable = nil
        record(.info, "usb", "The PC didn't take this iPad over the cable: going on over Wi-Fi")
        disconnect(.superseded)
        holdCable(.question)
        connect(target: .udp(host: target.host, port: target.port))
        return true
    }

    /// Whether an older PC's call over the paused cable comes after a pause
    /// it doesn't make by itself (see `Timing.cableOutSeconds`).
    private var cableCameBack: Bool {
        guard !usbStoppedForNoPicture, let from = cableBackFrom else { return false }
        return ProcessInfo.processInfo.systemUptime >= from
    }

    private func expectCable(after seconds: Double) {
        cableBackFrom = ProcessInfo.processInfo.systemUptime + seconds
    }

    private func pauseCable() {
        usbPaused = true
        expectCable(after: timing.cableOutSeconds)
        usbStatus = "USB: disconnected"
    }

    /// Whether the PC on the cable answers this iPad's `CallWish.quiet`, as
    /// far as this iPad knows. It lasts across launches: such a PC decides
    /// nothing by itself, however long it was away.
    private static let cablePCAnswersKey = "cablePCAnswers"
    private var cablePCAnswers: Bool {
        get { UserDefaults.standard.bool(forKey: Self.cablePCAnswersKey) }
        set { UserDefaults.standard.set(newValue, forKey: Self.cablePCAnswersKey) }
    }

    /// Takes the PC's call without connecting, and tells the PC so (see
    /// `usbPaused`). The PC answers that it waits, or that someone there asks
    /// for this iPad. An older PC doesn't answer: a call after a long pause
    /// means that the cable is back.
    ///
    /// After a question or a refusal a PC may ask for this iPad because its
    /// cable was out before that. Trying again would only end the same way, and
    /// take the question off the screen. So its answers don't count then, but
    /// a click on Connect there does, which it says unasked, and a cable that
    /// is back.
    private func hold(_ link: FramedLink) {
        let cameBack = cableCameBack
        if cableHold != nil, cableWentOut { return answerCable(link, "The cable is back: trying it once more") }
        let ignoresAnswers = cableHold != nil && !cameBack
        letGoOfCable()
        heldCable = link
        cableIsIn = true
        let calls = OSAllocatedUnfairLock(initialState: (asked: 0, heard: 0))
        link.hold { [weak self, weak link] datagram in
            guard case .call(let wish)? = Wire.parseControl(datagram)?.message, wish != .quiet else { return }
            let isAnswer = calls.withLock { $0.heard += 1; return $0.heard <= $0.asked }
            Task { @MainActor in
                guard let self, let link, self.heldCable === link else { return }
                self.cablePCAnswers = true
                if wish == .connect, !(isAnswer && ignoresAnswers) { self.answerCable(link, "The PC asks for this iPad: connecting over the cable") }
            }
        }
        // Without an answer it is an older PC. One that answered before gets
        // more time.
        let (wait, tries) = (timing.cableAnswerSeconds, cablePCAnswers ? 10 : 1)
        heldCableTask = Task { @MainActor [weak self, weak link] in
            for _ in 0..<tries {
                calls.withLock { $0.asked += 1 }
                link?.send(Wire.encodeControl(sessionId: 0, msgSeq: 0, message: .call(.quiet)))
                try? await Task.sleep(for: .seconds(wait))
                guard !Task.isCancelled, calls.withLock({ $0.heard == 0 }) else { return }
            }
            guard let self, let link, self.heldCable === link else { return }
            self.cablePCAnswers = false
            if cameBack { self.answerCable(link, "The cable is back: answering it again") }
        }
        link.onClosed = { [weak self, weak link] in
            Task { @MainActor in
                guard let self, let link, self.heldCable === link else { return }
                self.letGoOfCable()
                self.cableWentOut = true
                self.expectCable(after: self.timing.cableOutSeconds)
            }
        }
        // It may have closed on the way here.
        if !link.isOpen {
            letGoOfCable()
            expectCable(after: timing.cableOutSeconds)
        }
    }

    /// Connects over the cable that was held.
    private func answerCable(_ link: FramedLink, _ why: String) {
        record(.info, "usb", why)
        heldCable = nil
        link.onClosed = nil
        letGoOfCable()
        usbStoppedForNoPicture = false
        endCableHold()
        usbPaused = false
        acceptUSBLink(link)
    }

    private func letGoOfCable() {
        heldCableTask?.cancel()
        heldCableTask = nil
        cableBackFrom = nil
        if let link = heldCable {
            heldCable = nil
            link.onClosed = nil
            link.stop()
        }
        if cableIsIn { cableIsIn = false }
    }

    /// The user asked for the cable: it is used at once if it is in. A PC
    /// that went away is still looked for meanwhile.
    func useCable() {
        stopCardSearch()
        guard state != .connected else { return }
        if state == .connecting && lostPC == nil {
            disconnect()
            problem = nil
        }
        waitForCable(.asked)
        resumeUSBConnections()
    }

    private func waitForCable(_ wait: CableWait) {
        guard UserDefaults.standard.flag(forKey: "allowUSB") else { return }
        cableWait = wait
    }

    func stopWaitingForCable() { cableWait = nil }

    func resumeUSBConnections() {
        noPictureStreak.restartCount()
        usbStoppedForNoPicture = false
        endCableHold()
        cableBusyInARow = 0
        usbPaused = false
        refreshUSBAvailability()
    }

    /// The PC turned this iPad down over the cable. Stop answering the cable
    /// for the hold's wait, or until the user acts after a version refusal,
    /// instead of taking the PC's next dial a second later.
    private func holdCable(_ reason: CableHold.Reason) {
        var wait: Double?
        if reason == .busy {
            cableBusyInARow += 1
            wait = timing.cableBusyHoldSeconds(cableBusyInARow)
        } else if reason == .tabletNeedsInput {
            wait = CableHold.tabletSeconds
        }
        let hold = CableHold(reason: reason, until: wait.map { now().addingTimeInterval($0) })
        endCableHold()
        cableHold = hold
        cableWentOut = false
        record(.info, "usb", "The PC turned the cable down (\(reason)); " + (wait.map { "answering it again in \(Int($0.rounded())) s" }
            ?? "answering it again after Try again or Connect USB"))
        pauseCable()
        guard let wait else { return }
        let sleep = timing.cableHoldSleep
        cableHoldTask = Task { @MainActor [weak self] in
            await sleep(wait)
            guard let self, !Task.isCancelled, self.cableHold == hold else { return }
            self.endCableHold()
            self.usbPaused = self.usbStoppedForNoPicture
            self.refreshUSBAvailability()
        }
    }

    private func endCableHold() {
        cableHoldTask?.cancel()
        cableHoldTask = nil
        cableHold = nil
    }

    // MARK: - Frame slot (thread-safe single-slot)

    var latestFrame: CVPixelBuffer? {
        frameSlot.take()
    }

    // MARK: - Input relay

    /// Relay one input event to the host (hot path — the channel hops to its
    /// own queue; dropped silently when no session is up).
    private var inputSequence = InputEventSequencer()
    /// The fingers on the picture, whichever view they are on.
    let fingers = FingerRelayMachine()
    #if DEBUG
    func previewTablet(display: StreamConfig) {
        hostInfo = ControlChannel.SessionInfo(sessionId: 1, hostName: "Studio PC",
            heartbeatIntervalMs: 1000, reportIntervalMs: 500, livenessTimeoutMs: 3000,
            streamConfig: display, hostCaps: HelloAck.hostCapTablet | HelloAck.hostCapPen,
            more: PencilPlayer.holdSupport, authToken: Data())
        hostStreamConfig = display
        sessionWantsInput = true
        transportMode = "USB"
        state = .connected
        PencilPlayer.computer.talk(to: deck)
    }

    /// A PC that shows its screen in `mode` and does what the panel asks a
    /// moment later. `EM_UI_PC_SLOW` stretches the moment, and with
    /// `EM_UI_PC_REFUSES` nothing works. `EM_UI_PC_SIDE` is where the iPad
    /// is at first. A Mac can do less. With `EM_UI_PC_SETTINGS=1` the PC has
    /// this device's settings, with `EM_UI_PC_TOUCH=1` it also turns touch on,
    /// and with `EM_UI_PC_DRAWING=1` it has just turned Drawing mode on.
    func previewScreen(_ mode: ScreenControls.Mode, mac: Bool = false, control: Bool = true) {
        let environment = ProcessInfo.processInfo.environment
        let asksTouch = environment["EM_UI_PC_TOUCH"] == "1", drawing = environment["EM_UI_PC_DRAWING"] == "1"
        let hasSettings = asksTouch || drawing || environment["EM_UI_PC_SETTINGS"] == "1"
        let hasPen = control && environment["EM_UI_PC_NO_PEN"] != "1"
        let name = mac ? "Studio Mac" : "STUDIO-PC"
        hostInfo = ControlChannel.SessionInfo(sessionId: 1, hostName: name,
            heartbeatIntervalMs: 1000, reportIntervalMs: 500, livenessTimeoutMs: 3000,
            streamConfig: .init(), hostCaps: HelloAck.hostCapScreenControls | (mac ? HelloAck.hostCapMac : 0)
                | (control ? HelloAck.hostCapKeyboard : 0)
                | (hasPen ? HelloAck.hostCapPen : 0)
                | (hasSettings ? HelloAck.hostCapDeviceSettings : 0)
                | (mode == .tablet ? HelloAck.hostCapTablet : 0),
            more: (environment["EM_UI_PC_TOUCHSCREEN"] == "1" ? HelloAck.moreTouch : 0)
                | (environment["EM_UI_PC_LINUX"] == "1" ? HelloAck.moreLinux : 0) | PencilPlayer.holdSupport,
            authToken: Data())
        hostStreamConfig = StreamConfig(width: 2560, height: 1440)
        // A second screen has this device's shape, lying on its side.
        let own = UIScreen.main.nativeBounds.size
        videoSize = mode == .secondScreen ? CGSize(width: max(own.width, own.height), height: min(own.width, own.height))
            : CGSize(width: 2560, height: 1440)
        sessionWantsInput = true
        transportMode = "WiFi"
        fps = 60
        stats.bars = 4
        stats.e2eMs = 18
        screen.sessionStarted(supported: true, with: .init(name: name, pairing: Data(), isMac: mac))
        let side = UInt8(environment["EM_UI_PC_SIDE"] ?? "") ?? 2
        _ = screen.hear(Self.previewState(mode, mac: mac, side: side), seq: previewSeq, at: 0)
        state = .connected
        if asksTouch {
            DeviceSettings.set(.touch, Data([0]))
            settings?.reload()
        }
        if drawing {
            DeviceSettings.set(.drawingMode, Data([1]))
            settings?.reload()
            sessionDrawingMode = true
        }
        if hasSettings { startDeviceSettings(trusted: true) }
        if PencilPlayer.isThere { PencilPlayer.computer.talk(to: deck) }
        // Until someone has seen it.
        timing.noteOnSeconds = 60
        settleDrawingMode()
        guard asksTouch else { return }
        Task { @MainActor in
            while note == nil {
                try? await Task.sleep(for: .seconds(1))
                hearDeviceAsk(DeviceAsk(wishes: [DeviceWish(number: 1, revision: 0, kind: DeviceSettings.Kind.touch.rawValue, value: Data([1]))]))
            }
        }
    }

    /// Buttons that do nothing, in every state they have. `EM_UI_DECK` is
    /// `asleep`, `locked`, `lost`, `silent` for a PC that never answers,
    /// `leaves` for one that is gone soon, `returns` for a lost one that is back
    /// after 15 seconds and never answers, or `one` and `full` for one page and
    /// for two with every key.
    func previewDeck(only: Bool, mac: Bool = false) {
        previewScreen(.mirror, mac: mac)
        sessionWantsOnlyDeck = only
        hostInfo = ControlChannel.SessionInfo(sessionId: 1, hostName: mac ? "Studio Mac" : "STUDIO-PC",
            heartbeatIntervalMs: 1000, reportIntervalMs: 500, livenessTimeoutMs: 3000, streamConfig: .init(),
            hostCaps: HelloAck.hostCapDeck | HelloAck.hostCapScreenControls | HelloAck.hostCapKeyboard
                | (mac ? HelloAck.hostCapMac : 0)
                | (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapDeviceSettings, authToken: Data())
        let trouble = ProcessInfo.processInfo.environment["EM_UI_DECK"]
        if trouble == "asleep" || trouble == "lost" || trouble == "returns" {
            state = .disconnected
            reconnectAttempt = 1
            problem = trouble == "asleep" ? .pcAsleep : .reconnecting(attempt: 1, of: 6)
        }
        deck.previewPages(notReady: trouble == "locked" ? "Locked. Unlock it to use the buttons." : nil,
                          connected: state == .connected, mac: mac, answers: trouble != "silent", keys: trouble)
        if trouble == "returns" {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(15))
                (state, reconnectAttempt, problem) = (.connected, 0, nil)
                deck.previewPages(notReady: nil, connected: true, mac: mac, answers: false)
            }
        }
        guard trouble == "leaves" || trouble == "leaves-and-returns" else { return }
        // A second after somebody did something.
        Task { @MainActor [weak self] in
            while self?.deck.used == 0 && !Task.isCancelled { try? await Task.sleep(for: .milliseconds(50)) }
            try? await Task.sleep(for: .seconds(1))
            guard let self, !Task.isCancelled else { return }
            deck.stop()
            (state, reconnectAttempt, problem) = (.disconnected, 1, .reconnecting(attempt: 1, of: 6))
            guard trouble == "leaves-and-returns" else { return }
            if let signal = ProcessInfo.processInfo.environment["EM_UI_DECK_RETURN"] {
                // Let the test finish editing and capture the warning first.
                // XCTest can take longer to type than the whole preview.
                var token: Int32 = 0
                let status = notify_register_dispatch(signal, &token, .main) { [weak self] token in
                    notify_cancel(token)
                    MainActor.assumeIsolated { self?.returnPreviewDeck(mac: mac) }
                }
                assert(status == NOTIFY_STATUS_OK, "Can't receive the test's reconnect signal")
            } else {
                try? await Task.sleep(for: .seconds(25))
                if !Task.isCancelled { returnPreviewDeck(mac: mac) }
            }
        }
    }

    private func returnPreviewDeck(mac: Bool) {
        (state, reconnectAttempt, problem) = (.connected, 0, nil)
        deck.previewPages(notReady: nil, connected: true, mac: mac, answers: true)
    }

    private func previewSwitchingDeck(to only: Bool) {
        state = .connecting
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(500))
            previewDeck(only: only, mac: screen.isMac)
        }
    }

    private static func previewState(_ mode: ScreenControls.Mode, mac: Bool, side: UInt8 = 2, turn: UInt8 = 1, text: UInt8 = 2,
                                     fit: UInt8 = 1) -> ScreenState {
        let second = mode == .secondScreen, turns = second && !mac
        let kinds: [ScreenControls.Kind] = turns ? [.mode, .side, .turn, .text, .sound] : second ? [.mode, .side, .sound]
            : mode == .mirror ? [.mode, .fit, .sound] : [.mode]
        return ScreenState(handled: 0, can: kinds.reduce(0) { $0 | $1.bit }, busy: 0, modes: mac ? 0b0110 : 0b1110, mode: mode.rawValue,
                           side: second ? side : 0, turn: turns ? turn : 0, text: turns ? text : 0, fit: fit, sound: ScreenControls.Sound.onlyHere.rawValue)
    }

    private func previewAnswer() {
        guard UIPreview.answers, var now = screen.state, let ask = screen.ask() else { return }
        if UIPreview.holdsMode, screen.asksFor != nil { return }
        let environment = ProcessInfo.processInfo.environment
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(Int(environment["EM_UI_PC_SLOW"] ?? "") ?? 700))
            for wish in ask.wishes where environment["EM_UI_PC_REFUSES"] == nil {
                switch ScreenControls.Kind(rawValue: wish.kind) {
                case .mode: now = Self.previewState(ScreenControls.Mode(rawValue: wish.value)!, mac: screen.isMac, fit: now.fit)
                case .side: now.side = wish.value
                case .turn: now.turn = wish.value
                case .text: now.text = wish.value
                case .fit: now.fit = wish.value
                case .sound where wish.value >= ScreenControls.Sound.onlyHere.rawValue: now.sound = wish.value
                case .sound, .tour, nil: break
                }
            }
            now.handled = ask.wishes.last?.number ?? 0
            previewSeq += 1
            hearScreen(now, seq: previewSeq)
            if let mode = screen.mode, (mode == .tablet) != sessionTabletMode, screen.changingTo == nil { previewScreen(mode) }
        }
    }
    private var previewSeq: UInt32 { get { Self.previewSeq } set { Self.previewSeq = newValue } }
    private static var previewSeq: UInt32 = 1
    #endif

    var sessionTabletMode: Bool {
        !sessionWantsOnlyDeck && (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapTablet != 0
    }
    /// The computer has buttons for this device.
    var sessionHasDeck: Bool {
        (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapDeck != 0
    }
    var sessionOnlyDeck: Bool { sessionWantsOnlyDeck && sessionHasDeck }

    /// Buttons are all this device shows, also while it waits for the computer
    /// to come back. Everything that needs an answer has its own screen.
    var showsOnlyDeck: Bool {
        if state == .connected { return sessionOnlyDeck }
        if wakeState != nil || problem == .tabletNeedsInput { return false }
        // They stay until the screen is there, and are there before the
        // computer answers.
        if isSwitchingDeck, deck.deck.pages != nil, pairingPrompt == nil, versionMismatch == nil, problem == nil { return true }
        guard sessionWantsOnlyDeck, deck.deck.pages != nil, pairingPrompt == nil, versionMismatch == nil else { return false }
        return lostPC != nil && lostPC?.reason == nil || isReturning || watchingForPC || reconnectAttempt > 0 || problem.map(comesBack) == true
            || deckStaysForCable && state == .connecting
    }

    /// The cable is back while the buttons wait for it: they stay until the
    /// computer has answered, as with every other try.
    private var deckStaysForCable = false

    /// Buttons were asked for, and this computer has none.
    var missesDeck: Bool { state == .connected && sessionWantsOnlyDeck && !sessionHasDeck }

    /// What this device is: nothing but buttons, or a screen.
    static let onlyDeckKey = "onlyDeck"

    /// Longest that the deck stays on the screen without the computer.
    private static let secondsToSwitchDeck = 8.0

    func beOnlyDeck(_ only: Bool) {
        UserDefaults.standard.set(only, forKey: Self.onlyDeckKey)
        guard state == .connected else {
            // Without the computer the usual screen waits for it.
            if !only { sessionWantsOnlyDeck = false }
            return
        }
        isSwitchingDeck = true
        switchingDeck?.cancel()
        switchingDeck = Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.secondsToSwitchDeck))
            if !Task.isCancelled { self?.isSwitchingDeck = false }
        }
        #if DEBUG
        if !UIPreview.mode.isEmpty { return previewSwitchingDeck(to: only) }
        #endif
        reconnectToApply()
    }

    var sessionHasKeyboard: Bool {
        sessionWantsInput && (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapKeyboard != 0
    }
    /// The host is a Mac, whose keys have other names.
    var sessionHostIsMac: Bool {
        (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapMac != 0
    }
    /// What the connected computer is. One that says nothing is an older PC.
    var sessionKind: Computer.Kind? {
        guard let hostInfo else { return nil }
        if hostInfo.more & HelloAck.moreLinux != 0 { return .linux }
        return sessionHostIsMac ? .mac : .windows
    }
    /// Linux and macOS report live permissions for input and audio.
    var sessionHasControl: Bool {
        guard !picturePaused else { return false }
        if sessionKind == .linux {
            return sessionWantsInput && (sessionHasKeyboard || sessionHasPen) && linuxScreenNotice == nil
        }
        return sessionWantsInput && (!sessionHostIsMac || sessionHasKeyboard)
    }
    /// The computer's sound can come along. A Mac says when it can't.
    var sessionHasAudio: Bool {
        (!sessionHostIsMac && sessionKind != .linux) || (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapAudio != 0
    }
    /// Quick menu places alone don't mean the computer can release a hold safely.
    var hostSupportsPencilHold: Bool { (hostInfo?.more ?? 0) & HelloAck.morePencilHold != 0 }
    var sessionHasPencilHold: Bool { sessionWantsInput && hostSupportsPencilHold }
    var sessionHasPen: Bool {
        sessionWantsInput && (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapPen != 0
    }

    func sendInputs(_ events: [WireInputEvent]) {
        guard sessionWantsInput, !picturePaused else { return }
        #if DEBUG
        if !events.isEmpty { UITestProbe.shared.sentInput() }
        #endif
        controlChannelBox.value?.sendInputs(inputSequence.packets(events,
            timeUs: ControlChannel.clientNowUs(), reliable: mediaLink?.isUSB == true))
    }

    /// The end of what a squeeze holds down. Over Wi-Fi both copies of an edge
    /// can be lost at once, and nothing after it would let go. The same edge
    /// goes out again: a PC that has it drops it by its number.
    func sendRelease(_ events: [WireInputEvent]) {
        guard sessionWantsInput, let channel = controlChannelBox.value else { return }
        let isUSB = mediaLink?.isUSB == true
        let packets = inputSequence.packets(events, timeUs: ControlChannel.clientNowUs(), reliable: isUSB)
        channel.sendInputs(packets)
        guard !isUSB else { return }
        // Space the retries across a short Wi-Fi outage. The original
        // timestamp stays within the host's one-second late-input window.
        for seconds in [0.05, 0.15, 0.4, 0.85] {
            DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { [weak self, weak channel] in
                guard let self, sessionWantsInput, let channel, channel === controlChannelBox.value else { return }
                let pending = packets.filter(inputSequence.stillReleasing)
                if !pending.isEmpty { channel.sendInputs(pending) }
            }
        }
    }

    /// The PC takes fingers as a touchscreen's, where its screen is shown.
    var sessionHasTouchscreen: Bool {
        sessionWantsInput && !sessionTabletMode && !sessionDrawingMode && (hostInfo?.more ?? 0) & HelloAck.moreTouch != 0
    }

    /// Over Wi-Fi a finger that comes down or lifts is said twice.
    func sendFingers(_ fingers: Fingers, again: Bool) {
        guard sessionWantsInput, !picturePaused else { return }
        #if DEBUG
        UITestProbe.shared.sentInput()
        #endif
        controlChannelBox.value?.sendFingers(fingers, copies: again && mediaLink?.isUSB != true ? 2 : 1)
    }

    // MARK: - This device's settings, on the PC

    /// The app's settings, which a change from the PC goes through.
    weak var settings: AppSettings?
    /// The PC changes nothing on a device nobody looks at. Tests replace it.
    var isInFront: () -> Bool = { UIApplication.shared.applicationState == .active }
    private var deviceSettings = DeviceSettings()
    /// This session's PC is on the cable, or paired with this device.
    private var pcIsTrusted = false
    private var preferenceWatch: AnyCancellable?
    /// What the PC changed that lets it be controlled from here, or what went
    /// off with the note's own button.
    enum Note { case touchOn, touchOff, drawingOn, drawingOff }
    @Published private(set) var note: Note?
    /// Nothing is over it. Its time only runs while it can be read.
    var noteCanBeSeen = false {
        didSet { if noteCanBeSeen != oldValue { timeNote() } }
    }
    private var noteTask: Task<Void, Never>?
    /// Drawing mode ends with its session, so the next one says so.
    private var saysDrawingOff = false
    /// Drawing mode was changed before the first picture.
    private var reconnectsWithPicture = false

    /// The PC takes a change of touch and of the frame rate at any time.
    var pcFollowsSettings: Bool { (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapDeviceSettings != 0 }

    /// The PC shows this device's settings, so its own Settings don't.
    /// Without a session, what the last PC did counts.
    var pcHasSettings: Bool {
        if hostInfo != nil { return pcIsTrusted && pcFollowsSettings }
        let saved = UserDefaults.standard
        return saved.object(forKey: Self.settingsOnPCKey) == nil ? RecentConnectionStore.shared.connections.isEmpty
            : saved.bool(forKey: Self.settingsOnPCKey)
    }

    static let settingsOnPCKey = "settingsOnPC"

    private func startDeviceSettings(trusted: Bool) {
        pcIsTrusted = trusted
        UserDefaults.standard.set(pcHasSettings, forKey: Self.settingsOnPCKey)
        guard pcFollowsSettings else { return }
        deviceSettings = DeviceSettings(DeviceSettings.current())
        preferenceWatch = NotificationCenter.default.publisher(for: UserDefaults.didChangeNotification)
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in MainActor.assumeIsolated { self?.noteOwnSettings() } }
        followOwnSettings()
        sayDeviceSettings()
    }

    private func endDeviceSettings() {
        preferenceWatch = nil
        pcIsTrusted = false
        reconnectsWithPicture = false
        noteTask?.cancel()
        if note != nil { note = nil }
    }

    /// Something changed on this device: the PC shows it too.
    private func noteOwnSettings() {
        guard preferenceWatch != nil, deviceSettings.update(DeviceSettings.current()) else { return }
        followOwnSettings()
        sayDeviceSettings()
    }

    /// Touch and the frame rate count at once.
    private func followOwnSettings() {
        let input = !sessionWantsOnlyDeck && (sessionTabletMode || sessionDrawingMode || UserDefaults.standard.flag(forKey: "controlPC"))
        if sessionWantsInput != input { sessionWantsInput = input }
        if !input, note == .touchOn { note = nil }
        let rate = UserDefaults.standard.frameRatePreference()
        if sessionFrameRate != rate { sessionFrameRate = rate }
    }

    /// Touch is what the graphics tablet and Drawing mode are made of.
    private var fixedSettings: Set<DeviceSettings.Kind> {
        let fixed: Set<DeviceSettings.Kind> = sessionTabletMode || sessionDrawingMode ? [.touch] : []
        return DeviceNoun.takesPencil ? fixed : fixed.union(DeviceSettings.forPencil)
    }

    private func sayDeviceSettings() {
        guard preferenceWatch != nil else { return }
        let drawing = DrawingProfile(enabled: sessionDrawingMode, isUSB: mediaLink?.isUSB == true)
        let flags = (pcIsTrusted ? DeviceState.allows : 0) | (sessionWantsInput ? DeviceState.sendsInput : 0)
        var said = deviceSettings.state(flags: flags, preferredFPS: drawing.preferredFPS(sessionFrameRate, maximum: maximumFPS(Self.screenInUse)),
                                        fixed: fixedSettings)
        // Another PC's user may read along until it is paired.
        if !pcIsTrusted { said.settings = [] }
        controlChannel?.sendDeviceState(said)
    }

    private func hearDeviceAsk(_ ask: DeviceAsk) {
        // The PC repeats it for a while.
        guard preferenceWatch != nil, pcIsTrusted, isInFront() else { return }
        // What someone changed here a moment ago comes first.
        _ = deviceSettings.update(DeviceSettings.current())
        let taken = deviceSettings.take(ask, fixed: fixedSettings)
        for (kind, value) in taken {
            // The name is the user's own words.
            record(.info, "settings", kind == .name ? "The PC changed the name"
                : "The PC changed \(kind) to \(value.first.map(String.init) ?? "")")
            DeviceSettings.set(kind, value)
        }
        settings?.reload()
        followOwnSettings()
        if let touch = taken.last(where: { $0.kind == .touch }) { show(touch.value.first == 1 ? .touchOn : .touchOff) }
        // The answer, also when nothing changed.
        _ = deviceSettings.update(DeviceSettings.current())
        sayDeviceSettings()
        if let drawing = taken.last(where: { $0.kind == .drawingMode }) {
            saysDrawingOff = drawing.value.first == 0
            applyDrawingMode()
            tellWhatIsOn()
        }
    }

    /// Drawing mode is agreed on when a session starts. Before the first
    /// picture that has to wait: the connection isn't settled yet.
    func applyDrawingMode() {
        guard state == .connected else {
            reconnectsWithPicture = state == .connecting
            return
        }
        if sessionDrawingMode != UserDefaults.standard.bool(forKey: "drawingMode") { reconnectToApply() }
    }

    /// The picture is there.
    private func settleDrawingMode() {
        guard reconnectsWithPicture else { return tellWhatIsOn() }
        reconnectsWithPicture = false
        Task { @MainActor [weak self] in
            self?.applyDrawingMode()
            self?.tellWhatIsOn()
        }
    }

    /// What the PC turned on is said until it could be read, in a later
    /// session if this one ends first. Touch waits while it does nothing, as
    /// in Drawing mode, and while an older PC wouldn't take it back at once.
    private func tellWhatIsOn() {
        guard state == .connected, note == nil, !sessionWantsOnlyDeck else { return }
        let untold = DeviceSettings.untold
        if sessionDrawingMode {
            saysDrawingOff = false
            if untold.contains(.drawingMode) { show(.drawingOn) }
        } else if saysDrawingOff {
            saysDrawingOff = false
            show(.drawingOff)
        } else if untold.contains(.touch), !fixedSettings.contains(.touch), pcFollowsSettings, sessionWantsInput {
            show(.touchOn)
        }
    }

    /// The note's own button.
    func takeBack() {
        if note == .drawingOn {
            DeviceSettings.set(.drawingMode, Data([0]))
            settings?.reload()
            saysDrawingOff = true
            applyDrawingMode()
        } else {
            DeviceSettings.set(.touch, Data([0]))
            settings?.reload()
            show(.touchOff)
        }
    }

    private func show(_ now: Note) {
        note = now
        timeNote()
    }

    private func timeNote() {
        noteTask?.cancel()
        guard let note, noteCanBeSeen else { return }
        // VoiceOver reads it first, and its button takes longer to reach.
        let seconds = (note.canBeTakenBack ? timing.noteOnSeconds : timing.noteOffSeconds) * (UIAccessibility.isVoiceOverRunning ? 5 : 1)
        noteTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(seconds))
            guard !Task.isCancelled, let self else { return }
            if note == .touchOn { DeviceSettings.untold.remove(.touch) }
            if note == .drawingOn { DeviceSettings.untold.remove(.drawingMode) }
            self.note = nil
            tellWhatIsOn()
        }
    }

    private static var screenInUse: UIScreen {
        UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            .first { $0.activationState == .foregroundActive }?.screen ?? .main
    }

    // MARK: - The PC's screen

    /// The user wants the PC to change something. It shows as on its way
    /// until the PC says that it is so.
    func choose(_ kind: ScreenControls.Kind, _ value: UInt8) {
        guard !picturePaused else { return }
        // The tour ends because of a failure, and says so to the PC. The person
        // still has to read what went wrong.
        if kind != .tour, kind != .sound { clearScreenFailure() }
        screen.choose(kind, value, at: ProcessInfo.processInfo.systemUptime)
        record(.info, "screen", "Asked the PC for \(kind)=\(value)")
        askForScreen()
        #if DEBUG
        previewAnswer()
        #endif
    }

    /// The PC says how its screen is, that stays so, and nothing is in the
    /// picture's way.
    var screenIsSettled: Bool {
        (screen.hasHeard || !sessionChangesScreen) && modeOnItsWay == nil && !screen.isChanging(.mode) && !screen.isChanging(.turn)
            && screenFailure == nil && !signalLost && !pcLocked && !pcNoDisplay && !macNeedsScreenRecording && linuxScreenNotice == nil && pcGraphicsCard == nil
            && !secondScreenNeedsWindows11
    }

    /// The PC on the other end can change its screen from here.
    var sessionChangesScreen: Bool {
        (hostInfo?.hostCaps ?? 0) & HelloAck.hostCapScreenControls != 0
    }

    /// The mode the PC is changing to, as long as that is all there is to
    /// say. Someone at the PC chose it: only once the picture is gone.
    var modeOnItsWay: ScreenControls.Mode? {
        guard pairingPrompt == nil, problem != .pcNotStreaming(.stopped), !waitsForGraphicsCard else { return nil }
        if let asked = screen.asksFor { return asked }
        guard state != .connected else { return nil }
        // The PC is done. Only its picture is missing, unless there is more
        // to say about that.
        return screen.changingTo ?? (pictureIsSlow || pcGraphicsCard != nil ? nil : screen.startingIn)
    }

    /// Fit or Fill. The PC keeps it for this iPad, and in Mirror its home
    /// page shows it.
    func showPicture(_ fit: PictureFit, _ settings: AppSettings) {
        if screen.isSupported {
            choose(.fit, (fit == .fill ? ScreenControls.Fit.fill : .wholePicture).rawValue)
        } else {
            settings.pictureFit = fit
        }
    }

    /// Sends what the PC hasn't read yet, four times a second.
    private func askForScreen() {
        guard !picturePaused else { return }
        settleScreen()
        var now = screen
        let ask = now.ask()
        if now != screen { screen = now }
        if let ask { controlChannel?.sendScreenAsk(ask) }
    }

    private func settleScreen() {
        var now = screen
        let failures = now.settle(at: ProcessInfo.processInfo.systemUptime)
        if now != screen { screen = now }
        // Without a session the connect screen says what is wrong.
        if hostInfo != nil { failures.last.map(note) }
    }

    /// Ends a change of mode that takes too long, with or without a session:
    /// nothing else may be seen under it.
    private func watchTheChange() {
        guard changeWatch == nil, screen.isChanging(.mode) else { return }
        #if DEBUG
        if UIPreview.holdsMode { return }
        #endif
        changeWatch = Task { @MainActor [weak self] in
            while true {
                try? await Task.sleep(for: .seconds(1))
                guard let self else { return }
                self.settleScreen()
                if !self.screen.isChanging(.mode) {
                    self.changeWatch = nil
                    return
                }
            }
        }
    }

    private func hearScreen(_ state: ScreenState, seq: UInt32) {
        var now = screen
        let first = !now.hasHeard
        let failures = now.hear(state, seq: seq, at: ProcessInfo.processInfo.systemUptime)
        guard now != screen else { return }
        if now.state != screen.state {
            record(.info, "screen", "The PC says mode=\(state.mode) side=\(state.side) turn=\(state.turn) text=\(state.text) fit=\(state.fit) busy=\(state.busy) can=\(state.can) handled=\(state.handled)")
        }
        screen = now
        failures.last.map(note)
        tellWhereSoundPlays()
        // While this iPad was away nobody could choose for it on this PC, so
        // its own setting is the newer choice. It may be from another PC.
        if first, !now.isChanging(.fit), let own = UserDefaults.standard.string(forKey: "pictureFit").flatMap(PictureFit.init) {
            let fit: ScreenControls.Fit = own == .fill ? .fill : .wholePicture
            // Nobody chose for it there at all: that is the whole picture.
            if max(state.fit, 1) != fit.rawValue { choose(.fit, fit.rawValue) }
        }
    }

    func hearPlayer(_ stats: AudioStats) {
        let was = audioStats.blocked
        audioStats = stats
        if stats.blocked != was { tellWhereSoundPlays() }
    }

    /// The PC falls silent only for a device that plays its sound.
    private func tellWhereSoundPlays() {
        guard !picturePaused else { return }
        let plays = sessionWantsAudio && !audioStats.blocked && (audioPreference ?? UserDefaults.standard.flag(forKey: "playPCaudio"))
        guard screen.hasHeard, screen.can(.sound), soundTold != plays else { return }
        soundTold = plays
        choose(.sound, (plays ? ScreenControls.Sound.here : .notHere).rawValue)
    }

    private func note(_ failure: ScreenControls.Failure) {
        record(.warning, "screen", "The PC didn't change \(failure.kind) to \(failure.value)")
        screenFailure = failure
        screenFailureTask?.cancel()
        screenFailureTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(self?.timing.screenFailureSeconds ?? 6))
            guard !Task.isCancelled else { return }
            self?.screenFailure = nil
        }
    }

    private func clearScreenFailure() {
        screenFailureTask?.cancel()
        if screenFailure != nil { screenFailure = nil }
    }

    /// The PC ended the session to start one in the mode it was asked for.
    /// This iPad goes with it, also when it doesn't reconnect by itself.
    private func followModeChange() {
        let isUSB = mediaLink?.isUSB == true
        let target = isUSB ? wifiForCablePC : lastTarget
        record(.info, "screen", "The PC changes to \(screen.changingTo.map { "\($0)" } ?? "another mode"): connecting again")
        disconnect(.pcGoodbye, forTheMode: true)
        if !isUSB, let target { startReconnectCycle(to: target) }
        modeChangeTask?.cancel()
        guard isUSB else { return }
        let cable = timing.cableModeSeconds
        modeChangeTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(cable))
            // The user may have disconnected meanwhile.
            guard let self, !Task.isCancelled, self.screen.changingTo != nil,
                  self.state == .disconnected, self.reconnectCycleID == nil else { return }
            // The PC on the cable didn't call again.
            self.problem = .lost(.pcStoppedResponding)
            if self.autoReconnectEnabled, let target {
                self.startReconnectCycle(to: target)
            } else {
                self.screen.end()
            }
        }
    }

    // MARK: - Connect / Disconnect

    func reportQRFailure(_ error: PairingCode.ParseError) {
        guard state == .disconnected else { return }
        // The old timeout card takes precedence over connectionError. Dismiss
        // it and its reconnect watch before explaining the failed scan.
        problem = nil
        connectionError = switch error {
        case .thisApp: L("That code gets this app, and you have it already. Click \"I have it already\" on your computer and scan the next code.")
        case .wrongScheme: L("That code isn't from EternalMonitor. Scan the one your computer shows.")
        default: L("That code couldn't be read. Scan it again, or type the address.")
        }
        scanError = connectionError
    }

    /// `found`: the address is the one Bonjour listed for the PC, so the PC
    /// may be looked up by name again if the address changes. `name`: the
    /// PC's name where it was picked.
    func connect(host: String, port: UInt16, token: Data? = nil, scan: Invitation? = nil, found: Bool = false,
                 name: String? = nil, alternatives: [String] = []) {
        guard state == .disconnected else { return }
        if !startingPCReturnTry { endPCReturn() }
        isReturning = startingReturn
        let address = PairingStore.address(host: host, port: port)
        // One saved without a name is listed by its address.
        if let name, name != host { knownBy = (address, name) }
        attemptPCName = attemptName(host: host, port: port) ?? name
        if let token { scannedKey = (address, token, scan, now()) }
        explicitPairingToken = unansweredScan(at: address)
        if found { foundAddresses.insert(address) }
        if explicitPairingToken == nil, let remembered = rememberedAddress(host: host, port: port) {
            connectViaRemembered(from: (host.trimmingCharacters(in: .whitespacesAndNewlines), port), remembered)
            return
        }
        connect(target: .udp(host: host, port: port))
        if state == .connecting, !alternatives.isEmpty, scan != nil || (found && token == nil && unpairedService(host, port)) {
            self.alternatives = alternatives
        }
    }

    /// The key of the QR code scanned for `address`, while the PC's answer
    /// is missing. The answer brings the pairing to save: a newer PC's QR
    /// code has a key that pairs once and then runs out. Until then an
    /// attempt after a lost answer goes with the scanned key again.
    private func unansweredScan(at address: String) -> Data? {
        guard let scan = scannedKey, scan.address == address, now().timeIntervalSince(scan.at) < Self.scanSeconds else { return nil }
        return scan.key
    }

    /// Whether opening the app connects to the last PC again: the picture was
    /// up when the app closed, and nobody ended it since.
    private static let returnKey = "returnToLastPC"

    /// The last picture came over the cable. It doesn't say where its PC is
    /// on Wi-Fi.
    private static let returnByCableKey = "returnByCable"

    /// The app just opened: connect to the PC that was in use, as it was.
    /// After a cable session that means waiting for the cable. "Connect by
    /// itself" is on while either of its two parts is.
    func returnToLastPC() {
        guard state == .disconnected, lastTarget == nil,
              autoReconnectEnabled || UserDefaults.standard.flag(forKey: "autoResumeOnForeground") else { return }
        // 0.3 never wrote it. The first start after the update goes back to
        // the PC that was used last too, if it was paired.
        let isUpdate = UserDefaults.standard.object(forKey: Self.returnKey) == nil
        guard isUpdate || UserDefaults.standard.bool(forKey: Self.returnKey) else { return }
        if UserDefaults.standard.bool(forKey: Self.returnByCableKey) { return waitForCable(.returning) }
        guard let host = UserDefaults.standard.string(forKey: "lastHost"), !host.isEmpty else { return }
        let saved = UserDefaults.standard.integer(forKey: "lastPort")
        let port = UInt16(exactly: saved).flatMap { $0 == 0 ? nil : $0 } ?? 9876
        guard !isUpdate || savedPairing(host: host, port: port) != nil else { return }
        returnTo(host: host, port: port)
    }

    /// Connects to the PC that was in use, without a tap. Another PC may have
    /// its address by now, so a paired PC is asked first to show that it is
    /// the same one, as after a drop. One that never could (an older version,
    /// or reached over a VPN or by a name) is dialled as before.
    private func returnTo(host: String, port: UInt16) {
        let target = (host: host, port: port)
        guard state == .disconnected else { return }
        guard unansweredScan(at: PairingStore.address(host: host, port: port)) == nil,
              homeAddress(host), let token = savedPairing(host: host, port: port) else { return dialReturn(target) }
        endPCReturn()
        endReconnectCycle()
        endLostCheck()
        let proven = provenPairing(target) != nil
        lastTarget = target
        noteAttempt(target)
        transportMode = "WiFi"
        pcSeen = false
        pictureIsSlow = false
        connectionError = nil
        problem = nil
        isReturning = true
        cableWait = nil
        state = .connecting
        record(.info, "connection", "Asking the last PC to show it is the same one")
        redirectCheck?.cancel()
        redirectCheck = Task { @MainActor [weak self] in
            guard let self, !Task.isCancelled else { return }
            let answer = await self.askPC(target, token: token, for: proven ? self.timing.connectTimeoutSeconds : 0) {
                !Task.isCancelled
            }
            guard !Task.isCancelled else { return }
            // This iPad's network may be in the way.
            var failure: ConnectionProblem?
            if case nil = answer, proven { failure = await LinkCheck.problem(host: host, link: self.makeUDPLink(port)) }
            guard !Task.isCancelled else { return }
            self.redirectCheck = nil
            self.state = .disconnected
            switch answer {
            case .same(let host, let port, let move):
                // Its video may need another of its addresses.
                if move != nil || self.rememberedAddress(host: host, port: port) == nil {
                    self.expect(target, token: token, move: move)
                }
                self.dialReturn((host, port))
            case .other: self.stopFor(.notRecognized)
            case .unreadable: self.stopFor(.pairingsUnreadable)
            case .older:
                self.expect(target, token: token, move: nil, mayAskForCode: true)
                self.dialReturn(target)
            case nil where proven:
                self.isReturning = false
                self.problem = failure ?? .noReply(usb: false)
                self.refreshPCRecovery()
                self.recordNoReplyFacts("timeout", watch: self.pcReturn, host: host, port: port)
            case nil:
                self.dialReturn(target)
            }
            self.pendingPC = nil
            self.pendingMove = nil
        }
    }

    private func dialReturn(_ target: (host: String, port: UInt16)) {
        startingReturn = true
        if explicitPairingToken == nil {
            connect(host: target.host, port: target.port)
        } else {
            // The PC there answered just now (see `expect`).
            isReturning = true
            connect(target: .udp(host: target.host, port: target.port))
        }
        startingReturn = false
    }

    /// The next attempt goes to the PC paired at `target`, which was asked
    /// just now. With `mayAskForCode` it couldn't show the pairing, so the
    /// attempt goes without it.
    private func expect(_ target: (host: String, port: UInt16), token: Data, move: Move?, mayAskForCode: Bool = false) {
        pendingPC = ExpectedPC(pairing: token, name: knownPCName(host: target.host, port: target.port), mayAskForCode: mayAskForCode)
        pendingMove = move
        explicitPairingToken = mayAskForCode ? Data(count: 16) : token
    }

    /// What the PC of an attempt at `host:port` is called: the one that was
    /// tapped or answered there, else the one saved for the address.
    private func attemptName(host: String, port: UInt16) -> String? {
        let address = PairingStore.address(host: host, port: port)
        return knownBy.flatMap { $0.address == address ? $0.name : nil } ?? knownPCName(host: host, port: port)
    }

    /// The PC of this attempt says what it is called, whatever is saved. One
    /// that Bonjour lists with a number, as a second one of that name, stays
    /// that one.
    private func noteAnswer(from name: String, at address: String?) {
        reachedComputer()
        guard !name.isEmpty else { return }
        if attemptPCName.map({ $0 != name && Computer.withoutNumber($0) == name }) != true { attemptPCName = name }
        if let address, let attemptPCName { knownBy = (address, attemptPCName) }
    }

    /// The name of the PC saved or paired at `host:port`.
    private func knownPCName(host: String, port: UInt16) -> String? {
        let host = host.trimmingCharacters(in: .whitespacesAndNewlines)
        return RecentConnectionStore.shared.entry(host: host, port: port)?.name
            ?? pairingStore.pcName(address: PairingStore.address(host: host, port: port))
    }

    /// Whether the PC at `host:port` shows it holds the pairing `token` (see
    /// `MovedPC.confirm`). One that did once can do it again, so automatic
    /// reconnects ask for it.
    private func proves(host: String, port: UInt16, token: Data) async -> Bool {
        if case .same = await ask(host: host, port: port, token: token) { return true }
        return false
    }

    func ask(host: String, port: UInt16, token: Data, attempts: Int = 8,
             while current: () -> Bool = { true }) async -> MovedPC.Answer {
        let key: ClientKey?
        do { key = try privateKey(token) } catch { return .unreadable }
        let answer = await MovedPC.ask(host: host, port: port, token: token, key: key, link: makeUDPLink(port), attempts: attempts)
        // A reply can be waiting for the main actor when the attempt ends.
        guard !Task.isCancelled, current() else { return .silent }
        let isLast = lastTarget.map { $0.host == host && $0.port == port } ?? false
        switch answer {
        case .same:
            ProvenPCs.remember(PairingStore.address(host: host, port: port), pairing: token)
            if isLast { attemptPCProves = true }
        case .other: if isLast { attemptPCProves = false }
        case .silent, .unreadable: break
        }
        return answer
    }

    /// The key a PC that `pairing` stands for shows it holds, if there is one.
    private func privateKey(_ pairing: Data) throws -> ClientKey? {
        guard let hostId = PairingStore.privateHost(pairing), let ring = try privateKeys.load(hostId: hostId) else { return nil }
        return ring.believedActive ?? ring.connectOrder().first
    }

    /// Where the PC paired at `host:port` showed video after none arrived
    /// there, kept for this pairing, with the pairing and the PC's name.
    private func rememberedAddress(host: String, port: UInt16) -> (to: NoVideoPaths.Address, token: Data, name: String)? {
        let host = host.trimmingCharacters(in: .whitespacesAndNewlines)
        let address = PairingStore.address(host: host, port: port)
        guard let token = (try? pairingStore.token(address: address)) ?? nil,
              let to = NoVideoPaths.better(than: host, port: port, pairing: token),
              let name = pairingStore.pcName(address: address) ?? RecentConnectionStore.shared.entry(host: host, port: port)?.name
        else { return nil }
        return (to, token, name)
    }

    /// Connecting to `from`, where the PC's video didn't arrive before, goes
    /// to the address where it did, once that address is on this iPad's own
    /// network and the PC there shows it holds this pairing and receives
    /// there: the address may belong to another device now. Only then does a
    /// HELLO2 with the token go there, as a move, with the same-PC checks of
    /// one. Otherwise the entry is forgotten and the attempt goes to `from`,
    /// as it does if that move fails (see `leaveRememberedAddress`).
    private func connectViaRemembered(from: (host: String, port: UInt16),
                                      _ remembered: (to: NoVideoPaths.Address, token: Data, name: String)) {
        endReconnectCycle()
        // Try again and a resume go to the address tapped.
        lastTarget = from
        connectionError = nil
        problem = nil
        state = .connecting
        redirectCheck?.cancel()
        redirectCheck = Task { @MainActor [weak self] in
            guard let self, !Task.isCancelled else { return }
            let to = remembered.to
            let toFrom = { [weak self] (result: String) in
                guard let self else { return }
                self.redirectCheck = nil
                self.state = .disconnected
                NoVideoPaths.forget(from: .init(host: from.host, port: from.port))
                self.startAttempt(.udp(host: from.host, port: from.port))
                self.record(.info, "connection", "no_video_fallback step=remembered result=\(result)")
            }
            let route = await self.localRoute(to.host, to.port)
            guard !Task.isCancelled else { return }
            guard let route, MovedPC.isLocal(to.host, over: route) else { return toFrom("not_local") }
            let same = await self.proves(host: to.host, port: to.port, token: remembered.token)
            guard !Task.isCancelled else { return }
            guard same else { return toFrom("not_confirmed") }
            self.redirectCheck = nil
            self.state = .disconnected
            self.pendingMove = Move(from: from, name: remembered.name, token: remembered.token, noVideo: true)
            self.pendingRedirect = from
            self.explicitPairingToken = remembered.token
            self.startAttempt(.udp(host: to.host, port: to.port))
            self.pendingRedirect = nil
        }
    }

    /// The attempt at a remembered address (see `connectViaRemembered`)
    /// passed its proof and failed after it: it ends with `end`, the entry is
    /// forgotten, and a new attempt goes to the address tapped. False when
    /// this attempt didn't go to a remembered address.
    private func leaveRememberedAddress(_ end: AttemptEnd, result: String) -> Bool {
        guard let from = attemptRedirect else { return false }
        NoVideoPaths.forget(from: .init(host: from.host, port: from.port))
        record(.info, "connection", "no_video_fallback step=remembered result=\(result)")
        disconnect(end)
        startAttempt(.udp(host: from.host, port: from.port))
        return true
    }

    func submitPairing() {
        guard awaitingPairing, let code = pairingPrompt?.submit() else { return }
        // Whose code it is, the user sees on that PC.
        attemptPC = nil
        // The code goes in a new HELLO2. The refused one ends here, as on the
        // PC, which wrote a line for its nonce.
        recordSummary(.retriedWithCode)
        summaryStartedAt = ProcessInfo.processInfo.systemUptime
        controlChannel?.retryPairing(code: code)
    }

    /// Whether the pairings are gone. The keychain can refuse.
    func forgetPairedHosts() -> Bool {
        microphone.forgetHosts()
        stopWake()
        WakeCards.forgetAll()
        NoVideoPaths.forgetAll()
        NoVideoSizes.forgetAll()
        ProvenPCs.forgetAll()
        KnownPCs.forgetAll()
        computers.forgetAll()
        do {
            try privateKeys.deleteAll()
            try pairingStore.forgetAll()
        } catch { return false }
        return true
    }

    /// A connection the user or a cable starts. It replaces any automatic
    /// reconnect cycle, so that cycle's count and kept failure end with it.
    func connect(target: ConnectionTarget) {
        guard state == .disconnected else { return }
        if case .udp = target { releasePicture() }
        if case .udp(let host, let port) = target,
           host.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || port == 0 { return }
        // The user picked a PC, or a cable took over.
        if !startingPCReturnTry { endPCReturn() }
        endReconnectCycle()
        endLostCheck()
        if case .udp(let host, _) = target, let typed = ConnectionProblem.typedAddress(host) {
            connectionError = nil
            problem = typed
            record(.warning, "connection", "Not connecting: the typed address looks like the pairing code")
            return
        }
        startAttempt(target)
    }

    /// A video session is ready on its first decoded frame. An input-only
    /// session is ready as soon as its PC and pairing have been checked.
    private func finishConnecting(_ normalizedHost: String, port: UInt16, isUSB: Bool, pairingAddress: String) {
        timeoutTask?.cancel()
        noPictureStreak = NoPictureStreak()
        endPCReturn()
        // The stream replaces the Connect screen, with any sheet it shows.
        choosingPC = false
        if waitsForGraphicsCard { problem = nil }
        releasePicture()
        state = .connected
        resumePictureControls()
        screen.pictureCame()
        streamingSince = Date()
        // A reconnect attempt that streams ends its cycle.
        endReconnectCycle()
        endLostCheck()
        cableWait = nil
        isReturning = false
        pictureIsSlow = false
        UserDefaults.standard.set(true, forKey: Self.returnKey)
        UserDefaults.standard.set(isUSB, forKey: Self.returnByCableKey)
        if isUSB && cableTookOver { showCableNotice() }
        cableTookOver = false
        wifiBeforeCable = nil
        transportMode = isUSB ? "USB" : "WiFi"
        StaysAwake.forPicture = UserDefaults.standard.flag(forKey: "keepScreenAwake")
        var saved = true
        if let move = attemptMove {
            saved = savedMove(move, to: (normalizedHost, port), pairingAddress: pairingAddress)
        } else {
            RecentConnectionStore.shared.add(host: isUSB ? (hostInfo?.hostName ?? "USB host") : normalizedHost,
                port: port, isUSB: isUSB, name: hostInfo?.hostName,
                found: foundAddresses.contains(pairingAddress))
        }
        if !isUSB && saved {
            UserDefaults.standard.set(normalizedHost, forKey: "lastHost")
            UserDefaults.standard.set(Int(port), forKey: "lastPort")
        }
        if !isUSB {
            learnProof(host: normalizedHost, port: port)
        }
        settleDrawingMode()
    }

    /// Asks the PC that streams, once, to prove its pairing, on a link of its
    /// own. A PC that can is asked again before an automatic reconnect; one
    /// that can't (an older version, or reached over a VPN) is dialled as before.
    private func learnProof(host: String, port: UInt16) {
        guard provenPairing((host, port)) == nil, let token = savedPairing(host: host, port: port) else { return }
        Task { @MainActor [weak self] in _ = await self?.proves(host: host, port: port, token: token) }
    }

    private func showCableNotice() {
        cableNotice?.cancel()
        nowUsingCable = true
        let seconds = timing.cableNoticeSeconds
        cableNotice = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(seconds))
            guard !Task.isCancelled else { return }
            self?.nowUsingCable = false
        }
    }

    /// What this iPad knows about the PC of an attempt (nil over the cable,
    /// which says nothing about its PC until it answers).
    private func noteAttempt(_ target: (host: String, port: UInt16)?, move: Move? = nil) {
        guard let target else {
            attemptPCName = nil
            attemptPCKnown = false
            attemptPrivatePCs = []
            attemptPCProves = false
            return
        }
        attemptPCName = move?.name ?? attemptName(host: target.host, port: target.port) ?? attemptPCName
        attemptPCKnown = move != nil || unansweredScan(at: PairingStore.address(host: target.host, port: target.port)) != nil
            || savedPairing(host: target.host, port: target.port) != nil
            || RecentConnectionStore.shared.entry(host: target.host, port: target.port) != nil
        attemptPCProves = move != nil || provenPairing(target) != nil
        let pc = pc(at: target, key: attemptPairing(target))
        attemptPrivatePCs = PrivateConnection.isOn ? privatePCs(called: pc.names, saved: pc.key) : []
        if attemptPCName == nil { attemptPCName = attemptPrivatePCs.first.flatMap { KnownPCs.names(of: $0).last } }
        attemptIsAtHome = homeAddress(target.host)
    }

    /// Starts one attempt. The reconnect cycle calls this directly, so its
    /// own attempts don't end it.
    private func startAttempt(_ target: ConnectionTarget) {
        stopCardSearch()
        guard state == .disconnected else { return }
        alternatives = []
        let normalizedHost: String
        let port: UInt16
        let receiver: any MediaLink
        switch target {
        case .udp(let host, let targetPort):
            normalizedHost = host.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !normalizedHost.isEmpty, targetPort != 0 else { return }
            SupportDiagnostics.noteTypedAddress(normalizedHost)
            port = targetPort
            receiver = makeUDPLink(port)
            // A moved attempt becomes the target to retry only once the PC
            // there is the saved one (see onSessionEstablished).
            if pendingMove == nil { lastTarget = (normalizedHost, port) }
        case .usb(let link):
            normalizedHost = "USB"
            port = 9877
            receiver = link
            if lastTarget == nil, let host = UserDefaults.standard.string(forKey: "lastHost"), !host.isEmpty {
                let savedPort = UserDefaults.standard.integer(forKey: "lastPort")
                lastTarget = (host, UInt16(exactly: savedPort).flatMap { $0 == 0 ? nil : $0 } ?? 9876)
            }
        }
        let isUSB = receiver.isUSB
        let pairingAddress = isUSB ? "USB" : PairingStore.address(host: normalizedHost, port: port)
        let pcTarget = isUSB ? "USB" : "\(normalizedHost):\(port)"
        // What one PC said about Apple Devices says nothing about another.
        if appleDevicesUnreachable?.target != pcTarget { keepAppleDevicesSighting(nil) }
        let decision = isUSB ? cableDecision : decision
        if isUSB { cableDecision = .none } else { self.decision = .none }
        let asked = explicitPairingToken
        explicitPairingToken = nil
        var saved: Data?
        do { saved = try pairingStore.token(address: pairingAddress) } catch {
            // Without them it can't tell which PCs it only speaks to sealed.
            if PrivateConnection.isOn { return cannotReadPairings(error, over: receiver) }
        }
        attemptMove = isUSB ? nil : pendingMove
        pendingMove = nil
        attemptRedirect = isUSB ? nil : pendingRedirect
        pendingRedirect = nil
        attemptPC = isUSB ? nil : pendingPC
        pendingPC = nil
        noVideoFallback = nil
        noVideoStep = nil
        sessionMediaSize = nil
        mediaSizeFromStep = false
        mediaSizeKey = nil
        deckStaysForCable = false
        let continuing = normalizedHost == debugState.host && port == debugState.port
            && firstFrameAt == nil && ProcessInfo.processInfo.systemUptime - attemptStartedAt < 600
        recentAttempts = continuing ? recentAttempts + 1 : 1
        let connectionID = UUID()
        currentAttempt.withLock { $0 = connectionID }
        // The cable says nothing about which PC is on it until it answers.
        noteAttempt(isUSB ? nil : (normalizedHost, port), move: attemptMove)
        let isScanned = scannedKey.map { $0.address == pairingAddress && $0.key == asked } == true
        let scan = isScanned ? scannedKey?.scan : nil
        if !isUSB, let pairing = saved, !isNamed(pairing, at: pairingAddress) { saved = nil }
        let pairingToken = PrivateConnection.pairing(saved: saved, asked: asked, scan: scan) ?? Data(count: 16)
        // Listed or answered now; that it was found once says nothing.
        pcSeen = isUSB || attemptMove != nil || attemptPC != nil
            || discoveryForHelp?.hosts.contains { $0.address == normalizedHost && $0.port == port } == true
        pictureIsSlow = false
        // Someone who asked for the cable still sees it while the PC that
        // went away is tried again.
        if isUSB || reconnectCycleID == nil { cableWait = nil }
        transportMode = isUSB ? "USB" : "WiFi"
        if isUSB { usbStatus = "USB: connecting" }
        fpsCounter = FPSCounter()

        state = .connecting
        connectionError = nil
        problem = nil
        linkFailure = nil
        versionMismatch = nil
        signalLost = false
        pcLocked = false
        macNeedsScreenRecording = false
        linuxScreenNotice = nil
        pcNoDisplay = false
        pcGraphicsCard = nil
        graphicsCardFreeAt = nil
        saysItRestarts = false
        restartDuringHold = false
        deferredStall = nil
        pcSentVideo = false
        clearRestartNotice()
        secondScreenNeedsWindows11 = false
        degradedSinceUs = nil
        prevCounters = FrameAssembler.Counters()
        diagnostics.removeAll()
        didExtendTimeout = false
        waitedForFirstRestart = false
        streamCounters = StreamCounters()
        waitingForStream = false
        attemptStartedAt = ProcessInfo.processInfo.systemUptime
        sessionAcceptedAt = nil
        firstFrameAt = nil
        summaryStartedAt = attemptStartedAt
        videoSize = .zero
        let drawing = DrawingProfile(enabled: UserDefaults.standard.bool(forKey: "drawingMode"), isUSB: isUSB)
        sessionDrawingMode = drawing.enabled
        let onlyDeck = UserDefaults.standard.bool(forKey: Self.onlyDeckKey)
        sessionWantsOnlyDeck = onlyDeck
        let wantsInput = !onlyDeck && drawing.enabled || !onlyDeck && UserDefaults.standard.flag(forKey: "controlPC")
        sessionWantsInput = wantsInput
        sessionFrameRate = UserDefaults.standard.frameRatePreference()
        let wantsAudio = !onlyDeck && !drawing.enabled && (audioPreference ?? UserDefaults.standard.flag(forKey: "playPCaudio"))
        sessionWantsAudio = wantsAudio
        audioStats = AudioStats()
        debugState = ConnectionDebugState(attemptID: connectionID, host: normalizedHost, port: port)
        // Watched for from the start: a PC listed by the time the card goes
        // up is asked then.
        if !isUSB, attemptMove == nil, attemptRedirect == nil, reconnectCycleID == nil {
            watchForPC(host: normalizedHost, port: port)
        }
        record(.info, "connection", "Starting connection attempt=\(connectionID) transport=\(transportMode) to \(normalizedHost):\(port) drawing=\(drawing.enabled) input=\(wantsInput) audio=\(wantsAudio)")
        if attemptMove != nil {
            record(.info, "connection", attemptMove?.noVideo == true
                ? "Trying the PC at another of its addresses: its video didn't arrive at the first"
                : "Trying the saved PC at the new address Bonjour gave")
        }
        if attemptRedirect != nil { record(.info, "connection", "no_video_fallback step=remembered result=tried") }

        let decoder = VideoDecoder()
        let metrics = ReceiverMetrics()
        let assembler = FrameAssembler()
        let audio = wantsAudio ? AudioPlayer() : nil
        waitingForReplacement = holdsPicture
        if waitingForReplacement { audio?.setEnabled(false) }
        audio?.onError = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.warning, "audio", message)
            }
        }
        receiver.onAudioPacket = { [weak self, weak audio] header, opus in
            guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
            audio?.receive(header: header, opus: opus)
        }

        assembler.onDiagnostic = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.warning, "assembly", message)
            }
        }
        assembler.onInfo = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.info, "assembly", message)
            }
        }

        decoder.onFrameDecoded = { [weak self] pixelBuffer, timestampUs, sequence in
            guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
            // Store frame in lock-protected slot (no Sendable boundary crossed).
            // A frame that came out after a newer one is never shown.
            guard self.frameSlot.set(pixelBuffer, sequence: sequence) else {
                Logger(subsystem: "com.eternal.monitor", category: "decode").debug("Refused frame \(sequence) output after a newer one")
                return
            }
            // Capture only the scalars we need — avoids sending CVPixelBuffer across boundary
            let ts = timestampUs
            let decodedAt = ProcessInfo.processInfo.systemUptime
            metrics.recordDecoded(at: ControlChannel.clientNowUs(), captureUs: ts)
            let frameWidth = CVPixelBufferGetWidth(pixelBuffer)
            let frameHeight = CVPixelBufferGetHeight(pixelBuffer)
            Task { @MainActor in
                guard self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.debugState.decodedFrames += 1
                self.debugState.lastDecodedTimestampUs = ts
                self.lastFrameAt = decodedAt
                if self.pcRestarting { self.record(.info, "ctrl", "Picture back after the PC's stream restart") }
                self.clearRestartNotice()
                if self.restartDuringHold { self.restartDuringHold = false }
                self.deferredStall = nil
                if self.debugState.decodedFrames == 1 {
                    self.firstFrameAt = decodedAt
                    self.record(.info, "decode", "First frame decoded successfully" + self.attemptTimings)
                    self.endNoVideoStep("video")
                    self.noVideoFallback = nil
                    self.settleMediaSize()
                    self.finishConnecting(normalizedHost, port: port, isUSB: isUSB, pairingAddress: pairingAddress)
                    E2E.firstFrame(width: frameWidth, height: frameHeight, link: isUSB ? "usb" : "udp")
                }
                self.fpsCounter.tick()
                if E2E.enabled && self.debugState.decodedFrames % 60 == 0 {
                    E2E.stats(
                        decoded: self.debugState.decodedFrames,
                        width: frameWidth,
                        height: frameHeight,
                        fps: self.fpsCounter.currentFPS,
                        counters: self.frameAssembler?.counters.withLock { $0 } ?? .init(),
                        decodeDepth: self.videoDecoder?.decodeDepth ?? 0
                    )
                }
                if self.signalLost {
                    self.signalLost = false
                    self.resumePictureControls()
                }
                self.degradedSinceUs = nil
                if Int(self.videoSize.width) != frameWidth || Int(self.videoSize.height) != frameHeight {
                    self.videoSize = CGSize(width: frameWidth, height: frameHeight)
                }
                if let offset = self.controlChannelBox.value?.clockSnapshot.withLock({ $0.offsetUs }),
                   let lag = Self.latencyMs(captureUs: ts, offsetUs: offset, nowUs: ControlChannel.clientNowUs()) {
                    self.lagMs = lag
                }
            }
        }

        decoder.onNeedsKeyframe = { [weak self, weak controlChannelBox] in
            guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
            controlChannelBox?.value?.sendKeyframeRequest(
                streamEpoch: 0, lastCompleteSeq: 0, reason: .decodeError
            )
        }
        // A picture held 2 s: the strongest request short of reconnecting.
        decoder.onRestartStream = { [weak self, weak controlChannelBox] in
            guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
            controlChannelBox?.value?.sendKeyframeRequest(streamEpoch: 0, lastCompleteSeq: 0, reason: .resume)
        }
        // Held 5 s: reconnect, as for a PC that stopped responding.
        decoder.onStalled = { [weak self] in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }), self.state == .connected else { return }
                // A frame can arrive between the decoder's timer and this
                // callback. A network gap has its own liveness deadline.
                guard let held = self.videoDecoder?.keyframeWaitUs, held >= VideoDecoder.reconnectAfterUs else { return }
                let last = self.controlChannel?.lastHeartbeatAtUs.withLock { $0 } ?? 0
                let silent = last > 0 && ControlChannel.clientNowUs() &- last > self.livenessTimeoutUs
                if self.saysItRestarts || self.restartDuringHold || self.signalLost || silent {
                    self.deferredStall = UUID()
                    return
                }
                self.record(.warning, "decode", "Picture held 5 s without a keyframe — reconnecting")
                self.beginReconnect(.pcStoppedResponding, end: .pictureStalled)
            }
        }

        decoder.onEvent = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.info, "decode", message)
            }
        }
        decoder.onFailure = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else {
                    // A late failure of an ended attempt still reaches the support log.
                    SupportDiagnostics.shared.record("error", "decode", message)
                    return
                }
                self.record(.error, "decode", message)
            }
        }

        assembler.onFrameAssembled = { [weak self, weak decoder, weak assembler, weak controlChannelBox, streamCounters] data, seq, captureTsUs, isKeyframe in
            guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
            if isKeyframe { controlChannelBox?.value?.noteKeyframeAssembled() }
            streamCounters.recordAssembled(bytes: data.count)
            streamCounters.recordParsed()
            decoder?.decode(packet: FramePacket(
                seq: seq,
                timestampUs: captureTsUs,
                data: data,
                width: 0,
                height: 0,
                isKeyframe: isKeyframe,
                // The reassembler only accepts the current epoch's fragments.
                streamEpoch: assembler?.counters.withLock { $0.streamEpoch } ?? 0
            ))
        }

        receiver.assembler = assembler

        let toLink = { [weak receiver] (data: Data) -> Void in receiver?.send(data) }
        var pc = pc(at: isUSB ? nil : (normalizedHost, port), key: isUSB || !PairingStore.valid(pairingToken) ? nil : pairingToken)
        pc.isScanned = isScanned
        let connection = privateConnection(to: pc, scan: scan, decision: decision, pairingAddress: pairingAddress, over: receiver, send: toLink)
        receiver.datagrams.privateConnection = connection
        let channel = ControlChannel(queue: receiver.controlQueue, send: connection.map { $0.sendFromApp } ?? toLink)
        controlChannelBox.value = channel
        // Each channel has one session.
        fingers.startOver()
        pointerOverlay.reset()
        channel.pointer = pointerOverlay
        assembler.rttUs = { [weak channel] in channel?.clockSnapshot.withLock { $0.rttUs } ?? 10_000 }
        assembler.onNack = { [weak channel] nack in channel?.sendNack(nack) }
        assembler.onNeedsKeyframe = { [weak channel] epoch, seq in
            channel?.sendKeyframeRequest(streamEpoch: epoch, lastCompleteSeq: seq, reason: .gapLoss)
        }
        // Video arrives but the first frame never completes: ask for a fresh
        // keyframe. The PC's packet size is its own setting; no message
        // asks it for smaller datagrams.
        assembler.onNoFrameYet = { [weak self, weak channel] epoch, missing in
            channel?.sendKeyframeRequest(streamEpoch: epoch, lastCompleteSeq: 0, reason: .startup)
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.warning, "assembly", "Video arrives but no frame completed in 2 s; asked the PC for a fresh keyframe: \(missing)")
            }
        }
        channel.reportProvider = { [weak assembler, weak channel, weak decoder, weak audio] in
            var report = metrics.makeReport(assembler: assembler?.counters.withLock { $0 } ?? .init(),
                decodeDepth: decoder?.decodeDepth ?? 0,
                clock: channel?.clockSnapshot.withLock { $0 } ?? .init(),
                now: ControlChannel.clientNowUs())
            let stats = audio?.stats ?? AudioStats()
            report.audioPacketsLost = UInt32(clamping: stats.lost)
            report.audioBufferMs = UInt16(clamping: stats.bufferMs)
            report.pointerShapeId = channel?.pointer?.completeShapeId ?? 0
            return report
        }
        channel.onHelloAttempt = { [weak self] attempt, total in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.debugState.helloAttempts = attempt
                self.record(.info, "ctrl", "HELLO2 attempt \(attempt)/\(total) to \(normalizedHost):\(port)")
            }
        }
        channel.onDiagnostic = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.info, "ctrl", message)
            }
        }
        let originalPC = attemptPC
        channel.onSessionEstablished = { [weak self, weak channel, weak receiver, weak assembler, weak decoder, weak connection] info in
            // The person's code chooses the PC, as in `submitPairing`. This
            // queue lets the video in and has to know it by itself.
            let expectedPC = channel?.retriedWithCode == true ? nil : originalPC
            let tablet = info.hostCaps & HelloAck.hostCapTablet != 0
            let hasDeck = info.hostCaps & HelloAck.hostCapDeck != 0
            let noPicture = tablet || onlyDeck && hasDeck
            let acceptedAt = ProcessInfo.processInfo.systemUptime
            let pairing = connection.flatMap { $0.hasSession ? $0.hostId : nil }.map(PairingStore.reference)
            var info = info
            // Its keys show which PC it is, as a token given back does.
            let isSamePC = !isUSB && PairingStore.valid(pairingToken) && (pairing == pairingToken || connection?.isOffered == true)
            // Or it is one this iPad has a key for, met where an older pairing is saved.
            let isKnownPC = !isUSB && PairingStore.valid(pairingToken) && connection?.hadKey == true
            if let pairing {
                let expectedPrivatePC = expectedPC.flatMap { PairingStore.privateHost($0.pairing) } != nil
                info.authToken = !expectedPrivatePC && (isSamePC || isKnownPC) ? pairingToken : pairing
            }
            if noPicture || expectedPC?.accepts(info) == false {
                // Only the media demultiplexer checks this id. Leave it closed
                // for video AND audio, even if a stale packet gets through.
                receiver?.setAcceptedSessionId(0)
                receiver?.assembler = nil
            } else {
                assembler?.repairEnabled = !isUSB && info.hostCaps & HelloAck.hostCapNack != 0
                decoder?.setFrameSeqContiguous(info.hostCaps & HelloAck.hostCapContiguousFrameSeq != 0)
                assembler?.framePeriodUs = 1_000_000 / UInt64(max(1, info.streamConfig.fps))
                receiver?.setAcceptedSessionId(info.sessionId)
            }
            let provenOldKey = connection?.provenOldKey
            let cameraWay = Self.cameraWay(in: connection)
            if let hostId = pairing.flatMap(PairingStore.privateHost) {
                KnownPCs.connectedPrivately(hostId, names: [info.hostName])
            } else if PrivateConnection.isOn {
                if PairingStore.valid(info.authToken) {
                    KnownPCs.noLongerAllowed(info.hostName)
                } else if isUSB || !PairingStore.valid(pairingToken) {
                    KnownPCs.connectedWithoutKey(info.hostName)
                }
            }
            Task { @MainActor [info] in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                // Older PCs need not repeat the token they just accepted.
                let identity = PairingStore.valid(info.authToken) ? info.authToken : expectedPC?.pairing
                if let held = self.heldPairing, held != identity { self.releasePicture() }
                // An automatic try streams only from the PC it expects,
                // whatever answered at that address.
                if let expected = self.attemptPC, !expected.accepts(info) {
                    self.record(.warning, "connection", "pc_return result=other_pc")
                    self.disconnect(.otherPC)
                    self.endReconnectCycle()
                    self.problem = .noReply(usb: false)
                    self.noteSilentPC()
                    return
                }
                if let move = self.attemptMove {
                    guard Self.isSamePC(move, info) else {
                        self.record(.warning, "connection", "The PC at the new address isn't the saved one")
                        if self.leaveRememberedAddress(.otherPC, result: "other_pc") { return }
                        self.disconnect(.otherPC)
                        self.problem = .noReply(usb: false)
                        return
                    }
                    self.lastTarget = (normalizedHost, port)
                }
                self.sessionAcceptedAt = acceptedAt
                if case .pcNotStreaming = self.lostPC?.reason { self.lostPC?.reason = nil }
                self.noteAnswer(from: info.hostName, at: isUSB ? nil : pairingAddress)
                self.noVideoFallback = !noPicture && !isUSB && info.hostCaps & HelloAck.hostCapMediaSize != 0
                    ? NoVideoFallback(wait: self.timing.noVideoStepSeconds) : nil
                let sessionToken = PairingStore.valid(info.authToken) ? info.authToken : pairingToken
                // Wi-Fi PCs can accept a saved pairing without sending it
                // back. A cable, by itself, says nothing about the PC on it.
                let pictureToken = isUSB ? info.authToken : sessionToken
                self.picturePairing = PairingStore.valid(pictureToken) ? pictureToken : nil
                if self.noVideoFallback != nil, PairingStore.valid(sessionToken) {
                    self.startWithRememberedSize(connectionID, address: .init(host: normalizedHost, port: port),
                                                 pairing: sessionToken)
                }
                self.acceptedAddresses.insert("\(normalizedHost):\(port)")
                self.noPictureStreak.answered(by: info.hostName, pairingToken: info.authToken,
                                              at: isUSB ? nil : "\(normalizedHost):\(port)")
                self.livenessTimeoutUs = UInt64(info.livenessTimeoutMs) * 1000
                self.movedLookup?.cancel()
                self.hostInfo = info
                self.sessionCamera = cameraWay
                if let cameraWay {
                    let name = self.sessionComputer?.fullInText ?? info.hostName
                    if !self.picturePaused { self.camera.connected(to: name, send: cameraWay) }
                    // Install the new sender even while the last picture is held.
                    // Offers stay blocked until the replacement picture arrives.
                    if let pairing, !self.sessionHostIsMac, !self.sessionWantsOnlyDeck {
                        self.microphone.connect(host: pairing, name: name, session: connectionID, send: cameraWay)
                    }
                }
                self.notPrivate = pairing != nil || !PrivateConnection.isOn ? nil : NotPrivate(info)
                let changesScreen = info.hostCaps & HelloAck.hostCapScreenControls != 0
                self.soundTold = nil
                self.screen.sessionStarted(supported: changesScreen, with: .init(
                    name: info.hostName, pairing: PairingStore.valid(info.authToken) ? info.authToken : Data(),
                    isMac: self.sessionHostIsMac))
                if isUSB { self.cablePCAnswers = changesScreen }
                self.oldPCPrompt.answered(hostName: info.hostName, pairingToken: info.authToken,
                                          hostCaps: info.hostCaps, address: isUSB ? nil : normalizedHost)
                if self.waitingForStream {
                    self.waitingForStream = false
                    if case .pcNotStreaming = self.problem { self.problem = nil }
                    self.armConnectTimeout(seconds: self.timing.connectTimeoutSeconds)
                }
                let seen = self.now()
                self.keepAppleDevicesSighting(info.hostCaps & HelloAck.hostCapUSB == 0 && self.sessionKind == .windows
                    ? AppleDevicesSighting(target: pcTarget, at: seen,
                                           until: seen.addingTimeInterval(self.timing.appleDevicesNoteSeconds))
                    : nil)
                self.startDeviceSettings(trusted: isUSB || pairing != nil || self.awaitingPairing || PairingStore.valid(pairingToken))
                if self.awaitingPairing {
                    self.awaitingPairing = false
                    self.pairingPrompt = nil
                    self.armConnectTimeout(seconds: self.timing.connectTimeoutSeconds)
                }
                // A PC from before that key takes its lasting one from the QR
                // code and doesn't send it again.
                let scanned = isUSB ? nil : self.unansweredScan(at: pairingAddress)
                if !isUSB { self.scannedKey = nil }
                // The person said yes to its name, so its key goes by that now.
                let renamed = !isUSB && decision == .openly(info.hostName) ? pairingToken : nil
                if let pairing, pairing != pairingToken {
                    // From now on this iPad connects to it with its keys.
                    self.attemptMove?.token = pairing
                    do {
                        try self.pairingStore.save(token: pairing, hostName: info.hostName, address: pairingAddress, replaces: !isUSB)
                    } catch { self.record(.warning, "pairing", "Pairing was not saved on this iPad. Pair again next time.") }
                }
                if let pairing {
                    do { try self.pairingStore.moveOver(name: info.hostName, from: provenOldKey, to: pairing) }
                    catch { self.record(.warning, "pairing", "The PC's older keys weren't replaced on this iPad") }
                }
                if pairing == nil, let pairing = PairingStore.valid(info.authToken) ? info.authToken : scanned ?? renamed {
                    // Two PCs may take turns on the cable, each with its own.
                    do { try self.pairingStore.save(token: pairing, hostName: info.hostName, address: pairingAddress,
                                                    replaces: !isUSB || !PrivateConnection.isOn) }
                    catch { self.record(.warning, "pairing", "Pairing was not saved on this iPad. Pair again next time.") }
                }
                if isUSB {
                    self.usbStatus = "USB: connected to \(info.hostName)"
                    self.cableBusyInARow = 0
                }
                self.hostStreamConfig = info.streamConfig
                // This try asked for the buttons alone, and somebody went back
                // to the screen before the PC answered.
                if onlyDeck, !self.sessionWantsOnlyDeck { return self.startOver() }
                if hasDeck { self.startDeck(with: info.hostName, over: channel) }
                if noPicture {
                    self.audioPlayer?.stop()
                    self.audioPlayer = nil
                    self.sessionWantsAudio = false
                    self.videoDecoder?.shutdown()
                    self.videoDecoder = nil
                    self.frameAssembler = nil
                    self.finishConnecting(normalizedHost, port: port, isUSB: isUSB, pairingAddress: pairingAddress)
                    E2E.emit("E2E_TABLET_READY link=\(isUSB ? "usb" : "udp")")
                }
                self.record(
                    .info, "ctrl",
                    "Connected to \(info.hostName) session_id=\(info.sessionId) host_caps=\(info.hostCaps) liveness_ms=\(info.livenessTimeoutMs) config=\(info.streamConfig)"
                )
            }
        }
        channel.onRejected = { [weak self, weak channel, weak connection] status in
            // Read on the channel's queue, where the refusal was recorded.
            let mismatch = channel?.lastMismatch
            let needsPairing = connection?.needsPairing == true
            let showsNoCode = connection?.showsNoCode == true
            let stop = connection?.stopReason
            let pc = channel?.refusedBy ?? ""
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                if let stop { return self.askPerson(stop, isUSB: isUSB) }
                if self.goesOnOverWiFi() { return }
                // The PC paired before may take sealed connections only by now.
                // Its code is for the address it is at.
                if needsPairing, self.attemptMove != nil {
                    self.attemptMove = nil
                    self.lastTarget = (normalizedHost, port)
                }
                // Nor did the PC an automatic try reached: no pairing prompt,
                // and the saved pairing stays.
                if !needsPairing, let expected = self.attemptPC, self.attemptMove == nil, status == .unauthorized || status == .rateLimited,
                   !expected.mayAskForCode || !(pc.isEmpty || expected.name == nil || pc == expected.name) {
                    self.record(.warning, "connection", "pc_return result=other_pc")
                    self.disconnect(.otherPC)
                    self.endReconnectCycle()
                    self.problem = .noReply(usb: false)
                    self.noteSilentPC()
                    return
                }
                // A PC that wants a code didn't take the saved PC's pairing:
                // it is another PC, and the saved pairing stays.
                if self.attemptMove != nil, status == .unauthorized || status == .rateLimited {
                    self.record(.warning, "connection", "The PC at the new address isn't the saved one: it asked for pairing")
                    if self.leaveRememberedAddress(.otherPC, result: "other_pc") { return }
                    self.disconnect(.otherPC)
                    self.endReconnectCycle()
                    self.problem = .noReply(usb: false)
                    self.noteSilentPC()
                    return
                }
                self.noteAnswer(from: pc, at: isUSB ? nil : pairingAddress)
                // Busy passes: the PC is streaming elsewhere, often to this
                // iPad's own cable session that hasn't closed yet. An
                // automatic cycle keeps retrying and shows it if it runs out.
                // Pairing and a version mismatch need the user, so they end it.
                if status == .busy {
                    self.lostPC?.reason = .pcBusy
                } else {
                    self.endReconnectCycle()
                    self.endLostCheck()
                }
                if status == .unauthorized || status == .rateLimited {
                    self.timeoutTask?.cancel()
                    self.didExtendTimeout = true
                    self.scannedKey = nil
                    // The saved pairing stays until a code replaces it: it
                    // may belong to another PC that had this address.
                    self.movedLookup?.cancel()
                    // The old picture would cover the screen for the code.
                    self.releasePicture()
                    self.awaitingPairing = true
                    let prompt = self.pairingPrompt ?? PairingModel()
                    prompt.kind = self.attemptComputer?.kind
                    prompt.goes(open: connection?.codeIsOpen == true)
                    if showsNoCode { prompt.showsNoCode() } else { prompt.reject(status) }
                    self.pairingPrompt = prompt
                    self.record(.info, "pairing", status == .rateLimited ? "Pairing rate limited for 60 seconds" : "Pairing code required")
                    return
                }
                switch status {
                case .busy:
                    self.problem = .pcBusy
                case .tabletNeedsInput:
                    self.problem = .tabletNeedsInput
                    self.connectionError = Trouble(.tabletNeedsInput, onlyDeck: self.sessionWantsOnlyDeck).detail.text
                case .versionUnsupported:
                    self.versionMismatch = mismatch
                    self.connectionError = self.versionMismatch?.message ?? VersionMismatch.unknownMessage
                default:
                    self.connectionError = L("Your PC turned down the connection. Look at EternalMonitor on the PC.", on: self.attemptComputer?.kind)
                }
                self.record(.error, "ctrl", self.connectionError ?? self.problem.map { "\($0)" } ?? "rejected")
                switch status {
                case .busy: self.disconnect(.pcBusy)
                case .versionUnsupported where mismatch == .pcOlder: self.disconnect(.oldPC)
                default: self.disconnect(.pcRefused)
                }
                // Over the cable the PC dials again a second later, and would
                // be turned down again: wait for a change instead.
                if isUSB, status == .tabletNeedsInput {
                    self.holdCable(.tabletNeedsInput)
                } else if isUSB, status == .busy || status == .versionUnsupported {
                    self.holdCable(status == .busy ? .busy : .version)
                }
            }
        }
        channel.onPCNotStreaming = { [weak self] status, reason in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }),
                      let wait = ConnectionProblem.StreamWait(status, reason: reason) else { return }
                if wait == .failed("locked"), self.goesOnOverWiFi() { return }
                if self.problem != .pcNotStreaming(wait) {
                    self.record(.info, "ctrl", "PC isn't streaming (\(status)\(reason.isEmpty ? "" : " \(reason)")); waiting for it")
                }
                // No reconnect attempt is spent while the PC says why it
                // isn't streaming. If it stops answering, the timeout says so.
                self.reachedComputer()
                self.movedLookup?.cancel()
                self.waitingForStream = true
                // A code on its way there goes on being sent. Its screen would
                // hide what to do on the PC.
                if self.pairingPrompt?.submitting == true { self.pairingPrompt = nil }
                self.problem = .pcNotStreaming(wait)
                self.lostPC?.reason = .pcNotStreaming(wait)
                self.armConnectTimeout(seconds: self.timing.connectTimeoutSeconds)
            }
        }
        channel.onHandshakeTimeout = { [weak self, weak receiver] in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                if self.awaitingPairing {
                    self.pairingPrompt?.timedOut()
                    return
                }
                if let receiver, receiver.legacyLookingDatagrams > 0 {
                    self.endReconnectCycle()
                    self.endLostCheck()
                    self.versionMismatch = .pcLegacy
                    self.connectionError = VersionMismatch.pcLegacy.message
                    self.record(.error, "ctrl", "Legacy v1 host detected")
                    self.disconnect(.legacyPC)
                    if isUSB { self.holdCable(.version) }
                } else {
                    self.record(.warning, "ctrl", "HELLO2 handshake got no reply yet")
                    self.noteSilentPC()
                    if self.leaveRememberedAddress(.pcMoved, result: "no_reply") {
                        // Back to the address tapped.
                    } else if !isUSB {
                        await self.lookForMovedPC(connectionID, host: normalizedHost, port: port)
                    }
                }
            }
        }
        channel.onBye = { [weak self, weak connection] reason in
            let stop = connection?.stopReason
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.info, "ctrl", "Host BYE (\(reason))")
                if let stop { return self.askPerson(stop, isUSB: isUSB) }
                // An error can be the PC reporting a lost link first.
                // Every deliberate goodbye ends the wait immediately.
                if reason != .error { self.releasePicture() }
                let failure = ConnectionProblem.pcGoodbye(reason)
                switch reason {
                case .hostShuttingDown:
                    // Only Stop and update on the PC sends this. The PC comes
                    // back on the new version, so reconnect as for a restart.
                    if self.reconnectCycleID != nil {
                        self.disconnect(.pcGoodbye)
                        self.reconnectFailure = failure
                        self.problem = failure
                        self.lostPC?.reason = failure
                    } else {
                        self.beginReconnect(.pcStoppedResponding, failure: failure, end: .pcGoodbye)
                    }
                case .error where self.screen.changingTo != nil:
                    self.followModeChange()
                case .userDisconnect, .hostDisconnected, .superseded, .hostSleeping, .hostPoweringOff:
                    // Disconnected from the PC, or another device took over:
                    // stay away until the user connects again. A PC that goes
                    // down is only watched for (see `problemChanged`).
                    self.endReconnectCycle()
                    self.endLostCheck()
                    if ![.hostSleeping, .hostPoweringOff].contains(reason) {
                        UserDefaults.standard.set(false, forKey: Self.returnKey)
                        // The PC keeps calling over the cable, or has another
                        // device now. After its Stop (`userDisconnect`) its
                        // next call is waited for: it streams again then.
                        if isUSB, reason != .userDisconnect { self.pauseCable() }
                    }
                    self.sleepingCablePC = isUSB && reason == .hostSleeping ? self.hostInfo?.authToken : nil
                    self.disconnect(.pcGoodbye)
                    self.problem = failure
                default:
                    // A PC that stops or restarts its stream may come back,
                    // as may one that stopped hearing this iPad (an error).
                    // A running cycle keeps going; otherwise start one.
                    if self.reconnectCycleID != nil {
                        self.disconnect(.pcGoodbye)
                        self.problem = failure
                        if failure.isAnswer { self.lostPC?.reason = failure }
                    } else {
                        self.beginReconnect(.pcStoppedResponding, failure: failure, end: .pcGoodbye)
                    }
                }
            }
        }
        channel.onHeartbeat = { [weak self, weak assembler] heartbeat in
            assembler?.framePeriodUs = 1_000_000 / UInt64(max(1, heartbeat.streamConfig.fps))
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.sayDeviceSettings()
                if let caps = heartbeat.hostCaps, let before = self.hostInfo?.hostCaps, caps != before {
                    self.hostInfo?.hostCaps = caps
                    self.record(.info, "ctrl", "Host capabilities changed host_caps=\(caps) before=\(before)")
                    if isUSB { self.cablePCAnswers = self.sessionChangesScreen }
                    if !self.sessionChangesScreen { self.screen.end() }
                    // This device was forgotten on the PC.
                    if !self.sessionHasDeck { self.deck.stop() }
                }
                if heartbeat.hostCaps != nil, self.hostInfo?.more != heartbeat.more { self.hostInfo?.more = heartbeat.more }
                if self.sessionTabletMode {
                    // Wi-Fi can deliver an older mapping after a newer one.
                    self.hostStreamConfig = TabletLayout.newer(heartbeat.streamConfig, than: self.hostStreamConfig)
                    return
                }
                self.hostStreamConfig = heartbeat.streamConfig
                if let frames = heartbeat.framesSent {
                    self.noVideoFallback?.heard(framesSent: frames, at: ProcessInfo.processInfo.systemUptime)
                    if frames > 0 { self.pcSentVideo = true }
                }
                let locked = heartbeat.notice == Heartbeat.noticePCLocked
                if locked != self.pcLocked {
                    if locked { self.releasePicture() }
                    self.pcLocked = locked
                    self.record(.info, "ctrl", locked ? "PC locked: holding the picture" : "PC unlocked")
                }
                self.saysItRestarts = heartbeat.notice == Heartbeat.noticeRestarting
                if self.saysItRestarts {
                    if self.videoDecoder?.keyframeWaitUs != nil { self.restartDuringHold = true }
                    self.noteRestartNotice()
                } else {
                    self.clearRestartNotice()
                }
                let linuxNotice = self.sessionKind == .linux &&
                    (heartbeat.notice == Heartbeat.noticeLinuxApproval || heartbeat.notice == Heartbeat.noticeLinuxStopped)
                    ? heartbeat.notice : nil
                if self.linuxScreenNotice != linuxNotice { self.linuxScreenNotice = linuxNotice }
                // A desktop picker can stay open longer than the first-frame
                // deadline. Only fresh approval heartbeats extend the wait.
                if linuxNotice == Heartbeat.noticeLinuxApproval, self.state == .connecting {
                    self.armConnectTimeout(seconds: self.timing.connectTimeoutSeconds)
                }
                let recordingOff = heartbeat.notice == Heartbeat.noticeScreenRecordingOff
                if recordingOff != self.macNeedsScreenRecording {
                    self.macNeedsScreenRecording = recordingOff
                    self.record(.info, "ctrl", recordingOff ? "Mac needs Screen Recording" : "Mac may show its screen")
                }
                let noDisplay = heartbeat.notice == Heartbeat.noticeNoDisplay
                if noDisplay != self.pcNoDisplay {
                    self.pcNoDisplay = noDisplay
                    self.record(.info, "ctrl", noDisplay ? "PC has no active display: holding the picture" : "PC display back")
                }
                let windows10 = heartbeat.notice == Heartbeat.noticeSecondScreenNeedsWindows11
                if windows10 != self.secondScreenNeedsWindows11 {
                    self.secondScreenNeedsWindows11 = windows10
                    if windows10 { self.record(.info, "ctrl", "PC mirrors: Second screen needs Windows 11") }
                }
                let card = PCGraphicsCard(notice: heartbeat.notice)
                if card != self.pcGraphicsCard {
                    self.pcGraphicsCard = card
                    self.record(.info, "ctrl", card.map { "PC can't capture from its graphics card screen=\($0)" }
                        ?? "PC captures from its graphics card again")
                }
                // A locked PC says only that. Its graphics card may still be
                // in the way after it.
                if self.waitsForGraphicsCard, !locked, !noDisplay, self.problem != card.map({ .pcGraphicsCard($0) }) {
                    self.problem = card.map { .pcGraphicsCard($0) }
                    if card == nil {
                        self.graphicsCardFreeAt = ProcessInfo.processInfo.systemUptime
                        self.armConnectTimeout(seconds: self.timing.connectTimeoutSeconds)
                    }
                }
            }
        }
        channel.onScreenState = { [weak self] state, seq in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.hearScreen(state, seq: seq)
            }
        }
        channel.onDeviceAsk = { [weak self] ask in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.hearDeviceAsk(ask)
            }
        }
        channel.onDeck = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                if !self.picturePaused { self.deck.hear(message) }
            }
        }
        connection?.onRenewed = { [weak self, weak channel] in
            channel?.startTalkOver()
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                // The PC knows nothing of these yet, and counts its wishes afresh.
                self.startDeviceSettings(trusted: self.pcIsTrusted)
                guard self.sessionHasDeck, let host = self.hostInfo?.hostName else { return }
                self.deck.stop()
                self.startDeck(with: host, over: channel)
            }
        }
        channel.onComputer = { [weak self] computer in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }), let host = self.hostInfo?.hostName else { return }
                var name: String? = computer.name
                if let connection = self.privateConnection, connection.hasSession, let hostId = connection.hostId, let known = self.knownPCs() {
                    if !known.isAnothers(computer.name, than: hostId) {
                        KnownPCs.connectedPrivately(hostId, names: [computer.name])
                    } else if !known.isPrivate([computer.name]) {
                        // An older PC's. A private one's is told apart where it is shown.
                        name = nil
                    }
                }
                self.computers.heard(self.attemptPCName ?? host, name: name, kind: Computer.Kind(computer.kind))
            }
        }
        channel.onStreamConfig = { [weak self, weak assembler] config in
            assembler?.framePeriodUs = 1_000_000 / UInt64(max(1, config.fps))
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.hostStreamConfig = config
            }
        }

        receiver.onControlDatagram = { [weak channel] data in
            channel?.handleControl(data)
        }
        let screen = Self.screenInUse
        let identity = ControlChannel.ClientIdentity(
            deviceName: DeviceName.current(),
            screenPxW: UInt16(clamping: Int(screen.nativeBounds.width)),
            screenPxH: UInt16(clamping: Int(screen.nativeBounds.height)),
            screenPtW: UInt16(clamping: Int(screen.bounds.width)),
            screenPtH: UInt16(clamping: Int(screen.bounds.height)),
            refreshHz: UInt8(clamping: maximumFPS(screen)),
            decoderCaps: Hello2.capDecodeH264 | Hello2.capDecodeHEVC,
            featureCaps: Self.featureCaps(wantsInput: wantsInput, wantsAudio: wantsAudio, isUSB: isUSB, onlyDeck: onlyDeck),
            deviceId: DeviceIdentity.load(),
            preferredFPS: drawing.preferredFPS(sessionFrameRate, maximum: maximumFPS(screen)),
            authToken: PairingStore.privateHost(pairingToken) == nil ? pairingToken : Data(count: 16)
        )
        record(.info, "connection", "Client capabilities pixels=\(identity.screenPxW)x\(identity.screenPxH) refresh=\(identity.refreshHz) preferred_fps=\(identity.preferredFPS) decoder_caps=\(identity.decoderCaps) feature_caps=\(identity.featureCaps)")
        E2E.emit("E2E_HELLO w=\(identity.screenPxW) h=\(identity.screenPxH) refresh_hz=\(identity.refreshHz)")
        receiver.onListenerReady = { [weak self, weak channel] actualPort in
            // UDP uses one socket for control and media. A router can translate
            // its port, so ask the host to reply to the port it actually sees.
            channel?.startHandshake(listenPort: isUSB ? actualPort : 0, identity: identity)
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.debugState.listenerReadyPort = actualPort
                self.record(.info, isUSB ? "usb" : "udp", isUSB ? "USB tunnel ready" : "Socket ready on ephemeral port \(actualPort)")
            }
        }
        receiver.onDatagramReceived = { [streamCounters] byteCount in
            // Link-queue side: just count. The 4 Hz flush loop below moves the
            // totals onto the MainActor.
            streamCounters.recordDatagram(bytes: byteCount)
        }
        receiver.onDatagramIgnored = { [weak self] message in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.warning, isUSB ? "usb" : "udp", message)
            }
        }
        receiver.onConnectionEstablished = { [weak self] in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                self.record(.info, isUSB ? "usb" : "udp", "Accepted stream from selected host")
            }
        }
        receiver.onError = { [weak self] error in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                // A path that isn't ready yet (no network, Local Network off)
                // is this iPad's situation, not a fault: a warning.
                let waiting = error.kind == .pathUnavailable || error.kind == .localNetworkDenied
                self.record(waiting ? .warning : .error, isUSB ? "usb" : "udp", "state=\(self.state) \(error.message)")
                let failure = ConnectionProblem.linkFailure(error, isUSB: isUSB, host: normalizedHost)
                // A live stream rides out transient errors, as does the wait
                // for the PC's graphics card; a USB link that failed for good
                // closes next, and that close reports this.
                guard self.state == .connecting, !self.waitsForGraphicsCard, self.graphicsCardFreeAt == nil else {
                    if isUSB { self.linkFailure = failure }
                    return
                }
                guard isUSB else {
                    if failure != .localNetworkBlocked, failure != .wifiOff,
                       self.hostInfo == nil, !self.awaitingPairing, !self.waitingForStream {
                        await self.recoverLink(failure, connectionID, host: normalizedHost, port: port)
                        guard self.currentAttempt.withLock({ $0 == connectionID }), self.state == .connecting,
                              self.hostInfo == nil, !self.awaitingPairing, !self.waitingForStream else { return }
                    }
                    self.disconnect(failure == .wifiOff ? .noNetwork : .linkFailed)
                    self.problem = failure
                    return
                }
                // Decide once, here, as a close would: fall back to Wi-Fi when
                // automatic reconnecting is on, otherwise show the cable
                // advice. beginReconnect disconnects, which retires
                // connectionID, so the close FramedLink sends next is ignored
                // instead of relabelling this as an unplugged cable.
                self.usbStatus = "USB: waiting for a cable"
                if self.stopsAfterClosingWithoutPicture() { return }
                self.beginReconnect(.cableUnplugged, failure: failure)
            }
        }

        receiver.onClosed = { [weak self] in
            Task { @MainActor in
                guard let self, self.currentAttempt.withLock({ $0 == connectionID }) else { return }
                if isUSB { self.usbStatus = "USB: waiting for a cable" }
                if self.stopsAfterClosingWithoutPicture() { return }
                // An ordinary close is the cable coming out; a close after a
                // classified failure keeps that failure's advice.
                self.beginReconnect(.cableUnplugged, failure: self.linkFailure)
            }
        }

        self.videoDecoder = decoder
        self.audioPlayer = audio
        self.frameAssembler = assembler
        self.controlChannel = channel
        self.privateConnection = connection
        self.mediaLink = receiver

        guard receiver.start(host: normalizedHost) else {
            connectionError = L("This iPad couldn't start the connection. Try again.")
            record(.error, "connection", "Receiver failed to start")
            disconnect(.receiverFailed)
            return
        }

        startStatsFlushLoop()

        // Timeout after N seconds (re-armed once when datagrams start arriving).
        armConnectTimeout(seconds: timing.connectTimeoutSeconds)
    }

    /// The sealed connection `pc.key` stands for, over `link`, or one the PC
    /// may offer. A code scanned for the PC (`scan`) pairs first.
    private func privateConnection(to pc: KnownPCs.PC, scan: Invitation?, decision: PrivateConnection.Decision, pairingAddress: String,
                                   over link: any MediaLink, send: @escaping (Data) -> Void) -> PrivateConnection? {
        let pairing = pc.key
        let hostId = pairing.flatMap(PairingStore.privateHost)
        // `startAttempt` stopped if they can't be read.
        guard hostId != nil || PrivateConnection.isOn, let known = knownPCs() else { return nil }
        let connection = PrivateConnection(hostId: hostId, scan: scan, isUSB: link.isUSB, pc: pc, known: known,
                                           decision: decision, keys: privateKeys, queue: link.controlQueue, send: send,
                                           deliver: { [weak datagrams = link.datagrams] in datagrams?.deliver($0) },
                                           hasRoom: { [weak link] in link?.hasRoom ?? false })
        connection.onPaired = { [weak self, weak connection] hostName in
            guard let paired = connection?.hostId else { return }
            KnownPCs.connectedPrivately(paired, names: [hostName])
            // The key is stored and the offer has proved the old key. Even
            // if this link drops before session acceptance, those aliases
            // should reconnect with the new key next time.
            let old = connection?.provenOldKey
            Task { @MainActor in
                guard let self else { return }
                if let old {
                    do { try self.pairingStore.moveOver(name: hostName, from: old, to: PairingStore.reference(paired)) }
                    catch { self.record(.warning, "pairing", "The PC's older keys weren't replaced on this iPad") }
                }
                guard paired == hostId, let pairing else { return }
                if self.scannedKey?.key == pairing { self.scannedKey?.scan = nil }
                do { try self.pairingStore.save(token: pairing, hostName: hostName, address: pairingAddress) }
                catch { self.record(.warning, "pairing", "Pairing was not saved on this iPad. Pair again next time.") }
            }
        }
        connection.onDiagnostic = { [weak self] message in
            Task { @MainActor in self?.record(.info, "private", message) }
        }
        connection.announcesMicrophone = true
        connection.onWake = { [weak self, weak connection] id, card in
            Task { @MainActor in
                guard let self, let connection, self.privateConnection === connection else { return }
                WakeCards.save(card, for: PairingStore.reference(id))
            }
        }
        connection.onCamera = { [weak self, weak connection] kind, body in
            let received = ProcessInfo.processInfo.systemUptime
            // Preserve the private queue's order when a withdrawal follows an offer.
            DispatchQueue.main.async { [weak self, weak connection] in
                guard let self, let connection, self.privateConnection === connection else { return }
                if kind == DisplayMic.capability {
                    guard self.state == .connected, !self.pcLocked, !self.signalLost, !self.picturePaused,
                          !self.showsOnlyDeck, !self.missesDeck else { return }
                    self.microphone.hear(body, received: received)
                } else {
                    self.camera.heard(kind, body)
                }
            }
        }
        return connection
    }

    private func knownPCs() -> KnownPCs? {
        let recents = RecentConnectionStore.shared.connections
        if !KnownPCs.hasTakenOver { try? pairingStore.nameScannedKeys(from: recents) }
        return (try? pairingStore.known()).map { KnownPCs(pairings: $0, recents: recents, now: now()) }
    }

    /// The PC an attempt goes to, by its name and the one the list shows it
    /// with, never by its address. Nil: whatever is on the cable.
    private func pc(at target: (host: String, port: UInt16)?, key: Data?) -> KnownPCs.PC {
        guard let target else { return KnownPCs.PC() }
        let listed = discoveryForHelp?.hosts.first { $0.address == target.host && $0.port == target.port }
        return KnownPCs.PC(names: [attemptPCName, listed?.announced?.name].compactMap { $0 }, key: key)
    }

    /// The pairing an attempt at `target` would go with.
    private func attemptPairing(_ target: (host: String, port: UInt16)) -> Data? {
        let address = PairingStore.address(host: target.host, port: target.port)
        return savedPairing(host: target.host, port: target.port).flatMap { isNamed($0, at: address) ? $0 : nil }
    }

    /// Whether the PC of this attempt goes by a name of the private one that
    /// `pairing`, saved for its address, stands for. Another PC may be there
    /// by now.
    private func isNamed(_ pairing: Data, at address: String) -> Bool {
        guard let hostId = PairingStore.privateHost(pairing), let name = attemptPCName else { return true }
        if let saved = pairingStore.pcName(address: address), !KnownPCs.forms(saved).isDisjoint(with: KnownPCs.forms(name)) { return true }
        return KnownPCs.privatePCs(called: [name]).contains(hostId)
    }

    /// The private PCs that go by one of `names`, and the one that the pairing
    /// `saved` stands for.
    private func privatePCs(called names: [String], saved: Data?) -> [Id16] {
        let named = KnownPCs.privatePCs(called: names) + ((try? pairingStore.privateHosts(names: names)) ?? [])
        return Array(Set(named + [saved.flatMap(PairingStore.privateHost)].compactMap { $0 }))
    }

    private func startDeck(with computer: String, over channel: ControlChannel?) {
        guard !picturePaused else { return }
        deck.onShow = { [weak self] full in
            guard let self, full != self.sessionOnlyDeck || self.isSwitchingDeck else { return }
            self.beOnlyDeck(full)
        }
        deck.start(with: computer, isMac: sessionHostIsMac, isFull: sessionOnlyDeck,
                   hasPencil: !PencilGesture.here.isEmpty && !sessionOnlyDeck) { [weak channel] in channel?.sendDeck($0) }
    }

    /// Nothing goes on with this PC by itself: the person decides, on a screen
    /// that says why.
    private func askPerson(_ stop: PrivateConnection.Stop, isUSB: Bool) {
        if goesOnOverWiFi() { return }
        record(.info, "private", "Waiting for a decision: \(stop)")
        if awaitingPairing, stop == .unanswered {
            pairingPrompt?.timedOut()
            return
        }
        // The screen has the name of the PC that it is about, which is the one
        // that it forgets.
        if let name = privateConnection?.turnedDown {
            attemptPCName = name
            attemptPrivatePCs = stop == .unanswered ? privatePCs(called: [name], saved: nil) : []
        }
        if !attemptPrivatePCs.isEmpty { attemptPCKnown = true }
        disconnect(stop == .unanswered ? .connectTimeout : .pcRefused)
        switch stop {
        case .notRecognized(let hostId): stopFor(.notRecognized, cable: isUSB ? hostId : nil)
        case .newPC(let hostId, let name): stopFor(isUSB ? .newPC(name) : .notPrivate(name), cable: hostId)
        case .unanswered:
            stopFor(.noReply(usb: isUSB))
            refreshPCRecovery()
            if !isUSB { explainTimeout(debugState) }
        case .notPaired: stopFor(.notPaired, cable: isUSB ? cablePC : nil)
        case .unreadable: stopFor(.pairingsUnreadable)
        }
        if isUSB { holdCable(.question) }
    }

    /// Ends what connects by itself, with something only the person can do.
    /// `cable`: the PC on the cable it is about.
    private func stopFor(_ problem: ConnectionProblem, cable: Id16? = nil) {
        endReconnectCycle()
        screen.end()
        endLostCheck()
        isReturning = false
        cablePC = cable
        self.problem = problem
        lastQuestion = problem
    }

    private func cannotReadPairings(_ error: any Error, over link: any MediaLink) {
        record(.error, "pairing", "The paired PCs can't be read on this iPad: \(error)")
        link.stop()
        endPCReturn()
        stopFor(.pairingsUnreadable)
        if link.isUSB { holdCable(.question) }
    }

    /// The person wants this iPad paired with the PC they were asked about:
    /// with the PC's code, or over the cable. Or they use one that isn't
    /// private. The cable may have come back under the question just now and
    /// tries again by itself: the yes still counts, for the PC of the question.
    func pairAgain() {
        let isTrying = state == .connecting && mediaLink?.isUSB == true
        let asked = isTrying ? lastQuestion : problem
        if isTrying { disconnect() }
        guard state == .disconnected else { return }
        problem = nil
        let isNewPC = if case .newPC = asked { true } else { false }
        if isNewPC || cablePC != nil {
            // One that doesn't seal its connection has no id.
            cableDecision = if case .newPC(let name) = asked, cablePC == nil { .openly(name) } else { .pair(cablePC) }
            waitForCable(.asked)
            resumeUSBConnections()
        } else if let target = lastTarget {
            decision = if case .notPrivate(let name) = asked { .openly(name) } else { .pair(nil) }
            connect(target: .udp(host: target.host, port: target.port))
        }
    }

    /// The person lets go of the private PC that isn't answering: this iPad
    /// has never met it. Nothing connects.
    func forgetThisPC() {
        guard state != .connected, !attemptPrivatePCs.isEmpty else { return }
        let target = transportMode == "USB" ? nil : lastTarget
        let hostIds = attemptPrivatePCs
        microphone.forgetHosts(hostIds.map(PairingStore.reference))
        let names = hostIds.flatMap(KnownPCs.names) + [attemptPCName].compactMap { $0 }
        // It may be asking the PC again by itself.
        cancel()
        do {
            try hostIds.forEach { try privateKeys.delete(hostId: $0) }
            try pairingStore.forget(hostIds)
            for id in hostIds { WakeCards.save(nil, for: PairingStore.reference(id)) }
            KnownPCs.forget(hostIds, names: names)
        } catch {
            record(.error, "pairing", "The PC couldn't be forgotten: \(error)")
            return stopFor(.pairingsUnreadable)
        }
        RecentConnectionStore.shared.forget(names)
        if let target, UserDefaults.standard.string(forKey: "lastHost") == target.host { UserDefaults.standard.set(false, forKey: Self.returnKey) }
        record(.info, "pairing", "The PC was forgotten")
        attemptPrivatePCs = []
        lastTarget = nil
        problem = nil
    }

    /// Drains the hot-path counters onto the MainActor at 4 Hz — cheap enough
    /// to be invisible, fresh enough for diagnostics and the connect flow.
    private func startStatsFlushLoop() {
        statsFlushTask?.cancel()
        statsFlushTask = Task { @MainActor [weak self] in
            var lastSummary = ProcessInfo.processInfo.systemUptime
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 250_000_000)
                guard let self, !Task.isCancelled else { return }
                let snapshot = self.streamCounters.drain()

                if snapshot.datagrams > 0 || snapshot.assembled > 0 {
                    let firstDatagrams =
                        self.debugState.datagramsReceived == 0 && snapshot.datagrams > 0
                    let firstAssembled =
                        self.debugState.assembledFrames == 0 && snapshot.assembled > 0
                    self.debugState.add(snapshot)

                    if firstDatagrams {
                        let linkName = self.mediaLink?.isUSB == true ? "USB" : "UDP"
                        self.record(
                            .info, linkName.lowercased(),
                            "\(linkName) data flowing (\(snapshot.datagrams) datagrams, \(snapshot.datagramBytes) bytes in first batch)"
                        )
                        // Data is flowing — grant a fresh full window (once) so a slow/jittery
                        // network gets time to finish reassembly + decode instead of being cut
                        // off mid-handshake.
                        if self.state == .connecting && !self.didExtendTimeout {
                            self.didExtendTimeout = true
                            self.armConnectTimeout(seconds: self.timing.connectTimeoutSeconds)
                        }
                    }
                    if firstAssembled {
                        self.record(.info, "assembly", "First frame payload assembled (\(snapshot.assembledBytes) bytes)")
                    }
                }

                self.advanceNoVideoFallback()
                // Runs on EVERY tick, including silent ones: a dead host sends
                // neither media nor heartbeats, so skipping this when nothing
                // arrived is exactly when the liveness watchdog is needed.
                self.refreshStatsAndWatchdog()
                self.askForScreen()
                if E2E.enabled, self.state == .connected {
                    E2E.pointer(self.pointerOverlay.counters, decoded: self.debugState.decodedFrames)
                }
                if ProcessInfo.processInfo.systemUptime - lastSummary >= 10 {
                    lastSummary = ProcessInfo.processInfo.systemUptime
                    self.recordStreamSummary(reason: "periodic")
                }
            }
        }
    }

    /// Whether the Wi-Fi is weak, which over the cable it never is.
    func noteDelay(lateMs: Double, answerMs: Double, now: Double) {
        if transportMode == "USB" {
            weakWiFi = WeakWiFi()
        } else {
            weakWiFi.hears(lateMs: lateMs, answerMs: answerMs, now: now)
        }
        let weak = state == .connected && weakWiFi.shows
        if weak != wifiIsWeak { wifiIsWeak = weak }
    }

    /// Recomputes the HUD stats from the hot-path counters and runs the
    /// heartbeat liveness watchdog. MainActor, 4 Hz.
    private func refreshStatsAndWatchdog() {
        guard let channel = controlChannel else { return }
        hearPlayer(audioPlayer?.stats ?? AudioStats())
        fps = fpsCounter.currentFPS

        // --- Stats snapshot ---
        var next = StreamStats()
        next.decodeFps = fps
        let clock = channel.clockSnapshot.withLock { $0 }
        if let rtt = clock.rttUs { next.rttMs = Double(rtt) / 1000.0 }
        if clock.offsetUs != nil { next.e2eMs = lagMs }
        if let counters = frameAssembler?.counters.withLock({ $0 }) {
            // The assembler zeroes its counters whenever it resets (host
            // pipeline restart bumps the stream epoch). A value BELOW last
            // tick's therefore means "restarted", not "wrapped" — re-baseline,
            // because subtracting through zero produced two ~2^64 deltas whose
            // sum overflowed and killed the app on every host restart.
            if counters.fragsReceived < prevCounters.fragsReceived
                || counters.fragsLost < prevCounters.fragsLost {
                prevCounters = FrameAssembler.Counters()
            }
            let deltaReceived = counters.fragsReceived - prevCounters.fragsReceived
            let deltaLost = counters.fragsLost - prevCounters.fragsLost
            prevCounters = counters
            let total = deltaReceived + deltaLost
            next.lossPercent = total == 0 ? 0 : Double(deltaLost) * 100.0 / Double(total)
            next.framesDropped = counters.framesDropped
            next.fragsRepaired = counters.fragsRepaired
            next.jitterMs = Double(counters.jitterUs) / 1000
        }
        next.bars = StreamStats.bars(lossPercent: next.lossPercent, rttMs: next.rttMs)
        stats = next
        let now = ControlChannel.clientNowUs()
        noteDelay(lateMs: lagMs, answerMs: clock.answersAfterMs(nowUs: now), now: Double(now) / 1_000_000)
        notePictureIsSlow(lastHeartbeat: channel.lastHeartbeatAtUs.withLock { $0 })
        let restoring = state == .connected
            && (videoDecoder?.keyframeWaitUs ?? 0) >= VideoDecoder.showRestoringAfterUs
        if restoring != pictureRestoring { pictureRestoring = restoring }

        // --- Liveness watchdog (host heartbeats stopped => stale picture) ---
        guard state == .connected || waitsForGraphicsCard else { return }
        let lastHeartbeat = channel.lastHeartbeatAtUs.withLock { $0 }
        guard lastHeartbeat > 0 else { return }
        let sinceUs = ControlChannel.clientNowUs() &- lastHeartbeat
        if sinceUs > livenessTimeoutUs {
            if screen.changingTo != nil {
                // Its goodbye got lost.
                followModeChange()
            } else if !signalLost {
                // After a gap the video can be back before the heartbeat.
                // Even a still desktop repeats its picture within 750 ms.
                if firstFrameAt != nil, let lastFrameAt,
                   ProcessInfo.processInfo.systemUptime - lastFrameAt < 1 { return }
                signalLost = true
                if state == .connected, firstFrameAt != nil {
                    waitingForReplacement = true
                    camera.disconnected()
                    deck.stop()
                    audioPlayer?.setEnabled(false)
                    StaysAwake.forPicture = false
                }
                #if DEBUG
                UITestProbe.shared.signalLost()
                #endif
                degradedSinceUs = ControlChannel.clientNowUs()
                record(.warning, "ctrl", "Host heartbeats stopped — signal lost")
            } else if let since = degradedSinceUs,
                      ControlChannel.clientNowUs() &- since > 5_000_000 {
                // 5s of degraded: give up on this session and (optionally)
                // start the reconnect cycle.
                beginReconnect(.pcStoppedResponding)
            }
        } else if signalLost, waitingForReplacement {
            // The PC answers and can't send a picture yet. The wait for one
            // begins once it can.
            if waitingForCapture {
                degradedSinceUs = now
                return
            }
            // A heartbeat isn't a picture. Even a quiet desktop must send a
            // fresh frame before input, buttons and sound can follow it.
            if let since = degradedSinceUs, now &- since >= 10_000_000 {
                return beginReconnect(.pcStoppedResponding, end: .pictureStalled)
            }
        } else if signalLost {
            signalLost = false
            degradedSinceUs = nil
            record(.info, "ctrl", "Signal recovered")
        }

        // Give a restart or a short gap the rest of a ten-second hold.
        // The missing-heartbeat deadline above always takes precedence.
        if let stall = deferredStall, state == .connected {
            guard let held = videoDecoder?.keyframeWaitUs, held >= VideoDecoder.reconnectAfterUs else {
                deferredStall = nil
                return
            }
            if held >= 10_000_000 {
                record(.warning, "decode", "Picture held 10 s without a keyframe — reconnecting")
                beginReconnect(.pcStoppedResponding, end: .pictureStalled)
            } else if sinceUs <= livenessTimeoutUs && !saysItRestarts {
                channel.sendKeyframeRequest(streamEpoch: 0, lastCompleteSeq: 0, reason: .resume, afterStall: stall)
            }
        }
    }

    /// A PC that answered and still sends heartbeats is only slow, as when
    /// Windows takes its time to add a screen.
    private func notePictureIsSlow(lastHeartbeat: UInt64) {
        guard state == .connecting, !awaitingPairing, let accepted = sessionAcceptedAt, lastHeartbeat > 0 else { return }
        let slow = ProcessInfo.processInfo.systemUptime - accepted > timing.slowPictureSeconds
            && ControlChannel.clientNowUs() &- lastHeartbeat < livenessTimeoutUs
        if slow != pictureIsSlow { pictureIsSlow = slow }
    }

    /// The PC said it is restarting its stream and holds this session. Once
    /// the picture has been held `restartNoticeSeconds` since its last
    /// frame, say so; a frame first means a quick restart, and nothing shows.
    private func noteRestartNotice() {
        guard state == .connected, !pcRestarting, restartNoticeTask == nil else { return }
        let heldFor = ProcessInfo.processInfo.systemUptime - (lastFrameAt ?? ProcessInfo.processInfo.systemUptime)
        let wait = max(0, timing.restartNoticeSeconds - heldFor)
        let frameAt = lastFrameAt
        restartNoticeTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(wait))
            guard !Task.isCancelled, let self, self.state == .connected, self.lastFrameAt == frameAt else { return }
            self.restartNoticeTask = nil
            self.pcRestarting = true
            self.record(.info, "ctrl", "PC is restarting its stream: holding the picture")
        }
    }

    private func clearRestartNotice() {
        restartNoticeTask?.cancel()
        restartNoticeTask = nil
        pcRestarting = false
    }

    /// Ends the session that `reason` interrupted (`end` when it was not
    /// the link: the PC said goodbye) and reconnects if that is on.
    private func beginReconnect(_ reason: ConnectionProblem.LostReason, failure: ConnectionProblem? = nil,
                                end: AttemptEnd? = nil) {
        #if DEBUG
        UITestProbe.shared.reconnecting()
        #endif
        let target = mediaLink?.isUSB == true ? wifiForCablePC : lastTarget
        let auto = autoReconnectEnabled
        // Even without Wi-Fi, the same cable can come straight back.
        // A second failure before its first frame ends the wait.
        if holdsPicture {
            releasePicture()
        } else if reason == .cableUnplugged || (target != nil && (failure == nil || failure == .pcEndedSessionOnError)) {
            holdPicture()
        }
        // Support logs keep the original wording so reports stay comparable.
        let logged: String
        switch reason {
        case .pcStoppedResponding: logged = "host stopped responding"
        case .cableUnplugged: logged = failure == nil ? "USB disconnected" : "USB link failed"
        case .usbTurnedOff: logged = "USB connections turned off"
        }
        record(.warning, "ctrl", "Connection lost (\(logged))")
        switch reason {
        case .pcStoppedResponding: disconnect(end ?? .pcStoppedResponding)
        case .cableUnplugged: disconnect(end ?? (failure == nil ? .cableUnplugged : .usbLinkFailed))
        case .usbTurnedOff: disconnect(end ?? .usbTurnedOff)
        }
        // Some endings say why themselves. Otherwise find out before saying
        // anything.
        let known: ConnectionProblem? = reason == .pcStoppedResponding
            ? failure.flatMap { $0 == .pcEndedSessionOnError ? nil : $0 } : failure ?? .lost(reason)
        lostPC = LostPC(reason: known)
        guard auto, let target else {
            problem = (failure ?? .lost(reason)).withoutReconnecting
            if known == nil, let target { checkWhyLost(target, thenSilent: true) } else { lostPC = nil }
            return
        }
        // The attempts find out more than that the session ended.
        startReconnectCycle(to: target, failure: known == .lost(.usbTurnedOff) ? nil : known)
    }

    /// Once the computer has answered on the cable its pairing decides
    /// which Wi-Fi address we can resume, even if another PC was last.
    private var wifiForCablePC: (host: String, port: UInt16)? {
        guard let info = hostInfo else {
            let defaults = UserDefaults.standard
            return cableTookOver || (defaults.flag(forKey: Self.returnKey) && !defaults.bool(forKey: Self.returnByCableKey))
                ? lastTarget : nil
        }
        let token = PairingStore.valid(info.authToken) ? info.authToken : nil
        if let token {
            if let target = lastTarget, savedPairing(host: target.host, port: target.port) == token { return target }
            for pc in RecentConnectionStore.shared.connections where !pc.isUSB && homeAddress(pc.host) {
                if savedPairing(host: pc.host, port: pc.port) == token { return (pc.host, pc.port) }
            }
        }
        guard let target = lastTarget else { return nil }
        // Two pairings of one kind that differ are two PCs. An iPad that got
        // its keys over the cable may still have the token from before them.
        if let token, let saved = savedPairing(host: target.host, port: target.port),
           (PairingStore.privateHost(token) == nil) == (PairingStore.privateHost(saved) == nil) { return nil }
        // A PC that doesn't ask for a pairing sends none: its name has to do.
        return !info.hostName.isEmpty && info.hostName == knownPCName(host: target.host, port: target.port) ? target : nil
    }

    /// Keep the existing Metal view and its last texture. Never copy a
    /// frame, and never let the old picture take input for the new session.
    @Published private(set) var holdsPicture = false
    private var heldCablePicture = false
    private var sessionCamera: CameraFeed.Send?
    private var waitingForReplacement = false
    var picturePaused: Bool { holdsPicture || waitingForReplacement }
    /// Back after a gap, but locked or without a screen to show.
    var waitingForCapture: Bool {
        signalLost && waitingForReplacement && (pcLocked || pcNoDisplay || pcGraphicsCard != nil
                                                || linuxScreenNotice == Heartbeat.noticeLinuxApproval)
    }
    var showsPictureWait: Bool {
        holdsPicture || (signalLost && waitingForReplacement && picturePairing != nil && autoReconnectEnabled && !pcLocked)
    }

    /// A new session can carry sound and buttons before it has a picture.
    /// Keep them off until the replacement frame, even if the wait UI expires.
    private func resumePictureControls() {
        guard waitingForReplacement, let info = hostInfo else { return }
        waitingForReplacement = false
        StaysAwake.forPicture = UserDefaults.standard.flag(forKey: "keepScreenAwake")
        if let sessionCamera {
            camera.connected(to: sessionComputer?.fullInText ?? info.hostName, send: sessionCamera)
        }
        if sessionHasDeck { startDeck(with: info.hostName, over: controlChannel) }
        if audioPreference ?? UserDefaults.standard.flag(forKey: "playPCaudio") { audioPlayer?.setEnabled(true) }
        tellWhereSoundPlays()
    }

    private var picturePairing: Data?
    private var heldPairing: Data?
    private var pictureWait: Task<Void, Never>?

    private func holdPicture() {
        guard state == .connected, autoReconnectEnabled, isForeground, !pcLocked,
              !sessionTabletMode, !sessionOnlyDeck, screen.changingTo == nil,
              let token = picturePairing else { return }
        heldPairing = token
        heldCablePicture = mediaLink?.isUSB == true
        holdsPicture = true
        pictureWait = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(5))
            guard !Task.isCancelled else { return }
            self?.releasePicture()
        }
    }

    private func releasePicture() {
        guard holdsPicture else { return }
        pictureWait?.cancel()
        pictureWait = nil
        heldPairing = nil
        holdsPicture = false
        heldCablePicture = false
    }

    /// Finds out what this iPad can know by itself about the PC that went
    /// away: whether the iPad has a network, and the PC's address is on it.
    /// Whether the PC answers comes from the reconnect attempts; without
    /// them (`thenSilent`) its heartbeats already stopped. The checks run
    /// again with each attempt, since the network may change meanwhile.
    private func checkWhyLost(_ target: (host: String, port: UInt16), thenSilent: Bool = false) {
        lostCheck?.cancel()
        lostPC?.isAtHome = homeAddress(target.host)
        lostPC?.isChecking = true
        lostCheck = Task { @MainActor [weak self] in
            guard let self else { return }
            let failure = await LinkCheck.problem(host: target.host, link: self.makeUDPLink(target.port))
            guard !Task.isCancelled, self.lostPC != nil else { return }
            defer { if !Task.isCancelled { self.lostPC?.isChecking = false } }
            if let failure {
                self.lostPC?.onNetwork = false
                self.noteNoNetwork(failure)
                return
            }
            let path = await self.logPath(target.host, target.port)
            guard !Task.isCancelled, self.lostPC != nil else { return }
            // Mobile data doesn't reach a home network.
            if path?.kind == "cellular", self.homeAddress(target.host) {
                self.lostPC?.onNetwork = false
                self.noteNoNetwork(.wifiOff)
                return
            }
            self.lostPC?.onNetwork = true
            self.lostPC?.network = path?.kind
            // Only a home network's own address says which network it is on.
            if self.homeAddress(target.host), let route = path?.route, MovedPC.onSubnet(target.host, over: route) == false {
                self.noteNoNetwork(.otherNetwork)
            } else {
                // Back on the PC's network.
                if self.lostPC?.reason?.isAboutTheNetwork == true { self.lostPC?.reason = nil }
                if thenSilent { self.noteSilentPC() }
            }
        }
    }

    /// This iPad's network is in the way. Not of the cable: that it came out
    /// stays the thing to do something about.
    private func noteNoNetwork(_ problem: ConnectionProblem) {
        if lostPC?.reason?.isAboutTheCable != true { lostPC?.reason = problem }
    }

    /// The PC that went away doesn't answer where it was.
    private func noteSilentPC() {
        if lostPC != nil, lostPC?.reason == nil { lostPC?.reason = .lost(.pcStoppedResponding) }
    }

    private func endLostCheck() {
        lostCheck?.cancel()
        lostCheck = nil
        if lostPC != nil { lostPC = nil }
    }

    /// Retries the last Wi-Fi PC. `failure` is the classified problem that
    /// ended the session (a failed cable); a more specific failure in a later
    /// attempt replaces it, and whichever is left is shown if every attempt
    /// fails, rather than the generic message. The cycle writes state only
    /// while `reconnectCycleID` is its own.
    /// A PC that proved its pairing before is asked to do so again first,
    /// from the start of the wait, so another PC that took its address gets
    /// no session and no pairing, and one that comes back late is still met.
    private func startReconnectCycle(to target: (host: String, port: UInt16), failure: ConnectionProblem? = nil) {
        endReconnectCycle()
        let cycleID = UUID()
        reconnectCycleID = cycleID
        reconnectFailure = failure
        // Keep the identity beyond the short visual hold, through all retries.
        // An address chosen by its name alone has none to insist on.
        let returningPairing = heldPairing.flatMap { savedPairing(host: target.host, port: target.port) == $0 ? $0 : nil }
        reconnectTask = Task { @MainActor [weak self] in
            var attemptedHandshake = false
            for attempt in 1...6 {
                guard let self, self.reconnectCycleID == cycleID else { return }
                self.reconnectAttempt = attempt
                self.problem = .reconnecting(attempt: attempt, of: 6)
                self.checkWhyLost(target)
                let backoff = self.timing.reconnectBackoffSeconds(attempt)
                if let returningPairing, self.savedPairing(host: target.host, port: target.port) != returningPairing {
                    return self.stopFor(.notRecognized)
                }
                if let token = self.provenPairing(target) {
                    // Dial immediately when the PC returns. If the last
                    // handshake failed, give it time before asking again.
                    let pause = attemptedHandshake ? backoff : 0
                    if pause > 0 {
                        try? await Task.sleep(for: .seconds(pause))
                        guard self.reconnectCycleID == cycleID else { return }
                    }
                    let window = backoff - pause + self.timing.connectTimeoutSeconds + self.timing.reconnectGraceSeconds
                    let answer = await self.askPC(target, token: token, for: window) { [weak self] in
                        self?.reconnectCycleID == cycleID
                    }
                    guard self.reconnectCycleID == cycleID else { return }
                    switch answer {
                    case nil:
                        attemptedHandshake = false
                        self.reconnectFailure = ConnectionProblem.kept(self.reconnectFailure, after: .noReply(usb: false))
                        continue
                    case .same(let host, let port, let move)?:
                        self.expect(target, token: token, move: move)
                        self.startAttempt(.udp(host: host, port: port))
                    case .other?: return self.stopFor(.notRecognized)
                    case .unreadable?: return self.stopFor(.pairingsUnreadable)
                    case .older?:
                        // The saved pairing wasn't confirmed. Any pairing
                        // that follows starts without the old PC's picture.
                        self.releasePicture()
                        self.expect(target, token: token, move: nil, mayAskForCode: true)
                        self.startAttempt(.udp(host: target.host, port: target.port))
                    }
                } else {
                    try? await Task.sleep(for: .seconds(backoff))
                    guard self.reconnectCycleID == cycleID else { return }
                    if let returningPairing {
                        guard self.savedPairing(host: target.host, port: target.port) == returningPairing else {
                            return self.stopFor(.notRecognized)
                        }
                        self.pendingPC = ExpectedPC(pairing: returningPairing, name: nil,
                                                    mayAskForCode: PairingStore.privateHost(returningPairing) == nil)
                    }
                    self.startAttempt(.udp(host: target.host, port: target.port))
                }
                attemptedHandshake = true
                // Give the attempt its connect-timeout window, and wait out a
                // window that arriving data extended. Streaming ends the cycle.
                try? await Task.sleep(for: .seconds(self.timing.connectTimeoutSeconds + self.timing.reconnectGraceSeconds))
                while self.reconnectCycleID == cycleID, self.state == .connecting {
                    try? await Task.sleep(for: .milliseconds(250))
                }
                guard self.reconnectCycleID == cycleID else { return }
                self.reconnectFailure = ConnectionProblem.kept(self.reconnectFailure, after: self.problem)
                // What the attempt itself ran into says more than a check.
                if let failure = self.problem, ConnectionProblem.afterReconnecting(lastAttempt: failure) == failure {
                    if failure.isAboutTheNetwork { self.noteNoNetwork(failure) } else { self.lostPC?.reason = failure }
                }
            }
            guard let self, self.reconnectCycleID == cycleID else { return }
            let kept = self.reconnectFailure
            let elsewhere = self.lostPC?.reason == .otherNetwork
            self.endReconnectCycle()
            self.screen.end()
            self.endLostCheck()
            self.problem = (kept ?? (elsewhere ? .otherNetwork : .reconnectFailed)).afterTheCycle
        }
    }

    /// The pairing the PC at `target` proved before, if it is still the
    /// saved one.
    private func provenPairing(_ target: (host: String, port: UInt16)) -> Data? {
        guard let token = savedPairing(host: target.host, port: target.port),
              ProvenPCs.contains(PairingStore.address(host: target.host, port: target.port), pairing: token) else { return nil }
        return token
    }

    private enum PCAnswer {
        /// The PC paired at the target, there or where Bonjour has it now.
        case same(host: String, port: UInt16, move: Move?)
        /// A PC answers there and can't show the pairing. This iPad's
        /// connection to its PC is sealed: only the person pairs it again.
        case other
        /// The same with a pairing from before v3.
        case older
        /// This iPad can't read its keys for the PC.
        case unreadable
    }

    /// Asks the PC paired at `target` to prove its pairing where it was, and
    /// once where Bonjour has it now, until it does or `seconds` pass. With
    /// 0 seconds it is asked once, briefly.
    private func askPC(_ target: (host: String, port: UInt16), token: Data, for seconds: Double,
                       probeHost: String? = nil, wakeAdapter: String? = nil, while current: () -> Bool) async -> PCAnswer? {
        let deadline = ProcessInfo.processInfo.systemUptime + seconds
        var looked = false
        while true {
            var answer = await ask(host: probeHost ?? target.host, port: target.port, token: token, attempts: seconds > 0 ? 8 : 3, while: current)
            // A PC listening on every network lists only its home addresses.
            // Check the adapter we woke, keeping the chosen route for the call.
            if case .silent = answer, let wakeAdapter, current() {
                answer = await ask(host: wakeAdapter, port: target.port, token: token, while: current)
            }
            if case .same = answer { return .same(host: target.host, port: target.port, move: nil) }
            if case .unreadable = answer { return .unreadable }
            guard current() else { return nil }
            let other = if case .other = answer { true } else { false }
            if seconds == 0 && !other { return nil }
            if !other { noteSilentPC() }
            if !looked {
                looked = true
                if let moved = await movedPC(from: target, while: current) { return .same(host: moved.host, port: moved.port, move: moved.move) }
                guard current() else { return nil }
            }
            if other { return PairingStore.privateHost(token) == nil ? .older : .other }
            guard ProcessInfo.processInfo.systemUptime < deadline else { return nil }
            try? await Task.sleep(for: .seconds(timing.reconnectAskSeconds))
            guard current() else { return nil }
        }
    }

    /// Allow a known local address 60 ms to answer without
    /// flashing a card. A fresh Bonjour search can take several seconds.
    private func recoverLink(_ failure: ConnectionProblem, _ id: UUID, host: String, port: UInt16) async {
        let card = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(60))
            guard !Task.isCancelled, currentAttempt.withLock({ $0 == id }), state == .connecting,
                  hostInfo == nil, !awaitingPairing, !waitingForStream, reconnectCycleID == nil,
                  alternatives.isEmpty, let lookup = movedLookup else { return }
            // Retire the old socket and its timeout, keeping only the
            // paired identity check. No late error can replace this card.
            movedLookup = nil
            disconnect(.linkFailed)
            movedLookup = lookup
            problem = failure
            searchBehindCard = id
            let left = attemptStartedAt + timing.connectTimeoutSeconds - ProcessInfo.processInfo.systemUptime
            if left > 0 { try? await Task.sleep(for: .seconds(left)) }
            if !Task.isCancelled { finishCardSearch(id) }
        }
        await lookForMovedPC(id, host: host, port: port)
        card.cancel()
        finishCardSearch(id)
    }

    private func finishCardSearch(_ id: UUID) {
        guard searchBehindCard == id else { return }
        stopCardSearch()
        if showsOffline { refreshPCRecovery() }
    }

    func stopCardSearch() {
        guard searchBehindCard != nil else { return }
        searchBehindCard = nil
        movedLookup?.cancel()
        movedLookup = nil
    }

    /// Both a silent address and a route failure can lead here. A late
    /// reply or Cancel always wins over a lookup in progress.
    private func lookForMovedPC(_ connectionID: UUID, host: String, port: UInt16) async {
        guard attemptMove == nil else { return }
        let current = {
            guard !Task.isCancelled else { return false }
            if self.searchBehindCard == connectionID { return self.state == .disconnected }
            return self.currentAttempt.withLock { $0 == connectionID } && self.state == .connecting
                && self.hostInfo == nil && !self.awaitingPairing && !self.waitingForStream
        }
        guard current() else { return }
        if let movedLookup { return await movedLookup.value }
        // The search and a check of each address can outlast the attempt's
        // own wait: it waits for them, and no longer. A look that moves
        // nothing leaves that wait as it was.
        let started = ProcessInfo.processInfo.systemUptime
        let ownDeadline = timeoutTask?.isCancelled == false ? timeoutDeadline : nil
        let extends = alternatives.isEmpty && (ownDeadline.map { $0 - started < timing.movedLookupSeconds } ?? false)
        if extends { armConnectTimeout(seconds: timing.movedLookupSeconds) }
        let lookDeadline = extends ? timeoutDeadline : nil
        let lookup = Task { @MainActor [self] in
            guard current() else { return }
            if !alternatives.isEmpty {
                await tryAnotherAddress(host: host, port: port, while: current)
            } else if let moved = await movedPC(from: (host, port), while: current) {
                movedLookup = nil
                searchBehindCard = nil
                moveAttempt(moved.move, to: moved.host, moved.port, end: .pcMoved)
            } else if current(), let ownDeadline, let lookDeadline, timeoutDeadline == lookDeadline, state == .connecting {
                armConnectTimeout(seconds: max(0, ownDeadline - ProcessInfo.processInfo.systemUptime))
            }
        }
        movedLookup = lookup
        await lookup.value
    }

    /// An address in Recents can belong to a PC with pairing switched off.
    private func unpairedService(_ host: String, _ port: UInt16) -> Bool {
        attemptMove == nil && attemptPrivatePCs.isEmpty && !pairingStore.isPaired(host: host, port: port)
            && unansweredScan(at: PairingStore.address(host: host, port: port)) == nil
    }

    /// An unpaired service can have several interfaces. Stay on this LAN
    /// and keep any existing pairing at the other address out of this try.
    private func tryAnotherAddress(host: String, port: UInt16, while current: () -> Bool) async {
        let address = PairingStore.address(host: host, port: port)
        var remaining = alternatives
        while current(), !remaining.isEmpty {
            let other = remaining.removeFirst()
            guard homeAddress(other), let route = await localRoute(other, port),
                  current(), MovedPC.isLocal(other, over: route) else { continue }
            let next = PairingStore.address(host: other, port: port)
            let invitation = unansweredScan(at: address)
            if let invitation {
                guard scannedKey?.scan != nil, savedPairing(host: other, port: port).map({ $0 == invitation }) ?? true else { continue }
                scannedKey?.address = next
            } else {
                guard unpairedService(host, port), !pairingStore.isPaired(host: other, port: port),
                      unansweredScan(at: next) == nil, let name = attemptPCName else { continue }
                knownBy = (next, name)
                foundAddresses.insert(next)
            }
            movedLookup = nil
            disconnect(.pcMoved)
            explicitPairingToken = invitation
            startAttempt(.udp(host: other, port: port))
            alternatives = remaining
            return
        }
    }

    /// One service can have several network cards. Only the PC that proves
    /// the original pairing can move its saved entry.
    private func movedPC(from: (host: String, port: UInt16), while current: () -> Bool) async
        -> (host: String, port: UInt16, move: Move)? {
        let address = PairingStore.address(host: from.host, port: from.port)
        let saved = RecentConnectionStore.shared.entry(host: from.host, port: from.port)
        guard let name = saved?.name ?? pairingStore.pcName(address: address), !name.isEmpty,
              let token = savedPairing(host: from.host, port: from.port), homeAddress(from.host) else { return nil }
        let found = discoveryForHelp?.claims ?? []
        let service = MovedPC.serviceName(pcName: name)
        func ambiguous(_ hosts: [DiscoveredHost]) -> Bool {
            hosts.filter { $0.name == service || $0.name.hasPrefix(service + " (") }.count > 1
        }
        guard !ambiguous(found) else { return nil }
        var candidates = MovedPC.newAddresses(pcName: name, host: from.host, port: from.port, found: found,
                                             homeAddress: homeAddress)
        var maySearch = MovedPC.canLookUp(host: from.host, pcName: name, found: foundAddresses.contains(address) || saved?.found == true,
                                         paired: true, homeAddress: homeAddress)
        for pc in RecentConnectionStore.shared.connections where !pc.isUSB && pc.name == name && homeAddress(pc.host)
            && (pc.host != from.host || pc.port != from.port) && !candidates.contains(where: { $0 == (pc.host, pc.port) }) {
            if savedPairing(host: pc.host, port: pc.port) == token { candidates.append((pc.host, pc.port)) }
        }
        // A listing can still name the old address, be resolving, or
        // offer only routes that no longer reach this computer.
        var tried = Set<String>()
        while current(), tried.count < MovedPC.candidatesTried {
            // Never spend the final route and proof on a cached address
            // until Bonjour has had a chance to report the current lease.
            if maySearch && (candidates.isEmpty || tried.count == MovedPC.candidatesTried - 1) {
                maySearch = false
                let fresh = await findPCs(service)
                guard current(), !ambiguous(fresh) else { return nil }
                candidates = MovedPC.newAddresses(pcName: name, host: from.host, port: from.port, found: fresh,
                                                  homeAddress: homeAddress) + candidates
            }
            guard !candidates.isEmpty else { break }
            let moved = candidates.removeFirst()
            guard tried.insert(PairingStore.address(host: moved.host, port: moved.port)).inserted else { continue }
            guard let route = await localRoute(moved.host, moved.port), current(), MovedPC.isLocal(moved.host, over: route) else {
                if current() { record(.info, "connection", "The saved PC was found, but not on this iPad's local network") }
                continue
            }
            let proof = await ask(host: moved.host, port: moved.port, token: token) {
                current() && !ambiguous(self.discoveryForHelp?.claims ?? [])
                    && self.savedPairing(host: from.host, port: from.port) == token
            }
            guard !Task.isCancelled, current(), !ambiguous(discoveryForHelp?.claims ?? []),
                  savedPairing(host: from.host, port: from.port) == token else { return nil }
            guard case .same = proof else {
                let triesAnother = tried.count < MovedPC.candidatesTried && (maySearch || !candidates.isEmpty)
                let next = triesAnother ? "trying its next address" : "staying at the saved address"
                record(.info, "connection", "The PC there didn't show it is the saved one: \(next)")
                continue
            }
            record(.info, "connection", "It is the saved PC: connecting there")
            return (moved.host, moved.port, Move(from: from, name: name, token: token))
        }
        return nil
    }

    /// Ends the attempt with `end` and starts one at the PC's other address.
    /// An automatic try stays one there.
    private func moveAttempt(_ move: Move, to host: String, _ port: UInt16, end: AttemptEnd) {
        let expected = attemptPC
        disconnect(end)
        pendingMove = move
        pendingPC = expected
        explicitPairingToken = move.token
        startAttempt(.udp(host: host, port: port))
        pendingPC = nil
    }

    /// The PC that accepted a moved attempt is the saved one: it has the
    /// saved name, and gives back the saved pairing token, or none if its
    /// pairing is off now.
    private static func isSamePC(_ move: Move, _ info: ControlChannel.SessionInfo) -> Bool {
        info.hostName == move.name && (!PairingStore.valid(info.authToken) || info.authToken == move.token)
    }

    /// The moved PC showed a picture: its pairing is saved at the new
    /// address, then the new entry replaces the old one. If the pairing
    /// couldn't be saved, the old entry and pairing stay as they were.
    private func savedMove(_ move: Move, to new: (host: String, port: UInt16), pairingAddress: String) -> Bool {
        do {
            try pairingStore.save(token: move.token, hostName: hostInfo?.hostName ?? move.name, address: pairingAddress)
            guard try pairingStore.token(address: pairingAddress) == move.token else { throw CocoaError(.fileWriteUnknown) }
        } catch {
            record(.warning, "pairing", "The PC's new address wasn't saved on this iPad; keeping the saved one")
            return false
        }
        // A verified alternate interface can restore a connection without
        // retiring an address entered by hand, by QR or by an older app.
        let old = RecentConnectionStore.shared.entry(host: move.from.host, port: move.from.port)
        let oldAddress = PairingStore.address(host: move.from.host, port: move.from.port)
        let wasListed = old?.found == true || (old == nil && foundAddresses.contains(oldAddress))
        let replacesOld = wasListed && homeAddress(move.from.host)
        RecentConnectionStore.shared.moved(from: move.from, to: new, name: hostInfo?.hostName ?? move.name,
                                           replacesOld: move.noVideo || replacesOld)
        if move.noVideo {
            // The PC still answers at the old address: its pairing stays,
            // and connecting there goes here first.
            NoVideoPaths.remember(from: .init(host: move.from.host, port: move.from.port),
                                  to: .init(host: new.host, port: new.port), pairing: move.token)
        } else if replacesOld {
            try? pairingStore.remove(address: oldAddress)
        }
        return true
    }

    /// Takes the next no-video step once it is due: the PC said it sent
    /// video and no picture came of it (see `NoVideoFallback`). A path that
    /// drops large datagrams often lets a frame's small last fragment by.
    private func advanceNoVideoFallback() {
        guard noVideoFallback != nil, state == .connecting, hostInfo != nil, !awaitingPairing, !waitingForStream,
              linuxScreenNotice != Heartbeat.noticeLinuxApproval,
              let step = noVideoFallback?.next(at: ProcessInfo.processInfo.systemUptime,
                                               assembledKeyframe: controlChannel?.hasAssembledKeyframe == true) else { return }
        endNoVideoStep("no_video")
        switch step {
        case .smallerPackets(let size):
            // The PC is sending and the iPad is working on it: one fresh
            // window, as when data starts to arrive.
            if !didExtendTimeout {
                didExtendTimeout = true
                armConnectTimeout(seconds: timing.connectTimeoutSeconds)
            }
            noVideoStep = "step=smaller_packets size=\(size)"
            sessionMediaSize = size
            mediaSizeFromStep = true
            controlChannel?.sendKeyframeRequest(streamEpoch: 0, lastCompleteSeq: 0, reason: .startup, maxMediaDgram: size)
        case .otherAddress:
            tryOtherAddress()
        }
    }

    /// A session at an address where the PC's video needed a smaller media
    /// size before, over the same network, asks for it at once instead of
    /// waiting through the steps again (see `NoVideoSizes`).
    private func startWithRememberedSize(_ connectionID: UUID, address: NoVideoPaths.Address, pairing: Data) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            let route = await self.localRoute(address.host, address.port)
            guard self.currentAttempt.withLock({ $0 == connectionID }) else { return }
            let key = NoVideoSizes.Key(address: address, pairing: pairing, network: NoVideoSizes.network(route))
            self.mediaSizeKey = key
            // A picture came first, at the PC's size or after a step.
            guard self.state == .connecting else { return self.settleMediaSize() }
            guard self.controlChannel?.hasAssembledKeyframe != true, self.sessionMediaSize == nil,
                  let size = NoVideoSizes.size(for: key, now: self.now()) else { return }
            self.sessionMediaSize = size
            self.noVideoFallback?.skipSizes(downTo: size)
            self.controlChannel?.sendKeyframeRequest(streamEpoch: 0, lastCompleteSeq: 0, reason: .startup, maxMediaDgram: size)
            self.record(.info, "connection", "no_video_fallback step=remembered_size size=\(size) result=asked")
        }
    }

    /// The session shows a picture: keep the smaller size a step found, or
    /// forget the size kept for this address once the PC's own size works,
    /// as after a change of network.
    private func settleMediaSize() {
        guard let key = mediaSizeKey else { return }
        if let size = sessionMediaSize {
            if mediaSizeFromStep { NoVideoSizes.remember(size, for: key, now: now()) }
        } else if NoVideoSizes.forget(key) {
            record(.info, "connection", "no_video_fallback step=remembered_size result=forgotten")
        }
    }

    /// Logs the pending no-video step's `result`.
    private func endNoVideoStep(_ result: String) {
        guard let step = noVideoStep else { return }
        noVideoStep = nil
        record(.info, "connection", "no_video_fallback \(step) result=\(result)")
    }

    /// No picture came of the PC's video at this address, even in small
    /// datagrams. Asked here, the PC signs its home network addresses with
    /// this iPad's pairing; the first other one on this iPad's own network,
    /// where the PC shows again that it holds the pairing and receives
    /// there, gets a new attempt. A forwarded or spoofed
    /// address can't make either answer.
    private func tryOtherAddress() {
        let host = debugState.host, port = debugState.port
        let done = { [weak self] (result: String) -> Void in
            self?.record(.info, "connection", "no_video_fallback step=other_address result=\(result)")
        }
        guard attemptMove == nil else { return done("moved_before") }
        guard let connectionID = currentAttempt.withLock({ $0 }), let name = hostInfo?.hostName,
              let token = (try? pairingStore.token(address: PairingStore.address(host: host, port: port))) ?? nil
        else { return done("unpaired") }
        let current = { [weak self] in
            guard let self else { return false }
            return self.currentAttempt.withLock { $0 == connectionID } && self.state == .connecting
        }
        Task { @MainActor [weak self] in
            guard let self else { return }
            let identity = await MovedPC.identify(host: host, port: port, token: token, key: try? self.privateKey(token),
                                                  link: self.makeUDPLink(port))
            guard current() else { return }
            guard let identity else { return done("no_answer") }
            for other in MovedPC.otherAddresses(identity, asked: host, homeAddress: self.homeAddress) {
                let target = self.dialAddress(other, identity.port)
                let route = await self.localRoute(target.host, target.port)
                guard current() else { return }
                // As for a PC Bonjour moved: only an address on this iPad's
                // own network, so nothing relays the stream elsewhere.
                guard let route, MovedPC.isLocal(target.host, over: route) else { continue }
                let same = await self.proves(host: target.host, port: target.port, token: token)
                guard current() else { return }
                guard same else { continue }
                done("moved")
                self.moveAttempt(Move(from: (host, port), name: name, token: token, noVideo: true),
                                 to: target.host, target.port, end: .noVideoPath)
                return
            }
            done("none")
        }
    }

    /// Retires the automatic reconnect cycle, if one is running: its task
    /// stops at its next check and can no longer write state.
    private func endReconnectCycle() {
        reconnectTask?.cancel()
        reconnectTask = nil
        reconnectCycleID = nil
        reconnectFailure = nil
        reconnectAttempt = 0
    }

    // MARK: - The PC that didn't answer comes back

    private var showsNoReplyOverWiFi: Bool {
        switch problem {
        case .noReply(usb: false)?, .noReplyAtNewAddress?: return true
        default: return false
        }
    }

    private var showsOffline: Bool { problem == .wifiOff || problem == .noNetwork }

    /// The PC was in use and went away: it may come back by itself.
    private var showsGonePC: Bool {
        switch problem {
        case .reconnectFailed?, .otherNetwork?, .pcAsleep?, .pcPoweringOff?, .pcUpdating(.notBack)?, .lost(.cableUnplugged)?: return true
        default: return false
        }
    }

    /// Whether this iPad connects by itself once `problem` is out of the way.
    /// Only a PC that can show it is the same one is connected to without a
    /// tap; over the cable the PC calls by itself.
    func comesBack(after problem: ConnectionProblem) -> Bool {
        switch problem {
        case .pcNotStreaming: return state == .connecting || reconnectAttempt > 0
        case .pcGraphicsCard: return waitsForGraphicsCard
        case .lost(.cableUnplugged): return usbListener != nil && !usbPaused
        case .pcAsleep, .pcPoweringOff, .pcUpdating:
            if transportMode == "USB" { return usbListener != nil && !usbPaused }
        default: break
        }
        return attemptPCProves && (watchingForPC || reconnectAttempt > 0)
    }

    /// Whether nothing asks the PC while this iPad waits for it, because
    /// Bonjour doesn't list it: Try again does.
    var needsTryAgain: Bool {
        state == .disconnected && transportMode != "USB" && reconnectAttempt == 0 && !isAskingPC
    }

    /// The PC answered and sent no picture, again.
    var noPictureAgain: Bool { noPictureStreak.failures > 1 }

    private var autoReconnectEnabled: Bool { UserDefaults.standard.flag(forKey: "autoReconnect") }

    /// The pairing saved for the PC at `host:port`, if a valid one.
    private func savedPairing(host: String, port: UInt16) -> Data? {
        let token = (try? pairingStore.token(address: PairingStore.address(host: host, port: port))) ?? nil
        return token.flatMap { PairingStore.valid($0) ? $0 : nil }
    }

    /// Starts watching Bonjour for the paired PC at `host:port`, by its
    /// service when this iPad knows its name, as an attempt to it starts. An
    /// automatic try must prove it is the same PC with the pairing, so an
    /// unpaired PC isn't watched for. A watch for that PC goes on as it was.
    private func watchForPC(host: String, port: UInt16) {
        if let watch = pcReturn, watch.host == host, watch.port == port { return }
        endPCReturn()
        guard savedPairing(host: host, port: port) != nil else { return }
        let name = RecentConnectionStore.shared.entry(host: host, port: port)?.name
            ?? pairingStore.pcName(address: PairingStore.address(host: host, port: port))
        pcReturnExpired = false
        pcReturn = PCReturn(name: name, host: host, port: port)
        let browser = makePCBrowser()
        browser.onHosts = { [weak self] hosts in self?.pcReturnHeard(hosts) }
        browser.onSearchFailed = { [weak self] problem in self?.searchForPCFailed(problem) }
        pcReturnBrowser = browser
        pcReturnPaused = !isForeground
        if isForeground { browser.start() }
    }

    /// The "didn't answer" card is up for the PC watched for: its listings
    /// are asked until one proves the pairing, until the time limit.
    private func armPCReturn() {
        guard pcReturn != nil else { return }
        // Discovery during a manual attempt still informs the timeout card.
        // Continuing to look for the PC afterwards requires permission.
        guard autoReconnectEnabled else { return endPCReturn() }
        if pcReturn?.armedAt == nil {
            pcReturn?.arm(at: now())
            watchingForPC = !pcReturnPaused || pcReturnRetry != nil
            record(.info, "connection", "pc_return result=watching")
            let limit = timing.pcReturnLimitSeconds
            pcReturnLimit = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .seconds(limit))
                guard !Task.isCancelled, let self, self.pcReturn != nil else { return }
                self.expirePCReturn()
            }
        }
        askPCReturn(after: timing.pcReturnDebounceSeconds)
    }

    private func pcReturnHeard(_ hosts: [DiscoveredHost]) {
        guard pcReturn != nil else { return }
        if pcReturn?.heard(hosts) == true { askPCReturn(after: timing.pcReturnDebounceSeconds) }
        if state == .connecting, !pcSeen, pcReturn?.listed.isEmpty == false { pcSeen = true }
    }

    /// The card is up, in the foreground, within the time limit.
    private var pcReturnMayTry: Bool {
        guard let watch = pcReturn, watch.armedAt != nil else { return false }
        return isForeground && state == .disconnected && autoReconnectEnabled && !choosingPC
            && (showsNoReplyOverWiFi || showsOffline || showsGonePC)
            && !watch.expired(at: now(), limit: timing.pcReturnLimitSeconds)
    }

    /// Asks each of the PC's listings in turn after `delay`, so a few
    /// Bonjour updates count as one, then again every few seconds, until one
    /// proves the pairing and has its try or none is left to ask. A newer
    /// call starts over.
    private func askPCReturn(after delay: Double) {
        guard let watch = pcReturn, watch.armedAt != nil else { return }
        guard !watch.expired(at: now(), limit: timing.pcReturnLimitSeconds) else { return expirePCReturn() }
        pcReturnTry?.cancel()
        let quiet = pcReturnQuietUntil?.timeIntervalSince(now()) ?? 0
        pcReturnTry = Task { @MainActor [weak self] in
            var wait = max(delay, quiet)
            while true {
                try? await Task.sleep(for: .seconds(wait))
                guard !Task.isCancelled, let self, self.pcReturnMayTry, let watch = self.pcReturn else { return }
                let round = watch.candidates
                for pc in round where self.pcReturn?.awaits(pc) == true {
                    let proved = await self.provePCReturn(pc)
                    guard !Task.isCancelled, self.pcReturnMayTry else { return }
                    if proved {
                        self.pcReturnTry = nil
                        self.pcReturn?.didTry(pc)
                        return self.tryPCAgain(at: pc)
                    }
                }
                // Some networks never relay Bonjour. After the quiet
                // period, a waking PC can still prove its pairing directly.
                if self.problem == .pcAsleep || self.problem == .pcPoweringOff,
                   !watch.isListed(host: watch.host, port: watch.port),
                   let token = self.provenPairing((watch.host, watch.port)) {
                    let same = await self.proves(host: watch.host, port: watch.port, token: token)
                    guard !Task.isCancelled, self.pcReturnMayTry else { return }
                    if same, self.savedPairing(host: watch.host, port: watch.port) == token {
                        self.pcReturnTry = nil
                        return self.tryPCAgain(at: DiscoveredHost(name: watch.service ?? "", address: watch.host, port: watch.port))
                    }
                } else if round.isEmpty {
                    return
                }
                wait = self.timing.pcReturnProbeSeconds
            }
        }
    }

    /// Whether the PC at `pc`'s address shows it holds the saved pairing,
    /// as a moved PC does; nothing with the pairing goes to it before. An
    /// address other than the one tried must be on this iPad's own network
    /// first: one that isn't never gets a try.
    private func provePCReturn(_ pc: DiscoveredHost) async -> Bool {
        guard let watch = pcReturn, let host = pc.address,
              let token = savedPairing(host: watch.host, port: watch.port) else { return false }
        if host != watch.host {
            let isHome = homeAddress(host)
            let route = isHome ? await localRoute(host, pc.port) : nil
            // No way there yet, as while Wi-Fi joins: looked for again in the
            // next round. The PC may have left the list during the look.
            guard !Task.isCancelled, pcReturnMayTry, pcReturn?.awaits(pc) == true, !isHome || route != nil else { return false }
            guard let route, MovedPC.isLocal(host, over: route) else {
                pcReturn?.didTry(pc)
                record(.info, "connection", "pc_return result=not_local")
                return false
            }
        }
        switch await ask(host: host, port: pc.port, token: token) {
        case .same: return true
        case .other where PairingStore.privateHost(token) != nil && host == watch.host && !Task.isCancelled && pcReturnMayTry:
            // It is back and doesn't know this iPad: only the person pairs it again.
            stopFor(.notRecognized)
            return false
        default: return false
        }
    }

    /// The one try at where Bonjour has the PC now, which proved the
    /// pairing. The attempt carries the pairing, and only a session from
    /// the PC it expects counts (see `ExpectedPC`). A PC at a new address or port moves the saved
    /// entry once it shows a picture. If the PC still doesn't answer, the
    /// card comes back and waits again.
    private func tryPCAgain(at found: DiscoveredHost) {
        guard let watch = pcReturn, let host = found.address,
              let token = savedPairing(host: watch.host, port: watch.port) else { return }
        record(.info, "connection", "pc_return result=tried")
        startingPCReturnTry = true
        defer { startingPCReturnTry = false }
        problem = nil
        connectionError = nil
        if host != watch.host || found.port != watch.port, let name = watch.name {
            pendingMove = Move(from: (watch.host, watch.port), name: name, token: token)
        }
        pendingPC = ExpectedPC(pairing: token, name: watch.name)
        explicitPairingToken = token
        connect(target: .udp(host: host, port: found.port))
        pendingMove = nil
        pendingPC = nil
    }

    enum WakeState { case ready, waiting, timedOut, failed }
    @Published private(set) var wakeState: WakeState?
    private var sleepingCablePC: Data?
    private var wakeTask: Task<Void, Never>?
    private var wakeDeadline: Task<Void, Never>?
    var sendWake: (WakeCard, MovedPC.Route) -> Bool = { $0.send(over: $1) }

    private var wakePairing: Data? {
        if transportMode == "USB" { return sleepingCablePC }
        guard let target = lastTarget else { return nil }
        return savedPairing(host: target.host, port: target.port)
    }

    private func stopWake() {
        wakeDeadline?.cancel()
        wakeDeadline = nil
        wakeTask?.cancel()
        wakeTask = nil
        if wakeState != nil { wakeState = nil }
    }

    private func checkWake() {
        switch problem {
        case .pcAsleep, .noReply(usb: false), .reconnectFailed, .lost(.pcStoppedResponding): break
        default: return
        }
        guard isForeground, reconnectCycleID == nil, let token = wakePairing,
              let card = WakeCards.card(for: token), card.canWake else { return }
        let route = localRoute
        wakeTask = Task { @MainActor [weak self] in
            guard let path = await route(card.host, 9), card.reachable(over: path),
                  !Task.isCancelled, let self, self.state == .disconnected, self.wakePairing == token else { return }
            self.wakeState = .ready
        }
    }

    /// Ask only the adapter the paired PC reported. A route may have
    /// changed while the button was on screen, so check it again on tap.
    func wake() {
        guard wakeState == .ready, state == .disconnected, isForeground, let token = wakePairing,
              let card = WakeCards.card(for: token) else { return }
        let target = transportMode == "USB" ? nil : lastTarget
        let limit = timing.wakeLimitSeconds
        wakeState = .waiting
        wakeDeadline = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(limit))
            guard !Task.isCancelled, let self else { return }
            self.wakeTask?.cancel()
            self.wakeState = .timedOut
        }
        let route = localRoute
        wakeTask = Task { @MainActor [weak self] in
            let path = await route(card.host, 9)
            guard !Task.isCancelled, let self, self.wakePairing == token else { return }
            guard let path, card.reachable(over: path), self.sendWake(card, path) else {
                self.wakeDeadline?.cancel()
                self.wakeState = .failed
                return
            }
            // A sleeping PC on USB calls back over the cable itself.
            guard let target else { return }
            let current = { !Task.isCancelled && self.state == .disconnected && self.wakePairing == token }
            // The PC signs IPv4 addresses. For a saved name, verify the
            // adapter just contacted, then reconnect by the original name.
            let probe = IPv4Address(target.host) == nil && !target.host.contains(":") ? card.host : nil
            // A VPN can use private addresses too. The route we already
            // checked tells us if the saved address is off this LAN.
            let outside = !self.homeAddress(target.host) || MovedPC.onSubnet(target.host, over: path) == false
            let adapter = probe == nil && outside && target.host != card.host ? card.host : nil
            guard case .same(let host, let port, let move) = await self.askPC(target, token: token, for: limit,
                                                                             probeHost: probe, wakeAdapter: adapter,
                                                                             while: current),
                  current() else { return }
            self.expect(target, token: token, move: move)
            self.connect(target: .udp(host: host, port: port))
            self.pendingPC = nil
            self.pendingMove = nil
        }
    }

    /// Dismissed, or replaced by another card: the watch ends. An attempt
    /// that starts clears the card too; a user's own ends the watch where
    /// it starts.
    private func problemChanged() {
        stopCardSearch()
        if let problem, holdsPicture {
            switch problem {
            case .reconnecting: break
            // With no Wi-Fi address, keep the cable advice ready underneath.
            case .lost(.cableUnplugged), .usbFailed: break
            default: releasePicture()
            }
        }
        stopWake()
        if problem != .pcAsleep { sleepingCablePC = nil }
        problemID = UUID()
        checkWake()
        firstContact = problem == .noReply(usb: false) && !attemptPCKnown && !hasReachedComputer
            && RecentConnectionStore.shared.connections.isEmpty && !pairingStore.hasPairings
        connectionHelp = ConnectionHelp.forProblem(problem)
        if showsOffline || showsGonePC { return refreshPCRecovery() }
        guard pcReturn != nil, !startingPCReturnTry, !showsNoReplyOverWiFi else { return }
        if problem == nil && state != .disconnected { return }
        endPCReturn()
    }

    /// Settings > Connect by itself changed. Off ends everything that
    /// connects by itself, with a try that is already under way. What the
    /// user started goes on.
    func automaticReconnectChanged() {
        guard !autoReconnectEnabled else { return refreshPCRecovery() }
        let returningOnCable = holdsPicture && mediaLink?.isUSB == true
        releasePicture()
        if returningOnCable { return cancel() }
        let cycling = reconnectCycleID != nil
        // The cycle takes in an attempt's problem only once its wait is over.
        let failure = ConnectionProblem.kept(reconnectFailure, after: problem)
        let returning = attemptPC != nil
        endReconnectCycle()
        endPCReturn()
        endLostCheck()
        guard cycling || (returning && state == .connecting) else { return }
        record(.info, "connection", "Reconnecting stopped: turned off in Settings")
        if state == .connecting { disconnect() }
        problem = cycling ? (failure ?? .reconnectFailed).withoutReconnecting : .noReply(usb: false)
    }

    /// The user is picking a PC on another screen, such as the QR scanner:
    /// the watched PC must not take over meanwhile.
    var choosingPC = false {
        didSet {
            if oldValue, !choosingPC { askPCReturn(after: timing.pcReturnDebounceSeconds) }
        }
    }

    /// The setting or the network can change while either recovery card is
    /// visible.
    private func refreshPCRecovery() {
        guard movedLookup == nil else { return }
        guard autoReconnectEnabled else { return endPCReturn() }
        guard showsOffline || showsNoReplyOverWiFi || showsGonePC, !startingPCReturnTry else { return }
        guard reconnectCycleID == nil, state == .disconnected, transportMode != "USB",
              let target = lastTarget else {
            return endPCReturn()
        }
        // Another PC could have this address on the new network. A fresh
        // listing has to prove the pairing before it can start a session.
        watchForPC(host: target.host, port: target.port)
        if problem == .pcAsleep || problem == .pcPoweringOff {
            pcReturnQuietUntil = now().addingTimeInterval(timing.pcGoingDownSeconds)
        }
        armPCReturn()
    }

    /// Bonjour stops on failure. Restart a transient failure on the normal
    /// probe interval, without restarting the watch deadline. A denied
    /// permission waits for a foreground transition after visiting Settings.
    private func searchForPCFailed(_ failure: NetworkScanner.SearchProblem) {
        guard pcReturn != nil, !pcReturnPaused else { return }
        pcReturn?.couldNotSearch()
        _ = pcReturn?.heard([])
        pausePCReturn()
        guard failure == .couldNotSearch, isForeground, autoReconnectEnabled else {
            watchingForPC = false
            return
        }
        let delay = timing.pcReturnProbeSeconds
        pcReturnRetry = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled, let self, self.isForeground, let watch = self.pcReturn else { return }
            self.pcReturnRetry = nil
            if watch.expired(at: self.now(), limit: self.timing.pcReturnLimitSeconds) {
                return self.expirePCReturn()
            }
            self.resumePCReturn()
        }
    }

    /// The app left the foreground or discovery stopped.
    private func pausePCReturn() {
        pcReturnRetry?.cancel()
        pcReturnRetry = nil
        pcReturnTry?.cancel()
        pcReturnTry = nil
        guard let browser = pcReturnBrowser, !pcReturnPaused else { return }
        pcReturnPaused = true
        browser.stop()
    }

    /// Back in the foreground: the search starts again, and the PC's
    /// listings are asked again.
    private func resumePCReturn() {
        guard let browser = pcReturnBrowser, pcReturnPaused else { return }
        guard autoReconnectEnabled else { return endPCReturn() }
        pcReturnPaused = false
        watchingForPC = pcReturn?.armedAt != nil
        browser.start()
        askPCReturn(after: timing.pcReturnDebounceSeconds)
    }

    private func expirePCReturn() {
        record(.info, "connection", "pc_return result=expired")
        endPCReturn()
        pcReturnExpired = true
    }

    private func endPCReturn() {
        if let watch = pcReturn, watch.armedAt != nil {
            recordNoReplyFacts("watch_end", watch: watch, host: watch.host, port: watch.port)
        }
        pcReturnTry?.cancel()
        pcReturnTry = nil
        pcReturnLimit?.cancel()
        pcReturnLimit = nil
        pcReturnRetry?.cancel()
        pcReturnRetry = nil
        pcReturnBrowser?.onHosts = nil
        pcReturnBrowser?.onSearchFailed = nil
        if !pcReturnPaused { pcReturnBrowser?.stop() }
        pcReturnBrowser = nil
        pcReturnPaused = false
        pcReturnQuietUntil = nil
        pcReturn = nil
        if watchingForPC { watchingForPC = false }
    }

    private func explainTimeout(_ debug: ConnectionDebugState) {
        var facts = pcReturn
        if facts == nil, let search = discoveryForHelp, search.searchProblem == nil,
           !search.claims.isEmpty || search.foundNone {
            var snapshot = PCReturn(name: nil, host: debug.host, port: debug.port)
            _ = snapshot.heard(search.claims)
            facts = snapshot
        }
        recordNoReplyFacts("timeout", watch: facts, host: debug.host, port: debug.port)
    }

    /// Logs `NoReplyFacts` for the attempt at `host:port` once the path
    /// there is known, within 2 s; nothing waits for it.
    private func recordNoReplyFacts(_ when: String, watch: PCReturn?, host: String, port: UInt16) {
        let logPath = logPath
        let card = problemID
        Task { @MainActor [weak self] in
            let path = await logPath(host, port)
            guard let self else { return }
            self.record(.info, "connection", NoReplyFacts.line(when: when, watch: watch, host: host, port: port, path: path))
            guard when == "timeout", card == self.problemID, self.problem == .noReply(usb: false),
                  self.state == .disconnected else { return }
            self.connectionHelp = ConnectionHelp.timeout(watch: watch, host: host, port: port, path: path,
                                                         homeAddress: self.homeAddress)
        }
    }

    #if DEBUG
    func previewTimeout(_ help: ConnectionHelp, wake: WakeState? = nil) {
        problem = .noReply(usb: false)
        wakeState = wake
        firstContact = false
        connectionHelp = help
    }

    /// A state of the connect screens. Nothing is sent.
    func preview(_ state: ConnectionState = .disconnected, pc: String? = "STUDIO-PC", seen: Bool = false, answered: Bool = false,
                 slow: Bool = false, returning: Bool = false, lost: LostPC? = nil, problem: ConnectionProblem? = nil,
                 wake: WakeState? = nil, deckOnly: Bool = false, watching: Bool = false, cable: Bool = false, cableIsIn: Bool = false, cableWait: CableWait? = nil,
                 noPictures: Int = 0, signalLost: Bool = false, holding: Bool = false, isPrivate: Bool = false) {
        attemptPrivatePCs = isPrivate ? [Id16(Array(repeating: 1, count: 16))!] : []
        self.signalLost = signalLost
        holdsPicture = holding
        attemptPCName = pc
        attemptPCKnown = pc != nil
        attemptPCProves = watching || lost != nil
        pcSeen = seen
        pictureIsSlow = slow
        isReturning = returning
        if answered {
            hostInfo = ControlChannel.SessionInfo(sessionId: 1, hostName: pc ?? "", heartbeatIntervalMs: 1000, reportIntervalMs: 500,
                livenessTimeoutMs: 3000, streamConfig: .init(), hostCaps: 0, authToken: Data())
        }
        self.state = state
        if problem == .noNetwork || problem == .couldNotConnect { debugState.host = "192.0.2.20" }
        self.problem = problem
        if deckOnly { sessionWantsOnlyDeck = true }
        wakeState = wake
        firstContact = pc == nil && problem == .noReply(usb: false)
        lostPC = lost
        reconnectAttempt = lost == nil ? 0 : 1
        watchingForPC = watching
        nowUsingCable = cable
        self.cableIsIn = cableIsIn
        self.cableWait = cableWait
        noPictureStreak.answered(by: "preview", pairingToken: Data(), at: nil)
        for _ in 0..<noPictures { noPictureStreak.endedWithoutPicture() }
    }
    #endif

    /// The session and how long the current attempt has taken, appended to
    /// the support log's first-frame and timeout lines.
    private var attemptTimings: String {
        let now = ProcessInfo.processInfo.systemUptime
        var text = ""
        if let session = hostInfo?.sessionId { text += " session_id=\(session)" }
        text += " ms_since_start=\(Int((now - attemptStartedAt) * 1000))"
        if let accepted = sessionAcceptedAt { text += " ms_since_accept=\(Int((now - accepted) * 1000))" }
        let first = streamCounters.first
        for (step, at) in [("datagram", first.datagram), ("assembly", first.assembly), ("decode", firstFrameAt)] {
            let elapsed = at.map { String(Int(($0 - attemptStartedAt) * 1000)) } ?? "-"
            text += " first_\(step)_ms=\(elapsed)"
        }
        return text
    }

    /// (Re)arm the connect-timeout watchdog. Cancels any existing timer and starts a fresh one;
    /// if we're still `.connecting` when it fires, surface a diagnostic and disconnect.
    private func armConnectTimeout(seconds: Double) {
        timeoutTask?.cancel()
        timeoutDeadline = ProcessInfo.processInfo.systemUptime + seconds
        timeoutTask = Task { @MainActor in
            try? await Task.sleep(for: .seconds(seconds))
            if !Task.isCancelled && self.state == .connecting {
                // Only a live, accepted session that reports a restart
                // earns one extra window before its first picture.
                if self.saysItRestarts, !self.waitedForFirstRestart, self.hostInfo != nil,
                   self.graphicsCardFreeAt == nil, self.pcGraphicsCard == nil,
                   let channel = self.controlChannel,
                   ControlChannel.clientNowUs() &- channel.lastHeartbeatAtUs.withLock({ $0 }) < self.livenessTimeoutUs {
                    self.waitedForFirstRestart = true
                    self.didExtendTimeout = true
                    self.record(.info, "ctrl", "Waiting for the first picture after the PC restarts" + self.attemptTimings)
                    channel.sendKeyframeRequest(streamEpoch: 0, lastCompleteSeq: 0, reason: .startup)
                    self.armConnectTimeout(seconds: self.timing.connectTimeoutSeconds)
                    return
                }
                // The last fragments can have arrived since the 4 Hz flush.
                self.debugState.add(self.streamCounters.drain())
                let debug = self.debugState
                let handshakeDone = self.hostInfo != nil
                let isUSB = self.transportMode == "USB"
                let level = debug.timeoutLevel(handshakeDone: handshakeDone,
                                               answeredHereBefore: self.acceptedAddresses.contains("\(debug.host):\(debug.port)"))
                self.record(level, "timeout", debug.timeoutSummary(handshakeDone: handshakeDone) + self.attemptTimings)
                if self.goesOnOverWiFi() { return }
                if self.leaveRememberedAddress(.connectTimeout, result: "no_picture") { return }
                if let card = self.pcGraphicsCard { return self.waitForGraphicsCard(card) }
                if self.goesOnAfterGraphicsCard(isUSB: isUSB) { return }
                // Only an attempt the PC answered counts.
                if handshakeDone { self.noPictureStreak.endedWithoutPicture() }
                // A PC that said it isn't streaming and then went quiet (it
                // closed, or slept) didn't answer: its answers were no picture.
                let problem: ConnectionProblem = self.waitingForStream ? .noReply(usb: isUSB)
                    : self.noPictureStreak.shown(.timeout(
                    listenerReady: debug.listenerReadyPort != nil, helloAttempts: debug.helloAttempts,
                    handshakeDone: handshakeDone, datagramsReceived: debug.datagramsReceived,
                    isUSB: isUSB, host: debug.host), at: isUSB ? nil : "\(debug.host):\(debug.port)")
                self.problem = problem == .noReply(usb: false) && self.attemptMove != nil
                    ? .noReplyAtNewAddress(debug.host) : problem
                if self.showsNoReplyOverWiFi {
                    self.explainTimeout(debug)
                }
                // The app gave up, not the user: the PC's log tells them apart.
                self.disconnect(.connectTimeout)
                if handshakeDone && self.noPictureStreak.stopsReconnecting { self.stopAutomaticAttempts(isUSB: isUSB) }
                if self.showsNoReplyOverWiFi && self.reconnectCycleID == nil {
                    if self.pcReturn != nil {
                        self.armPCReturn()
                    } else if !self.pcReturnExpired {
                        // Turning reconnect off during the attempt ended its
                        // watch. It may be on again by now. A watch that ran
                        // out during its own try stays ended.
                        self.refreshPCRecovery()
                    }
                }
            }
        }
    }

    /// The PC can't share its screen from its graphics card and says so in
    /// each heartbeat. The session stays: once the PC uses another card, the
    /// picture comes on it, and every new session would start the PC's screen
    /// anew. A PC that ends it or goes silent is followed as from a picture.
    private func waitForGraphicsCard(_ card: PCGraphicsCard) {
        graphicsCardFreeAt = nil
        record(.info, "connection", "Waiting while the PC can't capture from its graphics card")
        endReconnectCycle()
        endLostCheck()
        problem = .pcGraphicsCard(card)
    }

    /// The PC's graphics card is no longer in the way, and its picture didn't
    /// come in time. A PC that says it is restarting its stream gets longer:
    /// a second screen can take most of a minute. After that the PC is tried
    /// as if a picture had stopped. Over the cable the PC calls again by
    /// itself.
    private func goesOnAfterGraphicsCard(isUSB: Bool) -> Bool {
        guard let freeAt = graphicsCardFreeAt else { return false }
        let heard = controlChannel?.lastHeartbeatAtUs.withLock { $0 } ?? 0
        if saysItRestarts, ControlChannel.clientNowUs() &- heard < livenessTimeoutUs,
           ProcessInfo.processInfo.systemUptime - freeAt < timing.restartAfterCardSeconds {
            armConnectTimeout(seconds: timing.connectTimeoutSeconds)
            return true
        }
        guard !isUSB, autoReconnectEnabled else { return false }
        noPictureStreak.restartCount()
        beginReconnect(.pcStoppedResponding, end: .connectTimeout)
        return true
    }

    private var waitsForGraphicsCard: Bool {
        guard state == .connecting, case .pcGraphicsCard = problem else { return false }
        return true
    }

    /// The PC answered this attempt and closed the connection before a
    /// picture, as a PC on 0.3.1 does over the cable each time its second
    /// screen restarts. That counts like a no-picture timeout; at the limit
    /// it ends the attempt here and returns true, instead of reconnecting.
    /// A PC that said why there is no picture isn't counted.
    private func stopsAfterClosingWithoutPicture() -> Bool {
        guard state == .connecting, hostInfo != nil, !waitsForGraphicsCard else { return false }
        noPictureStreak.endedWithoutPicture()
        guard noPictureStreak.stopsReconnecting else { return false }
        let isUSB = transportMode == "USB"
        record(.warning, "ctrl", "Connection closed by the PC before a picture" + attemptTimings)
        disconnect(.closedBeforePicture)
        problem = .noPicture
        stopAutomaticAttempts(isUSB: isUSB)
        return true
    }

    /// The PC answers but never sends a picture: stop the attempts that
    /// start by themselves, the reconnect cycle and the cable the PC
    /// connects again, and leave the problem card with Try again up.
    private func stopAutomaticAttempts(isUSB: Bool) {
        record(.warning, "connection", "Stopped reconnecting after \(noPictureStreak.timeouts) no-picture timeouts in a row")
        endReconnectCycle()
        if isUSB {
            pauseCable()
            usbStoppedForNoPicture = true
        }
    }

    func cancel() {
        let stoppedCable = heldCablePicture || mediaLink?.isUSB == true
        releasePicture()
        stopWake()
        wifiBeforeCable = nil
        if stoppedCable { pauseCable() }
        cableWait = nil
        timeoutTask?.cancel()
        screen.end()
        let reconnecting = reconnectCycleID != nil || lostPC != nil
        endReconnectCycle()
        endLostCheck()
        disconnect()
        isReturning = false
        UserDefaults.standard.set(false, forKey: Self.returnKey)
        // The user stopped waiting for the PC to come back, or to stream.
        if reconnecting { problem = nil }
        switch problem {
        case .pcNotStreaming, .pcGraphicsCard: problem = nil
        default: break
        }
    }

    /// A refusal is never permission to send input. Only this button
    /// changes the setting and releases a cable held after the refusal.
    func enableTabletInput(_ settings: AppSettings) {
        guard state == .disconnected, problem == .tabletNeedsInput else { return }
        if sessionWantsOnlyDeck { beOnlyDeck(false) }
        settings.controlPC = true
        retry()
    }

    /// Try the last connection again: the cable when that is what failed,
    /// otherwise the last PC address. Cable advice kept after a Wi-Fi
    /// fallback ran out still means the cable, though Wi-Fi was tried last.
    /// An attempt that is under way starts over.
    func retry() {
        guard state != .connected else { return }
        let cable = transportMode == "USB" || (lostPC?.reason ?? problem)?.isAboutTheCable == true
        if state != .disconnected { disconnect() }
        endReconnectCycle()
        endLostCheck()
        noPictureStreak.restartCount()
        problem = nil
        connectionError = nil
        if cable {
            waitForCable(.asked)
            resumeUSBConnections()
        } else if let target = lastTarget {
            connect(host: target.host, port: target.port)
        }
    }

    /// Settings negotiated at connect (Drawing mode, touch) apply after
    /// a new handshake. USB's listener accepts the retry on its own.
    func reconnectToApply() {
        guard state == .connected else { return }
        startOver()
    }

    private func startOver() {
        let isUSB = mediaLink?.isUSB == true
        let target = lastTarget
        // On a cable the PC must dial back before we can negotiate the new
        // settings. Tell it to keep the same desktop for the replacement.
        disconnect(isUSB ? .superseded : .userDisconnect, renegotiating: true)
        if !isUSB, let target { connect(host: target.host, port: target.port) }
    }

    func refreshAudioPreference(_ enabled: Bool) {
        audioPreference = enabled
        guard !sessionDrawingMode || state == .disconnected else { return }
        if !enabled || sessionWantsAudio {
            audioPlayer?.setEnabled(enabled && !picturePaused)
            audioStats.playing = false
            tellWhereSoundPlays()
        } else if state != .disconnected {
            // Audio is negotiated in HELLO2. Enabling it after an audio-free
            // session needs a new handshake; USB's listener accepts the retry.
            startOver()
        }
    }

    /// Request execution time before entering the background. UIKit grants
    /// this assertion asynchronously; requesting it after backgrounding can
    /// leave the goodbye queued when the app is suspended.
    func prepareForBackground() {
        releasePicture()
        guard state != .disconnected, backgroundGoodbyeTask == .invalid else { return }
        backgroundGoodbyeTask = UIApplication.shared.beginBackgroundTask(withName: "EternalMonitor goodbye") { [weak self] in
            self?.endBackgroundGoodbye()
        }
        E2E.emit("E2E_BACKGROUND_PREPARED task=\(backgroundGoodbyeTask.rawValue)")
    }

    private func endBackgroundGoodbye() {
        let task = backgroundGoodbyeTask
        backgroundGoodbyeTask = .invalid
        guard task != .invalid else { return }
        UIApplication.shared.endBackgroundTask(task)
        E2E.emit("E2E_BACKGROUND_ENDED task=\(task.rawValue)")
    }

    /// The app is leaving the foreground: say goodbye so the host stops
    /// streaming promptly instead of waiting out its liveness window.
    func handleAppBackgrounded() {
        stopCardSearch()
        stopWake()
        // Fallback for a transition that did not send willResignActive.
        prepareForBackground()
        isForeground = false
        pairingPrompt?.forget()
        usbListener?.stop()
        usbListener = nil
        // A cable that was out stays known as out.
        let cableIsOut = cableCameBack
        letGoOfCable()
        if cableIsOut { expectCable(after: 0) }
        pausePCReturn()
        // A suspended app can't reconnect. Backgrounding ends an automatic
        // cycle where running out would, and foregrounding resumes it as an
        // interrupted session. A change of mode ends with it.
        screen.end()
        let cycleOutcome = reconnectCycleID == nil ? nil : reconnectFailure ?? .reconnectFailed
        endReconnectCycle()
        endLostCheck()
        if cycleOutcome != nil { resumeOnForeground = true }
        guard state != .disconnected else {
            if let cycleOutcome { problem = cycleOutcome }
            endBackgroundGoodbye()
            return
        }
        resumeOnForeground = true
        resumeByCable = mediaLink?.isUSB == true
        record(.info, "ctrl", "App backgrounded — sending BYE and disconnecting")
        let goodbye = backgroundGoodbyeTask
        disconnect(.appBackground)
        if let cycleOutcome { problem = cycleOutcome }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
            guard let self, self.backgroundGoodbyeTask == goodbye else { return }
            self.endBackgroundGoodbye()
        }
    }

    /// Shows `sighting` until it expires, then clears it, as long as no
    /// newer one has replaced it.
    private func keepAppleDevicesSighting(_ sighting: AppleDevicesSighting?) {
        appleDevicesExpiry?.cancel()
        appleDevicesExpiry = nil
        guard let sighting, sighting.applies(now: now()) else {
            appleDevicesUnreachable = nil
            return
        }
        appleDevicesUnreachable = sighting
        let wait = sighting.until.timeIntervalSince(now())
        appleDevicesExpiry = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(wait))
            guard !Task.isCancelled, let self, self.appleDevicesUnreachable == sighting else { return }
            self.appleDevicesUnreachable = nil
        }
    }

    /// A suspended app's timer may not have fired on time: check the
    /// sighting against the clock again, and wait out what is left of it.
    func recheckAppleDevicesSighting() {
        if let sighting = appleDevicesUnreachable { keepAppleDevicesSighting(sighting) }
    }

    /// Resume the session that backgrounding interrupted (opt-out toggle).
    func handleAppForegrounded() {
        endBackgroundGoodbye()
        isForeground = true
        if wakeTask == nil { checkWake() }
        recheckAppleDevicesSighting()
        // A hold whose wait ran out in the background ends here. Disconnect
        // holds on.
        if let hold = cableHold, !hold.holds(at: now()) {
            endCableHold()
            usbPaused = usbStoppedForNoPicture
        }
        refreshUSBAvailability()
        resumePCReturn()
        guard resumeOnForeground else {
            // The watch ran out, and someone is looking at the card again.
            if pcReturnExpired { refreshPCRecovery() }
            // Back from Settings, where the switch may now be on.
            if problem == .localNetworkBlocked { retry() }
            return
        }
        resumeOnForeground = false
        let byCable = resumeByCable
        resumeByCable = false
        guard UserDefaults.standard.flag(forKey: "autoResumeOnForeground"), state == .disconnected else { return }
        if byCable { return waitForCable(.returning) }
        guard let target = lastTarget else { return }
        record(.info, "ctrl", "App foregrounded — resuming the interrupted session")
        returnTo(host: target.host, port: target.port)
    }

    /// Send feedback or Not now on the one-time card.
    func finishFeedbackAsk() {
        feedbackAsk.finish()
        feedbackAskSeen()
    }

    func feedbackAskSeen() { starAsk.feedbackSeen(on: StarAsk.day(of: Date())) }

    /// Whether to ask for a star now. If so, this counts as one of the times.
    func asksForStar(around: StarAround) -> Bool {
        guard starIsDue(around: around) else { return false }
        starAsk.asked(on: StarAsk.day(of: Date()))
        record(.info, "feedback", "Asked for a GitHub star times=\(starAsk.kept.asked)")
        return true
    }

    func starIsDue(around: StarAround) -> Bool {
        around.isCalm && starAsk.due(on: StarAsk.day(of: Date()), feedbackDue: feedbackAsk.due(streaming: false))
    }

    func starNotNow() { starAsk.notNow() }

    func starTapped() {
        starAsk.tap()
        record(.info, "feedback", "GitHub star tapped")
    }

    #if DEBUG
    /// As when a stream has just been ended on the sixth day.
    func previewStar() {
        let now = Date()
        starAsk.preview(on: StarAsk.day(of: now))
        streamEndedHere = now
    }
    #endif

    /// The details a feedback email carries about this connection.
    var feedbackContext: Feedback.Context {
        var context = Feedback.Context.current(
            pcVersion: PCVersions.version(address: lastTarget?.host, name: hostInfo?.hostName),
            connection: state == .disconnected ? nil : (transportMode == "USB" ? "USB" : "Wi-Fi")
        )
        context.help = connectionHelp
        if problem != nil && recentAttempts > 0 {
            context.attempts = recentAttempts
            context.attemptedTransport = transportMode == "USB" ? "USB" : "Wi-Fi"
        }
        return context
    }

    /// Ends the attempt. `end` says why; only the user's own action is
    /// `.userDisconnect`. `forTheMode`: the PC ends the session to change its
    /// mode, and comes back.
    /// An internal change of settings uses the same goodbye on the wire, but
    /// it must never clear the person's decision to stop the microphone.
    func disconnect(_ end: AttemptEnd = .userDisconnect, forTheMode: Bool = false, renegotiating: Bool = false) {
        microphone.disconnect(reconnecting: renegotiating || end != .userDisconnect)
        stopCardSearch()
        if end == .userDisconnect || end == .connectTimeout || forTheMode { releasePicture() }
        // Still checking the remembered address: nothing went out yet.
        if let check = redirectCheck {
            check.cancel()
            redirectCheck = nil
            state = .disconnected
            return
        }
        // Only an attempt that got no answer leaves the PC watched for.
        if ![.connectTimeout, .pcMoved, .otherPC].contains(end) { endPCReturn() }
        if state != .disconnected {
            endNoVideoStep("no_video")
            recordStreamSummary(reason: "disconnect=\(end.name)")
            record(.info, "connection", "Disconnect state=\(state) reason=\(end.name)")
            // The wait for a picture ran out, however the session ends now.
            recordSummary(waitsForGraphicsCard ? .connectTimeout : end)
        }
        if forTheMode {
            screen.sessionEndedForTheMode(backBy: ProcessInfo.processInfo.systemUptime + timing.modeChangeSeconds)
        } else if hostInfo != nil || (reconnectCycleID == nil && end != .superseded) {
            // An attempt without an answer can be one of several on the way
            // to the new mode.
            screen.end()
        }
        awaitingPairing = false
        waitingForStream = false
        noVideoFallback = nil
        pairingPrompt = nil
        currentAttempt.withLock { $0 = nil }
        movedLookup?.cancel()
        movedLookup = nil
        attemptPC = nil
        timeoutTask?.cancel()
        timeoutTask = nil
        statsFlushTask?.cancel()
        statsFlushTask = nil
        didExtendTimeout = false

        // Say goodbye first (fire-and-forget), then stop the socket, then shut
        // the decoder down on its own queue (provably after any in-flight decode).
        controlChannel?.sendBye(end.bye)
        controlChannel?.stop()
        privateConnection?.stop()
        mediaLink?.stop()
        videoDecoder?.shutdown()
        audioPlayer?.stop()
        frameAssembler?.reset()
        _ = streamCounters.drain()

        endDeviceSettings()
        deck.stop()
        controlChannel = nil
        controlChannelBox.value = nil
        privateConnection = nil
        mediaLink = nil
        fpsCounter = FPSCounter()
        frameAssembler = nil
        videoDecoder = nil
        audioPlayer = nil
        sessionWantsAudio = false
        audioStats = AudioStats()

        if state != .disconnected { streamEndedHere = nil }
        if state == .connected, let since = streamingSince {
            let now = Date()
            feedbackAsk.sessionEnded(after: now.timeIntervalSince(since))
            // Buttons without a picture are no stream.
            if !showsOnlyDeck {
                starAsk.streamed(for: now.timeIntervalSince(since), on: StarAsk.day(of: now))
                if end == .userDisconnect, !signalLost, !pictureRestoring { streamEndedHere = now }
            }
        }
        streamingSince = nil
        state = .disconnected
        fps = 0
        lagMs = 0
        weakWiFi = WeakWiFi()
        wifiIsWeak = false
        stats = StreamStats()
        signalLost = false
        pictureRestoring = false
        pcLocked = false
        macNeedsScreenRecording = false
        linuxScreenNotice = nil
        pcNoDisplay = false
        pcGraphicsCard = nil
        clearRestartNotice()
        secondScreenNeedsWindows11 = false
        degradedSinceUs = nil
        prevCounters = FrameAssembler.Counters()
        hostInfo = nil
        picturePairing = nil
        camera.disconnected()
        sessionCamera = nil
        waitingForReplacement = false
        notPrivate = nil
        hostStreamConfig = nil
        StaysAwake.forPicture = false
    }

    /// The one place that says whether a session may carry the camera: the way
    /// its messages take to the PC, or nil. Only a private one may, also over
    /// the cable, with a PC that gave this device the right to it. None may
    /// while the camera is switched off for everybody.
    nonisolated private static func cameraWay(in connection: PrivateConnection?) -> CameraFeed.Send? {
        CameraModel.isOffered ? connection?.cameraWay : nil
    }

    /// Records the summary of the HELLO2 that ends with `end`: one per nonce,
    /// whichever paths reach it.
    private func recordSummary(_ end: AttemptEnd) {
        let summary = summary(end)
        if summary.nonce != 0 {
            guard !summarizedNonces.contains(summary.nonce) else { return }
            summarizedNonces.append(summary.nonce)
            if summarizedNonces.count > 32 { summarizedNonces.removeFirst() }
        }
        record(.info, "summary", summary.line)
    }

    /// The attempt's summary as it ends with `end`.
    private func summary(_ end: AttemptEnd) -> SessionSummary {
        let now = ProcessInfo.processInfo.systemUptime
        return SessionSummary(
            end: end, isUSB: mediaLink?.isUSB ?? (transportMode == "USB"), sessionId: hostInfo?.sessionId,
            nonce: controlChannel?.helloNonce ?? 0, awaitingPairing: awaitingPairing,
            datagramsReceived: debugState.datagramsReceived, captureRefused: pcGraphicsCard != nil,
            pcSentVideo: pcSentVideo,
            firstFrame: firstFrameAt.map { $0 - summaryStartedAt },
            duration: now - summaryStartedAt)
    }

    /// Capture-to-decode latency of a frame stamped `captureUs` on the host
    /// clock. Nil for an unstamped frame or a stamp too far from either clock
    /// to subtract, which a broken or hostile host could send.
    nonisolated static func latencyMs(captureUs: UInt64, offsetUs: Int64, nowUs: UInt64) -> Double? {
        guard captureUs > 0 else { return nil }
        let (captureClient, captureOverflow) = Int64(bitPattern: captureUs).subtractingReportingOverflow(offsetUs)
        let (latencyUs, latencyOverflow) = Int64(bitPattern: nowUs).subtractingReportingOverflow(captureClient)
        guard !captureOverflow, !latencyOverflow else { return nil }
        return latencyUs > 0 ? Double(latencyUs) / 1000.0 : 0
    }

    private func recordStreamSummary(reason: String) {
        let counters = frameAssembler?.counters.withLock { $0 } ?? .init()
        let extra = frameAssembler?.extraRepairs.withLock { $0 } ?? .init()
        let clock = controlChannel?.clockSnapshot.withLock { $0 }
        SupportDiagnostics.shared.record("info", "stream", "reason=\(reason) state=\(state) transport=\(transportMode) session_id=\(hostInfo?.sessionId ?? 0) decoded=\(debugState.decodedFrames) assembled=\(debugState.assembledFrames) datagrams=\(debugState.datagramsReceived) bytes=\(debugState.datagramBytesReceived) fps=\(fps) size=\(videoSize) depth=\(videoDecoder?.decodeDepth ?? 0) dropped=\(counters.framesDropped) mismatched_count_frags=\(frameAssembler?.mismatchedCountFragments.withLock { $0 } ?? 0) repaired=\(counters.fragsRepaired) repair_already_present=\(extra.alreadyPresent) repair_after_delivery=\(extra.afterDelivery) original_after_repair=\(extra.originalAfterRepair) nacks=\(counters.nacksSent) jitter_us=\(counters.jitterUs) rtt_us=\(clock?.rttUs ?? 0) e2e_ms=\(lagMs) audio=\(audioStats) thermal=\(ProcessInfo.processInfo.thermalState.rawValue) low_power=\(ProcessInfo.processInfo.isLowPowerModeEnabled)")
    }

    private func record(_ level: DiagnosticLevel, _ category: String, _ message: String) {
        SupportDiagnostics.shared.record(String(describing: level), category, message)
        E2E.emit("E2E_DIAGNOSTIC category=\(category) message=\(message)")
        diagnostics.append(DiagnosticEntry(level: level, category: category, message: message))
        if diagnostics.count > 80 {
            diagnostics.removeFirst(diagnostics.count - 80)
        }
        Logger(subsystem: "com.eternal.monitor", category: category)
            .log(level: level.osLogType, "\(message, privacy: .public)")
    }
}

private extension DiagnosticLevel {
    var osLogType: OSLogType {
        switch self {
        case .info:
            return .info
        case .warning:
            return .default
        case .error:
            return .error
        }
    }
}

// MARK: - Control channel box

/// Thread-safe holder so non-MainActor closures can reach the live channel.
final class ControlChannelBox: @unchecked Sendable {
    private let lock = OSAllocatedUnfairLock<ControlChannel?>(initialState: nil)
    var value: ControlChannel? {
        get { lock.withLock { $0 } }
        set { lock.withLock { $0 = newValue } }
    }
}

// MARK: - Hot-path stream counters

/// Written from the link queue on every datagram/frame; drained by the
/// MainActor flush loop. The unfair lock costs nanoseconds where a per-event
/// `Task { @MainActor }` cost a scheduler hop.
final class StreamCounters: @unchecked Sendable {
    struct First {
        var datagram: TimeInterval?
        var assembly: TimeInterval?
    }

    var first: First { lock.withLock { $0.first } }

    struct Snapshot {
        var first = First()
        var datagrams = 0
        var datagramBytes = 0
        var assembled = 0
        var assembledBytes = 0
        var parsed = 0
    }

    private let lock = OSAllocatedUnfairLock(initialState: Snapshot())

    func recordDatagram(bytes: Int) {
        lock.withLock {
            if $0.first.datagram == nil { $0.first.datagram = ProcessInfo.processInfo.systemUptime }
            $0.datagrams += 1
            $0.datagramBytes += bytes
        }
    }

    func recordAssembled(bytes: Int) {
        lock.withLock {
            if $0.first.assembly == nil { $0.first.assembly = ProcessInfo.processInfo.systemUptime }
            $0.assembled += 1
            $0.assembledBytes += bytes
        }
    }

    func recordParsed() {
        lock.withLock { $0.parsed += 1 }
    }

    func drain() -> Snapshot {
        lock.withLock { current in
            let snapshot = current
            current = Snapshot(first: snapshot.first)
            return snapshot
        }
    }
}

// MARK: - Thread-safe single-slot pixel buffer
// CVPixelBuffer is not Sendable in strict concurrency. We wrap it in an
// unchecked-Sendable box so the lock-protected slot can be shared across
// queues safely (the lock serialises all access).

final class PixelBufferBox: @unchecked Sendable {
    let buffer: CVPixelBuffer

    init(_ buffer: CVPixelBuffer) {
        self.buffer = buffer
    }
}

final class FrameSlot: @unchecked Sendable {
    /// The frame waiting to be drawn, and the newest decode sequence ever
    /// accepted, which `take()` keeps.
    private struct Slot {
        var frame: PixelBufferBox?
        var newestSequence: UInt64 = 0
    }
    private let lock = os.OSAllocatedUnfairLock<Slot>(initialState: Slot())

    /// Holder so the redraw callback can be swapped under a lock. The Metal
    /// view attaches and detaches it on the MainActor while the VideoToolbox
    /// decode thread is calling it; an unguarded stored closure raced on its
    /// own retain/release there, which crashes on connect and on teardown.
    private struct CallbackHolder: @unchecked Sendable {
        var callback: (() -> Void)?
    }
    private let stored = os.OSAllocatedUnfairLock<CallbackHolder>(
        initialState: CallbackHolder()
    )

    /// Fired (on the storing thread — the VideoToolbox callback) every time a
    /// frame lands, so the renderer can schedule an on-demand redraw.
    var onFrameStored: (() -> Void)? {
        get { stored.withLock { $0.callback } }
        set { stored.withLock { $0.callback = newValue } }
    }

    /// Stores the frame unless a frame submitted after it was already stored:
    /// decoder output can arrive out of order, and after a stream restart or
    /// a session rebuild the late frame is the old picture. The check and the
    /// store are one step under the lock, so two outputs can't both pass it.
    /// Returns whether the frame was stored.
    @discardableResult
    func set(_ buffer: CVPixelBuffer, sequence: UInt64) -> Bool {
        let box = PixelBufferBox(buffer)
        let accepted = lock.withLock { slot in
            guard sequence >= slot.newestSequence else { return false }
            slot.newestSequence = sequence
            slot.frame = box
            return true
        }
        guard accepted else { return false }
        // Copy the closure out under the lock, then call it outside: holding
        // the lock across arbitrary caller code invites deadlock, and a local
        // strong reference keeps a concurrent detach from freeing it mid-call.
        let callback = stored.withLock { $0.callback }
        callback?()
        return true
    }

    func take() -> CVPixelBuffer? {
        lock.withLock { slot in
            let wrapped = slot.frame
            slot.frame = nil
            return wrapped?.buffer
        }
    }
}

// MARK: - FPS counter

struct FPSCounter {
    private var timestamps: [CFTimeInterval] = []
    var currentFPS: Double = 0

    mutating func tick() {
        let now = CACurrentMediaTime()
        timestamps.append(now)
        timestamps.removeAll { now - $0 > 1.0 }
        currentFPS = Double(timestamps.count)
    }
}

// MARK: - Settings

/// How many pictures a second this iPad asks for. The PC sends the lower of
/// this and its own setting.
enum FrameRate {
    /// Up to what the screen can do, so the PC decides.
    static let automatic = 0
    static let choices = [30, 60, 120]
}

final class AppSettings: ObservableObject {
    @Published var playPCaudio: Bool {
        didSet { UserDefaults.standard.set(playPCaudio, forKey: "playPCaudio") }
    }
    @Published var allowUSB: Bool {
        didSet { UserDefaults.standard.set(allowUSB, forKey: "allowUSB") }
    }
    @Published var showHUD: Bool {
        didSet { UserDefaults.standard.set(showHUD, forKey: "showHUD") }
    }
    /// The bar at the top of the picture goes away. See `HandleShows`.
    @Published var hidesHandle: Bool {
        didSet { UserDefaults.standard.set(hidesHandle, forKey: "hidesHandle") }
    }
    /// Keep the display from dimming/locking while streaming (default on).
    @Published var keepScreenAwake: Bool {
        didSet { UserDefaults.standard.set(keepScreenAwake, forKey: "keepScreenAwake") }
    }
    /// Reconnect automatically when returning from the app switcher.
    @Published var autoResumeOnForeground: Bool {
        didSet { UserDefaults.standard.set(autoResumeOnForeground, forKey: "autoResumeOnForeground") }
    }
    /// Relay touch, pen and keyboard input (negotiated at connect).
    @Published var controlPC: Bool {
        didSet {
            UserDefaults.standard.set(controlPC, forKey: "controlPC")
            if !controlPC { DeviceSettings.untold.remove(.touch) }
        }
    }
    @Published var drawingMode: Bool {
        didSet {
            UserDefaults.standard.set(drawingMode, forKey: "drawingMode")
            if !drawingMode { DeviceSettings.untold.remove(.drawingMode) }
        }
    }
    @Published var commandAsControl: Bool {
        didSet { UserDefaults.standard.set(commandAsControl, forKey: "commandAsControl") }
    }
    /// Fingers are a Windows touchscreen's. Changed on the PC.
    @Published var fingersAreTouch: Bool {
        didSet { UserDefaults.standard.set(fingersAreTouch, forKey: DeviceSettings.fingersAreTouchKey) }
    }
    @Published var autoReconnect: Bool {
        didSet { UserDefaults.standard.set(autoReconnect, forKey: "autoReconnect") }
    }
    /// Reconnecting and resuming, as one switch. Off keeps which of the two
    /// were on, and on brings those back.
    var connectsByItself: Bool {
        get { autoReconnect || autoResumeOnForeground }
        set {
            guard newValue != connectsByItself else { return }
            let key = "connectedByItself"
            if !newValue { UserDefaults.standard.set([autoReconnect, autoResumeOnForeground], forKey: key) }
            let before = UserDefaults.standard.array(forKey: key) as? [Bool] ?? [true, true]
            autoReconnect = newValue && before[0]
            autoResumeOnForeground = newValue && before[1]
        }
    }
    /// One of `FrameRate.choices`, or automatic (default).
    @Published var targetFPS: Int {
        didSet { UserDefaults.standard.set(targetFPS, forKey: "targetFPS") }
    }
    /// Fit (default) shows the whole PC picture; Fill covers the iPad.
    @Published var pictureFit: PictureFit {
        didSet { UserDefaults.standard.set(pictureFit.rawValue, forKey: "pictureFit") }
    }
    // last successfully-connected host+port for pre-fill on relaunch.
    @Published var lastHost: String {
        didSet { UserDefaults.standard.set(lastHost, forKey: "lastHost") }
    }
    @Published var lastPort: UInt16 {
        didSet { UserDefaults.standard.set(Int(lastPort), forKey: "lastPort") }
    }

    /// Takes over what the PC changed.
    func reload() {
        let now = AppSettings()
        func take<Value: Equatable>(_ path: ReferenceWritableKeyPath<AppSettings, Value>) {
            if self[keyPath: path] != now[keyPath: path] { self[keyPath: path] = now[keyPath: path] }
        }
        take(\.controlPC)
        take(\.keepScreenAwake)
        take(\.targetFPS)
        take(\.showHUD)
        take(\.commandAsControl)
        take(\.fingersAreTouch)
        take(\.drawingMode)
    }

    init() {
        let defaults = UserDefaults.standard
        self.playPCaudio = defaults.flag(forKey: "playPCaudio")
        self.allowUSB = defaults.flag(forKey: "allowUSB")
        self.showHUD = defaults.flag(forKey: "showHUD")
        self.hidesHandle = defaults.bool(forKey: "hidesHandle")
        self.keepScreenAwake = defaults.flag(forKey: "keepScreenAwake")
        self.autoResumeOnForeground =
            defaults.flag(forKey: "autoResumeOnForeground")
        self.controlPC = defaults.flag(forKey: "controlPC")
        self.drawingMode = defaults.bool(forKey: "drawingMode")
        self.commandAsControl = defaults.flag(forKey: "commandAsControl")
        self.fingersAreTouch = defaults.bool(forKey: DeviceSettings.fingersAreTouchKey)
        self.autoReconnect = defaults.flag(forKey: "autoReconnect")
        self.targetFPS = defaults.frameRatePreference()
        self.pictureFit = PictureFit(rawValue: defaults.string(forKey: "pictureFit") ?? "") ?? .fit
        self.lastHost = defaults.object(forKey: "lastHost") as? String ?? ""
        let port = defaults.integer(forKey: "lastPort")
        self.lastPort = UInt16(clamping: port)
    }
}

// MARK: - Recent connections persistence

struct RecentConnection: Codable, Identifiable {
    var id: String { "\(isUSB ? "usb" : "udp")|\(host):\(port)" }
    let host: String
    let port: UInt16
    let lastUsed: Date
    let isUSB: Bool
    /// The name the PC gave. Entries saved before 0.3.5 have none.
    var name: String? = nil
    /// The address is the one Bonjour listed for the PC. Only such an
    /// entry may move to a new address by itself; nil is unknown.
    var found: Bool? = nil
}

extension RecentConnection {
    /// Recent PCs that discovery has not already listed at the same address
    /// and port. Cable entries always stay; they connect another way.
    static func unlisted(_ recents: [RecentConnection], discovered: [DiscoveredHost]) -> [RecentConnection] {
        recents.filter { recent in
            recent.isUSB || !discovered.contains { $0.address == recent.host && $0.port == recent.port }
        }
    }

    /// When `host`, one of the PCs in `listed`, was last used, also by cable.
    /// Its name says so: another PC may have had its address.
    static func lastUsed(_ host: DiscoveredHost, in recents: [RecentConnection], listed: [DiscoveredHost]) -> Date? {
        recents.first { recent in
            // A cable entry has the PC's name as its host.
            guard let name = recent.isUSB ? recent.host : recent.name else { return recent.host == host.address }
            // Of two with one name, the one that is still where it was.
            func isThere(_ pc: DiscoveredHost) -> Bool {
                pc.address == recent.host && Computer.withoutNumber(pc.pcName) == Computer.withoutNumber(name)
            }
            return listed.contains(where: isThere) ? isThere(host) : host.pcName == name
        }?.lastUsed
    }
}

final class RecentConnectionStore: ObservableObject {
    static let shared = RecentConnectionStore()

    @Published var connections: [RecentConnection] = []

    private let key = "recentConnections"

    private init() {
        load()
    }

    /// Saves a connection that showed a picture. A Wi-Fi entry keeps its
    /// name and found mark when this connection gives none.
    func add(host: String, port: UInt16, isUSB: Bool, name: String? = nil, found: Bool = false) {
        let previous = isUSB ? nil : entry(host: host, port: port)
        connections.removeAll { $0.host == host && $0.port == port && $0.isUSB == isUSB }
        connections.insert(
            RecentConnection(host: host, port: port, lastUsed: Date(), isUSB: isUSB,
                             name: isUSB ? nil : name.flatMap { $0.isEmpty ? nil : $0 } ?? previous?.name,
                             found: isUSB ? nil : (found || previous?.found == true)),
            at: 0
        )
        if connections.count > 10 { connections = Array(connections.prefix(10)) }
        save()
    }

    /// The saved Wi-Fi entry for `host:port`.
    func entry(host: String, port: UInt16) -> RecentConnection? {
        connections.first { !$0.isUSB && $0.host == host && $0.port == port }
    }

    /// The person forgets the PCs of these names.
    func forget(_ names: [String]) {
        let names = Set(names.flatMap(KnownPCs.forms))
        connections.removeAll { !names.isDisjoint(with: KnownPCs.forms(($0.isUSB ? $0.host : $0.name) ?? "")) }
        save()
    }

    /// The PC moved from `old` to `new`, an address Bonjour gave. A home
    /// network entry gives way to it (`replacesOld`).
    func moved(from old: (host: String, port: UInt16), to new: (host: String, port: UInt16), name: String,
               replacesOld: Bool) {
        if replacesOld {
            connections.removeAll { !$0.isUSB && $0.host == old.host && $0.port == old.port }
        }
        add(host: new.host, port: new.port, isUSB: false, name: name, found: true)
    }

    private func load() {
        guard let data = UserDefaults.standard.data(forKey: key),
              let decoded = try? JSONDecoder().decode([RecentConnection].self, from: data) else { return }
        connections = decoded
    }

    private func save() {
        guard let data = try? JSONEncoder().encode(connections) else { return }
        UserDefaults.standard.set(data, forKey: key)
    }
}

extension UserDefaults {
    // Foundation also accepts string-valued launch arguments used by UI tests.
    func flag(forKey key: String) -> Bool {
        object(forKey: key) == nil ? true : bool(forKey: key)
    }

    func frameRatePreference() -> Int {
        let fps = integer(forKey: "targetFPS")
        return FrameRate.choices.contains(fps) ? fps : FrameRate.automatic
    }
}

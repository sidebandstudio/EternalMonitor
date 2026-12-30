import AVFoundation
import SwiftUI

/// The person's side of the camera. The PC can say that a program wants it;
/// only a tap here starts it, each time, and it stops with the program, the
/// connection, the app or a tap. Another program that joins the first one has
/// a question of its own while the camera runs.
@MainActor
final class CameraModel: ObservableObject {
    enum Phase: Equatable {
        /// No program wants the camera.
        case idle
        /// The question is on the screen.
        case asking
        /// Yes was tapped, and the first picture isn't there yet.
        case starting(CameraSide)
        case on(CameraSide, limit: CameraQuality.Limit?)
        /// A program wants it, and it is off.
        case off(Why)

        /// From the yes on, also before there is a picture.
        var isFilming: Bool { filming != nil }

        /// What films, and why it is less sharp.
        var filming: (side: CameraSide, limit: CameraQuality.Limit?)? {
            switch self {
            case .starting(let side): (side, nil)
            case .on(let side, let limit): (side, limit)
            default: nil
            }
        }
    }

    enum Why: Equatable {
        case notNow, stopped
        /// The app isn't allowed to use the camera.
        case notAllowed
        case ended(CameraFeed.End)
    }

    /// What iPadOS says about the camera. Asked for only at the first yes.
    struct Access {
        var status: () -> AVAuthorizationStatus
        var request: () async -> Bool

        static let device = Access(status: { AVCaptureDevice.authorizationStatus(for: .video) },
                                   request: { await AVCaptureDevice.requestAccess(for: .video) })
    }

    @Published private(set) var phase = Phase.idle {
        didSet {
            StaysAwake.forCamera = phase.isFilming
            if !phase.isFilming && previewExpanded { previewExpanded = false }
        }
    }
    /// The PC that asks, and what the program there calls itself.
    private(set) var pc = ""
    private(set) var program: String?
    /// Another program that wants to see the camera, and has no yes.
    @Published private(set) var other: CameraWanted.Other?
    /// Camera for video calls, in Settings. The PC has no say in it.
    @Published var isSwitchedOn = UserDefaults.standard.flag(forKey: "cameraForCalls") {
        didSet {
            guard isSwitchedOn != oldValue else { return }
            UserDefaults.standard.set(isSwitchedOn, forKey: "cameraForCalls")
            if isSwitchedOn { ask() } else { turnOff(.idle) }
        }
    }

    /// The program to ask about while the camera runs.
    var asksAbout: CameraWanted.Other? { phase.isFilming ? other.flatMap { $0.isRefused ? nil : $0 } : nil }
    /// The one that got a no and stays: until it is gone, no program sees the
    /// camera.
    var hiddenBy: CameraWanted.Other? { phase.isFilming ? other.flatMap { $0.isRefused ? $0 : nil } : nil }
    var isOn: Bool { if case .on = phase { true } else { false } }
    /// Oneself, while the camera is on.
    var previewLayer: CameraPreviewLayer? { feed?.source.preview }
    /// How high the bar over the PC's screen is now, as large as its text.
    @Published var barHeight: CGFloat = 0
    /// Keep the preview choice while another program's question replaces the bar.
    @Published var previewExpanded = false
    /// What the bar takes of the bottom of the screen. The deck's keys end
    /// above it.
    var barRoom: CGFloat { phase.isFilming && barHeight > 0 ? barHeight + Self.barMargin : 0 }
    static let barMargin: CGFloat = 12

    private let access: Access
    private let makeSource: () -> CameraSource
    /// A PC that says nothing for this long wants nothing.
    private let silence: Duration
    /// A question that just came takes no tap for this long: it was meant for
    /// what was there before.
    private let settling: Duration
    /// A camera that shows nothing for this long is turned off. Sooner than
    /// the PC does it, which can't say why.
    private let darkness: Duration
    /// The system may hold the camera back for this long. Then the app is as
    /// good as gone from the screen, and the camera doesn't come back unasked.
    private let absence: Duration
    private let isOnTheScreen: () -> Bool

    private var send: CameraFeed.Send?
    private var feed: CameraFeed?
    /// How often the camera was started. An event of an earlier one is late.
    private var starts = 0
    private var wish: UInt32 = 0
    private var lines = 1080
    private var side = CameraSide.front
    private var epoch: UInt32 = 0
    private var ends: Task<Void, Never>?
    private var staysDark: Task<Void, Never>?
    private var staysHeld: Task<Void, Never>?
    private var askedAt = ContinuousClock.now
    /// The last wish the person said no to, or stopped. After a new connection
    /// the PC still has it, and nobody is asked twice.
    private var answered: (wish: UInt32, why: Why)?
    /// The last answer about another program. Its question may still be on its
    /// way here.
    private var answeredOther: CameraState.Other?

    init(access: Access = .device, silence: Duration = .seconds(3), settling: Duration = .milliseconds(500),
         darkness: Duration = .seconds(4), absence: Duration = .seconds(4),
         isOnTheScreen: @escaping () -> Bool = { UIApplication.shared.applicationState != .background },
         makeSource: @escaping () -> CameraSource = { DeviceCamera() }) {
        (self.access, self.silence, self.makeSource) = (access, silence, makeSource)
        (self.settling, self.darkness) = (settling, darkness)
        (self.absence, self.isOnTheScreen) = (absence, isOnTheScreen)
    }

    // MARK: The connection

    /// Over a private connection only.
    func connected(to pc: String, send: @escaping CameraFeed.Send) {
        disconnected()
        (self.pc, self.send) = (pc, send)
    }

    func disconnected() {
        send = nil
        nothingWanted()
    }

    func heard(_ kind: UInt8, _ body: Data) {
        guard send != nil else { return }
        guard kind == CameraMessage.wanted else {
            feed?.heard(kind, body)
            return
        }
        guard let wanted = CameraWanted(body) else { return }
        guard wanted.wish != 0 else { return nothingWanted() }
        ends?.cancel()
        ends = Task { [weak self, silence] in
            try? await Task.sleep(for: silence)
            if !Task.isCancelled { self?.nothingWanted() }
        }
        lines = Int(wanted.height)
        program = wanted.program
        if wanted.wish != wish {
            close()
            wish = wanted.wish
            if isSwitchedOn, let answered, answered.wish == wish { phase = .off(answered.why) } else { ask() }
        }
        feed?.want(lines)
        let new = wanted.other.flatMap { !$0.isRefused && $0.question == answeredOther?.question ? nil : $0 }
        if new != other {
            if let new, !new.isRefused { askedAt = .now }
            other = new
        }
        tell()
    }

    private func nothingWanted() {
        ends?.cancel()
        close()
        wish = 0
        phase = .idle
    }

    private func tell() {
        guard wish != 0 else { return }
        let doing: CameraState.Doing = switch phase {
        case .idle: isSwitchedOn ? .off : .switchedOff
        case .asking, .starting: .asking
        case .on: .on
        case .off(.notNow): .notNow
        case .off(.notAllowed): .notAllowed
        case .off(.ended(.noPicture)): .noPicture
        case .off: .off
        }
        send?(CameraMessage.state, CameraState(wish: wish, doing: doing, side: side, epoch: isOn ? epoch : 0, other: answeredOther).body)
    }

    // MARK: The person

    /// Shows the question, also after Not now and after Stop.
    func ask() {
        guard isSwitchedOn, wish != 0, feed == nil else { return }
        askedAt = .now
        answered = nil
        phase = isRefused ? .off(.notAllowed) : .asking
        tell()
    }

    private var isRefused: Bool { [.denied, .restricted].contains(access.status()) }

    private var isSettling: Bool { ContinuousClock.now - askedAt < settling }

    func notNow() { if !isSettling { turnOff(.notNow) } }

    /// Whether the other program may see the camera, too. It runs on.
    func answerOther(maySee: Bool) {
        guard let other = asksAbout, !isSettling else { return }
        answeredOther = CameraState.Other(question: other.question, maySee: maySee)
        self.other = nil
        tell()
    }

    func stop() { turnOff(.stopped) }

    /// Starts the camera: the only way it ever does.
    func start(_ side: CameraSide) {
        guard phase == .asking, !isSettling else { return }
        self.side = side
        phase = .starting(side)
        guard access.status() == .notDetermined else { return open() }
        let asked = wish
        Task {
            _ = await access.request()
            // The program may have let go while iPadOS asked.
            if wish == asked, feed == nil, case .starting = phase { open() }
        }
    }

    func flip() {
        guard let feed else { return }
        side = side.other
        if case .starting = phase { phase = .starting(side) }
        feed.start(side, wanted: lines)
    }

    /// The app is no longer in front, or the device locks.
    func leftTheScreen() {
        if phase.isFilming { turnOff(.stopped) }
    }

    private func open() {
        guard !isRefused else { return turnOff(.notAllowed) }
        guard let send else { return }
        starts += 1
        let feed = CameraFeed(source: makeSource(), send: send) { [weak self, starts] event in
            MainActor.assumeIsolated {
                if let self, self.feed != nil, self.starts == starts { self.on(event) }
            }
        }
        self.feed = feed
        feed.start(side, wanted: lines)
        // Not on the camera's own queue: iPadOS may keep that waiting.
        staysDark = Task { [weak self, darkness] in
            while feed.darkFor < darkness {
                try? await Task.sleep(for: darkness - feed.darkFor)
                if Task.isCancelled { return }
            }
            self?.turnOff(.ended(.noPicture))
        }
    }

    private func on(_ event: CameraFeed.Event) {
        switch event {
        case .on(let side, let epoch, let limit):
            self.epoch = epoch
            phase = .on(side, limit: limit)
            tell()
        case .ended(let end): turnOff(.ended(end))
        case .held(let isHeld): held(isHeld)
        }
    }

    /// It goes on only where the person sees it, and soon.
    private func held(_ isHeld: Bool) {
        staysHeld?.cancel()
        guard isOnTheScreen() else { return leftTheScreen() }
        guard isHeld else { return }
        staysHeld = Task { [weak self, absence] in
            try? await Task.sleep(for: absence)
            if !Task.isCancelled { self?.leftTheScreen() }
        }
    }

    private func close() {
        staysDark?.cancel()
        staysHeld?.cancel()
        feed?.stop()
        feed = nil
        other = nil
    }

    private func turnOff(_ why: Why) {
        if wish != 0, why == .notNow || why == .stopped { answered = (wish, why) }
        turnOff(.off(why))
    }

    private func turnOff(_ phase: Phase) {
        let wasOn = feed != nil
        if wasOn { CameraFeed.note("off phase=\(phase)") }
        close()
        guard wish != 0 else { return }
        self.phase = phase
        tell()
        guard wasOn else { return }
        // The first one may get lost, and the PC would show the last picture on.
        Task {
            for _ in 0..<2 {
                try? await Task.sleep(for: .milliseconds(30))
                if feed == nil { tell() }
            }
        }
    }
}

/// The screen stays on for the PC's picture and the full-screen deck, as
/// Settings says, and always while the camera is on.
@MainActor
enum StaysAwake {
    static var forPicture = false { didSet { update() } }
    static var forCamera = false { didSet { update() } }
    /// The decks on the screen that want it. While one gives way to the next
    /// there are two, and the old one leaves last.
    private static var decks: Set<UUID> = [] { didSet { update() } }

    static func forDeck(_ view: UUID, _ isOn: Bool) {
        if isOn { decks.insert(view) } else { decks.remove(view) }
    }

    private static func update() { UIApplication.shared.isIdleTimerDisabled = forPicture || forCamera || !decks.isEmpty }
}

#if DEBUG
extension CameraModel {
    /// Whether a PC can have the camera at all, and Settings show the switch.
    /// Tests can turn it off.
    nonisolated(unsafe) static var isOffered = true

    /// The real camera, or for screenshots a picture made here.
    static func make() -> CameraModel {
        guard UIPreview.mode.hasPrefix("camera") || UIPreview.filmsOnTheDeck else { return CameraModel() }
        let access = Access(status: { UIPreview.mode.hasSuffix("refused") ? .denied : .authorized }, request: { true })
        return CameraModel(access: access, silence: .seconds(3600), settling: .zero) {
            let camera = TestCamera()
            camera.isDark = UIPreview.mode.hasSuffix("dark")
            return camera
        }
    }

    /// A program wants the camera. "-on" says yes, "-off" stops it again, and
    /// "-other" says yes before another program comes, which stays after a no.
    /// With "-dark" no picture ever comes.
    func preview() {
        isSwitchedOn = true
        func wants(_ other: UInt8, isRefused: Bool = false) {
            var body = Data([1, 0, 0, 0, 0x38, 4])
            func add(_ program: String) {
                let name = UIPreview.mode.contains("unknown") ? "" : program
                body.append(UInt8(name.utf8.count))
                body.append(contentsOf: name.utf8)
            }
            add("Video Call")
            body.append(contentsOf: [other, 0, 0, 0])
            body.append(isRefused ? 1 : 0)
            add("Recorder")
            heard(CameraMessage.wanted, body)
        }
        connected(to: "STUDIO-PC") { kind, body in
            guard kind == CameraMessage.state, body.suffix(5) == Data([2, 0, 0, 0, 0]) else { return }
            Task { @MainActor in
                if self.phase.isFilming, self.hiddenBy == nil { wants(2, isRefused: true) }
            }
        }
        wants(0)
        if UIPreview.mode.hasSuffix("on") || UIPreview.mode.hasSuffix("other") || UIPreview.filmsOnTheDeck { start(.front) }
        if UIPreview.mode.hasSuffix("other") { wants(2) }
        if UIPreview.mode.hasSuffix("off") { notNow() }
    }
}
#else
extension CameraModel {
    nonisolated static let isOffered = true

    static func make() -> CameraModel { CameraModel() }
}
#endif

import AVFoundation
import UIKit

/// Takes, encodes and sends the camera's pictures while it is on.
final class CameraFeed: @unchecked Sendable {
    static let framesPerSecond = 30

    enum Event: Equatable {
        /// Pictures are on their way. Again when their shape or the limit changes.
        case on(CameraSide, epoch: UInt32, limit: CameraQuality.Limit?)
        case ended(End)
        /// The system holds the pictures back, or no longer does.
        case held(Bool)
    }

    enum End: Equatable {
        /// This device has no such camera, or another app has it.
        case noCamera
        /// iPadOS gives no camera to one of several apps on the screen.
        case notAlone
        case tooWarm
        /// It started, and showed nothing.
        case noPicture
    }

    /// Sends one message to the PC. It never waits.
    typealias Send = (UInt8, Data) -> Void

    /// Pieces go out in small groups, so that a large picture doesn't fill the
    /// air in front of the second screen's own packets.
    private static let group = 8
    private static let groupTime = DispatchTimeInterval.milliseconds(2)
    /// With this many waiting, the network carries less than the camera
    /// makes. The next pictures are left out.
    private static let mostWaiting = 300
    /// A running camera leaves no such gap between two pictures. Also in the
    /// dark.
    private static let patience = Duration.milliseconds(1500)
    /// A camera that stops again this soon isn't helped by starting it.
    private static let helpsFor = Duration.seconds(10)

    let source: CameraSource
    private let gate: Gate
    private let onEvent: (Event) -> Void
    private let thermalState: () -> ProcessInfo.ThermalState
    /// One for all: the next camera starts when the last one is off.
    private static let queue = DispatchQueue(label: "camera", qos: .userInitiated)
    private var queue: DispatchQueue { Self.queue }

    // On `queue`.
    private var side: CameraSide?
    private var quality = CameraQuality()
    private var lines = 0
    private var encoder: CameraEncoder?
    private var sender = CameraSender(epoch: 0)
    private var waiting: [(kind: UInt8, body: Data)] = []
    private var isSending = false
    private var heat: NSObjectProtocol?
    private var watch: DispatchSourceTimer?
    private var takenAt = ContinuousClock.now
    private var restartedAt: ContinuousClock.Instant?
    private var isHeld = false
    /// Since when the main thread hasn't answered.
    private var askedMainAt: ContinuousClock.Instant?
    private var mainIsLate = false
    /// Pictures the camera gave, and those that were encoded.
    private var (taken, made) = (0, 0)

    /// Grows with every start and every change of the picture's shape, for as
    /// long as the app runs.
    private static let epochs = Epochs()

    /// `onEvent` is called on the main queue.
    init(source: CameraSource, thermalState: @escaping () -> ProcessInfo.ThermalState = { ProcessInfo.processInfo.thermalState },
         send: @escaping Send, onEvent: @escaping (Event) -> Void) {
        (self.source, self.onEvent, self.thermalState) = (source, onEvent, thermalState)
        gate = Gate(send)
        source.onPicture = { [weak self] picture, time in self?.took(picture, at: time) }
        source.onEnd = { [weak self] in self?.end($0) }
        source.onHeld = { [weak self] in self?.held($0) }
    }

    /// For the diagnostics: numbers, never a picture or a program's name.
    static func note(_ words: String) { SupportDiagnostics.shared.record("info", "camera", words) }

    /// Starts the camera, or changes its side.
    func start(_ side: CameraSide, wanted: Int) {
        gate.sawPicture()
        queue.async { [self] in
            guard gate.isOpen else { return }
            if heat == nil {
                heat = NotificationCenter.default.addObserver(
                    forName: ProcessInfo.thermalStateDidChangeNotification, object: nil, queue: nil
                ) { [weak self] _ in self?.queue.async { self?.checkHeat() } }
            }
            quality.wanted = wanted
            encoder = nil
            self.side = side
            guard thermalState() != .critical else { return end(.tooWarm) }
            quality.isWarm = thermalState() == .serious
            open()
        }
    }

    /// The lines the program takes now.
    func want(_ lines: Int) {
        queue.async { [self] in
            quality.wanted = lines
            adjust()
        }
    }

    /// Nothing more is sent when this returns. The camera itself is off as
    /// soon as iPadOS is done with what it does, which this doesn't wait for.
    @MainActor
    func stop() {
        gate.close()
        let app = UIApplication.shared
        // Also when the app just left the screen.
        var time = UIBackgroundTaskIdentifier.invalid
        time = app.beginBackgroundTask { app.endBackgroundTask(time) }
        queue.async { [self] in
            close()
            DispatchQueue.main.async { app.endBackgroundTask(time) }
        }
    }

    /// How long there has been no picture, though nothing holds them back.
    var darkFor: Duration { gate.darkFor }

    func heard(_ kind: UInt8, _ body: Data) {
        queue.async { [self] in
            guard side != nil else { return }
            switch kind {
            case CameraMessage.missing:
                if let request = CameraMissing(body) { put(sender.again(request), first: true) }
            case CameraMessage.report:
                guard let report = CameraReport(body), report.epoch == sender.epoch else { return }
                if report.needsWholePicture { encoder?.makeWhole() }
                quality.heard(report, at: Date())
                adjust()
            default: break
            }
        }
    }

    // MARK: On the queue

    private func open() {
        guard let side else { return }
        lines = quality.lines
        let begun = ContinuousClock.now
        let runs = source.start(side, lines: lines, on: queue)
        Self.note("started side=\(side) lines=\(lines) running=\(runs) took=\(ContinuousClock.now - begun)")
        guard runs else { return end(.noCamera) }
        // It gives none while it starts, however long that takes.
        gate.sawPicture()
        takenAt = .now
        guard watch == nil else { return }
        let watch = DispatchSource.makeTimerSource(queue: queue)
        watch.schedule(deadline: .now(), repeating: .milliseconds(250))
        watch.setEventHandler { [weak self] in self?.checkPictures() }
        self.watch = watch
        watch.resume()
    }

    /// Without the main thread there is no Stop, and nobody sees why.
    private func checkMain() {
        guard let since = askedMainAt else {
            askedMainAt = .now
            DispatchQueue.main.async { [weak self] in
                self?.queue.async { [weak self] in self?.mainAnswered() }
            }
            return
        }
        guard !mainIsLate, ContinuousClock.now - since > .seconds(1) else { return }
        mainIsLate = true
        Self.note("main thread doesn't answer taken=\(taken)")
    }

    private func mainAnswered() {
        if mainIsLate, let since = askedMainAt { Self.note("main thread answered after=\(ContinuousClock.now - since)") }
        (askedMainAt, mainIsLate) = (nil, false)
    }

    /// iPadOS may say that the camera runs, and give no pictures.
    private func checkPictures() {
        checkMain()
        let now = ContinuousClock.now
        guard side != nil, !isHeld, now - takenAt > Self.patience, restartedAt.map({ now - $0 > Self.helpsFor }) ?? true else { return }
        restartedAt = now
        Self.note("no pictures, starting again taken=\(taken) encoded=\(made)")
        let runs = source.restart()
        takenAt = .now
        Self.note("started again running=\(runs)")
    }

    private func close() {
        guard side != nil else { return }
        side = nil
        watch?.cancel()
        watch = nil
        source.stop()
        Self.note("stopped taken=\(taken) encoded=\(made) epoch=\(sender.epoch) none_for=\(ContinuousClock.now - takenAt)")
        encoder = nil
        waiting = []
        heat.map(NotificationCenter.default.removeObserver)
        heat = nil
    }

    private func end(_ reason: End) {
        guard side != nil else { return }
        close()
        tell(.ended(reason))
    }

    private func held(_ isHeld: Bool) {
        guard side != nil else { return }
        self.isHeld = isHeld
        gate.held(isHeld)
        // From here on they may be awaited again.
        takenAt = .now
        tell(.held(isHeld))
    }

    private func adjust() {
        // Nor can it be changed while it is held back.
        guard side != nil, !isHeld, quality.lines != lines else { return }
        open()
    }

    private func checkHeat() {
        guard thermalState() != .critical else { return end(.tooWarm) }
        quality.isWarm = thermalState() == .serious
        adjust()
    }

    private func tell(_ event: Event) {
        DispatchQueue.main.async { [onEvent] in onEvent(event) }
    }

    private func took(_ picture: CVPixelBuffer, at time: CMTime) {
        guard let side else { return }
        taken += 1
        takenAt = .now
        guard waiting.count < Self.mostWaiting else { return }
        let size = CMVideoDimensions(width: Int32(CVPixelBufferGetWidth(picture)), height: Int32(CVPixelBufferGetHeight(picture)))
        if encoder?.size.width != size.width || encoder?.size.height != size.height {
            sender = CameraSender(epoch: Self.epochs.next())
            waiting = []
            let epoch = sender.epoch
            Self.note("pictures size=\(size.width)x\(size.height) epoch=\(epoch) taken=\(taken)")
            encoder = CameraEncoder(size: size) { [weak self] picture in
                self?.queue.async { self?.encoded(picture, epoch: epoch) }
            }
            guard encoder != nil else { return end(.noCamera) }
            tell(.on(side, epoch: epoch, limit: quality.limit))
        }
        encoder?.encode(picture, at: time, bitsPerSecond: quality.bitRate)
    }

    private func encoded(_ picture: CameraEncoder.Picture, epoch: UInt32) {
        guard side != nil, epoch == sender.epoch else { return }
        let time = UInt64(max(0, CMTimeConvertScale(picture.time, timescale: 1_000_000, method: .default).value))
        gate.sawPicture()
        made += 1
        let pieces = sender.pieces(of: picture.data, isWhole: picture.isWhole, time: time)
        put(pieces)
        put(CameraSender.spares(of: pieces), as: CameraMessage.spare)
    }

    /// A piece asked for again goes before the next picture's.
    private func put(_ pieces: [Data], as kind: UInt8 = CameraMessage.piece, first: Bool = false) {
        waiting.insert(contentsOf: pieces.map { (kind, $0) }, at: first ? 0 : waiting.endIndex)
        guard !isSending else { return }
        isSending = true
        sendGroup()
    }

    private func sendGroup() {
        for (kind, body) in waiting.prefix(Self.group) { gate.send(kind, body) }
        waiting.removeFirst(min(Self.group, waiting.count))
        guard !waiting.isEmpty else {
            isSending = false
            return
        }
        queue.asyncAfter(deadline: .now() + Self.groupTime) { [weak self] in self?.sendGroup() }
    }

    /// What leaves here goes through this. Any thread may close it.
    private final class Gate: @unchecked Sendable {
        private let lock = NSLock()
        private let out: Send
        private var open = true
        private var pictureAt = ContinuousClock.now
        private var isHeld = false

        init(_ out: @escaping Send) { self.out = out }

        var isOpen: Bool { lock.withLock { open } }
        var darkFor: Duration { lock.withLock { isHeld ? .zero : ContinuousClock.now - pictureAt } }
        func held(_ isHeld: Bool) { lock.withLock { (self.isHeld, pictureAt) = (isHeld, .now) } }
        func close() { lock.withLock { open = false } }
        func sawPicture() { lock.withLock { pictureAt = .now } }
        func send(_ kind: UInt8, _ body: Data) { lock.withLock { if open { out(kind, body) } } }
    }

    private final class Epochs: @unchecked Sendable {
        private let lock = NSLock()
        private var last: UInt32 = 0

        func next() -> UInt32 {
            lock.withLock {
                last += 1
                return last
            }
        }
    }
}

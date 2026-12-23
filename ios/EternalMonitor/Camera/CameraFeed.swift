import AVFoundation
import UIKit

/// Takes, encodes and sends the camera's pictures while it is on.
final class CameraFeed: @unchecked Sendable {
    static let framesPerSecond = 30

    enum Event: Equatable {
        /// Pictures are on their way. Again when their shape or the limit changes.
        case on(CameraSide, epoch: UInt32, limit: CameraQuality.Limit?)
        case ended(End)
    }

    enum End: Equatable {
        /// This device has no such camera, or another app has it.
        case noCamera
        case tooWarm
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

    let source: CameraSource
    private let send: Send
    private let onEvent: (Event) -> Void
    private let thermalState: () -> ProcessInfo.ThermalState
    private let queue = DispatchQueue(label: "camera", qos: .userInitiated)

    // On `queue`.
    private var side: CameraSide?
    private var quality = CameraQuality()
    private var lines = 0
    private var encoder: CameraEncoder?
    private var sender = CameraSender(epoch: 0)
    private var waiting: [Data] = []
    private var isSending = false
    private var heat: NSObjectProtocol?

    /// Grows with every start and every change of the picture's shape, for as
    /// long as the app runs.
    private static let epochs = Epochs()

    /// `onEvent` is called on the main queue.
    init(source: CameraSource, thermalState: @escaping () -> ProcessInfo.ThermalState = { ProcessInfo.processInfo.thermalState },
         send: @escaping Send, onEvent: @escaping (Event) -> Void) {
        (self.source, self.send, self.onEvent, self.thermalState) = (source, send, onEvent, thermalState)
        source.onPicture = { [weak self] picture, time in self?.took(picture, at: time) }
        source.onEnd = { [weak self] in self?.end(.noCamera) }
    }

    /// Starts the camera, or changes its side.
    func start(_ side: CameraSide, wanted: Int) {
        queue.async { [self] in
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

    /// The camera is off when this returns, and nothing more is sent.
    func stop() {
        queue.sync { close() }
    }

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
        if !source.start(side, lines: lines, on: queue) { end(.noCamera) }
    }

    private func close() {
        guard side != nil else { return }
        side = nil
        source.stop()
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

    private func adjust() {
        guard side != nil, quality.lines != lines else { return }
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
        guard let side, waiting.count < Self.mostWaiting else { return }
        let size = CMVideoDimensions(width: Int32(CVPixelBufferGetWidth(picture)), height: Int32(CVPixelBufferGetHeight(picture)))
        if encoder?.size.width != size.width || encoder?.size.height != size.height {
            sender = CameraSender(epoch: Self.epochs.next())
            waiting = []
            let epoch = sender.epoch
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
        put(sender.pieces(of: picture.data, isWhole: picture.isWhole, time: time))
    }

    /// A piece asked for again goes before the next picture's.
    private func put(_ pieces: [Data], first: Bool = false) {
        waiting.insert(contentsOf: pieces, at: first ? 0 : waiting.endIndex)
        guard !isSending else { return }
        isSending = true
        sendGroup()
    }

    private func sendGroup() {
        for body in waiting.prefix(Self.group) { send(CameraMessage.piece, body) }
        waiting.removeFirst(min(Self.group, waiting.count))
        guard !waiting.isEmpty else {
            isSending = false
            return
        }
        queue.asyncAfter(deadline: .now() + Self.groupTime) { [weak self] in self?.sendGroup() }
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

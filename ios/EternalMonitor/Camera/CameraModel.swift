import AVFoundation
import SwiftUI

/// The person's side of the camera. The PC can say that a program wants it;
/// only a tap here starts it, each time, and it stops with the program, the
/// connection, the app or a tap.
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

    @Published private(set) var phase = Phase.idle
    /// The PC that asks.
    private(set) var pc = ""

    var isOn: Bool { if case .on = phase { true } else { false } }
    var session: AVCaptureSession? { feed?.source.session }

    private let access: Access
    private let makeSource: () -> CameraSource
    /// A PC that says nothing for this long wants nothing.
    private let silence: Duration

    private var send: CameraFeed.Send?
    private var feed: CameraFeed?
    /// How often the camera was started. An event of an earlier one is late.
    private var starts = 0
    private var wish: UInt32 = 0
    private var lines = 1080
    private var side = CameraSide.front
    private var epoch: UInt32 = 0
    private var ends: Task<Void, Never>?

    init(access: Access = .device, silence: Duration = .seconds(3), makeSource: @escaping () -> CameraSource = { DeviceCamera() }) {
        (self.access, self.silence, self.makeSource) = (access, silence, makeSource)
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
        if wanted.wish != wish {
            turnOff()
            wish = wanted.wish
            ask()
        }
        feed?.want(lines)
        tell()
    }

    private func nothingWanted() {
        ends?.cancel()
        turnOff()
        wish = 0
        phase = .idle
    }

    private func tell() {
        guard wish != 0 else { return }
        let doing: CameraState.Doing = switch phase {
        case .idle: .off
        case .asking, .starting: .asking
        case .on: .on
        case .off(.notNow): .notNow
        case .off(.notAllowed): .notAllowed
        case .off: .off
        }
        send?(CameraMessage.state, CameraState(wish: wish, doing: doing, side: side, epoch: isOn ? epoch : 0).body)
    }

    // MARK: The person

    /// Shows the question, also after Not now and after Stop.
    func ask() {
        guard wish != 0, feed == nil else { return }
        phase = isRefused ? .off(.notAllowed) : .asking
        tell()
    }

    private var isRefused: Bool { [.denied, .restricted].contains(access.status()) }

    func notNow() { turnOff(.notNow) }
    func stop() { turnOff(.stopped) }

    /// Starts the camera: the only way it ever does.
    func start(_ side: CameraSide) {
        guard wish != 0, feed == nil else { return }
        self.side = side
        phase = .starting(side)
        guard access.status() == .notDetermined else { return open() }
        let asked = wish
        Task {
            _ = await access.request()
            // The program may have let go while iPadOS asked.
            if wish == asked, case .starting = phase { open() }
        }
    }

    func flip() {
        guard let feed, isOn else { return }
        side = side.other
        feed.start(side, wanted: lines)
    }

    /// The app is no longer in front, or the device locks.
    func leftTheScreen() {
        if case .starting = phase { return turnOff(.stopped) }
        if isOn { turnOff(.stopped) }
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
    }

    private func on(_ event: CameraFeed.Event) {
        switch event {
        case .on(let side, let epoch, let limit):
            self.epoch = epoch
            phase = .on(side, limit: limit)
            tell()
        case .ended(let end): turnOff(.ended(end))
        }
    }

    private func turnOff(_ why: Why = .stopped) {
        feed?.stop()
        feed = nil
        guard wish != 0 else { return }
        phase = .off(why)
        tell()
    }
}

#if DEBUG
extension CameraModel {
    /// The real camera, or for screenshots a picture made here.
    static func make() -> CameraModel {
        guard UIPreview.mode.hasPrefix("camera") else { return CameraModel() }
        let access = Access(status: { UIPreview.mode.hasSuffix("refused") ? .denied : .authorized }, request: { true })
        return CameraModel(access: access, silence: .seconds(3600)) { TestCamera() }
    }

    /// A program wants the camera. "-on" says yes, and "-off" stops it again.
    func preview() {
        connected(to: "STUDIO-PC") { _, _ in }
        heard(CameraMessage.wanted, Data([1, 0, 0, 0, 0x38, 4]))
        if UIPreview.mode.hasSuffix("on") { start(.front) }
        if UIPreview.mode.hasSuffix("off") { notNow() }
    }
}
#else
extension CameraModel {
    static func make() -> CameraModel { CameraModel() }
}
#endif

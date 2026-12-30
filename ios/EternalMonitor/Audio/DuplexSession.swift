@preconcurrency import AVFoundation
import os

/// An open I/O unit. It runs from its opening until it is closed or the
/// system stops it.
protocol DuplexUnit: AnyObject {
    var isRunning: Bool { get }
    func restart() -> Bool
    func close()
}

/// The process owns one audio session and at most one I/O unit, which plays
/// the PC's sound and records the microphone. Voice processing needs both in
/// one unit: what it plays is the echo that it takes out.
///
/// A player keeps its hold on the session while its output is rebuilt, and an
/// outgoing player can finish closing after its replacement has started.
final class DuplexSession: @unchecked Sendable {
    enum Route: Equatable { case playback, duplex(voice: Bool), inactive }
    typealias Recording = (path: MicPath, send: (Data) -> Void)
    typealias Speaker = OSAllocatedUnfairLock<AudioPCMBuffer?>

    static let shared = DuplexSession(configure: configureSession) { try EngineUnit($0, speaker: $1) }

    private struct State {
        var players: Set<UUID> = []
        /// The player whose sound the unit takes from `speaker`.
        var speaking: UUID?
        var recording = false
        var unit: (any DuplexUnit)?

        mutating func close() {
            unit?.close()
            unit = nil
        }
    }
    private let state = OSAllocatedUnfairLock(uncheckedState: State())
    /// Apart from `state`, which is held while the hardware opens and closes.
    /// The render callback never waits for either.
    private let speaker = Speaker(initialState: nil)
    private let configure: (Route) throws -> Void
    private let open: (Recording?, Speaker) throws -> any DuplexUnit

    init(configure: @escaping (Route) throws -> Void,
         open: @escaping (Recording?, Speaker) throws -> any DuplexUnit) {
        self.configure = configure
        self.open = open
    }

    func play(_ pcm: AudioPCMBuffer, player: UUID) throws {
        try state.withLockUnchecked { s in
            // A recording's unit is the microphone's to restart. It takes the
            // sound along.
            if !s.recording, s.unit?.isRunning != true {
                s.close()
                do {
                    try configure(.playback)
                    s.unit = try open(nil, speaker)
                } catch {
                    // A failed start must not leave playback holding the session.
                    s.players.remove(player)
                    if s.players.isEmpty { try? configure(.inactive) }
                    throw error
                }
            }
            speaker.withLock { $0 = pcm }
            s.speaking = player
            s.players.insert(player)
        }
    }

    /// Without `deactivate` the player rebuilds its output and still holds the
    /// session. Its last stop can follow that one with nothing played between.
    func stopPlayback(_ player: UUID, deactivate: Bool) {
        state.withLockUnchecked { s in
            if s.speaking == player {
                speaker.withLock { $0 = nil }
                s.speaking = nil
                if !s.recording { s.close() }
            }
            guard deactivate, s.players.remove(player) != nil, s.players.isEmpty, !s.recording else { return }
            try? configure(.inactive)
        }
    }

    /// Tries `path` and then what it falls back to, each once.
    func record(_ path: MicPath, current: () -> Bool = { true }, send: @escaping (Data) -> Void) throws -> MicPath {
        let (result, interrupted) = state.withLockUnchecked { s -> (Result<MicPath, Error>, AudioPCMBuffer?) in
            guard current() else { return (.failure(CancellationError()), nil) }
            s.close()
            var next = path
            while true {
                do {
                    try configure(.duplex(voice: next.enhanced))
                    guard current() else { throw CancellationError() }
                    s.unit = try open((next, send), speaker)
                    s.recording = true
                    return (.success(next), nil)
                } catch {
                    guard current(), let fallback = next.fallback else {
                        s.recording = false
                        return (.failure(error), returnToPlayback(&s))
                    }
                    next = fallback
                }
            }
        }
        if let interrupted { askForPlayback(interrupted) }
        return try result.get()
    }

    var isRecording: Bool { state.withLockUnchecked { $0.recording && $0.unit?.isRunning == true } }

    /// After a change of configuration. Another unit could cause the same again.
    func restartRecording(current: () -> Bool = { true }) -> Bool {
        state.withLockUnchecked { current() && $0.recording && $0.unit?.restart() == true }
    }

    func stopRecording() {
        let interrupted = state.withLockUnchecked { s -> AudioPCMBuffer? in
            guard s.recording else { return nil }
            s.close()
            s.recording = false
            return returnToPlayback(&s)
        }
        if let interrupted { askForPlayback(interrupted) }
    }

    /// Only the player whose output we interrupted needs to reopen it.
    /// A replacement may already be playing by the time the lock is released.
    private func returnToPlayback(_ s: inout State) -> AudioPCMBuffer? {
        try? configure(s.players.isEmpty ? .inactive : .playback)
        s.speaking = nil
        return speaker.withLock { pcm in
            defer { pcm = nil }
            return pcm
        }
    }

    static let playbackInterrupted = Notification.Name("EternalMonitor.playbackInterrupted")

    private func askForPlayback(_ pcm: AudioPCMBuffer) {
        NotificationCenter.default.post(name: Self.playbackInterrupted, object: pcm)
    }

    /// Switching from playback to original sound would otherwise take
    /// Bluetooth headphones off the list of outputs. Voice chat uses the
    /// system's call routes, which can include a headset microphone.
    static func recordingOptions(voice: Bool) -> AVAudioSession.CategoryOptions {
        voice ? [.defaultToSpeaker] : [.defaultToSpeaker, .allowBluetoothA2DP]
    }

    private static func configureSession(_ route: Route) throws {
        let session = AVAudioSession.sharedInstance()
        switch route {
        case .inactive:
            try session.setActive(false, options: .notifyOthersOnDeactivation)
            return
        case .playback:
            if session.category != .playback { try session.setCategory(.playback, mode: .default) }
        case .duplex(let voice):
            try session.setCategory(.playAndRecord, mode: voice ? .voiceChat : .default, options: recordingOptions(voice: voice))
        }
        // The voice processing unit has a rate and a slice size of its own.
        // Asking for others while it is set up can stop it.
        if route != .duplex(voice: true) {
            try? session.setPreferredSampleRate(48_000)
            try? session.setPreferredIOBufferDuration(0.01)
        }
        try session.setActive(true)
    }
}

/// Only the PC's sound reaches the mixer. The microphone ends at a reader.
private final class EngineUnit: DuplexUnit {
    private let engine = AVAudioEngine()
    private var tapped = false
    private var capture: MicInput?
    private var inputFormat: AVAudioFormat?

    init(_ recording: DuplexSession.Recording?, speaker: DuplexSession.Speaker) throws {
        do {
            if let recording { try read(recording) }
            let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
            let source = AVAudioSourceNode(format: format) { silence, _, count, list in
                let buffers = UnsafeMutableAudioBufferListPointer(list)
                if let pcm = speaker.withLockIfAvailable({ $0 }) ?? nil {
                    pcm.render(frames: Int(count), buffers: buffers, nowUs: ControlChannel.clientNowUs())
                    silence.pointee = false
                } else {
                    for buffer in buffers {
                        if let data = buffer.mData { memset(data, 0, Int(buffer.mDataByteSize)) }
                    }
                    silence.pointee = true
                }
                return noErr
            }
            engine.attach(source)
            engine.connect(source, to: engine.mainMixerNode, format: format)
            engine.prepare()
            try engine.start()
        } catch {
            close()
            throw error
        }
    }

    private func read(_ recording: DuplexSession.Recording) throws {
        guard AVAudioSession.sharedInstance().isInputAvailable else { throw MicDriver.Failure.noInput }
        let input = engine.inputNode
        if recording.path.enhanced {
            try input.setVoiceProcessingEnabled(true)
            guard input.isVoiceProcessingEnabled else { throw MicDriver.Failure.noVoiceProcessing }
            input.isVoiceProcessingBypassed = false
        }
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else { throw MicDriver.Failure.noInput }
        inputFormat = format
        if recording.path.tap {
            guard let frames = MicFrames(format: format, send: recording.send) else { throw MicDriver.Failure.noInput }
            // A buffer it can't take is no packet, which the capture notices.
            input.installTap(onBus: 0, bufferSize: 480, format: format) { buffer, _ in _ = frames.take(buffer) }
            tapped = true
        } else {
            guard let pipe = MicInput(format: format, send: recording.send) else { throw MicDriver.Failure.noInput }
            capture = pipe
            let sink = AVAudioSinkNode { _, count, list in
                pipe.receive(count, list)
                return noErr
            }
            engine.attach(sink)
            engine.connect(input, to: sink, format: format)
        }
    }

    var isRunning: Bool { engine.isRunning }

    func restart() -> Bool {
        if engine.isRunning { return true }
        guard AVAudioSession.sharedInstance().isInputAvailable,
              engine.inputNode.outputFormat(forBus: 0) == inputFormat else { return false }
        engine.prepare()
        try? engine.start()
        return engine.isRunning
    }

    func close() {
        engine.stop()
        if tapped { engine.inputNode.removeTap(onBus: 0); tapped = false }
        capture?.cancel()
        capture = nil
    }
}

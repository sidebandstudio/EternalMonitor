@preconcurrency import AVFoundation
import os

protocol AudioOutputDevice: AnyObject {
    func start(pcm: AudioPCMBuffer) throws
    func stop(deactivate: Bool)
}

final class AudioOutput: AudioOutputDevice {
    private let owner = UUID()

    func start(pcm: AudioPCMBuffer) throws {
        try DuplexSession.play(pcm, owner: owner)
    }

    func stop(deactivate: Bool) {
        DuplexSession.stopPlayback(owner: owner, deactivate: deactivate)
    }
}

enum MicPath: String {
    case voice, voiceTap, raw, rawTap

    var enhanced: Bool { self == .voice || self == .voiceTap }
    var tap: Bool { self == .voiceTap || self == .rawTap }
    var fallback: Self? {
        switch self {
        case .voice: return .voiceTap
        case .voiceTap, .raw: return .rawTap
        case .rawTap: return nil
        }
    }
}

struct MicDriver {
    let record: (MicPath, Bool, @escaping (Data) -> Void) throws -> MicPath
    let running: () -> Bool
    let restart: () -> Bool
    let stop: () -> Void
    static let system = MicDriver(record: DuplexSession.record,
                                  running: { DuplexSession.running },
                                  restart: DuplexSession.restart,
                                  stop: DuplexSession.stopRecording)
}

/// Use one I/O unit so playback is the far-end reference for voice processing.
/// Only PC audio reaches the mixer. The mic terminates at a separate sink.
enum DuplexSession {
    private struct Graph {
        var engine: AVAudioEngine?
        var recording = false
        var player: UUID?
        var capture: MicInput?
        var tapped = false
        var inputFormat: AVAudioFormat?

        mutating func close() {
            engine?.stop()
            if tapped { engine?.inputNode.removeTap(onBus: 0); tapped = false }
            capture?.cancel()
            capture = nil
            inputFormat = nil
            engine = nil
            recording = false
        }

        mutating func open(path: MicPath = .raw, send: ((Data) -> Void)? = nil) throws {
            let voice = path.enhanced
            let session = AVAudioSession.sharedInstance()
            if send != nil {
                try session.setCategory(.playAndRecord, mode: voice ? .voiceChat : .default,
                                        options: [.defaultToSpeaker])
            } else {
                try session.setCategory(.playback, mode: .default)
            }
            // The VoiceProcessing I/O unit owns its hardware rate and slice size.
            // Renegotiating them during setup can invalidate the running graph.
            if !voice {
                try? session.setPreferredSampleRate(48_000)
                try? session.setPreferredIOBufferDuration(0.010)
            }
            try session.setActive(true)
            let next = AVAudioEngine()
            var receiver: MicInput?
            if let send {
                guard session.isInputAvailable else { throw Setup.noInput }
                let input = next.inputNode
                if voice {
                    try input.setVoiceProcessingEnabled(true)
                    guard input.isVoiceProcessingEnabled else { throw Setup.unavailable }
                    input.isVoiceProcessingBypassed = false
                }
                let format = input.outputFormat(forBus: 0)
                guard format.sampleRate > 0, format.channelCount > 0 else { throw Setup.noInput }
                inputFormat = format
                if path.tap {
                    // Some routes start the engine but deliver nothing to a sink.
                    // Keep the same voice-processing unit and change only the reader.
                    guard let frames = MicFrames(format: format, send: send) else { throw Setup.noInput }
                    input.installTap(onBus: 0, bufferSize: 480, format: nil) { buffer, _ in
                        _ = frames.take(buffer)
                    }
                } else {
                    guard let pipe = MicInput(format: format, send: send) else { throw Setup.noInput }
                    let sink = AVAudioSinkNode { _, count, list in
                        pipe.receive(count, list)
                        return noErr
                    }
                    next.attach(sink)
                    next.connect(input, to: sink, format: format)
                    receiver = pipe
                }
            }
            let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
            let source = AVAudioSourceNode(format: format) { silence, _, count, list in
                let buffers = UnsafeMutableAudioBufferListPointer(list)
                // Never acquire the session lock in the hardware callback.
                if let pcm = speaker.withLockIfAvailable({ $0 }) ?? nil {
                    pcm.render(frames: Int(count), buffers: buffers, nowUs: ControlChannel.clientNowUs())
                    silence.pointee = false
                } else {
                    for buffer in buffers {
                        if let dst = buffer.mData { memset(dst, 0, Int(buffer.mDataByteSize)) }
                    }
                    silence.pointee = true
                }
                return noErr
            }
            next.attach(source)
            next.connect(source, to: next.mainMixerNode, format: format)
            next.prepare()
            do {
                try next.start()
            } catch {
                next.stop()
                if path.tap { next.inputNode.removeTap(onBus: 0) }
                receiver?.cancel()
                throw error
            }
            engine = next
            capture = receiver
            tapped = path.tap
            recording = send != nil
        }

        mutating func restore() {
            if player != nil {
                do { try open(); return } catch { close() }
            }
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    private enum Setup: Error { case noInput, unavailable }
    private static let state = OSAllocatedUnfairLock(initialState: Graph())
    private static let speaker = OSAllocatedUnfairLock(initialState: Optional<AudioPCMBuffer>.none)

    static func play(_ pcm: AudioPCMBuffer, owner: UUID) throws {
        try state.withLock { graph in
            if graph.engine == nil {
                do { try graph.open() } catch {
                    graph.restore()
                    throw error
                }
            }
            speaker.withLock { $0 = pcm }
            graph.player = owner
        }
    }

    static func stopPlayback(owner: UUID, deactivate: Bool) {
        state.withLock { graph in
            guard graph.player == owner else { return }
            speaker.withLock { $0 = nil }
            graph.player = nil
            guard !graph.recording else { return }
            graph.close()
            if deactivate { graph.restore() }
        }
    }

    static func record(path: MicPath, replacing: Bool, send: @escaping (Data) -> Void) throws -> MicPath {
        try state.withLock { graph in
            guard graph.recording == replacing else { throw Setup.unavailable }
            // Keep playback ownership while rebuilding. Going through playback-only
            // here would trigger another session category change mid-recovery.
            graph.close()
            var candidate = path
            while true {
                do {
                    try graph.open(path: candidate, send: send)
                    return candidate
                } catch {
                    graph.close()
                    guard let fallback = candidate.fallback else {
                        graph.restore()
                        throw error
                    }
                    candidate = fallback
                }
            }
        }
    }

    static var running: Bool {
        state.withLock { $0.recording && $0.engine?.isRunning == true }
    }

    /// After an I/O configuration change, restart the existing unit once the
    /// route has settled. Recreating the unit here can retrigger the same change.
    static func restart() -> Bool {
        state.withLock { graph in
            guard graph.recording, let engine = graph.engine else { return false }
            if engine.isRunning { return true }
            guard AVAudioSession.sharedInstance().isInputAvailable,
                  engine.inputNode.outputFormat(forBus: 0) == graph.inputFormat else { return false }
            do {
                engine.prepare()
                try engine.start()
                return engine.isRunning
            } catch { return false }
        }
    }

    static func stopRecording() {
        state.withLock { graph in
            guard graph.recording else { return }
            graph.close()
            graph.restore()
        }
    }
}

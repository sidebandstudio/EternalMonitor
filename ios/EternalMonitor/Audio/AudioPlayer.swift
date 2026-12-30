@preconcurrency import AVFoundation
import Foundation
import os

struct AudioStats: Equatable {
    var packets: UInt64 = 0
    var decoded: UInt64 = 0
    var lost: UInt64 = 0
    var bufferMs = 0
    var targetMs = 60
    var playing = false
    /// It can't play: its output failed, or a call has it. Not a gap in the
    /// stream. True until the output runs again.
    var blocked = false
    var rms = 0.0
    var tone1kDB = -120.0
    var error: String?
}

final class AudioPlayer {
    private struct Incoming {
        var packets: [ReceivedAudio] = []
        var enabled = true
        var stopped = false
    }
    private let incoming = OSAllocatedUnfairLock(initialState: Incoming())
    private let measurements = OSAllocatedUnfairLock(initialState: AudioStats())
    private let queue = DispatchQueue(label: "eternal.audio", qos: .userInteractive)
    private let queueKey = DispatchSpecificKey<Bool>()
    // All players use one audio session. Queue an old player's teardown
    // before its replacement opens, without waiting for the audio service
    // on the thread that disconnects (often the main thread).
    private static let outputQueue = DispatchQueue(label: "eternal.audio.output", qos: .userInteractive)
    private let pcm = AudioPCMBuffer(meterEnabled: E2E.enabled)
    private var timeline: AudioTimeline?
    private let output: AudioOutputDevice
    private var outputRunning = false
    private var outputRequested = false
    private var outputGeneration: UInt64 = 0
    private var timer: DispatchSourceTimer?
    private var observers: [NSObjectProtocol] = []
    private var failed = false
    private var interrupted = false
    private var blocked = false { didSet { measurements.withLock { $0.blocked = blocked } } }
    private var lastPacketUs: UInt64 = 0
    private var lastLogUs: UInt64 = 0
    private var previousPackets: UInt64 = 0
    private var previousDecoded: UInt64 = 0
    private var previousLost: UInt64 = 0
    var onError: ((String) -> Void)?

    init(output: AudioOutputDevice = AudioOutput()) {
        self.output = output
        queue.setSpecific(key: queueKey, value: true)
        let timer = DispatchSource.makeTimerSource(flags: .strict, queue: queue)
        timer.schedule(deadline: .now(), repeating: .milliseconds(5), leeway: .milliseconds(1))
        timer.setEventHandler { [weak self] in self?.process() }
        self.timer = timer
        timer.resume()
        let center = NotificationCenter.default
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification,
            object: AVAudioSession.sharedInstance(), queue: nil) { [weak self] notice in
            let began = (notice.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt)
                == AVAudioSession.InterruptionType.began.rawValue
            self?.queue.async { [weak self] in
                guard let self else { return }
                self.interrupted = began
                if began { self.blocked = true }
                self.closeOutput(deactivate: false)
                self.retireTimeline()
            }
        })
        let rebuild: (Notification) -> Void = { [weak self] _ in
            self?.queue.async { [weak self] in
                // Rebuild the output on the next packet after headphones,
                // speakers or the hardware sample rate changes.
                self?.closeOutput(deactivate: false)
            }
        }
        observers.append(center.addObserver(forName: AVAudioSession.routeChangeNotification,
            object: AVAudioSession.sharedInstance(), queue: nil, using: rebuild))
        // A media services reset and an engine configuration change both stop
        // the engine for good; without a rebuild the PC stays silent until
        // the next connection. Either may also be what made a start fail, so
        // each clears the failure and lets the next packet try once more. A
        // start that fails again latches until the next such notification.
        let restart: (Notification) -> Void = { [weak self] _ in
            self?.queue.async { [weak self] in
                guard let self else { return }
                self.closeOutput(deactivate: false)
                if self.failed {
                    self.failed = false
                    self.measurements.withLock { $0.error = nil }
                }
            }
        }
        observers.append(center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification,
            object: AVAudioSession.sharedInstance(), queue: nil, using: restart))
        observers.append(center.addObserver(forName: .AVAudioEngineConfigurationChange,
            object: nil, queue: nil, using: restart))
        observers.append(center.addObserver(forName: DuplexSession.playbackInterrupted,
            object: pcm, queue: nil, using: restart))
    }

    deinit {
        timer?.cancel()
        for observer in observers { NotificationCenter.default.removeObserver(observer) }
        if !incoming.withLock({ $0.stopped }) {
            pcm.reset()
            Self.outputQueue.async { [output] in output.stop(deactivate: true) }
        }
    }

    var stats: AudioStats { measurements.withLock { $0 } }

    func receive(header: AudioHeader, opus: Data) {
        let now = ControlChannel.clientNowUs()
        incoming.withLock { s in
            guard s.enabled, !s.stopped else { return }
            if s.packets.count == 8 { s.packets.removeFirst() }
            s.packets.append(ReceivedAudio(header: header, opus: opus, receivedUs: now))
        }
    }

    func setEnabled(_ enabled: Bool) {
        incoming.withLock { $0.enabled = enabled; $0.packets.removeAll(keepingCapacity: true) }
        queue.async { [weak self] in
            guard let self else { return }
            self.closeOutput(deactivate: true)
            self.retireTimeline()
            self.failed = false
            // A call keeps it, whatever is switched here meanwhile.
            self.blocked = self.interrupted
            self.measurements.withLock {
                $0.playing = false; $0.bufferMs = 0; $0.error = nil
            }
        }
    }

    func stop() {
        incoming.withLock { $0.stopped = true; $0.packets.removeAll() }
        let cleanup = {
            self.timer?.cancel(); self.timer = nil
            self.closeOutput(deactivate: true)
            self.timeline = nil
            self.measurements.withLock { $0 = AudioStats() }
        }
        // Drain only the packet queue, so it has submitted its last stop
        // before a USB takeover can start the next player.
        if DispatchQueue.getSpecific(key: queueKey) == true { cleanup() }
        else { queue.sync(execute: cleanup) }
    }

    private func process() {
        let packets = incoming.withLock { s -> [ReceivedAudio] in
            guard s.enabled, !s.stopped else { return [] }
            let batch = s.packets
            s.packets.removeAll(keepingCapacity: true)
            return batch
        }
        guard !failed, !interrupted else { return }
        let now = ControlChannel.clientNowUs()
        do {
            if !packets.isEmpty {
                if timeline == nil { timeline = try AudioTimeline(pcm: pcm) }
                for packet in packets { try timeline?.receive(packet) }
                lastPacketUs = packets.last?.receivedUs ?? now
            }
            guard let timeline else { return }
            try timeline.drain(nowUs: now)
            if !packets.isEmpty, !outputRequested { openOutput() }
            let buffer = pcm.snapshot
            let stats = AudioStats(packets: previousPackets + timeline.packets,
                decoded: previousDecoded + timeline.decoded,
                lost: previousLost + timeline.lost, bufferMs: buffer.bufferMs + timeline.pendingCount * 20,
                targetMs: buffer.targetMs,
                playing: outputRunning && now >= lastPacketUs && now - lastPacketUs < 500_000, blocked: blocked,
                rms: buffer.rms, tone1kDB: buffer.tone1kDB)
            measurements.withLock { $0 = stats }
            if E2E.enabled, now - lastLogUs >= 1_000_000 {
                lastLogUs = now
                E2E.audio(stats, timeline: timeline)
            }
        } catch {
            fail(error)
        }
    }

    private func openOutput() {
        outputRequested = true
        let generation = outputGeneration
        let queue = self.queue
        Self.outputQueue.async { [weak self, output, pcm] in
            let result = Result { try output.start(pcm: pcm) }
            queue.async { [weak self] in
                guard let self, self.outputGeneration == generation else { return }
                switch result {
                case .success:
                    self.outputRunning = true
                    self.blocked = false
                case .failure(let error): self.fail(error)
                }
            }
        }
    }

    private func fail(_ error: Error) {
        failed = true
        blocked = true
        closeOutput(deactivate: true)
        let message = "PC audio stopped: \(error.localizedDescription)"
        measurements.withLock { $0.playing = false; $0.error = "Audio unavailable. Reconnect to retry." }
        onError?(message)
    }

    private func retireTimeline() {
        if let timeline {
            previousPackets += timeline.packets
            previousDecoded += timeline.decoded
            previousLost += timeline.lost
        }
        timeline = nil
    }

    private func closeOutput(deactivate: Bool) {
        outputGeneration &+= 1
        outputRequested = false
        outputRunning = false
        pcm.reset()
        Self.outputQueue.async { [output] in output.stop(deactivate: deactivate) }
    }
}

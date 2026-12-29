@preconcurrency import AVFoundation
import Foundation
import os
import UIKit

/// iPadOS has one audio session for the whole process. Neither engine should
/// deactivate it while the other is running.
enum DuplexSession {
    private struct State {
        var playing = false
        var recording = false
    }
    private static let state = OSAllocatedUnfairLock(initialState: State())

    static func begin(recording: Bool) throws {
        try state.withLock { s in
            let session = AVAudioSession.sharedInstance()
            // Playback can be rebuilt in response to our own category change.
            // Don't renegotiate the hardware format while a tap is running.
            if !recording && s.recording {
                s.playing = true
                return
            }
            var committed = false
            defer {
                // Switching categories can succeed even if activation then fails.
                if !committed {
                    if s.playing {
                        try? session.setCategory(.playback, mode: .default)
                    } else if !s.recording {
                        try? session.setActive(false, options: .notifyOthersOnDeactivation)
                    }
                }
            }
            if recording || s.recording {
                if session.category != .playAndRecord {
                    try session.setCategory(.playAndRecord, mode: .default, options: [.defaultToSpeaker])
                }
            } else {
                try session.setCategory(.playback, mode: .default)
            }
            if !s.recording {
                try session.setPreferredSampleRate(48_000)
                try session.setPreferredIOBufferDuration(0.01)
            }
            try session.setActive(true)
            if recording { s.recording = true } else { s.playing = true }
            committed = true
        }
    }

    static func end(recording: Bool, deactivate: Bool = true) {
        state.withLock { s in
            if recording { s.recording = false } else { s.playing = false }
            let session = AVAudioSession.sharedInstance()
            if recording && s.playing {
                try? session.setCategory(.playback, mode: .default)
            } else if !s.recording && !s.playing && deactivate {
                try? session.setActive(false, options: .notifyOthersOnDeactivation)
            }
        }
    }
}

/// A private display session owns one counter, including across a local mute.
/// The audio thread only enqueues a record while its own generation is live.
final class DisplayMic: @unchecked Sendable {
    static let capability: UInt8 = 0x66
    static let pcm: UInt8 = 0x67
    static let ended: UInt8 = 0x68
    static let lease: TimeInterval = 3
    private struct State {
        var generation: UUID?
        var next: UInt32 = 0
        var expires: TimeInterval = 0
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let enqueue: CameraFeed.Send
    init(send: @escaping CameraFeed.Send) { enqueue = send }

    static func availability(_ body: Data) -> Bool? {
        guard body.count == 2, body.first == 1, let value = body.last, value <= 1 else { return nil }
        return value == 1
    }

    static func payload(_ packet: Data, sequence: UInt32) -> Data {
        var body = withUnsafeBytes(of: sequence.littleEndian) { Data($0) }
        body.append(packet)
        return body
    }

    func refresh(until date: TimeInterval) { state.withLock { $0.expires = date } }
    func start(_ generation: UUID) { state.withLock { $0.generation = generation } }
    func stop() {
        state.withLock { s in
            guard s.generation != nil else { return }
            s.generation = nil
            enqueue(Self.ended, Data([1]))
        }
    }
    func send(_ packet: Data, generation: UUID, now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        guard packet.count == 882 else { return }
        state.withLock { s in
            guard s.generation == generation, now < s.expires else { return }
            let body = Self.payload(packet, sequence: s.next)
            s.next &+= 1
            enqueue(Self.pcm, body)
        }
    }
}

@MainActor
final class MicCapture: ObservableObject {
    enum Phase { case off, permission, live }
    @Published private(set) var phase: Phase = .off
    @Published var error: String?
    private var engine: AVAudioEngine?
    private var tapped = false
    private var generation = UUID()
    private var timeout: Task<Void, Never>?
    private var leaseTimer: Task<Void, Never>?
    private var expires: TimeInterval = 0
    private var display: DisplayMic?
    private var hostKey: String?
    private var suppressed = false
    private let defaults: UserDefaults
    private let active: @MainActor () -> Bool
    private let permission: @MainActor () async -> Bool
    private static let preference = "mic.autoStart.privateHosts.v1"
    @Published private(set) var automatic = false
    @Published private(set) var available = false
    @Published private(set) var computer = ""
    private var now: TimeInterval { ProcessInfo.processInfo.systemUptime }

    init(defaults: UserDefaults = .standard,
         active: @escaping @MainActor () -> Bool = { UIApplication.shared.applicationState == .active },
         permission: @escaping @MainActor () async -> Bool = { await AVAudioApplication.requestRecordPermission() }) {
        self.defaults = defaults
        self.active = active
        self.permission = permission
    }

    func connect(host: Data, name: String, send: @escaping CameraFeed.Send) {
        guard PairingStore.privateHost(host) != nil else { disconnect(); return }
        let key = host.base64EncodedString()
        guard hostKey != key else { return }
        disconnect()
        hostKey = key
        computer = name
        display = DisplayMic(send: send)
        automatic = defaults.stringArray(forKey: Self.preference)?.contains(key) == true
        suppressed = false
    }

    func disconnect() {
        stop()
        invalidate()
        display = nil
        hostKey = nil
        computer = ""
        automatic = false
    }

    func forgetHosts(_ hosts: [Data]? = nil) {
        let keys = hosts?.map { $0.base64EncodedString() }
        if let hostKey, keys?.contains(hostKey) ?? true { setAutomatic(false) }
        if let keys {
            let saved = defaults.stringArray(forKey: Self.preference) ?? []
            defaults.set(saved.filter { !keys.contains($0) }, forKey: Self.preference)
        } else { defaults.removeObject(forKey: Self.preference) }
    }

    func setAutomatic(_ on: Bool) {
        guard let hostKey, !on || (available && now < expires) else { return }
        var keys = Set(defaults.stringArray(forKey: Self.preference) ?? [])
        if on { keys.insert(hostKey) } else { keys.remove(hostKey) }
        defaults.set(Array(keys), forKey: Self.preference)
        automatic = on
        if on { startDisplay() }
        else { stop() }
    }

    func invalidate() {
        leaseTimer?.cancel()
        leaseTimer = nil
        expires = 0
        display?.refresh(until: 0)
        available = false
        if phase != .off { stop() }
    }

    func hear(_ body: Data, received: TimeInterval) {
        guard let display, let enabled = DisplayMic.availability(body) else { return }
        guard enabled, received + DisplayMic.lease > now else { invalidate(); return }
        expires = received + DisplayMic.lease
        display.refresh(until: expires)
        if !available { available = true }
        leaseTimer?.cancel()
        let remaining = max(0, expires - now)
        leaseTimer = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(remaining)) } catch { return }
            guard !Task.isCancelled else { return }
            self?.invalidate()
        }
        if automatic && !suppressed && phase == .off { startDisplay() }
    }

    func startDisplay() {
        guard phase == .off, display != nil, available, now < expires,
              active() else { return }
        suppressed = true
        error = nil
        phase = .permission
        let current = generation
        Task { [weak self, permission] in
            guard self?.generation == current else { return }
            let allowed = await permission()
            // The system sheet's answer can precede the scene becoming active.
            // Never carry a late answer through a stop or a return from background.
            if allowed {
                for _ in 0..<20 {
                    guard self?.generation == current else { return }
                    guard UIApplication.shared.applicationState == .inactive else { break }
                    try? await Task.sleep(for: .milliseconds(50))
                }
            }
            self?.permissionResult(allowed, generation: current)
        }
    }

    private func permissionResult(_ allowed: Bool, generation current: UUID) {
        guard current == generation, phase == .permission else { return }
        guard allowed else { stop("Allow microphone access in Settings."); return }
        guard UIApplication.shared.applicationState != .background else { stop(); return }
        guard available, now < expires else { stop(); return }
        beginAudio(current)
    }

    private func beginAudio(_ current: UUID) {
        guard generation == current, phase == .permission else { return }
        guard active(), let display, now < expires else { stop(); return }
        display.start(current)
        do {
            try DuplexSession.begin(recording: true)
            let engine = AVAudioEngine()
            self.engine = engine
            guard AVAudioSession.sharedInstance().isInputAvailable else {
                stop("No audio input is available."); return
            }
            let input = engine.inputNode
            let format = input.outputFormat(forBus: 0)
            // A route change can leave an engine reporting isRunning with no
            // input callbacks. Check packet progress even with a silent mic.
            let progress = OSAllocatedUnfairLock(initialState: DispatchTime.now())
            guard let frames = MicFrames(format: format, send: { [weak display] packet in
                progress.withLock { $0 = .now() }
                display?.send(packet, generation: current)
            }) else {
                stop("No audio input is available."); return
            }
            input.installTap(onBus: 0, bufferSize: 480, format: format) { [weak self] buffer, _ in
                if !frames.take(buffer) {
                    Task { @MainActor in
                        if self?.generation == current { self?.stop("The audio input changed. Start the microphone again.") }
                    }
                }
            }
            tapped = true
            try engine.start()
            phase = .live
            timeout = Task { [weak self] in
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(1))
                    guard !Task.isCancelled, let self, self.generation == current else { return }
                    let stale = progress.withLock { $0 + .seconds(2) < DispatchTime.now() }
                    if self.engine?.isRunning != true || stale { self.stop("Microphone capture was interrupted."); return }
                }
            }
        } catch { stop("Could not start the microphone. Check your audio input.") }
    }

    func stop(_ message: String? = nil) {
        suppressed = true
        display?.stop()
        generation = UUID()
        timeout?.cancel()
        timeout = nil
        if let engine {
            engine.stop()
            if tapped { engine.inputNode.removeTap(onBus: 0); tapped = false }
            self.engine = nil
            DuplexSession.end(recording: true)
        }
        phase = .off
        error = message
    }
}

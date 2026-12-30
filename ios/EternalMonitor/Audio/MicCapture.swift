@preconcurrency import AVFoundation
import Foundation
import os
import UIKit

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

/// Peak envelope in dBFS. No PCM is retained. Decay follows wall time even
/// when the UI skips a refresh, without slowing down the attack.
struct MicLevel: Equatable {
    static let floor = -60.0
    private(set) var db = floor

    mutating func update(peak: UInt16, elapsed: TimeInterval) {
        let input = peak == 0 ? Self.floor : 20 * log10(Double(peak) / 32768)
        db = min(0, max(Self.floor, input, db - 60 * max(0, elapsed)))
    }
}

/// A retired capture must not forward a late buffer into its replacement.
private final class MicPackets: @unchecked Sendable {
    private struct State {
        var closed = false
        var last: TimeInterval?
        var peak: UInt16 = 0
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    var last: TimeInterval? { state.withLock { $0.last } }
    func close() { state.withLock { $0.closed = true } }

    func takePeak(at time: TimeInterval) -> UInt16 {
        state.withLock { s in
            defer { s.peak = 0 }
            guard !s.closed, let last = s.last, time - last < 0.25 else { return 0 }
            return s.peak
        }
    }

    func accept(_ packet: Data, route: (Data) -> Void) {
        guard packet.count == 882 else { return }
        // The resampler's serial worker, never the hardware input callback.
        let peak = packet.withUnsafeBytes { bytes -> UInt16 in
            var maximum: UInt16 = 0
            for offset in stride(from: 0, to: bytes.count, by: 2) {
                let sample = bytes.loadUnaligned(fromByteOffset: offset, as: Int16.self)
                maximum = max(maximum, Int16(littleEndian: sample).magnitude)
            }
            return maximum
        }
        state.withLockUnchecked { s in
            guard !s.closed else { return }
            s.last = ProcessInfo.processInfo.systemUptime
            s.peak = max(s.peak, peak)
            route(packet)
        }
    }
}

@MainActor
final class MicCapture: ObservableObject {
    enum Phase { case off, permission, live }
    @Published private(set) var phase: Phase = .off
    @Published var error: String?
    private static let enhancementKey = "mic.voiceEnhancement.v1"
    @Published private(set) var enhancement: Bool
    @Published private(set) var enhanced = false
    @Published private(set) var preparing = false
    private let driver: MicDriver
    private var path: MicPath = .raw
    private var packets: MicPackets?

    func takeInputPeak() -> UInt16 {
        packets?.takePeak(at: now) ?? 0
    }

    private var started: TimeInterval = 0
    private var rebuilt = false
    private var resumed = false

    func setEnhancement(_ enabled: Bool) {
        guard phase == .off else { return }
        enhancement = enabled
        defaults.set(enabled, forKey: Self.enhancementKey)
    }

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

    init(defaults: UserDefaults = .standard, driver: MicDriver = .system,
         active: @escaping @MainActor () -> Bool = { UIApplication.shared.applicationState == .active },
         permission: @escaping @MainActor () async -> Bool = { await AVAudioApplication.requestRecordPermission() }) {
        enhancement = defaults.object(forKey: Self.enhancementKey) as? Bool ?? true
        self.driver = driver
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
        guard available, now < expires, active() else { stop(); return }
        rebuilt = false
        resumed = false
        guard startInput(enhancement ? .voice : .raw) else { return }
        timeout = Task { [weak self] in
            while !Task.isCancelled {
                do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
                guard !Task.isCancelled, let self, self.generation == current else { return }
                self.checkInput(at: self.now)
            }
        }
    }

    private func startInput(_ requested: MicPath) -> Bool {
        let replacing = phase == .live
        guard active(), phase == .permission || replacing else { stop(); return false }
        guard let display, available, now < expires else { stop(); return false }
        let token = UUID()
        display.start(token)
        let route: (Data) -> Void = { [weak display] in display?.send($0, generation: token) }
        packets?.close()
        let current = MicPackets()
        packets = current
        preparing = true
        do {
            path = try driver.record(requested, replacing) { packet in
                current.accept(packet, route: route)
            }
            enhanced = path.enhanced
            started = now
            phase = .live
            return true
        } catch {
            stop("Could not start the microphone. Check your audio input.")
            return false
        }
    }

    func checkInput(at time: TimeInterval) {
        guard phase == .live, let packets else { return }
        guard active(), available, now < expires else { stop(); return }
        let last = packets.last
        if preparing && last != nil {
            preparing = false
        }
        // A hardware reconfiguration can briefly report a stopped engine
        // while valid audio is still arriving. Silence is a valid PCM packet.
        let gap = time - max(started, last ?? started)
        guard gap >= 0.5 else { return }
        let running = driver.running()
        guard !running || gap >= 2 else { return }
        if !running && !resumed {
            resumed = true
            if driver.restart() {
                started = now
                return
            }
        }
        if !running && !rebuilt {
            rebuilt = true
            _ = startInput(path)
        } else if let fallback = path.fallback {
            resumed = false
            _ = startInput(fallback)
        } else {
            stop("No microphone audio arrived. Check the input and start sharing again.")
        }
    }

    func stop(_ message: String? = nil) {
        suppressed = true
        packets?.close()
        packets = nil
        display?.stop()
        generation = UUID()
        timeout?.cancel()
        timeout = nil
        if phase == .live {
            driver.stop()
        }
        preparing = false
        enhanced = false
        phase = .off
        error = message
    }
}

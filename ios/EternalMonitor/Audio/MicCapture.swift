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
    /// Says that this app can send a microphone. Older PCs drop it.
    static let capable: UInt8 = 0x69
    static let offerVersion: UInt8 = 2
    static let withdrawn = Data([offerVersion, 0, 0, 0, 0, 0])
    static let lease: TimeInterval = 3
    private struct State {
        var generation: UUID?
        var next: UInt32 = 0
        var expires: TimeInterval = 0
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let enqueue: CameraFeed.Send
    init(send: @escaping CameraFeed.Send) { enqueue = send }

    static func availability(_ body: Data) -> (enabled: Bool, stops: UInt32)? {
        guard body.count == 6, body.first == offerVersion else { return nil }
        let enabled = body[body.startIndex + 1]
        guard enabled <= 1 else { return nil }
        let stops = body.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 2, as: UInt32.self) }
        return (enabled == 1, UInt32(littleEndian: stops))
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

/// The packets of one opening of the input. A retired one must not forward a
/// late buffer into its replacement.
private final class MicPackets: @unchecked Sendable {
    private struct State {
        var closed = false
        var last: TimeInterval?
        var level = MicLevel()
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    var last: TimeInterval? { state.withLock { $0.last } }
    func close() { state.withLock { $0.closed = true } }

    /// Reading takes nothing away: several views can show it.
    func level(at time: TimeInterval) -> MicLevel {
        state.withLock { s in
            guard !s.closed, let last = s.last else { return MicLevel() }
            var level = s.level
            level.update(peak: 0, elapsed: time - last)
            return level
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
        let now = ProcessInfo.processInfo.systemUptime
        state.withLockUnchecked { s in
            guard !s.closed else { return }
            s.level.update(peak: peak, elapsed: now - (s.last ?? now))
            s.last = now
            route(packet)
        }
    }
}

@MainActor
final class MicCapture: ObservableObject {
    enum Phase { case off, permission, live }
    /// A choice made in a dialog for one offer never authorizes a later offer.
    struct Offer: Equatable, Identifiable {
        let id: UUID
        let computer: String
    }

    @Published private(set) var phase: Phase = .off
    @Published private(set) var automatic = false
    @Published private(set) var available = false
    @Published private(set) var offer: Offer?
    @Published var error: String?
    /// The person's choice, and whether the input that runs has it. Not every
    /// input can.
    @Published private(set) var enhancement: Bool
    @Published private(set) var enhanced = false
    /// The input is open and no audio has come from it yet.
    @Published private(set) var preparing = false

    private var generation = UUID()
    private var leaseTimer: Task<Void, Never>?
    private let driver: MicDriver
    private var packets: MicPackets?
    private var watch: Task<Void, Never>?
    private var path: MicPath = .raw
    private var started: TimeInterval = 0
    /// What was tried already for an input that stopped.
    private var resumed = false
    private var rebuilt = false
    private var expires: TimeInterval = 0
    private var display: DisplayMic?
    private var hostKey: String?
    private var connection: UUID?
    private var computer = ""
    /// A transport change (including a cable taking over) must respect Stop.
    private var pausedHost: String?
    /// A Stop can miss the old transport entirely. Remember the last
    /// count across an internal handover, never across a user disconnect.
    private var lastPCStop: (host: String, count: UInt32)?
    private let defaults: UserDefaults
    private let active: @MainActor () -> Bool
    private let permission: @MainActor () async -> Bool
    private static let preference = "mic.autoStart.privateHosts.v1"
    private static let enhancementKey = "mic.voiceEnhancement.v1"
    private let uptime: @MainActor () -> TimeInterval
    private var now: TimeInterval { uptime() }

    init(defaults: UserDefaults = .standard, driver: MicDriver = .system,
         active: @escaping @MainActor () -> Bool = { UIApplication.shared.applicationState == .active },
         permission: @escaping @MainActor () async -> Bool = { await AVAudioApplication.requestRecordPermission() },
         uptime: @escaping @MainActor () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        enhancement = defaults.object(forKey: Self.enhancementKey) as? Bool ?? true
        self.driver = driver
        self.uptime = uptime
        self.defaults = defaults
        self.active = active
        self.permission = permission
    }

    var level: MicLevel { packets?.level(at: ProcessInfo.processInfo.systemUptime) ?? MicLevel() }

    func setEnhancement(_ enabled: Bool) {
        guard phase == .off else { return }
        enhancement = enabled
        defaults.set(enabled, forKey: Self.enhancementKey)
    }

    func connect(host: Data, name: String, session: UUID = UUID(), send: @escaping CameraFeed.Send) {
        guard PairingStore.privateHost(host) != nil else { disconnect(); return }
        let key = host.base64EncodedString()
        guard connection != session || hostKey != key else { return }
        disconnect(reconnecting: true)
        if key != pausedHost { pausedHost = nil }
        if key != lastPCStop?.host { lastPCStop = nil }
        hostKey = key
        computer = name
        connection = session
        display = DisplayMic(send: send)
        automatic = defaults.stringArray(forKey: Self.preference)?.contains(key) == true
        refreshOffer()
    }

    func disconnect(reconnecting: Bool = false) {
        // A live automatic share can follow a transport handover, but an
        // unanswered permission sheet and a share that was stopped cannot.
        // Opening the hardware after permission is different from waiting
        // for consent. Only an existing grant can follow a handover then.
        let awaitingPermission = phase == .permission && !preparing
        let keepPause = reconnecting && (awaitingPermission || pausedHost != nil)
        invalidate()
        if !keepPause { pausedHost = nil }
        if !reconnecting { lastPCStop = nil }
        display = nil
        connection = nil
        hostKey = nil
        computer = ""
        automatic = false
        offer = nil
        error = nil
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
        if on { startDisplay(remember: true) }
        else { remember(false); stop() }
    }

    private func remember(_ enabled: Bool) {
        guard let hostKey else { return }
        var keys = Set(defaults.stringArray(forKey: Self.preference) ?? [])
        if enabled { keys.insert(hostKey) } else { keys.remove(hostKey) }
        defaults.set(Array(keys), forKey: Self.preference)
        automatic = enabled
        refreshOffer()
    }

    private func refreshOffer() {
        offer = available || automatic ? Offer(id: UUID(), computer: computer) : nil
    }

    func invalidate() {
        leaseTimer?.cancel()
        leaseTimer = nil
        expires = 0
        display?.refresh(until: 0)
        if available { available = false; refreshOffer() }
        if phase != .off { stop() }
    }

    func hear(_ body: Data, received: TimeInterval) {
        guard let display, let hostKey, let status = DisplayMic.availability(body) else { return }
        if let previous = lastPCStop, previous.host == hostKey, previous.count != status.stops {
            // The new session may already be ready for a manual start.
            // Cancel pending consent and never use a saved grant for it.
            invalidate()
            pausedHost = hostKey
        }
        lastPCStop = (hostKey, status.stops)
        // A blocked main actor can receive a fresh offer before its previous
        // timer runs. A lapse still ends capture and cancels pending consent.
        if available && now >= expires { invalidate() }
        guard status.enabled, received + DisplayMic.lease > now else { invalidate(); return }
        expires = received + DisplayMic.lease
        display.refresh(until: expires)
        if !available { available = true; refreshOffer() }
        leaseTimer?.cancel()
        let deadline = expires
        leaseTimer = Task { [weak self] in
            guard let now = self?.now else { return }
            let remaining = max(0, deadline - now)
            do { try await Task.sleep(for: .seconds(remaining)) } catch { return }
            guard !Task.isCancelled, self?.expires == deadline else { return }
            self?.invalidate()
        }
        if automatic && pausedHost != hostKey && phase == .off { startDisplay() }
    }

    func startDisplay(remember: Bool = false) {
        guard phase == .off, display != nil, available, now < expires, active() else { return }
        error = nil
        phase = .permission
        let current = generation
        Task { [weak self, permission] in
            guard self?.generation == current else { return }
            let allowed = await permission()
            // The sheet can answer shortly before the app becomes active.
            if allowed {
                for _ in 0..<20 {
                    guard self?.generation == current else { return }
                    guard self?.active() == false, UIApplication.shared.applicationState == .inactive else { break }
                    try? await Task.sleep(for: .milliseconds(50))
                }
            }
            await self?.permissionResult(allowed, generation: current, remember: remember)
        }
    }

    private func permissionResult(_ allowed: Bool, generation current: UUID, remember requested: Bool) async {
        guard current == generation, phase == .permission else { return }
        guard allowed else {
            if automatic { remember(false) }
            stop(L("Allow microphone access in Settings."))
            return
        }
        resumed = false
        rebuilt = false
        guard await startInput(enhancement ? .voice : .raw) else { return }
        pausedHost = nil
        if requested { remember(true) }
        watch = Task { [weak self] in
            while !Task.isCancelled {
                do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
                guard !Task.isCancelled, let self, self.generation == current else { return }
                await self.checkInput(at: self.now)
            }
        }
    }

    /// Opens the input, or replaces the one that runs. It ends in `live` or
    /// `off`, never with an input that nobody asked for.
    private func startInput(_ requested: MicPath) async -> Bool {
        guard let display, available, now < expires, active() else { stop(); return false }
        packets?.close()
        let token = UUID(), current = MicPackets()
        packets = current
        preparing = true
        do {
            let opened = try await driver.record(requested) { [weak display] packet in
                current.accept(packet) { display?.send($0, generation: token) }
            }
            // Stop and a new share may both have happened during the open.
            guard packets === current else { return false }
            path = opened
        } catch {
            guard packets === current else { return false }
            if case MicDriver.Failure.noInput = error {
                stop(L("No audio input is available."))
            } else {
                stop(L("Could not start the microphone. Check your audio input."))
            }
            return false
        }
        // Opening the audio device can take longer than the receiver lease.
        guard available, now < expires, active() else { stop(); return false }
        display.start(token)
        enhanced = path.enhanced
        started = now
        phase = .live
        return true
    }

    /// An engine can report that it runs after its route has stopped
    /// delivering, so this looks for packets. Silence is one too. It resumes
    /// each way to read once, rebuilds one, falls back, and then ends sharing.
    func checkInput(at time: TimeInterval) async {
        guard phase == .live, let packets else { return }
        guard available, now < expires, active() else { stop(); return }
        let last = packets.last
        if preparing, last != nil { preparing = false }
        // A change of configuration can stop the engine for a moment while
        // audio still arrives.
        let gap = time - max(started, last ?? started)
        if gap < 0.5 {
            // A later interruption after sustained good audio deserves its
            // own recovery attempts. A silent or flapping route stays bounded.
            if time - started >= 10 { resumed = false; rebuilt = false }
            return
        }
        let running = await driver.running()
        guard self.packets === packets else { return }
        guard available, now < expires, active() else { stop(); return }
        guard packets.last == last, !running || gap >= 2 else { return }
        if !running, !resumed {
            resumed = true
            let restarted = await driver.restart()
            guard self.packets === packets else { return }
            guard available, now < expires, active() else { stop(); return }
            if restarted || packets.last != last {
                started = now
                return
            }
        }
        if !running, !rebuilt {
            rebuilt = true
            _ = await startInput(path)
        } else if let fallback = path.fallback {
            // Another way to read may need the same nudge when it opens.
            resumed = false
            _ = await startInput(fallback)
        } else {
            stop(L("Microphone capture was interrupted."))
        }
    }

    func stop(_ message: String? = nil) {
        if let hostKey { pausedHost = hostKey }
        packets?.close()
        packets = nil
        display?.stop()
        generation = UUID()
        watch?.cancel()
        watch = nil
        if phase != .off { driver.stop() }
        preparing = false
        enhanced = false
        phase = .off
        error = message
    }
}

extension MicCapture {
    static func make() -> MicCapture {
        #if DEBUG
        if isPreview {
            return MicCapture(defaults: UserDefaults(suiteName: "em.ui.mic")!, driver: .preview(),
                              active: { true }, permission: { true })
        }
        #endif
        return MicCapture()
    }

    #if DEBUG
    private static var isPreview: Bool { ProcessInfo.processInfo.environment["EM_UI_MIC"] != nil }

    /// Exercise the real choice and Stop controls without a PC or any audio.
    func preview(live: Bool) {
        guard Self.isPreview else { return }
        forgetHosts()
        setEnhancement(true)
        connect(host: Data([3]) + Data(repeating: 1, count: 16), name: "STUDIO-PC") { _, _ in }
        hear(Data([DisplayMic.offerVersion, 1, 0, 0, 0, 0]), received: now + 3600)
        if live { startDisplay() }
    }
    #endif
}

#if DEBUG
private extension MicDriver {
    /// A steady level, without a microphone.
    static func preview() -> MicDriver {
        var speech: Task<Void, Never>?
        let packet = Data((0..<441).flatMap { _ in [UInt8(0), 0x10] })
        return MicDriver(record: { path, send in
            speech?.cancel()
            speech = Task { @MainActor in
                while !Task.isCancelled {
                    send(packet)
                    try? await Task.sleep(for: .milliseconds(20))
                }
            }
            return path
        }, running: { true }, restart: { true }, stop: { speech?.cancel() })
    }
}
#endif

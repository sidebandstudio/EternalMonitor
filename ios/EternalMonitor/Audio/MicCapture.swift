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
    /// A choice made in a dialog for one offer never authorizes a later offer.
    struct Offer: Equatable {
        let id: UUID
        let computer: String
    }

    @Published private(set) var phase: Phase = .off
    @Published private(set) var automatic = false
    @Published private(set) var available = false
    @Published private(set) var offer: Offer?
    @Published var error: String?

    private var generation = UUID()
    private var leaseTimer: Task<Void, Never>?
    private var expires: TimeInterval = 0
    private var display: DisplayMic?
    private var hostKey: String?
    private var connection: UUID?
    private var computer = ""
    /// A transport change (including a cable taking over) must respect Stop.
    private var pausedHost: String?
    private let input: MicrophoneInput
    private let defaults: UserDefaults
    private let active: @MainActor () -> Bool
    private let permission: @MainActor () async -> Bool
    private static let preference = "mic.autoStart.privateHosts.v1"
    private let uptime: @MainActor () -> TimeInterval
    private var now: TimeInterval { uptime() }

    init(defaults: UserDefaults = .standard,
         active: @escaping @MainActor () -> Bool = { UIApplication.shared.applicationState == .active },
         permission: @escaping @MainActor () async -> Bool = { await AVAudioApplication.requestRecordPermission() },
         input: MicrophoneInput? = nil,
         uptime: @escaping @MainActor () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.uptime = uptime
        self.defaults = defaults
        self.active = active
        self.permission = permission
        self.input = input ?? DeviceMicrophone()
    }

    func connect(host: Data, name: String, session: UUID = UUID(), send: @escaping CameraFeed.Send) {
        guard PairingStore.privateHost(host) != nil else { disconnect(); return }
        let key = host.base64EncodedString()
        guard connection != session || hostKey != key else { return }
        disconnect(reconnecting: true)
        if key != pausedHost { pausedHost = nil }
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
        let keepPause = reconnecting && (phase == .permission || pausedHost != nil)
        invalidate()
        if !keepPause { pausedHost = nil }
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
        guard let display, let enabled = DisplayMic.availability(body) else { return }
        // A blocked main actor can receive a fresh offer before its previous
        // timer runs. A lapse still ends capture and cancels pending consent.
        if available && now >= expires { invalidate() }
        guard enabled, received + DisplayMic.lease > now else { invalidate(); return }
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
            self?.permissionResult(allowed, generation: current, remember: remember)
        }
    }

    private func permissionResult(_ allowed: Bool, generation current: UUID, remember requested: Bool) {
        guard current == generation, phase == .permission else { return }
        guard allowed else {
            if automatic { remember(false) }
            stop(L("Allow microphone access in Settings."))
            return
        }
        guard active(), let display, available, now < expires else { stop(); return }
        do {
            try input.start(send: { [weak display] packet in
                display?.send(packet, generation: current)
            }, failed: { [weak self] message in
                guard self?.generation == current else { return }
                self?.stop(message)
            })
            // Opening the audio device can take longer than the receiver lease.
            guard generation == current, active(), now < expires else { stop(); return }
            display.start(current)
            phase = .live
            pausedHost = nil
            if requested { remember(true) }
        } catch DeviceMicrophone.Failure.noInput {
            stop(L("No audio input is available."))
        } catch {
            stop(L("Could not start the microphone. Check your audio input."))
        }
    }

    func stop(_ message: String? = nil) {
        if let hostKey { pausedHost = hostKey }
        display?.stop()
        generation = UUID()
        input.stop()
        phase = .off
        error = message
    }
}

extension MicCapture {
    static func make() -> MicCapture {
        #if DEBUG
        if ProcessInfo.processInfo.environment["EM_UI_MIC"] != nil {
            return MicCapture(defaults: UserDefaults(suiteName: "em.ui.mic")!, active: { true },
                              permission: { true }, input: PreviewMicrophone())
        }
        #endif
        return MicCapture()
    }

    #if DEBUG
    private final class PreviewMicrophone: MicrophoneInput {
        func start(send: @escaping @Sendable (Data) -> Void, failed: @escaping @MainActor @Sendable (String) -> Void) {}
        func stop() {}
    }

    /// Exercise the real choice and Stop controls without a PC or any audio.
    func preview(live: Bool) {
        guard input is PreviewMicrophone else { return }
        forgetHosts()
        connect(host: Data([3]) + Data(repeating: 1, count: 16), name: "STUDIO-PC") { _, _ in }
        hear(Data([1, 1]), received: now + 3600)
        if live { startDisplay() }
    }
    #endif
}

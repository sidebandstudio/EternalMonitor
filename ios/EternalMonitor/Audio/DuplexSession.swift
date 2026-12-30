@preconcurrency import AVFoundation
import os

/// The process owns one audio session. A playback engine can be torn down
/// while its player is still interested in the next packet, and the outgoing
/// player can finish closing after a replacement player has started.
final class DuplexSession: Sendable {
    enum Route: Equatable { case playback, duplex, inactive }
    static let shared = DuplexSession { try configureSession($0) }
    private struct State {
        var players: Set<UUID> = []
        var recording = false
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let configure: @Sendable (Route) throws -> Void

    init(configure: @escaping @Sendable (Route) throws -> Void) {
        self.configure = configure
    }

    func beginPlayback(_ player: UUID) throws {
        try state.withLock { s in
            // Starting playback must leave a live input tap alone.
            if !s.recording { try activate(.playback, playing: !s.players.isEmpty) }
            s.players.insert(player)
        }
    }

    func endPlayback(_ player: UUID, deactivate: Bool) {
        guard deactivate else { return } // Engine rebuild, still owned by the player.
        state.withLock { s in
            if s.players.remove(player) != nil, s.players.isEmpty, !s.recording {
                try? configure(.inactive)
            }
        }
    }

    func beginRecording() throws {
        try state.withLock { s in
            try activate(.duplex, playing: !s.players.isEmpty)
            s.recording = true
        }
    }

    func endRecording() {
        state.withLock { s in
            guard s.recording else { return }
            s.recording = false
            try? configure(s.players.isEmpty ? .inactive : .playback)
        }
    }

    private func activate(_ route: Route, playing: Bool) throws {
        do { try configure(route) }
        catch {
            // Changing the category may have worked even if activation failed.
            try? configure(playing ? .playback : .inactive)
            throw error
        }
    }

    private static func configureSession(_ route: Route) throws {
        let session = AVAudioSession.sharedInstance()
        switch route {
        case .inactive:
            try session.setActive(false, options: .notifyOthersOnDeactivation)
            return
        case .playback:
            if session.category != .playback { try session.setCategory(.playback, mode: .default) }
        case .duplex:
            try session.setCategory(.playAndRecord, mode: .default, options: [.defaultToSpeaker])
        }
        try session.setPreferredSampleRate(48_000)
        try session.setPreferredIOBufferDuration(0.01)
        try session.setActive(true)
    }
}

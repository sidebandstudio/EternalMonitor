import Foundation

protocol AudioOutputDevice: AnyObject {
    func start(pcm: AudioPCMBuffer) throws
    func stop(deactivate: Bool)
}

/// Session and engine operations belong to the player's output queue. They can
/// wait on the audio service, so packet decoding must not share that queue.
final class AudioOutput: AudioOutputDevice {
    private let session: DuplexSession
    private let player = UUID()

    init(session: DuplexSession = .shared) { self.session = session }

    func start(pcm: AudioPCMBuffer) throws { try session.play(pcm, player: player) }
    func stop(deactivate: Bool) { session.stopPlayback(player, deactivate: deactivate) }
}

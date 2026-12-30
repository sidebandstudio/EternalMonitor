import Foundation

/// How the microphone is read. Voice processing cancels the PC's own sound.
/// Some routes start but never deliver to a sink, so each has a tap as well.
enum MicPath {
    case voice, voiceTap, raw, rawTap

    var enhanced: Bool { self == .voice || self == .voiceTap }
    var tap: Bool { self == .voiceTap || self == .rawTap }
    var fallback: Self? {
        switch self {
        case .voice: .voiceTap
        case .voiceTap, .raw: .rawTap
        case .rawTap: nil
        }
    }
}

/// All that touches the audio hardware. Tests and the UI preview run the
/// actual consent and recovery without opening a microphone.
struct MicDriver {
    enum Failure: Error { case noInput, noVoiceProcessing }

    /// Replaces a recording that runs. Answers with the path that opened. If
    /// none does, nothing records.
    let record: (MicPath, @escaping (Data) -> Void) throws -> MicPath
    let running: () -> Bool
    let restart: () -> Bool
    let stop: () -> Void

    static let system = MicDriver(record: { try DuplexSession.shared.record($0, send: $1) },
                                  running: { DuplexSession.shared.isRecording },
                                  restart: { DuplexSession.shared.restartRecording() },
                                  stop: { DuplexSession.shared.stopRecording() })
}

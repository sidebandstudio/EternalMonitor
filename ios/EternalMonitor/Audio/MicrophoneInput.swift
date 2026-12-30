import Foundation
import os

/// How the microphone is read. Voice processing cancels the PC's own sound.
/// Some routes start but never deliver to a sink, so each has a tap as well.
enum MicPath: Sendable {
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
    let record: @MainActor (MicPath, @escaping @Sendable (Data) -> Void) async throws -> MicPath
    let running: @MainActor () async -> Bool
    let restart: @MainActor () async -> Bool
    let stop: @MainActor () -> Void

    static let system = hardware(.shared)

    /// The audio service can take seconds to answer. Submit each operation
    /// from the main actor in order, but never wait there for the hardware.
    /// Stop closes the packet gate synchronously in MicCapture, cancels any
    /// pending opens and queues teardown ahead of the next share.
    static func hardware(_ session: DuplexSession) -> MicDriver {
        let queue = DispatchQueue(label: "EternalMonitor.microphone", qos: .userInitiated)
        let generation = OSAllocatedUnfairLock(initialState: UUID())
        return MicDriver(record: { path, send in
            let token = generation.withLock { $0 }
            return try await withCheckedThrowingContinuation { result in
                queue.async {
                    result.resume(with: Result {
                        try session.record(path, current: { generation.withLock { $0 == token } }, send: send)
                    })
                }
            }
        }, running: {
            await withCheckedContinuation { result in
                queue.async { result.resume(returning: session.isRecording) }
            }
        }, restart: {
            let token = generation.withLock { $0 }
            return await withCheckedContinuation { result in
                queue.async {
                    result.resume(returning: session.restartRecording { generation.withLock { $0 == token } })
                }
            }
        }, stop: {
            generation.withLock { $0 = UUID() }
            queue.async { session.stopRecording() }
        })
    }
}

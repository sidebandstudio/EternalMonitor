@preconcurrency import AVFoundation
import os

/// Only the input device touches AVAudioEngine. Tests and the UI preview
/// can run the actual consent flow without opening a microphone.
@MainActor
protocol MicrophoneInput: AnyObject {
    func start(send: @escaping @Sendable (Data) -> Void, failed: @escaping @MainActor @Sendable (String) -> Void) throws
    func stop()
}

@MainActor
final class DeviceMicrophone: MicrophoneInput {
    enum Failure: Error { case noInput }
    private var engine: AVAudioEngine?
    private var tapped = false
    private var watchdog: Task<Void, Never>?

    func start(send: @escaping @Sendable (Data) -> Void, failed: @escaping @MainActor @Sendable (String) -> Void) throws {
        try DuplexSession.shared.beginRecording()
        let engine = AVAudioEngine()
        self.engine = engine
        // The caller always calls stop on failure, even before a tap exists.
        guard AVAudioSession.sharedInstance().isInputAvailable else { throw Failure.noInput }
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        // An engine can report isRunning after its route has stopped delivering
        // buffers. Look for callbacks, including silent ones.
        let progress = OSAllocatedUnfairLock(initialState: DispatchTime.now())
        guard let frames = MicFrames(format: format, send: { packet in
            progress.withLock { $0 = .now() }
            send(packet)
        }) else { throw Failure.noInput }
        input.installTap(onBus: 0, bufferSize: 480, format: format) { @Sendable buffer, _ in
            if !frames.take(buffer) {
                Task { @MainActor in failed(L("The audio input changed. Start the microphone again.")) }
            }
        }
        tapped = true
        try engine.start()
        watchdog = Task { [weak engine] in
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(1)) } catch { return }
                let stale = progress.withLock { $0 + .seconds(2) < DispatchTime.now() }
                if engine?.isRunning != true || stale {
                    failed(L("Microphone capture was interrupted."))
                    return
                }
            }
        }
    }

    func stop() {
        watchdog?.cancel()
        watchdog = nil
        guard let engine else { return }
        engine.stop()
        if tapped { engine.inputNode.removeTap(onBus: 0); tapped = false }
        self.engine = nil
        DuplexSession.shared.endRecording()
    }
}

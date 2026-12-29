import AVFoundation
import XCTest
@testable import EternalMonitor

final class MicrophoneTests: XCTestCase {
    func testMicFeatureOnlyOnDisplaySessions() {
        for usb in [true, false] {
            let caps = ConnectionManager.featureCaps(wantsInput: false, wantsAudio: false, isUSB: usb)
            let deck = ConnectionManager.featureCaps(wantsInput: true, wantsAudio: true, isUSB: usb, onlyDeck: true)
            XCTAssertEqual(caps & Hello2.featureMicrophone, 0x8000)
            XCTAssertEqual(deck & Hello2.featureMicrophone, 0)
        }
    }

    func testMicrophoneWireVectors() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "mic_vectors", withExtension: "txt", subdirectory: "testdata"))
        let lines = try String(contentsOf: url, encoding: .utf8).split(whereSeparator: \.isNewline).map(String.init)
        func line(_ kind: UInt8, _ body: Data) -> String {
            String(format: "%02x ", kind) + body.map { String(format: "%02x", $0) }.joined()
        }
        let payload = DisplayMic.payload(Data(repeating: 0, count: 882), sequence: 0x12345678)
        XCTAssertEqual(lines, [line(DisplayMic.capability, Data([1, 1])), line(DisplayMic.capability, Data([1, 0])),
                               line(DisplayMic.ended, Data([1])), line(DisplayMic.pcm, payload)])
        XCTAssertEqual(DisplayMic.availability(Data([1, 1])), true)
        XCTAssertEqual(DisplayMic.availability(Data([1, 0])), false)
        for bad in [Data(), Data([1]), Data([1, 1, 0]), Data([2, 1]), Data([1, 2])] {
            XCTAssertNil(DisplayMic.availability(bad))
        }
    }

    func testDisplayMicDropsLateAndStaleAudioAndKeepsSequence() {
        var sent = [(UInt8, Data)]()
        let mic = DisplayMic { sent.append(($0, $1)) }
        let old = UUID(), next = UUID()
        let f = Data(repeating: 17, count: 882)
        mic.start(old)
        mic.send(f, generation: old, now: 1)
        mic.refresh(until: 4)
        mic.send(Data([1]), generation: old, now: 2)
        mic.send(f, generation: old, now: 3)
        mic.send(f, generation: old, now: 4)
        mic.stop()
        mic.stop()
        mic.start(next)
        mic.refresh(until: 8)
        mic.send(f, generation: old, now: 5)
        mic.send(f, generation: next, now: 6)
        XCTAssertEqual(sent.map { $0.0 }, [0x67, 0x68, 0x67])
        XCTAssertEqual(sent.map { $0.1 }, [Data([0, 0, 0, 0]) + f, Data([1]), Data([1, 0, 0, 0]) + f])
    }

    @MainActor
    func testOnlyConsentingHostMayAutostartUntilStopOrForget() throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let mic = MicCapture(defaults: defaults, active: { true }, permission: { false })
        let first = Data([3]) + Data(repeating: 1, count: 16)
        let second = Data([3]) + Data(repeating: 2, count: 16)
        func connect(_ id: Data) {
            mic.connect(host: id, name: "Same display name") { _, _ in XCTFail("No capture in this test") }
        }
        func ready() { mic.hear(Data([1, 1]), received: ProcessInfo.processInfo.systemUptime) }
        connect(first)
        mic.setAutomatic(true)
        XCTAssertFalse(mic.automatic)
        ready()
        XCTAssertEqual(mic.phase, .off)
        mic.setAutomatic(true)
        XCTAssertEqual(mic.phase, .permission)
        mic.stop()
        ready()
        XCTAssertEqual(mic.phase, .off)
        connect(second)
        ready()
        XCTAssertFalse(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
        connect(first)
        XCTAssertTrue(mic.automatic)
        ready()
        XCTAssertEqual(mic.phase, .permission)
        mic.hear(Data([1, 0]), received: ProcessInfo.processInfo.systemUptime)
        XCTAssertFalse(mic.available)
        XCTAssertEqual(mic.phase, .off)
        mic.forgetHosts([first])
        mic.disconnect()
        connect(first)
        ready()
        XCTAssertFalse(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
        mic.disconnect()
    }

    func testResamplingAndPacketization() throws {
        // Real devices may call the tap every 100 ms rather than every 10 ms.
        for (rate, channels, burst) in [(48_000, 1, 4_800), (44_100, 1, 441), (48_000, 2, 512)] {
            let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: Double(rate),
                                                      channels: AVAudioChannelCount(channels)))
            var pcm = Data()
            let frames = try XCTUnwrap(MicFrames(format: format, send: { packet in
                XCTAssertEqual(packet.count, 882)
                pcm.append(packet)
            }))
            let source = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(burst)))
            for offset in stride(from: 0, to: rate, by: burst) {
                let count = min(burst, rate - offset)
                source.frameLength = AVAudioFrameCount(count)
                for c in 0..<channels {
                    for i in 0..<count {
                        let phase = Double(i + offset) * (2 * Double.pi * 997 / Double(rate))
                        source.floatChannelData![c][i] = Float(0.2 * sin(phase))
                    }
                }
                XCTAssertTrue(frames.take(source))
            }
            XCTAssertTrue((99...100).contains(pcm.count / 882), "got \(pcm.count / 882) frames at \(rate)")
            let samples = pcm.withUnsafeBytes { Array($0.bindMemory(to: Int16.self)) }
            guard !samples.isEmpty else { return XCTFail("No audio") }
            let crossings = zip(samples, samples.dropFirst()).filter { $0.0 <= 0 && $0.1 > 0 }.count
            XCTAssertEqual(Double(crossings) * 44_100 / Double(samples.count), 997, accuracy: 3)
        }
    }
}

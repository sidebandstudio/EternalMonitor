import AVFoundation
import XCTest
@testable import EternalMonitor

final class MicrophoneTests: XCTestCase {
    func testMicrophoneWireVectors() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "mic_vectors", withExtension: "txt", subdirectory: "testdata"))
        let lines = try String(contentsOf: url, encoding: .utf8).split(whereSeparator: \.isNewline).map(String.init)
        func line(_ kind: UInt8, _ body: Data) -> String {
            String(format: "%02x ", kind) + body.map { String(format: "%02x", $0) }.joined()
        }
        let pcm = (0..<441).reduce(into: Data()) { data, i in
            withUnsafeBytes(of: Int16((i - 220) * 148).littleEndian) { data.append(contentsOf: $0) }
        }
        let payload = DisplayMic.payload(pcm, sequence: 0x12345678)
        XCTAssertEqual(lines, [line(DisplayMic.capability, Data([1, 1])), line(DisplayMic.capability, Data([1, 0])),
                               line(DisplayMic.ended, Data([1])), line(DisplayMic.pcm, payload),
                               line(DisplayMic.capable, Data([1]))])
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

    func testMinutesOfUnevenInputTapsStayOnThePacketClock() throws {
        // Exercise the real converter at headset, built-in and external
        // interface rates. No audio device or recording permission is used.
        for (rate, channels, interleaved) in [(16_000, 1, false), (48_000, 2, true), (96_000, 2, false)] {
            let format = try XCTUnwrap(AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: Double(rate),
                channels: AVAudioChannelCount(channels), interleaved: interleaved))
            var packets = 0, wrongSize = false
            let frames = try XCTUnwrap(MicFrames(format: format) { packet in
                packets += 1
                if packet.count != 882 { wrongSize = true }
            })
            let bursts = [97, 512, 1023, 4096, 4799]
            let source = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 4800))
            source.frameLength = source.frameCapacity
            for buffer in UnsafeMutableAudioBufferListPointer(source.mutableAudioBufferList) {
                memset(buffer.mData!, 0, Int(buffer.mDataByteSize))
            }
            var samples = 0, turn = 0
            let seconds = 120
            while samples < seconds * rate {
                let count = min(bursts[turn % bursts.count], seconds * rate - samples)
                source.frameLength = AVAudioFrameCount(count)
                guard frames.take(source) else { return XCTFail("Input failed at \(rate) Hz, tap \(turn)") }
                samples += count
                turn += 1
            }
            XCTAssertFalse(wrongSize)
            // A partial packet and resampler priming may still be buffered.
            XCTAssertTrue((seconds * 100 - 2 ... seconds * 100).contains(packets), "\(rate) Hz produced \(packets) packets")
            let changed = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 1))
            let mismatch = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: changed, frameCapacity: 256))
            mismatch.frameLength = 256
            XCTAssertFalse(frames.take(mismatch))
        }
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

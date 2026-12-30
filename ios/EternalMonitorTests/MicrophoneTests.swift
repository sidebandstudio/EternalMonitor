import AVFoundation
import XCTest
@testable import EternalMonitor

final class MicrophoneTests: XCTestCase {
    @MainActor
    func testWaveMarkFollowsTheMeterAndReturnsToRest() {
        var level = MicLevel()
        let rest = MicBadge(level: level).waveHeights
        level.update(peak: 1024, elapsed: 0.05)
        let speech = MicBadge(level: level).waveHeights
        level.update(peak: 32768, elapsed: 0.05)
        let loud = MicBadge(level: level).waveHeights
        XCTAssertTrue(rest.inner < speech.inner && speech.inner < loud.inner)
        XCTAssertTrue(rest.outer < speech.outer && speech.outer < loud.outer)
        XCTAssertLessThan(loud.outer, loud.inner)
        level.update(peak: 0, elapsed: 1)
        XCTAssertEqual(MicBadge(level: level).waveHeights.inner, rest.inner)
        XCTAssertEqual(MicBadge(level: level).waveHeights.outer, rest.outer)
    }

    func testMicLevelAttackReleaseAndSilence() {
        var level = MicLevel()
        XCTAssertEqual(level.db, -60)
        level.update(peak: 16384, elapsed: 0)
        XCTAssertEqual(level.db, -6.0206, accuracy: 0.001)
        level.update(peak: 32768, elapsed: 0.05)
        XCTAssertEqual(level.db, 0)
        level.update(peak: 0, elapsed: 0.05)
        XCTAssertEqual(level.db, -3, accuracy: 0.001)
        level.update(peak: 1, elapsed: 1)
        XCTAssertEqual(level.db, -60)
    }

    @MainActor
    func testInputLevelCanBeReadTwiceAndDoesNotLeakAcrossRestart() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.stop() }
        var pcm = Data(repeating: 0, count: 882)
        pcm[881] = 0x80 // Int16.min in the last sample
        spy.writes[0](Data([0x01]))
        XCTAssertEqual(mic.level, MicLevel())
        spy.writes[0](pcm)
        spy.writes[0](Data(repeating: 0, count: 882))
        // It falls by 60 dB in a second, whoever reads it.
        XCTAssertGreaterThan(mic.level.db, -30)
        XCTAssertGreaterThan(mic.level.db, -30)
        await mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 2.1)
        XCTAssertEqual(spy.writes.count, 2)
        spy.writes[0](pcm)
        XCTAssertEqual(mic.level, MicLevel())
        spy.writes[1](pcm)
        XCTAssertGreaterThan(mic.level.db, -30)
        mic.stop()
        XCTAssertEqual(mic.level, MicLevel())
        XCTAssertEqual(spy.sent, Array(repeating: DisplayMic.pcm, count: 3) + [DisplayMic.ended])
    }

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
        let ready = Data([2, 1, 0x78, 0x56, 0x34, 0x12])
        let stopped = Data([2, 0, 0x79, 0x56, 0x34, 0x12])
        XCTAssertEqual(lines, [line(DisplayMic.capability, ready), line(DisplayMic.capability, stopped),
                               line(DisplayMic.ended, Data([1])), line(DisplayMic.pcm, payload),
                               line(DisplayMic.capable, Data([DisplayMic.offerVersion]))])
        XCTAssertEqual(DisplayMic.availability(ready)?.enabled, true)
        XCTAssertEqual(DisplayMic.availability(ready)?.stops, 0x12345678)
        XCTAssertEqual(DisplayMic.availability(stopped)?.enabled, false)
        XCTAssertEqual(DisplayMic.availability(stopped)?.stops, 0x12345679)
        for bad in [Data(), Data([1, 1]), Data([2, 1]), Data([1, 1, 0, 0, 0, 0]), Data([2, 2, 0, 0, 0, 0]),
                    Data(ready.dropLast()), ready + Data([1])] {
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

    @MainActor
    func testEnhancementDefaultsOnAndPersistsWithoutStartingMic() throws {
        let name = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let mic = MicCapture(defaults: defaults)
        XCTAssertTrue(mic.enhancement)
        mic.setEnhancement(false)
        XCTAssertFalse(MicCapture(defaults: defaults).enhancement)
        XCTAssertFalse(mic.enhanced)
        XCTAssertEqual(mic.phase, .off)
    }

    func testSinkCopiesHardwareBuffersAndHonorsStop() throws {
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 1))
        let source = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 441))
        source.frameLength = 441
        let received = expectation(description: "one 10 ms packet")
        let extra = expectation(description: "no packet after stop")
        extra.isInverted = true
        var n = 0
        let input = try XCTUnwrap(MicInput(format: format) { packet in
            n += 1
            XCTAssertEqual(packet.count, 882)
            XCTAssertTrue(packet.contains { $0 != 0 })
            if n == 1 { received.fulfill() } else { extra.fulfill() }
        })
        for i in 0..<441 { source.floatChannelData![0][i] = 0.25 }
        input.receive(441, source.audioBufferList)
        for i in 0..<441 { source.floatChannelData![0][i] = 0 }
        wait(for: [received], timeout: 1)
        input.cancel()
        input.receive(441, source.audioBufferList)
        wait(for: [extra], timeout: 0.1)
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

    private final class DriverSpy {
        var paths: [MicPath] = []
        var writes: [(Data) -> Void] = []
        var sent: [UInt8] = []
        var canResume = false
        var running = true
        var active = true
        var stops = 0
        /// While the hardware opens.
        var opening: () -> Void = {}
        var time: TimeInterval?
        var driver: MicDriver {
            MicDriver(record: { path, send in
                self.paths.append(path)
                self.writes.append(send)
                self.opening()
                return path
            }, running: { self.running }, restart: {
                self.running = self.canResume
                return self.running
            }, stop: { self.stops += 1 })
        }

        @MainActor
        func start(automatic: Bool = false, enhancement: Bool = true, expecting phase: MicCapture.Phase = .live) async throws -> MicCapture {
            let suite = UUID().uuidString
            let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
            defer { defaults.removePersistentDomain(forName: suite) }
            let mic = MicCapture(defaults: defaults, driver: driver, active: { self.active }, permission: { true },
                                 uptime: { self.time ?? ProcessInfo.processInfo.systemUptime })
            mic.setEnhancement(enhancement)
            mic.connect(host: Data([3]) + Data(repeating: 1, count: 16), name: "Private") { tag, _ in
                self.sent.append(tag)
            }
            mic.hear(Data([2, 1, 0, 0, 0, 0]), received: ProcessInfo.processInfo.systemUptime)
            if automatic { mic.setAutomatic(true) } else { mic.startDisplay() }
            try await settle(mic)
            XCTAssertEqual(mic.phase, phase)
            return mic
        }

        @MainActor
        func settle(_ mic: MicCapture) async throws {
            for _ in 0..<200 where mic.phase == .permission { try await Task.sleep(for: .milliseconds(10)) }
        }
    }

    @MainActor
    func testWindowsStopRestoresManualStartWithoutRestartingAutomatically() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start(automatic: true)
        defer { mic.setAutomatic(false) }
        let silent = Data(repeating: 0, count: 882)
        let offered = mic.offer
        func hear(_ on: UInt8, ago: TimeInterval = 0) {
            mic.hear(Data([2, on, 0, 0, 0, 0]), received: ProcessInfo.processInfo.systemUptime - ago)
        }
        spy.writes.first?(silent)
        hear(0)
        XCTAssertFalse(mic.available)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm, DisplayMic.ended])
        // One from before the Stop that waited behind a busy main thread.
        hear(1, ago: DisplayMic.lease + 0.1)
        XCTAssertFalse(mic.available)
        for _ in 0..<3 { hear(1) }
        XCTAssertTrue(mic.available)
        XCTAssertTrue(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertNotEqual(mic.offer, offered, "a dialog from before the Stop has nothing to start")
        XCTAssertEqual(spy.paths.count, 1)
        mic.startDisplay()
        try await spy.settle(mic)
        XCTAssertEqual(mic.phase, .live)
        spy.writes.first?(silent)
        spy.writes.last?(silent)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm, DisplayMic.ended, DisplayMic.pcm])
    }

    @MainActor
    func testAnInputThatOpensAfterTheLeaseSendsNothing() async throws {
        let spy = DriverSpy()
        spy.opening = {
            spy.writes.last?(Data(repeating: 1, count: 882))
            spy.time = ProcessInfo.processInfo.systemUptime + DisplayMic.lease + 1
        }
        let mic = try await spy.start(automatic: true, expecting: .off)
        XCTAssertEqual(spy.paths.count, 1)
        XCTAssertEqual(spy.stops, 1)
        XCTAssertFalse(mic.automatic)
        XCTAssertTrue(spy.sent.isEmpty)
    }

    @MainActor
    func testOriginalAudioNeverTurnsVoiceProcessingOn() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start(enhancement: false)
        mic.setEnhancement(true)
        XCTAssertFalse(mic.enhancement, "the choice is for the next share")
        let t = ProcessInfo.processInfo.systemUptime
        await mic.checkInput(at: t + 2.1)
        XCTAssertFalse(mic.enhanced)
        await mic.checkInput(at: t + 4.2)
        XCTAssertEqual(spy.paths, [.raw, .rawTap])
        XCTAssertEqual(mic.phase, .off)
        XCTAssertNotNil(mic.error)
        XCTAssertEqual(spy.sent, [DisplayMic.ended])
    }

    @MainActor
    func testStalledVoiceKeepsProcessingAndRejectsLatePackets() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.stop() }
        let t = ProcessInfo.processInfo.systemUptime
        await mic.checkInput(at: t + 1.9)
        XCTAssertEqual(spy.paths, [.voice])
        await mic.checkInput(at: t + 2.1)
        XCTAssertEqual(spy.paths, [.voice, .voiceTap])
        XCTAssertTrue(mic.enhanced)
        let silent = Data(repeating: 0, count: 882)
        spy.writes.first?(silent)
        XCTAssertTrue(spy.sent.isEmpty)
        spy.writes.last?(silent)
        await mic.checkInput(at: ProcessInfo.processInfo.systemUptime)
        XCTAssertFalse(mic.preparing)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm])
        XCTAssertNil(mic.error)
        mic.stop()
        spy.writes.last?(silent)
        await mic.checkInput(at: t + 12)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm, DisplayMic.ended])
        XCTAssertEqual(spy.paths.count, 2)
        XCTAssertEqual(spy.stops, 1)
    }

    @MainActor
    func testStoppedVoiceUnitResumesWithoutChangingReader() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.stop() }
        spy.running = false
        spy.canResume = true
        await mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 0.6)
        XCTAssertTrue(spy.running)
        spy.writes.first?(Data(repeating: 0, count: 882))
        await mic.checkInput(at: ProcessInfo.processInfo.systemUptime)
        XCTAssertFalse(mic.preparing)
        XCTAssertEqual(spy.paths, [.voice])
        XCTAssertTrue(mic.enhanced)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm])
        XCTAssertNil(mic.error)
    }

    @MainActor
    func testASecondInterruptionAfterHealthyAudioCanResumeAgain() async throws {
        let spy = DriverSpy()
        let t = ProcessInfo.processInfo.systemUptime
        spy.time = t - 12
        let mic = try await spy.start()
        defer { mic.stop() }
        spy.running = false
        spy.canResume = true
        await mic.checkInput(at: t - 11)
        XCTAssertTrue(spy.running)
        spy.time = t
        spy.writes.first?(Data(repeating: 0, count: 882))
        await mic.checkInput(at: ProcessInfo.processInfo.systemUptime)
        spy.running = false
        await mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 0.6)
        XCTAssertTrue(spy.running)
        XCTAssertEqual(spy.paths, [.voice])
        XCTAssertEqual(mic.phase, .live)
    }

    @MainActor
    func testStoppedEngineRebuildsOnceAndFallbackIsBounded() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.stop() }
        spy.running = false
        let t = ProcessInfo.processInfo.systemUptime
        spy.writes.first?(Data(repeating: 0, count: 882))
        await mic.checkInput(at: t + 0.2)
        XCTAssertEqual(spy.paths.count, 1)
        await mic.checkInput(at: t + 0.6)
        XCTAssertEqual(spy.paths, [.voice, .voice])
        await mic.checkInput(at: t + 1.2)
        XCTAssertEqual(spy.paths.last, .voiceTap)
        await mic.checkInput(at: t + 1.8)
        XCTAssertEqual(spy.paths.last, .rawTap)
        XCTAssertFalse(mic.enhanced)
        XCTAssertTrue(mic.enhancement)
        XCTAssertNil(mic.error)
        await mic.checkInput(at: t + 2.4)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertNotNil(mic.error)
        XCTAssertEqual(spy.paths.count, 4)
        XCTAssertEqual(spy.stops, 1)
    }

    @MainActor
    func testBackgroundAndExpiredConnectionCannotRestartCapture() async throws {
        for background in [true, false] {
            let spy = DriverSpy()
            let mic = try await spy.start()
            if background { spy.active = false } else { mic.invalidate() }
            await mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 3)
            XCTAssertEqual(mic.phase, .off)
            XCTAssertEqual(spy.paths, [.voice])
            XCTAssertEqual(spy.stops, 1)
            XCTAssertNil(mic.error)
        }
    }
}

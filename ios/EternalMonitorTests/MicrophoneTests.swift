import AVFoundation
import XCTest
@testable import EternalMonitor

final class MicrophoneTests: XCTestCase {
    @MainActor
    func testWaveMarkFollowsTheMeterAndReturnsToRest() {
        let setup = MicBadge(level: nil).waveHeights
        XCTAssertEqual(setup.inner, 7)
        XCTAssertEqual(setup.outer, 3)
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
    func testInputPeakIsConsumedOnceAndDoesNotLeakAcrossRestart() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.stop() }
        var pcm = Data(repeating: 0, count: 882)
        pcm[881] = 0x80 // Int16.min in the last sample
        spy.writes[0](Data([0x01]))
        XCTAssertEqual(mic.takeInputPeak(), 0)
        spy.writes[0](pcm)
        spy.writes[0](Data(repeating: 0, count: 882))
        XCTAssertEqual(mic.takeInputPeak(), 32768)
        XCTAssertEqual(mic.takeInputPeak(), 0)
        spy.writes[0](pcm)
        mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 2.1)
        XCTAssertEqual(spy.writes.count, 2)
        spy.writes[0](pcm)
        XCTAssertEqual(mic.takeInputPeak(), 0)
        pcm[881] = 0x40
        spy.writes.last?(pcm)
        XCTAssertEqual(mic.takeInputPeak(), 16384)
        spy.writes.last?(pcm)
        mic.stop()
        XCTAssertEqual(mic.takeInputPeak(), 0)
        XCTAssertEqual(spy.sent, Array(repeating: DisplayMic.pcm, count: 5) + [DisplayMic.ended])
    }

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
        var recording = false
        var driver: MicDriver {
            MicDriver(record: { path, replacing, send in
                XCTAssertEqual(replacing, self.recording)
                self.recording = true
                self.paths.append(path)
                self.writes.append(send)
                return path
            }, running: { self.running }, restart: {
                self.running = self.canResume
                return self.running
            }, stop: {
                self.recording = false
                self.stops += 1
            })
        }

        @MainActor
        func start() async throws -> MicCapture {
            let suite = UUID().uuidString
            let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
            defer { defaults.removePersistentDomain(forName: suite) }
            let mic = MicCapture(defaults: defaults, driver: driver, active: { self.active }, permission: { true })
            mic.connect(host: Data([3]) + Data(repeating: 1, count: 16), name: "Private") { tag, _ in
                self.sent.append(tag)
            }
            mic.hear(Data([1, 1]), received: ProcessInfo.processInfo.systemUptime)
            mic.startDisplay()
            for _ in 0..<100 where mic.phase != .live {
                try await Task.sleep(for: .milliseconds(10))
            }
            XCTAssertEqual(mic.phase, .live)
            return mic
        }
    }

    @MainActor
    func testWindowsStopRestoresManualStartWithoutRestartingAutomatically() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.setAutomatic(false) }
        mic.setAutomatic(true)
        let silent = Data(repeating: 0, count: 882)
        spy.writes.first?(silent)
        mic.hear(Data([1, 0]), received: ProcessInfo.processInfo.systemUptime)
        XCTAssertFalse(mic.available)
        XCTAssertEqual(mic.phase, .off)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm, DisplayMic.ended])
        mic.hear(Data([1, 1]), received: ProcessInfo.processInfo.systemUptime)
        XCTAssertTrue(mic.available)
        XCTAssertTrue(mic.automatic)
        XCTAssertEqual(mic.phase, .off)
        mic.startDisplay()
        for _ in 0..<100 where mic.phase != .live {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(mic.phase, .live)
        spy.writes.first?(silent)
        spy.writes.last?(silent)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm, DisplayMic.ended, DisplayMic.pcm])
    }

    @MainActor
    func testStalledVoiceKeepsProcessingAndRejectsLatePackets() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.stop() }
        let t = ProcessInfo.processInfo.systemUptime
        mic.checkInput(at: t + 1.9)
        XCTAssertEqual(spy.paths, [.voice])
        mic.checkInput(at: t + 2.1)
        XCTAssertEqual(spy.paths, [.voice, .voiceTap])
        XCTAssertTrue(mic.enhanced)
        let silent = Data(repeating: 0, count: 882)
        spy.writes.first?(silent)
        XCTAssertTrue(spy.sent.isEmpty)
        spy.writes.last?(silent)
        mic.checkInput(at: ProcessInfo.processInfo.systemUptime)
        XCTAssertFalse(mic.preparing)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm])
        XCTAssertNil(mic.error)
        mic.stop()
        spy.writes.last?(silent)
        mic.checkInput(at: t + 12)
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
        mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 0.6)
        XCTAssertTrue(spy.running)
        spy.writes.first?(Data(repeating: 0, count: 882))
        mic.checkInput(at: ProcessInfo.processInfo.systemUptime)
        XCTAssertFalse(mic.preparing)
        XCTAssertEqual(spy.paths, [.voice])
        XCTAssertTrue(mic.enhanced)
        XCTAssertEqual(spy.sent, [DisplayMic.pcm])
        XCTAssertNil(mic.error)
    }

    @MainActor
    func testStoppedEngineRebuildsOnceAndFallbackIsBounded() async throws {
        let spy = DriverSpy()
        let mic = try await spy.start()
        defer { mic.stop() }
        spy.running = false
        let t = ProcessInfo.processInfo.systemUptime
        spy.writes.first?(Data(repeating: 0, count: 882))
        mic.checkInput(at: t + 0.2)
        XCTAssertEqual(spy.paths.count, 1)
        mic.checkInput(at: t + 0.6)
        XCTAssertEqual(spy.paths, [.voice, .voice])
        mic.checkInput(at: t + 1.2)
        XCTAssertEqual(spy.paths.last, .voiceTap)
        mic.checkInput(at: t + 1.8)
        XCTAssertEqual(spy.paths.last, .rawTap)
        XCTAssertFalse(mic.enhanced)
        XCTAssertTrue(mic.enhancement)
        XCTAssertNil(mic.error)
        mic.checkInput(at: t + 2.4)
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
            mic.checkInput(at: ProcessInfo.processInfo.systemUptime + 3)
            XCTAssertEqual(mic.phase, .off)
            XCTAssertEqual(spy.paths, [.voice])
            XCTAssertEqual(spy.stops, 1)
            XCTAssertNil(mic.error)
        }
    }
}

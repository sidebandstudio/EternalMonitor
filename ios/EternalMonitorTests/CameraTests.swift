import AVFoundation
import VideoToolbox
import XCTest
@testable import EternalMonitor

/// The camera without a camera: a picture made by the test, and never the
/// question of iPadOS.
@MainActor
final class CameraTests: XCTestCase {
    /// What the PC gets.
    private final class PC: @unchecked Sendable {
        private let lock = NSLock()
        private var heard: [(UInt8, Data)] = []

        func gets(_ kind: UInt8, _ body: Data) { lock.withLock { heard.append((kind, body)) } }
        var messages: [(UInt8, Data)] { lock.withLock { heard } }
        var pieces: [Data] { messages.filter { $0.0 == CameraMessage.piece }.map(\.1) }
        var states: [Data] { messages.filter { $0.0 == CameraMessage.state }.map(\.1) }
        func forget() { lock.withLock { heard = [] } }
    }

    private let pc = PC()
    private var source = TestCamera()
    private var status = AVAuthorizationStatus.authorized
    private var asked = 0

    private func model(silence: Duration = .seconds(60), settling: Duration = .zero, darkness: Duration = .seconds(60),
                       source: CameraSource? = nil) -> CameraModel {
        let access = CameraModel.Access(status: { self.status }, request: {
            self.asked += 1
            self.status = .authorized
            return true
        })
        let model = CameraModel(access: access, silence: silence, settling: settling, darkness: darkness) { source ?? self.source }
        model.connected(to: "STUDIO-PC", send: pc.gets)
        return model
    }

    override func tearDown() { StaysAwake.forCamera = false }

    private func wanted(_ wish: UInt32, _ height: UInt16 = 720) -> Data {
        var body = Data()
        withUnsafeBytes(of: wish.littleEndian) { body.append(contentsOf: $0) }
        withUnsafeBytes(of: height.littleEndian) { body.append(contentsOf: $0) }
        return body
    }

    private func wait(_ what: String, _ done: () -> Bool) async {
        let end = ContinuousClock.now + .seconds(30)
        while !done() {
            guard ContinuousClock.now < end else { return XCTFail("waited for \(what)") }
            try? await Task.sleep(for: .milliseconds(5))
        }
    }

    // MARK: Yes, no and the end

    func testOnlyATapStartsTheCamera() async {
        let model = model()
        XCTAssertEqual(model.phase, .idle)
        // Every kind of message the PC has, and a tap before a program asks.
        model.start(.front)
        for kind in UInt8(0x60)...0x6F { model.heard(kind, Data([3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1])) }
        XCTAssertEqual(model.phase, .asking)
        model.heard(CameraMessage.wanted, wanted(7))
        XCTAssertEqual(model.phase, .asking)
        XCTAssertEqual(pc.states.last, CameraState(wish: 7, doing: .asking, side: .front, epoch: 0).body)
        XCTAssertTrue(pc.pieces.isEmpty)

        model.start(.back)
        await wait("the camera") { model.isOn }
        XCTAssertEqual(model.phase, .on(.back, limit: nil))
        await wait("pictures") { pc.pieces.count > 20 }
        XCTAssertEqual(asked, 0)
    }

    func testNothingIsSentAfterTheEnd() async {
        let ends: [(String, (CameraModel) -> Void)] = [
            ("Stop", { $0.stop() }),
            ("the program let go", { $0.heard(CameraMessage.wanted, Data(count: 6)) }),
            ("the connection dropped", { $0.disconnected() }),
            ("the app left the screen", { $0.leftTheScreen() }),
        ]
        for (what, end) in ends {
            pc.forget()
            let model = model()
            model.heard(CameraMessage.wanted, wanted(1))
            model.start(.front)
            await wait("pictures before \(what)") { pc.pieces.count > 5 }
            end(model)
            XCTAssertFalse(model.isOn, what)
            let sent = pc.pieces.count
            try? await Task.sleep(for: .milliseconds(200))
            XCTAssertEqual(pc.pieces.count, sent, what)
        }
    }

    /// iPadOS may take its time with the camera. Stop doesn't wait for it.
    func testStopIsNotBehindTheCamera() async {
        let slow = SlowCamera()
        let model = model(source: slow)
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        XCTAssertTrue(model.phase.isFilming, "Stop is there before the camera is")
        await wait("the camera to begin") { slow.did == ["begins"] }
        model.stop()
        XCTAssertEqual(pc.states.last, CameraState(wish: 1, doing: .off, side: .front, epoch: 0).body)
        XCTAssertEqual(slow.did, ["begins"])
        slow.mayGoOn.signal()
        await wait("the end") { slow.did == ["begins", "ends"] }
        XCTAssertTrue(pc.pieces.isEmpty)
    }

    func testACameraWithoutAPictureEnds() async {
        source.isDark = true
        let model = model(darkness: .milliseconds(200))
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the end") { !model.phase.isFilming }
        XCTAssertEqual(model.phase, .off(.ended(.noPicture)))
        XCTAssertTrue(pc.states.contains(CameraState(wish: 1, doing: .noPicture, side: .front, epoch: 0).body))
    }

    func testTheSideCanChangeBeforeThereIsAPicture() async {
        source.isDark = true
        let model = model()
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        model.flip()
        XCTAssertEqual(model.phase, .starting(.back))
        source.isDark = false
        await wait("the back camera") { model.phase == .on(.back, limit: nil) }
    }

    func testAQuestionThatJustCameTakesNoTap() {
        let model = model(settling: .seconds(60))
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        model.notNow()
        XCTAssertEqual(model.phase, .asking)
    }

    func testANewConnectionDoesNotAskTwice() async {
        let model = model()
        func connectAgain() {
            model.disconnected()
            XCTAssertEqual(model.phase, .idle)
            model.connected(to: "STUDIO-PC", send: pc.gets)
            model.heard(CameraMessage.wanted, wanted(1))
        }
        model.heard(CameraMessage.wanted, wanted(1))
        connectAgain()
        XCTAssertEqual(model.phase, .asking, "nobody answered")
        model.start(.front)
        connectAgain()
        XCTAssertEqual(model.phase, .asking, "nobody stopped it")
        model.start(.front)
        model.stop()
        connectAgain()
        XCTAssertEqual(model.phase, .off(.stopped))
        model.ask()
        model.notNow()
        connectAgain()
        XCTAssertEqual(model.phase, .off(.notNow))
        XCTAssertEqual(pc.states.last, CameraState(wish: 1, doing: .notNow, side: .front, epoch: 0).body)
        model.heard(CameraMessage.wanted, wanted(2))
        XCTAssertEqual(model.phase, .asking)
    }

    func testTheDeviceStaysAwakeWhileTheCameraIsOn() {
        StaysAwake.forPicture = false
        let model = model()
        model.heard(CameraMessage.wanted, wanted(1))
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled)
        model.start(.front)
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled)
        StaysAwake.forPicture = true
        model.stop()
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled, "for the PC's picture")
        StaysAwake.forPicture = false
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled)
    }

    func testAPCThatFallsSilentWantsNothing() async {
        let model = model(silence: .milliseconds(300))
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        // The camera may take longer to start than the PC may be silent.
        await wait("the camera") {
            model.heard(CameraMessage.wanted, wanted(1))
            return model.isOn
        }
        await wait("the end") { model.phase == .idle }
    }

    func testEachCallAsksAgain() async {
        let model = model()
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the camera") { model.isOn }
        // The same call, repeated.
        model.heard(CameraMessage.wanted, wanted(1))
        XCTAssertTrue(model.isOn)
        model.heard(CameraMessage.wanted, wanted(2))
        XCTAssertEqual(model.phase, .asking)

        model.notNow()
        XCTAssertEqual(pc.states.last, CameraState(wish: 2, doing: .notNow, side: .front, epoch: 0).body)
        model.heard(CameraMessage.wanted, wanted(2))
        XCTAssertEqual(model.phase, .off(.notNow), "not asked twice")
        model.ask()
        XCTAssertEqual(model.phase, .asking)
    }

    func testPermissionIsAskedForAtTheFirstYes() async {
        status = .notDetermined
        let model = model()
        model.heard(CameraMessage.wanted, wanted(1))
        XCTAssertEqual(asked, 0)
        model.start(.front)
        await wait("the camera") { model.isOn }
        XCTAssertEqual(asked, 1)
        model.stop()

        status = .denied
        model.ask()
        XCTAssertEqual(model.phase, .off(.notAllowed))
        XCTAssertEqual(pc.states.last, CameraState(wish: 1, doing: .notAllowed, side: .front, epoch: 0).body)
        model.start(.front)
        XCTAssertFalse(model.isOn)
    }

    func testTheOtherCameraAndAnotherShapeAreNewPictures() async throws {
        let model = model()
        model.heard(CameraMessage.wanted, wanted(1, 1080))
        model.start(.front)
        await wait("the front camera") { model.phase == .on(.front, limit: nil) && !pc.pieces.isEmpty }
        model.flip()
        await wait("the back camera") { model.phase == .on(.back, limit: nil) }
        await wait("its pictures") { Set(pc.pieces.map(epoch)).count == 2 }
        source.isUpright = true
        await wait("three kinds of pictures") { Set(pc.pieces.map(epoch)).count >= 3 }
        let epochs = pc.pieces.map(epoch)
        XCTAssertEqual(epochs, epochs.sorted())
        let last = try XCTUnwrap(epochs.last)
        XCTAssertEqual(pc.states.last, CameraState(wish: 1, doing: .on, side: .back, epoch: last).body)
    }

    private func epoch(_ piece: Data) -> UInt32 { piece.dropFirst().prefix(4).reversed().reduce(0) { $0 << 8 | UInt32($1) } }

    func testTooWarmEndsIt() async {
        var heat = ProcessInfo.ThermalState.serious
        var events: [CameraFeed.Event] = []
        let feed = CameraFeed(source: source, thermalState: { heat }, send: pc.gets) { events.append($0) }
        feed.start(.front, wanted: 1080)
        await wait("a smaller picture") { if case .on(_, _, .warm) = events.last { true } else { false } }
        heat = .critical
        NotificationCenter.default.post(name: ProcessInfo.thermalStateDidChangeNotification, object: nil)
        await wait("the end") { events.last == .ended(.tooWarm) }
        feed.stop()
    }

    // MARK: Pictures

    /// What the encoder makes decodes to the picture that went in.
    func testPicturesArriveAsTheyWere() async throws {
        for (width, height) in [(1920, 1080), (720, 1280)] {
            var pictures: [CameraEncoder.Picture] = []
            let lock = NSLock()
            let encoder = try XCTUnwrap(CameraEncoder(size: .init(width: Int32(width), height: Int32(height))) { picture in
                lock.withLock { pictures.append(picture) }
            })
            for count in 1...20 {
                if count == 11 { encoder.makeWhole() }
                let picture = try XCTUnwrap(TestCamera.picture(width: width, height: height, count: count))
                encoder.encode(picture, at: CMTime(value: Int64(count), timescale: 30), bitsPerSecond: 3_000_000)
            }
            encoder.finish()
            let made = lock.withLock { pictures }
            XCTAssertEqual(made.count, 20)
            XCTAssertEqual(made.indices.filter { made[$0].isWhole }, [0, 10])
            let decoder = VideoDecoderProbe()
            for picture in made { decoder.decode(picture.data) }
            XCTAssertEqual(decoder.sizes.count, 20)
            XCTAssertTrue(decoder.sizes.allSatisfy { $0 == CGSize(width: width, height: height) })
        }
    }

    func testAPieceIsSentAgainWhileItIsKept() {
        var sender = CameraSender(epoch: 4)
        let picture = Data((0..<2500).map { UInt8(truncatingIfNeeded: $0) })
        let pieces = sender.pieces(of: picture, isWhole: true, time: 9)
        XCTAssertEqual(pieces.count, 3)
        XCTAssertEqual(pieces.map { $0.dropFirst(CameraPiece.headerSize) }.reduce(Data(), +), picture)

        let ask = { (epoch: UInt32, pieces: UInt16) in CameraMissing(epoch: epoch, picture: 1, pieces: pieces, missing: [2, 0]) }
        let again = sender.again(ask(4, 3))
        XCTAssertEqual(again.map { $0.dropFirst() }, [pieces[2].dropFirst(), pieces[0].dropFirst()])
        XCTAssertTrue(again.allSatisfy { $0.first == CameraPiece.whole | CameraPiece.again })
        let all = CameraMissing(epoch: 4, picture: 1, pieces: 0, missing: [])
        XCTAssertEqual(sender.again(all).map { $0.dropFirst() }, pieces.map { $0.dropFirst() })
        XCTAssertTrue(sender.again(ask(3, 3)).isEmpty, "another camera's")
        XCTAssertTrue(sender.again(ask(4, 4)).isEmpty, "not that picture")
        for _ in 0..<20 { _ = sender.pieces(of: picture, isWhole: false, time: 9) }
        XCTAssertTrue(sender.again(ask(4, 3)).isEmpty, "too old")
    }

    // MARK: How sharp

    func testTheNetworkDecidesHowSharp() {
        var quality = CameraQuality()
        var now = Date(timeIntervalSince1970: 0)
        var (received, missed) = (UInt32(0), UInt32(0))
        func report(_ share: Double, isBroken: Bool = false) {
            now += 0.5
            received += UInt32(100 * (1 - share))
            missed += UInt32(100 * share)
            quality.heard(CameraReport(epoch: 1, received: received, missed: missed, needsWholePicture: isBroken), at: now)
        }
        report(0)
        XCTAssertEqual(quality.lines, 1080)
        var before = quality.bitRate
        report(0.05)
        XCTAssertEqual(quality.bitRate, before, "sent again in time")
        report(0.05, isBroken: true)
        XCTAssertLessThan(quality.bitRate, before, "not in time")
        before = quality.bitRate
        report(0.2)
        XCTAssertLessThan(quality.bitRate, before)
        XCTAssertEqual(quality.lines, 1080)
        for _ in 0..<6 { report(0.2) }
        XCTAssertEqual(quality.lines, 720)
        XCTAssertEqual(quality.limit, .network)
        for _ in 0..<20 { report(0.2) }
        XCTAssertGreaterThanOrEqual(quality.bitRate, 700_000)

        for _ in 0..<30 { report(0.01) }
        XCTAssertEqual(quality.lines, 720, "15 good seconds are not enough")
        for _ in 0..<15 { report(0.01) }
        XCTAssertEqual(quality.lines, 1080)
        XCTAssertNil(quality.limit)
        for _ in 0..<200 { report(0) }
        XCTAssertEqual(quality.bitRate, 6_000_000)
    }

    func testAProgramThatTakesLessGetsLess() {
        var quality = CameraQuality()
        quality.isWarm = true
        XCTAssertEqual(quality.limit, .warm)
        for wanted in [480, 720] {
            quality.wanted = wanted
            XCTAssertEqual(quality.lines, 720)
            XCTAssertNil(quality.limit, "nobody misses anything")
        }
    }

    // MARK: The same bytes as on the PC

    func testMessagesAreTheOnesThePCKnows() throws {
        let url = try XCTUnwrap(Bundle(for: CameraTests.self).url(forResource: "camera_vectors", withExtension: "txt", subdirectory: "testdata"))
        let lines = try String(contentsOf: url, encoding: .utf8).split(separator: "\n").map { $0.split(separator: " ").map(String.init) }
        let bodies = Dictionary(uniqueKeysWithValues: lines.map { ($0[0], Data(hex: $0[1])) })
        XCTAssertEqual(bodies.count, 5)

        let piece = CameraPiece(epoch: 3, picture: 0x0102_0304, piece: 2, pieces: 9, isWhole: true, time: 0x1122_3344_5566)
        var body = piece.body(Data([7, 8, 9]))
        body[0] |= CameraPiece.again
        XCTAssertEqual(body, bodies["60"])
        XCTAssertEqual(CameraWanted(bodies["61"]!), CameraWanted(wish: 258, height: 720))
        XCTAssertEqual(CameraState(wish: 258, doing: .on, side: .back, epoch: 3).body, bodies["62"])
        XCTAssertEqual(CameraMissing(bodies["63"]!), CameraMissing(epoch: 3, picture: 515, pieces: 9, missing: [0, 4, 8]))
        XCTAssertEqual(CameraReport(bodies["64"]!), CameraReport(epoch: 3, newest: 515, received: 0x11170, missed: 300, needsWholePicture: true))
        for body in bodies.values {
            for length in 0..<5 {
                XCTAssertNil(CameraWanted(body.prefix(length)))
                XCTAssertNil(CameraMissing(body.prefix(length)))
                XCTAssertNil(CameraReport(body.prefix(length)))
            }
        }
    }
}

/// Takes until it is told to start.
private final class SlowCamera: CameraSource, @unchecked Sendable {
    var onPicture: ((CVPixelBuffer, CMTime) -> Void)?
    var onEnd: ((CameraFeed.End) -> Void)?
    let session: AVCaptureSession? = nil
    let mayGoOn = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var log: [String] = []
    var did: [String] { lock.withLock { log } }

    func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool {
        lock.withLock { log.append("begins") }
        mayGoOn.wait()
        return true
    }

    func stop() { lock.withLock { log.append("ends") } }
}

/// Decodes H.264 with start codes, as the PC does.
private final class VideoDecoderProbe {
    private(set) var sizes: [CGSize] = []
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?

    func decode(_ data: Data) {
        var units: [Data] = []
        var rest = data[...]
        let startCode = Data([0, 0, 0, 1])
        while let start = rest.range(of: startCode) {
            rest = rest[start.upperBound...]
            let end = rest.range(of: startCode)?.lowerBound ?? rest.endIndex
            units.append(Data(rest[..<end]))
        }
        let sets = units.filter { [7, 8].contains($0[0] & 0x1F) }
        if !sets.isEmpty {
            let pointers = sets.map { set in
                let copy = UnsafeMutablePointer<UInt8>.allocate(capacity: set.count)
                set.copyBytes(to: copy, count: set.count)
                return UnsafePointer(copy)
            }
            defer { pointers.forEach { $0.deallocate() } }
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                allocator: nil, parameterSetCount: sets.count, parameterSetPointers: pointers,
                parameterSetSizes: sets.map(\.count), nalUnitHeaderLength: 4, formatDescriptionOut: &format)
            session.map(VTDecompressionSessionInvalidate)
            session = nil
            VTDecompressionSessionCreate(allocator: nil, formatDescription: format!, decoderSpecification: nil,
                                         imageBufferAttributes: nil, outputCallback: nil, decompressionSessionOut: &session)
        }
        var framed = Data()
        for unit in units where ![7, 8].contains(unit[0] & 0x1F) {
            withUnsafeBytes(of: UInt32(unit.count).bigEndian) { framed.append(contentsOf: $0) }
            framed.append(unit)
        }
        guard let session, let format, let block = try? CMBlockBuffer(length: framed.count) else { return }
        try? framed.withUnsafeBytes { try block.replaceDataBytes(with: $0) }
        var sample: CMSampleBuffer?
        var size = framed.count
        CMSampleBufferCreateReady(allocator: nil, dataBuffer: block, formatDescription: format, sampleCount: 1,
                                  sampleTimingEntryCount: 0, sampleTimingArray: nil, sampleSizeEntryCount: 1,
                                  sampleSizeArray: &size, sampleBufferOut: &sample)
        guard let sample else { return }
        VTDecompressionSessionDecodeFrame(session, sampleBuffer: sample, flags: [], infoFlagsOut: nil) { [weak self] status, _, picture, _, _ in
            guard status == noErr, let picture else { return }
            self?.sizes.append(CGSize(width: CVPixelBufferGetWidth(picture), height: CVPixelBufferGetHeight(picture)))
        }
        VTDecompressionSessionWaitForAsynchronousFrames(session)
    }
}

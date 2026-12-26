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
        var spares: [Data] { messages.filter { $0.0 == CameraMessage.spare }.map(\.1) }
        var states: [Data] { messages.filter { $0.0 == CameraMessage.state }.map(\.1) }
        func forget() { lock.withLock { heard = [] } }
    }

    private let pc = PC()
    private var source = TestCamera()
    private var status = AVAuthorizationStatus.authorized
    private var asked = 0

    private func model(silence: Duration = .seconds(60), settling: Duration = .zero, darkness: Duration = .seconds(60),
                       absence: Duration = .seconds(60), isOnTheScreen: @escaping () -> Bool = { true }, source: CameraSource? = nil) -> CameraModel {
        let access = CameraModel.Access(status: { self.status }, request: {
            self.asked += 1
            self.status = .authorized
            return true
        })
        let model = CameraModel(access: access, silence: silence, settling: settling, darkness: darkness, absence: absence, isOnTheScreen: isOnTheScreen) { source ?? self.source }
        model.connected(to: "STUDIO-PC", send: pc.gets)
        return model
    }

    override func tearDown() {
        StaysAwake.forCamera = false
        UserDefaults.standard.removeObject(forKey: "cameraForCalls")
    }

    private func wanted(_ wish: UInt32, _ height: UInt16 = 720, program: String = "Größer", other question: UInt32 = 0, refused: Bool = false) -> Data {
        func bytes(_ value: some FixedWidthInteger) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }
        let other = question == 0 ? "" : "Another"
        var body = bytes(wish)
        body.append(bytes(height))
        body.append(UInt8(program.utf8.count))
        body.append(contentsOf: program.utf8)
        body.append(bytes(question))
        body.append(refused ? 1 : 0)
        body.append(UInt8(other.utf8.count))
        body.append(contentsOf: other.utf8)
        return body
    }

    /// What the PC heard last about another program.
    private var otherAnswer: CameraState.Other? {
        guard let state = pc.states.last, state.count == 15 else { return nil }
        let question = state.dropFirst(10).prefix(4).reversed().reduce(0) { $0 << 8 | UInt32($1) }
        return question == 0 ? nil : CameraState.Other(question: question, maySee: state.last == 1)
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
        for kind in UInt8(0x60)...0x6F { model.heard(kind, Data([3, 0, 0, 0, 1, 0, 0] + [UInt8](repeating: 0, count: 9) + [1])) }
        XCTAssertEqual(model.phase, .asking)
        model.heard(CameraMessage.wanted, wanted(7))
        XCTAssertEqual(model.phase, .asking)
        XCTAssertEqual(model.program, "Größer", "for the question")
        XCTAssertEqual(pc.states.last, CameraState(wish: 7, doing: .asking, side: .front, epoch: 0).body)
        XCTAssertTrue(pc.pieces.isEmpty)

        model.start(.back)
        await wait("the camera") { model.isOn }
        XCTAssertEqual(model.phase, .on(.back, limit: nil))
        await wait("pictures") { pc.pieces.count > 20 }
        XCTAssertFalse(pc.spares.isEmpty)
        XCTAssertEqual(asked, 0)
    }

    func testNothingIsSentAfterTheEnd() async {
        let ends: [(String, (CameraModel) -> Void)] = [
            ("Stop", { $0.stop() }),
            ("the program let go", { $0.heard(CameraMessage.wanted, Data(count: 13)) }),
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

    /// The PC says anything, in any order, and the person taps in between.
    /// The camera only runs after a yes to this very wish.
    func testNothingElseStartsIt() async {
        for _ in 0..<40 {
            let model = model()
            var (wish, yes) = (UInt32(0), UInt32(0))
            for _ in 0..<60 {
                switch Int.random(in: 0..<11) {
                case 0...3:
                    let new = UInt32.random(in: 0...3)
                    model.heard(CameraMessage.wanted, wanted(new, [0, 480, 1080, .max].randomElement()!))
                    if new != wish { (wish, yes) = (new, 0) }
                case 4:
                    let body = Data((0..<Int.random(in: 0...40)).map { _ in .random(in: 0...3) })
                    model.heard([0x5F, 0x60, 0x62, 0x63, 0x64, 0x65, 0x70].randomElement()!, body)
                case 5:
                    model.stop()
                    yes = 0
                case 6:
                    model.disconnected()
                    model.connected(to: "STUDIO-PC", send: pc.gets)
                    (wish, yes) = (0, 0)
                case 7: model.ask()
                case 8:
                    model.isSwitchedOn.toggle()
                    yes = 0
                default:
                    if model.phase == .asking { yes = wish }
                    model.start(.front)
                }
                if model.phase.isFilming { XCTAssert(yes == wish && wish != 0) }
                if Bool.random() { await Task.yield() }
            }
            model.disconnected()
        }
    }

    func testSwitchedOffNobodyIsAsked() async {
        let model = model()
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the camera") { model.isOn }
        model.isSwitchedOn = false
        XCTAssertEqual(model.phase, .idle)
        let off = { CameraState(wish: $0, doing: .switchedOff, side: .front, epoch: 0).body }
        XCTAssertEqual(pc.states.last, off(1))
        for wish in UInt32(1)...2 { model.heard(CameraMessage.wanted, wanted(wish)) }
        model.ask()
        model.start(.front)
        XCTAssertEqual(model.phase, .idle)
        XCTAssertEqual(pc.states.last, off(2))
        XCTAssertFalse(self.model().isSwitchedOn, "the next time too")
        model.isSwitchedOn = true
        XCTAssertEqual(model.phase, .asking)
    }

    /// iPadOS asks, and before the answer the connection drops and comes back.
    func testALatePermissionStartsNothing() async {
        status = .notDetermined
        let (answers, answer) = AsyncStream<Void>.makeStream()
        var isAnswered = false
        let access = CameraModel.Access(status: { self.status }, request: {
            for await _ in answers { break }
            self.status = .authorized
            isAnswered = true
            return true
        })
        let model = CameraModel(access: access, silence: .seconds(60), settling: .zero) { self.source }
        model.connected(to: "STUDIO-PC", send: pc.gets)
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        model.disconnected()
        model.connected(to: "STUDIO-PC", send: pc.gets)
        model.heard(CameraMessage.wanted, wanted(1))
        answer.yield()
        await wait("the answer") { isAnswered }
        try? await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(model.phase, .asking)
        XCTAssertTrue(pc.pieces.isEmpty)
    }

    /// Of a large picture most pieces still wait when Stop is tapped.
    func testStopHoldsBackWhatWaits() async throws {
        let (camera, pc) = (SlowCamera(), pc)
        camera.mayGoOn.signal()
        let mayGoOn = DispatchSemaphore(value: 0)
        let feed = CameraFeed(source: camera, send: { kind, body in
            pc.gets(kind, body)
            // After the first group everything else waits.
            if pc.messages.count == 1 { camera.queue?.async { mayGoOn.wait() } }
        }, onEvent: { _ in })
        feed.start(.front, wanted: 1080)
        await wait("the camera") { camera.did == ["begins"] }
        // Noise makes many pieces.
        let noise = try XCTUnwrap(TestCamera.picture(width: 1920, height: 1080, count: 1))
        CVPixelBufferLockBaseAddress(noise, [])
        arc4random_buf(CVPixelBufferGetBaseAddressOfPlane(noise, 0)!, CVPixelBufferGetBytesPerRowOfPlane(noise, 0) * 200)
        CVPixelBufferUnlockBaseAddress(noise, [])
        var count: Int64 = 0
        await wait("the first pieces") {
            count += 1
            let time = CMTime(value: count, timescale: 30)
            camera.queue?.async { camera.onPicture?(noise, time) }
            return !pc.messages.isEmpty
        }
        // The next group is due.
        try await Task.sleep(for: .milliseconds(50))
        let sent = pc.messages.count
        feed.stop()
        mayGoOn.signal()
        await wait("the end") { camera.did == ["begins", "ends"] }
        XCTAssertEqual(pc.messages.count, sent)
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

    /// iPadOS says that the camera runs, and no picture comes any more.
    func testACameraThatStopsGivingPicturesIsStartedAgain() async {
        let camera = StallingCamera(stallsAgain: false)
        let model = model(darkness: .seconds(4), source: camera)
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the end of the pictures") { camera.hasStalled }
        await wait("the camera to start again") { camera.restarts == 1 }
        pc.forget()
        await wait("pictures again") { self.pc.pieces.count > 30 }
        XCTAssertEqual(model.phase, .on(.front, limit: nil))
        // It stays on for longer than a dark one would.
        try? await Task.sleep(for: .seconds(5))
        XCTAssertEqual(model.phase, .on(.front, limit: nil))
        XCTAssertEqual(camera.restarts, 1)
        model.stop()
    }

    /// Nor does that wait for the main thread, which may wait for the camera.
    func testItIsStartedAgainWhileNothingOnTheScreenMoves() async {
        let camera = StallingCamera(stallsAgain: false)
        let model = model(source: camera)
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the end of the pictures") { camera.hasStalled }
        let end = Date() + 30
        while camera.restarts == 0, Date() < end { usleep(5000) }
        XCTAssertEqual(camera.restarts, 1)
        model.stop()
    }

    /// Then it is off after a while, and says why. Nobody has to wait for the
    /// PC, which can't.
    func testACameraThatStopsForGoodEnds() async {
        let camera = StallingCamera(stallsAgain: true)
        let model = model(darkness: .seconds(4), source: camera)
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the end of the pictures") { camera.hasStalled }
        let stalled = ContinuousClock.now
        await wait("the end") { !model.phase.isFilming }
        XCTAssertEqual(model.phase, .off(.ended(.noPicture)))
        XCTAssertEqual(camera.restarts, 1)
        XCTAssertLessThan(ContinuousClock.now - stalled, .seconds(20))
        XCTAssertTrue(pc.states.contains(CameraState(wish: 1, doing: .noPicture, side: .front, epoch: 0).body))
    }

    /// iPadOS holds the camera back, for example while the app moves to a
    /// device's other screen. Nothing is wrong with it, so it goes on.
    func testACameraThatIsHeldBackForAMomentGoesOn() async {
        let camera = HeldCamera()
        let model = model(darkness: .milliseconds(500), source: camera)
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the camera") { model.isOn }
        camera.hold(true)
        // The program takes more now, which waits.
        model.heard(CameraMessage.wanted, wanted(1, 1080))
        // Longer than a camera without pictures would have.
        try? await Task.sleep(for: .seconds(2.5))
        XCTAssertEqual(model.phase, .on(.front, limit: nil))
        XCTAssertEqual(camera.restarts, 0)
        pc.forget()
        camera.hold(false)
        await wait("pictures again") { self.pc.pieces.count > 30 }
        model.heard(CameraMessage.wanted, wanted(1, 1080))
        XCTAssertEqual(model.phase, .on(.front, limit: nil))
        XCTAssertEqual(camera.restarts, 0)
        model.stop()
    }

    /// Then the app has left, and it is as if the person had stopped it.
    func testACameraThatIsHeldBackForLongIsOff() async {
        let camera = HeldCamera()
        let model = model(absence: .milliseconds(300), source: camera)
        model.heard(CameraMessage.wanted, wanted(1))
        model.start(.front)
        await wait("the camera") { model.isOn }
        camera.hold(true)
        await wait("the end") { !model.phase.isFilming }
        XCTAssertEqual(model.phase, .off(.stopped))
        await wait("the camera's end") { camera.isStopped }
        pc.forget()
        camera.hold(false)
        try? await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(model.phase, .off(.stopped), "it doesn't come back unasked")
        XCTAssertTrue(pc.pieces.isEmpty)
    }

    /// Nobody would see that it runs.
    func testACameraDoesNotGoOnBehindAnotherApp() async {
        for leavesAtOnce in [true, false] {
            let camera = HeldCamera()
            var isOnTheScreen = true
            let model = model(isOnTheScreen: { isOnTheScreen }, source: camera)
            model.heard(CameraMessage.wanted, wanted(1))
            model.start(.front)
            await wait("the camera") { model.isOn }
            if leavesAtOnce { isOnTheScreen = false }
            camera.hold(true)
            if !leavesAtOnce {
                try? await Task.sleep(for: .milliseconds(200))
                XCTAssertTrue(model.isOn)
                isOnTheScreen = false
                camera.hold(false)
            }
            await wait("the end") { !model.phase.isFilming }
            XCTAssertEqual(model.phase, .off(.stopped))
        }
    }

    /// The notifications of iPadOS, made up.
    func testAnInterruptionHoldsTheCameraBackOrEndsIt() throws {
        let camera = DeviceCamera()
        let queue = DispatchQueue(label: "test")
        var heard: [String] = []
        camera.onHeld = { heard.append("held \($0)") }
        camera.onEnd = { heard.append("\($0)") }
        camera.watch(on: queue)
        let session = try XCTUnwrap(camera.preview?.session)
        func post(_ name: Notification.Name, _ info: [String: Any] = [:]) {
            NotificationCenter.default.post(name: name, object: session, userInfo: info)
            queue.sync {}
        }
        func interrupts(_ reason: AVCaptureSession.InterruptionReason) {
            post(AVCaptureSession.wasInterruptedNotification, [AVCaptureSessionInterruptionReasonKey: reason.rawValue])
        }
        interrupts(.videoDeviceNotAvailableInBackground)
        post(AVCaptureSession.interruptionEndedNotification)
        interrupts(.videoDeviceInUseByAnotherClient)
        interrupts(.videoDeviceNotAvailableWithMultipleForegroundApps)
        interrupts(.videoDeviceNotAvailableDueToSystemPressure)
        post(AVCaptureSession.runtimeErrorNotification, [AVCaptureSessionErrorKey: NSError(domain: AVFoundationErrorDomain, code: -11819)])
        XCTAssertEqual(heard, ["held true", "held false", "noCamera", "notAlone", "tooWarm", "noCamera"])
    }

    /// What happened, and the way back to the question where nothing else
    /// shows one.
    func testWithoutAPictureItSaysSoAndOffersTheCameraAgain() throws {
        for overPicture in [true, false] {
            let notice = try XCTUnwrap(CameraNotice(from: .on(.front, limit: nil), to: .off(.ended(.noPicture)), overPicture: overPicture))
            XCTAssertEqual(notice.words, L("No picture came from the camera, so it is off."))
            XCTAssertEqual(notice.offersAgain, overPicture)
            XCTAssertFalse(notice.asksAgain)
        }
    }

    func testTheDiagnosticsSayWhyTheCameraStopped() {
        let error = NSError(domain: AVFoundationErrorDomain, code: -11819)
        XCTAssertEqual(DeviceCamera.words(Notification(name: AVCaptureSession.runtimeErrorNotification, userInfo: [AVCaptureSessionErrorKey: error])),
                       "runtime error domain=AVFoundationErrorDomain code=-11819")
        XCTAssertEqual(DeviceCamera.words(Notification(name: AVCaptureSession.wasInterruptedNotification, userInfo: [AVCaptureSessionInterruptionReasonKey: 1])),
                       "interrupted reason=1")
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

    /// The camera runs on while the person decides about a program that joined.
    func testAnotherProgramHasAQuestionOfItsOwn() async {
        let model = model()
        model.heard(CameraMessage.wanted, wanted(1, other: 2))
        XCTAssertNil(model.asksAbout, "the camera is off")
        model.start(.front)
        await wait("the camera") { model.isOn }
        for (question, maySee) in [(UInt32(3), false), (4, true)] {
            model.heard(CameraMessage.wanted, wanted(1, other: question))
            XCTAssertEqual(model.asksAbout, CameraWanted.Other(question: question, program: "Another"))
            XCTAssertNotEqual(otherAnswer?.question, question)
            model.answerOther(maySee: maySee)
            XCTAssertNil(model.asksAbout)
            XCTAssertTrue(model.isOn)
            XCTAssertEqual(otherAnswer, CameraState.Other(question: question, maySee: maySee))
            // The PC hasn't heard the answer yet.
            model.heard(CameraMessage.wanted, wanted(1, other: question))
            XCTAssertNil(model.asksAbout, "not asked twice")
            XCTAssertNil(model.hiddenBy)
            guard !maySee else { continue }
            // The camera is on, and no program sees it.
            model.heard(CameraMessage.wanted, wanted(1, other: question, refused: true))
            XCTAssertNil(model.asksAbout)
            XCTAssertEqual(model.hiddenBy?.program, "Another")
            model.heard(CameraMessage.wanted, wanted(1))
            XCTAssertNil(model.hiddenBy)
        }
        // It is gone before there was an answer.
        model.heard(CameraMessage.wanted, wanted(1, other: 5))
        model.heard(CameraMessage.wanted, wanted(1))
        XCTAssertNil(model.asksAbout)
        model.heard(CameraMessage.wanted, wanted(1, other: 6))
        model.stop()
        XCTAssertNil(model.asksAbout)
        XCTAssertEqual(model.phase, .off(.stopped))
    }

    func testAnotherQuestionThatJustCameTakesNoTap() async {
        let model = model(settling: .seconds(1))
        model.heard(CameraMessage.wanted, wanted(1))
        await wait("the first question") {
            model.start(.front)
            return model.isOn
        }
        model.heard(CameraMessage.wanted, wanted(1, other: 2))
        model.answerOther(maySee: true)
        XCTAssertNotNil(model.asksAbout)
        await wait("the answer") {
            model.answerOther(maySee: true)
            return model.asksAbout == nil
        }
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

    /// From the deck to the screen and back at once: the first deck leaves
    /// after the second one is there.
    func testTheDeckKeepsTheDeviceAwakeUntilTheLastOneIsGone() {
        StaysAwake.forPicture = false
        let (first, second) = (UUID(), UUID())
        StaysAwake.forDeck(first, true)
        StaysAwake.forDeck(second, true)
        StaysAwake.forDeck(first, false)
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled)
        StaysAwake.forDeck(second, false)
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

    /// With a group's spare piece and all but one of its pieces the last is there.
    func testASparePieceStandsInForAnyOfItsGroup() {
        var sender = CameraSender(epoch: 1)
        let pieces = sender.pieces(of: Data((0..<19_000).map { UInt8(truncatingIfNeeded: $0 * 7) }), isWhole: false, time: 5)
        let spares = CameraSender.spares(of: pieces)
        XCTAssertEqual([pieces.count, spares.count], [18, 3])
        for lost in pieces.indices {
            var sum = [UInt8](spares[lost % 3].dropFirst(CameraPiece.headerSize))
            for other in stride(from: lost % 3, to: 18, by: 3) where other != lost {
                let payload = pieces[other].dropFirst(CameraPiece.headerSize)
                let length = [UInt8(payload.count & 0xFF), UInt8(payload.count >> 8)]
                for (index, byte) in (length + payload).enumerated() { sum[index] ^= byte }
            }
            let length = Int(sum[0]) | Int(sum[1]) << 8
            XCTAssertEqual(Data(sum[2...].prefix(length)), pieces[lost].dropFirst(CameraPiece.headerSize))
        }
        XCTAssertTrue(CameraSender.spares(of: []).isEmpty)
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
        XCTAssertEqual(bodies.count, 6)

        let piece = CameraPiece(epoch: 3, picture: 0x0102_0304, piece: 2, pieces: 9, isWhole: true, time: 0x1122_3344_5566)
        var body = piece.body(Data([7, 8, 9]))
        body[0] |= CameraPiece.again
        XCTAssertEqual(body, bodies["60"])
        XCTAssertEqual(CameraWanted(bodies["61"]!), CameraWanted(wish: 258, height: 720, program: "Größer", other: .init(question: 259, isRefused: true, program: "Más")))
        XCTAssertEqual(CameraState(wish: 258, doing: .on, side: .back, epoch: 3, other: .init(question: 259, maySee: true)).body, bodies["62"])
        XCTAssertEqual(CameraMissing(bodies["63"]!), CameraMissing(epoch: 3, picture: 515, pieces: 9, missing: [0, 4, 8]))
        XCTAssertEqual(CameraReport(bodies["64"]!), CameraReport(epoch: 3, newest: 515, received: 0x11170, missed: 300, needsWholePicture: true))
        let pieces = [Data([1, 2, 3, 4]), Data([5, 6, 7, 8]), Data([9])].enumerated().map { index, payload in
            CameraPiece(epoch: 3, picture: 0x0102_0304, piece: UInt16(index), pieces: 3, isWhole: true, time: 0x1122_3344_5566).body(payload)
        }
        XCTAssertEqual(CameraSender.spares(of: pieces), [bodies["65"]])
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
    var onHeld: ((Bool) -> Void)?
    let preview: CameraPreviewLayer? = nil
    let mayGoOn = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var log: [String] = []
    private(set) var queue: DispatchQueue?
    var did: [String] { lock.withLock { log } }

    func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool {
        self.queue = queue
        lock.withLock { log.append("begins") }
        mayGoOn.wait()
        return true
    }

    func restart() -> Bool { true }
    func stop() { lock.withLock { log.append("ends") } }
}

/// The system can hold its pictures back.
private final class HeldCamera: CameraSource, @unchecked Sendable {
    var onPicture: ((CVPixelBuffer, CMTime) -> Void)? {
        get { pictures.onPicture }
        set { pictures.onPicture = newValue }
    }
    var onEnd: ((CameraFeed.End) -> Void)?
    var onHeld: ((Bool) -> Void)?
    let preview: CameraPreviewLayer? = nil
    private let pictures = TestCamera()
    private let lock = NSLock()
    private var queue: DispatchQueue?
    private var (started, stopped) = (0, false)

    var restarts: Int { lock.withLock { started } }
    var isStopped: Bool { lock.withLock { stopped } }

    func hold(_ isHeld: Bool) {
        lock.withLock { queue }?.async { [self] in
            pictures.isDark = isHeld
            onHeld?(isHeld)
        }
    }

    func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool {
        lock.withLock { self.queue = queue }
        // As the system does while it holds the camera back.
        return pictures.start(side, lines: lines, on: queue) && !pictures.isDark
    }

    func restart() -> Bool {
        lock.withLock { started += 1 }
        return true
    }

    func stop() {
        pictures.stop()
        lock.withLock { stopped = true }
    }
}

/// Gives a few pictures and then none, and says that it runs.
private final class StallingCamera: CameraSource, @unchecked Sendable {
    var onPicture: ((CVPixelBuffer, CMTime) -> Void)?
    var onEnd: ((CameraFeed.End) -> Void)?
    var onHeld: ((Bool) -> Void)?
    let preview: CameraPreviewLayer? = nil
    private let pictures = TestCamera()
    private let stallsAgain: Bool
    private let lock = NSLock()
    private var left = 3
    private var started = 0

    init(stallsAgain: Bool) { self.stallsAgain = stallsAgain }

    var hasStalled: Bool { lock.withLock { left < 0 } }
    var restarts: Int { lock.withLock { started } }

    func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool {
        pictures.onPicture = { [weak self] picture, time in
            guard let self else { return }
            let gives = lock.withLock {
                self.left -= 1
                return self.left >= 0
            }
            if gives { onPicture?(picture, time) }
        }
        return pictures.start(side, lines: lines, on: queue)
    }

    func restart() -> Bool {
        lock.withLock {
            started += 1
            if !stallsAgain { left = .max }
        }
        return true
    }

    func stop() { pictures.stop() }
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

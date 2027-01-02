import XCTest
@testable import EternalMonitor

/// How many pictures a second this iPad asks the PC for.
@MainActor
final class FrameRateTests: XCTestCase {
    override func setUp() async throws {
        let saved = ["targetFPS", "allowUSB", "drawingMode"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(false, forKey: "drawingMode")
        UserDefaults.standard.removeObject(forKey: "targetFPS")
        addTeardownBlock { @MainActor in
            for (key, value) in saved { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    func testQueuedCallbacksMeasureDecodeTime() {
        // Deliver the entire backlog in a single turn, as on a busy device.
        for fps in [30, 60, 120] {
            var counter = FPSCounter()
            for frame in 1...(fps * 25) {
                counter.tick(at: Double(frame) / Double(fps))
            }
            XCTAssertEqual(counter.rate(at: 25), Double(fps))
            XCTAssertEqual(counter.rate(at: 25.5), Double(fps / 2))
            XCTAssertEqual(counter.rate(at: 26), 0)
            counter.tick(at: 90)
            XCTAssertEqual(counter.rate(at: 90), 1)
        }
    }

    func testTheOneSecondWindowCountsEachFrameOnce() {
        var counter = FPSCounter()
        for time in [1.0, 1.5, 2.0] { counter.tick(at: time) }
        XCTAssertEqual(counter.rate(at: 2), 2)
        XCTAssertEqual(counter.rate(at: 2.5), 1)
        XCTAssertEqual(counter.rate(at: 3), 0)
    }

    /// Someone who never chose gets Automatic, and a number that was chosen
    /// before there was one stays.
    func testAutomaticIsTheDefaultAndAChosenNumberStays() {
        XCTAssertEqual(AppSettings().targetFPS, FrameRate.automatic)
        for fps in [30, 60, 120] {
            UserDefaults.standard.set(fps, forKey: "targetFPS")
            XCTAssertEqual(AppSettings().targetFPS, fps)
        }
        UserDefaults.standard.set(45, forKey: "targetFPS")
        XCTAssertEqual(AppSettings().targetFPS, FrameRate.automatic)
        AppSettings().targetFPS = 30
        AppSettings().targetFPS = FrameRate.automatic
        XCTAssertEqual(AppSettings().targetFPS, FrameRate.automatic)
    }

    /// Automatic asks for what the screen can do, never more. The PC sends
    /// the lower of that and its own setting.
    func testAutomaticAsksForWhatTheScreenCanDo() {
        let plain = DrawingProfile(enabled: false, isUSB: false)
        XCTAssertEqual(plain.preferredFPS(FrameRate.automatic, maximum: 120), 120)
        XCTAssertEqual(plain.preferredFPS(FrameRate.automatic, maximum: 60), 60)
        XCTAssertEqual(plain.preferredFPS(60, maximum: 120), 60)
        XCTAssertEqual(DrawingProfile(enabled: true, isUSB: true).preferredFPS(FrameRate.automatic, maximum: 120), 120)
    }

    /// What the PC hears when the iPad connects.
    func testThePCHearsTheChoice() async throws {
        for (choice, expected) in [(nil, UIScreen.main.maximumFramesPerSecond), (30, 30)] as [(Int?, Int)] {
            UserDefaults.standard.set(choice, forKey: "targetFPS")
            let host = FakeUDPHost()
            let manager = ConnectionManager()
            manager.connect(host: "127.0.0.1", port: host.port)
            let accepted = await Task.detached { host.acceptSession() }.value
            XCTAssertTrue(accepted, "the iPad never sent HELLO2")
            XCTAssertEqual(host.lastHello.map { Int($0.preferredFPS) }, expected)
            manager.cancel()
        }
    }

    /// The same on a screen that shows 120 pictures a second. A choice made
    /// while connected waits for the next session.
    func testAutomaticAsksAFastScreensPCForAllOfThem() async throws {
        for (choice, expected) in [(nil, 120), (60, 60)] as [(Int?, UInt8)] {
            UserDefaults.standard.set(choice, forKey: "targetFPS")
            let host = FakeUDPHost()
            let manager = ConnectionManager()
            manager.maximumFPS = { _ in 120 }
            manager.connect(host: "127.0.0.1", port: host.port)
            let accepted = await Task.detached { host.acceptSession() }.value
            XCTAssertTrue(accepted, "the iPad never sent HELLO2")
            XCTAssertEqual(host.lastHello?.preferredFPS, expected)
            XCTAssertEqual(host.lastHello?.refreshHz, 120)
            AppSettings().targetFPS = 30
            XCTAssertEqual(manager.sessionFrameRate, choice ?? FrameRate.automatic)
            manager.cancel()
        }
    }
}

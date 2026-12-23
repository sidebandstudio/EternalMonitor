import XCTest
@testable import EternalMonitor

final class WeakWiFiTests: XCTestCase {
    /// When the words come and go, asked four times a second for pictures
    /// `late(second)` ms late and answers after `answers` ms.
    private func changes(over seconds: Double, answers: Double = 900, late: (Double) -> Double) -> [Double] {
        var wifi = WeakWiFi(), changes: [Double] = []
        for now in stride(from: 0, to: seconds, by: 0.25) {
            let shown = wifi.shows
            wifi.hears(lateMs: late(now), answerMs: answers, now: now)
            if wifi.shows != shown { changes.append(now) }
        }
        return changes
    }

    func testLateForTwoSecondsSaysSoAndInTimeForTwoTakesItBack() {
        XCTAssertEqual(changes(over: 60) { (10..<20).contains($0) ? 900 : 12 }, [12, 22])
    }

    func testAShortHoldAndASmallDelaySayNothing() {
        XCTAssertEqual(changes(over: 60) { (10..<11.75).contains($0) ? 1700 : 12 }, [])
        XCTAssertEqual(changes(over: 60) { _ in 480 }, [])
        // Every ten seconds a hold of a second.
        XCTAssertEqual(changes(over: 60) { $0.truncatingRemainder(dividingBy: 10) < 1 ? 1000 : 12 }, [])
    }

    func testTheWordsStayWhileTheDelayComesAndGoes() {
        XCTAssertEqual(changes(over: 60) { second in
            guard (10..<30).contains(second) else { return 12 }
            return second.truncatingRemainder(dividingBy: 3) < 2.25 ? 1200 : 60
        }, [14, 31.25])
    }

    func testAPCThatIsSlowItselfIsNotTheWiFi() {
        XCTAssertEqual(changes(over: 60, answers: 9) { _ in 900 }, [])
    }

    @MainActor
    func testTheCableNeverSaysSo() {
        let manager = ConnectionManager()
        manager.state = .connected
        var now = 0.0
        func late(seconds: Double, over link: String) -> [Bool] {
            manager.transportMode = link
            return stride(from: 0, to: seconds, by: 0.25).map { _ in
                now += 0.25
                manager.noteDelay(lateMs: 900, answerMs: 900, now: now)
                return manager.wifiIsWeak
            }
        }
        XCTAssertEqual(late(seconds: 10, over: "USB"), Array(repeating: false, count: 40))
        XCTAssertEqual(late(seconds: 3, over: "WiFi").last, true)
        // The cable goes in while the words show.
        XCTAssertEqual(late(seconds: 10, over: "USB"), Array(repeating: false, count: 40))
        XCTAssertEqual(late(seconds: 1, over: "WiFi").last, false)
    }

    func testAnAnswerThatStaysAwayIsLateAsWell() {
        var clock = ControlChannel.ClockSnapshot(offsetUs: 0, rttUs: 3000)
        XCTAssertEqual(clock.answersAfterMs(nowUs: 5_000_000), 0)
        clock.lastRttUs = 8000
        XCTAssertEqual(clock.answersAfterMs(nowUs: 5_000_000), 8)
        clock.askedUs = 4_300_000
        XCTAssertEqual(clock.answersAfterMs(nowUs: 5_000_000), 700)
    }
}

import SwiftUI
import XCTest
@testable import EternalMonitor

/// When somebody is asked for a GitHub star. The same rules as on the
/// computer (`host/src/star.rs`), three days later.
final class StarAskTests: XCTestCase {
    private func defaults() -> UserDefaults {
        let name = "StarAskTests-\(UUID().uuidString)"
        addTeardownBlock { UserDefaults.standard.removePersistentDomain(forName: name) }
        return UserDefaults(suiteName: name)!
    }

    /// `days` days with a long stream, the last of them `last`.
    private func used(_ days: Int, last: Int, in store: UserDefaults) -> StarAsk {
        var ask = StarAsk(defaults: store)
        for day in (last + 1 - days)...last { ask.streamed(for: 300, on: day) }
        return ask
    }

    func testADayCountsOnceWithAStreamOfFiveMinutes() {
        let store = defaults()
        var ask = StarAsk(defaults: store)
        ask.streamed(for: 299, on: 100)
        XCTAssertEqual(ask.kept.days, 0)
        ask.streamed(for: 300, on: 100)
        ask.streamed(for: 3600, on: 100)
        XCTAssertEqual(ask.kept.days, 1)
        ask.streamed(for: 301, on: 101)
        XCTAssertEqual(ask.kept.days, 2)
        // The count survives a relaunch.
        XCTAssertEqual(StarAsk(defaults: store).kept, ask.kept)
    }

    func testADayIsTheOneOnTheWall() {
        let at = Date(timeIntervalSince1970: 1_798_156_800) // 2026-12-25 00:00 in London
        XCTAssertEqual(StarAsk.day(of: at, in: TimeZone(identifier: "UTC")!), 20261225)
        XCTAssertEqual(StarAsk.day(of: at, in: TimeZone(identifier: "America/New_York")!), 20261224)
        XCTAssertEqual(StarAsk.day(of: at.addingTimeInterval(-1), in: TimeZone(identifier: "UTC")!), 20261224)
    }

    func testItAsksFromTheSixthDayAndOnlyOnADayThatCounts() {
        XCTAssertFalse(used(5, last: 105, in: defaults()).due(on: 105, feedbackDue: false))
        let ask = used(6, last: 106, in: defaults())
        XCTAssertTrue(ask.due(on: 106, feedbackDue: false))
        XCTAssertFalse(ask.due(on: 107, feedbackDue: false), "nothing long today")
        XCTAssertTrue(used(30, last: 130, in: defaults()).due(on: 130, feedbackDue: false), "it can wait")
    }

    func testNotNowIsAskedOnceMoreAfterTenFurtherDays() {
        let store = defaults()
        var ask = used(6, last: 106, in: store)
        ask.asked(on: 106)
        XCTAssertFalse(ask.due(on: 106, feedbackDue: false), "on screen already")
        ask.notNow()
        ask = StarAsk(defaults: store)
        for day in 107...115 {
            ask.streamed(for: 300, on: day)
            XCTAssertFalse(ask.due(on: day, feedbackDue: false), "\(day)")
        }
        ask.streamed(for: 300, on: 116)
        XCTAssertTrue(ask.due(on: 116, feedbackDue: false))
        ask.asked(on: 116)
        ask.notNow()
        for day in 117...200 {
            ask.streamed(for: 300, on: day)
            XCTAssertFalse(ask.due(on: day, feedbackDue: false), "never a third time: \(day)")
        }
    }

    func testAQuestionThatWentByItselfIsNoAnswerButOneOfTheTwo() {
        var ask = used(6, last: 106, in: defaults())
        ask.asked(on: 106)
        XCTAssertFalse(ask.due(on: 106, feedbackDue: false), "not twice on one day")
        ask.streamed(for: 300, on: 107)
        XCTAssertTrue(ask.due(on: 107, feedbackDue: false), "no ten days for that")
        ask.asked(on: 107)
        ask.streamed(for: 300, on: 108)
        XCTAssertFalse(ask.due(on: 108, feedbackDue: false))
    }

    func testWhoeverTappedTheStarOrAnsweredTheOldCardIsNeverAsked() {
        let store = defaults()
        var ask = used(6, last: 106, in: store)
        ask.tap()
        XCTAssertTrue(ask.tapped)
        XCTAssertFalse(ask.due(on: 106, feedbackDue: false))
        XCTAssertFalse(StarAsk(defaults: store).due(on: 106, feedbackDue: false))
        for key in [StarAsk.tappedKey, StarAsk.closedKey] {
            let store = defaults()
            store.set(true, forKey: key)
            XCTAssertFalse(used(6, last: 106, in: store).due(on: 106, feedbackDue: false), key)
        }
    }

    func testTheFeedbackQuestionGoesFirstAndHasItsDay() {
        var ask = used(6, last: 106, in: defaults())
        XCTAssertFalse(ask.due(on: 106, feedbackDue: true))
        ask.feedbackSeen(on: 106)
        XCTAssertFalse(ask.due(on: 106, feedbackDue: false))
        ask.streamed(for: 300, on: 107)
        XCTAssertTrue(ask.due(on: 107, feedbackDue: false))
    }

    func testAnythingAroundItKeepsItAway() {
        XCTAssertTrue(StarAround().isCalm)
        let around: [WritableKeyPath<StarAround, Bool>] =
            [\.elsewhere, \.connection, \.firstStart, \.update, \.news, \.notice, \.open]
        for path in around {
            var now = StarAround()
            now[keyPath: path] = true
            XCTAssertFalse(now.isCalm, "\(path)")
        }
    }

    /// The card comes only once it is known that it lies on nothing.
    func testNothingFitsBeforeItIsMeasured() {
        XCTAssertNil(StarAsk.fits(top: nil, pageEnd: nil))
        XCTAssertNil(StarAsk.fits(top: 900, pageEnd: nil))
        XCTAssertNil(StarAsk.fits(top: nil, pageEnd: 700))
        XCTAssertEqual(StarAsk.fits(top: 900, pageEnd: 896), true)
        XCTAssertEqual(StarAsk.fits(top: 900, pageEnd: 897), false)
    }

    /// A page never says that it ends anywhere but where it does, also not
    /// while it is laid out for the first time.
    @MainActor
    func testAPageSaysItsEndAtOnce() async throws {
        final class Heard { var ends: [CGFloat?] = [], last: CGFloat = 0 }
        for (tall, high) in [(300.0, 1100.0), (900, 1100), (900, 500)] {
            let heard = Heard()
            let page = ConnectPage {
                Color.clear.frame(height: tall)
                    .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).maxY } action: { heard.last = $0 }
            }
            .onPreferenceChange(PageEnd.self) { heard.ends.append($0) }
            let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 700, height: high))
            window.rootViewController = UIHostingController(rootView: page)
            window.isHidden = false
            defer { window.isHidden = true }
            let deadline = Date().addingTimeInterval(5)
            while heard.last == 0 || heard.ends.last != heard.last, Date() < deadline { try await Task.sleep(for: .milliseconds(10)) }
            try await Task.sleep(for: .milliseconds(100))
            XCTAssertEqual(try XCTUnwrap(heard.ends.last ?? nil), heard.last, accuracy: 0.5, "\(tall) on \(high)")
            for case let end? in heard.ends { XCTAssertGreaterThanOrEqual(end, tall, "\(tall) on \(high): \(heard.ends)") }
        }
    }
}

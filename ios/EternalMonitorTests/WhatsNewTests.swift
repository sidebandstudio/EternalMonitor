import XCTest
@testable import EternalMonitor

final class WhatsNewTests: XCTestCase {
    private func release(_ name: String, _ size: String, _ things: String, app: String = "ipad") throws -> WhatsNewRelease {
        try XCTUnwrap(WhatsNewRelease(name: name, data: Data(#"{"size":"\#(size)","things":[\#(things)]}"#.utf8), app: app))
    }

    private let card = #"{"id":"a","kind":"new","for":["ipad"],"scene":"bar","title":{"en":"A"},"text":{"en":"So."}}"#
    private let row = #"{"id":"b","kind":"better","for":["ipad","windows"],"title":{"en":"B"}}"#
    private let fix = #"{"id":"c","kind":"fixed","for":["ipad"],"title":{"en":"C"}}"#
    private let onThePC = #"{"id":"d","kind":"new","for":["windows"],"scene":"desk","title":{"en":"D"},"text":{"en":"So."}}"#

    /// This version's texts are in the app, and every card can be drawn.
    func testThisVersionHasSomethingToSay() {
        let since = WhatsNewSince.after("0.3.8", upTo: "0.4.0")
        XCTAssertTrue((1...5).contains(since.cards.count))
        XCTAssertTrue(since.cards.allSatisfy { $0.kind != .fixed && $0.picture != nil && !$0.detail.isEmpty })
        XCTAssertFalse(since.fixes.isEmpty)
        for release in WhatsNewRelease.all {
            for thing in release.things {
                XCTAssertEqual(thing.title.count, AppLanguage.allCases.count, thing.id)
            }
        }
    }

    func testFixesHaveNoCardAndThePCsThingsStayThere() throws {
        let releases = [try release("0.5.0", "big", [card, row, fix, onThePC].joined(separator: ","))]
        let since = WhatsNewSince.after("0.4.0", upTo: "0.5.0", in: releases)
        XCTAssertEqual(since.cards.map(\.id), ["a"])
        XCTAssertEqual(since.fixes.map(\.id), ["c"])
        XCTAssertEqual(try release("0.5.0", "big", [fix, row, card].joined(separator: ",")).things.grouped.map(\.id), ["a", "b", "c"])
        // What has no card is in All changes only.
        XCTAssertTrue(since.others.isEmpty)
    }

    func testItComesOncePerVersionAndNeverOnANewInstall() throws {
        let releases = [try release("0.4.1", "small", fix), try release("0.4.0", "big", card)]
        func due(_ seen: String?, _ current: String, isNew: Bool = false) -> WhatsNewSince? {
            WhatsNew.due(seen: seen, current: current, isNew: isNew, in: releases)
        }
        XCTAssertNil(due(nil, "0.4.0", isNew: true))
        XCTAssertNil(due("0.4.0", "0.4.0"))
        // 0.3 never kept what it had shown.
        XCTAssertEqual(due(nil, "0.4.0")?.cards.count, 1)
        // A small one has no page.
        XCTAssertEqual(due("0.4.0", "0.4.1")?.cards.count, 0)
        XCTAssertEqual(due("0.4.0", "0.4.1")?.fixes.count, 1)
        // Both, for someone who left one out.
        XCTAssertEqual(due("0.3.9", "0.4.1")?.cards.count, 1)
        XCTAssertEqual(due("0.3.9", "0.4.1")?.fixes.count, 1)
        // Back to an older version.
        XCTAssertEqual(due("0.4.1", "0.4.0")?.isEmpty, true)
        // Settings shows the newest page, and what came after it.
        let latest = WhatsNewSince.latest(upTo: "0.4.1", in: releases)
        XCTAssertEqual(latest.cards.count, 1)
        XCTAssertEqual(latest.fixes.count, 1)
    }

    func testTheNumberOfFixesIsRightInEveryLanguage() {
        XCTAssertEqual(FixesCount.text(1, language: .en), "1 small thing")
        XCTAssertEqual(FixesCount.text(4, language: .en), "4 small things")
        let russian = [1: "one", 2: "few", 5: "many", 11: "many", 21: "one", 22: "few", 112: "many"]
        for (count, form) in russian { XCTAssertEqual(FixesCount.form(count, .ru), form, "\(count)") }
        let arabic = [0: "other", 1: "one", 2: "two", 3: "few", 10: "few", 11: "many", 100: "other", 103: "few"]
        for (count, form) in arabic { XCTAssertEqual(FixesCount.form(count, .ar), form, "\(count)") }
        for language in AppLanguage.allCases {
            for count in [1, 2, 3, 5, 11, 21] {
                let text = FixesCount.text(count, language: language)
                XCTAssertFalse(text.contains("{"), "\(language) \(count)")
                if language != .ar || count > 2 { XCTAssertTrue(text.contains(String(count)), "\(language) \(count)") }
            }
        }
    }
}

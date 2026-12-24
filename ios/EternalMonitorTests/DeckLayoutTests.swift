import XCTest
@testable import EternalMonitor

final class DeckLayoutTests: XCTestCase {
    /// Sound, microphone, player and three programs, as a computer starts.
    private let usual = [2, 1, 3, 1, 1, 1]
    private let full = [Int](repeating: 1, count: 12)
    /// What the header and the edges leave of each screen.
    private let rooms: [(name: String, size: CGSize, isPhone: Bool)] = [
        ("iPad 11, upright", .init(width: 834, height: 1114), false), ("iPad 11, side", .init(width: 1210, height: 738), false),
        ("iPad 13, upright", .init(width: 1032, height: 1280), false), ("iPad 13, side", .init(width: 1376, height: 936), false),
        ("iPad mini, upright", .init(width: 744, height: 1037), false), ("iPad mini, side", .init(width: 1133, height: 648), false),
        ("half an iPad", .init(width: 600, height: 738), false),
        ("iPhone", .init(width: 402, height: 726), true), ("iPhone, side", .init(width: 750, height: 329), true),
        ("small iPhone", .init(width: 375, height: 595), true), ("small iPhone, side", .init(width: 667, height: 303), true),
        ("Duo open", .init(width: 626, height: 808), true), ("Duo closed", .init(width: 400, height: 508), true),
    ]

    private func best(_ pages: [[Int]], _ room: (name: String, size: CGSize, isPhone: Bool), largeKeys: Bool = false) -> DeckLayout {
        DeckLayout.best(for: pages, in: room.size, lowest: room.isPhone ? 96 : 76, largeKeys: largeKeys)
    }

    private func each(_ layout: DeckLayout, _ room: CGSize) -> CGSize {
        guard layout.shown == 2 else { return room }
        return layout.isBeside ? CGSize(width: room.width / 2, height: room.height) : CGSize(width: room.width, height: room.height / 2)
    }

    func testTheKeysFillEveryScreen() {
        for room in rooms {
            for pages in [[usual], [usual, full]] {
                let layout = best(pages, room), page = each(layout, room.size)
                XCTAssertLessThanOrEqual(layout.size.width, page.width, room.name)
                XCTAssertLessThanOrEqual(layout.size.height, page.height, room.name)
                let filled = layout.size.width * layout.size.height / (page.width * page.height)
                XCTAssertGreaterThan(filled, 0.8, "\(room.name): \(layout)")
                // Keys, not bars.
                let shape = layout.cell.width / layout.cell.height
                XCTAssertTrue((0.68...1.31).contains(shape), "\(room.name): \(layout.cell)")
            }
        }
    }

    func testTwoPagesShowWhereTheirKeysStayLarge() {
        for room in rooms {
            let layout = best([usual, full], room)
            let isPad = !room.isPhone || room.name == "Duo open"
            XCTAssertEqual(layout.shown, isPad ? 2 : 1, room.name)
            if isPad { XCTAssertEqual(layout.isBeside, room.size.width > room.size.height, room.name) }
            XCTAssertGreaterThanOrEqual(min(layout.cell.width, layout.cell.height), isPad ? 104 : 94, room.name)
            XCTAssertEqual(best([usual], room).shown, 1, room.name)
            let large = best([usual, full], room, largeKeys: true)
            XCTAssertEqual(large.shown, 1, room.name)
            XCTAssertGreaterThanOrEqual(large.cell.width, layout.cell.width, room.name)
        }
    }

    /// Whatever is on a page, it has room, and so does one more.
    func testNothingIsLeftOffThePage() {
        for widths in [[], usual, full, [3, 3, 3, 3], [1, 1, 3, 1, 2, 1, 1, 1], [1, 3, 1, 3, 2, 1], [2, 2, 2, 2], [1, 2, 1, 2, 1, 2, 1]] {
            for room in rooms {
                let layout = best([widths], room)
                let taken = DeckFlow.taken(widths, columns: layout.columns)
                XCTAssertEqual(taken.count, widths.reduce(0, +))
                let places = layout.rows * layout.columns
                XCTAssertLessThan(taken.max() ?? 0, places, "\(widths) \(room.name)")
                if DeckFlow.free(after: widths) > 0 { XCTAssertLessThan((taken.max() ?? -1) + 1, places, "\(widths) \(room.name)") }
            }
        }
    }

    /// A page that is seen twice has the same keys in the same places.
    func testAddingAButtonMovesNoKey() {
        for room in rooms {
            var page = [1], before = best([page], room)
            while DeckFlow.free(after: page) > 0 {
                page.append(1)
                let now = best([page], room)
                XCTAssertEqual(now, before, "\(room.name) \(page.count)")
                before = now
            }
        }
    }
}

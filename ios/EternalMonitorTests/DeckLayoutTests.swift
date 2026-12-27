import XCTest
@testable import EternalMonitor

final class DeckLayoutTests: XCTestCase {
    /// Sound, microphone, player and three programs, as a computer starts.
    private let usual = [2, 1, 3, 1, 1, 1]
    private let eight = [Int](repeating: 1, count: 8), full = [Int](repeating: 1, count: 12)
    private struct Room {
        let name: String, size: CGSize, isPhone: Bool
        init(_ name: String, _ width: CGFloat, _ height: CGFloat, isPhone: Bool = false) {
            (self.name, size, self.isPhone) = (name, CGSize(width: width, height: height), isPhone)
        }
    }
    /// What the header and the edges leave of each screen.
    private let rooms = [
        Room("iPad 11, upright", 802, 1090), Room("iPad 11, side", 1178, 714), Room("iPad 13, upright", 1000, 1256),
        Room("iPad 13, side", 1344, 912), Room("iPad mini, upright", 712, 1013), Room("iPad mini, side", 1101, 624),
        Room("half an iPad", 568, 714), Room("iPhone", 370, 690, isPhone: true), Room("iPhone, side", 718, 300, isPhone: true),
        Room("small iPhone", 343, 560, isPhone: true), Room("small iPhone, side", 635, 275, isPhone: true),
        Room("Duo open", 594, 784, isPhone: true), Room("Duo closed", 368, 484, isPhone: true),
    ]
    private let pages = [[], [1], [1, 1, 1], [2, 1, 3, 1, 1, 1], [Int](repeating: 1, count: 8), [Int](repeating: 1, count: 12), [3, 3, 3, 3],
                         [1, 1, 3, 1, 2, 1, 1, 1], [1, 3, 1, 3, 2, 1], [2, 2, 2, 2], [1, 2, 1, 2, 1, 2, 1]]

    private func best(_ pages: [[Int]], _ room: Room, changing: Bool = false, largeKeys: Bool = false) -> DeckLayout {
        DeckLayout.best(for: pages, in: room.size, lowest: room.isPhone ? 96 : 76, changing: changing, largeKeys: largeKeys)
    }

    /// The keys go from edge to edge, below each other as far as they are
    /// needed, and no place without a key shows.
    func testAFewKeysFillTheScreen() {
        for room in rooms {
            for widths in [usual, eight, full] {
                let page = best([widths], room).pages[0], place = "\(room.name) \(widths.count): \(page)"
                XCTAssertEqual(page.size.width, room.size.width, accuracy: 0.5, place)
                XCTAssertLessThanOrEqual(page.size.height, room.size.height + 0.5, place)
                XCTAssertGreaterThan(page.size.height, room.size.height * 0.78, place)
                XCTAssertFalse(page.isGrid, place)
                XCTAssertGreaterThanOrEqual(min(page.cell.width, page.cell.height), 78, place)
                // Every row is full but for keys without a wide one among them.
                var cells = page.widths.reduce(0, +)
                if case .key(let width) = page.add { cells += width }
                XCTAssertEqual(cells, page.rows * page.columns, place)
            }
        }
        // Large enough to hit without looking.
        let six = best([usual], rooms[1]).pages[0].cell, several = best([eight], rooms[1]).pages[0].cell
        XCTAssertGreaterThan(min(six.width, six.height), 200)
        XCTAssertGreaterThan(min(several.width, several.height), 200)
    }

    func testPagesShowTogetherWhereTheirKeysStayLarge() {
        for room in rooms {
            let layout = best([usual, [1, 1, 1]], room)
            XCTAssertEqual(layout.isTogether, min(room.size.width, room.size.height) >= 500, room.name)
            let large = best([usual, [1, 1, 1]], room, largeKeys: true)
            XCTAssertFalse(large.isTogether, room.name)
            guard layout.isTogether else { continue }
            XCTAssertEqual(layout.pages[0].cell, layout.pages[1].cell, "one size of key on one screen")
            let sizes = layout.pages.map(\.size)
            let taken = layout.isBeside ? CGSize(width: sizes[0].width + DeckLayout.gap + sizes[1].width, height: max(sizes[0].height, sizes[1].height))
                : CGSize(width: max(sizes[0].width, sizes[1].width), height: sizes[0].height + DeckLayout.gap + sizes[1].height)
            XCTAssertLessThanOrEqual(taken.width, room.size.width + 0.5, room.name)
            XCTAssertLessThanOrEqual(taken.height, room.size.height + 0.5, room.name)
            XCTAssertGreaterThanOrEqual(min(layout.pages[0].cell.width, layout.pages[0].cell.height), 112, room.name)
        }
        XCTAssertFalse(best([usual, eight, full], rooms[0]).isTogether, "three: each has the screen")
    }

    /// Two pages on one screen have one place for one more button between
    /// them. While changing, each has its own.
    func testPagesThatShowTogetherAddInOnePlace() {
        for room in rooms {
            for (pages, last) in [([usual, [1, 1, 1]], 1), ([usual, full], 0), ([usual, []], 1), ([full, full], nil)] as [([[Int]], Int?)] {
                let layout = best(pages, room)
                guard layout.isTogether else { continue }
                XCTAssertEqual(layout.pages.indices.filter { layout.pages[$0].add != .none }, last.map { [$0] } ?? [], room.name)
            }
        }
    }

    /// Whatever is on a page, it has a place, in its order, and so does one
    /// more. While changing, that is every place there is.
    func testNothingIsLeftOffThePage() {
        for widths in pages {
            for room in rooms {
                for changing in [false, true] {
                    let page = best([widths], room, changing: changing).pages[0], place = "\(widths) \(room.name) \(changing)"
                    XCTAssertEqual(page.widths.count, widths.count, place)
                    XCTAssertTrue(zip(page.widths, widths).allSatisfy { $0 >= $1 }, place)
                    let taken = DeckFlow.taken(page.widths, columns: page.columns), places = page.rows * page.columns
                    XCTAssertEqual(taken.count, page.widths.reduce(0, +), place)
                    XCTAssertLessThan(taken.max() ?? -1, places, place)
                    let hasRoom = DeckFlow.free(after: widths) > 0
                    if changing {
                        XCTAssertTrue(page.isGrid && page.widths == widths && places >= Deck.columns * Deck.rows, place)
                        if hasRoom { XCTAssertLessThan((taken.max() ?? -1) + 1, places, place) }
                    } else {
                        XCTAssertEqual(page.add != .none, hasRoom, place)
                        if case .key(let width) = page.add { XCTAssertLessThan((taken.max() ?? -1) + width, places, place) }
                    }
                }
            }
        }
    }

    /// Keys keep still while buttons come and go under a finger.
    func testAddingAButtonWhileChangingMovesNoKey() {
        for room in rooms {
            var page = [1], before = best([page], room, changing: true).pages[0]
            while DeckFlow.free(after: page) > 0 {
                page.append(1)
                let now = best([page], room, changing: true).pages[0]
                XCTAssertEqual(now.cell, before.cell, "\(room.name) \(page.count)")
                XCTAssertEqual(now.columns, before.columns, "\(room.name) \(page.count)")
                before = now
            }
        }
    }
}

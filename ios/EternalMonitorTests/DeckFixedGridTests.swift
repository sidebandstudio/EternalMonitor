import XCTest
@testable import EternalMonitor

final class DeckFixedGridTests: XCTestCase {
    private func button(_ id: UInt32, _ slot: Int?, _ form: Deck.Form = .button) -> Deck.Button {
        Deck.Button(id: id, form: form, name: "Key", symbol: "circle", slot: slot)
    }

    func testTheSameGridAndEditsAsTheHost() throws {
        let message = Data(#"""
        {"pages":{"v":1,"computer":"PC","undo":false,"pages":[
        {"id":1,"grid":{"columns":4,"rows":3},"buttons":[{"id":2,"slot":11,"form":"button","name":"Record","does":"","symbol":"circle"}]},
        {"id":3,"grid":null,"buttons":[]}]}}
        """#.utf8)
        guard case .pages(_, let pages, _, _) = DeckHeard(message) else { return XCTFail() }
        let grid = try XCTUnwrap(pages[0].grid)
        XCTAssertEqual(grid.columns, 4)
        XCTAssertEqual(grid.rows, 3)
        XCTAssertEqual(pages[0].buttons.first?.slot, 11)
        XCTAssertEqual(grid.empty(pages[0].buttons), Array(0...10))
        XCTAssertNil(pages[1].grid)
        XCTAssertTrue(pages.allSatisfy(\.supportsGrid))
        func said(_ n: UInt32, _ change: DeckSaid.Change) -> String { String(decoding: DeckSaid.change(n: n, change).data, as: UTF8.self) }
        XCTAssertEqual(said(8, .grid(1, grid)), #"{"change":{"do":{"grid":{"grid":{"columns":4,"rows":3},"page":1}},"n":8}}"#)
        XCTAssertEqual(said(9, .pin(2, page: 1, slot: 7, swap: 4)), #"{"change":{"do":{"pin":{"button":2,"page":1,"slot":7,"swap":4}},"n":9}}"#)
        XCTAssertEqual(said(10, .addAt(.offer("record"), page: 1, slot: 9)), #"{"change":{"do":{"add_at":{"offer":"record","page":1,"slot":9}},"n":10}}"#)
        XCTAssertEqual(said(11, .grid(1, nil)), #"{"change":{"do":{"grid":{"grid":null,"page":1}},"n":11}}"#)
    }

    func testOlderAndDamagedPagesKeepAllTheirRealButtons() {
        let message = Data(#"""
        {"pages":{"pages":[
        {"id":1,"buttons":[{"id":2,"slot":2}]},
        {"id":3,"grid":{"columns":3,"rows":4},"buttons":[{"id":4,"slot":0,"form":"level"},{"id":5,"slot":1}]},
        {"id":6,"grid":{"columns":6,"rows":6},"buttons":[{"id":7,"slot":0}]},
        {"id":8,"grid":{"columns":0,"rows":0},"buttons":[{"id":9}]},
        {"id":10,"grid":{"columns":3,"rows":4},"buttons":[{"id":11,"slot":2,"form":"player"}]}]}}
        """#.utf8)
        guard case .pages(_, let pages, _, _) = DeckHeard(message) else { return XCTFail() }
        XCTAssertTrue(pages.allSatisfy { $0.grid == nil && !$0.supportsGrid })
        XCTAssertEqual(pages.flatMap(\.buttons).map(\.id), [2,4,5,7,9,11])
        XCTAssertTrue(pages.flatMap(\.buttons).allSatisfy { $0.slot == nil })
        XCTAssertNil(Deck.Grid(columns: .max, rows: .max))
        XCTAssertNil(Deck.Grid.standard.mask(.max, width: 1))
    }

    func testChangingPagesAndSwappingNeverMovesAnUninvolvedButton() {
        let a = Deck.Page(id: 1, buttons: [button(4, 0, .level), button(5, 4), button(6, 11)], supportsGrid: true, grid: .standard)
        let b = Deck.Page(id: 2, buttons: [button(7, nil)])
        let pages = [a, b]
        XCTAssertEqual(Deck.Grid.standard.room(at: 1, among: a.buttons), 0)
        XCTAssertEqual(Deck.Grid.standard.room(at: 2, among: a.buttons), 1)
        XCTAssertEqual(Deck.Grid.standard.room(at: 6, among: a.buttons), 3)
        XCTAssertEqual(Deck.Grid.standard.room(at: 9, among: a.buttons), 2)
        XCTAssertEqual(Deck.Grid.standard.room(at: .max, among: a.buttons), 0)
        XCTAssertEqual(pages.moving(7, to: .init(page: 1, at: 1)), pages)
        XCTAssertEqual(pages.moving(4, to: .init(page: 1, at: 2)), pages)
        let moved = pages.moving(7, to: .init(page: 1, at: 8))
        XCTAssertEqual(moved[0].buttons.map(\.slot), [0,4,8,11])
        XCTAssertEqual(moved.moving(7, to: .init(page: 2, at: 0)), pages)
        let swapped = moved.moving(6, to: .init(page: 1, at: 4))
        XCTAssertEqual(swapped[0].buttons.map(\.id), [4,6,7,5])
        XCTAssertEqual(swapped[0].buttons.map(\.slot), [0,4,8,11])
        XCTAssertEqual(swapped.moving(4, to: .init(page: 1, at: 11)), swapped)
    }

    func testTheSameCornerPortraitLandscapeEditingAndInThePanel() throws {
        let a = Deck.Page(id: 1, buttons: [button(3, 0, .level), button(4, 11)], supportsGrid: true, grid: .standard)
        for room in [CGSize(width: 288, height: 546), CGSize(width: 812, height: 306), CGSize(width: 1024, height: 1320)] {
            for changing in [true, false] {
                let layout = DeckLayout.best(for: [[2, 1], [1]], in: room, lowest: 76, changing: changing, grids: [.standard, nil])
                XCTAssertFalse(layout.isTogether)
                let page = layout.pages[0]
                XCTAssertEqual(page.columns, 3)
                XCTAssertEqual(page.rows, 4)
                XCTAssertEqual(page.add, .none)
                XCTAssertEqual(page.size.width, room.width, accuracy: 0.01)
                let plan = DeckPlan(page: 1, widths: page.widths, columns: 3, cell: page.cell, spacing: page.gutter)
                let places = DeckPlaces(for: 4, on: [a]) { _ in [plan] }
                let corner = try XCTUnwrap(places[.init(page: 1, at: 11)]?.frame)
                XCTAssertEqual(corner.maxX, page.size.width, accuracy: 0.01)
                XCTAssertEqual(corner.maxY, page.size.height, accuracy: 0.01)
                let other = DeckPlaces(for: 4, on: [a], mirrored: room.width) { _ in [plan] }
                let mirrored = try XCTUnwrap(other[.init(page: 1, at: 11)]?.frame)
                XCTAssertEqual(mirrored.minX, 0, accuracy: 0.01)
                XCTAssertNil(places[.init(page: 1, at: 1)])
            }
        }
    }

    func testPinningKeepsAutomaticGapsAndResizingKeepsSurvivingPinsFirst() throws {
        let automatic = Deck.Page(id: 1, buttons: [button(2, nil, .level), button(3, nil, .level), button(4, nil)])
        XCTAssertEqual(try XCTUnwrap(automatic.resized(to: .standard)).buttons.map(\.slot), [0, 3, 5])
        let wide = Deck.Page(id: 1, buttons: (0..<5).map { button(UInt32($0 + 2), $0) },
                             supportsGrid: true, grid: Deck.Grid(columns: 4, rows: 3))
        let narrow = try XCTUnwrap(wide.resized(to: .standard))
        XCTAssertEqual(narrow.buttons.map(\.id), [2, 3, 4, 6, 5])
        XCTAssertEqual(narrow.buttons.map(\.slot), [0, 1, 2, 3, 4])
    }

    func testAFullPageOfVolumeSlidersCanGoBackToAFixedGrid() throws {
        let automatic = Deck.Page(id: 1, buttons: (2...7).map { button(UInt32($0), nil, .level) }, supportsGrid: true)
        XCTAssertNil(automatic.resized(to: .standard))
        XCTAssertEqual(automatic.suggestedGrid, Deck.Grid(columns: 2, rows: 6))
        let fixed = try XCTUnwrap(automatic.resized(to: automatic.suggestedGrid))
        XCTAssertEqual(fixed.buttons.map(\.slot), [0, 2, 4, 6, 8, 10])
        XCTAssertEqual(fixed.resized(to: nil), automatic)
    }

    func testResizeRetainsCoordinatesAndRefusesAnImpossibleRow() throws {
        let page = Deck.Page(id: 1, buttons: [button(4, 0, .player), button(5, 7)], supportsGrid: true, grid: .standard)
        let wide = try XCTUnwrap(page.resized(to: Deck.Grid(columns: 4, rows: 3)))
        XCTAssertEqual(wide.buttons.map(\.slot), [0,9])
        XCTAssertNil(wide.resized(to: Deck.Grid(columns: 2, rows: 6)))
        XCTAssertTrue(try XCTUnwrap(wide.resized(to: nil)).buttons.allSatisfy { $0.slot == nil })
    }
}

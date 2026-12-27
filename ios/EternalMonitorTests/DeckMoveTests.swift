import XCTest
@testable import EternalMonitor

/// Where a held button lands, and what becomes of it.
@MainActor
final class DeckMoveTests: XCTestCase {
    private func page(_ id: UInt32, _ forms: [Deck.Form]) -> Deck.Page {
        .init(id: id, buttons: forms.enumerated().map { .init(id: id * 100 + UInt32($0), form: $1, name: "\($0)", symbol: "keys") })
    }
    private let small = [Deck.Form](repeating: .button, count: 6)

    /// Pages next to each other, with cells of 100 and 10 between them.
    private func plans(_ pages: [Deck.Page]) -> [DeckPlan] {
        pages.enumerated().map { DeckPlan(page: $1.id, widths: $1.buttons.map(\.form.width), columns: 3, cell: CGSize(width: 100, height: 100),
                                          spacing: 10, origin: CGPoint(x: 400 * CGFloat($0), y: 0)) }
    }
    private func middle(_ frame: CGRect) -> CGPoint { CGPoint(x: frame.midX, y: frame.midY) }

    func testAButtonTakesThePlaceItIsHeldOver() {
        let pages = [page(1, small), page(2, [.button])]
        let places = DeckPlaces(for: 101, on: pages, plans: plans), from = DeckPlace(page: 1, at: 1)
        for at in 0..<6 {
            let over = middle(plans(pages)[0].frame(of: at))
            XCTAssertEqual(places.nearest(to: over, now: from)?.place, DeckPlace(page: 1, at: at))
        }
        // Straight across to the other page, before and after what is there.
        XCTAssertEqual(places.nearest(to: CGPoint(x: 450, y: 50), now: from)?.place, DeckPlace(page: 2, at: 0))
        XCTAssertEqual(places.nearest(to: CGPoint(x: 560, y: 50), now: from)?.place, DeckPlace(page: 2, at: 1))
        // As the page is then, and nothing else moved.
        XCTAssertEqual(pages.moving(101, to: DeckPlace(page: 1, at: 4))[0].buttons.map(\.id), [100, 102, 103, 104, 101, 105])
        XCTAssertEqual(pages.moving(101, to: from), pages)
        XCTAssertEqual(pages.moving(7, to: from), pages)
    }

    /// A finger that isn't quite still between two places changes nothing.
    func testBetweenTwoPlacesItStays() {
        let places = DeckPlaces(for: 100, on: [page(1, small)], plans: plans)
        var now = DeckPlace(page: 1, at: 0), changes = 0
        for step in 0..<40 {
            let at = places.nearest(to: CGPoint(x: 105 + (step.isMultiple(of: 2) ? 3 : -3), y: 50), now: now)!.place
            if at != now { changes += 1 }
            now = at
        }
        XCTAssertLessThanOrEqual(changes, 1)
    }

    /// A wide one lands where a page has room for it in one piece.
    func testAWideOneLandsWhereItIsShown() {
        let pages = [page(1, [.level, .button, .player, .button, .button])]
        let places = DeckPlaces(for: 102, on: pages, plans: plans)
        for choice in places.choices {
            let there = places.nearest(to: middle(choice.frame), now: choice.place)
            XCTAssertEqual(there, choice)
            XCTAssertEqual(choice.frame.minX, 0)
            XCTAssertEqual(choice.frame.width, 320)
        }
        XCTAssertEqual(places.nearest(to: CGPoint(x: 160, y: 0), now: DeckPlace(page: 1, at: 2))?.place.at, 0)
    }

    /// The computer would refuse it, so there is no place for it.
    func testAFullPageHasNoPlace() {
        let full = page(2, [Deck.Form](repeating: .button, count: 12))
        let places = DeckPlaces(for: 100, on: [page(1, small), full], plans: plans)
        XCTAssertEqual(Set(places.choices.map(\.place.page)), [1])
        // Its own buttons still change places.
        XCTAssertEqual(DeckPlaces(for: 200, on: [full], plans: plans).choices.count, 12)
        // A row with a gap in it takes one more row than the buttons need.
        let wide = page(3, [.player, .player, .level, .button, .button, .button, .button])
        XCTAssertEqual(DeckPlaces(for: 303, on: [wide], plans: plans).choices.map(\.place.at), [2, 3, 4, 5, 6])
    }

    func testFromRightToLeftItIsTheOtherWayRound() {
        let places = DeckPlaces(for: 100, on: [page(1, small)], mirrored: 320, plans: plans)
        XCTAssertEqual(places[DeckPlace(page: 1, at: 0)]?.frame.minX, 220)
        XCTAssertEqual(places.nearest(to: CGPoint(x: 50, y: 50), now: DeckPlace(page: 1, at: 0))?.place.at, 2)
    }

    /// Two pages that show together don't part while a button is held.
    func testThePagesStayTogether() {
        let many = [[Int](repeating: 1, count: 12), [Int](repeating: 1, count: 12)], room = CGSize(width: 560, height: 560)
        XCTAssertFalse(DeckLayout.best(for: many, in: room, lowest: 76).isTogether)
        XCTAssertTrue(DeckLayout.best(for: many, in: room, lowest: 76, stays: true).isTogether)
    }

    // MARK: - Held

    @MainActor private struct Table {
        let mover: DeckMover, model: DeckModel, field: DeckField.Field
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 800, height: 500))
        init() {
            (mover, model) = (DeckMover(), DeckModel(clock: { 0 }))
            field = DeckField.Field(mover: mover)
        }
    }
    private var said: [String] = []

    private func table(turn: ((Bool) -> Void)? = nil, seen: [UInt32] = [1, 2]) -> Table {
        let table = Table()
        table.window.rootViewController = UIViewController()
        table.window.isHidden = false
        table.field.frame = CGRect(x: 20, y: 100, width: 720, height: 300)
        table.window.rootViewController?.view.addSubview(table.field)
        table.window.layoutIfNeeded()
        table.model.look(true)
        table.model.start(with: "PC", language: .en) { [unowned self] in said.append(String(decoding: $0, as: UTF8.self)) }
        table.model.hear(Data(#"""
        {"pages":{"computer":"PC","undo":false,"pages":[
          {"id":1,"buttons":[{"id":1,"name":"A"},{"id":2,"name":"B"},{"id":3,"name":"C"}]},{"id":2,"buttons":[{"id":4,"name":"D"}]}]}}
        """#.utf8))
        table.mover.show(table.model)
        table.mover.field(table.field, is: .init(plans: { [unowned self] in plans($0).filter { seen.contains($0.page) } }, seen: seen, turn: turn))
        said = []
        return table
    }

    private func at(_ x: CGFloat, _ y: CGFloat = 50) -> CGPoint { CGPoint(x: 20 + x, y: 100 + y) }

    func testMovingShowsAtOnceAndIsSentOnce() {
        let table = table(), mover = table.mover
        XCTAssertTrue(mover.lift(1, at: at(40)))
        XCTAssertFalse(mover.takesPresses)
        mover.drag(to: at(150))
        XCTAssertEqual(mover.held?.to, DeckPlace(page: 1, at: 1))
        XCTAssertEqual(mover.arranged(table.model.deck.pages!)[0].buttons.map(\.id), [2, 1, 3])
        XCTAssertEqual(said, [], "Nothing is sent before it is let go")
        mover.drag(to: at(260))
        mover.letGo()
        XCTAssertEqual(said, [#"{"change":{"do":{"move":{"at":2,"button":1,"page":1}},"n":1}}"#])
        XCTAssertEqual(table.model.deck.pages?[0].buttons.map(\.id), [2, 3, 1])
        XCTAssertNotNil(mover.held, "It is still on its way to its place")
        XCTAssertFalse(mover.lifted.isUp)
        // The system can say late that the button was let go.
        XCTAssertFalse(mover.takesPresses)
        mover.newTouch()
        XCTAssertTrue(mover.takesPresses)
    }

    /// A finger that stays after something came in between, and goes later.
    func testTheTouchThatLiftedNeverPresses() async throws {
        let table = table(), mover = table.mover
        var isDown = true
        XCTAssertTrue(mover.lift(1, at: at(40), while: { isDown }))
        mover.putBack()
        try await Task.sleep(for: .seconds(1.5))
        XCTAssertFalse(mover.takesPresses)
        isDown = false
        try await Task.sleep(for: .seconds(0.4))
        XCTAssertFalse(mover.takesPresses)
        try await Task.sleep(for: .seconds(1.5))
        XCTAssertTrue(mover.takesPresses)
    }

    /// The end of one touch was missed. The next one presses again.
    func testAMissedEndDoesNotStopThePresses() {
        final class Event: UIEvent {
            var all: Set<UITouch> = []
            override var allTouches: Set<UITouch>? { all }
        }
        let table = table(), mover = table.mover, fingers = DeckFingers(mover: mover), event = Event()
        let lost = UITouch(), next = UITouch(), second = UITouch()
        event.all = [lost]
        fingers.touchesBegan([lost], with: event)
        XCTAssertTrue(mover.lift(1, at: at(40), while: { fingers.areDown }))
        XCTAssertFalse(mover.takesPresses)
        event.all = [lost, second]
        fingers.touchesBegan([second], with: event)
        XCTAssertFalse(mover.takesPresses, "The first is still down")
        event.all = [next]
        fingers.touchesBegan([next], with: event)
        XCTAssertTrue(mover.takesPresses)
        event.all = []
        fingers.touchesEnded([next], with: event)
        XCTAssertFalse(fingers.areDown)
    }

    func testWhatComesInBetweenPutsItBack() {
        for (what, happens) in [("the PC leaves", { $0.model.stop() }), ("a call", { $0.mover.putBack() }),
                                ("the PC changes it", { $0.model.hear(Data(#"{"pages":{"computer":"PC","pages":[{"id":1,"buttons":[{"id":2,"name":"B"}]}]}}"#.utf8)) }),
                                ("the device is turned", { $0.field.frame.size.width = 500; $0.field.layoutIfNeeded() })] as [(String, @MainActor (Table) -> Void)] {
            let table = table(), mover = table.mover
            XCTAssertTrue(mover.lift(1, at: at(40)), what)
            mover.drag(to: at(150))
            happens(table)
            XCTAssertFalse(mover.lifted.isUp, what)
            XCTAssertEqual(mover.arranged(table.model.deck.pages!), table.model.deck.pages!, what)
            // The finger is still there.
            mover.drag(to: at(260))
            mover.letGo()
            XCTAssertEqual(said, [], what)
        }
    }

    func testHeldAtTheEdgeThePageTurns() async throws {
        var turns: [Bool] = []
        let table = table(turn: { turns.append($0) }, seen: [1]), mover = table.mover
        XCTAssertTrue(mover.lift(1, at: at(40)))
        // It was picked up there. That is no wish for another page.
        mover.drag(to: at(25))
        try await Task.sleep(for: .seconds(DeckMover.secondsToTurn + 0.2))
        XCTAssertEqual(turns, [])
        mover.drag(to: at(700))
        XCTAssertEqual(turns, [], "Only after a moment")
        try await Task.sleep(for: .seconds(DeckMover.secondsToTurn + 0.2))
        XCTAssertEqual(turns, [true])
        mover.drag(to: at(300))
        try await Task.sleep(for: .seconds(DeckMover.secondsToTurnAgain + 0.2))
        XCTAssertEqual(turns, [true])
        mover.putBack()
    }

    func testNothingIsLiftedWhileThePCIsGone() {
        let table = table()
        let spot = DeckSpot.Spot(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        spot.kind = .button(1)
        table.field.addSubview(spot)
        table.mover.add(spot)
        XCTAssertEqual(table.mover.button(at: at(50)), 1)
        let part = DeckSpot.Spot(frame: CGRect(x: 0, y: 0, width: 30, height: 100))
        part.kind = .part
        table.field.addSubview(part)
        table.mover.add(part)
        XCTAssertNil(table.mover.button(at: at(10)), "Its own parts")
        table.model.stop()
        XCTAssertNil(table.mover.button(at: at(50)))
    }

    /// Dark, or a sheet over the keys. That goes with the view it is about.
    func testWhatIsOffDoesNotOutlastItsView() async throws {
        let table = table(), mover = table.mover
        let spot = DeckSpot.Spot(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        spot.kind = .button(1)
        mover.add(spot)
        func room(isOff: Bool) -> DeckMover.Room { .init(plans: { [unowned self] in plans($0) }, seen: [1, 2], isOff: isOff) }
        table.field.addSubview(spot)
        XCTAssertTrue(mover.lift(1, at: at(40)))
        mover.drag(to: at(150))
        mover.field(table.field, is: room(isOff: true))
        XCTAssertNil(mover.button(at: at(50)))
        try await Task.sleep(for: .seconds(0.2))
        XCTAssertEqual(mover.held?.to, mover.held?.from, "What was held goes back")
        XCTAssertFalse(mover.lifted.isUp)
        // Away with the sheet still open, and there again without one. The
        // next view can come before the last one is gone.
        for comesFirst in [false, true] {
            mover.field(table.field, is: room(isOff: true))
            let next = DeckField.Field(mover: mover)
            next.frame = table.field.frame
            if comesFirst { mover.field(next, is: room(isOff: false)) }
            table.field.removeFromSuperview()
            if !comesFirst { mover.field(next, is: room(isOff: false)) }
            table.window.rootViewController?.view.addSubview(next)
            next.addSubview(spot)
            XCTAssertEqual(mover.button(at: at(50)), 1)
            XCTAssertTrue(mover.lift(1, at: at(40)))
            mover.end()
            next.removeFromSuperview()
            table.window.rootViewController?.view.addSubview(table.field)
        }
    }
}

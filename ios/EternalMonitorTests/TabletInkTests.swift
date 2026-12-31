import XCTest
@testable import EternalMonitor

final class TabletGridTests: XCTestCase {
    func testCellsAreSquareAndCountFromTheMiddle() {
        let size = CGSize(width: 1600, height: 900)
        XCTAssertEqual(TabletGrid.wide.lines(across: size.height, in: size), [112.5, 225, 337.5], "none on the frame")
        XCTAssertEqual(TabletGrid.wide.lines(across: size.width, in: size).prefix(3), [112.5, 225, 337.5])
        XCTAssertEqual(TabletGrid.fine.lines(across: size.height, in: size).first, 56.25)
        XCTAssertEqual(TabletGrid.off.lines(across: size.width, in: size), [])
        XCTAssertEqual(TabletGrid.wide.lines(across: 0, in: .zero), [])
        for grid in [TabletGrid.wide, .fine] {
            for size in [size, CGSize(width: 696, height: 391.5), CGSize(width: 300, height: 700)] {
                let cell = grid.lines(across: size.height, in: size)[0]
                for length in [size.width, size.height] {
                    let last = grid.lines(across: length, in: size).last ?? 0
                    XCTAssertGreaterThanOrEqual(length / 2 - last, cell / 4, "a line beside the frame looks like a second one")
                }
            }
        }
    }

    func testAnUnknownChoiceIsTheUsualOne() {
        XCTAssertNil(TabletStrokes(rawValue: "staying"))
        XCTAssertEqual(TabletGrid.allCases.map(\.next), [.wide, .fine, .off])
        XCTAssertEqual(TabletStrokes.allCases.map(\.next), [.fading, .off])
    }
}

final class InkLineTests: XCTestCase {
    private func dot(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat = 3) -> InkLine.Dot { .init(x: x, y: y, r: r) }

    /// Shapes that lie over each other must not make a hole.
    func testALineIsFilledAllTheWay() {
        for (dx, dy) in [(1.0, 0.0), (-1, 0), (0, 1), (0, -1), (0.7, -0.7), (-0.7, 0.7)] as [(CGFloat, CGFloat)] {
            var line = InkLine(from: dot(100, 100))
            for step in 1...10 { line.add(dot(100 + dx * 8 * CGFloat(step), 100 + dy * 8 * CGFloat(step))) }
            let shape = line.shape
            for step in 0...80 {
                let at = CGPoint(x: 100 + dx * CGFloat(step), y: 100 + dy * CGFloat(step))
                XCTAssertTrue(shape.contains(at, using: .winding), "\(dx) \(dy) at \(step)")
            }
            XCTAssertFalse(shape.contains(CGPoint(x: 100 + dx * 40 - dy * 5, y: 100 + dy * 40 + dx * 5), using: .winding))
        }
    }

    func testItReachesTheTipAndTheTurnIsRound() {
        var line = InkLine(from: dot(0, 0))
        line.add(dot(40, 0))
        line.add(dot(40, 40))
        XCTAssertTrue(line.shape.contains(CGPoint(x: 40, y: 42), using: .winding), "under the tip at once")
        XCTAssertFalse(line.shape.contains(CGPoint(x: 41, y: -1), using: .winding), "no corner between two readings")
    }

    func testATipHeldStillAddsNothingButGrowsWithPressure() {
        var line = InkLine(from: dot(10, 10, 1))
        for _ in 0..<1000 { line.add(dot(10.1, 10, 1)) }
        XCTAssertEqual(line.count, 1)
        line.add(dot(10.1, 10, 3))
        XCTAssertTrue(line.shape.contains(CGPoint(x: 12.5, y: 10), using: .winding))
    }
}

@MainActor
final class TabletInkTests: XCTestCase {
    private let bounds = CGRect(x: 0, y: 0, width: 800, height: 450)
    private var window: UIWindow!

    override func setUp() async throws {
        window = UIWindow(frame: bounds)
        window.isHidden = false
    }

    override func tearDown() async throws {
        window.isHidden = true
        window = nil
    }

    private func pad(tool: TabletTool = .pencil) -> TabletPad {
        let pad = TabletPad(frame: bounds)
        window.addSubview(pad)
        configure(pad, tool: tool)
        return pad
    }

    private func configure(_ pad: TabletPad, tool: TabletTool = .pencil, moveOnly: Bool = false, mapping: UInt16 = 1,
                           rect: CGRect? = nil, active: Bool = true, strokes: TabletStrokes = .fading) {
        pad.configure(tool: tool, nativePen: true, moveOnly: moveOnly, mapping: mapping, rect: rect ?? bounds,
                      active: active, strokes: strokes)
    }

    /// 240 of them make a second.
    private func reading(_ number: Int, from start: Int = 0) -> PencilReading {
        let t = Double(number) / 240
        return PencilReading(point: .init(x: UInt16(32000 + 25000 * sin(t * 2.1)), y: UInt16(32000 + 25000 * sin(t * 3.3))),
                             force: 0.5 + 0.4 * sin(t * 5), maximumForce: 1, altitude: 1, azimuth: 0,
                             timeUs: UInt64(start + number + 1) * 4167)
    }

    func testThePCGetsItBeforeThePadShowsIt() {
        let pad = pad()
        var shown: [Int] = []
        pad.send = { _ in shown.append(pad.ink.count) }
        pad.press(reading(0))
        XCTAssertEqual(shown, [0])
        XCTAssertEqual(pad.ink.count, 1)
    }

    /// The strokes take nothing from the PC and add nothing.
    func testThePCGetsTheSameWithAndWithoutStrokes() {
        let sent = [TabletStrokes.off, .fading].map { strokes in
            let pad = pad()
            configure(pad, strokes: strokes)
            var sent: [[WireInputEvent]] = []
            pad.send = { sent.append($0.map { var event = $0; event.modifiers = 0; return event }) }
            pad.press(reading(0))
            for frame in 0..<60 { pad.move((1...4).map { reading(frame * 4 + $0) }) }
            pad.cancel()
            return sent
        }
        XCTAssertEqual(sent[0].joined().count, 242)
        XCTAssertEqual(sent[0], sent[1])
    }

    func testAStrokeFadesAfterItsTime() async throws {
        let ink = TabletInk(holds: 0.4)
        ink.frame = bounds
        window.addSubview(ink)
        func press(_ phase: UInt8, _ at: UInt16) {
            ink.show([WireInputEvent(kind: 1, phase: phase, buttons: 1, eventId: 0, xNorm: at, yNorm: at, clientTimeUs: 0)])
        }
        press(0, 100)
        press(1, 9000)
        try await Task.sleep(for: .seconds(0.8))
        XCTAssertEqual(ink.count, 1, "not under the pen")
        press(2, 9000)
        XCTAssertEqual(ink.count, 1)
        let deadline = Date().addingTimeInterval(10)
        while ink.count > 0, Date() < deadline { try await Task.sleep(for: .milliseconds(20)) }
        XCTAssertEqual(ink.count, 0)
    }

    func testWhatClearsThePad() {
        let pad = pad()
        func draw() {
            pad.press(reading(0))
            pad.move([reading(1), reading(2)])
            pad.cancel()
            XCTAssertEqual(pad.ink.count, 1)
        }
        draw()
        configure(pad, active: false)
        XCTAssertEqual(pad.ink.count, 1, "the panel over it clears nothing")
        configure(pad, mapping: 2)
        XCTAssertEqual(pad.ink.count, 0, "another monitor")
        draw()
        configure(pad, mapping: 2, rect: bounds.insetBy(dx: 100, dy: 50))
        XCTAssertEqual(pad.ink.count, 0, "another area, or the iPad was turned")
        draw()
        configure(pad, mapping: 2, rect: bounds.insetBy(dx: 100, dy: 50), strokes: .off)
        XCTAssertEqual(pad.ink.count, 0)
    }

    func testWhatNeverShows() {
        let pad = pad()
        for (moveOnly, strokes) in [(true, TabletStrokes.fading), (false, .off)] {
            configure(pad, moveOnly: moveOnly, strokes: strokes)
            pad.press(reading(0))
            pad.move([reading(1), reading(2)])
            pad.cancel()
            XCTAssertEqual(pad.ink.count, 0)
        }
        configure(pad)
        pad.ink.show([reading(3).event(phase: 1, contact: false)])
        XCTAssertEqual(pad.ink.count, 0, "a Pencil over the glass draws nothing")
    }

    func testPressureMakesItThicker() {
        XCTAssertLessThan(TabletInk.width(100), TabletInk.width(900))
        XCTAssertEqual(TabletInk.width(.max), TabletInk.width(1000))
        let pad = pad(tool: .finger)
        XCTAssertFalse(pad.ink.showsPressure, "a finger has none")
    }

    /// A minute without lifting the pen: what is drawn anew stays small, and
    /// its beginning goes.
    func testALongStrokeCostsNoMoreThanAShortOne() {
        let pad = pad()
        var sent = 0
        pad.send = { sent += $0.count }
        pad.press(reading(0))
        var seconds: [Double] = []
        for second in 0..<60 {
            let start = CACurrentMediaTime()
            for frame in 0..<60 {
                pad.move((1...4).map { reading(second * 240 + frame * 4 + $0) })
                pad.ink.layoutIfNeeded()
            }
            seconds.append(CACurrentMediaTime() - start)
        }
        XCTAssertEqual(sent, 60 * 240 + 1)
        XCTAssertLessThanOrEqual(pad.ink.parts, 60 * 240 / TabletInk.dotsInAPart + 60)
        XCTAssertEqual(pad.ink.count, 3, "twenty seconds each")
        let early = seconds[1...10].reduce(0, +), late = seconds[50...].reduce(0, +)
        print("ink: a second of 240 readings took \(early * 100) ms at the start and \(late * 100) ms at the end")
        // Three times: a busy machine measures badly. Drawing all of it
        // again would take fifty times as long.
        XCTAssertLessThan(late, early * 3 + 0.1)
    }
}

import XCTest
@testable import EternalMonitor

/// Asking the PC to change its screen, and hearing what came of it.
final class ScreenControlsTests: XCTestCase {
    private typealias Kind = ScreenControls.Kind
    private var controls = ScreenControls()
    private var seq: UInt32 = 0
    private let pc = ScreenControls.PC(name: "Desk PC", pairing: Data([1]))

    override func setUp() {
        controls = ScreenControls()
        seq = 0
        controls.sessionStarted(supported: true, with: pc)
        hear(handled: 0)
    }

    /// The PC's next message: a second screen on the right, unless told
    /// otherwise.
    @discardableResult
    private func hear(handled: UInt32, mode: UInt8 = 1, side: UInt8 = 2, busy: UInt8 = 0, at now: Double = 0) -> [ScreenControls.Failure] {
        seq += 1
        return controls.hear(state(handled: handled, mode: mode, side: side, busy: busy), seq: seq, at: now)
    }

    private func state(handled: UInt32, mode: UInt8 = 1, side: UInt8 = 2, busy: UInt8 = 0) -> ScreenState {
        ScreenState(handled: handled, can: 0x1E, busy: busy, modes: 0x0E, mode: mode, side: side, turn: 1, text: 2, fit: 1)
    }

    func testAChoiceShowsAtOnceAndIsOnItsWayUntilThePCConfirmsIt() {
        controls.choose(.side, 1, at: 0)
        XCTAssertEqual(controls.side, .left)
        XCTAssertTrue(controls.isChanging(.side))
        XCTAssertEqual(controls.ask()?.wishes, [Wish(number: 1, kind: 2, value: 1)])
        // Read, and the PC works on it.
        XCTAssertEqual(hear(handled: 1, busy: Kind.side.bit), [])
        XCTAssertTrue(controls.isChanging(.side))
        XCTAssertNil(controls.ask(), "a wish that was read isn't sent again")
        XCTAssertEqual(hear(handled: 1, side: 1), [])
        XCTAssertFalse(controls.isChanging(.side))
        XCTAssertEqual(controls.side, .left)
    }

    /// The words are about a Mac for as long as its choices count, also
    /// between two sessions.
    func testTheWordsAreAboutTheComputerThatWasAsked() {
        XCTAssertFalse(controls.isMac)
        controls.sessionStarted(supported: true, with: .init(name: "Desk Mac", pairing: Data([2]), isMac: true))
        hear(handled: 0, mode: 2)
        controls.choose(.mode, 1, at: 0)
        controls.sessionEndedForTheMode(backBy: 30)
        XCTAssertTrue(controls.isMac)
        controls.end()
        XCTAssertFalse(controls.isMac)

        let failures = ScreenControls.Mode.allCases.filter { $0 != .tablet }.map { ScreenControls.Failure(kind: .mode, value: $0.rawValue) }
            + [.init(kind: .side, value: 1), .init(kind: .fit, value: 1)]
        for failure in failures {
            XCTAssertTrue(failure.sentence(mac: false).hasPrefix("Your PC couldn't"), failure.sentence(mac: false))
            XCTAssertEqual(failure.sentence(mac: true), failure.sentence(mac: false).replacingOccurrences(of: "PC", with: "Mac"))
        }
        for side in [ScreenControls.Side.left, .right, .above, .below] {
            XCTAssertEqual(side.words(mac: true), side.words(mac: false).replacingOccurrences(of: "PC", with: "Mac"))
        }
        for mode in [ScreenControls.Mode.secondScreen, .mirror] {
            for words in [mode.detail(mac: true), mode.coming(mac: true)] { XCTAssertFalse(words.contains("PC"), words) }
        }
    }

    /// Between two monitors it is on no side, and goes to each from there.
    func testAnIPadBetweenTwoMonitorsGoesToEverySide() {
        for side: UInt8 in 1...4 {
            hear(handled: UInt32(side) - 1, side: 5)
            XCTAssertEqual(controls.side, .between)
            controls.choose(.side, side, at: 0)
            XCTAssertEqual(controls.ask()?.wishes, [Wish(number: UInt32(side), kind: 2, value: side)])
            XCTAssertEqual(hear(handled: UInt32(side), side: side), [])
            XCTAssertEqual(controls.side?.rawValue, side)
        }
        // A place this version doesn't know is none it could name wrongly.
        hear(handled: 4, side: 6)
        XCTAssertNil(controls.side)
    }

    /// How the short tour is getting on reaches the PC, and an older one that
    /// never answers is no reason to say that something failed.
    func testTheTourIsOnlyTold() {
        controls.choose(.tour, ScreenControls.Tour.on.rawValue, at: 0)
        XCTAssertEqual(controls.ask()?.wishes, [Wish(number: 1, kind: 6, value: 1)])
        XCTAssertEqual(hear(handled: 1, at: 1), [])
        XCTAssertNil(controls.ask())
        XCTAssertFalse(controls.isChanging(.tour))

        controls.choose(.tour, ScreenControls.Tour.done.rawValue, at: 2)
        XCTAssertEqual(hear(handled: 1, at: 2.1 + ScreenControls.secondsToChange), [])
        XCTAssertNil(controls.ask())
    }

    /// Whether the PC plays too is its own to say. This device's word that it
    /// plays the sound changes nothing about that, and never fails.
    func testThePCPlaysTooOrNot() {
        func hear(handled: UInt32, sound: UInt8, can: UInt8 = Kind.sound.bit, at now: Double = 0) -> [ScreenControls.Failure] {
            seq += 1
            return controls.hear(ScreenState(handled: handled, can: can, modes: 0x0E, mode: 1, sound: sound), seq: seq, at: now)
        }
        XCTAssertNil(controls.soundOnBoth, "an older PC has no such choice")
        XCTAssertEqual(hear(handled: 0, sound: 4), [])
        controls.choose(.sound, ScreenControls.Sound.here.rawValue, at: 0)
        XCTAssertEqual(controls.ask()?.wishes, [Wish(number: 1, kind: 7, value: 2)])
        XCTAssertEqual(controls.soundOnBoth, true)
        XCTAssertEqual(hear(handled: 1, sound: 4), [])
        XCTAssertNil(controls.ask())

        controls.choose(.sound, ScreenControls.Sound.onlyHere.rawValue, at: 0)
        XCTAssertEqual(controls.soundOnBoth, false, "at once")
        controls.choose(.sound, ScreenControls.Sound.here.rawValue, at: 0)
        XCTAssertEqual(controls.ask()?.wishes, [Wish(number: 2, kind: 7, value: 3)], "the choice says as much")
        XCTAssertEqual(hear(handled: 2, sound: 3), [])
        XCTAssertEqual(controls.soundOnBoth, false)

        controls.choose(.sound, ScreenControls.Sound.onBoth.rawValue, at: 0)
        XCTAssertEqual(hear(handled: 2, sound: 3, at: 1 + ScreenControls.secondsToChange), [])
        XCTAssertEqual(controls.soundOnBoth, false, "the PC didn't")
        XCTAssertEqual(hear(handled: 2, sound: 3, can: 0), [])
        XCTAssertNil(controls.soundOnBoth, "no sound goes out")
    }

    func testAWishIsSentUntilThePCHasReadIt() {
        controls.choose(.text, 3, at: 0)
        let first = controls.ask()
        XCTAssertNotNil(first)
        XCTAssertEqual(controls.ask(), first, "lost: the same one again, under the same number")
        hear(handled: 0)
        XCTAssertEqual(controls.ask(), first)
    }

    func testTheLastChoiceOfAKindIsTheOnlyOneAsked() {
        controls.choose(.side, 1, at: 0)
        controls.choose(.side, 3, at: 0)
        controls.choose(.turn, 2, at: 0)
        controls.choose(.side, 4, at: 0)
        XCTAssertEqual(controls.ask()?.wishes, [Wish(number: 3, kind: 3, value: 2), Wish(number: 4, kind: 2, value: 4)])
        // The PC read the first tap only. Its answer doesn't end the last.
        hear(handled: 1, side: 1)
        XCTAssertEqual(controls.side, .below)
        XCTAssertTrue(controls.isChanging(.side))
    }

    func testAnOlderMessageNeverUndoesANewerOne() {
        controls.choose(.side, 1, at: 0)
        _ = controls.ask()
        seq = 9
        hear(handled: 1, side: 1)
        for late in [UInt32(3), 10] {
            XCTAssertEqual(controls.hear(state(handled: 0, side: 2), seq: late, at: 0), [])
            XCTAssertEqual(controls.side, .left, "message \(late)")
        }
        // The numbers wrap.
        controls.sessionStarted(supported: true, with: pc)
        _ = controls.hear(state(handled: 0, side: 2), seq: .max, at: 0)
        _ = controls.hear(state(handled: 0, side: 3), seq: 1, at: 0)
        XCTAssertEqual(controls.side, .above)
    }

    func testAChoiceThePCCouldNotMakeGoesBack() {
        controls.choose(.mode, 2, at: 0)
        _ = controls.ask()
        XCTAssertEqual(controls.asksFor, .mirror)
        XCTAssertEqual(hear(handled: 1), [.init(kind: .mode, value: 2)])
        XCTAssertEqual(controls.mode, .secondScreen)
        XCTAssertNil(controls.changingTo)
    }

    func testAChoiceIsGivenUpAfterItsTime() {
        controls.choose(.side, 1, at: 100)
        _ = controls.ask()
        XCTAssertEqual(controls.settle(at: 100 + ScreenControls.secondsToChange), [])
        XCTAssertEqual(controls.settle(at: 100.1 + ScreenControls.secondsToChange), [.init(kind: .side, value: 1)])
        XCTAssertEqual(controls.side, .right)
        XCTAssertNil(controls.ask())
    }

    /// The fold preview deliberately stays on the message. An actual PC
    /// that never acknowledges the request must still time out in Mirror.
    func testAnUnansweredSecondScreenRequestReturnsToMirror() {
        hear(handled: 0, mode: 2)
        controls.choose(.mode, 1, at: 100)
        _ = controls.ask()
        XCTAssertEqual(controls.settle(at: 125), [])
        XCTAssertEqual(controls.asksFor, .secondScreen)
        XCTAssertEqual(controls.settle(at: 125.1), [.init(kind: .mode, value: 1)])
        XCTAssertEqual(controls.mode, .mirror)
        XCTAssertNil(controls.asksFor)
        XCTAssertNil(controls.ask())
    }

    /// Windows can need about 40 seconds for a second screen. While the PC
    /// says that it works on it, the choice stays.
    func testAPCThatIsBusyGetsMoreTime() {
        hear(handled: 0, mode: 2)
        controls.choose(.mode, 1, at: 0)
        _ = controls.ask()
        for now in stride(from: 1.0, through: 42, by: 1) {
            XCTAssertEqual(hear(handled: 1, busy: Kind.mode.bit, at: now), [], "\(now) s")
            XCTAssertEqual(controls.asksFor, .secondScreen, "\(now) s")
        }
        XCTAssertEqual(hear(handled: 1, at: 43), [])
        XCTAssertNil(controls.changingTo)
        XCTAssertEqual(controls.mode, .secondScreen)
    }

    /// It never finishes: the wait ends all the same, here and for a change
    /// that was made at the PC.
    func testAPCThatStaysBusyIsWaitedForNoLonger() {
        controls.choose(.mode, 2, at: 0)
        _ = controls.ask()
        let end = ScreenControls.secondsWhileBusy
        XCTAssertEqual(hear(handled: 1, busy: Kind.mode.bit, at: 0), [])
        XCTAssertEqual(hear(handled: 1, busy: Kind.mode.bit, at: end), [])
        XCTAssertEqual(hear(handled: 1, busy: Kind.mode.bit, at: end + 1), [.init(kind: .mode, value: 2)])
        XCTAssertNil(controls.changingTo)

        controls = ScreenControls()
        controls.sessionStarted(supported: true, with: pc)
        hear(handled: 0, busy: Kind.mode.bit, at: 100)
        XCTAssertEqual(controls.settle(at: 100 + end), [])
        XCTAssertEqual(controls.changingTo, .secondScreen)
        XCTAssertEqual(controls.settle(at: 101 + end), [])
        XCTAssertNil(controls.changingTo)
        // The next change counts afresh.
        hear(handled: 0, at: 102 + end)
        hear(handled: 0, busy: Kind.mode.bit, at: 200 + end)
        XCTAssertEqual(controls.changingTo, .secondScreen)
    }

    /// The PC works on it until the screen is turned, and then it isn't.
    func testATurnThatDidNotWorkSaysSo() {
        controls.choose(.turn, 2, at: 0)
        _ = controls.ask()
        XCTAssertEqual(hear(handled: 1, busy: Kind.turn.bit | Kind.mode.bit, at: 1), [])
        XCTAssertTrue(controls.isChanging(.turn))
        XCTAssertEqual(hear(handled: 1, mode: 2, at: 12), [.init(kind: .turn, value: 2)])
        XCTAssertFalse(controls.isChanging(.turn))
    }

    /// The PC ended the session for its new mode and doesn't come back.
    func testAPCThatStaysAwayIsWaitedForNoLonger() {
        controls.choose(.mode, 3, at: 0)
        controls.sessionEndedForTheMode(backBy: 30)
        XCTAssertEqual(controls.settle(at: 20), [])
        XCTAssertEqual(controls.changingTo, .tablet)
        XCTAssertEqual(controls.settle(at: 31), [])
        XCTAssertNil(controls.changingTo)
    }

    func testAChoiceIsOnlyForThePCItWasMadeFor() {
        let others = [ScreenControls.PC(name: "Desk PC", pairing: Data([2])), .init(name: "Attic PC", pairing: Data())]
        for (other, isAnother) in others.map({ ($0, true) }) + [(.init(name: "Desk PC", pairing: Data()), false),
                                                               (.init(name: "Renamed PC", pairing: Data([1])), false)] {
            controls = ScreenControls()
            controls.sessionStarted(supported: true, with: pc)
            hear(handled: 0)
            controls.choose(.text, 3, at: 0)
            controls.sessionStarted(supported: true, with: other)
            XCTAssertEqual(controls.isChanging(.text), !isAnother, "\(other)")
            hear(handled: 0)
            XCTAssertEqual(controls.ask() == nil, isAnother, "\(other)")
        }
    }

    /// A change of mode can need a new session, whose numbers start again.
    func testANewSessionKeepsWhatWasAsked() {
        controls.choose(.side, 1, at: 0)
        controls.choose(.mode, 3, at: 0)
        _ = controls.ask()
        hear(handled: 2, side: 1, busy: Kind.mode.bit)
        controls.choose(.text, 3, at: 0)
        controls.sessionStarted(supported: true, with: pc)
        XCTAssertNil(controls.ask(), "nothing goes out before the PC said how things are")
        XCTAssertEqual(controls.changingTo, .tablet)
        seq = 0
        // The old session's number says nothing about the unread choice.
        XCTAssertEqual(hear(handled: 0, mode: 3, side: 1), [])
        XCTAssertNil(controls.changingTo)
        XCTAssertEqual(controls.ask()?.wishes.map(\.kind), [Kind.text.rawValue])
        XCTAssertEqual(controls.ask()?.wishes.map(\.number), [1])
    }

    func testAChangeMadeOnThePCShowsHere() {
        hear(handled: 0, busy: Kind.mode.bit)
        XCTAssertEqual(controls.changingTo, .secondScreen)
        XCTAssertNil(controls.asksFor)
        hear(handled: 0, mode: 2)
        XCTAssertEqual(controls.mode, .mirror)
        XCTAssertNil(controls.changingTo)
    }

    func testWhatIsSoAlreadyIsNotAsked() {
        controls.choose(.side, 2, at: 0)
        XCTAssertNil(controls.ask())
        // There and back again, faster than the PC: the way back counts.
        controls.choose(.side, 1, at: 0)
        controls.choose(.side, 2, at: 0)
        XCTAssertEqual(controls.ask()?.wishes.map(\.value), [2])
    }

    /// The PC lights the nearest of the three for a size set in Windows.
    func testTheTextSizeThatIsLitIsAskedToo() {
        controls.choose(.text, 2, at: 0)
        XCTAssertEqual(controls.ask()?.wishes, [Wish(number: 1, kind: Kind.text.rawValue, value: 2)])
        XCTAssertEqual(hear(handled: 1), [])
        XCTAssertFalse(controls.isChanging(.text))
        XCTAssertNil(controls.ask())
    }

    func testAValueFromANewerPCIsUnknownAndHarmless() {
        hear(handled: 0, mode: 9, side: 77, busy: 0xFF)
        XCTAssertNil(controls.mode)
        XCTAssertNil(controls.side)
        XCTAssertTrue(controls.can(.mode))
    }

    func testAnOlderPCIsNeverAsked() {
        controls.choose(.side, 1, at: 0)
        controls.sessionStarted(supported: false, with: pc)
        XCTAssertFalse(controls.isSupported)
        XCTAssertNil(controls.changingTo)
        controls.choose(.side, 1, at: 0)
        XCTAssertNil(controls.ask())
        XCTAssertEqual(controls.settle(at: 999), [])
    }
}

/// The arrow keys in the panel: three cards, four tiles, two buttons at the
/// end of the last row.
final class PanelFocusTests: XCTestCase {
    private var frames: [String: CGRect] = [:]

    override func setUp() {
        frames = [:]
        for at in 0..<3 { frames["card\(at)"] = CGRect(x: 18 + 200 * at, y: 18, width: 190, height: 120) }
        for at in 0..<4 { frames["tile\(at)"] = CGRect(x: 18 + 150 * at, y: 148, width: 140, height: 80) }
        frames["settings"] = CGRect(x: 380, y: 240, width: 90, height: 46)
        frames["disconnect"] = CGRect(x: 480, y: 240, width: 120, height: 46)
    }

    private func after(_ current: String?, _ keys: PanelKey..., rightToLeft: Bool = false) -> String? {
        keys.reduce(current) { PanelFocus.after($0, $1, in: frames, rightToLeft: rightToLeft) }
    }

    func testArrowsGoToWhatIsBesideIt() {
        XCTAssertEqual(after("card0", .right), "card1")
        XCTAssertEqual(after("card1", .left), "card0")
        XCTAssertEqual(after("card0", .down), "tile0")
        XCTAssertEqual(after("card2", .down, .down), "disconnect")
        XCTAssertEqual(after("settings", .up), "tile2")
        // They stop at the edge.
        XCTAssertEqual(after("card0", .left), "card0")
        XCTAssertEqual(after("disconnect", .down), "disconnect")
        XCTAssertEqual(after("tile3", .right), "tile3")
    }

    func testTabGoesThroughEverythingInReadingOrder() {
        let order = ["card0", "card1", "card2", "tile0", "tile1", "tile2", "tile3", "settings", "disconnect"]
        var at: String?
        for next in order {
            at = after(at, .next)
            XCTAssertEqual(at, next)
        }
        XCTAssertEqual(after("disconnect", .next), "card0")
        XCTAssertEqual(after("card0", .previous), "disconnect")
        XCTAssertEqual(after(nil, .previous), "disconnect")
        XCTAssertEqual(after(nil, .next, rightToLeft: true), "card2")
        XCTAssertEqual(after("card2", .next, rightToLeft: true), "card1")
    }

    func testAControlThatWentAwayLeavesNoDeadEnd() {
        XCTAssertEqual(after("gone", .down), "card0")
        XCTAssertNil(PanelFocus.after("gone", .down, in: [:] as [String: CGRect], rightToLeft: false))
    }
}

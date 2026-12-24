import XCTest
@testable import EternalMonitor

@MainActor
final class HapticsTests: XCTestCase {
    private final class Player: HapticPlayer {
        var played: [Haptics.Kind] = [], prepared: [Haptics.Kind] = []
        func play(_ kind: Haptics.Kind, at point: CGPoint?) { played.append(kind) }
        func prepare(_ kind: Haptics.Kind) { prepared.append(kind) }
    }

    private let player = Player()
    private var isOn = true
    private var now = 100.0
    private lazy var haptics = Haptics(player: player, isOn: { [unowned self] in isOn }, clock: { [unowned self] in now })

    private func play(_ moment: Haptics.Moment, after seconds: Double = 1) {
        now += seconds
        haptics.play(moment)
    }

    func testAMomentHasItsKind() {
        play(.connected); play(.lost); play(.failed); play(.page)
        XCTAssertEqual(player.played, [.success, .warning, .error, .selection])
        // A finger can tell on from off, and the last step from the others.
        XCTAssertNotEqual(Haptics.kind(of: .keyOn), Haptics.kind(of: .keyOff))
        XCTAssertNotEqual(Haptics.kind(of: .step), Haptics.kind(of: .end))
        // Only news feels like news.
        let news = Haptics.Moment.allCases.filter { Haptics.kind(of: $0).isNews }
        XCTAssertEqual(news, [.connected, .lost, .failed])
    }

    func testTheSwitchSilencesEverything() {
        isOn = false
        Haptics.Moment.allCases.forEach { play($0); haptics.prepare($0) }
        XCTAssertEqual(player.played, [])
        XCTAssertEqual(player.prepared, [])
        isOn = true
        play(.key)
        XCTAssertEqual(player.played.count, 1)
    }

    func testWhatHappensTogetherIsFeltOnce() {
        play(.key)
        play(.choice, after: 0.01)
        play(.open, after: 0.01)
        XCTAssertEqual(player.played, [Haptics.kind(of: .key)])
        // But that it failed is news.
        play(.failed, after: 0.01)
        play(.lost, after: 0.01)
        XCTAssertEqual(player.played.last, .error)
        // Quick fingers are felt each time.
        play(.key, after: 0.08)
        play(.key, after: 0.08)
        XCTAssertEqual(player.played.count, 4)
    }

    func testOnlyDevicesThatCanOfferIt() {
        for model in ["iPhone12,1", "iPhone19,4", "iPad16,3", "iPad14,8", "iPad15,3", "iPad17,1"] { XCTAssertTrue(Haptics.isOffered(model: model), model) }
        for model in ["iPad14,3", "iPad13,18", "iPad15,7", "iPad7,5", "iPad"] { XCTAssertFalse(Haptics.isOffered(model: model), model) }
    }

    func testAKeyFeelsWhatItIsAboutToDo() {
        XCTAssertEqual(Deck.Now(look: .on).feel(.middle), .keyOff)
        XCTAssertEqual(Deck.Now(look: .muted, level: 40).feel(.middle), .keyOn)
        XCTAssertEqual(Deck.Now(level: 40).feel(.middle), .keyOff, "the sound goes off")
        XCTAssertEqual(Deck.Now().feel(.middle), .key)
        XCTAssertEqual([10, 5, 0].map { Deck.Now(level: $0).feel(.less) }, [.step, .end, .end])
        XCTAssertEqual([90, 95, 100].map { Deck.Now(level: $0).feel(.more) }, [.step, .end, .end])
    }

    /// A key of the panel is felt when the finger comes down, so not again
    /// when the panel carries it out. Neither is a switch of the system.
    func testNothingIsFeltTwice() {
        for action in [ControlPanel.Action.deck(1, .middle), .deckAdd(1), .matchDisplay, .slider(.size)] { XCTAssertNil(action.feel) }
        XCTAssertEqual(ControlPanel.Action.sound.feel, .choice)
        XCTAssertEqual(ControlPanel.Action.tab(.deck).feel, .page)
    }

    func testOnlyNewsOfTheConnectionIsFelt() {
        var watch = ConnectionWatch()
        XCTAssertNil(watch.hear(.lost, at: 0), "an address that never answered")
        XCTAssertEqual(watch.hear(.there, at: 1), .connected)
        XCTAssertNil(watch.hear(.changing, at: 2))
        XCTAssertNil(watch.hear(.there, at: 3), "somebody changed the mode here")
        XCTAssertEqual(watch.hear(.lost, at: 100), .lost)
        XCTAssertEqual(watch.hear(.there, at: 101), .connected)
        // Wi-Fi that comes and goes.
        XCTAssertNil(watch.hear(.lost, at: 105))
        XCTAssertNil(watch.hear(.there, at: 106))
        XCTAssertEqual(watch.hear(.lost, at: 160), .lost)
        // Disconnected here, and connected again.
        XCTAssertEqual(watch.hear(.there, at: 170), .connected)
        XCTAssertNil(watch.hear(.away, at: 171))
        XCTAssertEqual(watch.hear(.there, at: 172), .connected)
        // A change that ended in a loss.
        XCTAssertNil(watch.hear(.changing, at: 300))
        XCTAssertEqual(watch.hear(.lost, at: 301), .lost)
    }

    func testAFingerFeelsTheRightClickAndTheDragNotTheTap() {
        func event(_ phase: UInt8, _ buttons: UInt8, kind: UInt8 = TouchRelayMachine.Kind.touch) -> WireInputEvent {
            WireInputEvent(kind: kind, phase: phase, buttons: buttons, eventId: 1, xNorm: 0, yNorm: 0, pressureX1000: 0, clientTimeUs: 0)
        }
        XCTAssertEqual(TouchRelayMachine.feel(of: [event(0, 0b10)]), .hold)
        XCTAssertEqual(TouchRelayMachine.feel(of: [event(0, 1), event(1, 1)]), .lift)
        XCTAssertNil(TouchRelayMachine.feel(of: [event(0, 1), event(2, 1)]), "a tap")
        XCTAssertNil(TouchRelayMachine.feel(of: [event(1, 1)]), "on the way")
        XCTAssertNil(TouchRelayMachine.feel(of: [event(0, 1, kind: TouchRelayMachine.Kind.pencil), event(1, 1)]), "a stroke")
    }
}

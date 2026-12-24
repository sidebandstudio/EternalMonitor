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
}

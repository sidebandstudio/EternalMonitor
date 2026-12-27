import XCTest
@testable import EternalMonitor

/// The bar over the picture goes only when somebody asked for it, was told the
/// way back and can use it.
final class HiddenHandleTests: XCTestCase {
    func testTheBarGoesOnlyOnceTheWayBackIsKnown() {
        func shows(hides: Bool = true, told: Bool = true, opened: Bool = true, settled: Bool = true, assisted: Bool = false) -> HandleShows {
            .now(hides: hides, told: told, opened: opened, settled: settled, assisted: assisted)
        }
        XCTAssertEqual(shows(), .hidden)
        XCTAssertEqual(shows(told: false), .lastTime, "first it says how to get back")
        XCTAssertEqual(shows(hides: false), .bar)
        XCTAssertEqual(shows(opened: false), .bar, "nobody opened the panel yet")
        XCTAssertEqual(shows(settled: false), .bar, "its place is seen at each start")
        XCTAssertEqual(shows(assisted: true), .bar, "VoiceOver and Switch Control can't hold a place")
    }

    /// Off for everybody who updates, and a choice stays.
    func testItIsOffUntilSomebodyTurnsItOn() {
        let key = "hidesHandle", before = UserDefaults.standard.object(forKey: key)
        defer { UserDefaults.standard.set(before, forKey: key) }
        UserDefaults.standard.removeObject(forKey: key)
        let settings = AppSettings()
        XCTAssertFalse(settings.hidesHandle)
        settings.hidesHandle = true
        XCTAssertTrue(AppSettings().hidesHandle)
    }

    /// The finger opens the panel before the PC would get a right click.
    func testTheHoldComesBeforeTheRightClick() {
        XCTAssertLessThan(HandleHold.seconds, TimeInterval(TouchRelayMachine.holdRightClickUs) / 1_000_000)
        XCTAssertGreaterThan(HandleHold.seconds, 0.3, "a tap goes to the PC")
    }
}

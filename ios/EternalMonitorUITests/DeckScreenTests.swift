import XCTest

/// The buttons of a made-up PC, on a screen of their own and in the panel
/// (`EM_UI_PREVIEW=deck|deck-panel`).
final class DeckScreenTests: UITestCase {
    private func launch(_ preview: String) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO", "-controlsFound", "YES"]
        app.launchEnvironment = ["EM_UI_PREVIEW": preview, "EM_UI_PANEL": "deck"]
        launchCleanly(app)
        return app
    }

    private func capture(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    func testButtonsAreChangedOnTheDevice() {
        let app = launch("deck")
        // Notes: a tap presses it, until changing is on.
        XCTAssertTrue(app.buttons["deck.5"].waitForExistence(timeout: 15))
        XCTAssertEqual(app.buttons["deck.1"].value as? String, "60%")
        app.buttons["deck.change"].tap()
        let notes = app.buttons["deck.edit.5"]
        XCTAssertTrue(notes.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["deck.5"].exists)
        notes.tap()
        XCTAssertTrue(app.buttons["Remove"].waitForExistence(timeout: 5))
        capture("deck-menu")
        app.buttons["Remove"].tap()
        XCTAssertTrue(notes.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["deck.undo"].exists)
        capture("deck-changing")

        app.buttons["deck.add"].firstMatch.tap()
        let offer = app.buttons["deck.offer.b"]
        XCTAssertTrue(offer.waitForExistence(timeout: 5))
        offer.tap()
        XCTAssertEqual(offer.value as? String, "Added")
        capture("deck-add")
        app.buttons["deck.own.keys"].tap()
        XCTAssertTrue(app.switches["deck.keys.ctrl"].waitForExistence(timeout: 5))
        capture("deck-keys")
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["deck.add.done"].tap()
        app.buttons["deck.done"].tap()
        XCTAssertTrue(app.buttons["deck.6"].waitForExistence(timeout: 5))
        app.buttons["deck.more"].tap()
        XCTAssertTrue(app.buttons["Show the screen here"].waitForExistence(timeout: 5))
    }

    /// A Mac's keys, with the one most of its shortcuts begin with.
    func testAMacHasItsOwnKeys() {
        let app = launch("mac-deck")
        XCTAssertTrue(app.buttons["deck.change"].waitForExistence(timeout: 15))
        app.buttons["deck.change"].tap()
        app.buttons["deck.add"].firstMatch.tap()
        let own = app.buttons["deck.own.keys"]
        XCTAssertTrue(own.waitForExistence(timeout: 5))
        own.tap()
        let command = app.switches["deck.keys.cmd"]
        XCTAssertTrue(command.waitForExistence(timeout: 5))
        XCTAssertEqual(command.value as? String, "1")
        XCTAssertEqual(app.switches["deck.keys.ctrl"].value as? String, "0")
        capture("mac-keys")
    }

    func testThePanelHasBothTabs() {
        let app = launch("deck-panel")
        XCTAssertTrue(app.buttons["deck.5"].waitForExistence(timeout: 15))
        capture("deck-panel")
        app.buttons["display.tab.screen"].tap()
        XCTAssertTrue(app.buttons["display.mode.2"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["deck.5"].exists)
        app.buttons["display.tab.deck"].tap()
        XCTAssertTrue(app.buttons["deck.5"].waitForExistence(timeout: 5))
    }

    /// The panel was last on the buttons, and this PC is from before them.
    func testAnOlderPCShowsItsOwnControls() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO", "-controlsFound", "YES",
                               "-controlsShowDeck", "YES"]
        app.launchEnvironment = ["EM_UI_PREVIEW": "display"]
        launchCleanly(app)
        app.openControls()
        XCTAssertTrue(app.buttons["display.sound"].exists)
        XCTAssertFalse(app.buttons["deck.only"].exists)
    }
}

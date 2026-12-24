import XCTest

/// The buttons of a made-up PC, on a screen of their own and in the panel
/// (`EM_UI_PREVIEW=deck|deck-panel`).
final class DeckScreenTests: UITestCase {
    private func launch(_ preview: String, _ trouble: String? = nil, dimsAfter seconds: Int? = nil,
                        named name: String? = nil, drawing: Bool = false) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO", "-controlsFound", "YES"]
        app.launchEnvironment = ["EM_UI_PREVIEW": preview, "EM_UI_PANEL": "deck"]
        app.launchEnvironment["EM_UI_DECK"] = trouble
        app.launchEnvironment["EM_UI_DIM"] = seconds.map(String.init)
        app.launchEnvironment["EM_UI_GIVEN_NAME"] = name
        app.launchEnvironment["EM_UI_PC_DRAWING"] = drawing ? "1" : nil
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
        // On an iPhone Duo the way back is outside the bar, whose first button is Add.
        let back = app.buttons["BackButton"].firstMatch
        (back.exists ? back : app.navigationBars.buttons.firstMatch).tap()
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

    /// The computer goes by the name its owner gave it, also while it's away.
    func testItSaysWhichComputerItIs() {
        for trouble in [nil, "lost"] {
            let app = launch("deck", trouble, named: "Main PC")
            XCTAssertTrue(app.staticTexts["Main PC"].waitForExistence(timeout: 15), trouble ?? "connected")
        }
    }

    /// On its own screen and in the panel. This PC never answers, so what
    /// was pressed says so.
    func testAPressIsSent() {
        for preview in ["deck", "deck-panel"] {
            let app = launch(preview, "silent")
            let notes = app.buttons["deck.5"]
            XCTAssertTrue(notes.waitForExistence(timeout: 15), preview)
            notes.tap()
            XCTAssertTrue(wasPressed(notes, within: 6), preview)
        }
    }

    private func wasPressed(_ button: XCUIElement, within seconds: Double) -> Bool {
        // Each is there for a moment only, and a busy Mac doesn't look often.
        let answer = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value IN %@", ["Waiting", "No answer"]), object: button)
        return XCTWaiter().wait(for: [answer], timeout: seconds) == .completed
    }

    /// In the dark nobody sees what they press. The first touch only wakes
    /// it.
    func testTheFirstTouchInTheDarkOnlyWakesIt() {
        // Where the buttons are. In the dark not every iOS tells.
        let light = launch("deck")
        XCTAssertTrue(light.buttons["deck.6"].waitForExistence(timeout: 15))
        let notes = light.buttons["deck.5"].frame, paint = light.buttons["deck.6"].frame
        // The yellow beside the drawing in the picture of Notes.
        let yellow = CGPoint(x: notes.minX + 16, y: notes.minY + 29)
        XCTAssertTrue(shows(150...255, at: yellow), "Not the picture")

        let app = launch("deck", "silent", dimsAfter: 1)
        func touch(_ button: CGRect) {
            app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: button.midX, dy: button.midY)).tap()
        }
        XCTAssertTrue(shows(30...110, at: yellow), "It didn't get dark")
        capture("deck-dark")
        touch(notes)
        XCTAssertTrue(shows(150...255, at: yellow), "It stayed dark")
        touch(paint)
        XCTAssertTrue(wasPressed(app.buttons["deck.6"], within: 45))
        // Had the first touch pressed Notes, it would say so before this one
        // and still say it.
        let says = app.buttons["deck.5"].value as? String ?? ""
        XCTAssertFalse(["Waiting", "No answer"].contains(says), says)
    }

    /// Waits until there is that much green at `place`.
    private func shows(_ green: ClosedRange<Int>, at place: CGPoint) -> Bool {
        let deadline = Date().addingTimeInterval(45)
        repeat {
            if green.contains(XCUIScreen.main.screenshot().image.green(at: place)) { return true }
        } while Date() < deadline
        return false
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

    /// A PC with buttons that turned Drawing mode on: its switch is under the
    /// other tab, and the note waits behind the panel.
    func testThePanelHasTheButtonsAndWhatThePCTurnedOn() {
        let app = launch("deck-panel", drawing: true)
        XCTAssertTrue(app.buttons["deck.5"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["display.note.off"].exists)
        app.buttons["display.tab.screen"].tap()
        let drawing = app.switches["display.drawingMode"]
        XCTAssertTrue(drawing.waitForExistence(timeout: 5))
        XCTAssertTrue(app.swipeUp(toReveal: drawing))
        XCTAssertEqual(drawing.value as? String, "1")
        capture("deck-panel-drawing")
        app.closeControls()
        XCTAssertTrue(app.buttons["display.note.off"].waitForExistence(timeout: 5))
        capture("deck-note")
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

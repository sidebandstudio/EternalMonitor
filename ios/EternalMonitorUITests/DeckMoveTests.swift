import XCTest

/// Holding a button of the deck, and moving it.
final class DeckMoveTests: UITestCase {
    private func launch(_ preview: String = "deck", _ more: [String] = [], pc: String? = nil, largeKeys: Bool = false) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO", "-controlsFound", "YES",
                               "-controls.deckPage", "0", "-deck.largeKeys", largeKeys ? "YES" : "NO"] + more
        app.launchEnvironment = ["EM_UI_PREVIEW": preview, "EM_UI_PANEL": "deck"]
        app.launchEnvironment["EM_UI_DECK"] = pc
        launchCleanly(app)
        XCTAssertTrue(app.buttons["deck.5"].waitForExistence(timeout: 15))
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["deck.6"]))
        return app
    }

    private func capture(_ name: String, on screen: XCUIScreen = .main) {
        let shot = XCTAttachment(screenshot: screen.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    private func waitUntil(_ seconds: Double = 10, _ condition: @escaping () -> Bool) -> Bool {
        XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in condition() }, object: nil)], timeout: seconds) == .completed
    }

    private func move(_ key: XCUIElement, by way: CGVector, hold: Double = 0.4) {
        let middle = key.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        middle.press(forDuration: 0.9, thenDragTo: middle.withOffset(way), withVelocity: .default, thenHoldForDuration: hold)
    }

    private func isAt(_ key: XCUIElement, _ place: CGRect) -> Bool {
        key.exists && abs(key.frame.midX - place.midX) < 12 && abs(key.frame.midY - place.midY) < 12
    }

    /// On its own screen and in the panel, without the pencil first, also
    /// where one reads from right to left and with the device on its side.
    func testAHeldButtonMovesAndTheOthersMakeRoom() {
        for (name, preview, more) in [("deck", "deck", []), ("panel", "deck-panel", []), ("side", "deck", []),
                                      ("arabic", "deck", ["-AppleLanguages", "(ar)"])] as [(String, String, [String])] {
            // An iPhone Duo can't be turned like this.
            if name == "side" { XCUIDevice.shared.orientation = .landscapeLeft }
            defer { XCUIDevice.shared.orientation = .portrait }
            let app = launch(preview, more)
            let browser = app.buttons["deck.4"], paint = app.buttons["deck.6"]
            let first = browser.frame, last = paint.frame
            move(browser, by: CGVector(dx: last.midX - first.midX, dy: last.midY - first.midY))
            XCTAssertTrue(waitUntil { self.isAt(browser, last) }, "\(name): \(browser.frame), not \(last)")
            XCTAssertFalse(isAt(paint, last), name)
            XCTAssertTrue(app.buttons["deck.undo"].exists, name)
            capture("deck-moved-\(name)")
        }
    }

    /// Dark, or with a sheet over it, nothing can be lifted. Afterwards it
    /// can.
    func testAfterASheetAButtonCanBeMoved() {
        let app = launch()
        app.buttons["deck.add"].firstMatch.tap()
        XCTAssertTrue(app.buttons["deck.add.done"].waitForExistence(timeout: 10))
        app.buttons["deck.add.done"].tap()
        XCTAssertTrue(app.buttons["deck.add.done"].waitForNonExistence(timeout: 10))
        let browser = app.buttons["deck.4"], first = browser.frame, last = app.buttons["deck.6"].frame
        move(browser, by: CGVector(dx: last.midX - first.midX, dy: last.midY - first.midY))
        XCTAssertTrue(waitUntil { self.isAt(browser, last) })
    }

    /// Unfolded in the middle of it.
    func testNothingStaysLiftedWhenTheDeviceUnfolds() throws {
        try XCTSkipUnless(EMHingeAvailable(), "Only the iPhone Duo has a hinge")
        defer { _ = EMSetHingeAngle(0, 5, nil) }
        let app = launch()
        let browser = app.buttons["deck.4"], paint = app.buttons["deck.6"]
        DispatchQueue.global().asyncAfter(deadline: .now() + 2.5) { _ = EMSetHingeAngle(180, 5, nil) }
        move(browser, by: CGVector(dx: paint.frame.midX - browser.frame.midX, dy: paint.frame.midY - browser.frame.midY), hold: 4)
        XCTAssertTrue(waitUntil { app.windows.firstMatch.frame.width > 500 && browser.exists && paint.exists })
        XCTAssertTrue(waitUntil { browser.frame.minY * 10_000 + browser.frame.minX < paint.frame.minY * 10_000 + paint.frame.minX })
        XCTAssertFalse(app.buttons["deck.undo"].exists)
        // Before iOS 27.3, main stays on the outer display even when it is dark.
        if #available(iOS 27.3, *) {
            capture("deck-unfolded")
        } else {
            let inner = try XCTUnwrap(XCUIScreen.screens.first { $0 != .main })
            capture("deck-unfolded", on: inner)
        }
    }

    /// This PC never answers. The button goes back, and it was never pressed.
    func testAMoveThatIsNotSavedGoesBack() {
        let app = launch(pc: "silent")
        let notes = app.buttons["deck.5"], paint = app.buttons["deck.6"], from = notes.frame, to = paint.frame
        move(notes, by: CGVector(dx: to.midX - from.midX, dy: to.midY - from.midY))
        XCTAssertTrue(app.staticTexts["No answer"].waitForExistence(timeout: 10))
        XCTAssertTrue(waitUntil { self.isAt(notes, from) }, "\(notes.frame)")
        XCTAssertEqual(notes.value as? String ?? "", "")
    }

    func testLettingGoWithoutMovingOpensTheMenu() {
        let app = launch(pc: "silent")
        let notes = app.buttons["deck.5"], from = notes.frame
        notes.press(forDuration: 1)
        let remove = app.buttons["Remove"]
        XCTAssertTrue(remove.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Name"].exists && app.buttons["Move back"].exists && app.buttons["Move on"].exists)
        capture("deck-held-menu")
        // This PC doesn't answer, so it comes back. It was never pressed.
        app.buttons["Move back"].tap()
        XCTAssertTrue(remove.waitForNonExistence(timeout: 5))
        XCTAssertTrue(waitUntil { self.isAt(notes, from) })
        XCTAssertEqual(notes.value as? String ?? "", "")
        // Louder and quieter are pressed. The rest of the tile is held.
        app.buttons["deck.1.more"].press(forDuration: 1)
        XCTAssertFalse(remove.waitForExistence(timeout: 1.5))
        app.buttons["deck.1"].press(forDuration: 1)
        XCTAssertTrue(remove.waitForExistence(timeout: 5))
    }

    /// A second finger puts it back, and the first presses nothing when it
    /// goes.
    func testASecondFingerPutsItBack() {
        let app = launch(pc: "silent")
        let notes = app.buttons["deck.5"], from = notes.frame, done = expectation(description: "The finger went")
        let name = app.staticTexts["STUDIO-PC"].frame
        EMHoldFingerWhileTapping(CGPoint(x: from.midX, y: from.midY), 4, CGPoint(x: name.midX, y: name.midY), 1.5) { ok, error in
            XCTAssertTrue(ok, "\(String(describing: error))")
            done.fulfill()
        }
        wait(for: [done], timeout: 20)
        XCTAssertFalse(app.buttons["Remove"].waitForExistence(timeout: 1.5))
        XCTAssertTrue(isAt(notes, from))
        XCTAssertEqual(notes.value as? String ?? "", "")
    }

    /// One page at a time: at the edge the next one comes.
    func testHeldAtTheEdgeItGoesToTheNextPage() {
        let app = launch(largeKeys: true)
        let paint = app.buttons["deck.6"], screen = app.windows.firstMatch.frame
        move(paint, by: CGVector(dx: screen.maxX - 8 - paint.frame.midX, dy: 0), hold: 1.1)
        XCTAssertTrue(waitUntil { app.buttons["deck.page.2"].isSelected })
        XCTAssertTrue(waitUntil { screen.contains(paint.frame) }, "\(paint.frame)")
        XCTAssertTrue(screen.contains(app.buttons["deck.8"].frame))
        capture("deck-moved-page")
    }

    /// The PC goes away while the button is held.
    func testNothingStaysLiftedWhenThePCLeaves() {
        let app = launch(pc: "leaves")
        let browser = app.buttons["deck.4"], notes = app.buttons["deck.5"], paint = app.buttons["deck.6"]
        let order = { [browser, notes, paint].map { $0.frame.minY * 10_000 + $0.frame.minX } }
        move(browser, by: CGVector(dx: paint.frame.midX - browser.frame.midX, dy: paint.frame.midY - browser.frame.midY), hold: 2.5)
        XCTAssertTrue(app.staticTexts["deck.trouble"].waitForExistence(timeout: 5))
        XCTAssertTrue(waitUntil { browser.exists && order() == order().sorted() })
        XCTAssertFalse(app.buttons["Remove"].exists)
        capture("deck-pc-left")
    }
}

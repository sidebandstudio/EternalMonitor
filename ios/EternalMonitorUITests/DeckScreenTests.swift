import XCTest
import notify

/// The buttons of a made-up PC, on a screen of their own and in the panel
/// (`EM_UI_PREVIEW=deck|deck-panel`).
final class DeckScreenTests: UITestCase {
    private func launch(_ preview: String, _ trouble: String? = nil, dimsAfter seconds: Int? = nil,
                        named name: String? = nil, drawing: Bool = false, largeKeys: Bool = false, films: Bool = false,
                        returnSignal: String? = nil, _ arguments: [String] = []) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO", "-controlsFound", "YES",
                               "-deck.largeKeys", largeKeys ? "YES" : "NO"] + arguments
        app.launchEnvironment = ["EM_UI_PREVIEW": preview, "EM_UI_PANEL": "deck"]
        app.launchEnvironment["EM_UI_DECK"] = trouble
        app.launchEnvironment["EM_UI_DECK_RETURN"] = returnSignal
        app.launchEnvironment["EM_UI_CAMERA"] = films ? "1" : nil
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
    }

    func testSwitchToFixedGridAndKeepTheCornerOutsideEditing() {
        let app = launch("deck", "one")
        XCTAssertTrue(app.buttons["deck.change"].waitForExistence(timeout: 15))
        app.buttons["deck.change"].tap()
        let more = app.buttons["deck.more"]
        more.tap()
        let toggle = app.descendants(matching: .any)["deck.fixed"].firstMatch
        XCTAssertTrue(toggle.waitForExistence(timeout: 5))
        toggle.tap()
        let slot = app.buttons["deck.slot.1.11"]
        XCTAssertTrue(slot.waitForExistence(timeout: 5))
        let tile = app.buttons["deck.edit.6"]
        let centre = CGVector(dx: 0.5, dy: 0.5)
        let last = slot.frame
        let notes = app.buttons["deck.edit.5"].frame
        tile.coordinate(withNormalizedOffset: centre).press(forDuration: 0.9, thenDragTo: slot.coordinate(withNormalizedOffset: centre))
        XCTAssertTrue(slot.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["deck.slot.1.8"].waitForExistence(timeout: 5))
        XCTAssertEqual(tile.frame.midX, last.midX, accuracy: 3)
        XCTAssertEqual(tile.frame.midY, last.midY, accuracy: 3)
        XCTAssertEqual(app.buttons["deck.edit.5"].frame.midX, notes.midX, accuracy: 3)
        capture("fixed-editor")
        app.buttons["deck.done"].tap()
        XCTAssertTrue(app.buttons["deck.6"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["deck.add"].exists)
        XCTAssertFalse(app.buttons["deck.slot.1.8"].exists)
        XCTAssertEqual(app.buttons["deck.6"].frame.midY, last.midY, accuracy: 3)
        capture("fixed-deck")
    }

    func testResizeAFixedPageAndKeepItsRowsWhenTurningTheDevice() {
        let app = launch("deck", "fixed")
        XCTAssertTrue(app.buttons["deck.change"].waitForExistence(timeout: 15))
        app.buttons["deck.change"].tap()
        XCTAssertTrue(app.buttons["deck.slot.1.8"].waitForExistence(timeout: 5))
        app.buttons["deck.more"].tap()
        let sizes = app.descendants(matching: .any)["deck.grid"].firstMatch
        XCTAssertTrue(sizes.waitForExistence(timeout: 5))
        sizes.tap()
        // iOS can give the submenu's identifier to all its children.
        let wide = app.buttons["4 × 3"].firstMatch
        XCTAssertTrue(wide.waitForExistence(timeout: 5))
        wide.tap()
        let free = app.buttons["deck.slot.1.11"]
        let paint = app.buttons["deck.edit.6"], notes = app.buttons["deck.edit.5"]
        XCTAssertTrue(free.waitForExistence(timeout: 5))
        XCTAssertTrue(waitUntil { abs(paint.frame.midX - free.frame.midX) < 3 })
        XCTAssertEqual(notes.frame.midY, free.frame.midY, accuracy: 3)
        let lastColumn = free.frame.midX
        XCTAssertFalse(app.buttons["deck.slot.1.8"].exists)
        capture("fixed-resized")

        // Changing an empty cell opens the add sheet for that cell.
        XCTAssertTrue(app.swipeUp(toReveal: free))
        free.tap()
        let offer = app.buttons["deck.offer.b"]
        XCTAssertTrue(offer.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["deck.offer.c"].isEnabled, "Volume cannot start in the last column")
        offer.tap()
        XCTAssertTrue(offer.waitForNonExistence(timeout: 5))
        app.buttons["deck.done"].tap()

        rotate(.landscapeLeft)
        assertTurned(app, to: .landscapeLeft)
        let final = app.buttons["deck.6"]
        XCTAssertTrue(waitUntil { final.exists && final.frame.midX > app.windows.firstMatch.frame.width * 0.75 })
        XCTAssertEqual(final.frame.midY, app.buttons["deck.2"].frame.midY, accuracy: 3)
        XCTAssertGreaterThan(app.buttons["deck.5"].frame.midY, final.frame.maxY)
        XCTAssertFalse(free.exists)
        capture("fixed-rotated")

        // Stopping the app mid-turn can leave the simulator sending the
        // next test's keys to the old process. Check the trip back, too.
        rotate(.portrait)
        assertTurned(app, to: .portrait)
        app.buttons["deck.change"].tap()
        XCTAssertTrue(paint.waitForExistence(timeout: 5))
        XCTAssertEqual(paint.frame.midX, lastColumn, accuracy: 3)
        XCTAssertGreaterThan(notes.frame.midY, paint.frame.maxY)
    }

    /// From the panel to nothing but keys, and back to the screen.
    func testTheDeckFillsTheScreenAndGoesBack() {
        let app = launch("deck-panel")
        let open = app.buttons["deck.only"]
        XCTAssertTrue(open.waitForExistence(timeout: 15))
        capture("deck-panel-button")
        XCTAssertTrue(app.swipeUp(toReveal: open))
        open.tap()
        let back = app.buttons["deck.screen"], paint = app.buttons["deck.6"]
        XCTAssertTrue(back.waitForExistence(timeout: 10))
        XCTAssertTrue(paint.waitForExistence(timeout: 5))
        capture("deck-full")
        // Nothing of the keys is outside the screen, and they aren't small.
        let screen = app.windows.firstMatch.frame
        XCTAssertTrue(screen.contains(paint.frame), "\(paint.frame)")
        XCTAssertGreaterThan(min(paint.frame.width, paint.frame.height), 90)
        XCTAssertGreaterThan(app.buttons["deck.2"].frame.maxX, screen.width * 0.4)
        XCTAssertTrue(back.isHittable)
        back.tap()
        // The preview's screen comes with its panel open.
        XCTAssertTrue(app.controlPanel.waitForExistence(timeout: 10))
        XCTAssertTrue(back.waitForNonExistence(timeout: 5))
    }

    /// A PC that is gone keeps nobody on its buttons.
    func testTheWayBackNeedsNoPC() {
        for trouble in ["asleep", "lost"] {
            let app = launch("deck", trouble)
            let back = app.buttons["deck.screen"]
            XCTAssertTrue(back.waitForExistence(timeout: 15), trouble)
            back.tap()
            XCTAssertTrue(back.waitForNonExistence(timeout: 5), trouble)
            XCTAssertTrue(app.descendants(matching: .any)["connect.title"].firstMatch.waitForExistence(timeout: 5), trouble)
            capture("deck-left-\(trouble)")
        }
    }

    /// Large keys show one page at a time, and a swipe the next one.
    func testASwipeShowsTheNextPage() {
        let app = launch("deck", largeKeys: true)
        let notes = app.buttons["deck.5"], record = app.buttons["deck.8"]
        XCTAssertTrue(notes.waitForExistence(timeout: 15))
        // One out of sight has no place to touch, which XCTest calls an error.
        func isSeen(_ key: XCUIElement) -> Bool { key.exists && app.windows.firstMatch.frame.contains(key.frame) }
        XCTAssertFalse(isSeen(record))
        XCTAssertTrue(app.buttons["deck.page.1"].isSelected)
        capture("deck-large")
        // On a key, where a swipe most likely begins. It presses nothing.
        notes.swipeLeft()
        XCTAssertTrue(record.waitForExistence(timeout: 5))
        XCTAssertTrue(waitUntil { isSeen(record) && app.buttons["deck.page.2"].isSelected })
        app.buttons["deck.page.1"].tap()
        XCTAssertTrue(waitUntil { isSeen(notes) })
    }

    /// The camera's bar has the bottom of the screen to itself, and the page's
    /// dots and its place for one more button stay above it.
    func testTheCamerasBarCoversNoButton() {
        let largest = ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        for (name, side, arguments) in [("upright", UIDeviceOrientation.portrait, []), ("sideways", .landscapeLeft, []),
                                        ("largest-text", .portrait, largest), ("arabic", .landscapeLeft, ["-appLanguage", "ar"])] {
            rotate(side)
            let app = launch("deck", "cover", largeKeys: true, films: true, arguments)
            let stop = app.buttons["camera.stop"], first = app.buttons["deck.1"]
            XCTAssertTrue(first.waitForExistence(timeout: 15), name)
            XCTAssertTrue(stop.waitForExistence(timeout: 15), name)
            assertTurned(app, to: side)
            let bar = app.descendants(matching: .any)["camera.bar"].firstMatch, dot = app.buttons["deck.page.1"]
            XCTAssertTrue(waitUntil { dot.isHittable && dot.frame.maxY <= bar.frame.minY + 12 }, "\(name): \(dot.frame) \(bar.frame)")
            capture("deck-films-\(name)")
            // Lower ones are a scroll away, under the edge of the page.
            for key in app.buttons.matching(NSPredicate(format: "identifier MATCHES %@", "deck\\.[0-9]+")).allElementsBoundByIndex
            where key.isHittable && !app.scrollViews.element(boundBy: 0).frame.isEmpty {
                let seen = key.frame.intersection(app.scrollViews.element(boundBy: 0).frame)
                XCTAssertFalse(seen.intersects(bar.frame), "\(name): \(key.identifier) \(seen) \(bar.frame)")
            }
            let add = app.buttons["deck.add"].firstMatch
            XCTAssertTrue(app.swipeUp(toReveal: add), name)
            XCTAssertTrue(add.isHittable, name)
            // Changing the buttons, and the end of the camera.
            app.buttons["deck.change"].tap()
            XCTAssertTrue(app.buttons["deck.done"].waitForExistence(timeout: 5), name)
            capture("deck-films-changing-\(name)")
            app.buttons["deck.done"].tap()
            let height = dot.frame.minY
            stop.tap()
            XCTAssertTrue(waitUntil { dot.frame.minY > height + 40 }, "\(name): the keys take the room back")
        }
        rotate(.portrait)
    }

    private func waitUntil(_ seconds: TimeInterval = 10, _ condition: @escaping () -> Bool) -> Bool {
        XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in condition() }, object: nil)], timeout: seconds) == .completed
    }

    /// Undo, and why something failed, stand above the camera's bar.
    func testTheCamerasBarCoversNeitherUndoNorAMessage() {
        let largest = ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        // On iOS 27 an open menu over the camera's picture keeps XCTest waiting a
        // minute at each step. The iPhone Duo is looked at upright only.
        let ways: [(String, UIDeviceOrientation, [String])] = [("upright", .portrait, []), ("sideways", .landscapeLeft, []), ("largest-text", .portrait, largest)]
        for (name, side, arguments) in ways.prefix(EMHingeAvailable() ? 1 : 3) {
            for answers in [true, false] {
                rotate(side)
                let app = launch("deck", answers ? nil : "silent", films: true, arguments)
                let bar = app.descendants(matching: .any)["camera.bar"].firstMatch, key = app.buttons["deck.edit.2"]
                XCTAssertTrue(app.buttons["deck.2"].waitForExistence(timeout: 15), name)
                assertTurned(app, to: side)
                XCTAssertTrue(bar.waitForExistence(timeout: 5), name)
                app.buttons["deck.change"].tap()
                XCTAssertTrue(key.waitForExistence(timeout: 5), name)
                key.tap()
                let move = app.buttons["Move back"]
                XCTAssertTrue(move.waitForExistence(timeout: 5), name)
                move.tap()
                if answers {
                    let undo = app.buttons["deck.undo"]
                    XCTAssertTrue(undo.waitForExistence(timeout: 5), name)
                    XCTAssertTrue(waitUntil { undo.isHittable && !undo.frame.intersects(bar.frame) }, "\(name): \(undo.frame) \(bar.frame)")
                    capture("undo-over-the-camera-\(name)")
                    undo.tap()
                    XCTAssertTrue(undo.waitForNonExistence(timeout: 5), "\(name): it was pressed")
                } else {
                    // The PC says nothing, so the button comes back, with the reason.
                    let why = app.staticTexts["deck.why"]
                    XCTAssertTrue(why.waitForExistence(timeout: 8), name)
                    XCTAssertFalse(why.frame.intersects(bar.frame), "\(name): \(why.frame) \(bar.frame)")
                    capture("no-answer-over-the-camera-\(name)")
                }
            }
        }
        rotate(.portrait)
    }

    /// Whoever types while the computer goes away keeps what they typed, and
    /// adds it once it is back.
    func testWhatIsTypedStaysWhileTheComputerIsAway() {
        let signal = "com.eternal.monitor.tests.deck.\(UUID().uuidString)"
        let app = launch("deck", "leaves-and-returns", returnSignal: signal)
        XCTAssertTrue(app.buttons["deck.5"].waitForExistence(timeout: 15))
        app.buttons["deck.change"].tap()
        app.buttons["deck.add"].firstMatch.tap()
        let offer = app.buttons["deck.offer.b"], away = app.staticTexts["deck.away"]
        XCTAssertTrue(offer.waitForExistence(timeout: 5))
        XCTAssertFalse(away.exists)
        // The PC leaves a second after this.
        offer.tap()
        app.buttons["deck.own.web"].tap()
        let address = app.textFields["deck.web.address"], add = app.navigationBars.buttons["Add"]
        XCTAssertTrue(address.waitForExistence(timeout: 5))
        address.tap()
        address.typeText("example.org")
        XCTAssertTrue(away.waitForExistence(timeout: 10))
        XCTAssertEqual(away.label, "No connection. Trying again by itself.")
        XCTAssertFalse(add.isEnabled)
        address.typeText("\n")
        XCTAssertTrue(address.exists, "Return keeps it too")
        XCTAssertEqual(address.value as? String, "example.org")
        XCTAssertTrue(away.isHittable)
        XCTAssertFalse(add.isEnabled)
        capture("deck-draft-while-away")
        XCTAssertEqual(notify_post(signal), UInt32(NOTIFY_STATUS_OK))
        XCTAssertTrue(waitUntil { add.isEnabled })
        XCTAssertFalse(away.exists)
        XCTAssertEqual(address.value as? String, "example.org")
        add.tap()
        XCTAssertTrue(address.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["deck.add.done"].exists)
    }

    /// Without the computer nothing can be added, and that shows.
    func testNothingIsAddedWhileTheComputerIsAway() {
        let app = launch("deck", "leaves")
        XCTAssertTrue(app.buttons["deck.5"].waitForExistence(timeout: 15))
        app.buttons["deck.change"].tap()
        let add = app.buttons["deck.add"].firstMatch, notes = app.buttons["deck.edit.5"]
        XCTAssertTrue(add.waitForExistence(timeout: 5))
        XCTAssertTrue(add.isEnabled)
        notes.tap()
        app.buttons["Remove"].tap()
        XCTAssertTrue(app.staticTexts["deck.trouble"].waitForExistence(timeout: 8))
        XCTAssertTrue(waitUntil { !add.isEnabled })
        capture("deck-changing-while-away")
    }

    /// The keyboard is on the microphone when somebody turns the page. Space
    /// then presses nothing that isn't there.
    func testSpacePressesNothingOfThePageBefore() throws {
        try XCTSkipIf(EMHingeAvailable(), "The iPhone Duo's simulator passes on no hardware keys")
        let app = launch("deck-panel", "silent")
        let microphone = app.buttons["deck.2"], second = app.buttons["Page 2"], first = app.buttons["Page 1"]
        XCTAssertTrue(microphone.waitForExistence(timeout: 15))
        func onTheMicrophone() {
            // Both tabs, the three parts of Volume, and there it is.
            for _ in 0..<6 { app.typeKey(.tab, modifierFlags: []) }
        }
        onTheMicrophone()
        capture("keyboard-on-the-microphone")
        XCTAssertTrue(app.swipeUp(toReveal: second))
        second.tap()
        XCTAssertTrue(app.buttons["deck.8"].waitForExistence(timeout: 5))
        app.typeKey(.space, modifierFlags: [])
        first.tap()
        XCTAssertTrue(microphone.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(microphone.value as? String, "Muted")
        // The other tab.
        app.buttons["display.tab.screen"].tap()
        XCTAssertTrue(app.buttons["display.mode.2"].waitForExistence(timeout: 5))
        app.typeKey(.space, modifierFlags: [])
        app.buttons["display.tab.deck"].tap()
        XCTAssertTrue(microphone.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(microphone.value as? String, "Muted")
        // Where it is seen, one press is enough.
        app.closeControls()
        app.openControls()
        XCTAssertTrue(microphone.waitForExistence(timeout: 5))
        onTheMicrophone()
        app.typeKey(.space, modifierFlags: [])
        XCTAssertTrue(waitUntil { microphone.value as? String != "Muted" })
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

    /// A computer that is there: it only gets a little darker, and a touch
    /// presses what it is on.
    func testTheFirstTouchPressesAButtonWhileTheComputerIsThere() {
        let light = launch("deck")
        XCTAssertTrue(light.buttons["deck.5"].waitForExistence(timeout: 15))
        let notes = light.buttons["deck.5"].frame, yellow = yellow(of: notes)
        XCTAssertTrue(shows(150...255, at: yellow), "Not the picture")

        let app = launch("deck", "silent", dimsAfter: 1)
        XCTAssertTrue(shows(100...148, at: yellow), "It didn't get darker")
        capture("deck-darker")
        touch(app, notes)
        XCTAssertTrue(shows(150...255, at: yellow), "It stayed darker")
        XCTAssertTrue(wasPressed(app.buttons["deck.5"], within: 45), "The touch was lost")
    }

    /// Without the computer it gets dark, and nobody sees what they press. The
    /// first touch only wakes it.
    func testTheFirstTouchInTheDarkOnlyWakesIt() {
        // Where the buttons are. In the dark not every iOS tells.
        let light = launch("deck", "lost")
        XCTAssertTrue(light.buttons["deck.6"].waitForExistence(timeout: 15))
        let notes = light.buttons["deck.5"].frame, paint = light.buttons["deck.6"].frame, yellow = yellow(of: notes)
        XCTAssertTrue(shows(90...150, at: yellow), "Not the picture")

        let app = launch("deck", "lost", dimsAfter: 1)
        XCTAssertTrue(shows(15...60, at: yellow), "It didn't get dark")
        capture("deck-dark")
        touch(app, notes)
        XCTAssertTrue(shows(90...150, at: yellow), "It stayed dark")
        touch(app, paint)
        let notSent = NSPredicate(format: "value == %@", "Not sent")
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: notSent, object: app.buttons["deck.6"])], timeout: 45), .completed)
        // Had the first touch pressed Notes, it would still say so.
        XCTAssertNotEqual(app.buttons["deck.5"].value as? String, "Not sent")
    }

    /// The computer comes back while it is dark: the buttons are bright again
    /// by themselves, and the first touch presses.
    func testTheFirstTouchPressesOnceTheComputerIsBack() {
        // The words about the lost computer move the buttons.
        let places = ["lost", nil].map { trouble in
            let light = launch("deck", trouble)
            XCTAssertTrue(light.buttons["deck.5"].waitForExistence(timeout: 15))
            return light.buttons["deck.5"].frame
        }
        let app = launch("deck", "returns", dimsAfter: 1)
        XCTAssertTrue(shows(15...60, at: yellow(of: places[0])), "It didn't get dark")
        let notes = places[1]
        XCTAssertTrue(shows(150...255, at: yellow(of: notes)), "It stayed dark")
        touch(app, notes)
        XCTAssertTrue(wasPressed(app.buttons["deck.5"], within: 45), "The touch was lost")
    }

    private func touch(_ app: XCUIApplication, _ button: CGRect) {
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: button.midX, dy: button.midY)).tap()
    }

    /// The yellow beside the drawing in the picture of Notes.
    private func yellow(of notes: CGRect) -> CGPoint {
        CGPoint(x: notes.midX - notes.width * 0.155, y: notes.minY + notes.height * 0.415)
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

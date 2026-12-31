import XCTest

/// The short tour over a made-up PC that answers what is asked.
final class TourTests: UITestCase {
    private let arguments = ["-allowUSB", "NO", "-playPCaudio", "NO", "-controlPC", "YES", "-uiTestProbe", "YES"]

    override func setUpWithError() throws { continueAfterFailure = false }

    /// An install that has seen the welcome screen. With `tour` its first
    /// picture is still to come.
    private func launch(_ preview: String, tour: Bool = true, fresh: Bool = true, _ environment: [String: String] = [:],
                        _ more: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES"] + arguments + more
        app.launchEnvironment = environment
        app.launchEnvironment["EM_UI_PREVIEW"] = preview
        if fresh { app.launchEnvironment["EM_FRESH_INSTALL"] = "1" }
        if tour { app.launchEnvironment["EM_UI_TOUR"] = "1" }
        launchCleanly(app)
        // Behind the question what it is to be there is no handle yet.
        XCTAssertTrue((preview == "role" ? app.buttons["role.screen"] : app.controlsHandle).waitForExistence(timeout: 15))
        return app
    }

    private func words(_ app: XCUIApplication) -> XCUIElement { app.staticTexts["tour.words"] }

    private func says(_ app: XCUIApplication, _ text: String, file: StaticString = #filePath, line: UInt = #line) {
        // Match the identifier and words in one snapshot. Reading exists and
        // label separately can outlast the wait even with the right text.
        let step = app.staticTexts.matching(NSPredicate(
            format: "identifier == %@ AND label BEGINSWITH %@", "tour.words", text
        )).firstMatch
        guard step.waitForExistence(timeout: 6) else {
            let shown = words(app)
            return XCTFail("\(text): \(shown.exists ? shown.label : "no tour")", file: file, line: line)
        }
        capture(text, app)
    }

    private func ends(_ app: XCUIApplication, saying: Bool, file: StaticString = #filePath, line: UInt = #line) {
        // The ending is transient. Check it first so polling for the old
        // bubble to leave does not use up the entire time it is visible.
        XCTAssertEqual(app.staticTexts["tour.ending"].waitForExistence(timeout: 1.5), saying, file: file, line: line)
        XCTAssertTrue(words(app).waitForNonExistence(timeout: 5), "still on", file: file, line: line)
    }

    private func capture(_ name: String, _ app: XCUIApplication) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    func testEachStepIsDoneInTheAppItself() {
        let app = launch("second")
        says(app, "Tap this small bar")
        XCTAssertTrue(app.staticTexts["1 of 3"].exists)
        app.touch(app.controlsHandle)
        says(app, "Too small to read?")
        // It covers nothing that can be pressed.
        XCTAssertGreaterThanOrEqual(words(app).frame.minY, app.controlPanel.frame.maxY)
        app.buttons["display.text.3"].tap()
        says(app, "Is your \(device) on another side?")
        app.buttons["display.position"].tap()
        says(app, "Tap the side it really sits on")
        XCTAssertTrue(app.staticTexts["3 of 3"].exists)
        app.buttons["display.side.1"].tap()
        ends(app, saying: true)
        XCTAssertFalse(app.controlPanel.exists)
        // The next day nothing comes back.
        let again = launch("second", tour: false, fresh: false)
        XCTAssertFalse(words(again).waitForExistence(timeout: 3))
    }

    func testMicrophoneChoiceInterruptsTheTourAndStaysOpen() {
        let app = launch("mirror", ["EM_UI_MIC": "ready"])
        says(app, "Tap this small bar")
        app.touch(app.controlsHandle)
        says(app, "Black bars?")
        let microphone = app.buttons["mic.setup"]
        XCTAssertTrue(app.swipeUp(toReveal: microphone))
        microphone.tap()
        let once = app.buttons["Share this time"]
        XCTAssertTrue(once.waitForExistence(timeout: 8))
        ends(app, saying: false)
        XCTAssertTrue(once.isHittable)
        XCTAssertFalse(app.buttons["mic.stop"].exists)
    }

    /// What the PC changed, with the button to take it back, comes first.
    func testItWaitsForWhatThePCChanged() {
        let app = launch("mirror", ["EM_UI_PC_DRAWING": "1"])
        XCTAssertTrue(app.buttons["display.note.off"].waitForExistence(timeout: 10))
        XCTAssertFalse(words(app).waitForExistence(timeout: 3))
        XCTAssertTrue(app.buttons["display.note.off"].exists)
    }

    /// Everything else goes on working, and the tour comes along.
    func testItWaitsWhileThePanelIsClosed() throws {
        let app = launch("second")
        says(app, "Tap this small bar")
        let before = try XCTUnwrap(app.inputs)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        XCTAssertTrue(looks(within: 5) { (app.inputs ?? 0) > before }, "the PC doesn't get the touch")
        app.touch(app.controlsHandle)
        says(app, "Too small to read?")
        // On a small iPhone the bubble goes down to the bottom margin.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.985)).tap()
        says(app, "Tap the bar again")
        app.openControls()
        // Ahead of the tour.
        says(app, "Too small to read?")
        app.buttons["display.position"].tap()
        says(app, "Tap the side it really sits on")
        app.buttons["display.done"].tap()
        says(app, "Is your \(device) on another side?")
        app.buttons["tour.next"].tap()
        ends(app, saying: true)
    }

    /// The second tap was meant for the step that is done.
    func testADoubleTapOnNextSkipsNothing() {
        let app = launch("second")
        app.openControls()
        says(app, "Too small to read?")
        app.buttons["tour.next"].doubleTap()
        says(app, "Is your \(device) on another side?")
        XCTAssertFalse(app.staticTexts["tour.ending"].waitForExistence(timeout: 1.5))
        XCTAssertTrue(app.controlPanel.exists)
        // A moment later it counts.
        app.buttons["tour.next"].tap()
        ends(app, saying: true)
    }

    /// What the PC couldn't do is said for as long as without the tour.
    func testWhatWentWrongIsSaidInsteadOfTheTour() {
        let app = launch("second", ["EM_UI_PC_REFUSES": "1"])
        let sentence = app.descendants(matching: .any)["display.screenFailure"].firstMatch
        app.openControls()
        says(app, "Too small to read?")
        app.buttons["display.text.3"].tap()
        XCTAssertTrue(sentence.waitForExistence(timeout: 4))
        ends(app, saying: false)
        XCTAssertTrue(sentence.exists, "gone with the tour")
        capture("refused", app)
        // The panel is closed by then: the last step was done.
        let again = launch("second", ["EM_UI_PC_REFUSES": "1", "EM_UI_PC_SLOW": "1500"])
        again.openControls()
        says(again, "Too small to read?")
        again.buttons["display.position"].tap()
        says(again, "Tap the side it really sits on")
        again.buttons["display.side.1"].tap()
        XCTAssertTrue(again.staticTexts["Your PC couldn't move this screen."].waitForExistence(timeout: 5))
        XCTAssertTrue(again.staticTexts["tour.ending"].waitForNonExistence(timeout: 1.5), "both at once")
        XCTAssertTrue(again.staticTexts["Your PC couldn't move this screen."].exists)
        XCTAssertFalse(again.controlPanel.exists)
        capture("refused, closed", again)
    }

    func testOnlyWhatIsTrueWithAMac() {
        let app = launch("mac")
        says(app, "Tap this small bar")
        XCTAssertTrue(app.staticTexts["1 of 2"].exists)
        app.touch(app.controlsHandle)
        says(app, "Is your \(device) on another side?")
        app.buttons["display.position"].tap()
        says(app, "Tap the side it really sits on")
        app.buttons["display.side.1"].tap()
        ends(app, saying: true)
    }

    /// The buttons were open last. The tour is about the other tab.
    func testItComesBackFromTheButtons() {
        let app = launch("deck-panel", [:], ["-controlsShowDeck", "YES"])
        says(app, "Tap this small bar")
        app.touch(app.controlsHandle)
        says(app, "Black bars?")
        XCTAssertFalse(app.buttons["deck.5"].exists)
        app.buttons["display.tab.deck"].tap()
        says(app, "Tap Screen to go on")
        XCTAssertTrue(app.buttons["deck.5"].exists)
        XCTAssertGreaterThanOrEqual(words(app).frame.minY, app.controlPanel.frame.maxY)
        app.buttons["display.tab.screen"].tap()
        says(app, "Black bars?")
        app.buttons["tour.skip"].tap()
        XCTAssertTrue(words(app).waitForNonExistence(timeout: 5))
        // Below the panel, and all of it on the screen.
        let ending = app.staticTexts["tour.ending"]
        XCTAssertTrue(ending.waitForExistence(timeout: 1.5))
        let (place, panel) = (ending.frame, app.controlPanel.frame)
        XCTAssertGreaterThanOrEqual(place.minY, panel.maxY)
        XCTAssertLessThanOrEqual(place.maxY, app.frame.maxY)
        capture("after Skip", app)
    }

    /// A phone is asked first what it is to be.
    func testItWaitsForTheQuestionWhatThisIsToBe() {
        let app = launch("role")
        XCTAssertFalse(words(app).waitForExistence(timeout: 3))
        app.buttons["role.screen"].tap()
        says(app, "Tap this small bar")
    }

    func testSkipIsThereFromTheFirstMoment() {
        let app = launch("second")
        XCTAssertTrue(app.buttons["tour.skip"].waitForExistence(timeout: 6))
        app.buttons["tour.skip"].tap()
        ends(app, saying: true)
        XCTAssertTrue(app.staticTexts["tour.ending"].waitForNonExistence(timeout: 6))
        capture("skipped", app)
        // From Settings it comes again.
        app.openControls()
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["display.settings"]))
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["settings.tour"]))
        app.buttons["settings.tour"].tap()
        says(app, "Tap this small bar")
    }

    /// Its buttons come after the panel's own for a hardware keyboard.
    func testTheKeyboardReachesIt() throws {
        try XCTSkipIf(EMHingeAvailable(), "The iPhone Duo's simulator passes on no hardware keys")
        let app = launch("second")
        app.openControls()
        says(app, "Too small to read?")
        // An iPhone's panel has more rows.
        for _ in 0..<12 { app.typeKey(.downArrow, modifierFlags: []) }
        app.typeKey(.rightArrow, modifierFlags: [])
        app.typeKey(.space, modifierFlags: [])
        ends(app, saying: true)
        XCTAssertTrue(app.controlPanel.exists)
        // The button is gone, and so is the keyboard's place on it.
        let ending = app.staticTexts["tour.ending"]
        XCTAssertTrue(ending.waitForNonExistence(timeout: 6))
        app.typeKey(.space, modifierFlags: [])
        XCTAssertFalse(ending.waitForExistence(timeout: 1.5))
    }

    func testOnlyWhatIsTrueInMirrorAndOnTheTablet() {
        let mirror = launch("mirror")
        says(mirror, "Tap this small bar")
        XCTAssertTrue(mirror.staticTexts["1 of 2"].exists)
        mirror.touch(mirror.controlsHandle)
        says(mirror, "Black bars?")
        mirror.buttons["display.pictureFit"].tap()
        ends(mirror, saying: true)
        let tablet = launch("draw")
        says(tablet, "Tap this small bar")
        XCTAssertTrue(tablet.staticTexts["1 of 1"].exists)
        tablet.touch(tablet.controlsHandle)
        ends(tablet, saying: false)
        XCTAssertTrue(tablet.controlPanel.exists)
    }

    /// Whatever comes in between, it goes away without a word and stays away.
    func testWhatComesInBetweenEndsIt() {
        rotate(.portrait)
        let between: [(String, (XCUIApplication) -> Void)] = [
            ("another mode", { app in app.openControls(); app.buttons["display.mode.2"].tap() }),
            ("turned", { app in
                self.rotate(.landscapeLeft)
                self.assertTurned(app, to: .landscapeLeft)
            }),
            // The simulated iPhone Duo has no Home button to press.
            ("another app", { app in XCUIApplication(bundleIdentifier: "com.apple.Preferences").activate(); sleep(1); app.activate() }),
            ("Settings", { app in
                app.tapControl("display.settings", until: app.buttons["settings.done"])
                app.buttons["settings.done"].tap()
            }),
            ("a PC that can't", { app in app.openControls(); app.buttons["display.text.3"].tap() }),
        ]
        for (what, comes) in between {
            let app = launch("second", what == "a PC that can't" ? ["EM_UI_PC_REFUSES": "1"] : [:])
            says(app, "Tap this small bar")
            comes(app)
            XCTAssertTrue(words(app).waitForNonExistence(timeout: 6), what)
            XCTAssertFalse(app.staticTexts["tour.ending"].exists, what)
            XCTAssertFalse(words(app).waitForExistence(timeout: 3), "\(what): it came back")
        }
    }

    /// A new install gets it with its first picture, once nothing is in
    /// front of that. An update brings nobody the tour.
    func testOnlyANewInstallGetsItByItself() {
        let app = XCUIApplication()
        app.launchArguments = arguments
        app.launchEnvironment = ["EM_UI_PREVIEW": "help-back", "EM_FRESH_INSTALL": "1"]
        launchCleanly(app, withoutPairings: true)
        let close = app.buttons["help.cancel"]
        XCTAssertTrue(close.waitForExistence(timeout: 15))
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 15))
        XCTAssertFalse(words(app).waitForExistence(timeout: 2), "under Get help")
        close.tap()
        says(app, "Tap this small bar")
        // The same, with a setting from before.
        let before = launch("second", tour: false)
        before.openControls()
        before.buttons["display.sound"].tap()
        app.launchEnvironment["EM_FRESH_INSTALL"] = nil
        app.launchArguments.removeAll { ["-playPCaudio", "NO"].contains($0) }
        launchCleanly(app)
        XCTAssertTrue(close.waitForExistence(timeout: 15))
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 15))
        close.tap()
        XCTAssertFalse(words(app).waitForExistence(timeout: 3))
    }

    /// In the largest text, upright and on its side, and with little height
    /// in the usual one.
    func testTheLargestTextLeavesRoomForThePanel() {
        let largest = ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        for (orientation, size) in [(UIDeviceOrientation.portrait, largest), (.landscapeLeft, largest), (.landscapeLeft, [])] {
            rotate(orientation)
            var app = launch("second", [:], size)
            if !assertTurned(app, to: orientation) {
                // It turned while the tour was on, and that ends it.
                app.terminate()
                app = launch("second", [:], size)
                assertTurned(app, to: orientation)
            }
            says(app, "Tap this small bar")
            app.touch(app.controlsHandle)
            says(app, "Too small to read?")
            let (panel, skip) = (app.controlPanel.frame, app.buttons["tour.skip"].frame)
            XCTAssertGreaterThan(panel.height, size.isEmpty ? 100 : 150)
            XCTAssertLessThanOrEqual(skip.maxY, app.frame.maxY)
            XCTAssertGreaterThanOrEqual(words(app).frame.minY, panel.maxY)
            // What it points at is in view.
            app.buttons["display.text.3"].tap()
            says(app, "Is your \(self.device) on another side?")
            XCTAssertTrue(app.buttons["display.position"].isHittable)
            app.terminate()
        }
    }
}

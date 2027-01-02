import XCTest

/// The Settings sheet: what is on it, what is folded away, and where its
/// rows lead.
final class SettingsTests: UITestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    /// `moved`: the PC has the settings that can be changed there.
    private func launch(_ mode: String, _ more: [String] = [], moved: Bool = false, _ environment: [String: String] = [:]) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO"]
            + (moved ? [] : ["-settingsOnPC", "NO"]) + more
        app.launchEnvironment = environment
        app.launchEnvironment["EM_UI_PREVIEW"] = mode
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        return app
    }

    private func capture(_ name: String, _ app: XCUIApplication) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    private func press(_ element: XCUIElement, until value: String) {
        for _ in 0..<3 where element.value as? String != value {
            element.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).press(forDuration: 0.15)
            let changed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", value), object: element)
            _ = XCTWaiter().wait(for: [changed], timeout: 5)
        }
        XCTAssertEqual(element.value as? String, value)
    }

    /// Advanced is folded shut each time, and everything that isn't an
    /// everyday switch is in it.
    func testAdvancedIsFoldedAndHoldsTheRest() {
        let app = launch("settings")
        let advanced = app.buttons["settings.advanced"]
        XCTAssertTrue(app.switches["settings.connectByItself"].waitForExistence(timeout: 15))
        capture("settings", app)
        let everyday = ["settings.connectByItself", "settings.keepScreenAwake", "settings.controlPC"].map { app.switches[$0].frame.minY }
        XCTAssertEqual(everyday, everyday.sorted())
        XCTAssertGreaterThan(everyday[0], 0)
        XCTAssertTrue(app.buttons["settings.language"].exists)
        XCTAssertEqual(advanced.value as? String, "Closed")
        let rows = ["settings.targetFPS", "settings.commandMapping", "settings.typeAddress", "settings.forgetPairings",
                    "settings.runSetup", "settings.diagnostics"]
        let switches = ["settings.showHUD", "settings.allowUSB", "settings.reconnect", "settings.resume"]
        for id in rows + switches { XCTAssertFalse(app.descendants(matching: .any)[id].exists, id) }
        XCTAssertTrue(app.openAdvanced())
        XCTAssertEqual(advanced.value as? String, "Open")
        capture("settings-advanced", app)
        for id in rows { XCTAssertTrue(app.buttons[id].exists, id) }
        for id in switches { XCTAssertTrue(app.switches[id].exists, id) }
        XCTAssertEqual(app.buttons["settings.targetFPS"].value as? String, "Automatic")
        let forget = app.buttons["settings.forgetPairings"]
        XCTAssertTrue(app.swipeUp(toReveal: forget))
        // A plain tap, so on the middle of what VoiceOver sees. It asks first.
        let question = app.alerts.firstMatch
        forget.tap()
        XCTAssertTrue(question.waitForExistence(timeout: 5))
        capture("settings-forget", app)
        question.buttons["Cancel"].tap()
        XCTAssertTrue(question.waitForNonExistence(timeout: 5))
        XCTAssertNotEqual(forget.value as? String, "Forgotten")
        forget.tap()
        XCTAssertTrue(question.waitForExistence(timeout: 5))
        question.buttons["Forget"].tap()
        let forgotten = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "Forgotten"), object: forget)
        XCTAssertEqual(XCTWaiter().wait(for: [forgotten], timeout: 5), .completed)
        app.buttons["settings.done"].tap()
        app.buttons["settings.button"].tap()
        XCTAssertTrue(advanced.waitForExistence(timeout: 5))
        XCTAssertEqual(advanced.value as? String, "Closed")
    }

    /// What the PC can change isn't here too. The rest isn't folded away.
    func testWhatMovedToThePCIsNotHere() {
        for touch in ["YES", "NO"] {
            let app = launch("settings", ["-controlPC", touch], moved: true)
            let moved = app.descendants(matching: .any)["settings.moved"].firstMatch
            XCTAssertTrue(moved.waitForExistence(timeout: 15))
            capture("settings-moved-touch-\(touch)", app)
            // On an iPad with a Pencil that can be squeezed or tapped, that is here.
            for id in ["settings.advanced", "settings.targetFPS", "settings.commandMapping"] {
                XCTAssertFalse(app.buttons[id].exists, id)
            }
            for id in ["settings.keepScreenAwake", "settings.showHUD"] { XCTAssertFalse(app.switches[id].exists, id) }
            // There is no PC now. The graphics tablet needs it before there is
            // one, and a PC may have turned it on.
            XCTAssertEqual(app.switches["settings.controlPC"].value as? String, touch == "YES" ? "1" : "0")
            XCTAssertFalse(app.switches["settings.drawingMode"].exists)
            for id in ["settings.connectByItself", "settings.allowUSB", "settings.reconnect", "settings.resume"] {
                XCTAssertTrue(app.switches[id].exists, id)
            }
            for id in ["settings.language", "settings.help", "settings.typeAddress", "settings.forgetPairings",
                       "settings.runSetup", "settings.diagnostics", "settings.about"] {
                XCTAssertTrue(app.swipeUp(toReveal: app.buttons[id]), id)
            }
            capture("settings-moved-touch-\(touch)-end", app)
        }
    }

    /// The PC turns touch on: this says so, and takes it back with one tap.
    func testTouchTurnedOnFromThePC() {
        let app = launch("mirror", moved: true, ["EM_UI_PC_TOUCH": "1"])
        let note = app.staticTexts["display.note"], off = app.buttons["display.note.off"]
        XCTAssertTrue(off.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertEqual(note.label, "Touch now controls STUDIO-PC")
        capture("touch-from-pc", app)
        off.tap()
        XCTAssertTrue(off.waitForNonExistence(timeout: 5))
        app.openControls()
        let touch = app.switches["display.touch"]
        XCTAssertTrue(app.swipeUp(toReveal: touch))
        XCTAssertEqual(touch.value as? String, "0")
        XCTAssertFalse(app.switches["display.drawingMode"].exists)
        capture("touch-in-panel", app)
        touch.tap()
        let on = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "1"), object: touch)
        XCTAssertEqual(XCTWaiter().wait(for: [on], timeout: 5), .completed)
        let moved = app.descendants(matching: .any)["settings.moved"].firstMatch
        app.tapControl("display.settings", until: moved)
        XCTAssertTrue(moved.label.contains("STUDIO-PC"), moved.label)
        XCTAssertFalse(app.switches["settings.controlPC"].exists)
        capture("settings-moved-picture", app)
    }

    /// Drawing mode controls the PC too, so whenever it is on there is a way to
    /// turn it off here: the note, the panel, and Settings with or without a PC.
    func testDrawingModeTurnedOnFromThePC() {
        let app = launch("mirror", moved: true, ["EM_UI_PC_DRAWING": "1", "EM_UI_GIVEN_NAME": "Main PC"])
        let note = app.staticTexts["display.note"], off = app.buttons["display.note.off"]
        XCTAssertTrue(off.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertEqual(note.label, "Drawing mode is on. Apple Pencil and keyboard control Main PC, your fingers don't")
        capture("drawing-from-pc", app)
        app.openControls()
        let inPanel = app.switches["display.drawingMode"]
        XCTAssertTrue(app.swipeUp(toReveal: inPanel))
        XCTAssertEqual(inPanel.value as? String, "1")
        XCTAssertFalse(app.switches["display.touch"].exists)
        capture("drawing-in-panel", app)
        let moved = app.descendants(matching: .any)["settings.moved"].firstMatch
        app.tapControl("display.settings", until: moved)
        XCTAssertTrue(moved.label.contains("Main PC"), moved.label)
        let inSettings = app.switches["settings.drawingMode"]
        XCTAssertTrue(app.swipeUp(toReveal: inSettings))
        capture("drawing-in-settings", app)
        app.buttons["settings.done"].tap()
        // It still shows after Settings were over it. Its session ends with it.
        XCTAssertTrue(off.waitForExistence(timeout: 5))
        off.tap()
        XCTAssertTrue(off.waitForNonExistence(timeout: 5))
    }

    func testDrawingModeCanBeTurnedOffWithoutAPC() {
        let app = launch("settings", ["-settingsOnPC", "YES", "-drawingMode", "YES"], moved: true)
        let drawing = app.switches["settings.drawingMode"]
        XCTAssertTrue(drawing.waitForExistence(timeout: 15))
        XCTAssertEqual(drawing.value as? String, "1")
        // Below the edge of the smallest iPhone.
        XCTAssertTrue(app.swipeUp(toReveal: drawing))
        capture("drawing-in-settings-without-pc", app)
        press(drawing, until: "0")
        // It stays under the finger.
        press(drawing, until: "1")
    }

    /// Off means nothing connects by itself, after switching apps included.
    func testConnectByItselfTurnsBothPartsOff() {
        let app = launch("settings")
        let main = app.switches["settings.connectByItself"], resume = app.switches["settings.resume"]
        XCTAssertTrue(main.waitForExistence(timeout: 15))
        press(main, until: "0")
        XCTAssertTrue(app.openAdvanced(toReveal: resume))
        XCTAssertEqual(resume.value as? String, "0")
        let reconnect = app.switches["settings.reconnect"]
        XCTAssertEqual(reconnect.value as? String, "0")
        XCTAssertEqual(reconnect.label, "Reconnect automatically")
        // Each on its own, as before. Then something does connect by itself.
        XCTAssertTrue(app.swipeUp(toReveal: reconnect))
        press(reconnect, until: "1")
        XCTAssertEqual(resume.value as? String, "0")
        press(reconnect, until: "0")
        XCTAssertTrue(app.swipeUp(toReveal: resume))
        capture("settings-reconnect", app)
        press(resume, until: "1")
        XCTAssertEqual(reconnect.value as? String, "0")
        XCTAssertTrue(app.swipeUp(toReveal: main))
        XCTAssertEqual(main.value as? String, "1")
    }

    /// Two taps in one place are two taps on Advanced, also after the page
    /// was scrolled in between.
    func testAdvancedStaysUnderTheFinger() {
        let app = launch("settings")
        let advanced = app.buttons["settings.advanced"]
        XCTAssertTrue(app.swipeUp(toReveal: advanced))
        func settled(_ value: String) -> CGRect {
            let there = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", value), object: advanced)
            XCTAssertEqual(XCTWaiter().wait(for: [there], timeout: 5), .completed)
            Thread.sleep(forTimeInterval: 1)
            return advanced.frame
        }
        let closed = settled("Closed")
        advanced.tap()
        XCTAssertEqual(settled("Open").midY, closed.midY, accuracy: 2)
        // Its end, with Advanced further up.
        let list = app.scrollViews.allElementsBoundByIndex.last { $0.isHittable } ?? app
        let start = list.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 6, dy: closed.midY - list.frame.minY))
        start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -200)), withVelocity: .slow, thenHoldForDuration: 0.3)
        let open = settled("Open")
        XCTAssertLessThan(open.midY, closed.midY - 100)
        advanced.tap()
        XCTAssertEqual(settled("Closed").midY, open.midY, accuracy: 2)
        capture("settings-advanced-closed", app)
        advanced.tap()
        XCTAssertEqual(settled("Open").midY, open.midY, accuracy: 2)
    }

    /// It leaves whatever was in the way.
    func testRunSetupAgainGoesThereFromEveryTrouble() {
        for mode in ["none", "error-visible", "went-to-sleep", "silent", "mismatch", "stopped-on-pc", "not-streaming", "searchBlocked"] {
            // Saved, not an argument, which would win over the row.
            let app = XCUIApplication()
            app.launchArguments = ["-allowUSB", "NO", "-playPCaudio", "NO"]
            app.launchEnvironment["EM_UI_PREVIEW"] = mode
            app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
            launchCleanly(app, withoutPairings: true)
            let gear = app.buttons["settings.button"], setup = app.buttons["settings.runSetup"], find = app.buttons["welcome.find"]
            let start = app.buttons["welcome.continue"]
            // What is in the way comes before the first screen.
            if ["none", "searchBlocked"].contains(mode) {
                XCTAssertTrue(start.waitForExistence(timeout: 15), mode)
                start.tap()
                XCTAssertTrue(find.waitForExistence(timeout: 15), mode)
                find.tap()
            }
            XCTAssertTrue(gear.waitForExistence(timeout: 15), mode)
            gear.tap()
            XCTAssertTrue(app.openAdvanced(toReveal: setup), mode)
            setup.tap()
            XCTAssertTrue(find.waitForExistence(timeout: 5), mode)
            XCTAssertFalse(start.exists, mode)
            XCTAssertFalse(app.buttons["settings.done"].exists, mode)
        }
    }

    /// Get help takes the place of Settings, and stays when the picture
    /// comes back.
    func testHelpOpensFromSettingsAndStaysWhenThePCComesBack() {
        let app = launch("settings-back")
        let help = app.buttons["settings.help"]
        XCTAssertTrue(app.swipeUp(toReveal: help))
        help.tap()
        let comment = app.descendants(matching: .any)["help.comment"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(app.buttons["settings.done"].exists)
        comment.tap()
        comment.typeText("It went dark")
        // The picture is up once the screen with the gear is gone.
        let gone = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: app.buttons["settings.button"])
        XCTAssertEqual(XCTWaiter().wait(for: [gone], timeout: 20), .completed)
        XCTAssertEqual(comment.value as? String, "It went dark")
        capture("settings-help", app)
    }

    /// Over the picture too. There, nothing leads away from it.
    func testSettingsOverThePicture() {
        let app = launch("display")
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        XCTAssertTrue(app.openAdvanced())
        XCTAssertFalse(app.buttons["settings.typeAddress"].exists)
        XCTAssertFalse(app.buttons["settings.runSetup"].exists)
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["settings.help"]))
        app.buttons["settings.help"].tap()
        XCTAssertTrue(app.buttons["help.send"].waitForExistence(timeout: 10), app.debugDescription)
        capture("settings-help-stream", app)
        app.buttons["help.cancel"].tap()
        app.tapControl("display.settings", until: app.buttons["settings.done"])
    }

    /// With touch on, the picture under Get help is there for the PC. What is
    /// typed, on the screen or on a hardware keyboard, isn't.
    func testGetHelpOverThePictureHasTheKeys() {
        let app = launch("mirror", ["-controlPC", "YES", "-uiTestProbe", "YES"])
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 15), app.debugDescription)
        func typeOnThePicture(_ message: String) {
            // The iPhone Duo's simulator passes on no hardware keys.
            if EMHingeAvailable() { return }
            let before = app.inputs ?? 0
            app.typeKey("a", modifierFlags: [])
            let sent = NSPredicate { _, _ in app.inputs ?? 0 > before }
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: sent, object: nil)], timeout: 30), .completed, message)
        }
        // First, so that no on-screen keyboard is up when a hardware key is
        // typed: it would go away for that key, and now and then iOS never
        // says it has. XCTest then waits a minute at every step after it.
        typeOnThePicture("the picture has the keys")
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        let before = app.inputs
        XCTAssertNotNil(before)
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["settings.help"]))
        app.buttons["settings.help"].tap()
        let comment = app.descendants(matching: .any)["help.comment"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 10), app.debugDescription)
        comment.tap()
        comment.typeText("It went ")
        app.typeKeys("dark", into: comment)
        let typed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value ==[c] %@", "It went dark"), object: comment)
        XCTAssertEqual(XCTWaiter().wait(for: [typed], timeout: 30), .completed, "\(comment.value ?? "")")
        XCTAssertEqual(app.inputs, before)
        app.buttons["help.cancel"].tap()
        XCTAssertTrue(comment.waitForNonExistence(timeout: 5))
        typeOnThePicture("the picture has them again")
    }

    /// In Drawing mode fingers do nothing, whatever the switch says.
    func testTheTouchRowKnowsDrawingMode() {
        for (drawing, words) in [("NO", "Tap to click"), ("YES", "Drawing mode is on")] {
            let app = launch("settings", ["-drawingMode", drawing])
            let touch = app.switches["settings.controlPC"]
            XCTAssertTrue(touch.waitForExistence(timeout: 15))
            XCTAssertTrue(touch.label.contains(words), touch.label)
        }
    }

    /// One setting with a switch in both places.
    func testKeepTheScreenOnIsTheSameInTheControls() {
        let app = launch("mirror")
        let tile = app.buttons["display.stayAwake"], row = app.switches["settings.keepScreenAwake"]
        for (inSettings, inControls) in [("0", "Off"), ("1", "On")] {
            app.tapControl("display.settings", until: row)
            press(row, until: inSettings)
            app.buttons["settings.done"].tap()
            XCTAssertTrue(row.waitForNonExistence(timeout: 5))
            app.openControls()
            XCTAssertEqual(tile.value as? String, inControls)
        }
        tile.tap()
        let off = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "Off"), object: tile)
        XCTAssertEqual(XCTWaiter().wait(for: [off], timeout: 5), .completed)
        app.tapControl("display.settings", until: row)
        XCTAssertEqual(row.value as? String, "0")
    }

    func testTypeAnAddressFromSettings() {
        let app = launch("settings")
        let type = app.buttons["settings.typeAddress"]
        XCTAssertTrue(app.openAdvanced(toReveal: type))
        type.tap()
        XCTAssertTrue(app.textFields["connect.host"].waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(app.buttons["settings.done"].exists)
    }

    /// Drawing needs the cable, so it turns the cable on.
    func testDrawingModeTurnsTheCableOn() throws {
        try XCTSkipUnless(deviceTakesPencil, "No Apple Pencil page without an Apple Pencil")
        // Saved, not an argument, which would win over the switch.
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-settingsOnPC", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "settings"
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        let cable = app.switches["settings.allowUSB"], pencil = app.buttons["settings.pencil"]
        XCTAssertTrue(app.openAdvanced(toReveal: cable))
        press(cable, until: "0")
        XCTAssertTrue(app.swipeUp(toReveal: pencil))
        pencil.tap()
        let drawing = app.switches["settings.drawingMode"]
        XCTAssertTrue(drawing.waitForExistence(timeout: 5))
        press(drawing, until: "1")
        capture("settings-pencil", app)
        press(drawing, until: "0")
        app.backToSettings.tap()
        XCTAssertTrue(app.swipeUp(toReveal: cable))
        XCTAssertEqual(cable.value as? String, "1")
    }

    func testAboutHasTheVersionAndTheWebsite() {
        let app = launch("settings")
        let about = app.buttons["settings.about"]
        XCTAssertTrue(app.swipeUp(toReveal: about))
        about.tap()
        XCTAssertTrue(app.staticTexts["settings.version"].waitForExistence(timeout: 5))
        capture("settings-about", app)
        for id in ["settings.website", "settings.knownIssues", "settings.source", "settings.sendFeedback"] {
            // A link is a button until iOS 26, and a link from iOS 27 on.
            XCTAssertTrue(app.swipeUp(toReveal: app.descendants(matching: .any)[id].firstMatch), id)
        }
        // It takes the place of Settings, as Get help does.
        app.buttons["settings.sendFeedback"].tap()
        XCTAssertTrue(app.buttons["feedback.done"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["settings.done"].exists)
    }

    /// Both switches are the same setting.
    func testSharingIsTheSameInDiagnostics() {
        let app = launch("settings")
        let share = app.switches["settings.shareDetails"]
        XCTAssertTrue(app.swipeUp(toReveal: share))
        press(share, until: "0")
        let diagnostics = app.buttons["settings.diagnostics"]
        XCTAssertTrue(app.openAdvanced(toReveal: diagnostics))
        diagnostics.tap()
        // Until the new page has slid in, both pages' lists are there.
        XCTAssertTrue(diagnostics.waitForNonExistence(timeout: 5))
        let upload = app.switches["diagnostics.automaticUpload"]
        XCTAssertTrue(app.swipeUp(toReveal: upload))
        XCTAssertEqual(upload.value as? String, "0")
        press(upload, until: "1")
    }

    /// Open, shut and open again before either has finished moving.
    func testOpenAndCloseTwiceQuickly() {
        let app = launch("none")
        let gear = app.buttons["settings.button"], done = app.buttons["settings.done"]
        XCTAssertTrue(gear.waitForExistence(timeout: 15))
        for _ in 0..<2 {
            gear.tap()
            XCTAssertTrue(done.waitForExistence(timeout: 5))
            done.tap()
        }
        gear.tap()
        XCTAssertTrue(done.waitForExistence(timeout: 5))
        XCTAssertTrue(app.switches["settings.connectByItself"].isHittable)
    }
}

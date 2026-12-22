import XCTest

/// The Settings sheet: what is on it, what is folded away, and where its
/// rows lead.
final class SettingsTests: UITestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    private func launch(_ mode: String, _ more: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO"] + more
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

    /// Advanced moves to the top when it opens, so its rows are on screen
    /// without scrolling.
    private func movesIntoView(_ row: XCUIElement) -> Bool {
        let shown = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: row)
        return XCTWaiter().wait(for: [shown], timeout: 5) == .completed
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
        let switches = ["settings.showHUD", "settings.allowUSB", "settings.resume"]
        for id in rows + switches { XCTAssertFalse(app.descendants(matching: .any)[id].exists, id) }
        XCTAssertTrue(app.openAdvanced())
        XCTAssertEqual(advanced.value as? String, "Open")
        XCTAssertTrue(movesIntoView(app.switches["settings.resume"]))
        capture("settings-advanced", app)
        for id in rows { XCTAssertTrue(app.buttons[id].exists, id) }
        for id in switches { XCTAssertTrue(app.switches[id].exists, id) }
        XCTAssertEqual(app.buttons["settings.targetFPS"].value as? String, "Automatic")
        let forget = app.buttons["settings.forgetPairings"]
        XCTAssertTrue(app.swipeUp(toReveal: forget))
        // A plain tap, so on the middle of what VoiceOver sees.
        forget.tap()
        let forgotten = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "Forgotten"), object: forget)
        XCTAssertEqual(XCTWaiter().wait(for: [forgotten], timeout: 5), .completed)
        app.buttons["settings.done"].tap()
        app.buttons["settings.button"].tap()
        XCTAssertTrue(advanced.waitForExistence(timeout: 5))
        XCTAssertEqual(advanced.value as? String, "Closed")
    }

    /// Off means nothing connects by itself, after switching apps included.
    func testConnectByItselfTurnsBothPartsOff() {
        let app = launch("settings")
        let main = app.switches["settings.connectByItself"], resume = app.switches["settings.resume"]
        XCTAssertTrue(main.waitForExistence(timeout: 15))
        press(main, until: "0")
        XCTAssertTrue(app.openAdvanced(toReveal: resume))
        XCTAssertEqual(resume.value as? String, "0")
        // On its own, as before.
        press(resume, until: "1")
        XCTAssertEqual(main.value as? String, "0")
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
        XCTAssertTrue(movesIntoView(app.switches["settings.resume"]))
        XCTAssertFalse(app.buttons["settings.typeAddress"].exists)
        XCTAssertFalse(app.buttons["settings.runSetup"].exists)
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["settings.help"]))
        app.buttons["settings.help"].tap()
        XCTAssertTrue(app.buttons["help.send"].waitForExistence(timeout: 10), app.debugDescription)
        capture("settings-help-stream", app)
        app.buttons["help.cancel"].tap()
        app.tapControl("display.settings", until: app.buttons["settings.done"])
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
    func testDrawingModeTurnsTheCableOn() {
        // Saved, not an argument, which would win over the switch.
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES"]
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
        app.navigationBars.buttons["Settings"].tap()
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
        for id in ["settings.website", "settings.knownIssues", "settings.sendFeedback", "settings.source"] {
            // A link is a button until iOS 26, and a link from iOS 27 on.
            XCTAssertTrue(app.swipeUp(toReveal: app.descendants(matching: .any)[id].firstMatch), id)
        }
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

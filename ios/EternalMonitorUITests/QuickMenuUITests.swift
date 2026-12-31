import XCTest

/// The quick menu with a Pencil that `EM_UI_PENCIL` plays, and real fingers.
final class QuickMenuUITests: UITestCase {
    override func setUpWithError() throws { continueAfterFailure = false }

    /// Fingers draw, so that one which got past the menu would be seen.
    private func launch(_ pencil: String = "", _ more: [String] = [], _ environment: [String: String] = [:]) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO", "-controlsFound", "YES",
                               "-tourWaits", "NO", "-uiTestProbe", "YES"] + more
        if !more.contains("-tablet.tool") { app.launchArguments += ["-tablet.tool", "finger"] }
        app.launchEnvironment["EM_UI_PREVIEW"] = "tablet"
        app.launchEnvironment["EM_UI_PENCIL"] = pencil
        #if targetEnvironment(simulator)
        // The scripted Pencil Pro needs a matching iPad, even on a runner
        // whose default simulator has no squeeze or double-tap support.
        app.launchEnvironment["EM_UI_PENCIL_MODEL"] = "iPad15,3"
        app.launchEnvironment["EM_UI_PENCIL_SYSTEM"] = "free"
        #endif
        app.launchEnvironment.merge(environment) { $1 }
        launchCleanly(app)
        return app
    }

    private func says(_ app: XCUIApplication, _ what: String, file: StaticString = #filePath, line: UInt = #line) {
        let probe = app.descendants(matching: .any)["debug.probe"]
        let holds = NSPredicate { _, _ in
            guard let value = probe.value as? String else { return false }
            return value.split(separator: " ").contains(Substring(what))
        }
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: holds, object: nil)], timeout: 10), .completed,
                       "\(what) not in \(probe.value ?? "nothing")", file: file, line: line)
    }

    func testATapChoosesOnceAndDrawsNothing() throws {
        let app = launch("over 0.5 0.5; squeeze; let-go")
        let undo = app.buttons["quickMenu.5"]
        XCTAssertTrue(undo.waitForExistence(timeout: 15))
        undo.tap()
        XCTAssertTrue(undo.waitForNonExistence(timeout: 5))
        says(app, "menu=undo")
        says(app, "tabletPresses=0")
        // From now on the pad is the computer's again.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        says(app, "tabletPresses=1")
        says(app, "menu=undo")
    }

    func testATapElsewhereOnlyCloses() throws {
        let app = launch("over 0.3 0.5; squeeze; let-go")
        let undo = app.buttons["quickMenu.5"]
        XCTAssertTrue(undo.waitForExistence(timeout: 15))
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)).tap()
        XCTAssertTrue(undo.waitForNonExistence(timeout: 5))
        says(app, "menu=")
        says(app, "tabletPresses=0")
    }

    /// Squeeze, flick, let go. Then a stroke during a squeeze, which draws
    /// nothing, and one after it, which does.
    func testAFlickChoosesAndAStrokeDuringASqueezeDrawsNothing() throws {
        let app = launch("over 0.5 0.5; squeeze; go-by 0 72 100; let-go; wait 500; "
                         + "squeeze; line 0.5 0.5 0.6 0.5 200; let-go; checkpoint; wait 300; "
                         + "squeeze; cancel; line 0.3 0.7 0.4 0.7 200; checkpoint")
        says(app, "checkpoints=0,1")
        says(app, "menu=eraser")
        says(app, "tabletPresses=1")
    }

    /// The same over the computer's picture. What the finger chooses with is
    /// not the computer's.
    func testOverThePictureToo() {
        for mode in ["mirror", "second", "mac"] {
            let app = launch("over 0.5 0.5; squeeze; let-go", [], ["EM_UI_PREVIEW": mode])
            let undo = app.buttons["quickMenu.5"]
            XCTAssertTrue(undo.waitForExistence(timeout: 15), mode)
            let probe = app.descendants(matching: .any)["debug.probe"]
            let before = probe.value as? String ?? ""
            capture("quick-menu-\(mode)", app)
            undo.tap()
            says(app, "menu=undo")
            XCTAssertTrue(undo.waitForNonExistence(timeout: 5))
            XCTAssertEqual(probe.value as? String, before + "undo", mode)
            app.terminate()
        }
    }

    /// The double-tap opens it, and one action needs no menu.
    func testADoubleTapAndOneAction() {
        let app = launch("over 0.5 0.5; double; wait 300; tap-by 0 -96; wait 300; squeeze; let-go",
                         ["-pencil.doubleTap", "menu", "-pencil.squeeze", "undo"])
        says(app, "menu=brush,one:undo")
        says(app, "tabletPresses=0")
        XCTAssertFalse(app.buttons["quickMenu.0"].exists)
    }

    func testHoldingTheMiddleButtonPansAndOffersTheMidStrokeSwitch() throws {
        if #unavailable(iOS 17.5) { throw XCTSkip("A Pencil squeeze needs iPadOS 17.5.") }
        let app = launch("over 0.5 0.5; squeeze; go 0.6 0.6 200; let-go",
                         ["-tablet.tool", "pencil", "-pencil.squeeze", "hold_middle"],
                         ["EM_UI_PENCIL_HOLD": "1", "EM_FRESH_INSTALL": "1"])
        says(app, "tabletPresses=1")
        XCTAssertFalse(app.buttons["quickMenu.0"].exists)
        openPencilSettings(app)
        let during = app.switches["settings.squeeze.midStroke"]
        XCTAssertTrue(during.waitForExistence(timeout: 10))
        XCTAssertEqual(during.value as? String, "0")
        during.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).press(forDuration: 0.15)
        let changed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == '1'"), object: during)
        XCTAssertEqual(XCTWaiter().wait(for: [changed], timeout: 5), .completed)
        capture("pencil-hold-settings", app)
    }

    func testTurningOffTouchDoesNotSuggestUpdatingTheComputer() throws {
        if #unavailable(iOS 17.5) { throw XCTSkip("A Pencil squeeze needs iPadOS 17.5.") }
        let app = launch("over 0.5 0.5", ["-pencil.squeeze", "hold_middle", "-controlPC", "NO"],
                         ["EM_UI_PENCIL_HOLD": "1", "EM_UI_PREVIEW": "mirror", "EM_UI_PC_SETTINGS": "1"])
        openPencilSettings(app)
        XCTAssertTrue(app.staticTexts["Touch is off. You can only look"].firstMatch.waitForExistence(timeout: 8))
        XCTAssertFalse(app.staticTexts["EternalMonitor on this PC needs an update"].firstMatch.exists)
    }

    func testQuickMenuAloneDoesNotAdvertisePencilHold() throws {
        if #unavailable(iOS 17.5) { throw XCTSkip("A Pencil squeeze needs iPadOS 17.5.") }
        let app = launch("over 0.5 0.5; squeeze; let-go", ["-pencil.squeeze", "hold_middle"],
                         ["EM_UI_PENCIL_HOLD": "0", "EM_UI_PREVIEW": "mirror"])
        openPencilSettings(app)
        XCTAssertTrue(app.buttons["settings.quickMenu"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["EternalMonitor on this PC needs an update"].firstMatch.waitForExistence(timeout: 8))
    }

    #if targetEnvironment(simulator)
    func testAnIPadWithoutPencilGesturesStillOffersDrawingButNoSqueeze() {
        let app = launch("", ["-pencil.squeeze", "hold_middle"],
                         ["EM_UI_PENCIL_MODEL": "iPad15,7", "EM_UI_PENCIL_HOLD": "1"])
        openPencilSettings(app)
        XCTAssertTrue(app.switches["settings.drawingMode"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["settings.squeeze"].exists)
        XCTAssertFalse(app.switches["settings.squeeze.midStroke"].exists)
        XCTAssertFalse(app.buttons["settings.quickMenu"].exists)
    }
    #endif

    // MARK: Settings

    private func capture(_ name: String, _ app: XCUIApplication) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    private func openPencilSettings(_ app: XCUIApplication) {
        app.openControls()
        let pencil = app.buttons["settings.pencil"]
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        XCTAssertTrue(app.swipeUp(toReveal: pencil))
        pencil.tap()
    }

    func testTheEditorExplainsOnlyHowTheMenuIsAssigned() throws {
        if #unavailable(iOS 17.5) { throw XCTSkip("A Pencil squeeze needs iPadOS 17.5.") }
        for (tap, instruction) in [
            ("menu", "Double-tap the Pencil, then tap an action."),
            ("nothing", "Go back to Apple Pencil and choose Quick menu for a gesture."),
        ] {
            let app = launch("over 0.5 0.5", ["-pencil.squeeze", "hold_middle", "-pencil.doubleTap", tap],
                             ["EM_UI_PENCIL_HOLD": "1"])
            openPencilSettings(app)
            let menu = app.buttons["settings.quickMenu"]
            XCTAssertTrue(app.swipeUp(toReveal: menu))
            menu.tap()
            XCTAssertTrue(app.staticTexts[instruction].firstMatch.waitForExistence(timeout: 8))
            app.terminate()
        }
    }

    /// Moves, changes, adds and removes places, and finds them so in the menu.
    func testTheMenuIsChangedWhereItIsShown() throws {
        let app = launch("over 0.5 0.5; wait 1; again")
        openPencilSettings(app)
        let menu = app.buttons["settings.quickMenu"]
        XCTAssertTrue(app.swipeUp(toReveal: menu))
        menu.tap()
        let places = (0..<8).map { app.buttons["quickMenu.edit.\($0)"] }
        func says(_ at: Int, _ name: String, line: UInt = #line) {
            let holds = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@", name), object: places[at])
            XCTAssertEqual(XCTWaiter().wait(for: [holds], timeout: 8), .completed, "\(at) is \(places[at].exists ? places[at].label : "gone")", line: line)
        }
        XCTAssertTrue(places[0].waitForExistence(timeout: 8))
        says(0, "Brush")
        // The first action can reach the very last slot and come back.
        places[0].press(forDuration: 0.05, thenDragTo: places[5], withVelocity: .slow, thenHoldForDuration: 0.2)
        says(4, "Undo")
        says(5, "Brush")
        places[5].press(forDuration: 0.05, thenDragTo: places[0], withVelocity: .slow, thenHoldForDuration: 0.2)
        says(0, "Brush")
        says(5, "Undo")
        // Undo to the top, and the others make room.
        places[5].press(forDuration: 0.05, thenDragTo: places[0], withVelocity: .slow, thenHoldForDuration: 0.2)
        says(0, "Undo")
        says(1, "Brush")
        says(5, "Smaller brush")
        // Another action.
        places[1].tap()
        let save = app.buttons["deck.offer.save"]
        XCTAssertTrue(app.buttons["quickMenu.own"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.swipeUp(toReveal: save))
        save.tap()
        says(1, "Save")
        // One more, a key of one's own.
        app.buttons["quickMenu.add"].tap()
        app.buttons["quickMenu.own"].tap()
        let key = app.textFields["deck.keys.character"]
        XCTAssertTrue(key.waitForExistence(timeout: 8))
        key.tap()
        key.typeText("P")
        app.buttons["Add"].tap()
        says(6, "P")
        capture("quick-menu-settings", app)
        for _ in 0..<3 {
            places[2].tap()
            app.buttons["quickMenu.remove"].tap()
            XCTAssertTrue(places[2].waitForExistence(timeout: 8))
        }
        XCTAssertTrue(places[4].waitForNonExistence(timeout: 8))
        places[2].tap()
        XCTAssertTrue(app.buttons["quickMenu.own"].waitForExistence(timeout: 8))
        XCTAssertFalse(app.buttons["quickMenu.remove"].exists, "Four stay")
        // On a folded Duo, Back is in a separate toolbar.
        let back = app.buttons["BackButton"].firstMatch
        (back.exists ? back : app.navigationBars.buttons.firstMatch).tap()
        XCTAssertTrue(app.buttons["quickMenu.reset"].waitForExistence(timeout: 8))
        app.buttons["quickMenu.reset"].tap()
        says(0, "Brush")
        says(5, "Undo")
    }

    func testWhatStandsInTheWayIsSaid() {
        var app = launch("over 0.5 0.5", [], ["EM_UI_PENCIL_PLACES": "0"])
        openPencilSettings(app)
        let update = "EternalMonitor on this PC needs an update"
        XCTAssertTrue(app.staticTexts[update].firstMatch.waitForExistence(timeout: 8), app.debugDescription)
        XCTAssertFalse(app.buttons["settings.quickMenu"].exists)
        app.terminate()
        app = launch("over 0.5 0.5", ["-pencil.doubleTap", "menu"], ["EM_UI_PENCIL_SYSTEM": "off"])
        openPencilSettings(app)
        let off = UIDevice.current.userInterfaceIdiom == .phone
            ? "Off in iOS. Change it in the iPhone's Settings > Apple Pencil."
            : "Off in iPadOS. Change it in the iPad's Settings > Apple Pencil."
        XCTAssertTrue(app.staticTexts[off].firstMatch.waitForExistence(timeout: 8), app.debugDescription)
    }
}

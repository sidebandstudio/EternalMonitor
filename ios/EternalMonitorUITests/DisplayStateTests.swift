import XCTest

/// Stream states that need no PC, shown through the debug UI preview.
final class DisplayStateTests: UITestCase {
    func testTabletAreaBlankAndReturn() {
        let device = XCUIDevice.shared
        let original = device.orientation
        rotate(.portrait)
        // XCTest can report .unknown on first launch. Leaving that value
        // set keeps the simulator sideways for the rest of the suite.
        defer { rotate(original.isValidInterfaceOrientation ? original : .portrait) }
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-uiTestProbe", "YES"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "tablet"
        launchCleanly(app)
        func capture(_ name: String) {
            let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
            attachment.name = name
            attachment.lifetime = .keepAlways
            add(attachment)
        }
        let area = app.buttons["tablet.area"]
        XCTAssertTrue(area.waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["display.settings"].exists)
        let center = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        let probe = app.descendants(matching: .any)["debug.probe"].firstMatch
        func checkPresses(_ count: Int) {
            let expected = NSPredicate(format: "value CONTAINS %@", "tabletPresses=\(count)")
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: expected, object: probe)], timeout: 5), .completed)
        }
        area.tap()
        app.buttons["tablet.reset"].tap()
        app.buttons["Apple Pencil"].tap()
        app.buttons["tablet.done"].tap()
        let fingerHint = NSPredicate(format: "label CONTAINS %@", "For touch, choose Finger in Active area.")
        XCTAssertTrue(app.descendants(matching: .any).matching(fingerHint).firstMatch.waitForExistence(timeout: 5))
        capture("graphics-tablet")
        center.tap()
        checkPresses(0)
        area.tap()
        let slider = app.sliders["Size"]
        XCTAssertTrue(slider.waitForExistence(timeout: 5))
        slider.adjust(toNormalizedSliderPosition: 0.5)
        app.buttons["Finger"].tap()
        // A run that stopped halfway leaves it on, and Reset area keeps it.
        let moveOnly = app.switches["tablet.moveOnly"]
        func flipMoveOnly(to on: Bool) {
            XCTAssertTrue(moveOnly.waitForExistence(timeout: 5))
            if (moveOnly.value as? String == "1") != on {
                moveOnly.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
            }
            XCTAssertEqual(moveOnly.value as? String, on ? "1" : "0")
        }
        flipMoveOnly(to: false)
        capture("tablet-area")
        app.buttons["tablet.done"].tap()
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.08, dy: 0.5)).tap()
        checkPresses(0)
        center.tap()
        checkPresses(1)
        // Move without clicking: the same tap no longer presses.
        area.tap()
        flipMoveOnly(to: true)
        capture("tablet-move-only")
        app.buttons["tablet.done"].tap()
        center.tap()
        area.tap()
        flipMoveOnly(to: false)
        app.buttons["tablet.done"].tap()
        // Counted once more below: the tap in between added nothing.
        checkPresses(1)
        app.buttons["tablet.blank"].tap()
        let wake = app.buttons["tablet.wake"]
        XCTAssertTrue(wake.waitForExistence(timeout: 5))
        XCTAssertFalse(area.exists)
        capture("tablet-blank")
        center.tap()
        checkPresses(2)
        wake.tap()
        XCTAssertTrue(area.waitForExistence(timeout: 5))
        capture("tablet-finger")
        rotate(.landscapeLeft)
        let landscape = NSPredicate { view, _ in
            guard let window = view as? XCUIApplication else { return false }
            return window.frame.width > window.frame.height
        }
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: landscape, object: app)], timeout: 5), .completed)
        // The contact area follows the rotated screen. Draw at the centre,
        // then switch back to the default Pencil surface before leaving.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        checkPresses(3)
        area.tap()
        app.buttons["tablet.reset"].tap()
        app.buttons["Apple Pencil"].tap()
        // On a phone's short side, reaching Reset area scrolled Done away.
        let done = app.buttons["tablet.done"]
        if done.frame.minY < app.frame.minY { app.scrollViews.firstMatch.swipeDown() }
        done.tap()
        capture("tablet-landscape")
        app.buttons["tablet.disconnect"].tap()
        XCTAssertTrue(area.waitForNonExistence(timeout: 5))
    }

    func testMissingTabletDisplayCanStillDisconnect() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "tablet-missing"
        launchCleanly(app)
        XCTAssertTrue(app.staticTexts["Waiting for a display"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["tablet.blank"].isEnabled)
        XCTAssertTrue(app.buttons["tablet.disconnect"].isHittable)
    }

    func testHeldPictureSaysItIsBeingRestored() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "restoring"
        launchCleanly(app)
        let note = app.otherElements["display.restoringPicture"]
        XCTAssertTrue(note.waitForExistence(timeout: 10), "a held picture must not look like a live one")
        XCTAssertEqual(note.label, "Restoring the picture")
        // The note is not a card over the controls: Disconnect still works.
        // The HUD hides five seconds after it appears, which a starved
        // runner can spend launching; a tap on the picture brings it back.
        let disconnect = app.buttons["display.disconnect"]
        var hittable = false
        for _ in 0..<3 where !hittable {
            if !disconnect.exists { app.revealHUD(.tap) }
            let check = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: disconnect)
            hittable = XCTWaiter().wait(for: [check], timeout: 5) == .completed
        }
        XCTAssertTrue(hittable)
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "restoring-picture"
        screenshot.lifetime = .keepAlways
        add(screenshot)
    }

    func testALockedPCSaysSoOverTheHeldPicture() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "locked"
        launchCleanly(app)
        let note = app.otherElements["display.pcLocked"]
        XCTAssertTrue(note.waitForExistence(timeout: 10), "a locked PC must not look like a frozen picture")
        XCTAssertEqual(note.label, "Your PC is locked. Unlock it to continue.")
        XCTAssertFalse(app.otherElements["display.restoringPicture"].exists)
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "pc-locked"
        screenshot.lifetime = .keepAlways
        add(screenshot)
    }

    func testAPCWithNoDisplaySaysSoOverTheHeldPicture() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "no-display"
        launchCleanly(app)
        let note = app.otherElements["display.pcNoDisplay"]
        XCTAssertTrue(note.waitForExistence(timeout: 10), "a PC with no display on must not look like a frozen picture")
        XCTAssertEqual(note.label, "Your PC has no active display. Turn on a screen to continue.")
        XCTAssertFalse(app.otherElements["display.pcLocked"].exists)
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "pc-no-display"
        screenshot.lifetime = .keepAlways
        add(screenshot)
    }
}

import XCTest

/// Stream states that need no PC, shown through the debug UI preview.
final class DisplayStateTests: UITestCase {
    func testTabletAreaBlankAndReturn() {
        rotate(.portrait)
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
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 10))
        let center = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        let probe = app.descendants(matching: .any)["debug.probe"].firstMatch
        func checkPresses(_ count: Int, file: StaticString = #filePath, line: UInt = #line) {
            let expected = NSPredicate(format: "value CONTAINS %@", "tabletPresses=\(count) ")
            let wait = XCTNSPredicateExpectation(predicate: expected, object: probe)
            XCTAssertEqual(XCTWaiter().wait(for: [wait], timeout: 5), .completed,
                           "Expected \(count) presses, got \(probe.value ?? "no probe")", file: file, line: line)
        }
        /// A run that stopped halfway leaves its choices saved.
        func set(_ tile: String, to value: String) {
            app.openControls()
            // Where a finger is all there is, nothing offers to change it.
            if tile == "tablet.tool", !deviceTakesPencil { return XCTAssertFalse(app.buttons[tile].exists) }
            let tile = app.buttons[tile]
            if tile.value as? String != value { tile.tap() }
            let expected = NSPredicate(format: "value == %@", value)
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: expected, object: tile)], timeout: 5), .completed)
        }
        /// A small iPhone shows it only after some scrolling.
        func press(_ button: String) {
            XCTAssertTrue(app.swipeUp(toReveal: app.buttons[button]))
            app.buttons[button].tap()
        }
        func resetArea() {
            app.openControls()
            app.buttons["tablet.area"].tap()
            press("tablet.reset")
        }
        resetArea()
        press("display.done")
        set("tablet.moveOnly", to: "Off")
        set("tablet.tool", to: "Apple Pencil")
        app.closeControls()
        if deviceTakesPencil {
            let fingerHint = NSPredicate(format: "label CONTAINS %@", "To draw with a finger, tap the bar at the top.")
            XCTAssertTrue(app.descendants(matching: .any).matching(fingerHint).firstMatch.waitForExistence(timeout: 5))
            capture("graphics-tablet")
            center.tap()
            checkPresses(0)
        } else {
            capture("graphics-tablet")
        }
        set("tablet.tool", to: "Finger")
        app.buttons["tablet.area"].tap()
        let slider = app.sliders["Size"]
        XCTAssertTrue(slider.waitForExistence(timeout: 5))
        slider.adjust(toNormalizedSliderPosition: 0.5)
        capture("tablet-area")
        press("display.done")
        app.closeControls()
        // The tap that closed the panel pressed nothing, nor does one beside
        // the smaller area.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.08, dy: 0.5)).tap()
        checkPresses(0)
        center.tap()
        checkPresses(1)
        // Move without clicking: the same tap no longer presses.
        set("tablet.moveOnly", to: "On")
        capture("tablet-move-only")
        app.closeControls()
        center.tap()
        set("tablet.moveOnly", to: "Off")
        // Counted once more below: the tap in between added nothing.
        checkPresses(1)
        set("tablet.blank", to: "On")
        app.closeControls()
        capture("tablet-blank")
        center.tap()
        checkPresses(2)
        set("tablet.blank", to: "Off")
        app.closeControls()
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
        resetArea()
        press("display.done")
        set("tablet.tool", to: "Apple Pencil")
        capture("tablet-landscape")
        app.tapControl("display.disconnect", until: app.buttons["settings.button"])
    }

    /// The first steps make room for whoever draws, the strokes show and go
    /// again, and none shows where none is wanted.
    func testTabletShowsStrokesForAMoment() {
        rotate(.portrait)
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlsFound", "YES", "-tablet.tool", "finger"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "tablet"
        launchCleanly(app)
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 10))
        func capture(_ name: String) {
            let attachment = XCTAttachment(screenshot: app.screenshot())
            attachment.name = name
            attachment.lifetime = .keepAlways
            add(attachment)
        }
        /// Beside the grid's lines, on the way of the finger.
        let ways = (0..<12).map { CGPoint(x: app.frame.width * (0.3 + 0.033 * CGFloat($0)), y: app.frame.height * 0.5 + 14) }
        func inked() -> Bool {
            let picture = app.screenshot().image
            return ways.filter { picture.green(at: $0) > 200 }.count >= 10
        }
        func draw() {
            let origin = app.coordinate(withNormalizedOffset: .zero)
            origin.withOffset(CGVector(dx: app.frame.width * 0.25, dy: ways[0].y))
                .press(forDuration: 0.05, thenDragTo: origin.withOffset(CGVector(dx: app.frame.width * 0.75, dy: ways[0].y)))
        }
        func choose(_ tile: String, _ value: String) {
            app.openControls()
            let tile = app.buttons[tile]
            XCTAssertTrue(app.swipeUp(toReveal: tile))
            for _ in 0..<3 where tile.value as? String != value { tile.tap() }
            XCTAssertEqual(tile.value as? String, value)
            app.closeControls()
        }
        choose("tablet.strokes", "Off")
        choose("tablet.grid", "Fine")
        capture("tablet-grid-fine")
        draw()
        XCTAssertFalse(inked(), "strokes are off")
        choose("tablet.grid", "Off")
        capture("tablet-grid-off")
        choose("tablet.grid", "Wide")
        choose("tablet.strokes", "For a few seconds")
        draw()
        // The card with the first steps would lie over it.
        XCTAssertTrue(inked(), "the stroke shows at once")
        capture("tablet-strokes")
        let gone = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in !inked() }, object: nil)
        XCTAssertEqual(XCTWaiter().wait(for: [gone], timeout: 20), .completed, "it goes by itself")
        choose("tablet.moveOnly", "On")
        draw()
        XCTAssertFalse(inked(), "the finger only moves the pointer")
        choose("tablet.moveOnly", "Off")
        choose("tablet.blank", "On")
        draw()
        XCTAssertFalse(inked(), "a dark screen stays dark")
        choose("tablet.blank", "Off")
    }

    func testMissingTabletDisplayCanStillDisconnect() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "tablet-missing"
        launchCleanly(app)
        XCTAssertTrue(app.staticTexts["The monitor you draw on isn't connected"].waitForExistence(timeout: 10))
        app.openControls()
        XCTAssertFalse(app.buttons["tablet.blank"].isEnabled)
        XCTAssertTrue(app.buttons["display.disconnect"].isHittable)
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
        app.openControls()
        XCTAssertTrue(app.buttons["display.disconnect"].isHittable)
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "restoring-picture"
        screenshot.lifetime = .keepAlways
        add(screenshot)
    }

    /// The system-colored notice must be legible on its own. A bright
    /// desktop or a colored icon elsewhere must not make a missing note pass.
    private func captureNotice(_ name: String, on app: XCUIApplication, note: XCUIElement) {
        XCTAssertTrue(app.frame.contains(note.frame), "The notice fits on the picture")
        for (label, element) in [(name, app as XCUIElement), (name + "-notice", note)] {
            let shot = XCTAttachment(screenshot: element.screenshot())
            shot.name = label
            shot.lifetime = .keepAlways
            add(shot)
        }
    }

    func testAWeakWiFiIsNamedOverThePictureAndNotOverThePanel() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-tourWaits", "NO", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "weak-wifi"
        launchCleanly(app)
        let note = app.descendants(matching: .any)["display.weakWiFi"]
        XCTAssertTrue(note.waitForExistence(timeout: 10), "a picture that lags must say why")
        XCTAssertEqual(note.label, "Weak Wi-Fi")
        captureNotice("weak-wifi", on: app, note: note)
        app.openControls()
        XCTAssertTrue(app.buttons["display.disconnect"].isHittable)
        XCTAssertTrue(note.waitForNonExistence(timeout: 5), "the open panel must not be covered")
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
        captureNotice("pc-locked", on: app, note: note)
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
        captureNotice("pc-no-display", on: app, note: note)
    }
}

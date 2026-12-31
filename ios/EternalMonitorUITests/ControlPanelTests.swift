import XCTest

/// The handle and the panel over a made-up PC that answers what is asked
/// (`EM_UI_PREVIEW=second|mirror|draw`), or one too old for it (`display`).
final class ControlPanelTests: UITestCase {
    /// `handle`: where it sits. Fixed for the whole run: with nil it can move.
    private func launch(_ preview: String, _ environment: [String: String] = [:], _ arguments: [String] = [],
                        handle: String? = "0.5", soundHere: Bool = false) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", soundHere ? "YES" : "NO", "-pictureFit", "fit",
                               "-controlPC", "YES", "-controlsFound", "YES"] + (handle.map { ["-controls.handle", $0] } ?? []) + arguments
        app.launchEnvironment = environment
        app.launchEnvironment["EM_UI_PREVIEW"] = preview
        launchCleanly(app)
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 15))
        return app
    }

    private func wait(_ element: XCUIElement, _ format: String, _ value: String, timeout: TimeInterval = 5) {
        let predicate = NSPredicate(format: format, value)
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: predicate, object: element)], timeout: timeout),
                       .completed, "\(element): \(element.exists ? "\(element.label), \(element.value ?? "")" : "gone")")
    }

    private func capture(_ name: String, app: XCUIElement) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    func testLinuxDrawingWithoutAPenPointsToDesktopAccess() {
        let app = launch("mirror", ["EM_UI_PC_LINUX": "1", "EM_UI_PC_DRAWING": "1", "EM_UI_PC_NO_PEN": "1"])
        let warning = app.descendants(matching: .any)["display.penUnavailable"].firstMatch
        XCTAssertTrue(warning.waitForExistence(timeout: 10))
        XCTAssertTrue(warning.label.contains("To draw with Apple Pencil, turn on pen input in EternalMonitor on Linux."), warning.label)
        let falseClaim = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Apple Pencil and keyboard control"))
        XCTAssertFalse(falseClaim.firstMatch.exists)
        capture("linux-pen-disabled", app: app)
        app.openControls()
        XCTAssertTrue(warning.waitForNonExistence(timeout: 5))
        app.closeControls()
        XCTAssertTrue(warning.waitForExistence(timeout: 10))
    }

    func testLinuxExplainsTheMicrophoneBeforeItStarts() {
        let app = launch("mirror", ["EM_UI_MIC": "ready", "EM_UI_PC_LINUX": "1"])
        app.openControls()
        let setup = app.buttons["mic.setup"]
        XCTAssertTrue(app.swipeUp(toReveal: setup))
        setup.tap()
        let linux = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "PipeWire")).firstMatch
        XCTAssertTrue(linux.waitForExistence(timeout: 8))
        XCTAssertFalse(app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Steam Streaming Microphone")).firstMatch.exists)
        XCTAssertFalse(app.buttons["mic.stop"].exists)
        capture("microphone-consent-linux", app: app)
        app.buttons["Cancel"].firstMatch.tap()
        XCTAssertTrue(linux.waitForNonExistence(timeout: 8))
        XCTAssertFalse(app.buttons["mic.stop"].exists)
    }

    func testMicrophoneRequiresAChoiceAndStopStaysAboveSettings() {
        let app = launch("mirror", ["EM_UI_MIC": "ready"])
        let setup = app.buttons["mic.setup"], stop = app.buttons["mic.stop"]
        XCTAssertFalse(stop.exists)
        app.openControls()
        XCTAssertTrue(app.swipeUp(toReveal: setup))
        capture("microphone-controls", app: app)
        setup.tap()
        let once = app.buttons["Share this time"]
        XCTAssertTrue(once.waitForExistence(timeout: 8))
        XCTAssertTrue(app.buttons["Share automatically with this PC"].exists)
        XCTAssertFalse(stop.exists)
        capture("microphone-consent", app: app)
        // The choice of sound alone starts nothing.
        let voice = app.switches["mic.voice"].firstMatch
        XCTAssertTrue(voice.waitForExistence(timeout: 8))
        XCTAssertEqual(voice.value as? String, "1")
        // SwiftUI exposes the full text row as the switch. Press the thumb
        // at the trailing edge for more than one frame on every screen size.
        voice.coordinate(withNormalizedOffset: CGVector(dx: 1, dy: 0.5))
            .withOffset(CGVector(dx: -24, dy: 0)).press(forDuration: 0.15)
        wait(voice, "value == %@", "0")
        XCTAssertFalse(stop.exists)
        XCTAssertTrue(once.isHittable)
        once.tap()
        XCTAssertTrue(stop.waitForExistence(timeout: 10))
        XCTAssertTrue(app.descendants(matching: .any)["mic.level"].waitForExistence(timeout: 8))
        XCTAssertTrue(setup.label.contains("Original audio"), setup.label)
        XCTAssertLessThanOrEqual(stop.frame.maxY, app.controlPanel.frame.minY)
        capture("microphone-level", app: app)
        app.closeControls()
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 5))
        XCTAssertFalse(stop.frame.intersects(app.controlsHandle.frame))
        app.openControls()
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        XCTAssertTrue(stop.isHittable)
        XCTAssertLessThanOrEqual(stop.frame.maxY, app.buttons["settings.done"].frame.minY)
        capture("microphone-settings", app: app)
        stop.tap()
        XCTAssertTrue(stop.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["settings.done"].exists)
    }

    func testAutomaticMicrophoneSharingCanBeRevokedWhileLive() {
        let app = launch("mirror", ["EM_UI_MIC": "ready"])
        let setup = app.buttons["mic.setup"], stop = app.buttons["mic.stop"]
        app.openControls()
        XCTAssertTrue(app.swipeUp(toReveal: setup))
        setup.tap()
        let automatic = app.buttons["Share automatically with this PC"]
        XCTAssertTrue(automatic.waitForExistence(timeout: 8))
        automatic.tap()
        XCTAssertTrue(stop.waitForExistence(timeout: 10))
        setup.tap()
        let revoke = app.buttons["Turn off automatic sharing"]
        XCTAssertTrue(revoke.waitForExistence(timeout: 8))
        revoke.tap()
        XCTAssertTrue(stop.waitForNonExistence(timeout: 5))
        setup.tap()
        XCTAssertTrue(automatic.waitForExistence(timeout: 8))
    }

    /// Hidden in Settings, the bar says once how to get it back. Then a tap in
    /// its place is the PC's, and a finger held there opens the panel.
    func testAHiddenBarSaysTheWayBackAndAlwaysOpens() throws {
        let app = launch("second", ["EM_UI_HANDLE_GOES": "1"], ["-hidesHandle", "YES", "-uiTestProbe", "YES"])
        let place = app.controlsHandle.frame
        let ok = app.buttons["display.handleGoes.ok"]
        XCTAssertTrue(ok.waitForExistence(timeout: 10))
        XCTAssertGreaterThanOrEqual(ok.frame.height, 44)
        // It is there before it has faded in.
        Thread.sleep(forTimeInterval: 1)
        capture("bar-goes", app: app)
        ok.tap()
        XCTAssertTrue(ok.waitForNonExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 0.5)
        capture("bar-hidden", app: app)
        let there = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: place.midX, dy: place.midY))
        let disconnect = app.buttons["display.disconnect"]
        there.tap()
        XCTAssertFalse(disconnect.waitForExistence(timeout: 1.5), "a tap belongs to the PC")
        there.press(forDuration: 1)
        XCTAssertTrue(disconnect.waitForExistence(timeout: 5), "a finger held there opens the panel")
        app.closeControls()
        if UIDevice.current.userInterfaceIdiom == .pad {
            // The iOS 18 simulator can drop modifiers on the first key.
            // First check that a plain arrow reaches the PC with the panel closed.
            let before = try XCTUnwrap(app.inputs)
            app.typeKey(.downArrow, modifierFlags: [])
            XCTAssertFalse(disconnect.waitForExistence(timeout: 1), "an arrow alone belongs to the PC")
            XCTAssertGreaterThan(try XCTUnwrap(app.inputs), before)
            app.typeKey(.downArrow, modifierFlags: [.control, .option, .command])
            XCTAssertTrue(disconnect.waitForExistence(timeout: 5), "and so does the keyboard")
        }
    }

    /// The first hint is all on the screen in the largest text, with the
    /// handle in the middle and at either end.
    func testTheHintStaysOnTheScreen() {
        for place in ["0.5", "0.05", "0.95"] {
            let app = launch("second", [:], ["-controlsFound", "NO", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"],
                             handle: place)
            let hint = app.buttons["Tap here for text size, sound and more"]
            XCTAssertTrue(hint.waitForExistence(timeout: 10), place)
            Thread.sleep(forTimeInterval: 0.6)  // It has faded in.
            XCTAssertTrue(app.windows.firstMatch.frame.contains(hint.frame), "\(place): \(hint.frame) in \(app.windows.firstMatch.frame)")
            // Its tip may reach into the room for a finger, not over the bar.
            XCTAssertGreaterThan(hint.frame.minY, app.controlsHandle.frame.midY + 3, place)
            capture("hint-\(place)", app: app)
        }
    }

    func testEveryChoiceIsMadeAndConfirmed() {
        let app = launch("second")
        app.openControls()
        let turn = app.buttons["display.turn"]
        XCTAssertEqual(turn.label, "Upright")
        turn.tap()
        wait(turn, "label == %@", "Sideways")
        // Below the edge on a small iPhone.
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["display.text.3"]))
        app.buttons["display.text.3"].tap()
        wait(app.buttons["display.text.3"], "isSelected == true AND value == %@", "Bigger and easier to tap")
        app.buttons["display.position"].tap()
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["display.side.1"]))
        app.buttons["display.side.1"].tap()
        XCTAssertTrue(app.buttons["display.side.1"].isSelected)
        app.buttons["display.done"].tap()
        wait(app.buttons["display.position"], "value == %@", "Left of PC")
        // To Mirror: the panel stays, with that mode's tiles.
        app.buttons["display.mode.2"].tap()
        let fit = app.buttons["display.pictureFit"]
        XCTAssertTrue(fit.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["display.text.3"].exists)
        XCTAssertFalse(app.buttons["display.position"].exists)
        wait(app.buttons["display.mode.2"], "isSelected == true AND label == %@", "Mirror")
        XCTAssertEqual(fit.value as? String, "Show everything")
        fit.tap()
        wait(fit, "value == %@", "Fill the screen")
        // To the tablet, which replaces the picture under the panel.
        app.buttons["display.mode.3"].tap()
        XCTAssertTrue(app.buttons["tablet.area"].waitForExistence(timeout: 5))
        app.closeControls()
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 5))
    }

    /// Beside the sound it is about, and only while that plays here. The
    /// made-up PC sends none.
    func testThePCPlaysTooWhenAsked() {
        let quiet = launch("second")
        quiet.openControls()
        XCTAssertEqual(quiet.buttons["display.sound"].value as? String, "On your PC")
        XCTAssertFalse(quiet.switches["display.soundOnBoth"].exists)
        for (preview, name) in [("second", "sound-on-both"), ("mirror", "sound-on-both-mirror")] {
            let app = launch(preview, soundHere: true)
            app.openControls()
            let both = app.switches["display.soundOnBoth"]
            XCTAssertTrue(app.swipeUp(toReveal: both))
            XCTAssertEqual(both.label, "Play on your PC too")
            XCTAssertEqual(both.value as? String, "0", "only here until someone wants both")
            capture("\(name)-off", app: app)
            both.tap()
            wait(both, "value == %@", "1")
            capture("\(name)-on", app: app)
        }
    }

    /// The row in the languages and sizes that need the most room.
    func testTheSoundRowFitsEveryLanguage() {
        for (name, arguments) in [("de", ["-AppleLanguages", "(de)", "-appLanguage", "de"]), ("ar", ["-AppleLanguages", "(ar)", "-appLanguage", "ar"]),
                                  ("largest", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])] {
            let app = launch("second", [:], arguments, soundHere: true)
            app.openControls()
            let both = app.switches["display.soundOnBoth"]
            XCTAssertTrue(app.swipeUp(toReveal: both), name)
            // With the largest text it's higher than what is left below, and scrolls.
            let window = app.windows.firstMatch.frame
            XCTAssertTrue(both.frame.minX >= window.minX - 1 && both.frame.maxX <= window.maxX + 1, "\(name): \(both.frame)")
            capture("sound-on-both-\(name)", app: app)
        }
    }

    /// A Mac: what it can't do isn't there, and everything that is works.
    func testAMac() {
        let app = launch("mac")
        app.openControls()
        for hidden in ["display.mode.3", "display.sound", "display.turn", "display.text.1"] {
            XCTAssertFalse(app.buttons[hidden].exists, hidden)
        }
        XCTAssertTrue(app.buttons["display.keyboard"].exists)
        capture("mac-second", app: app)
        app.buttons["display.position"].tap()
        capture("mac-position", app: app)
        app.buttons["display.side.1"].tap()
        app.buttons["display.done"].tap()
        wait(app.buttons["display.position"], "value == %@", "Left of Mac")
        app.buttons["display.mode.2"].tap()
        // None of the others shows while Mirror is on its way.
        XCTAssertFalse(app.buttons["display.turn"].exists)
        let fit = app.buttons["display.pictureFit"]
        XCTAssertTrue(fit.waitForExistence(timeout: 5))
        wait(app.buttons["display.mode.2"], "isSelected == true AND label == %@", "Mirror")
        fit.tap()
        wait(fit, "value == %@", "Fill the screen")
        capture("mac-mirror", app: app)
        // Back again: turning and text size don't come with it.
        app.buttons["display.mode.1"].tap()
        XCTAssertTrue(app.buttons["display.position"].waitForExistence(timeout: 5))
        for hidden in ["display.turn", "display.text.1"] { XCTAssertFalse(app.buttons[hidden].exists, hidden) }
    }

    /// A Mac that has this device's settings is called a Mac, and only what it
    /// has is said to be there.
    func testAMacThatHasTheSettings() {
        var app = launch("mac", ["EM_UI_PC_SETTINGS": "1"])
        app.openControls()
        let touch = app.switches["display.touch"]
        XCTAssertTrue(app.swipeUp(toReveal: touch))
        XCTAssertTrue(touch.label.contains("Touch controls your Mac"), touch.label)
        capture("mac-has-settings", app: app)
        app.terminate()

        app = launch("mac", ["EM_UI_PC_DRAWING": "1"])
        XCTAssertTrue(app.buttons["display.note.off"].waitForExistence(timeout: 20))
        XCTAssertEqual(app.staticTexts["display.note"].label, "Drawing mode is on. Apple Pencil and keyboard control Studio Mac, your fingers don't")
        app.openControls()
        let drawing = app.switches["display.drawingMode"]
        XCTAssertTrue(app.swipeUp(toReveal: drawing))
        capture("mac-drawing-in-panel", app: app)
        app.buttons["display.settings"].tap()
        let moved = app.descendants(matching: .any)["settings.moved"].firstMatch
        XCTAssertTrue(moved.waitForExistence(timeout: 10))
        // The button is called after this device.
        let button = UIDevice.current.userInterfaceIdiom == .phone ? "iPhone settings" : "iPad settings"
        XCTAssertEqual(moved.label, "Touch and picture are now on Studio Mac: open EternalMonitor there and click \(button).")
        capture("mac-settings-moved", app: app)
    }

    func testDrawingWithoutPencilSupportExplainsItOnlyOverThePicture() {
        let app = launch("mac-no-control", ["EM_UI_PC_DRAWING": "1"])
        let pen = app.descendants(matching: .any)["display.penUnavailable"].firstMatch
        XCTAssertTrue(pen.waitForExistence(timeout: 10))
        XCTAssertTrue(pen.label.contains("Accessibility"), pen.label)
        let note = app.staticTexts["display.note"]
        XCTAssertTrue(note.waitForExistence(timeout: 10))
        XCTAssertEqual(note.label, "Drawing mode is on, so your fingers do nothing on the picture")
        XCTAssertTrue(app.buttons["display.note.off"].isHittable)
        XCTAssertFalse(pen.frame.intersects(note.frame))
        capture("drawing-without-pen", app: app)
        app.openControls()
        XCTAssertTrue(pen.waitForNonExistence(timeout: 5))
        XCTAssertFalse(note.exists)
        capture("drawing-without-pen-panel", app: app)
        app.closeControls()
        XCTAssertTrue(pen.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["display.note.off"].isHittable)
    }

    /// Where the panel fades out, a button is dark and can't be pressed.
    func testNothingIsPressedInTheDarkEdge() throws {
        let app = launch("mirror", ["EM_UI_PC_DRAWING": "1"])
        app.openControls()
        let panel = app.controlPanel, disconnect = app.buttons["display.disconnect"]
        let edge = panel.frame.maxY
        let row = disconnect.frame
        try XCTSkipUnless(row.minY < edge - 4 && row.maxY > edge, "It isn't at the edge of this screen")
        capture("panel-dark-edge", app: app)
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: row.midX, dy: (max(row.minY, edge - 32) + edge) / 2)).tap()
        XCTAssertFalse(panel.waitForNonExistence(timeout: 3), "It was pressed all the same")
        // The same button in the light.
        XCTAssertTrue(app.swipeUp(toReveal: disconnect))
        app.touch(disconnect)
        XCTAssertTrue(panel.waitForNonExistence(timeout: 5))
    }

    /// A Mac that can't be controlled: no keyboard, and the rest stays.
    func testAMacThatCannotBeControlled() {
        let app = launch("mac-no-control", ["EM_UI_PC_REFUSES": "1"])
        app.openControls()
        XCTAssertFalse(app.buttons["display.keyboard"].exists)
        XCTAssertTrue(app.buttons["display.position"].exists && app.buttons["display.stayAwake"].exists)
        app.buttons["display.mode.2"].tap()
        let sentence = app.descendants(matching: .any)["display.screenFailure"].firstMatch
        XCTAssertTrue(sentence.waitForExistence(timeout: 5))
        XCTAssertEqual(sentence.label, "Your Mac couldn't change to Mirror.")
    }

    /// A screen reader hears that a choice is on its way from the choice.
    func testAChoiceOnItsWaySaysSo() {
        let app = launch("second", ["EM_UI_PC_SLOW": "4000"])
        app.openControls()
        let bigger = app.buttons["display.text.3"]
        XCTAssertTrue(app.swipeUp(toReveal: bigger))
        bigger.tap()
        wait(bigger, "isSelected == true AND value == %@", "Changing…", timeout: 3)
        XCTAssertEqual(app.buttons["display.text.1"].value as? String, "More room for windows")
        wait(bigger, "value == %@", "Bigger and easier to tap", timeout: 10)
        app.buttons["display.position"].tap()
        let left = app.buttons["display.side.1"]
        XCTAssertTrue(app.swipeUp(toReveal: left))
        left.tap()
        wait(left, "isSelected == true AND value == %@", "Changing…", timeout: 3)
        wait(left, "isSelected == true AND value == %@", "", timeout: 10)
    }

    /// Between two monitors it is on no side, says so, and goes to each.
    func testAnIPadBetweenTwoMonitors() {
        let app = launch("second", ["EM_UI_PC_SIDE": "5"])
        app.openControls()
        wait(app.buttons["display.position"], "value == %@", "Between your monitors")
        capture("between-tiles", app: app)
        app.buttons["display.position"].tap()
        let place = app.staticTexts["display.side"]
        XCTAssertTrue(place.waitForExistence(timeout: 5))
        XCTAssertEqual(place.label, "Between your monitors")
        for side in 1...4 { XCTAssertFalse(app.buttons["display.side.\(side)"].isSelected) }
        capture("between-position", app: app)
        let above = app.buttons["display.side.3"]
        above.tap()
        wait(above, "isSelected == true AND value == %@", "")
        capture("above-selected", app: above)
        app.buttons["display.done"].tap()
        wait(app.buttons["display.position"], "value == %@", "Above PC")
    }

    /// With the panel closed there is only the picture, until the PC is done.
    func testAChangeOfModeShowsUntilThePCIsDone() {
        let app = launch("mirror", ["EM_UI_PC_SLOW": "8000"])
        app.openControls()
        app.buttons["display.mode.1"].tap()
        let coming = app.descendants(matching: .any)["display.modeOnItsWay"].firstMatch
        XCTAssertTrue(coming.waitForExistence(timeout: 5))
        XCTAssertEqual(coming.label, "Adding your second screen")
        XCTAssertTrue(coming.waitForNonExistence(timeout: 15))
        app.openControls()
        XCTAssertTrue(app.buttons["display.mode.1"].isSelected)
    }

    func testAPCThatCouldNotDoItSaysSoOnce() {
        let app = launch("second", ["EM_UI_PC_REFUSES": "1"])
        app.openControls()
        app.buttons["display.mode.2"].tap()
        let sentence = app.descendants(matching: .any)["display.screenFailure"].firstMatch
        XCTAssertTrue(sentence.waitForExistence(timeout: 5))
        XCTAssertEqual(sentence.label, "Your PC couldn't change to Mirror.")
        XCTAssertTrue(app.buttons["display.mode.1"].isSelected)
        XCTAssertTrue(sentence.waitForNonExistence(timeout: 12))
    }

    /// The second screen lies on its side. In a device held upright that
    /// leaves bars, so how it shows can be chosen; otherwise there is nothing
    /// to choose.
    func testThePictureCanBeChosenWhileTheSecondScreenHasBars() {
        rotate(.landscapeLeft)
        let app = launch("second")
        assertTurned(app, to: .landscapeLeft)
        app.openControls()
        let fit = app.buttons["display.pictureFit"]
        XCTAssertTrue(app.buttons["display.position"].exists)
        XCTAssertFalse(fit.exists)
        rotate(.portrait)
        assertTurned(app, to: .portrait)
        XCTAssertTrue(fit.waitForExistence(timeout: 5))
        fit.tap()
        wait(fit, "value == %@", "Fill the screen")
        capture("second-screen-bars", app: app)
        fit.tap()
        wait(fit, "value == %@", "Show everything")
    }

    /// As a touchscreen's, all fingers go to the PC, three at once too. The
    /// handle is then the only way to the panel, upright and sideways.
    func testTheHandleOpensThePanelWhileFingersAreATouchscreen() throws {
        let app = launch("second", ["EM_UI_PC_TOUCHSCREEN": "1"], ["-fingersAreTouch", "YES", "-uiTestProbe", "YES"])
        for orientation in [UIDeviceOrientation.portrait, .landscapeLeft] {
            rotate(orientation)
            assertTurned(app, to: orientation)
            // iOS passes on no touch while the screen turns, and XCTest doesn't always wait for it.
            Thread.sleep(forTimeInterval: 1.5)
            let before = try XCTUnwrap(app.inputs)
            // XCUIElement's own finds nothing under a finger once the device is turned.
            let middle = CGPoint(x: app.frame.width / 2, y: app.frame.height / 2)
            let fingers = [-60.0, 0, 60].map { NSValue(cgPoint: CGPoint(x: middle.x + $0, y: middle.y)) }
            var error: NSString?
            XCTAssertTrue(EMTapFingersFromElement(app, fingers, &error), error as String? ?? "")
            XCTAssertFalse(app.controlPanel.waitForExistence(timeout: 2))
            XCTAssertGreaterThan(try XCTUnwrap(app.inputs), before)
            // It comes back once nothing is touched.
            app.openControls()
            capture("touchscreen-handle", app: app)
            app.closeControls()
        }
    }

    /// Only what this iPad does by itself, and where the rest is.
    func testAnOlderPC() {
        let app = launch("display")
        app.openControls()
        for shown in ["display.sound", "display.pictureFit", "display.stayAwake", "display.settings", "display.disconnect"] {
            XCTAssertTrue(app.buttons[shown].exists, shown)
        }
        for hidden in ["display.mode.1", "display.turn", "display.position", "display.text.1"] {
            XCTAssertFalse(app.buttons[hidden].exists, hidden)
        }
        let sentence = NSPredicate(format: "label CONTAINS %@", "use EternalMonitor on your PC")
        let said = app.controlPanel.descendants(matching: .any).matching(sentence).firstMatch
        XCTAssertTrue(said.exists)
        XCTAssertFalse(said.label.contains("text size"), "it has none: \(said.label)")
        capture("older-pc", app: app)
    }

    /// What 0.3.9 stored for the graphics tablet.
    func testTheActiveAreaOfAnEarlierVersionIsKept() {
        let app = launch("draw", [:], ["-tablet.tool", "finger", "-tablet.moveOnly", "YES", "-tablet.matchDisplay", "NO",
                                       "-tablet.scale", "0.54", "-tablet.horizontal", "0.82", "-tablet.vertical", "0.21"])
        app.openControls()
        if deviceTakesPencil { XCTAssertEqual(app.buttons["tablet.tool"].value as? String, "Finger") }
        XCTAssertEqual(app.buttons["tablet.moveOnly"].value as? String, "On")
        app.buttons["tablet.area"].tap()
        XCTAssertTrue(app.sliders.firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(app.sliders.allElementsBoundByIndex.map { $0.value as? String }, ["54%", "82%", "21%"])
        XCTAssertEqual(app.switches.firstMatch.value as? String, "0")
    }

    /// `openControls` tries again. A person shouldn't have to: nothing of
    /// iPadOS' own may lie over the handle.
    func testOneTapOnTheHandleIsEnough() {
        let app = launch("second")
        app.touch(app.controlsHandle)
        XCTAssertTrue(app.controlPanel.waitForExistence(timeout: 5))
    }

    /// The second tap lands beside the panel while it still comes in.
    func testAPanelOnItsWayInCanBeSentBack() {
        let app = launch("second", handle: "0.12")
        app.controlsHandle.doubleTap()
        XCTAssertTrue(app.controlPanel.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 5))
        app.openControls()
    }

    /// The handle slides out of the way and stays there. Pulled down it
    /// opens the panel.
    func testTheHandleSlidesAndPullsDown() {
        let app = launch("second", handle: nil)
        let start = app.controlsHandle.frame
        // An earlier run may have left it on the other side.
        let far = min(200, app.frame.width / 4)
        let by: CGFloat = start.midX < app.frame.midX - 2 ? far : -far
        XCTAssertGreaterThan(start.minY, 0, "the very edge is iPadOS' own")
        let handle = app.controlsHandle.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        handle.press(forDuration: 0.05, thenDragTo: handle.withOffset(CGVector(dx: by, dy: 0)))
        XCTAssertFalse(app.controlPanel.exists)
        // The drag may still be ending.
        let there = NSPredicate { _, _ in abs(app.controlsHandle.frame.midX - start.midX - by) < 20 }
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: there, object: nil)], timeout: 5), .completed,
                       "\(start) to \(app.controlsHandle.frame)")
        let moved = app.controlsHandle.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        moved.press(forDuration: 0.05, thenDragTo: moved.withOffset(CGVector(dx: 0, dy: 90)))
        XCTAssertTrue(app.controlPanel.waitForExistence(timeout: 5))
    }

    /// It is out of the way while someone draws, and comes back after.
    func testTheHandleLeavesWhileSomethingIsHeld() {
        let app = launch("second")
        let frame = app.controlsHandle.frame, bar = CGPoint(x: frame.midX, y: frame.midY)
        // Right beside the handle, at its height, it is the PC's picture.
        let beside = CGPoint(x: frame.maxX + 10, y: frame.midY)
        XCTAssertTrue(barShows(true, at: bar, within: 5))
        let lifted = expectation(description: "The finger is up again")
        EMHoldFinger(beside, 6) { held, error in
            XCTAssertTrue(held, error?.localizedDescription ?? "Touch synthesis failed")
            lifted.fulfill()
        }
        XCTAssertTrue(barShows(false, at: bar, within: 5), "It stays in the way of the finger")
        XCTAssertFalse(app.controlPanel.exists)
        wait(for: [lifted], timeout: 15)
        XCTAssertTrue(barShows(true, at: bar, within: 5))
        // A tap leaves it where it is.
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: beside.x, dy: beside.y)).tap()
        XCTAssertFalse(barShows(false, at: bar, within: 0.8))
    }

    /// Whether the bar can be seen at `place`, or can't, within `seconds`.
    /// Its element is there either way. The made-up PC's picture is dark.
    private func barShows(_ shows: Bool, at place: CGPoint, within seconds: TimeInterval) -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        repeat {
            if (XCUIScreen.main.screenshot().image.green(at: place) > 120) == shows { return true }
        } while Date() < deadline
        return false
    }

    /// The panel can stay open while the PC changes. It never lies over the
    /// words that say so, and they are on the screen.
    func testTheWordsAboutAChangeAreClearOfThePanel() {
        for size in ["UICTContentSizeCategoryL", "UICTContentSizeCategoryAccessibilityXXXL"] {
            for (name, orientation) in [("upright", UIDeviceOrientation.portrait), ("sideways", .landscapeLeft)] {
                rotate(orientation)
                let app = launch("mirror", ["EM_UI_PC_HOLD_MODE": "1"], ["-UIPreferredContentSizeCategoryName", size])
                assertTurned(app, to: orientation)
                app.openControls()
                app.buttons["display.mode.1"].tap()
                let words = app.descendants(matching: .any)["display.modeOnItsWay"].firstMatch
                XCTAssertTrue(words.waitForExistence(timeout: 5))
                let clear = NSPredicate { _, _ in
                    let (panel, words, screen) = (app.controlPanel.frame, words.frame, app.frame)
                    return (screen.width > screen.height) == orientation.isLandscape
                        && words.minY >= panel.maxY && words.maxY <= screen.maxY && panel.height > 150
                        && !app.buttons["display.hud"].exists
                }
                XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: clear, object: nil)], timeout: 10), .completed,
                               "\(size) \(name): panel \(app.controlPanel.frame), words \(words.frame), screen \(app.frame)")
                capture("words-\(name)-\(size.suffix(4))", app: app)
                app.terminate()
            }
        }
    }

    /// A hardware keyboard goes through the panel.
    func testTheKeyboardWorksThePanel() throws {
        try XCTSkipIf(EMHingeAvailable(), "The iPhone Duo's simulator passes on no hardware keys")
        let app = launch("second")
        app.openControls()
        let down = XCUIKeyboardKey.downArrow, right = XCUIKeyboardKey.rightArrow, left = XCUIKeyboardKey.leftArrow
        // First Second screen, then Sound, then Upright. On a narrow screen
        // the modes are one under the other and the tiles in twos, both
        // as near to the last mode.
        for key in app.frame.width < 520 ? [down, down, down, down, left, down] : [down, down, right, right] { app.typeKey(key, modifierFlags: []) }
        // XCTest's Return and Escape never arrive in the simulator.
        app.typeKey(.space, modifierFlags: [])
        wait(app.buttons["display.turn"], "label == %@", "Sideways")
    }

    /// In the largest text the last button is far below. The keyboard brings it
    /// into sight, and Space presses it only there.
    func testTheKeyboardPressesOnlyWhatIsSeen() throws {
        try XCTSkipIf(EMHingeAvailable(), "The iPhone Duo's simulator passes on no hardware keys")
        let app = launch("second", [:], ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
        app.openControls()
        let disconnect = app.buttons["display.disconnect"], panel = app.controlPanel
        func isSeen() -> Bool {
            disconnect.frame.minY >= panel.frame.minY && disconnect.frame.maxY <= panel.frame.maxY && disconnect.isHittable
        }
        func wait(_ what: String, _ condition: @escaping () -> Bool) {
            let seen = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in condition() }, object: nil)
            XCTAssertEqual(XCTWaiter().wait(for: [seen], timeout: 5), .completed, "\(what): \(disconnect.frame) in \(panel.frame)")
        }
        XCTAssertFalse(isSeen())
        // Not Shift and Tab: the simulator can lose Shift from the first key
        // after a launch, in an empty app too. The arrows stop at the last row.
        for _ in 0..<16 { app.typeKey(.downArrow, modifierFlags: []) }
        app.typeKey(.rightArrow, modifierFlags: [])
        wait("The arrows bring it", isSeen)
        capture("keyboard-on-disconnect", app: app)
        // Scrolled away with a finger.
        for _ in 0..<4 { panel.swipeDown() }
        wait("away", { !isSeen() })
        app.typeKey(.space, modifierFlags: [])
        wait("Space brings it back", isSeen)
        XCTAssertTrue(panel.exists, "and presses nothing")
        app.typeKey(.space, modifierFlags: [])
        XCTAssertTrue(panel.waitForNonExistence(timeout: 5), "the next one is for it")
        XCTAssertFalse(app.controlsHandle.exists)
    }

    /// In the largest text everything in the panel can still be reached, also
    /// with the longer words of the drawing mode.
    func testTheLargestTextScrollsToDisconnect() {
        for drawing in ["NO", "YES"] {
            let app = launch("second", [:], ["-drawingMode", drawing, "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
            app.openControls()
            let disconnect = app.buttons["display.disconnect"]
            // Not half under the arrow at the panel's lower edge, which takes the tap.
            XCTAssertTrue(app.swipeUp(toReveal: disconnect), drawing)
            XCTAssertLessThanOrEqual(app.controlPanel.frame.maxY, app.frame.maxY)
            disconnect.tap()
            XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10), drawing)
        }
    }
}

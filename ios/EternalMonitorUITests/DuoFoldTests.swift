import XCTest

/// The iPhone Duo shows the app on its outer screen while folded and on its
/// inner screen while open. Folding moves the running app between the two,
/// so the picture, its bars and where a touch lands on the PC must follow
/// every fold, in Fit and in Fill.
final class DuoFoldTests: UITestCase {
    private enum Screen: String {
        case outer, inner
    }

    /// The synthetic host's picture (`ETERNAL_SYNTH_SIZE`).
    private let video = CGSize(width: 640, height: 360)

    override func setUpWithError() throws {
        try XCTSkipUnless(EMHingeAvailable(), "Only the iPhone Duo has a hinge")
        continueAfterFailure = false
        var error: NSString?
        XCTAssertTrue(EMSkipSpringBoardAnimationWait(true, &error), error as String? ?? "")
    }

    override func tearDown() {
        // Every other test expects the folded, iPhone-sized screen.
        if EMHingeAvailable() { _ = EMSetHingeAngle(0, 5, nil) }
        _ = EMSkipSpringBoardAnimationWait(false, nil)
        super.tearDown()
    }

    func testConnectionHelpFollowsTheFold() {
        for (mode, action) in [("error", "connect.download"), ("error-visible", "connect.retry"),
                               ("error-tablet", "connect.enableInput"), ("error-wake", "connect.wake"),
                               ("error-wake-timeout", "connect.retry"), ("error-wake-failed", "connect.retry"),
                               ("reconnecting-picture", "display.stop")] {
            fold(to: 0)
            let app = XCUIApplication()
            app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO",
                                   "-checkForUpdates", "<false/>"]
            app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
            app.launchEnvironment["EM_UI_PREVIEW"] = mode
            launchCleanly(app)
            let button = app.buttons[action]
            XCTAssertTrue(button.waitForExistence(timeout: 12), mode)
            waitUntil(app, isOn: .outer)
            XCTAssertTrue(app.swipeUp(toReveal: button), mode)
            capture(mode, on: .outer, app: app)
            fold(to: 180, app: app, expecting: .inner)
            XCTAssertTrue(app.swipeUp(toReveal: button), mode)
            capture(mode, on: .inner, app: app)
            app.terminate()
        }
    }

    func testConnectAndPairOnBothScreens() throws {
        let environment = ProcessInfo.processInfo.environment
        let code = try pairingCode()
        let host = try XCTUnwrap(environment["EM_PAIRING_HOST"]).split(separator: ":").map(String.init)
        XCTAssertEqual(host.count, 2)
        fold(to: 0)
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "NO",
                               "-playPCaudio", "NO", "-pictureFit", "fit"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "address"
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app, withoutPairings: true)
        let hostField = app.textFields["connect.host"]
        let connect = app.buttons["connect.button"]
        XCTAssertTrue(hostField.waitForExistence(timeout: 15))
        waitUntil(app, isOn: .outer)
        // The screen puts the cursor in the address by itself, a moment after the keyboard shows.
        let focused = expectation(for: NSPredicate(format: "hasKeyboardFocus == true"), evaluatedWith: hostField)
        XCTAssertEqual(XCTWaiter().wait(for: [focused], timeout: 15), .completed, "The address has no cursor")
        hostField.typeText(String(host[0].prefix(4)))
        assertAboveTheKeyboard([hostField, connect], app, on: .outer)
        capture("address", on: .outer, app: app)

        // Unfolding in the middle of typing keeps what was typed.
        fold(to: 180, app: app, expecting: .inner)
        XCTAssertEqual(hostField.value as? String, String(host[0].prefix(4)), "Unfolding lost the address")
        // Behind the text: a tap on it can put the cursor before the last dot.
        if !app.keyboards.firstMatch.exists { hostField.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.5)).tap() }
        hostField.typeText(String(host[0].dropFirst(4)) + ":" + host[1])
        let address = host.joined(separator: ":"), limit = Date().addingTimeInterval(5)
        while hostField.value as? String != address, Date() < limit { Thread.sleep(forTimeInterval: 0.2) }
        XCTAssertEqual(hostField.value as? String, address)
        capture("address", on: .inner, app: app)
        connect.tap()

        let digits = app.descendants(matching: .any)["pairing.code"]
        // A busy simulator can lose a tap: then the address is still there.
        if !digits.waitForExistence(timeout: 5) && connect.exists {
            print("The tap on Connect was lost")
            connect.tap()
        }
        XCTAssertTrue(digits.waitForExistence(timeout: 10), "Connect on the inner screen did not ask for the code")
        for digit in code.prefix(3) { app.buttons["pairing.key.\(digit)"].tap() }
        let typed = code.prefix(3).map(String.init).joined(separator: " ")
        XCTAssertEqual(digits.value as? String, typed)
        capture("pairing", on: .inner, app: app)

        // Half open and closed: the step and the digits stay.
        fold(to: 110, app: app, expecting: .inner)
        XCTAssertEqual(digits.value as? String, typed, "Folding halfway lost the digits")
        capture("pairing-half-open", on: .inner, app: app)
        fold(to: 0, app: app, expecting: .outer)
        XCTAssertEqual(digits.value as? String, typed, "Folding lost the digits")
        capture("pairing", on: .outer, app: app)
        // The sixth digit pairs.
        for digit in code.dropFirst(3) { app.buttons["pairing.key.\(digit)"].tap() }
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 10), "Pairing on the outer screen did not connect")
        XCTAssertFalse(digits.exists)
        capture("paired-stream", on: .outer, app: app)
        // An iPhone is asked once what it is to be.
        let screen = app.buttons["role.screen"]
        if screen.waitForExistence(timeout: 5) { screen.tap() }
        XCTAssertTrue(screen.waitForNonExistence(timeout: 5))

        // PairingFlowTests covers forgetting and pairing again. This test
        // disconnects on the outer screen and returns to the address page.
        app.tapControl("display.disconnect", until: app.buttons["connect.addressBack"])
    }

    /// The longest title of the address page still leaves the buttons in sight.
    func testTheAddressButtonsStayAboveTheKeyboard() {
        fold(to: 0)
        let app = launchPreview("address", [:], ["-appLanguage", "de"])
        let connect = app.buttons["connect.button"]
        XCTAssertTrue(connect.waitForExistence(timeout: 15))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 15))
        assertAboveTheKeyboard([connect, app.buttons["connect.addressBack"]], app, on: .outer)
    }

    /// Start with the real greeting. Neither crossing the hinge nor choosing
    /// a language should advance setup, restart it or change the preview.
    func testTheWelcomePreviewAndLanguageStayAcrossFolds() {
        fold(to: 0)
        let app = XCUIApplication()
        app.launchArguments = ["-allowUSB", "NO", "-checkForUpdates", "NO"]
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app, withoutPairings: true)
        let menu = app.buttons["welcome.language"]
        let begin = app.buttons["welcome.continue"]
        XCTAssertTrue(begin.waitForExistence(timeout: 15))
        menu.tap()
        XCTAssertTrue(app.chooseMenuItem("Français"))
        XCTAssertTrue(begin.wait(for: \.label, toEqual: "Commencer", timeout: 5))
        for (degrees, screen) in [(180.0, Screen.inner), (0, .outer)] {
            fold(to: degrees, app: app, expecting: screen)
            XCTAssertTrue(begin.isHittable && menu.isHittable)
            XCTAssertEqual(begin.label, "Commencer")
            capture("greeting", on: screen, app: app)
        }
        begin.tap()
        let deck = app.buttons["welcome.preview.deck"]
        XCTAssertTrue(deck.waitForExistence(timeout: 15))
        deck.tap()
        for (degrees, screen) in [(0.0, Screen.outer), (180, .inner), (0, .outer)] {
            fold(to: degrees, app: app, expecting: screen)
            XCTAssertTrue(deck.isSelected)
            XCTAssertEqual(menu.value as? String, "Français")
            XCTAssertFalse(begin.exists)
            for id in ["welcome.language", "welcome.getApp", "welcome.find"] {
                XCTAssertTrue(app.buttons[id].isHittable, "\(id) at \(degrees)")
            }
            capture("welcome", on: screen, app: app)
        }
    }

    func testEveryConnectScreenStaysAcrossFolds() {
        for (mode, stays) in [("welcome", "welcome.find"), ("two", "connect.notHere"), ("none", "connect.type"), ("cable", "connect.cableBack"),
                              ("returning", "connect.cancel"), ("connecting-found", "connect.cancel"), ("checking", "connect.stop"),
                              ("silent", "connect.help"), ("mismatch", "connect.updateApp")] {
            fold(to: 0)
            let app = launchPreview(mode)
            let control = app.buttons[stays]
            XCTAssertTrue(control.waitForExistence(timeout: 15), mode)
            let title = app.staticTexts["connect.title"].label
            for (degrees, screen) in [(180.0, Screen.inner), (110, .inner), (0, .outer)] {
                fold(to: degrees, app: app, expecting: screen)
                XCTAssertTrue(control.exists, "\(mode) left at \(Int(degrees))°")
                XCTAssertEqual(app.staticTexts["connect.title"].label, title, "\(mode) at \(Int(degrees))°")
            }
            app.terminate()
        }
    }

    func testGetHelpKeepsTheAnswersAcrossFolds() {
        fold(to: 0)
        let app = launchPreview("help")
        let mirror = app.buttons["help.goal.mirror"]
        XCTAssertTrue(mirror.waitForExistence(timeout: 15))
        mirror.tap()
        let comment = app.textViews["help.comment"].exists ? app.textViews["help.comment"] : app.textFields["help.comment"]
        comment.tap()
        comment.typeText("It stops")
        capture("help-typing", on: .outer, app: app)
        for (degrees, screen) in [(180.0, Screen.inner), (0, .outer)] {
            fold(to: degrees, app: app, expecting: screen)
            XCTAssertEqual(comment.value as? String, "It stops", "Lost at \(Int(degrees))°")
            XCTAssertTrue(mirror.isSelected, "Lost at \(Int(degrees))°")
            capture("help", on: screen, app: app)
        }
    }

    func testOnlyALeadingReplacementCanBelongToAnEarlierRun() {
        let old = "Client session established peer=old session_id=1\n"
        let replace = "Client reconnected — superseding session in place peer=new\n"
        let connect = "Client session established peer=new session_id=2\n"
        func read(_ current: String, after earlier: String = "") -> (sessions: [String], breaks: [String]) {
            hostEvents(in: Data((earlier + current).utf8), after: earlier.utf8.count)
        }
        let retry = read(replace + connect, after: old)
        XCTAssertEqual(retry.sessions, ["2"])
        XCTAssertTrue(retry.breaks.isEmpty)
        XCTAssertEqual(read(replace + connect).breaks.count, 1)
        XCTAssertEqual(read(replace + connect, after: "listening\n").breaks.count, 1)
        XCTAssertEqual(read(replace.replacingOccurrences(of: "=new", with: "=other") + connect, after: old).breaks.count, 1)
        XCTAssertFalse(read(replace + replace + connect, after: old).breaks.isEmpty)
        XCTAssertEqual(read(replace + connect + replace, after: old).breaks.count, 1)
        XCTAssertEqual(read(connect + replace + connect, after: old).sessions.count, 2)
        for rejected in ["Second client rejected", "turned away", "said goodbye", "liveness expired"] {
            XCTAssertEqual(read(replace + connect + rejected + " peer=new\n", after: old).breaks.count, 1)
        }
    }

    func testStreamKeepsPictureAndTouchesAcrossFolds() throws {
        print("Duo touchscreens: \(EMTouchscreens())")
        let environment = ProcessInfo.processInfo.environment
        let log = try XCTUnwrap(environment["EM_INPUT_HOST_LOG"])
        fold(to: 0)
        let app = XCUIApplication()
        // -uiTestProbe shows the app's own signal history to the test.
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "YES",
                               "-playPCaudio", "NO", "-pictureFit", "fit", "-uiTestProbe", "YES", "-controlsFound", "YES"]
        app.launchEnvironment["EM_AUTOCONNECT"] = environment["EM_INPUT_HOST"] ?? "127.0.0.1:19875"
        let logStart = (try? Data(contentsOf: URL(fileURLWithPath: log)).count) ?? 0
        launchCleanly(app)
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 15))
        let stream = try hostSession(app: app, log: log, after: logStart)
        waitUntil(app, isOn: .outer, stream: stream)
        check(app, on: .outer, fill: false, log: log, name: "fit")
        assertUnbroken(stream, "fit on the outer screen")
        setFill(true, app: app)
        assertUnbroken(stream, "switching to Fill on the outer screen")
        check(app, on: .outer, fill: true, log: log, name: "fill")
        assertUnbroken(stream, "fill on the outer screen")

        // Open and close in each mode, all on one stream.
        fold(to: 180, app: app, expecting: .inner, stream: stream)
        check(app, on: .inner, fill: true, log: log, name: "fill-after-unfolding")
        assertUnbroken(stream, "fill after unfolding")
        setFill(false, app: app)
        assertUnbroken(stream, "switching to Fit on the inner screen")
        check(app, on: .inner, fill: false, log: log, name: "fit")
        assertUnbroken(stream, "fit on the inner screen")
        // Half open stays on the inner screen.
        fold(to: 110, app: app, expecting: .inner, stream: stream)
        check(app, on: .inner, fill: false, log: log, name: "fit-half-open")
        assertUnbroken(stream, "fit half open")
        fold(to: 0, app: app, expecting: .outer, stream: stream)
        check(app, on: .outer, fill: false, log: log, name: "fit-after-folding")
        assertUnbroken(stream, "fit after folding")
        fold(to: 180, app: app, expecting: .inner, stream: stream)
        check(app, on: .inner, fill: false, log: log, name: "fit-after-unfolding")
        assertUnbroken(stream, "fit after unfolding")
        setFill(true, app: app)
        assertUnbroken(stream, "switching to Fill on the inner screen")
        check(app, on: .inner, fill: true, log: log, name: "fill")
        assertUnbroken(stream, "fill on the inner screen")
        fold(to: 0, app: app, expecting: .outer, stream: stream)
        check(app, on: .outer, fill: true, log: log, name: "fill-after-folding")
        assertUnbroken(stream, "fill after folding")
    }

    /// A finger is down on the picture while the phone opens. The PC's button
    /// must not stay pressed, and the next touch lands on the new screen.
    func testFoldingWhileAFingerDraws() throws {
        let environment = ProcessInfo.processInfo.environment
        let log = try XCTUnwrap(environment["EM_INPUT_HOST_LOG"])
        fold(to: 0)
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "YES", "-playPCaudio", "NO",
                               "-pictureFit", "fit", "-uiTestProbe", "YES", "-controlsFound", "YES"]
        app.launchEnvironment["EM_AUTOCONNECT"] = environment["EM_INPUT_HOST"] ?? "127.0.0.1:19875"
        let logStart = size(of: log)
        launchCleanly(app)
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 15))
        let stream = try hostSession(app: app, log: log, after: logStart)
        waitUntil(app, isOn: .outer, stream: stream)
        let relay = app.otherElements["display.relay"]
        for (degrees, screen) in [(180.0, Screen.inner), (0, .outer)] {
            let window = interfaceSize(app), before = size(of: log)
            // The drag keeps this thread, so another one folds once the PC has the press.
            let folded = expectation(description: "Folded in the middle of the stroke")
            DispatchQueue.global().async {
                while self.count("LeftDown", in: log, after: before) == 0 { Thread.sleep(forTimeInterval: 0.05) }
                XCTAssertEqual(self.count("LeftUp", in: log, after: before), 0, "The stroke was over before the fold")
                XCTAssertTrue(EMSetHingeAngle(degrees, 5, nil))
                folded.fulfill()
            }
            let start = relay.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: window.width * 0.3, dy: window.height * 0.5))
            start.press(forDuration: 0, thenDragTo: start.withOffset(CGVector(dx: window.width * 0.3, dy: 0)),
                        withVelocity: 40, thenHoldForDuration: 3)
            wait(for: [folded], timeout: 20)
            waitUntil(app, isOn: screen, stream: stream)
            if screen == .inner { finishOpening(app, to: degrees, stream: stream) }
            let lifted = NSPredicate { _, _ in
                self.count("LeftUp", in: log, after: before) == self.count("LeftDown", in: log, after: before)
            }
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: lifted, object: nil)], timeout: 5), .completed,
                           "The PC's mouse button stayed pressed")
            check(app, on: screen, fill: false, log: log, name: "after-a-stroke")
            // The handle is back after the stroke.
            openPanel(app)
            closePanel(app)
            assertUnbroken(stream, "folding while drawing")
        }
    }

    // MARK: - The controls and Settings

    /// The panel stays open on its page through every fold, clear of the
    /// camera on the outer screen, and its tiles still answer.
    func testTheOpenPanelStaysAcrossFolds() {
        for (mode, page, stays) in [("second", "tiles", "display.turn"), ("second", "position", "display.side.1"),
                                    ("mirror", "tiles", "display.pictureFit"), ("draw", "tiles", "tablet.tool"),
                                    ("draw", "area", "tablet.reset")] {
            fold(to: 0)
            let app = launchPreview(mode, ["EM_UI_PANEL": page])
            let control = app.buttons[stays]
            XCTAssertTrue(control.waitForExistence(timeout: 15), "\(mode) \(page)")
            for (degrees, screen) in [(0.0, Screen.outer), (180, .inner), (110, .inner), (0, .outer)] {
                fold(to: degrees, app: app, expecting: screen)
                XCTAssertTrue(app.controlPanel.exists, "\(mode) \(page): the panel closed at \(Int(degrees))°")
                // On a slow machine the panel still slides into place here, and one look at it can take 4 s.
                let reachable = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: control)
                XCTAssertEqual(XCTWaiter().wait(for: [reachable], timeout: 15), .completed, "\(mode) \(page) at \(Int(degrees))°")
                capture("panel-\(mode)-\(page)-\(Int(degrees))", on: screen, app: app)
            }
            // The tool is saved, so another run may have left either.
            let other = control.value as? String == "Finger" ? "Apple Pencil" : "Finger"
            control.tap()
            let answer: (XCUIElement, String) = switch stays {
            case "display.turn": (control, "label == 'Sideways'")
            case "display.side.1": (control, "isSelected == true")
            case "display.pictureFit": (control, "value == 'Fill the screen'")
            case "tablet.tool": (control, "value == '\(other)'")
            default: (app.sliders.firstMatch, "value == '100%'")
            }
            let answered = XCTNSPredicateExpectation(predicate: NSPredicate(format: answer.1), object: answer.0)
            XCTAssertEqual(XCTWaiter().wait(for: [answered], timeout: 5), .completed, "\(mode) \(page): \(answer.0.debugDescription)")
            closePanel(app)
            XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 5))
            app.terminate()
        }
    }

    /// The PC changes the mode while the phone is folded: the words stay
    /// until it is done, with the panel open and closed.
    func testFoldingWhileThePCChangesTheMode() {
        // It doesn't finish on its own.
        fold(to: 0)
        var app = launchPreview("mirror", ["EM_UI_PANEL": "tiles", "EM_UI_PC_HOLD_MODE": "1"])
        var words: XCUIElement { app.descendants(matching: .any)["display.modeOnItsWay"].firstMatch }
        func stillChanging(file: StaticString = #filePath, line: UInt = #line) {
            // SwiftUI replaces the activity indicator when the panel moves.
            let message = app.descendants(matching: .any).matching(NSPredicate(
                format: "identifier == %@ AND label == %@", "display.modeOnItsWay", "Adding your second screen"
            )).firstMatch
            XCTAssertTrue(message.waitForExistence(timeout: 5), "The second screen message disappeared", file: file, line: line)
        }
        XCTAssertTrue(app.buttons["display.mode.1"].waitForExistence(timeout: 15))
        app.buttons["display.mode.1"].tap()
        XCTAssertTrue(words.waitForExistence(timeout: 5))
        for (degrees, screen) in [(180.0, Screen.inner), (0, .outer)] {
            fold(to: degrees, app: app, expecting: screen)
            stillChanging()
            capture("changing-panel", on: screen, app: app)
        }
        closePanel(app)
        for (degrees, screen) in [(180.0, Screen.inner), (0, .outer)] {
            fold(to: degrees, app: app, expecting: screen)
            stillChanging()
        }
        app.terminate()

        // It finishes somewhere in the fold, or after it.
        app = launchPreview("mirror", ["EM_UI_PANEL": "tiles", "EM_UI_PC_SLOW": "2500"])
        XCTAssertTrue(app.buttons["display.mode.1"].waitForExistence(timeout: 15))
        app.buttons["display.mode.1"].tap()
        fold(to: 180, app: app, expecting: .inner)
        XCTAssertTrue(words.waitForNonExistence(timeout: 15))
        XCTAssertTrue(app.buttons["display.turn"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["display.mode.1"].isSelected)
    }

    /// Touches on the graphics tablet count right before and after a fold,
    /// and none does while the panel is open.
    func testTheTabletTakesTouchesAcrossFolds() {
        fold(to: 0)
        let app = launchPreview("tablet", [:], ["-tablet.tool", "finger", "-uiTestProbe", "YES"])
        let pad = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'Use your finger here'")).firstMatch
        XCTAssertTrue(pad.waitForExistence(timeout: 15))
        var taps = 0
        func press(_ step: String) {
            pad.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
            taps += 1
            let counted = NSPredicate { _, _ in app.tabletPresses == taps }
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: counted, object: nil)], timeout: 5), .completed,
                           "\(step): \(app.tabletPresses ?? -1) presses, not \(taps)")
        }
        press("folded")
        for (degrees, screen) in [(180.0, Screen.inner), (110, .inner), (0, .outer)] {
            fold(to: degrees, app: app, expecting: screen)
            press("\(Int(degrees))°")
            capture("tablet-\(Int(degrees))", on: screen, app: app)
            openPanel(app)
            closePanel(app)
            press("\(Int(degrees))° after the panel")
        }
    }

    /// Pulling the handle down opens the panel. The screen's top edge is
    /// for Notification Center.
    func testTheTopEdgeStaysWithTheSystem() {
        for (degrees, screen) in [(0.0, Screen.outer), (180, .inner)] {
            fold(to: degrees)
            let app = launchPreview("second")
            waitUntil(app, isOn: screen)
            let relay = app.otherElements["display.relay"], window = interfaceSize(app)
            XCTAssertTrue(relay.waitForExistence(timeout: 15))
            let edge = relay.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: window.width / 2, dy: 2))
            edge.press(forDuration: 0.05, thenDragTo: edge.withOffset(CGVector(dx: 0, dy: window.height * 0.6)))
            Thread.sleep(forTimeInterval: 1.5)
            XCTAssertFalse(app.controlPanel.exists, "A pull from the edge opened the panel")
            app.activate()
            app.terminate()

            let again = launchPreview("second")
            waitUntil(again, isOn: screen)
            let handle = again.controlsHandle.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            handle.press(forDuration: 0.05, thenDragTo: handle.withOffset(CGVector(dx: 0, dy: 90)))
            XCTAssertTrue(again.controlPanel.waitForExistence(timeout: 5), "Pulling the handle down did not open the panel")
            again.terminate()
        }
    }

    /// Settings and each of its pages stay as they are through every fold.
    func testSettingsPagesStayAcrossFolds() {
        fold(to: 0)
        let app = launchPreview("settings")
        let advanced = app.buttons["settings.advanced"], forget = app.buttons["settings.forgetPairings"]
        func folds(_ page: String, _ stays: XCUIElement) {
            for (degrees, screen) in [(0.0, Screen.outer), (180, .inner), (110, .inner), (0, .outer)] {
                fold(to: degrees, app: app, expecting: screen)
                XCTAssertTrue(stays.exists, "\(page) at \(Int(degrees))°")
                let done = app.buttons["settings.done"]
                let answered = done.wait(for: \.isHittable, toEqual: true, timeout: 10)
                capture("settings-\(page)-\(Int(degrees))", on: screen, app: app)
                XCTAssertTrue(answered, "\(page): Done at \(Int(degrees))°")
            }
        }
        XCTAssertTrue(app.switches["settings.connectByItself"].waitForExistence(timeout: 15))
        folds("first", app.switches["settings.connectByItself"])
        XCTAssertTrue(app.openAdvanced(toReveal: forget))
        folds("advanced", forget)
        XCTAssertEqual(advanced.value as? String, "Open")
        for (row, stays) in [("settings.diagnostics", app.buttons["diagnostics.copy"]), ("settings.pencil", app.switches["settings.drawingMode"]),
                             ("settings.about", app.staticTexts["settings.version"])] {
            XCTAssertTrue(app.swipeUp(toReveal: app.buttons[row]), row)
            app.buttons[row].tap()
            XCTAssertTrue(stays.waitForExistence(timeout: 5), row)
            folds(String(row.dropFirst(9)), stays)
            app.backToSettings.tap()
            XCTAssertTrue(advanced.waitForExistence(timeout: 5))
        }
    }

    private func launchPreview(_ mode: String, _ environment: [String: String] = [:], _ arguments: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", mode == "welcome" ? "NO" : "YES", "-allowUSB", mode == "cable" ? "YES" : "NO",
                               "-checkForUpdates", "<false/>", "-feedbackLongSessions", "0", "-playPCaudio", "NO",
                               "-controlPC", "YES", "-controlsFound", "YES", "-controls.handle", "0.5",
                               "-settingsOnPC", "NO"] + arguments
        app.launchEnvironment = environment
        app.launchEnvironment["EM_UI_PREVIEW"] = mode
        // An earlier test's PC would change what is found.
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        return app
    }

    /// The keyboard covers none of `elements` once it has slid in.
    private func assertAboveTheKeyboard(_ elements: [XCUIElement], _ app: XCUIApplication, on screen: Screen,
                                        file: StaticString = #filePath, line: UInt = #line) {
        let keyboard = app.keyboards.firstMatch
        let clear = NSPredicate { _, _ in elements.allSatisfy { $0.exists && $0.frame.maxY <= keyboard.frame.minY } }
        let result = XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: clear, object: nil)], timeout: 15)
        XCTAssertEqual(result, .completed, "The keyboard covers a control on the \(screen) screen", file: file, line: line)
    }

    // MARK: - Folding

    /// With a stream, the stream must not break at any point of the fold:
    /// it is checked as soon as the hinge moves, while the app changes
    /// screens, and once the move has settled.
    private func fold(to degrees: Double, app: XCUIApplication? = nil, expecting screen: Screen? = nil,
                      stream: Stream? = nil, file: StaticString = #filePath, line: UInt = #line) {
        var error: NSString?
        XCTAssertTrue(EMSetHingeAngle(degrees, 5, &error), error as String? ?? "", file: file, line: line)
        if let stream { assertUnbroken(stream, "folding to \(Int(degrees))°", file: file, line: line) }
        if let app, let screen { waitUntil(app, isOn: screen, stream: stream, file: file, line: line) }
        if let app, screen == .inner { finishOpening(app, to: degrees, stream: stream, file: file, line: line) }
    }

    /// Now and then the fade that brings in the inner screen never ends in the
    /// simulator, whatever the app shows. The app is laid out on the inner
    /// screen, but its lower corners stay cut, and iOS keeps every touch from
    /// it. One more fold is the second chance. It leaves a picture and a line
    /// in the log, so it shows how often this happens.
    private func finishOpening(_ app: XCUIApplication, to degrees: Double, stream: Stream? = nil,
                               file: StaticString = #filePath, line: UInt = #line) {
        if cornersBecomeWhole(app) { return }
        print("The inner screen never finished opening: folding once more")
        capture("never-finished-opening", on: .inner, app: app)
        let stuck = "iOS never finished opening the inner screen: the app's corners stayed cut for 15 s, and it gets no touches until they are whole."
        var error: NSString?
        XCTAssertTrue(EMSetHingeAngle(0, 5, &error), error as String? ?? "", file: file, line: line)
        let closed = NSPredicate { _, _ in self.screenShowing(app) == .outer }
        guard XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: closed, object: nil)], timeout: 10) == .completed else {
            return XCTFail("\(stuck) Folding the phone didn't free it.", file: file, line: line)
        }
        XCTAssertTrue(EMSetHingeAngle(degrees, 5, &error), error as String? ?? "", file: file, line: line)
        waitUntil(app, isOn: .inner, stream: stream, file: file, line: line)
        if cornersBecomeWhole(app) { return print("The second fold opened it") }
        capture("never-finished-opening-twice", on: .inner, app: app)
        XCTFail("\(stuck) The same after folding once more.", file: file, line: line)
    }

    /// Whether the app fills the inner screen into its lower corners within
    /// 15 s. A cut corner is pure black beside a bar or a picture that isn't.
    /// The upper corners don't tell: the picture's frame counter is black.
    private func cornersBecomeWhole(_ app: XCUIApplication) -> Bool {
        let window = interfaceSize(app), deadline = Date().addingTimeInterval(15)
        repeat {
            let pixels = Pixels(upright(screenshot(of: .inner), like: window), window: window)
            let y = window.height - 2
            let cut = [(1, 120), (window.width - 2, window.width - 121)].contains { corner, beside in
                pixels.green(at: CGPoint(x: corner, y: y)) <= 1 && pixels.green(at: CGPoint(x: beside, y: y)) >= 5
            }
            if !cut { return true }
            Thread.sleep(forTimeInterval: 0.5)
        } while Date() < deadline
        return false
    }

    /// The outer screen is iPhone-sized (466 x 678 points); the inner one
    /// shows the app in landscape, about 951 x 669.
    private func waitUntil(_ app: XCUIApplication, isOn screen: Screen, stream: Stream? = nil,
                           file: StaticString = #filePath, line: UInt = #line) {
        let deadline = Date().addingTimeInterval(10)
        while screenShowing(app) != screen && Date() < deadline {
            if let stream { assertUnbroken(stream, "moving to the \(screen) screen", file: file, line: line) }
            Thread.sleep(forTimeInterval: 0.25)
        }
        XCTAssertEqual(screenShowing(app), screen, "The app is \(app.frame.size), not on the \(screen) screen",
                       file: file, line: line)
        if let stream { assertUnbroken(stream, "arriving on the \(screen) screen", file: file, line: line) }
        // Let the move between screens finish before reading the picture.
        Thread.sleep(forTimeInterval: 1)
        if let stream { assertUnbroken(stream, "settling on the \(screen) screen", file: file, line: line) }
    }

    /// XCUITest reports the inner screen in its portrait panel's points
    /// (669 x 951) while the app lays out in landscape on it (951 x 669),
    /// its top along the panel's right edge.
    private func interfaceSize(_ app: XCUIApplication) -> CGSize {
        let frame = app.frame.size
        return screenShowing(app) == .inner && frame.height > frame.width
            ? CGSize(width: frame.height, height: frame.width) : frame
    }

    private func screenShowing(_ app: XCUIApplication) -> Screen? {
        let size = app.frame.size
        if size.width < 600 && size.height > size.width { return .outer }
        if max(size.width, size.height) > 800 { return .inner }
        return nil
    }

    // MARK: - One unbroken stream

    /// The stream's session on the synthetic host. A stream that broke and
    /// came back leaves its trace in the host's log even when the picture
    /// looks fine again: a second session, or the first one ending. A
    /// signal lost and regained within the session shows only in the app's
    /// own probe, which counts every loss, reconnect and connect.
    private struct Stream {
        let app: XCUIApplication
        let log: String
        let offset: Int
        let sessionID: String
    }

    /// One connect and nothing lost: the history a stream must keep. A test
    /// machine can stand still for seconds. The host says so in its log, and
    /// the app is right to miss the signal once for each time.
    private func assertCleanHistory(_ app: XCUIApplication, log: String, after offset: Int, _ message: String,
                                    file: StaticString, line: UInt) {
        let seen = history(app)
        let text = String(decoding: ((try? Data(contentsOf: URL(fileURLWithPath: log))) ?? Data()).dropFirst(offset), as: UTF8.self)
        let pauses = text.components(separatedBy: "The host did not run for a while").count - 1
        XCTAssertTrue((0...pauses).contains { seen == "connects=1 lost=\($0) reconnects=0" },
                      "\(message): \(seen), and the host stood still \(pauses) times", file: file, line: line)
    }

    private func history(_ app: XCUIApplication) -> String {
        guard let connects = app.connects, let reconnects = app.reconnects
        else { return "no probe; was it launched with -uiTestProbe?" }
        return "connects=\(connects) lost=\(app.signalLosses) reconnects=\(reconnects)"
    }

    private func hostSession(app: XCUIApplication, log: String, after offset: Int,
                             file: StaticString = #filePath, line: UInt = #line) throws -> Stream {
        var sessions: [String] = []
        let deadline = Date().addingTimeInterval(5)
        repeat {
            sessions = hostEvents(in: log, after: offset).sessions
            if !sessions.isEmpty { break }
            Thread.sleep(forTimeInterval: 0.25)
        } while Date() < deadline
        XCTAssertEqual(sessions.count, 1, "The host started sessions \(sessions) for one connect", file: file, line: line)
        assertCleanHistory(app, log: log, after: offset, "The stream started unsteadily", file: file, line: line)
        return Stream(app: app, log: log, offset: offset, sessionID: try XCTUnwrap(sessions.first, file: file, line: line))
    }

    /// Fails at once, without waiting for a recovery, if the app lost the
    /// signal at any time since the stream started, even for a moment
    /// between two checks, shows a problem, is back on the connect screen,
    /// or the host saw a new HELLO or the session end.
    private func assertUnbroken(_ stream: Stream, _ step: String, file: StaticString = #filePath, line: UInt = #line) {
        assertCleanHistory(stream.app, log: stream.log, after: stream.offset, "\(step): the app's signal history changed",
                           file: file, line: line)
        let broken = stream.app.descendants(matching: .any).matching(NSPredicate(
            format: "label CONTAINS[c] 'reconnecting' OR identifier IN %@",
            ["connect.title"])).firstMatch
        if broken.exists {
            XCTFail("\(step): the stream broke; the app shows \(broken.identifier) \"\(broken.label)\"", file: file, line: line)
        }
        let events = hostEvents(in: stream.log, after: stream.offset)
        XCTAssertEqual(events.sessions, [stream.sessionID], "\(step): the host started another session", file: file, line: line)
        XCTAssertEqual(events.breaks, [], "\(step): the host's session broke", file: file, line: line)
    }

    /// Session IDs the host established since `offset`, and its lines about
    /// a session ending or a new HELLO arriving while one runs. The end of a
    /// session from before `offset` is left out: the host notices only after
    /// 10 s that the app of an earlier try is gone.
    private func hostEvents(in log: String, after offset: Int) -> (sessions: [String], breaks: [String]) {
        guard let data = try? Data(contentsOf: URL(fileURLWithPath: log)) else { return ([], []) }
        return hostEvents(in: data, after: offset)
    }

    private func hostEvents(in data: Data, after offset: Int) -> (sessions: [String], breaks: [String]) {
        guard data.count > offset else { return ([], []) }
        // The host colours its console log.
        let text = String(decoding: data.dropFirst(offset), as: UTF8.self)
            .replacingOccurrences(of: "\u{1B}\\[[0-9;]*m", with: "", options: .regularExpression)
        let breaking = ["superseding session", "Second client rejected", "said goodbye", "liveness expired", "turned away"]
        func peer(_ line: String) -> String? {
            line.range(of: #"peer=\S+"#, options: .regularExpression).map { String(line[$0]) }
        }
        var sessions: [String] = [], breaks: [String] = [], peers: Set<String> = []
        for line in text.split(separator: "\n").map(String.init) {
            if line.contains("Client session established") {
                let id = line.range(of: #"session_id=\d+"#, options: .regularExpression)
                // XCTest can relaunch before the previous app's 10 s lease ends.
                // The host logs the *new* peer as replacing the old one just
                // before it establishes this run's first session. Count every
                // replacement from that point on, even for the very same peer.
                if sessions.isEmpty, breaks.count == 1, breaks[0].contains("superseding session"),
                   let source = peer(line), peer(breaks[0]) == source,
                   data.range(of: Data("Client session established".utf8), options: .backwards, in: 0..<offset) != nil {
                    breaks.removeFirst()
                }
                sessions.append(id.map { String(line[$0].dropFirst("session_id=".count)) } ?? line)
                if let peer = peer(line) { peers.insert(peer) }
            } else if ["said goodbye", "liveness expired"].contains(where: line.contains), let peer = peer(line), !peers.contains(peer) {
                continue
            } else if breaking.contains(where: line.contains) {
                breaks.append(line)
            }
        }
        return (sessions, breaks)
    }

    // MARK: - Stream checks

    private func setFill(_ fill: Bool, app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        openPanel(app, file: file, line: line)
        let tile = app.buttons["display.pictureFit"], value = fill ? "Fill the screen" : "Show everything"
        XCTAssertNotEqual(tile.value as? String, value, file: file, line: line)
        tile.tap()
        let set = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", value), object: tile)
        XCTAssertEqual(XCTWaiter().wait(for: [set], timeout: 5), .completed, "The picture tile did not switch to \(value)", file: file, line: line)
        closePanel(app, file: file, line: line)
    }

    // MARK: - The panel

    /// Touches go to elements: on the inner screen, touches placed from the
    /// application element never reached the app.
    private func openPanel(_ app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        for _ in 0..<3 where !app.controlPanel.exists {
            XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 15), file: file, line: line)
            app.controlsHandle.tap()
            _ = app.controlPanel.waitForExistence(timeout: 5)
        }
        XCTAssertTrue(app.controlPanel.exists, "The handle did not open the panel", file: file, line: line)
    }

    /// Taps just beside the panel.
    private func closePanel(_ app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        app.controlPanel.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: -7, dy: 120)).tap()
        XCTAssertTrue(app.controlPanel.waitForNonExistence(timeout: 5), "A tap beside it did not close the panel", file: file, line: line)
    }

    /// The picture fills or fits the screen the app is on, with bars only in
    /// Fit, and a touch on it lands on the matching PC pixel.
    private func check(_ app: XCUIApplication, on screen: Screen, fill: Bool, log: String, name: String,
                       file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertFalse(app.controlPanel.exists, "The panel covers the picture", file: file, line: line)
        let window = interfaceSize(app)
        let picture = pictureRect(fill: fill, in: window)
        var problems: [String] = []
        let deadline = Date().addingTimeInterval(10)
        var shot = upright(screenshot(of: screen), like: window)
        repeat {
            problems = pictureProblems(Pixels(shot, window: window), picture: picture, fill: fill)
            if problems.isEmpty { break }
            Thread.sleep(forTimeInterval: 0.5)
            shot = upright(screenshot(of: screen), like: window)
        } while Date() < deadline
        attach(shot, name: "\(screen)-\(name)")
        XCTAssertTrue(problems.isEmpty, "\(screen) \(name): " + problems.joined(separator: "; "), file: file, line: line)
        // The pattern moves every frame, so a live stream never repeats.
        let first = Pixels(shot, window: window)
        Thread.sleep(forTimeInterval: 0.5)
        let later = Pixels(upright(screenshot(of: screen), like: window), window: window)
        let area = visiblePicture(picture, in: window)
        var moved = false
        for x in 1...7 {
            for y in 1...7 {
                let point = CGPoint(x: area.minX + area.width * CGFloat(x) / 8,
                                    y: area.minY + area.height * CGFloat(y) / 8)
                if abs(first.green(at: point) - later.green(at: point)) > 8 { moved = true }
            }
        }
        XCTAssertTrue(moved, "\(screen) \(name): the picture stopped moving", file: file, line: line)

        // Two touches inside the picture, away from its edges and the handle.
        let targets = [CGPoint(x: window.width * 0.3, y: window.height * 0.45),
                       CGPoint(x: window.width * 0.7, y: window.height * 0.55)]
        let before = (try? Data(contentsOf: URL(fileURLWithPath: log)).count) ?? 0
        // Offsets from the stream's element are in the app's own layout,
        // even where XCUITest reports frames in the inner panel's points.
        let relay = app.otherElements["display.relay"]
        XCTAssertTrue(relay.waitForExistence(timeout: 5), file: file, line: line)
        for target in targets {
            relay.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: target.x, dy: target.y)).tap()
        }
        var presses: [CGPoint] = []
        let pressDeadline = Date().addingTimeInterval(10)
        repeat {
            presses = leftDowns(in: log, after: before)
            if presses.count >= targets.count { break }
            Thread.sleep(forTimeInterval: 0.25)
        } while Date() < pressDeadline
        XCTAssertEqual(presses.count, targets.count, "\(screen) \(name): the PC got \(presses.count) clicks",
                       file: file, line: line)
        for (target, press) in zip(targets, presses) {
            // Where the PC should click, in its 0...65535 input space.
            let expected = CGPoint(x: (target.x - picture.minX) / picture.width * 65535,
                                   y: (target.y - picture.minY) / picture.height * 65535)
            // 600 is under 1% of the picture: a stale screen size or the
            // other mode's mapping misses by several times that.
            XCTAssertLessThan(max(abs(press.x - expected.x), abs(press.y - expected.y)), 600,
                              "\(screen) \(name): a touch at \(target) clicked \(press), not \(expected)", file: file, line: line)
        }
    }

    private func pictureRect(fill: Bool, in window: CGSize) -> CGRect {
        let fit = min(window.width / video.width, window.height / video.height)
        let cover = max(window.width / video.width, window.height / video.height)
        let size = CGSize(width: video.width * (fill ? cover : fit), height: video.height * (fill ? cover : fit))
        return CGRect(x: (window.width - size.width) / 2, y: (window.height - size.height) / 2,
                      width: size.width, height: size.height)
    }

    /// The test pattern's green never drops below a quarter; the bars are
    /// the theme's near-black. Its top 24 rows are a black frame counter, so
    /// only the bottom, left and right edges are checked exactly.
    private func pictureProblems(_ pixels: Pixels, picture: CGRect, fill: Bool) -> [String] {
        let window = pixels.window
        var problems: [String] = []
        func expect(_ point: CGPoint, picture shown: Bool, _ what: String) {
            let green = pixels.green(at: point)
            if shown ? green <= 48 : green >= 24 { problems.append("\(what) at \(point) has green \(green)") }
        }
        let visible = visiblePicture(picture, in: window)
        expect(CGPoint(x: visible.minX + visible.width * 0.25, y: visible.midY), picture: true, "the picture")
        expect(CGPoint(x: visible.minX + visible.width * 0.75, y: visible.midY), picture: true, "the picture")
        expect(CGPoint(x: visible.midX, y: visible.minY + visible.height * 0.85), picture: true, "the picture")
        if fill {
            expect(CGPoint(x: 6, y: window.height / 2), picture: true, "the left edge")
            expect(CGPoint(x: window.width - 6, y: window.height / 2), picture: true, "the right edge")
            expect(CGPoint(x: window.width / 2, y: window.height - 6), picture: true, "the bottom edge")
            return problems
        }
        if picture.minY > 12 {
            expect(CGPoint(x: window.width / 2, y: picture.minY / 2), picture: false, "the top bar")
            expect(CGPoint(x: window.width / 2, y: (picture.maxY + window.height) / 2), picture: false, "the bottom bar")
            expect(CGPoint(x: window.width / 2, y: picture.maxY - 5), picture: true, "the picture's bottom edge")
            expect(CGPoint(x: window.width / 2, y: picture.maxY + 5), picture: false, "below the picture")
        }
        if picture.minX > 12 {
            expect(CGPoint(x: picture.minX / 2, y: window.height / 2), picture: false, "the left bar")
            expect(CGPoint(x: (picture.maxX + window.width) / 2, y: window.height / 2), picture: false, "the right bar")
            expect(CGPoint(x: picture.minX + 5, y: window.height / 2), picture: true, "the picture's left edge")
            expect(CGPoint(x: picture.minX - 5, y: window.height / 2), picture: false, "left of the picture")
        }
        return problems
    }

    private func visiblePicture(_ picture: CGRect, in window: CGSize) -> CGRect {
        picture.intersection(CGRect(origin: .zero, size: window))
    }

    private func size(of log: String) -> Int { (try? Data(contentsOf: URL(fileURLWithPath: log)).count) ?? 0 }

    /// How often the host recorded `event` since `offset`.
    private func count(_ event: String, in log: String, after offset: Int) -> Int {
        guard let data = try? Data(contentsOf: URL(fileURLWithPath: log)), data.count > offset else { return 0 }
        return String(decoding: data.dropFirst(offset), as: UTF8.self).components(separatedBy: event + " {").count - 1
    }

    /// Positions of the host's recorded left-button presses since `offset`.
    private func leftDowns(in log: String, after offset: Int) -> [CGPoint] {
        guard let data = try? Data(contentsOf: URL(fileURLWithPath: log)), data.count > offset else { return [] }
        let text = String(decoding: data.dropFirst(offset), as: UTF8.self)
        let pattern = try! NSRegularExpression(pattern: #"LeftDown \{ x: (\d+), y: (\d+) \}"#)
        return pattern.matches(in: text, range: NSRange(text.startIndex..., in: text)).compactMap { match in
            guard let x = Range(match.range(at: 1), in: text), let y = Range(match.range(at: 2), in: text),
                  let px = Double(text[x]), let py = Double(text[y]) else { return nil }
            return CGPoint(x: px, y: py)
        }
    }

    // MARK: - Screenshots

    /// The screen in use: on iOS 27.3 that is `XCUIScreen.main`, and a
    /// screenshot of the other one fails. On 27.1 main is always the outer one.
    private func screenshot(of screen: Screen) -> UIImage {
        let main = XCUIScreen.main
        if #available(iOS 27.3, *) { return main.screenshot().image }
        return (screen == .outer ? main : XCUIScreen.screens.first { $0 != main }!).screenshot().image
    }

    /// The screenshot drawn the way the app lays out. The inner screen's
    /// pixels run a quarter turn clockwise from the app's landscape layout.
    private func upright(_ image: UIImage, like window: CGSize) -> UIImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let oriented = UIGraphicsImageRenderer(size: image.size, format: format).image { _ in
            image.draw(in: CGRect(origin: .zero, size: image.size))
        }
        guard (oriented.size.width > oriented.size.height) != (window.width > window.height) else { return oriented }
        let turned = CGSize(width: oriented.size.height, height: oriented.size.width)
        // A quarter turn back: the panel's right edge becomes the top.
        return UIGraphicsImageRenderer(size: turned, format: format).image { context in
            context.cgContext.translateBy(x: 0, y: turned.height)
            context.cgContext.rotate(by: -.pi / 2)
            oriented.draw(at: .zero)
        }
    }

    private func attach(_ image: UIImage, name: String) {
        let attachment = XCTAttachment(image: image)
        attachment.name = "duo-\(name)"
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func capture(_ name: String, on screen: Screen, app: XCUIApplication) {
        attach(upright(screenshot(of: screen), like: interfaceSize(app)), name: "\(screen)-\(name)")
    }
}

/// One upright screenshot's pixels, addressed in window points.
private struct Pixels {
    let window: CGSize
    private let width: Int, height: Int
    private let bytes: [UInt8]

    init(_ image: UIImage, window: CGSize) {
        self.window = window
        let cgImage = image.cgImage!
        let (width, height) = (cgImage.width, cgImage.height)
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        bytes.withUnsafeMutableBytes { buffer in
            let context = CGContext(data: buffer.baseAddress, width: width, height: height, bitsPerComponent: 8,
                                    bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
                                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
            context.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))
        }
        (self.width, self.height, self.bytes) = (width, height, bytes)
    }

    func green(at point: CGPoint) -> Int {
        let x = min(max(Int(point.x / window.width * CGFloat(width)), 0), width - 1)
        let y = min(max(Int(point.y / window.height * CGFloat(height)), 0), height - 1)
        // The bitmap's first row is the image's top row.
        return Int(bytes[(y * width + x) * 4 + 1])
    }
}

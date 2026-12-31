import XCTest

final class KeyboardRelayTests: UITestCase {
    /// When the PC's heartbeats stop for 3 s the app shows Reconnecting,
    /// closes the keyboard and releases held keys. On #164's starved runner
    /// the host restarted its stalled pipeline while XCTest spent 6 s finding
    /// Hide keyboard, so the key vanished mid-tap. A check that fails after
    /// the app counted a lost signal proves nothing either way, and neither
    /// does a run the signal dropped out of, so the whole run starts again in
    /// a fresh app. Any other failure fails the test.
    /// e2e_keyboard.sh checks the PC's commands and pictures from
    /// the clean run, and reports the retries.
    func testKeyboardRelay() throws {
        continueAfterFailure = false
        let environment = ProcessInfo.processInfo.environment
        let path = try XCTUnwrap(environment["EM_INPUT_HOST_LOG"])
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "YES", "-playPCaudio", "NO",
                               "-pictureFit", "fit", "-uiTestProbe", "YES"]
        app.launchEnvironment["EM_AUTOCONNECT"] = environment["EM_INPUT_HOST"] ?? "127.0.0.1:19875"
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        let started = Date()
        for run in 1...3 {
            var shots: [(name: String, screenshot: XCUIScreenshot)] = []
            let start = relayKeys(app: app, hostLog: path, shots: &shots)
            for shot in shots {
                let attachment = XCTAttachment(screenshot: shot.screenshot)
                attachment.name = start == nil ? "lost-signal-run\(run)-\(shot.name)" : shot.name
                attachment.lifetime = .keepAlways
                add(attachment)
            }
            if let start {
                let clean = XCTAttachment(string: "run=\(run) offset=\(start)")
                clean.name = "keyboard-clean-run"
                clean.lifetime = .keepAlways
                add(clean)
                return
            }
            XCTContext.runActivity(named: "The signal was lost: start again in a fresh app") { _ in stopIfRunning(app) }
            // A run takes about 45 s on a starved CI runner, and System E2E
            // jobs on base left 2.5 to 6.5 of their 30 min. Starting no run
            // after 90 s keeps the retries to about 1.5 min.
            if Date().timeIntervalSince(started) > 90 { break }
        }
        XCTFail("The signal was lost, and no clean run followed")
    }

    /// Get help over the live picture: what is typed, on the screen or on a
    /// hardware keyboard, is in its field, and the PC gets none of it.
    func testGetHelpKeepsItsKeys() throws {
        continueAfterFailure = false
        let environment = ProcessInfo.processInfo.environment
        let path = try XCTUnwrap(environment["EM_INPUT_HOST_LOG"])
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "YES", "-playPCaudio", "NO"]
        app.launchEnvironment["EM_AUTOCONNECT"] = environment["EM_INPUT_HOST"] ?? "127.0.0.1:19875"
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        launchScreen(app)
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 30), "The stream did not start")
        func typeOnThePicture() {
            // The iPhone Duo's simulator passes on no hardware keys.
            if EMHingeAvailable() { return }
            let before = (try? Data(contentsOf: URL(fileURLWithPath: path)).count) ?? 0
            app.typeKey("a", modifierFlags: [])
            let relayed = NSPredicate { _, _ in
                guard let data = try? Data(contentsOf: URL(fileURLWithPath: path)) else { return false }
                return String(decoding: data.dropFirst(before), as: UTF8.self).contains("KeyUp { scan: 30, extended: false }")
            }
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: relayed, object: nil)], timeout: 10), .completed)
        }
        // First, as in SettingsTests.testGetHelpOverThePictureHasTheKeys.
        typeOnThePicture()
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        let before = (try? Data(contentsOf: URL(fileURLWithPath: path)).count) ?? 0
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["settings.help"]))
        app.buttons["settings.help"].tap()
        let comment = app.descendants(matching: .any)["help.comment"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 10))
        comment.tap()
        comment.typeText("It went ")
        app.typeKeys("dark", into: comment)
        let typed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value ==[c] %@", "It went dark"), object: comment)
        XCTAssertEqual(XCTWaiter().wait(for: [typed], timeout: 30), .completed, "\(comment.value ?? "")")
        let log = String(decoding: try Data(contentsOf: URL(fileURLWithPath: path)).dropFirst(before), as: UTF8.self)
        XCTAssertFalse(log.contains("Input injection"), log)
        // The picture has them again after that.
        // The sheet moves when hardware input gives way to the onscreen keyboard.
        let cancel = app.buttons["help.cancel"]
        XCTAssertTrue(XCUIApplication.settled(cancel))
        cancel.tap()
        XCTAssertTrue(comment.waitForNonExistence(timeout: 5))
        typeOnThePicture()
    }

    /// One run in a fresh app. Returns the host log's size when the run's
    /// commands began if every check passed with no lost signal, or nil if
    /// the signal was lost. Adds the run's screenshots to `shots`.
    private func relayKeys(app: XCUIApplication, hostLog path: String,
                           shots: inout [(name: String, screenshot: XCUIScreenshot)]) -> Int? {
        launchScreen(app)
        // The app is fresh, so any lost signal it counts is this run's.
        // A failed check only fails the test if the signal was not lost.
        func check(_ passed: Bool, _ message: @autoclosure () -> String, line: UInt = #line) -> Bool {
            if passed { return true }
            if app.signalLosses > 0 { return false }
            XCTFail(message(), line: line)
            return false
        }
        guard check(app.controlsHandle.waitForExistence(timeout: 30), "The stream did not start") else { return nil }
        // The PC's commands count from here. The host has taken this app's
        // session, so a lost run's late key releases came before.
        let before = (try? Data(contentsOf: URL(fileURLWithPath: path)).count) ?? 0
        guard check(app.triedControl("display.keyboard", until: app.keyboards.firstMatch),
                    "The Keyboard button did not open the keyboard") else { return nil }
        app.typeText("Hi!\n")
        let commands = ["Unicode(72)", "Unicode(105)", "Unicode(33)", "KeyDown { scan: 28, extended: false }", "KeyUp { scan: 28, extended: false }"]
        let relayed = NSPredicate { _, _ in
            guard let data = try? Data(contentsOf: URL(fileURLWithPath: path)), data.count >= before else { return false }
            let log = String(decoding: data.dropFirst(before), as: UTF8.self)
            return commands.allSatisfy { log.contains($0) }
        }
        guard check(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: relayed, object: nil)], timeout: 10) == .completed,
                    "Hi! and Enter did not reach the PC") else { return nil }
        shots.append(("keyboard-relay", app.screenshot()))
        let control = app.buttons["keyboard.key.224"]
        guard check(app.tapKeyboardKey(control, until: "On", hostLog: path) == "On",
                    "Ctrl did not turn on: \(value(of: control))") else { return nil }
        if UIDevice.current.userInterfaceIdiom == .phone {
            // The keys scroll there, and Done covers part of ←.
            let bar = app.scrollViews.containing(.button, identifier: "keyboard.key.41").firstMatch
            bar.coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.5))
                .press(forDuration: 0, thenDragTo: bar.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.5)),
                       withVelocity: .slow, thenHoldForDuration: 0.2)
        }
        guard check(app.tapKeyboardKey(app.buttons["keyboard.key.80"], until: "Off", on: control, hostLog: path) == "Off",
                    "← did not release Ctrl: \(value(of: control))") else { return nil }
        // After a hardware key iPadOS can keep just the 52-point shortcut bar.
        // XCTest still lists the software keys, hundreds of points below the
        // screen. Only accept that layout if Done has moved to the bottom.
        let done = app.buttons["keyboard.done"]
        let dismissal: XCUIElement
        if UIDevice.current.userInterfaceIdiom == .pad {
            let hide = app.keyboards.buttons["Hide keyboard"]
            let window = app.windows.firstMatch.frame
            func visible(_ key: CGRect) -> Bool {
                !key.isEmpty && window.contains(CGPoint(x: key.midX, y: key.midY))
            }
            if let key = try? hide.snapshot().frame, visible(key) {
                dismissal = hide
                print("Keyboard dismissal: system Hide keyboard")
            } else {
                let button = (try? done.snapshot().frame) ?? .zero
                guard check(visible(button) && window.maxY - button.midY < 80,
                            "Missing Hide keyboard with the shortcut bar at \(button) in \(window)") else { return nil }
                dismissal = done
                print("Keyboard dismissal: hardware shortcut bar")
            }
        } else {
            dismissal = done
            print("Keyboard dismissal: phone Done")
        }
        guard check(app.touch(dismissal) && closes(app.keyboards.firstMatch),
                    "The visible dismissal button did not close the keyboard") else { return nil }
        guard panelShowsItClosed(app: app, check: check) else { return nil }
        shots.append(("keyboard-dismissed", app.screenshot()))
        guard check(app.triedControl("display.keyboard", until: done),
                    "The Keyboard button did not open the keyboard again") else { return nil }
        guard check(app.touch(done) && closes(app.keyboards.firstMatch),
                    "Done did not close the keyboard") else { return nil }
        guard panelShowsItClosed(app: app, check: check) else { return nil }
        // A lost signal can close the keyboard too, so a run with one proves
        // nothing even if every check passed.
        guard app.signalLosses == 0 else { return nil }
        app.tapControl("display.disconnect", until: app.buttons["settings.button"])
        stopIfRunning(app)
        return before
    }

    /// The keyboard is gone, and the panel says so. Closes the panel again.
    private func panelShowsItClosed(app: XCUIApplication, check: (Bool, @autoclosure () -> String, UInt) -> Bool) -> Bool {
        guard check(closes(app.keyboards.firstMatch), "The keyboard did not close", #line),
              check(app.triedOpeningControls(), "The panel did not open", #line) else { return false }
        let tile = value(of: app.buttons["display.keyboard"])
        guard check(tile == "Hidden", "The Keyboard tile says \(tile)", #line) else { return false }
        app.closeControls()
        return true
    }

    private func value(of key: XCUIElement) -> String {
        (try? key.snapshot())?.value as? String ?? "gone"
    }

    // A waiter can time out without looking again when the runner stalls
    // past its deadline, so this looks once more before giving up.
    private func closes(_ element: XCUIElement, within timeout: TimeInterval = 5) -> Bool {
        let expectation = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: element)
        return XCTWaiter().wait(for: [expectation], timeout: timeout) == .completed || !element.exists
    }
}

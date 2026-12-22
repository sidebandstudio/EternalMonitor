import XCTest

final class AudioStreamTests: UITestCase {
    func testAudioStatusAndLiveMuteKeepVideoConnected() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "NO", "-playPCaudio", "YES", "-pictureFit", "fit"]
        app.launchEnvironment["EM_AUTOCONNECT"] = "127.0.0.1:19875"
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        launchCleanly(app)
        waitForHUD(app, containing: "PC audio playing")
        openSettings(app)
        let toggle = app.switches["settings.playPCaudio"]
        XCTAssertTrue(toggle.exists)
        XCTAssertEqual(toggle.value as? String, "1")
        setSwitch(toggle, in: app, to: "0")
        app.buttons["settings.done"].tap()
        waitForHUD(app, containing: "PC audio muted or unavailable")
        let disconnect = app.buttons["display.disconnect"]
        XCTAssertTrue(disconnect.exists)
        capture("audio-muted-hud", app: app)
        openSettings(app)
        XCTAssertTrue(toggle.waitForExistence(timeout: 5))
        setSwitch(toggle, in: app, to: "1")
        let audio = app.descendants(matching: .any)["settings.hostAudio"].firstMatch
        let diagnostics = app.buttons["settings.diagnostics"]
        XCTAssertTrue(app.openAdvanced(toReveal: diagnostics), app.debugDescription)
        diagnostics.tap()
        XCTAssertTrue(app.swipeUp(toReveal: audio), app.debugDescription)
        let activeAudio = NSPredicate(format: "value CONTAINS %@", "Opus 128 kbps, buffer")
        expectation(for: activeAudio, evaluatedWith: audio)
        waitForExpectations(timeout: 5)
        capture("audio-host-stream", app: app)
        app.buttons["settings.done"].tap()
        waitForHUD(app, containing: "PC audio playing")
        capture("audio-playing-hud", app: app)
        // The test pins Fit; scrolling Settings must not have chosen Fill.
        let picture = app.buttons["display.pictureFit"]
        XCTAssertEqual(picture.value as? String, "Show everything")
        app.tapControl("display.disconnect", until: app.buttons["settings.button"])
        app.terminate()
    }

    private func openSettings(_ app: XCUIApplication) {
        app.tapControl("display.settings", until: app.navigationBars["Settings"])
    }

    private func waitForHUD(_ app: XCUIApplication, containing text: String) {
        app.openControls()
        let numbers = app.buttons.matching(NSPredicate(format: "identifier == 'display.hud' AND label CONTAINS %@", text)).firstMatch
        XCTAssertTrue(numbers.waitForExistence(timeout: 10), "The numbers never showed \"\(text)\"")
    }

    private func setSwitch(_ element: XCUIElement, in app: XCUIApplication, to value: String) {
        let target = NSPredicate(format: "value == %@", value)
        for attempt in 0..<3 {
            expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: element)
            waitForExpectations(timeout: 5)
            if element.value as? String == value { return }

            // The accessible switch spans the Form row. Read its frame once
            // so XCTest doesn't look up the row again during the gesture.
            let row = element.frame
            let track = app.coordinate(withNormalizedOffset: .zero)
                .withOffset(CGVector(dx: row.maxX - 40, dy: row.midY))
            if attempt == 0 {
                track.tap()
            } else {
                // A busy simulator can miss a tap. Slide the thumb toward the
                // requested side so a late tap can't be undone by the retry.
                let offset: CGFloat = value == "1" ? 12 : -12
                track.withOffset(CGVector(dx: -offset, dy: 0))
                    .press(forDuration: 0.15, thenDragTo: track.withOffset(CGVector(dx: offset, dy: 0)),
                           withVelocity: .slow, thenHoldForDuration: 0.15)
            }
            let changed = XCTNSPredicateExpectation(predicate: target, object: element)
            if XCTWaiter().wait(for: [changed], timeout: 5) == .completed { return }
        }
        XCTAssertEqual(element.value as? String, value)
    }

    private func capture(_ name: String, app: XCUIApplication) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

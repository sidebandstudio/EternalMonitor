import XCTest

final class AudioStreamTests: UITestCase {
    func testAudioStatusAndLiveMuteKeepVideoConnected() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "NO", "-playPCaudio", "YES"]
        app.launchEnvironment["EM_AUTOCONNECT"] = "127.0.0.1:19875"
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        launchCleanly(app)
        waitForHUD(app, containing: "PC audio playing")
        let here = UIDevice.current.userInterfaceIdiom == .phone ? "On this iPhone" : "On this iPad"
        setSound(app, from: here, to: "On your PC")
        waitForHUD(app, containing: "PC audio muted or unavailable")
        let disconnect = app.buttons["display.disconnect"]
        XCTAssertTrue(disconnect.exists)
        capture("audio-muted-hud", app: app)
        setSound(app, from: "On your PC", to: here)
        openSettings(app)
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

    /// Turns the panel's Sound tile over.
    private func setSound(_ app: XCUIApplication, from: String, to: String) {
        app.openControls()
        let sound = app.buttons["display.sound"]
        XCTAssertEqual(sound.value as? String, from)
        // A busy simulator can miss a tap.
        for _ in 0..<3 where sound.value as? String != to {
            sound.tap()
            let changed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", to), object: sound)
            _ = XCTWaiter().wait(for: [changed], timeout: 5)
        }
        XCTAssertEqual(sound.value as? String, to)
    }

    private func capture(_ name: String, app: XCUIApplication) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

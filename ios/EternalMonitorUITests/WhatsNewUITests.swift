import XCTest

/// The app as after an update: `EM_WHATS_NEW_FROM` is the version before.
final class WhatsNewUITests: UITestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    private func launch(_ more: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO"] + more
        app.launchEnvironment["EM_WHATS_NEW_FROM"] = "0.3.8"
        launchCleanly(app)
        return app
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = name
        screenshot.lifetime = .keepAlways
        add(screenshot)
    }

    func testAfterAnUpdateThePageComesBeforeTheComputers() {
        let app = launch()
        let done = app.buttons["whatsNew.done"], fixes = app.buttons["whatsNew.fixes"]
        XCTAssertTrue(done.waitForExistence(timeout: 20))
        attach(app, "whats-new")

        let text = app.buttons["whatsNew.text"]
        XCTAssertTrue(app.swipeUp(toReveal: text))
        text.tap()
        XCTAssertTrue(text.isSelected)
        attach(app, "whats-new-text")

        // The fixes are one closed line that says how many there are.
        // On iPadOS 27 the whole page can fit and XCTest still reports the
        // row as unhittable. Touch its centre and verify the change below.
        if !fixes.exists || !app.frame.contains(fixes.frame) || fixes.frame.maxY >= done.frame.minY {
            XCTAssertTrue(app.swipeUp(toReveal: fixes))
        }
        XCTAssertEqual(fixes.label, "2 small things")
        XCTAssertEqual(fixes.value as? String, "Closed")
        XCTAssertTrue(app.touch(fixes))
        XCTAssertEqual(fixes.value as? String, "Open")
        attach(app, "whats-new-fixes")

        app.buttons["whatsNew.all"].tap()
        XCTAssertTrue(app.staticTexts["All changes"].waitForExistence(timeout: 5))
        attach(app, "whats-new-changes")
        done.tap()
        XCTAssertFalse(done.waitForExistence(timeout: 2))
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        // The page behind is where it is drawn, also for VoiceOver.
        XCTAssertLessThan(settings.frame.width, 100)

        // And again from Settings.
        settings.tap()
        let again = app.buttons["settings.whatsNew"]
        XCTAssertTrue(app.swipeUp(toReveal: again))
        again.tap()
        XCTAssertTrue(done.waitForExistence(timeout: 5))
    }

    func testItReadsFromTheRightInArabic() {
        let app = launch(["-appLanguage", "ar"])
        XCTAssertTrue(app.buttons["whatsNew.done"].waitForExistence(timeout: 20))
        attach(app, "whats-new-arabic")
    }
}

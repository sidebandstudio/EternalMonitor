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
        XCTAssertTrue(app.swipeUp(toReveal: fixes))
        let count = fixes.label
        XCTAssertEqual(fixes.value as? String, "Closed")
        fixes.tap()
        XCTAssertEqual(fixes.value as? String, "Open")
        let lines = app.staticTexts.matching(NSPredicate(format: "identifier BEGINSWITH 'whatsNew.fix.'"))
        XCTAssertTrue(lines.firstMatch.waitForExistence(timeout: 5))
        let shown = lines.count
        XCTAssertGreaterThan(shown, 0)
        XCTAssertEqual(count, shown == 1 ? "1 small thing" : "\(shown) small things")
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

    func testAPatchLeavesTheComputerWithinReachAndSkipsTheIntro() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO"]
        app.launchEnvironment = [
            "EM_FRESH_INSTALL": "1", "EM_UI_PREVIEW": "saved", "EM_UI_REACHED": "1",
            "EM_WHATS_NEW_FROM": "0.4.0", "EM_WHATS_NEW_THROUGH": "0.4.1"
        ]
        launchCleanly(app, withoutPairings: true)
        let ok = app.buttons["updated.ok"]
        XCTAssertTrue(ok.waitForExistence(timeout: 15))
        let computer = app.buttons["connect.pc"]
        XCTAssertTrue(computer.waitForExistence(timeout: 5))
        XCTAssertTrue(computer.label.contains("STUDIO-PC"))
        XCTAssertTrue(computer.isHittable)
        XCTAssertTrue(app.buttons["settings.button"].isHittable)
        XCTAssertFalse(app.buttons["whatsNew.done"].exists)
        XCTAssertFalse(app.buttons["welcome.continue"].exists)
        XCTAssertFalse(app.buttons["welcome.getApp"].exists)
        attach(app, "patch-returning-user")
        ok.tap()
        XCTAssertTrue(ok.waitForNonExistence(timeout: 5))
        XCTAssertTrue(computer.isHittable)
        XCTAssertTrue(app.buttons["settings.button"].isHittable)
        app.launchEnvironment = ["EM_FRESH_INSTALL": "1"]
        launchCleanly(app, withoutPairings: true)
    }
}

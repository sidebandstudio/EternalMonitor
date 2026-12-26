import XCTest

/// The first launch and the in-app language choice.
final class WelcomeTests: UITestCase {
    /// The language follows the device (English on CI's simulator), and
    /// the USB listener stays off. Launch arguments are never saved, so they
    /// don't make an install look used.
    private let arguments = ["-appLanguage", "", "-allowUSB", "NO"]

    /// A fresh install: nothing saved (earlier tests' settings are wiped)
    /// and, after `forgetPairings`, nothing paired.
    private func launchFresh(_ app: XCUIApplication) {
        app.launchArguments = arguments
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        app.launchEnvironment["EM_FRESH_INSTALL"] = nil
    }

    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    private func capture(_ name: String, _ app: XCUIApplication) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    /// A fresh install opens with the welcome screen, which has one main
    /// button and searches only once it is tapped. It isn't shown again.
    func testAFreshInstallStartsWithOneButton() {
        let app = XCUIApplication()
        forgetPairings(app)
        launchFresh(app)
        let find = app.buttons["welcome.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertTrue(app.buttons["welcome.getApp"].exists)
        XCTAssertEqual(app.buttons.count, 2, "nothing else to decide")
        XCTAssertFalse(app.descendants(matching: .any)["connect.progress"].exists, "searching before the button")
        capture("welcome", app)
        find.tap()
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        app.launchArguments = arguments
        launchCleanly(app)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 15))
        XCTAssertFalse(find.exists)
    }

    /// Somebody without the computer's app gets its address there, can go
    /// back, and searches from there too. It is offered later as well.
    func testTheComputersAppIsOneTapAway() {
        let app = XCUIApplication()
        forgetPairings(app)
        // The download is offered again only when the search finds no PC.
        app.launchEnvironment["EM_UI_PREVIEW"] = "none"
        launchFresh(app)
        let getApp = app.buttons["welcome.getApp"]
        XCTAssertTrue(getApp.waitForExistence(timeout: 15), app.debugDescription)
        getApp.tap()
        let address = app.staticTexts["getApp.address"]
        XCTAssertTrue(address.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertEqual(address.label, "eternalmonitor.dev")
        XCTAssertTrue(app.buttons["getApp.share"].isHittable)
        XCTAssertEqual(app.buttons["getApp.share"].label, "Share the download link")
        capture("get-app", app)
        app.buttons["connect.back"].tap()
        XCTAssertTrue(getApp.waitForExistence(timeout: 5))
        getApp.tap()
        let find = app.buttons["getApp.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 5))
        find.tap()
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        XCTAssertFalse(address.exists)
        let later = app.buttons["connect.getApp"]
        XCTAssertTrue(later.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertTrue(app.swipeUp(toReveal: later))
        later.tap()
        XCTAssertTrue(address.waitForExistence(timeout: 5))
    }

    /// Someone updating who only ever changed a setting (never connected,
    /// never closed the old tips card) skips the welcome screen and keeps the setting.
    func testUpgraderWithAChangedSettingSkipsTheWelcomeScreen() {
        let app = XCUIApplication()
        let arguments = arguments + ["-settingsOnPC", "NO"]
        forgetPairings(app)
        // The earlier version: nothing saved, then Keep screen awake turned off.
        // The argument stands in for the old connect screen; it isn't saved.
        app.launchArguments = ["-didSeeOnboarding", "YES"] + arguments
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        app.launchEnvironment["EM_FRESH_INSTALL"] = nil
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 15))
        settings.tap()
        let awake = app.switches["settings.keepScreenAwake"]
        XCTAssertTrue(awake.waitForExistence(timeout: 5))
        XCTAssertTrue(setSwitch(awake, to: "0"), "\(awake.value ?? "nil")")
        app.buttons["settings.done"].tap()

        // The update: nothing in the launch arguments says it was used.
        app.launchArguments = arguments
        launchCleanly(app)
        XCTAssertTrue(settings.waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["welcome.find"].exists)
        settings.tap()
        XCTAssertTrue(awake.waitForExistence(timeout: 5))
        XCTAssertEqual(awake.value as? String, "0")
        // Leave it on for the tests after this one.
        XCTAssertTrue(setSwitch(awake, to: "1"), "\(awake.value ?? "nil")")
        app.buttons["settings.done"].tap()
    }

    /// Settings switches the language for the screen it is on and the one
    /// under it, without a relaunch, and Run setup again opens the welcome screen.
    func testSettingsLanguageAppliesAtOnceAndRunsSetupAgain() {
        let app = XCUIApplication()
        app.launchArguments = arguments
        launchCleanly(app)
        // Passed by hand: a launch argument would win over what Run setup
        // again saves.
        let find = app.buttons["welcome.find"]
        if find.waitForExistence(timeout: 5) { find.tap() }
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        settings.tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5))
        let picker = app.buttons["settings.language"]
        XCTAssertTrue(app.swipeUp(toReveal: picker))
        picker.tap()
        XCTAssertTrue(app.chooseMenuItem("日本語"), app.debugDescription)
        XCTAssertTrue(app.navigationBars["設定"].waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertEqual(app.buttons["settings.done"].label, "完了")
        capture("settings-ja", app)
        app.buttons["settings.done"].tap()
        let title = app.staticTexts["connect.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 10))
        XCTAssertNotNil(title.label.rangeOfCharacter(from: CharacterSet(charactersIn: "\u{3040}"..."\u{30FF}")), title.label)

        settings.tap()
        XCTAssertTrue(picker.waitForExistence(timeout: 5) || app.swipeUp(toReveal: picker))
        XCTAssertTrue(app.swipeUp(toReveal: picker))
        picker.tap()
        XCTAssertTrue(app.chooseMenuItem("システムの言語"), app.debugDescription)
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5), app.debugDescription)
        let runSetup = app.buttons["settings.runSetup"]
        XCTAssertTrue(app.openAdvanced(toReveal: runSetup))
        runSetup.tap()
        XCTAssertTrue(find.waitForExistence(timeout: 10), app.debugDescription)
        find.tap()
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
    }

    /// Pairings live in the Keychain, which outlives the app, and the unit
    /// tests' fake PC leaves one there. Forget them the way a person would.
    private func forgetPairings(_ app: XCUIApplication) {
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-appLanguage", ""]
        launchCleanly(app)
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        settings.tap()
        app.forgetPairedPCs()
        app.buttons["settings.done"].tap()
    }

    /// Presses a Settings switch until it shows `value`. SwiftUI exposes
    /// the whole row as the switch; press its thumb, long enough for a busy
    /// simulator to see it.
    private func setSwitch(_ element: XCUIElement, to value: String) -> Bool {
        for _ in 0..<3 where element.value as? String != value {
            expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: element)
            waitForExpectations(timeout: 5)
            element.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).press(forDuration: 0.15)
            let deadline = Date().addingTimeInterval(3)
            while Date() < deadline && element.value as? String != value { Thread.sleep(forTimeInterval: 0.1) }
        }
        return element.value as? String == value
    }
}

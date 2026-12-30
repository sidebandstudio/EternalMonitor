import XCTest

/// Debug builds read `EM_UPDATE_MANIFEST` instead of the website, so these
/// tests never touch the network.
final class UpdateBannerTests: UITestCase {
    private let manifest = #"{"schema":1,"ipad":{"version":"9.9.9","build":999,"testflight":"https://testflight.apple.com/join/ppc9QfXc"}}"#

    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    private func launch(manifest: String?, resetDismissal: Bool = true) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-checkForUpdates", "YES"]
        if resetDismissal { app.launchArguments += ["-updateDismissedBuild", "0"] }
        if let manifest { app.launchEnvironment["EM_UPDATE_MANIFEST"] = manifest }
        launchCleanly(app)
        return app
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = name
        screenshot.lifetime = .keepAlways
        add(screenshot)
    }

    func testStoreSettingsPointToTheAppStoreEvenWithATestFlightManifest() {
        let app = XCUIApplication()
        app.launchEnvironment["EM_DISTRIBUTION"] = "AppStore"
        app.launchEnvironment["EM_UPDATE_MANIFEST"] = manifest
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-checkForUpdates", "YES"]
        launchCleanly(app)
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 12))
        settings.tap()
        let about = app.buttons["settings.about"], store = app.buttons["settings.openAppStore"]
        XCTAssertTrue(app.swipeUp(toReveal: about))
        about.tap()
        XCTAssertTrue(app.swipeUp(toReveal: store))
        XCTAssertFalse(app.buttons["settings.openTestFlight"].exists)
        XCTAssertFalse(app.buttons["update.openTestFlight"].exists)
        attach(app, "store-settings")
    }

    func testBannerAndSettingsRowOpenTestFlight() {
        let app = launch(manifest: manifest)
        let banner = app.otherElements["update.banner"]
        XCTAssertTrue(banner.waitForExistence(timeout: 20))
        XCTAssertTrue(app.staticTexts["A new version is ready in TestFlight"].exists)
        XCTAssertTrue(app.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "Version 9.9.9, build 999")).firstMatch.exists)
        XCTAssertTrue(app.buttons["update.openTestFlight"].exists)
        attach(app, "update-banner")

        app.buttons["settings.button"].tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5))
        // The row that leads there says so.
        let about = app.buttons["settings.about"], row = app.buttons["settings.openTestFlight"]
        XCTAssertTrue(app.swipeUp(toReveal: about))
        XCTAssertTrue(about.label.contains("A new version is ready"), about.label)
        about.tap()
        XCTAssertTrue(app.swipeUp(toReveal: row))
        XCTAssertTrue(row.label.contains("9.9.9 (999)"), row.label)
        XCTAssertTrue(app.switches["settings.checkForUpdates"].exists)
        attach(app, "update-settings")

        // Turning automatic checks off hides the update everywhere.
        app.switches["settings.checkForUpdates"].coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        XCTAssertFalse(row.waitForExistence(timeout: 1))
        app.buttons["settings.done"].tap()
        XCTAssertFalse(banner.waitForExistence(timeout: 2))
    }

    func testDismissHidesTheBanner() {
        let app = launch(manifest: manifest)
        let banner = app.otherElements["update.banner"]
        XCTAssertTrue(banner.waitForExistence(timeout: 20))
        let close = app.buttons["update.dismiss"]
        // Subtracting fractional screen coordinates can report a 44-point
        // side as 43.999999999999986. Still reject even a single missing pixel.
        let minimum: CGFloat = 44 - 0.000_001
        let size = close.frame.size
        XCTAssertGreaterThanOrEqual(size.width, minimum)
        XCTAssertGreaterThanOrEqual(size.height, minimum)
        // Inside the new target but outside the old 28-point square.
        close.coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.08)).tap()
        XCTAssertFalse(banner.waitForExistence(timeout: 2))
        app.terminate()
        let relaunched = launch(manifest: manifest, resetDismissal: false)
        XCTAssertTrue(relaunched.buttons["settings.button"].waitForExistence(timeout: 10))
        XCTAssertTrue(relaunched.buttons["connect.qr"].waitForExistence(timeout: 20))
        XCTAssertFalse(relaunched.otherElements["update.banner"].exists,
                       "dismissed for a day, also after relaunch")
    }

    func testNoBannerWithoutAnUpdate() {
        // An older build in the manifest also clears what an earlier test stored.
        let app = launch(manifest: #"{"schema":1,"ipad":{"version":"0.0.1","build":1}}"#)
        XCTAssertTrue(app.buttons["connect.qr"].waitForExistence(timeout: 20))
        XCTAssertFalse(app.otherElements["update.banner"].exists)
    }

    func testMismatchOffersTestFlightOnTheIPad() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "mismatch"
        launchCleanly(app)
        XCTAssertTrue(app.buttons["connect.updateApp"].waitForExistence(timeout: 10))
        attach(app, "version-mismatch")
    }
}

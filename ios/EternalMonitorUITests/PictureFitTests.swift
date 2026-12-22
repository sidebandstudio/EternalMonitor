import XCTest

/// The Fit tile switches the live stream between Fit and Fill, and the choice
/// is still there after the app reopens.
final class PictureFitTests: UITestCase {
    func testTheFitTileSwitchesFitAndFillAndPersists() {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
        let environment = ProcessInfo.processInfo.environment
        let app = XCUIApplication()
        let arguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "NO",
                         "-playPCaudio", "NO"]
        // Start from Fit. Only this launch passes it: the relaunch must read
        // what the button saved.
        app.launchArguments = arguments + ["-pictureFit", "fit"]
        app.launchEnvironment["EM_AUTOCONNECT"] = environment["EM_INPUT_HOST"] ?? "127.0.0.1:19875"
        launchCleanly(app)
        defer { app.terminate() }

        let shown = tile(app, "Show everything")
        app.openControls()
        XCTAssertTrue(shown.waitForExistence(timeout: 5))
        // The synthetic 16:9 picture sits between bars in portrait.
        XCTAssertTrue(waitForPicture(filled: false), "Fit did not show bars above and below the picture")
        capture("picture-fit", app: app)

        shown.tap()
        XCTAssertTrue(tile(app, "Fill the screen").waitForExistence(timeout: 5))
        XCTAssertTrue(waitForPicture(filled: true), "Fill did not cover the bars")
        capture("picture-fill", app: app)

        app.terminate()
        app.launchArguments = arguments
        launchCleanly(app)
        app.openControls()
        XCTAssertTrue(tile(app, "Fill the screen").waitForExistence(timeout: 5), "Fill was not saved")
        XCTAssertTrue(waitForPicture(filled: true), "Fill was saved but not drawn after reopening")

        tile(app, "Fill the screen").tap()
        XCTAssertTrue(shown.waitForExistence(timeout: 5))
        XCTAssertTrue(waitForPicture(filled: false), "Fit did not come back")
    }

    private func tile(_ app: XCUIApplication, _ value: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier == 'display.pictureFit' AND value == %@", value)).firstMatch
    }

    /// Beside the panel, a quarter of the way down an upright screen, is a bar in Fit (theme
    /// black) and the moving test pattern in Fill (its green never drops
    /// below a quarter).
    private func waitForPicture(filled: Bool) -> Bool {
        let deadline = Date().addingTimeInterval(10)
        repeat {
            let shot = XCUIScreen.main.screenshot().image
            let green = shot.green(at: CGPoint(x: shot.size.width * 0.95, y: shot.size.height / 4))
            if filled ? green > 48 : green < 24 { return true }
            Thread.sleep(forTimeInterval: 0.25)
        } while Date() < deadline
        return false
    }

    private func capture(_ name: String, app: XCUIApplication) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

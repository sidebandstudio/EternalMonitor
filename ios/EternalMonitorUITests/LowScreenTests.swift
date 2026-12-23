import XCTest

/// An iPhone on its side has little room from top to bottom: what a screen is
/// for stays in sight without scrolling.
final class LowScreenTests: UITestCase {
    override func tearDown() {
        rotate(.portrait)
        super.tearDown()
    }

    func testTheMainButtonIsInSightSideways() throws {
        try XCTSkipIf(UIDevice.current.userInterfaceIdiom != .phone || EMHingeAvailable(), "Only an iPhone's screen is this low")
        for (mode, button) in [("welcome", "welcome.find"), ("found", "connect.pc"), ("two", "connect.pc"),
                               ("address", "connect.button"), ("second", "display.disconnect"), ("draw", "display.disconnect")] {
            let app = XCUIApplication()
            app.launchArguments = ["-allowUSB", "NO", "-didSeeOnboarding", mode == "welcome" ? "NO" : "YES", "-controlsFound", "YES"]
            app.launchEnvironment["EM_UI_PREVIEW"] = mode
            launchCleanly(app)
            rotate(.landscapeLeft)
            if button == "display.disconnect" { app.openControls() }
            let shown = app.buttons[button].firstMatch
            XCTAssertTrue(shown.waitForExistence(timeout: 15), mode)
            let turned = NSPredicate { _, _ in app.frame.width > app.frame.height && shown.frame.maxY <= app.frame.maxY }
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: turned, object: nil)], timeout: 5), .completed,
                           "\(mode): \(shown.frame) of \(app.frame)")
            // With the keyboard up, above it.
            if app.keyboards.firstMatch.exists { XCTAssertLessThanOrEqual(shown.frame.maxY, app.keyboards.firstMatch.frame.minY, mode) }
        }
    }
}

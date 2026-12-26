import XCTest

/// A device on its side has little room from top to bottom: what a screen is
/// for stays in sight without scrolling.
final class LowScreenTests: UITestCase {
    func testTheMainButtonIsInSightSideways() throws {
        let all = [("welcome", "welcome.find"), ("found", "connect.pc"), ("two", "connect.pc"),
                   ("address", "connect.button"), ("second", "display.disconnect"), ("draw", "display.disconnect")]
        // An iPad has the height, but for the keyboard over the address.
        for (mode, button) in UIDevice.current.userInterfaceIdiom == .phone ? all : [all[3]] {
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
            if button == "display.disconnect" {
                XCTAssertTrue(shown.isHittable, mode)
                let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
                shot.name = "low-\(mode)"
                shot.lifetime = .keepAlways
                add(shot)
            }
            // With the keyboard up, above it.
            if app.keyboards.firstMatch.exists { XCTAssertLessThanOrEqual(shown.frame.maxY, app.keyboards.firstMatch.frame.minY, mode) }
        }
    }

    /// The page scrolls under a thumb that rests beside the camera too.
    func testThePageScrollsBesideTheCamera() throws {
        try XCTSkipIf(UIDevice.current.userInterfaceIdiom != .phone, "Only an iPhone's camera takes a strip")
        for (mode, id) in [("none", "connect.title"), ("settings", "settings.keepScreenAwake"), ("help", "help.comment")] {
            let app = XCUIApplication()
            app.launchArguments = ["-allowUSB", "NO", "-didSeeOnboarding", "YES", "-appLanguage", "en", "-settingsOnPC", "NO"]
            app.launchEnvironment["EM_UI_PREVIEW"] = mode
            launchCleanly(app)
            rotate(.landscapeLeft)
            let row = app.descendants(matching: .any)[id].firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 15), mode)
            let turned = NSPredicate { _, _ in app.frame.width > app.frame.height }
            XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: turned, object: nil)], timeout: 5), .completed, mode)
            Thread.sleep(forTimeInterval: 1)
            let before = row.frame.minY
            // Under the Dynamic Island, which keeps a touch for itself.
            let start = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 30, dy: app.frame.maxY - 40))
            start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -110)), withVelocity: .slow, thenHoldForDuration: 0.2)
            // Scrolled far enough away, it leaves the tree.
            XCTAssertTrue(!row.exists || row.frame.minY < before - 40, "\(mode): nothing moved")
        }
    }
}

import XCTest

/// The question about the camera, and Stop, with a test picture and no PC.
final class CameraScreenTests: UITestCase {
    private func open(_ preview: String) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES"]
        app.launchEnvironment["EM_UI_PREVIEW"] = preview
        launchCleanly(app)
        return app
    }

    private func capture(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    func testATapStartsTheCameraAndStopEndsIt() {
        let device = XCUIDevice.shared
        defer { device.orientation = .portrait }
        let app = open("camera")
        let front = app.buttons["camera.front"]
        XCTAssertTrue(front.waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["camera.stop"].exists)
        front.tap()
        let stop = app.buttons["camera.stop"]
        XCTAssertTrue(stop.waitForExistence(timeout: 10))
        device.orientation = .landscapeLeft
        XCTAssertTrue(stop.waitForExistence(timeout: 5))
        app.buttons["camera.flip"].tap()
        let back = NSPredicate(format: "value == %@", "Back camera")
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: back, object: app.buttons["camera.flip"])], timeout: 5), .completed)
        capture("camera-sideways")
        stop.tap()
        XCTAssertTrue(app.buttons["camera.askAgain"].waitForExistence(timeout: 5))
        XCTAssertFalse(stop.exists)
        app.buttons["camera.askAgain"].tap()
        XCTAssertTrue(app.buttons["camera.back"].waitForExistence(timeout: 5))
    }

    func testNotNowLeavesTheScreenAsItWas() {
        let app = open("camera-over")
        let notNow = app.buttons["camera.notNow"]
        XCTAssertTrue(notNow.waitForExistence(timeout: 10))
        notNow.tap()
        XCTAssertTrue(notNow.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.controlsHandle.isHittable)
        XCTAssertFalse(app.buttons["camera.stop"].exists)
        // For a moment there is a way back to the question.
        app.buttons["camera.askAgain"].tap()
        app.buttons["camera.back"].tap()
        XCTAssertTrue(app.buttons["camera.stop"].waitForExistence(timeout: 10))
        capture("camera-over-the-screen")
    }

    /// Leaving the app turns the camera off, and coming back doesn't turn it on.
    func testLeavingTheAppTurnsItOff() {
        let app = open("camera")
        app.buttons["camera.front"].tap()
        XCTAssertTrue(app.buttons["camera.stop"].waitForExistence(timeout: 10))
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10) || app.state == .runningBackgroundSuspended)
        app.activate()
        XCTAssertTrue(app.buttons["camera.askAgain"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["camera.stop"].exists)
    }
}

import XCTest

/// The quick menu with a Pencil that `EM_UI_PENCIL` plays, and real fingers.
final class QuickMenuUITests: UITestCase {
    override func setUpWithError() throws { continueAfterFailure = false }

    /// Fingers draw, so that one which got past the menu would be seen.
    private func launch(_ pencil: String) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-playPCaudio", "NO", "-controlsFound", "YES",
                               "-tourWaits", "NO", "-tablet.tool", "finger", "-uiTestProbe", "YES"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "tablet"
        app.launchEnvironment["EM_UI_PENCIL"] = pencil
        launchCleanly(app)
        return app
    }

    private func says(_ app: XCUIApplication, _ what: String, file: StaticString = #filePath, line: UInt = #line) {
        let probe = app.descendants(matching: .any)["debug.probe"]
        let holds = NSPredicate { _, _ in (probe.value as? String ?? "").contains(what) }
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: holds, object: nil)], timeout: 10), .completed,
                       "\(what) not in \(probe.value ?? "nothing")", file: file, line: line)
    }

    func testATapChoosesOnceAndDrawsNothing() throws {
        let app = launch("over 0.5 0.5; squeeze; let-go")
        let undo = app.buttons["quickMenu.5"]
        XCTAssertTrue(undo.waitForExistence(timeout: 15))
        undo.tap()
        says(app, "menu=undo")
        XCTAssertTrue(undo.waitForNonExistence(timeout: 5))
        says(app, "tabletPresses=0 ")
        // From now on the pad is the computer's again.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        says(app, "tabletPresses=1 ")
        says(app, "menu=undo")
    }

    func testATapElsewhereOnlyCloses() throws {
        let app = launch("over 0.3 0.5; squeeze; let-go")
        let undo = app.buttons["quickMenu.5"]
        XCTAssertTrue(undo.waitForExistence(timeout: 15))
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)).tap()
        XCTAssertTrue(undo.waitForNonExistence(timeout: 5))
        // The end of the line: nothing may follow it.
        XCTAssertTrue(app.descendants(matching: .any)["debug.probe"].exists)
        says(app, "tabletPresses=0 ")
    }

    /// Squeeze, flick, let go. Then a stroke during a squeeze, which draws
    /// nothing, and one after it, which does.
    func testAFlickChoosesAndAStrokeDuringASqueezeDrawsNothing() throws {
        let app = launch("over 0.5 0.5; squeeze; go 0.5 0.62 100; let-go; wait 500; "
                         + "squeeze; line 0.5 0.5 0.6 0.5 200; let-go; wait 300; squeeze; cancel; line 0.3 0.7 0.4 0.7 200")
        says(app, "menu=eraser")
        says(app, "tabletPresses=1 ")
    }
}

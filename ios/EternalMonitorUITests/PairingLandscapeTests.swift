import XCTest

/// An iPhone's screen is short: the code screen keeps its digits, its keys
/// and what it says about a wrong code on it in both orientations, without
/// scrolling, also with very large text. iPad has the room for one column.
final class PairingLandscapeTests: UITestCase {
    override func tearDown() {
        rotate(.portrait)
        super.tearDown()
    }

    func testTheCodeScreenFitsBothOrientations() throws {
        try XCTSkipIf(UIDevice.current.userInterfaceIdiom != .phone, "iPhone only")
        for size in ["UICTContentSizeCategoryL", "UICTContentSizeCategoryAccessibilityXXXL"] {
            rotate(.portrait)
            let app = XCUIApplication()
            app.launchArguments = ["-allowUSB", "NO", "-didSeeOnboarding", "YES", "-UIPreferredContentSizeCategoryName", size]
            app.launchEnvironment["EM_UI_PREVIEW"] = "pairing-wrong"
            launchCleanly(app)
            XCTAssertTrue(app.buttons["pairing.key.0"].waitForExistence(timeout: 15))
            assertOnScreen(app, "\(size) portrait")
            app.buttons["pairing.key.1"].tap()
            app.buttons["pairing.key.2"].tap()

            rotate(.landscapeLeft)
            assertTurned(app, to: .landscapeLeft)
            XCTAssertEqual(app.descendants(matching: .any)["pairing.code"].value as? String, "1 2", "Turning kept no digits")
            assertOnScreen(app, "\(size) landscape")
            for digit in ["3", "4", "5", "6"] { app.buttons["pairing.key.\(digit)"].tap() }
            let error = app.staticTexts["pairing.error"]
            XCTAssertTrue(error.waitForExistence(timeout: 5), size)
            XCTAssertTrue(app.windows.firstMatch.frame.contains(error.frame), "\(size): the refusal is at \(error.frame)")
            app.terminate()
        }
    }

    /// One sentence more, from a PC that has no private connection yet.
    func testTheCodeScreenFitsWithTheSentenceAboutAnOlderPC() throws {
        try XCTSkipIf(UIDevice.current.userInterfaceIdiom != .phone, "iPhone only")
        for size in ["UICTContentSizeCategoryL", "UICTContentSizeCategoryAccessibilityXXXL"] {
            rotate(.portrait)
            let app = XCUIApplication()
            app.launchArguments = ["-allowUSB", "NO", "-didSeeOnboarding", "YES", "-UIPreferredContentSizeCategoryName", size]
            app.launchEnvironment["EM_UI_PREVIEW"] = "pairing-open"
            launchCleanly(app)
            XCTAssertTrue(app.buttons["pairing.key.0"].waitForExistence(timeout: 15))
            XCTAssertTrue(app.staticTexts["pairing.open"].exists, size)
            assertOnScreen(app, "\(size) portrait, older PC")
            rotate(.landscapeLeft)
            assertTurned(app, to: .landscapeLeft)
            assertOnScreen(app, "\(size) landscape, older PC")
            app.terminate()
        }
    }

    /// The number pad has no Go key, so Connect itself has to stay in sight.
    func testTheAddressScreensConnectStaysAboveTheKeyboard() throws {
        try XCTSkipIf(UIDevice.current.userInterfaceIdiom != .phone, "iPhone only")
        for language in ["en", "de", "ru", "ar"] {
            rotate(.portrait)
            let app = XCUIApplication()
            app.launchArguments = ["-allowUSB", "NO", "-didSeeOnboarding", "YES", "-appLanguage", language]
            app.launchEnvironment["EM_UI_PREVIEW"] = "address"
            launchCleanly(app)
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 15))
            for orientation in [UIDeviceOrientation.portrait, .landscapeLeft] {
                rotate(orientation)
                assertTurned(app, to: orientation)
                for field in ["connect.host", "connect.port"] {
                    app.textFields[field].tap()
                    let clear = NSPredicate { _, _ in
                        let keyboard = app.keyboards.firstMatch.frame
                        return !keyboard.isEmpty && [app.textFields[field], app.buttons["connect.button"]].allSatisfy {
                            $0.frame.minY >= 0 && $0.frame.maxY <= keyboard.minY
                        }
                    }
                    let result = XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: clear, object: nil)], timeout: 8)
                    XCTAssertEqual(result, .completed, "\(language) \(field) \(orientation.rawValue): the keyboard covers something")
                }
            }
            app.terminate()
        }
    }

    /// Every key and digit is inside the window and none covers another.
    private func assertOnScreen(_ app: XCUIApplication, _ name: String, file: StaticString = #filePath, line: UInt = #line) {
        let window = app.windows.firstMatch.frame
        let keys = (0...9).map { app.buttons["pairing.key.\($0)"] } + [app.buttons["pairing.cancel"], app.buttons["pairing.delete"]]
        let frames = keys.map(\.frame) + [app.descendants(matching: .any)["pairing.code"].frame]
        for (index, frame) in frames.enumerated() {
            XCTAssertTrue(window.contains(frame), "\(name): \(frame) is outside \(window)", file: file, line: line)
            for other in frames[(index + 1)...] {
                XCTAssertFalse(frame.insetBy(dx: 1, dy: 1).intersects(other), "\(name): \(frame) covers \(other)", file: file, line: line)
            }
        }
        for key in keys { XCTAssertTrue(key.isHittable, "\(name): \(key.identifier)", file: file, line: line) }
    }

    /// A rotation that did nothing would test the other orientation's
    /// layout, so the app's window must have turned before any check.
    private func assertTurned(_ app: XCUIApplication, to orientation: UIDeviceOrientation,
                              file: StaticString = #filePath, line: UInt = #line) {
        let window = app.windows.firstMatch
        let turned = NSPredicate { _, _ in
            let size = window.frame.size
            return size.width > 0 && (size.width > size.height) == orientation.isLandscape
        }
        var result = XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: turned, object: nil)], timeout: 5)
        if result != .completed && EMHingeAvailable() {
            // The Duo's simulator can miss a turn while an app starts, and
            // takes no second one the same way: once there and back.
            rotate(orientation.isLandscape ? .portrait : .landscapeLeft)
            rotate(orientation)
            result = XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: turned, object: nil)], timeout: 5)
        }
        XCTAssertEqual(result, .completed, "Rotating to \(orientation.isLandscape ? "landscape" : "portrait") did nothing: "
                       + "the window is \(window.frame.size), the device \(XCUIDevice.shared.orientation.rawValue)",
                       file: file, line: line)
    }
}

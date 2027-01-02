import XCTest

/// Every UI test case: leaves no app running for the next test's launch.
class UITestCase: XCTestCase {
    /// What the app calls the device it runs on.
    let device = UIDevice.current.userInterfaceIdiom == .phone ? "iPhone" : "iPad"
    private var wasOnItsSide = false

    /// After the test's own teardown blocks. A test that turns the device
    /// needs none to turn it back.
    override func tearDown() {
        if wasOnItsSide { turnUpright() }
        stopIfRunning(XCUIApplication())
        super.tearDown()
    }

    /// The next test begins upright. A closed Duo's home screen never turns,
    /// so there only an app can tell.
    private func turnUpright() {
        rotate(.portrait)
        guard EMHingeAvailable() else { return }
        let app = XCUIApplication()
        if app.state != .runningForeground {
            app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
            app.launchEnvironment["EM_UI_PREVIEW"] = "settings"
            launchCleanly(app)
        }
        assertTurned(app, to: .portrait)
    }

    /// A rotation that did nothing would test the other orientation's
    /// layout, so the app's window must have turned before any check.
    /// Says whether the app was turned at once, and not only while it ran.
    @discardableResult
    func assertTurned(_ app: XCUIApplication, to orientation: UIDeviceOrientation,
                      file: StaticString = #filePath, line: UInt = #line) -> Bool {
        let window = app.windows.firstMatch
        let turned = NSPredicate { _, _ in
            let size = window.frame.size
            return size.width > 0 && (size.width > size.height) == orientation.isLandscape
        }
        var result = XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: turned, object: nil)], timeout: 5)
        let atOnce = result == .completed
        if !atOnce && EMHingeAvailable() {
            // The Duo's simulator can miss a turn while an app starts, and
            // takes no second one the same way: once there and back.
            rotate(orientation.isLandscape ? .portrait : .landscapeLeft)
            rotate(orientation)
            result = XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: turned, object: nil)], timeout: 5)
        }
        XCTAssertEqual(result, .completed, "Rotating to \(orientation.isLandscape ? "landscape" : "portrait") did nothing: "
                       + "the window is \(window.frame.size), the device \(XCUIDevice.shared.orientation.rawValue)",
                       file: file, line: line)
        return atOnce
    }

    /// XCUIDevice rotates every simulator but the iPhone Duo, which follows
    /// only Device Hub's orientation picker.
    func rotate(_ orientation: UIDeviceOrientation, file: StaticString = #filePath, line: UInt = #line) {
        if orientation.isLandscape { wasOnItsSide = true }
        XCUIDevice.shared.orientation = orientation
        if EMHingeAvailable() {
            var error: NSString?
            XCTAssertTrue(EMSetDeviceOrientation(orientation == .portrait ? "portrait" : "landscape-left", &error),
                          "Device Hub's orientation event failed: \(error as String? ?? "")", file: file, line: line)
        }
    }
}

extension XCTestCase {
    /// What XCTest reports when its runner misses the exit of an app it
    /// terminated, whole: "Failed to terminate com.eternal.monitor:20016:
    /// Failed to terminate com.eternal.monitor:0" on CI, where the app exited
    /// 70 ms after SIGTERM but testmanagerd never passed that on, and the
    /// launch that had asked for it failed after 60 s.
    private static let missedExit = try! NSRegularExpression(
        pattern: #"^Failed to terminate com\.eternal\.monitor:\d+(: Failed to terminate com\.eternal\.monitor:\d+)?$"#)

    /// Whether `issue` is that fault. XCTest records its runner's launch
    /// faults as assertion failures with no source location; every XCTAssert
    /// and XCTFail in test code has one, so none of them can pass for it.
    static func isMissedExit(_ issue: XCTIssue) -> Bool {
        let text = issue.compactDescription
        return issue.type == .assertionFailure
            && issue.sourceCodeContext.location == nil
            && missedExit.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) != nil
    }

    /// After a successful pairing the PC replaces its code. XCTest retries
    /// run against the same PC, so ask for the latest code on each attempt.
    func pairingCode(_ environment: [String: String] = ProcessInfo.processInfo.environment) throws -> String {
        guard let log = environment["EM_PAIRING_HOST_LOG"] else {
            return try XCTUnwrap(environment["EM_PAIRING_CODE"], "No code for the external PC")
        }
        let text = String(decoding: try Data(contentsOf: URL(fileURLWithPath: log)), as: UTF8.self)
            .replacingOccurrences(of: #"\x1b\[[0-9;]*m"#, with: "", options: .regularExpression)
        let mark = try XCTUnwrap(text.range(of: "pairing_code=", options: .backwards), "No code from the test PC")
        let code = text[mark.upperBound...].prefix { $0.isNumber }
        XCTAssertEqual(code.count, 6, "Incomplete code from the test PC")
        return String(code)
    }

    /// Launches `app` with nothing left for XCTest to terminate first. If
    /// XCTest still misses an exit, that one failure is expected and the app
    /// is launched once more. A crash of the app reports a different issue,
    /// so it, any other launch failure and a second miss fail the test.
    /// Follow the device's language unless the test chooses one or is
    /// checking a language it saved in the previous process.
    /// Nor does it go back to the PC an earlier test left, unless `returning`.
    /// Its cable takes a free port unless the test names one: simulators
    /// share the Mac's ports, and another test's PC may call at the usual one.
    /// It connects without a private connection unless the test asks for one:
    /// most tests' PC has none.
    /// A stream needs a picture even if a Deck preview ran last. Tests of
    /// role changes can keep the device's saved choice.
    /// Set withoutPairings on the first launch only. A token reconnect
    /// needs the Keychain entries from the previous process.
    func launchCleanly(_ app: XCUIApplication, returning: Bool = false, withoutPairings: Bool = false,
                       useSavedLanguage: Bool = false, useSavedRole: Bool = false) {
        // Includes tests which forget PCs in Settings or start the tour.
        #if targetEnvironment(simulator)
        app.launchEnvironment["EM_UI_PAIRING"] = "1"
        app.launchEnvironment["EM_NO_PAIRINGS"] = withoutPairings ? "1" : nil
        #endif
        let stay = ["-returnToLastPC", "NO"]
        if let index = app.launchArguments.firstIndex(of: stay[0]) { app.launchArguments.removeSubrange(index...index + 1) }
        if !returning { app.launchArguments += stay }
        if useSavedLanguage, let index = app.launchArguments.firstIndex(of: "-appLanguage") {
            app.launchArguments.removeSubrange(index...index + 1)
        } else if !useSavedLanguage && !app.launchArguments.contains("-appLanguage") {
            app.launchArguments += ["-appLanguage", ""]
        }
        if !app.launchArguments.contains("-privateConnection") {
            app.launchArguments += ["-privateConnection", "NO"]
        }
        if !useSavedRole, app.launchEnvironment["EM_AUTOCONNECT"] != nil,
           !app.launchArguments.contains("-onlyDeck") {
            app.launchArguments += ["-onlyDeck", "NO"]
        }
        if app.launchEnvironment["EM_USB_PORT"] == nil { app.launchEnvironment["EM_USB_PORT"] = "0" }
        stopIfRunning(app)
        if expectingMissedExit({ app.launch() }) {
            print("runner failed to terminate app; relaunching")
            app.launch()
        }
    }

    /// Terminates `app` if it is running, and waits until XCTest sees it
    /// gone. The 30 s are only a backstop.
    func stopIfRunning(_ app: XCUIApplication) {
        guard app.state != .notRunning else { return }
        if expectingMissedExit({ app.terminate() }) {
            print("runner failed to terminate app; waiting for it to stop")
        }
        if !looks(within: 30, { app.state == .notRunning }) {
            print("runner still sees the app running after 30 s")
        }
    }

    /// Runs `body` with XCTest's missed-exit failure, and only that one,
    /// expected. Returns whether it happened.
    func expectingMissedExit(_ body: () -> Void) -> Bool {
        var missed = false
        let options = XCTExpectedFailure.Options()
        options.isStrict = false
        options.issueMatcher = { issue in
            let matches = Self.isMissedExit(issue)
            missed = missed || matches
            return matches
        }
        // An expected failure must not stop the test before the relaunch.
        let continues = continueAfterFailure
        continueAfterFailure = true
        XCTExpectFailure("XCTest missed the app's exit", options: options, failingBlock: body)
        continueAfterFailure = continues
        return missed
    }
}

final class UITestLaunchingTests: XCTestCase {
    private static let fault = "Failed to terminate com.eternal.monitor:20016: Failed to terminate com.eternal.monitor:0"

    func testPairingReadsTheNewCodeOnARetry() throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: file) }
        let first = "pairing_code=001234\n"
        try Data(first.utf8).write(to: file)
        let local = ["EM_PAIRING_HOST_LOG": file.path]
        XCTAssertEqual(try pairingCode(local), "001234")

        let next = first + "pairing_code=\u{1b}[32m043210\u{1b}[0m\n"
        try Data(next.utf8).write(to: file)
        XCTAssertEqual(try pairingCode(local), "043210")
        XCTAssertEqual(try pairingCode(["EM_PAIRING_CODE": "000987"]), "000987")
    }

    /// An issue as XCTest's runner raises it: an assertion failure with no
    /// source location. (Recording one from here would give it this file's
    /// location, so the matcher is checked on the issue itself.)
    private func issue(_ text: String, type: XCTIssue.IssueType = .assertionFailure,
                       line: Int? = nil) -> XCTIssue {
        let context = line.map {
            XCTSourceCodeContext(location: XCTSourceCodeLocation(filePath: #filePath, lineNumber: $0))
        } ?? XCTSourceCodeContext()
        return XCTIssue(type: type, compactDescription: text, sourceCodeContext: context)
    }

    /// Only the runner's missed exit, whole, is that fault: not the same text
    /// from an assertion in test code, another launch fault, the text inside
    /// another message, another issue type, or a crash of the app.
    func testOnlyTheRunnersMissedExitMatches() {
        XCTAssertTrue(Self.isMissedExit(issue(Self.fault)))
        XCTAssertTrue(Self.isMissedExit(issue("Failed to terminate com.eternal.monitor:20016")))
        XCTAssertFalse(Self.isMissedExit(issue(Self.fault, line: 7)))
        XCTAssertFalse(Self.isMissedExit(issue("Failed to launch com.eternal.monitor: The request to open failed.")))
        XCTAssertFalse(Self.isMissedExit(issue("Setup failed: \(Self.fault)")))
        XCTAssertFalse(Self.isMissedExit(issue("\(Self.fault) (then the app crashed)")))
        XCTAssertFalse(Self.isMissedExit(issue(Self.fault, type: .system)))
        XCTAssertFalse(Self.isMissedExit(issue("com.eternal.monitor crashed in ConnectionManager")))
    }

    /// Through the helper, failures in test code are still failures, even
    /// with the fault's text, and no failure means no relaunch.
    func testFailuresInTestCodeStillFail() {
        XCTAssertFalse(expectingMissedExit {})
        for text in [Self.fault, "com.eternal.monitor crashed in ConnectionManager"] {
            // Strict, and only for this failure: if the helper swallowed it,
            // this expectation goes unmet and the test fails.
            let options = XCTExpectedFailure.Options()
            options.issueMatcher = { $0.compactDescription.hasSuffix(text) }
            XCTExpectFailure("\(text) is not the runner's missed exit", options: options) {
                XCTAssertFalse(expectingMissedExit { XCTFail(text) }, "the helper expected a failure in test code")
            }
        }
    }
}

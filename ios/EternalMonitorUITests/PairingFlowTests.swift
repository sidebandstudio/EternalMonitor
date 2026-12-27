import XCTest

final class PairingFlowTests: UITestCase {
    func testPairingFlow() throws {
        continueAfterFailure = false
        let environment = ProcessInfo.processInfo.environment
        let code = try XCTUnwrap(environment["EM_PAIRING_CODE"], "Harness must read the real host's startup code")
        let host = try XCTUnwrap(environment["EM_PAIRING_HOST"])
        XCTAssertEqual(code.count, 6)
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "NO", "-playPCaudio", "NO",
                               "-pictureFit", "fit",
                               "-privateConnection", environment["EM_PRIVATE"] == "1" ? "YES" : "NO"]
        app.launchEnvironment["EM_AUTOCONNECT"] = host
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        launchCleanly(app)
        let digits = app.descendants(matching: .any)["pairing.code"]
        XCTAssertTrue(digits.waitForExistence(timeout: 10))
        // The sixth digit pairs.
        enter(code == "111111" ? "222222" : "111111", app)
        let error = app.staticTexts["pairing.error"]
        XCTAssertTrue(error.waitForExistence(timeout: 5), "No refusal; the digits show \(value(of: digits))")
        XCTAssertEqual(value(of: digits), "", "a wrong code clears")
        // The refused code shakes in red for a third of a second first.
        Thread.sleep(forTimeInterval: 1)
        capture("pairing-wrong-code", app: app)
        enter(code, app)
        let connected = app.controlsHandle.waitForExistence(timeout: 10)
        if !connected { capture("pairing-right-code", app: app) }
        XCTAssertTrue(connected, "The right code did not pair; the digits show \(value(of: digits)), error: \(errorText(app))")
        XCTAssertFalse(digits.exists)
        capture("pairing-connected", app: app)
        disconnect(app)
        app.terminate()
        // A new process must obtain its token from Keychain and skip the code.
        launchCleanly(app)
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 10))
        XCTAssertFalse(digits.exists)
        capture("pairing-token-reconnect", app: app)
        app.tapControl("display.settings", until: app.navigationBars["Settings"])
        app.forgetPairedPCs()
        app.buttons["settings.done"].tap()
        disconnect(app)
        app.terminate()
        launchCleanly(app)
        XCTAssertTrue(digits.waitForExistence(timeout: 10), "Forget paired hosts must require a code again")
        app.buttons["pairing.cancel"].tap()
        app.terminate()
    }

    private func disconnect(_ app: XCUIApplication) {
        app.tapControl("display.disconnect", until: app.buttons["settings.button"])
    }

    /// Taps the screen's own keys. A busy simulator can lose a tap, so each
    /// digit is read back before the next.
    private func enter(_ code: String, _ app: XCUIApplication) {
        let digits = app.descendants(matching: .any)["pairing.code"]
        for (index, digit) in code.enumerated() {
            for _ in 0..<3 {
                app.buttons["pairing.key.\(digit)"].tap()
                // The last one sends the code: what shows then depends on the PC.
                if index == code.count - 1 || value(of: digits).count == index + 1 { break }
            }
        }
    }

    /// The digits typed so far; "gone" once the screen has left.
    private func value(of digits: XCUIElement) -> String {
        guard let snapshot = try? digits.snapshot() else { return "gone" }
        return (snapshot.value as? String ?? "").filter { $0 != " " }
    }

    private func errorText(_ app: XCUIApplication) -> String {
        (try? app.staticTexts["pairing.error"].snapshot())?.label ?? "none"
    }

    private func capture(_ name: String, app: XCUIApplication) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

import XCTest

#if targetEnvironment(simulator)
/// The private cable measurement starts with a fresh PC identity. Pair on
/// the simulator first, then let the shell measure a reconnect without UI
/// automation or screen recording running during the measurements.
final class CableConsentTests: UITestCase {
    func testPairWithNewCablePC() throws {
        let environment = ProcessInfo.processInfo.environment
        guard let value = environment["EM_USB_CONSENT_PORT"] else {
            throw XCTSkip("Run the private cable row of scripts/e2e_matrix.sh")
        }
        let port = try XCTUnwrap(UInt16(value))
        continueAfterFailure = false
        XCTAssertGreaterThan(port, 1023)
        XCTAssertNotEqual(port, 9877, "The cable fixture needs its own listener")
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "YES",
                               "-privateConnection", "YES", "-playPCaudio", "NO"]
        app.launchEnvironment["EM_USB_PORT"] = String(port)
        app.launchEnvironment["EM_AUTOCONNECT"] = ""
        launchScreen(app)
        // A simulator coming from an older build sees the release notes
        // before the app even starts its cable listener.
        let news = app.buttons["whatsNew.done"]
        if news.waitForExistence(timeout: 5) { news.tap() }
        let pair = app.buttons["connect.pair"]
        XCTAssertTrue(pair.waitForExistence(timeout: 45),
                      "Expected the new PC prompt. A locked PC refuses new cable pairings.")
        XCTAssertFalse(app.controlsHandle.exists, "Started the stream before consent")
        pair.tap()
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 45),
                      "Pairing did not start a private cable session")
        print("CABLE_CONSENT_OK")
    }
}
#endif

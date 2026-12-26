import XCTest

/// scripts/test_ios.sh starts the real synthetic host on this dedicated port.
final class StreamDiagnosticsTests: UITestCase {
    func testQualityPopoverShowsRepairsAndJitter() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-playPCaudio", "NO", "-pictureFit", "fit"]
        app.launchEnvironment["EM_AUTOCONNECT"] = "127.0.0.1:19875"
        app.launchEnvironment["EM_UDP_BACKEND"] = "bsd"
        launchCleanly(app)
        let repaired = app.descendants(matching: .any)["quality.repaired"].firstMatch
        let jitter = app.descendants(matching: .any)["quality.jitter"].firstMatch
        app.tapControl("display.hud", until: repaired)
        XCTAssertTrue(jitter.exists)
        let hasRepairs = NSPredicate { _, _ in
            // From a thousand on, the number has a separator in it.
            let digits = (repaired.value as? String ?? "").filter(\.isNumber)
            return Int(digits) ?? 0 > 0
        }
        expectation(for: hasRepairs, evaluatedWith: repaired)
        waitForExpectations(timeout: 10)
        XCTAssertTrue((jitter.value as? String ?? "").contains("milliseconds"))
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "stream-quality-repairs"
        screenshot.lifetime = .keepAlways
        add(screenshot)
        app.terminate()
    }
}

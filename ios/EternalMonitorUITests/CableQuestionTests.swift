import XCTest

/// A new PC on the cable, whose cable was out before: the question stays, and
/// one tap on Pair is enough. For `scripts/e2e_cable_question.sh`.
final class CableQuestionTests: UITestCase {
    func testOneTapPairs() throws {
        let environment = ProcessInfo.processInfo.environment
        guard let folder = environment["EM_ROLE_DIR"], let wait = environment["EM_TAP_AFTER"].flatMap(Double.init) else { throw XCTSkip("scripts/e2e_cable_question.sh runs it") }
        let file = URL(fileURLWithPath: folder).appendingPathComponent("now.json")
        func who() -> String {
            guard let data = try? Data(contentsOf: file), let now = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return "" }
            return now["who"] as? String ?? ""
        }
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "YES", "-privateConnection", "YES", "-autoReconnect", "YES",
                               "-playPCaudio", "NO", "-controlsFound", "YES", "-tourWaits", "NO"]
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        app.launchEnvironment["EM_USB_PORT"] = "9877"
        launchCleanly(app)
        let pair = app.buttons["connect.pair"]
        XCTAssertTrue(pair.waitForExistence(timeout: 40), "it never asked")
        let asked = Date()
        while Date().timeIntervalSince(asked) < wait { Thread.sleep(forTimeInterval: 0.2) }
        XCTAssertEqual(who(), "nobody")
        pair.tap()
        let tapped = Date()
        while who() != "watching", Date().timeIntervalSince(tapped) < 30 { Thread.sleep(forTimeInterval: 0.1) }
        let paired = who() == "watching"
        print("PAIR \(paired ? "ok  " : "FAIL") one tap after \(wait) s, \(String(format: "%.1f", Date().timeIntervalSince(tapped))) s")
        XCTAssertTrue(paired, "one tap didn't pair")
    }
}

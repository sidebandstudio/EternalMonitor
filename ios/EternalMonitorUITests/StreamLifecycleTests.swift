import XCTest

final class StreamLifecycleTests: UITestCase {
    private var hostLog: URL {
        URL(fileURLWithPath: ProcessInfo.processInfo.environment["EM_INPUT_HOST_LOG"]!)
    }

    private func launch() -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-controlPC", "NO",
            "-playPCaudio", "NO", "-autoReconnect", "YES", "-autoResumeOnForeground", "YES", "-targetFPS", "60", "-pictureFit", "fit"]
        app.launchEnvironment["EM_AUTOCONNECT"] = ProcessInfo.processInfo.environment["EM_INPUT_HOST"] ?? "127.0.0.1:19875"
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        launchCleanly(app)
        waitUntilOnAir(app, timeout: 15)
        return app
    }

    func testHostRestart() throws {
        let directory = URL(fileURLWithPath: try XCTUnwrap(ProcessInfo.processInfo.environment["EM_LIFECYCLE_DIR"]))
        let before = readHostLog().count
        let app = launch()
        // Wait for multiple reports so the liveness test starts after a real heartbeat.
        expectation(for: NSPredicate { _, _ in
            self.readHostLog().dropFirst(before).components(separatedBy: "Receiver report").count >= 3
        }, evaluatedWith: nil)
        waitForExpectations(timeout: 5)
        let started = ProcessInfo.processInfo.systemUptime
        try Data().write(to: directory.appendingPathComponent("stop.request"))
        XCTAssertTrue(lostCard(app).waitForExistence(timeout: 7), "The display never said that the signal is lost")
        capture("signal-lost", app: app)
        try Data().write(to: directory.appendingPathComponent("start.request"))
        waitUntilOnAir(app, timeout: 15)
        let elapsed = ProcessInfo.processInfo.systemUptime - started
        XCTAssertLessThan(elapsed, 15, "Host restart must recover within fifteen seconds")
        XCTAssertTrue(FileManager.default.fileExists(atPath: directory.appendingPathComponent("restarted.json").path))
        print("E2E_LIFECYCLE_RESUMED elapsed=\(elapsed)")
        capture("stream-resumed", app: app)
        disconnect(app)
    }

    func testBackgroundResume() {
        let app = launch()
        // Repeat in one process to cover task cleanup and the next assertion.
        for cycle in 1...3 {
            let before = readHostLog().count
            XCUIDevice.shared.press(.home)
            // The iPhone Duo simulator ignores Home; opening another app
            // sends this one to the background the same way.
            if !app.wait(for: .runningBackground, timeout: 5) {
                XCUIApplication(bundleIdentifier: "com.apple.Preferences").activate()
            }
            XCTAssertTrue(app.wait(for: .runningBackground, timeout: 5))
            expectation(for: NSPredicate { _, _ in
                self.readHostLog().dropFirst(before).contains("AppBackground")
            }, evaluatedWith: nil)
            waitForExpectations(timeout: 5)
            print("E2E_LIFECYCLE_BACKGROUND bye=AppBackground cycle=\(cycle)")
            let started = ProcessInfo.processInfo.systemUptime
            app.activate()
            waitUntilOnAir(app, timeout: 15)
            print("E2E_LIFECYCLE_FOREGROUND elapsed=\(ProcessInfo.processInfo.systemUptime - started) cycle=\(cycle)")
        }
        capture("background-resumed", app: app)
        disconnect(app)
    }

    /// Quit in the middle of a stream: opening the app again puts the
    /// picture back without a tap. After Disconnect it doesn't.
    func testOpeningTheAppAgainReturnsToThePC() {
        let app = launch()
        app.launchEnvironment["EM_AUTOCONNECT"] = nil
        launchCleanly(app, returning: true)
        waitUntilOnAir(app, timeout: 20)
        capture("returned", app: app)
        disconnect(app)
        launchCleanly(app, returning: true)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.controlsHandle.waitForExistence(timeout: 3), "Disconnect stays disconnected")
    }

    private func readHostLog() -> String { (try? String(contentsOf: hostLog, encoding: .utf8)) ?? "" }

    private func lostCard(_ app: XCUIApplication) -> XCUIElement { app.staticTexts["Reconnecting to your PC"] }

    /// The handle shows while there is a session, and the card over the held
    /// picture while its signal is lost. One accessibility snapshot answers
    /// both.
    private func waitUntilOnAir(_ app: XCUIApplication, timeout: TimeInterval, file: StaticString = #filePath, line: UInt = #line) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if let tree = try? app.snapshot(), Self.contains(tree, { $0.identifier == "display.handle" }),
               !Self.contains(tree, { $0.label == "Reconnecting to your PC" }) { return }
            Thread.sleep(forTimeInterval: 0.25)
        }
        XCTFail("The picture never showed", file: file, line: line)
    }

    private static func contains(_ element: XCUIElementSnapshot, _ matches: (XCUIElementSnapshot) -> Bool) -> Bool {
        matches(element) || element.children.contains { contains($0, matches) }
    }

    private func disconnect(_ app: XCUIApplication) {
        app.tapControl("display.disconnect", until: app.buttons["settings.button"])
        app.terminate()
    }

    private func capture(_ name: String, app: XCUIApplication) {
        // The handle comes with the first decoded frame. Its view can still
        // be fading in, which darkens the pattern in an immediate screenshot.
        Thread.sleep(forTimeInterval: 1)
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

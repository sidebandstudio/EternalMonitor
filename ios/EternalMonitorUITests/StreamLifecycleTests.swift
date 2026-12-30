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
        launchScreen(app)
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
        capturePattern("stream-resumed", app: app, started: started)
        let elapsed = ProcessInfo.processInfo.systemUptime - started
        XCTAssertLessThan(elapsed, 15, "Host restart must recover within fifteen seconds")
        XCTAssertTrue(FileManager.default.fileExists(atPath: directory.appendingPathComponent("restarted.json").path))
        print("E2E_LIFECYCLE_RESUMED elapsed=\(elapsed)")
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
            capturePattern(cycle == 3 ? "background-resumed" : nil, app: app, started: started)
            print("E2E_LIFECYCLE_FOREGROUND elapsed=\(ProcessInfo.processInfo.systemUptime - started) cycle=\(cycle)")
        }
        disconnect(app)
    }

    /// Quit in the middle of a stream: opening the app again puts the
    /// picture back without a tap. After Disconnect it doesn't.
    func testOpeningTheAppAgainReturnsToThePC() {
        let app = launch()
        app.launchEnvironment["EM_AUTOCONNECT"] = nil
        launchScreen(app, returning: true)
        waitUntilOnAir(app, timeout: 20)
        capturePattern("returned", app: app, started: ProcessInfo.processInfo.systemUptime)
        disconnect(app)
        launchScreen(app, returning: true)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.controlsHandle.waitForExistence(timeout: 3), "Disconnect stays disconnected")
    }

    private func readHostLog() -> String { (try? String(contentsOf: hostLog, encoding: .utf8)) ?? "" }

    private func lostCard(_ app: XCUIApplication) -> XCUIElement { app.staticTexts["display.reconnecting"] }

    /// The handle shows while there is a session, and the card over the held
    /// picture while its signal is lost. One accessibility snapshot answers
    /// both.
    private func waitUntilOnAir(_ app: XCUIApplication, timeout: TimeInterval, file: StaticString = #filePath, line: UInt = #line) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if let tree = try? app.snapshot(), Self.contains(tree, { $0.identifier == "display.handle" }),
               !Self.contains(tree, { $0.identifier == "display.reconnecting" }) { return }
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
        // Let the reconnecting card finish appearing over the held frame.
        Thread.sleep(forTimeInterval: 1)
        attach(app.screenshot(), named: name)
    }

    // The handle can appear while the picture is still dimmed. Count the
    // recovery only when the moving amber stripe is visible. The external
    // pixel check gets the same full-resolution frame that we timed here.
    private func capturePattern(_ name: String?, app: XCUIApplication, started: TimeInterval) {
        var frame = app.screenshot()
        var visible = Self.hasStripe(frame.image)
        while !visible && ProcessInfo.processInfo.systemUptime - started < 15 {
            Thread.sleep(forTimeInterval: 0.15)
            frame = app.screenshot()
            visible = Self.hasStripe(frame.image)
        }
        let elapsed = ProcessInfo.processInfo.systemUptime - started
        if let name { attach(frame, named: name) }
        else if !visible || elapsed >= 15 { attach(frame, named: "slow-resume") }
        XCTAssertTrue(visible, "The picture remained dim or the test pattern never returned")
        XCTAssertLessThan(elapsed, 15, "The picture must be visible within fifteen seconds")
    }

    private static func hasStripe(_ image: UIImage) -> Bool {
        let side = 128
        guard let original = image.cgImage, let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8,
                                      bytesPerRow: side * 4, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = context.data else { return false }
        context.draw(original, in: CGRect(x: 0, y: 0, width: side, height: side))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        var amber = 0
        for i in stride(from: 0, to: side * side * 4, by: 4) {
            if bytes[i] > 200, bytes[i + 1] > 80, bytes[i + 1] < 170, bytes[i + 2] < 90 { amber += 1 }
        }
        return amber * 1000 >= side * side
    }

    private func attach(_ frame: XCUIScreenshot, named name: String) {
        let attachment = XCTAttachment(screenshot: frame)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

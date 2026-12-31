import XCTest

/// The buttons of a real PC, pressed from a real iPad. Whoever runs it looks
/// at the PC at each mark in the log, does what the mark says, and answers
/// with a file. `EM_DECK_HOST` is the PC, `EM_PAIRING_CODE` its code. The PC
/// has volume (2), a program (3) and a shortcut (4) on its first page.
final class DeckRealPCTests: UITestCase {
    private let app = XCUIApplication()
    private let answer = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0].appendingPathComponent("ack")

    func testButtonsPressARealPC() throws {
        let environment = ProcessInfo.processInfo.environment
        guard let host = environment["EM_DECK_HOST"] else { throw XCTSkip("It needs a PC") }
        continueAfterFailure = false
        try? FileManager.default.removeItem(at: answer)
        // The Linux host requires the same encrypted pairing the app uses outside UI tests.
        app.launchArguments = ["-didSeeOnboarding", "YES", "-privateConnection", "YES",
                               "-allowUSB", "NO", "-controlPC", "NO", "-playPCaudio", "NO",
                               "-autoReconnect", "YES", "-pictureFit", "fit", "-controlsFound", "YES", "-tourWaits", "NO"]
        app.launchEnvironment["EM_AUTOCONNECT"] = host
        launchCleanly(app)
        pair(environment["EM_PAIRING_CODE"])
        // An earlier run can have ended with nothing but the buttons.
        if app.buttons["deck.more"].waitForExistence(timeout: 3) { showScreen() }
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 30), "No picture")

        app.openControls()
        app.buttons["display.tab.deck"].tap()
        let volume = app.buttons["deck.2"], program = app.buttons["deck.3"], shortcut = app.buttons["deck.4"]
        XCTAssertTrue(volume.waitForExistence(timeout: 10))
        capture("real-panel")

        // Only quieter: louder also turns the sound on.
        app.buttons["deck.2.less"].tap()
        mark("volume")
        XCTAssertFalse(failed(volume))
        shortcut.tap()
        mark("shortcut 1")
        XCTAssertFalse(failed(shortcut))
        program.tap()
        mark("program")
        XCTAssertFalse(failed(program))

        // Nothing but buttons: the picture is away.
        if !app.controlPanel.exists { app.openControls() }
        app.buttons["deck.only"].tap()
        // Full screen shows at once; "Change" can be pressed once the PC has agreed.
        XCTAssertTrue(app.buttons["deck.change"].waitForExistence(timeout: 20))
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate(format: "enabled == true"), object: app.buttons["deck.change"])
        XCTAssertEqual(XCTWaiter().wait(for: [ready], timeout: 20), .completed, "The PC didn't agree")
        XCTAssertTrue(shortcut.waitForExistence(timeout: 20))
        XCTAssertTrue(app.staticTexts["deck.trouble"].waitForNonExistence(timeout: 20))
        capture("real-only-buttons")
        shortcut.tap()
        mark("shortcut 2")
        XCTAssertFalse(failed(shortcut))

        // The PC is gone without a goodbye: a press now must not happen later.
        mark("stop")
        XCTAssertTrue(app.staticTexts["deck.trouble"].waitForExistence(timeout: 30))
        shortcut.tap()
        // It may still wait for the answer to this very press.
        let says = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in self.failed(shortcut) }, object: nil)
        XCTAssertEqual(XCTWaiter().wait(for: [says], timeout: 20), .completed, "It says \(shortcut.value ?? "nothing")")
        capture("real-away")
        mark("start")
        XCTAssertTrue(app.staticTexts["deck.trouble"].waitForNonExistence(timeout: 90), "It didn't come back")
        mark("still 2")
        shortcut.tap()
        mark("shortcut 3")
        XCTAssertFalse(failed(shortcut))

        showScreen()
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 30), "The picture didn't come back")
        app.tapControl("display.disconnect", until: app.buttons["settings.button"])
    }

    private func showScreen() {
        app.buttons["deck.screen"].tap()
    }

    private func pair(_ code: String?) {
        let digits = app.descendants(matching: .any)["pairing.code"]
        let screen = app.controlsHandle, deck = app.buttons["deck.more"]
        let either = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in digits.exists || screen.exists || deck.exists }, object: nil)
        XCTAssertEqual(XCTWaiter().wait(for: [either], timeout: 30), .completed, "The PC didn't answer")
        guard digits.exists, let code else { return }
        for digit in code { app.buttons["pairing.key.\(digit)"].tap() }
    }

    /// Says so in the log and waits until the PC's side has looked.
    private func mark(_ step: String, file: StaticString = #filePath, line: UInt = #line) {
        print("DECKMARK \(step)")
        let end = Date().addingTimeInterval(90)
        while Date() < end {
            if (try? String(contentsOf: answer, encoding: .utf8))?.trimmingCharacters(in: .whitespacesAndNewlines) == step { return }
            Thread.sleep(forTimeInterval: 0.2)
        }
        XCTFail("Nobody answered \(step)", file: file, line: line)
    }

    /// Whether the button says that its press came to nothing.
    private func failed(_ button: XCUIElement) -> Bool {
        ["Not sent", "No answer"].contains(button.value as? String ?? "")
    }

    private func capture(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}

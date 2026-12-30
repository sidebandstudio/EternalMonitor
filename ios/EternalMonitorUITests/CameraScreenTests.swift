import XCTest

/// The question about the camera, and Stop, with a test picture and no PC.
final class CameraScreenTests: UITestCase {
    private func open(_ preview: String, _ arguments: [String] = [], mic: String? = nil) -> XCUIApplication {
        let app = XCUIApplication()
        // This suite checks the English labels, including the camera-off notice.
        app.launchArguments = ["-didSeeOnboarding", "YES", "-appLanguage", "en"] + arguments
        app.launchEnvironment["EM_UI_PREVIEW"] = preview
        app.launchEnvironment["EM_UI_MIC"] = mic
        launchCleanly(app)
        return app
    }

    private func capture(_ name: String, element: XCUIElement? = nil) {
        let attachment = XCTAttachment(screenshot: element?.screenshot() ?? XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    /// Check the darker red of the microphone control itself, even with
    /// a large red camera Stop elsewhere in the same picture.
    private func assertLiveMicrophone(_ button: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        guard let image = button.screenshot().image.cgImage else {
            return XCTFail("Missing microphone Stop", file: file, line: line)
        }
        let width = 64, height = 24
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        let drawn = pixels.withUnsafeMutableBytes { bytes -> Bool in
            guard let space = CGColorSpace(name: CGColorSpace.sRGB),
                  let context = CGContext(data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                                          bytesPerRow: width * 4, space: space,
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue)
            else { return false }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        XCTAssertTrue(drawn, file: file, line: line)
        let red = stride(from: 0, to: pixels.count, by: 4).filter { i in
            (145...200).contains(pixels[i]) && pixels[i + 1] < 65 && pixels[i + 2] < 95
        }
        XCTAssertGreaterThan(red.count, width * height / 4, "Missing live microphone indicator", file: file, line: line)
    }

    private func says(_ app: XCUIApplication, _ words: String) -> XCUIElement {
        app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
    }

    /// Check each side where the old six-point frame crossed the screen.
    private func assertNoRedEdge(_ what: String, file: StaticString = #filePath, line: UInt = #line) {
        let screen = XCUIScreen.main.screenshot().image
        guard let picture = screen.cgImage else { return XCTFail(what, file: file, line: line) }
        let (width, height) = (CGFloat(picture.width), CGFloat(picture.height))
        let inside = 3 * screen.scale
        let red = [(inside, height / 2), (width - inside, height / 2), (width / 2, inside), (width / 2, height - inside)].map { x, y in
            var pixel = [UInt8](repeating: 0, count: 4)
            let context = CGContext(data: &pixel, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(),
                                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
            context?.draw(picture, in: CGRect(x: -x, y: y - height, width: width, height: height))
            return pixel[0] > 180 && pixel[1] < 110 && pixel[2] < 110
        }
        XCTAssertFalse(red.contains(true), "\(what): left, right, top, bottom \(red)", file: file, line: line)
    }

    /// The camera's modal window intercepts all taps. Stop must be in it.
    func testMicrophoneStopDuringCameraConsentDoesNotAnswerTheCamera() {
        continueAfterFailure = false
        let app = open("camera-over", ["-allowUSB", "NO", "-controlsFound", "YES"], mic: "on")
        let stop = app.buttons["mic.stop"], front = app.buttons["camera.front"]
        XCTAssertTrue(front.waitForExistence(timeout: 15))
        XCTAssertTrue(stop.waitForExistence(timeout: 8))
        XCTAssertTrue(stop.isHittable)
        XCTAssertFalse(says(app, "No sound is sent").exists)
        XCTAssertTrue(says(app, "Microphone sharing is separate").exists)
        assertLiveMicrophone(stop)
        capture("microphone-camera-question")
        stop.tap()
        XCTAssertTrue(stop.waitForNonExistence(timeout: 5))
        XCTAssertTrue(front.isHittable)
        XCTAssertFalse(app.buttons["camera.stop"].exists)
        front.tap()
        XCTAssertTrue(app.buttons["camera.stop"].waitForExistence(timeout: 10))
        XCTAssertFalse(stop.exists)
    }

    func testCameraStopLeavesTheMicrophoneAlone() {
        continueAfterFailure = false
        let app = open("camera-over-on", ["-allowUSB", "NO", "-controlsFound", "YES"], mic: "on")
        let mic = app.buttons["mic.stop"], camera = app.buttons["camera.stop"]
        XCTAssertTrue(mic.waitForExistence(timeout: 10))
        XCTAssertTrue(camera.waitForExistence(timeout: 10))
        XCTAssertTrue(mic.isHittable && camera.isHittable)
        XCTAssertFalse(mic.frame.intersects(camera.frame))
        assertLiveMicrophone(mic)
        capture("microphone-camera-both")
        capture("microphone-camera-both-stop", element: camera)
        camera.tap()
        XCTAssertTrue(camera.waitForNonExistence(timeout: 10))
        XCTAssertTrue(mic.isHittable)
        mic.tap()
        XCTAssertTrue(mic.waitForNonExistence(timeout: 5))
    }

    func testATapStartsTheCameraAndStopEndsIt() {
        let app = open("camera")
        let front = app.buttons["camera.front"]
        XCTAssertTrue(front.waitForExistence(timeout: 30))
        XCTAssertFalse(app.buttons["camera.stop"].exists)
        assertNoRedEdge("the question")
        capture("camera-asks")
        front.tap()
        let stop = app.buttons["camera.stop"]
        XCTAssertTrue(stop.waitForExistence(timeout: 30))
        XCTAssertTrue(says(app, "Camera on").waitForExistence(timeout: 5))
        assertNoRedEdge("the camera")
        rotate(.landscapeLeft)
        assertTurned(app, to: .landscapeLeft)
        XCTAssertTrue(stop.waitForExistence(timeout: 30))
        app.buttons["camera.flip"].tap()
        let back = NSPredicate(format: "value == %@", "Back camera")
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: back, object: app.buttons["camera.flip"])], timeout: 30), .completed)
        assertNoRedEdge("landscape camera")
        capture("camera-sideways")
        XCTAssertTrue(stop.isHittable)
        capture("camera-sideways-stop", element: stop)
        stop.tap()
        XCTAssertTrue(app.buttons["camera.askAgain"].waitForExistence(timeout: 30))
        XCTAssertFalse(stop.exists)
        assertNoRedEdge("after Stop")
        app.buttons["camera.askAgain"].tap()
        XCTAssertTrue(app.buttons["camera.back"].waitForExistence(timeout: 30))
    }

    /// However large the text is, nobody has to scroll to say no.
    func testTheAnswersStayInViewUnderTheLargestText() {
        rotate(.landscapeLeft)
        let app = open("camera-over-unknown", ["-appLanguage", "de", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
        XCTAssertTrue(app.buttons["camera.notNow"].waitForExistence(timeout: 30))
        assertTurned(app, to: .landscapeLeft)
        capture("camera-asks-in-the-largest-text")
        // Nor to read what they say it to.
        let title = app.staticTexts["camera.title"]
        XCTAssertTrue(title.label.contains("Kamera"), title.label)
        XCTAssertTrue(app.windows.firstMatch.frame.contains(title.frame))
        XCTAssertFalse(app.scrollViews.containing(.staticText, identifier: "camera.title").firstMatch.exists, "it scrolls")
        for answer in ["camera.front", "camera.back", "camera.notNow"] {
            XCTAssertTrue(app.buttons[answer].isHittable, answer)
            XCTAssertTrue(app.windows.firstMatch.frame.contains(app.buttons[answer].frame), answer)
        }
    }

    /// Another program joins: the camera runs on, and Stop stays there.
    func testAnotherProgramAsksWhileTheCameraIsOn() {
        for preview in ["camera-over-other", "camera-other"] {
            let app = open(preview)
            let allow = app.buttons["camera.allow"]
            XCTAssertTrue(allow.waitForExistence(timeout: 30))
            XCTAssertTrue(app.staticTexts["camera.title"].label.contains("Recorder"))
            assertNoRedEdge("over the question")
            capture("\(preview)-asks")
            // Behind the question the app looks for computers, and six seconds
            // after it opened that page changes. Just then XCTest calls no button
            // hittable, not even one that nothing covers.
            let stop = app.buttons["camera.stop"]
            XCTAssertTrue(looks(within: 5) { stop.isHittable })
            app.buttons["camera.notNow"].tap()
            XCTAssertTrue(allow.waitForNonExistence(timeout: 30))
            XCTAssertTrue(looks(within: 5) { stop.isHittable }, "the camera runs on")
            assertNoRedEdge("after the question")
            // It stays, and so no program sees the camera.
            XCTAssertTrue(says(app, "No program sees the camera").waitForExistence(timeout: 5))
            XCTAssertTrue(says(app, "Close “Recorder” on your PC").exists)
            XCTAssertFalse(says(app, "Camera on").exists)
            capture("\(preview)-stays")
            capture("\(preview)-stays-stop", element: stop)
            app.buttons["camera.stop"].tap()
            XCTAssertTrue(app.buttons["camera.askAgain"].waitForExistence(timeout: 30))
        }
    }

    func testAllowLetsTheOtherProgramSeeIt() {
        let app = open("camera-over-other")
        let allow = app.buttons["camera.allow"]
        XCTAssertTrue(allow.waitForExistence(timeout: 10))
        allow.tap()
        XCTAssertTrue(allow.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["camera.expand"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["camera.expand"].label.contains("Camera on"))
        XCTAssertFalse(says(app, "No program sees the camera").waitForExistence(timeout: 1))
    }

    func testNotNowLeavesTheScreenAsItWas() {
        let app = open("camera-over")
        let notNow = app.buttons["camera.notNow"]
        XCTAssertTrue(notNow.waitForExistence(timeout: 30))
        notNow.tap()
        XCTAssertTrue(notNow.waitForNonExistence(timeout: 30))
        XCTAssertTrue(app.controlsHandle.isHittable)
        XCTAssertFalse(app.buttons["camera.stop"].exists)
        // For a moment there is a way back to the question.
        app.buttons["camera.askAgain"].tap()
        app.buttons["camera.back"].tap()
        XCTAssertTrue(app.buttons["camera.stop"].waitForExistence(timeout: 30))
        XCTAssertTrue(app.buttons["camera.expand"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["camera.expand"].label.contains("Camera on"))
        assertNoRedEdge("over the screen")
        capture("camera-over-the-screen")
        // Check the dot and Stop independently, regardless of display size.
        capture("camera-compact-status", element: app.buttons["camera.expand"])
        capture("camera-compact-stop", element: app.buttons["camera.stop"])
    }

    func testCompactCameraRevealsPreviewAndKeepsStopAvailable() {
        let app = open("camera-over-on")
        let status = app.buttons["camera.expand"], stop = app.buttons["camera.stop"]
        let flip = app.buttons["camera.flip"], collapse = app.buttons["camera.collapse"]
        guard status.waitForExistence(timeout: 10) else { return XCTFail("Missing compact camera status") }
        XCTAssertTrue(stop.isHittable)
        XCTAssertGreaterThanOrEqual(stop.frame.height, 44)
        XCTAssertFalse(flip.exists)
        assertNoRedEdge("compact")
        status.tap()
        guard collapse.waitForExistence(timeout: 5) else { return XCTFail("Missing camera details") }
        XCTAssertTrue(flip.isHittable)
        XCTAssertTrue(stop.isHittable)
        collapse.tap()
        XCTAssertTrue(status.waitForExistence(timeout: 5))
        XCTAssertFalse(flip.exists)
        stop.tap()
        XCTAssertTrue(stop.waitForNonExistence(timeout: 5))
        XCTAssertFalse(status.exists)
    }

    /// The screen says so, and how to try again.
    func testACameraWithoutAPictureSaysSo() {
        for preview in ["camera-over-dark", "camera-dark"] {
            let app = open(preview, ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
            let front = app.buttons["camera.front"]
            XCTAssertTrue(front.waitForExistence(timeout: 30))
            front.tap()
            let notice = app.staticTexts["camera.notice"]
            XCTAssertTrue(notice.waitForExistence(timeout: 30))
            XCTAssertEqual(notice.label, "No picture came from the camera, so it is off.")
            let again = app.buttons.matching(identifier: "camera.askAgain")
            XCTAssertEqual(again.count, 1, preview)
            capture("\(preview)-no-picture")
            again.firstMatch.tap()
            XCTAssertTrue(front.waitForExistence(timeout: 30), preview)
        }
    }

    /// Stop and the question lie over a sheet and its keyboard, and what is
    /// beside them can still be used.
    func testNothingCoversStop() {
        let app = open("camera-over-on")
        let stop = app.buttons["camera.stop"]
        XCTAssertTrue(stop.waitForExistence(timeout: 30))
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        XCTAssertTrue(stop.isHittable)
        assertNoRedEdge("over the settings")
        XCTAssertTrue(app.swipeUp(toReveal: app.buttons["settings.help"]))
        app.buttons["settings.help"].tap()
        let comment = app.descendants(matching: .any)["help.comment"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 30))
        comment.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 30))
        comment.typeText("Hi")
        capture("camera-over-a-keyboard")
        XCTAssertLessThanOrEqual(stop.frame.maxY, app.keyboards.firstMatch.frame.minY)
        stop.tap()
        let again = app.buttons["camera.askAgain"]
        XCTAssertTrue(again.waitForExistence(timeout: 30))
        again.tap()
        let front = app.buttons["camera.front"]
        XCTAssertTrue(front.waitForExistence(timeout: 30))
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 30))
        capture("camera-asks-over-a-sheet")
        front.tap()
        XCTAssertTrue(stop.waitForExistence(timeout: 30))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 30), "typing goes on")
    }

    /// Settings turn the camera off for good, and on again only to ask.
    func testTheSwitchInSettings() {
        let app = open("camera-over-on")
        let stop = app.buttons["camera.stop"]
        XCTAssertTrue(stop.waitForExistence(timeout: 30))
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        let camera = app.switches["settings.camera"]
        XCTAssertTrue(app.swipeUp(toReveal: camera, above: stop))
        capture("camera-switch")
        // SwiftUI exposes the whole row as a switch. Press the thumb for
        // more than one frame, as in SettingsTests. The question covers
        // Settings once the switch is back on, so check that result itself.
        let question = app.buttons["camera.notNow"]
        func press(while value: String, until changed: () -> Bool) {
            for _ in 0..<3 {
                guard camera.exists, camera.value as? String == value else { return }
                camera.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).press(forDuration: 0.15)
                if changed() { return }
            }
        }
        XCTAssertEqual(camera.value as? String, "1")
        press(while: "1") { stop.waitForNonExistence(timeout: 5) }
        XCTAssertTrue(stop.waitForNonExistence(timeout: 30))
        XCTAssertEqual(camera.value as? String, "0")
        XCTAssertFalse(question.exists)
        press(while: "0") { question.waitForExistence(timeout: 5) }
        XCTAssertTrue(question.waitForExistence(timeout: 30))
        XCTAssertFalse(stop.exists)
    }

    /// Leaving the app turns the camera off, and coming back doesn't turn it on.
    func testLeavingTheAppTurnsItOff() {
        let app = open("camera")
        app.buttons["camera.front"].tap()
        XCTAssertTrue(app.buttons["camera.stop"].waitForExistence(timeout: 30))
        // The iPhone Duo's simulator doesn't follow the Home button.
        XCUIApplication(bundleIdentifier: "com.apple.Preferences").activate()
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10) || app.state == .runningBackgroundSuspended)
        app.activate()
        XCTAssertTrue(app.buttons["camera.askAgain"].waitForExistence(timeout: 30))
        XCTAssertFalse(app.buttons["camera.stop"].exists)
    }
}

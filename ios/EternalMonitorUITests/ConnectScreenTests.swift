import XCTest

final class ConnectScreenTests: UITestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    func testRecoveryCardsMatchTheEvidence() {
        for (mode, title, action) in [
            ("error-visible", "We found your PC, but it didn't answer", "connect.retry"),
            ("error-network", "Check the network first", "connect.recoveryQR"),
            ("error-wifi-off", "Your iPad is offline", "connect.retry"),
            ("error-no-picture", "Your PC answered, but no picture arrived", "connect.retry")
        ] {
            let app = XCUIApplication()
            app.launchEnvironment["EM_UI_PREVIEW"] = mode
            app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
            app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-checkForUpdates", "<false/>"]
            launchCleanly(app)
            let heading = app.staticTexts["connect.problemTitle"]
            XCTAssertTrue(heading.waitForExistence(timeout: 12))
            XCTAssertEqual(heading.label, title)
            XCTAssertTrue(app.buttons[action].isHittable)
            XCTAssertEqual(app.buttons["connect.qr"].exists, mode != "error-network")
            XCTAssertTrue(app.buttons["connect.button"].exists)
            XCTAssertTrue(app.buttons["connect.reportProblem"].exists)
            let shot = XCTAttachment(screenshot: app.screenshot())
            shot.name = mode
            shot.lifetime = .keepAlways
            add(shot)
            app.terminate()
        }
    }

    func testSavedAddressContainingAPortIsSplit() {
        let app = XCUIApplication()
        app.launchEnvironment["EM_UI_PREVIEW"] = "recent"
        app.launchArguments = ["-didSeeOnboarding", "YES", "-lastHost", "studio.local:9888", "-lastPort", "9876"]
        launchCleanly(app)
        let host = app.textFields["connect.host"]
        XCTAssertTrue(host.waitForExistence(timeout: 12))
        XCTAssertEqual(host.value as? String, "studio.local")
        XCTAssertEqual(app.textFields["connect.port"].value as? String, "9888")
        XCTAssertTrue(app.buttons["connect.button"].isEnabled)
    }

    func testCustomPortIsKeptUntilTheUserChooses() {
        let app = XCUIApplication()
        app.launchEnvironment["EM_UI_PREVIEW"] = "recent"
        app.launchArguments = ["-didSeeOnboarding", "YES", "-lastHost", "studio.local:9888", "-lastPort", "9955"]
        launchCleanly(app)
        let keep = app.buttons["Keep 9955"]
        XCTAssertTrue(keep.waitForExistence(timeout: 12))
        XCTAssertTrue(app.buttons["Use 9888"].exists)
        XCTAssertFalse(app.buttons["connect.button"].isEnabled)
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "port-choice"
        shot.lifetime = .keepAlways
        add(shot)
        keep.tap()
        XCTAssertEqual(app.textFields["connect.host"].value as? String, "studio.local")
        XCTAssertEqual(app.textFields["connect.port"].value as? String, "9955")
        XCTAssertTrue(app.buttons["connect.button"].isEnabled)
        XCTAssertFalse(keep.exists)
    }

    func testResumePausedCableFromTheConnectScreen() {
        let app = XCUIApplication()
        app.launchEnvironment["EM_UI_PREVIEW"] = "usb-paused"
        app.launchEnvironment["EM_USB_PORT"] = "0"
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "YES", "-checkForUpdates", "<false/>"]
        launchCleanly(app)
        let resume = app.buttons["connect.usb"]
        XCTAssertTrue(resume.waitForExistence(timeout: 12))
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "resume-usb"
        shot.lifetime = .keepAlways
        add(shot)
        resume.tap()
        let listening = NSPredicate(format: "label == %@", "Plug this iPad into your PC. Keep Apple Devices open on the PC.")
        expectation(for: listening, evaluatedWith: app.staticTexts["connect.usbStatus"])
        waitForExpectations(timeout: 5)
        XCTAssertFalse(resume.exists)
    }

    func testConnectControls() {
        let app = XCUIApplication()
        // No long session yet, a card that was never closed and no update
        // banner: the saved state can't hide the card for another reason.
        app.launchArguments = ["-didSeeOnboarding", "YES", "-lastHost", "127.0.0.1", "-lastPort", "9876",
                               "-feedbackLongSessions", "0", "-feedbackAskDone", "NO", "-starCardClosed", "NO",
                               "-checkForUpdates", "<false/>"]
        launchCleanly(app)

        XCTAssertTrue(app.textFields["connect.host"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.textFields["connect.port"].exists)
        for identifier in ["connect.button", "connect.scan", "connect.qr", "settings.button"] {
            XCTAssertTrue(app.buttons[identifier].exists, identifier)
        }
        XCTAssertEqual(app.textFields["connect.host"].value as? String, "127.0.0.1")
        XCTAssertTrue(app.buttons["connect.button"].isEnabled)
        XCTAssertFalse(app.buttons["connect.starCard"].exists, "no star card before a long session")
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "connect-screen"
        screenshot.lifetime = .keepAlways
        add(screenshot)
    }

    /// After a long session the star card sits under the PCs. The feedback
    /// ask comes instead while it is due, and Close hides the card. The
    /// update banner rule and a close lasting across launches are unit tests
    /// (FeedbackTests): a found update is saved and would follow every later
    /// UI test, and a relaunch right after Close can beat the saved setting.
    func testTheStarCardFollowsALongSessionAndCloses() {
        let app = XCUIApplication()
        let base = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-feedbackAskDone", "NO", "-starCardTapped", "NO"]
        app.launchArguments = base + ["-feedbackLongSessions", "3", "-starCardClosed", "NO"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["feedback.askSend"].waitForExistence(timeout: 10))
        let star = app.buttons["connect.starCard"]
        XCTAssertFalse(star.exists, "not next to the feedback ask")

        // Updates off, so an update another test saved can't show its banner
        // instead. A plist false, as UpdateChecker reads the setting as a Bool.
        let noUpdates = base + ["-checkForUpdates", "<false/>"]
        app.launchArguments = noUpdates + ["-feedbackLongSessions", "1", "-starCardClosed", "NO"]
        launchCleanly(app)
        XCTAssertTrue(star.waitForExistence(timeout: 10))
        XCTAssertEqual(star.label, "Enjoying EternalMonitor? A GitHub star helps others put a spare iPad to work")
        XCTAssertLessThan(app.buttons["connect.button"].frame.maxY, star.frame.minY, "under the connect controls")
        XCTAssertTrue(app.swipeUp(toReveal: star))
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "star-card"; shot.lifetime = .keepAlways; add(shot)
        // Close is at the card's trailing end. A busy runner can lose a tap,
        // so a card still there after 5 s gets one more.
        let close = star.coordinate(withNormalizedOffset: CGVector(dx: 1, dy: 0.5)).withOffset(CGVector(dx: -34, dy: 0))
        close.tap()
        if !gone(star, within: 5) { close.tap() }
        XCTAssertTrue(gone(star, within: 5), "Close did not hide the card")
    }

    /// A PC older than 0.3.4: a quiet card on the Connect screen, above the
    /// connect controls, that names the PC and closes. When it shows is a
    /// unit test (OldPCTests).
    func testAnOldPCsCardNamesThePCAndCloses() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-checkForUpdates", "<false/>"]
        // An empty address disables Connect regardless of the update notice.
        app.launchArguments += ["-lastHost", "studio.local", "-lastPort", "9876"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "old-pc"
        app.launchEnvironment["EM_USB_PORT"] = "0"
        launchCleanly(app)
        let card = app.descendants(matching: .any)["connect.oldPC"]
        XCTAssertTrue(card.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertTrue(card.label.contains("Your PC app is out of date"), card.label)
        XCTAssertTrue(card.label.contains("Update EternalMonitor on Studio PC for faster, steadier streaming."), card.label)
        XCTAssertTrue(card.label.contains("eternalmonitor.dev"), card.label)
        XCTAssertLessThan(card.frame.maxY, app.buttons["connect.button"].frame.minY, "above the connect controls")
        XCTAssertTrue(app.buttons["connect.button"].isEnabled, "connecting isn't blocked")
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "old-pc-card"; shot.lifetime = .keepAlways; add(shot)
        app.buttons["connect.oldPCClose"].tap()
        XCTAssertTrue(gone(card, within: 5), "one tap on Close hides the card")
    }

    private func gone(_ element: XCUIElement, within timeout: TimeInterval) -> Bool {
        let gone = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: element)
        return XCTWaiter().wait(for: [gone], timeout: timeout) == .completed
    }

    func testSettingsOpenAndDismiss() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-lastHost", "127.0.0.1", "-lastPort", "9876"]
        // Any free port for the USB listener: on a Mac running another
        // simulator's app, 9877 can be taken, and the card then says the
        // cable can't be used instead of asking for one.
        app.launchEnvironment["EM_USB_PORT"] = "0"
        launchCleanly(app)
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        settings.tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["settings.done"].exists)
        let allowUSB = app.switches["settings.allowUSB"]
        XCTAssertTrue(allowUSB.exists)
        // Start from USB on. The setting is saved, so a run that failed
        // between the two presses below left it off for every later run. A
        // launch argument can't set it: it would shadow the toggle.
        XCTAssertTrue(setSwitch(allowUSB, to: "1"), "\(allowUSB.value ?? "nil")")
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "settings"
        screenshot.lifetime = .keepAlways
        add(screenshot)
        XCTAssertTrue(setSwitch(allowUSB, to: "0"), "\(allowUSB.value ?? "nil")")
        app.buttons["settings.done"].tap()
        // The connect screen stays in the tree under the sheet, so wait for
        // the sheet itself to go before opening it again.
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: app.navigationBars["Settings"])
        waitForExpectations(timeout: 30)
        XCTAssertTrue(app.textFields["connect.host"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.staticTexts["connect.usbStatus"].label, "Off. Turn on to connect with a cable.")
        settings.tap()
        XCTAssertTrue(allowUSB.waitForExistence(timeout: 5))
        XCTAssertTrue(setSwitch(allowUSB, to: "1"), "\(allowUSB.value ?? "nil")")
        app.buttons["settings.done"].tap()
        let device = UIDevice.current.userInterfaceIdiom == .phone ? "iPhone" : "iPad"
        let listening = NSPredicate(format: "label == %@", "Plug this \(device) into your PC. Keep Apple Devices open on the PC.")
        expectation(for: listening, evaluatedWith: app.staticTexts["connect.usbStatus"])
        waitForExpectations(timeout: 5)
    }

    /// A flick or drag that starts on the Picture row scrolls Settings and
    /// leaves the choice alone; only choosing from its menu changes it.
    func testScrollingFromThePictureRowKeepsTheChoice() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-pictureFit", "fit"]
        launchCleanly(app)
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        let picture = app.buttons["settings.pictureFit"]
        for gesture in ["drag", "swipe"] {
            settings.tap()
            XCTAssertTrue(picture.waitForExistence(timeout: 5), gesture)
            XCTAssertEqual(picture.value as? String, "Fit", gesture)
            let top = picture.frame.minY
            // Start over the value, where the old segmented control's Fill sat.
            let start = picture.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5))
            if gesture == "drag" {
                start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -300)),
                            withVelocity: .slow, thenHoldForDuration: 0.3)
            } else {
                start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -300)),
                            withVelocity: .fast, thenHoldForDuration: 0)
            }
            XCTAssertTrue(!picture.exists || picture.frame.minY < top - 100, "the \(gesture) did not scroll Settings")
            XCTAssertFalse(app.buttons["Fill"].exists, "the \(gesture) opened the Picture menu")
            app.buttons["settings.done"].tap()
            XCTAssertTrue(settings.waitForExistence(timeout: 5))
            settings.tap()
            XCTAssertTrue(picture.waitForExistence(timeout: 5), gesture)
            XCTAssertEqual(picture.value as? String, "Fit", "a \(gesture) that started on the Picture row changed it")
            app.buttons["settings.done"].tap()
        }
        // The menu itself still works.
        settings.tap()
        XCTAssertTrue(picture.waitForExistence(timeout: 5))
        picture.tap()
        app.buttons["Fill"].tap()
        XCTAssertEqual(picture.value as? String, "Fill")
        picture.tap()
        app.buttons["Fit"].tap()
        XCTAssertEqual(picture.value as? String, "Fit")
        app.buttons["settings.done"].tap()
    }

    /// The pairing code typed into Address is caught at once, instead of
    /// being read as a numeric address that never answers.
    func testPairingCodeAsAddressIsExplainedAtOnce() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-lastHost", "390 756", "-lastPort", "9876"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["connect.button"].waitForExistence(timeout: 10))
        app.buttons["connect.button"].tap()
        let title = app.staticTexts["connect.problemTitle"]
        XCTAssertTrue(title.waitForExistence(timeout: 3), app.debugDescription)
        XCTAssertEqual(title.label, "That looks like the pairing code, not the PC's address")
        XCTAssertFalse(app.buttons["Cancel"].exists)
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "pairing-code-as-address"; shot.lifetime = .keepAlways; add(shot)
    }

    /// A search that fails for a reason other than Local Network access
    /// offers Search again, not Settings.
    func testAFailedSearchOffersSearchAgain() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "searchFailed"
        launchCleanly(app)
        let title = app.staticTexts["connect.scanProblemTitle"]
        XCTAssertTrue(title.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertEqual(title.label, "Couldn't search for PCs")
        XCTAssertTrue(app.buttons["Search again"].exists)
        XCTAssertFalse(app.buttons["Open Settings"].exists)
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "search-failed"; shot.lifetime = .keepAlways; add(shot)
        app.buttons["Search again"].tap()
        XCTAssertTrue(title.waitForExistence(timeout: 15))
    }

    /// Local Network off: the card says where the switch is, that the
    /// cable works without it, and offers Open Settings first and filled,
    /// Try again second and not.
    func testLocalNetworkOffSaysWhereToTurnItOn() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "error-local-network"
        launchCleanly(app)
        let title = app.staticTexts["connect.problemTitle"]
        XCTAssertTrue(title.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertEqual(title.label, "Local Network is turned off for EternalMonitor")
        let detail = app.staticTexts["connect.problemDetail"].label
        XCTAssertTrue(detail.contains("Settings > Privacy & Security > Local Network"), detail)
        XCTAssertTrue(detail.contains("A USB cable works without this setting."), detail)
        let settings = app.buttons["connect.openSettings"], retry = app.buttons["connect.retry"]
        XCTAssertTrue(settings.isHittable)
        XCTAssertTrue(retry.isHittable)
        XCTAssertLessThan(settings.frame.maxX, retry.frame.minX, "Open Settings comes first")
        let screenshot = app.screenshot()
        XCTAssertTrue(isFilled(settings, in: screenshot.image), "Open Settings is the primary action")
        XCTAssertFalse(isFilled(retry, in: screenshot.image), "Try again is secondary")
        let shot = XCTAttachment(screenshot: screenshot)
        shot.name = "local-network-off"; shot.lifetime = .keepAlways; add(shot)
    }

    /// Whether `button` is drawn filled with the accent: a point just inside
    /// its left end, clear of the label, is the accent's yellow.
    private func isFilled(_ button: XCUIElement, in image: UIImage) -> Bool {
        guard let cgImage = image.cgImage else { return false }
        let scale = CGFloat(cgImage.width) / image.size.width
        let point = CGPoint(x: button.frame.minX + 6, y: button.frame.midY)
        var pixel = [UInt8](repeating: 0, count: 4)
        let drawn = pixel.withUnsafeMutableBytes { bytes -> Bool in
            guard let context = CGContext(data: bytes.baseAddress, width: 1, height: 1, bitsPerComponent: 8,
                                          bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(),
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            // Shift the image so the sampled pixel lands on the context's
            // only pixel (Core Graphics counts rows from the bottom).
            context.draw(cgImage, in: CGRect(x: -(point.x * scale).rounded(.down),
                                             y: -(CGFloat(cgImage.height) - 1 - (point.y * scale).rounded(.down)),
                                             width: CGFloat(cgImage.width), height: CGFloat(cgImage.height)))
            return true
        }
        return drawn && pixel[0] > 180 && pixel[1] > 180 && pixel[2] < 150
    }

    /// Search blocked by Local Network: Open Settings, and Search again for
    /// after it is turned on.
    func testABlockedSearchOffersSettingsAndSearchAgain() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "searchBlocked"
        launchCleanly(app)
        let title = app.staticTexts["connect.scanProblemTitle"]
        XCTAssertTrue(title.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertEqual(title.label, "EternalMonitor can't look for PCs")
        let detail = app.staticTexts["connect.scanEmpty"].label
        XCTAssertTrue(detail.contains("Privacy & Security > Local Network"), detail)
        XCTAssertTrue(detail.contains("A USB cable works without this setting."), detail)
        XCTAssertTrue(app.buttons["Open Settings"].exists)
        XCTAssertTrue(app.buttons["Search again"].exists)
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "search-blocked"; shot.lifetime = .keepAlways; add(shot)
    }

    /// An address where nothing answers ends in plain words and a retry,
    /// not a transport trace.
    func testUnreachablePCSaysWhatToDo() {
        let app = XCUIApplication()
        // 192.0.2.1 is a documentation address: nothing ever answers.
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-lastHost", "192.0.2.1", "-lastPort", "9876"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["connect.button"].waitForExistence(timeout: 10))
        app.buttons["connect.button"].tap()
        let title = app.staticTexts["connect.problemTitle"]
        XCTAssertTrue(title.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertEqual(title.label, "Your PC didn't answer")
        let detail = app.staticTexts["connect.problemDetail"].label
        XCTAssertTrue(detail.contains("Ready for your iPad") && detail.contains("Firewall"), detail)
        XCTAssertFalse(detail.contains("HELLO") || detail.contains("datagram"), detail)
        XCTAssertTrue(app.buttons["connect.retry"].exists)
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "pc-did-not-answer"; shot.lifetime = .keepAlways; add(shot)
        app.buttons["connect.retry"].tap()
        XCTAssertTrue(app.buttons["Cancel"].waitForExistence(timeout: 5))
        app.buttons["Cancel"].tap()
    }

    func testDiagnosticsCanBeCopiedAndSharedWithoutAConnection() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        app.buttons["settings.button"].tap()
        let diagnostics = app.buttons["settings.diagnostics"]
        XCTAssertTrue(app.swipeUp(toReveal: diagnostics))
        diagnostics.tap()
        let copy = app.buttons["diagnostics.copy"]
        XCTAssertTrue(copy.waitForExistence(timeout: 5))
        // The upload status line grows when it loads. It sits below Copy, so
        // Copy stays where XCTest found it (CI run 40969661205 missed when the
        // line was above).
        copy.tap()
        XCTAssertTrue(app.buttons["Diagnostics copied"].waitForExistence(timeout: 5))
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "support-diagnostics"; shot.lifetime = .keepAlways; add(shot)
        app.buttons["diagnostics.export"].tap()
        let share = app.navigationBars["UIActivityContentView"]
        // On a cold simulator, Apple's remote share-sheet container can appear
        // before its contents finish loading. Still require the document and
        // export actions once the remote interface is ready. The waits are
        // long because a loaded simulator is slow, not because speed is
        // tested here: on a busy Mac the remote sheet took 78 s to draw.
        XCTAssertTrue(share.waitForExistence(timeout: 120), app.debugDescription)
        // The header names our file. Once the file's preview has loaded it
        // shows the title over "Text Document"; while it hasn't, and on a
        // loaded simulator it can stay that way, it shows the file name,
        // whose extension names the type.
        let title = "EternalMonitor-iPad-diagnostics"
        let header = share.otherElements.matching(NSPredicate(
            format: "label == %@ OR label == %@", title, "\(title).txt")).firstMatch
        XCTAssertTrue(header.waitForExistence(timeout: 30), app.debugDescription)
        if header.label == title {
            let documentType = share.otherElements.matching(NSPredicate(format: "label BEGINSWITH %@", "Text Document")).firstMatch
            XCTAssertTrue(documentType.waitForExistence(timeout: 30), app.debugDescription)
        }
        let save = app.cells["Save to Files"]
        XCTAssertTrue(save.waitForExistence(timeout: 30), app.debugDescription)
        XCTAssertTrue(save.isEnabled)
        // Verify our exported attachment and share actions. The Files provider
        // can remain uninitialized on a fresh simulator after its picker opens.
        app.buttons["header.closeButton"].tap()
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: share)
        waitForExpectations(timeout: 30)
        XCTAssertTrue(app.buttons["diagnostics.export"].isEnabled)
    }

    func testFrameRatePreference() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-targetFPS", "60", "-allowUSB", "NO"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        app.buttons["settings.button"].tap()
        let rate = app.buttons["settings.targetFPS"]
        XCTAssertTrue(rate.waitForExistence(timeout: 5))
        XCTAssertEqual(app.switches["settings.allowUSB"].value as? String, "0")
        XCTAssertEqual(rate.value as? String, "60 fps")
        rate.tap()
        app.buttons["120 fps"].tap()
        XCTAssertEqual(rate.value as? String, "120 fps")
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "settings-fps120"; shot.lifetime = .keepAlways; add(shot)
        app.terminate()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        app.buttons["settings.button"].tap()
        XCTAssertTrue(rate.waitForExistence(timeout: 5))
        XCTAssertEqual(rate.value as? String, "120 fps")
        rate.tap()
        app.buttons["60 fps"].tap()
        app.buttons["settings.done"].tap()
    }

    /// Whether `element`'s value becomes `value` within five seconds.
    private func switchValue(of element: XCUIElement, becomes value: String) -> Bool {
        let changed = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "value == %@", value), object: element)
        return XCTWaiter().wait(for: [changed], timeout: 5) == .completed
    }

    /// Presses `element` until its value is `value`, at most three times. On
    /// CI a tap on the settled sheet was lost: the switch kept its value for
    /// 5 s. As in AudioStreamTests, the press lasts more than one busy frame,
    /// and the value is read again before pressing again, so a late press
    /// is never undone. A switch that doesn't change still fails.
    private func setSwitch(_ element: XCUIElement, to value: String) -> Bool {
        // Read the value directly: a predicate wait polls about once a
        // second, so a short one may never look.
        for _ in 0..<3 where element.value as? String != value {
            expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: element)
            waitForExpectations(timeout: 5)
            // SwiftUI exposes the whole form row as a switch. Press its thumb.
            element.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).press(forDuration: 0.15)
            // The switch's value can update a moment after the press returns.
            if switchValue(of: element, becomes: value) { return true }
        }
        return element.value as? String == value
    }
}

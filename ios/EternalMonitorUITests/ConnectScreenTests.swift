import XCTest

final class ConnectScreenTests: UITestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    private let arguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-checkForUpdates", "<false/>",
                             "-feedbackLongSessions", "0"]

    private func launch(_ mode: String = "", _ more: [String] = [], cable: Bool = false, given: String? = nil, twin: Bool = false,
                        card: String? = nil) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = (cable ? arguments.map { $0 == "NO" ? "YES" : $0 } : arguments) + more
        app.launchEnvironment["EM_UI_PREVIEW"] = mode
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        app.launchEnvironment["EM_UI_CARD"] = card
        if let given {
            app.launchEnvironment["EM_UI_GIVEN_NAME"] = given
            app.launchEnvironment["EM_UI_PLATFORM"] = "macos"
            if twin { app.launchEnvironment["EM_UI_TWIN"] = "1" }
        }
        launchCleanly(app)
        return app
    }

    private func capture(_ name: String, _ app: XCUIApplication) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    /// The search finds nothing, so the screen with the other ways is up.
    /// Opens the address screen from there.
    private func openAddress(_ app: XCUIApplication) -> XCUIElement {
        let type = app.buttons["connect.type"]
        XCTAssertTrue(type.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertTrue(app.swipeUp(toReveal: type))
        type.tap()
        let host = app.textFields["connect.host"]
        XCTAssertTrue(host.waitForExistence(timeout: 5))
        return host
    }

    func testWakeAndTheWaitAreSeparateActions() {
        for (mode, wake, retry) in [("error-wake", true, true), ("error-waking", false, false),
                                    ("error-wake-timeout", false, true), ("error-wake-failed", false, true)] {
            let app = launch(mode, ["-playPCaudio", "NO"])
            XCTAssertTrue(app.staticTexts["connect.detail"].waitForExistence(timeout: 10), mode)
            XCTAssertEqual(app.buttons["connect.wake"].exists, wake, mode)
            XCTAssertEqual(app.buttons["connect.retry"].exists, retry, mode)
            if wake { XCTAssertTrue(app.buttons["connect.wake"].label.contains("STUDIO-PC")) }
            if !wake && retry { XCTAssertTrue(app.swipeUp(toReveal: app.buttons["connect.forgetPC"]), mode) }
        }
    }

    func testListedPrivatePCOffersPairingRecoveryBeforeWake() {
        let app = launch("error-visible-private", ["-playPCaudio", "NO"])
        let forget = app.buttons["connect.forgetPC"]
        XCTAssertTrue(forget.waitForExistence(timeout: 10))
        XCTAssertTrue(app.swipeUp(toReveal: forget))
        XCTAssertFalse(app.buttons["connect.wake"].exists)
    }

    func testConnectionStepsAreReadable() throws {
        for mode in ["error", "error-visible", "error-tablet", "error-wake"] {
            let app = launch(mode, ["-playPCaudio", "NO"])
            XCTAssertTrue(app.staticTexts["connect.detail"].waitForExistence(timeout: 10), mode)
            XCTAssertFalse(app.staticTexts["connect.detail"].label.isEmpty)
            if #available(iOS 17, *) {
                try app.performAccessibilityAudit(for: [.sufficientElementDescription, .textClipped])
            }
        }
    }

    func testTabletRefusalOffersInputWithoutOpeningSettings() {
        let app = launch("error-tablet", ["-playPCaudio", "NO", "-controlPC", "NO"])
        let consent = app.buttons["connect.enableInput"]
        XCTAssertTrue(consent.waitForExistence(timeout: 10))
        XCTAssertEqual(consent.label, "Turn on touch and connect")
        XCTAssertTrue(app.buttons["connect.retry"].exists)
        XCTAssertTrue(app.staticTexts["connect.detail"].label.contains("keep touch off"))
        XCTAssertTrue(app.swipeUp(toReveal: consent))
        capture("tablet-touch-choice", app)
        consent.tap()
        XCTAssertTrue(consent.waitForNonExistence(timeout: 5))
    }

    func testFirstAttemptOffersTheDownload() {
        let app = launch("error", ["-playPCaudio", "NO"])
        XCTAssertTrue(app.buttons["connect.download"].waitForExistence(timeout: 8), app.debugDescription)
        XCTAssertTrue(app.buttons["connect.type"].exists)
        XCTAssertFalse(app.buttons["connect.other"].exists)
    }

    func testTypedAddressOffersTheOneNearbyComputer() {
        let app = launch("error", ["-playPCaudio", "NO"], given: "Office")
        XCTAssertTrue(app.buttons["connect.other"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.buttons["connect.type"].exists)
        XCTAssertFalse(app.buttons["connect.download"].exists)
    }

    /// Whatever is in the way: a title, one main button that does what the
    /// text says, and help one tap away.
    func testEachProblemHasItsOneAction() {
        for (mode, action) in [
            ("error-visible", "connect.retry"), ("error-no-picture", "connect.retry"),
            ("error-picture-lost", "connect.retry"),
            ("error-picture-decode", "connect.retry"),
            ("error-network", "connect.openSettings"), ("error-wifi-off", "connect.openSettings"),
            ("searchBlocked", "connect.openSettings"),
            ("error-pairing-code", "connect.type"), ("error-router", "connect.type"), ("mismatch", "connect.updateApp"),
            ("silent-old", "connect.retry"), ("stopped-on-pc", "connect.retry"), ("error-no-picture-again", "connect.retry"),
            ("went-to-sleep", "connect.retry"), ("silent", nil), ("not-streaming", nil),
        ] as [(String, String?)] {
            let app = launch(mode)
            XCTAssertTrue(app.staticTexts["connect.detail"].waitForExistence(timeout: 12), mode)
            for id in ["connect.retry", "connect.openSettings", "connect.type", "connect.updateApp"] {
                XCTAssertEqual(app.buttons[id].exists, id == action, "\(mode): \(id)")
            }
            if let action { XCTAssertTrue(app.buttons[action].isHittable, mode) }
            XCTAssertTrue(app.buttons["connect.useCable"].isHittable, mode)
            XCTAssertTrue(app.buttons["connect.help"].isHittable, mode)
            capture(mode, app)
        }
    }

    /// One PC is one large button; several are one each. "It isn't here"
    /// opens the other ways, and Back returns.
    func testThePCsAreTheButtons() {
        var app = launch("found")
        let pc = app.buttons["connect.pc"]
        XCTAssertTrue(pc.waitForExistence(timeout: 12))
        XCTAssertTrue(pc.label.contains("STUDIO-PC"), pc.label)
        XCTAssertGreaterThan(pc.frame.height, 200)
        XCTAssertFalse(app.textFields["connect.host"].exists, "typing is the last option")
        capture("one-pc", app)
        app.buttons["connect.notHere"].tap()
        XCTAssertTrue(app.buttons["connect.type"].waitForExistence(timeout: 5))
        app.buttons["connect.back"].tap()
        XCTAssertTrue(pc.waitForExistence(timeout: 5))
        app = launch("two")
        XCTAssertTrue(app.buttons["connect.pc"].firstMatch.waitForExistence(timeout: 12))
        XCTAssertEqual(app.buttons.matching(identifier: "connect.pc").count, 2)
    }

    /// Every screen about a computer says which one, by the name its owner
    /// gave it and by what it is.
    func testEachScreenSaysWhichComputer() {
        var app = launch("names")
        let pcs = app.buttons.matching(identifier: "connect.pc")
        XCTAssertTrue(pcs.firstMatch.waitForExistence(timeout: 12))
        XCTAssertEqual(pcs.allElementsBoundByIndex.map(\.label).sorted(), ["Main PC. Windows PC", "Sam's MacBook Pro. Mac"])
        app = launch("names-alike")
        XCTAssertTrue(pcs.firstMatch.waitForExistence(timeout: 12))
        XCTAssertEqual(pcs.allElementsBoundByIndex.map(\.label).sorted(),
                       ["Sam's PC. Windows PC, DESKTOP-7Q2, used today", "Sam's PC. Windows PC, DESKTOP-K41, new here"])
        for (mode, title) in [("returning", nil), ("connecting", "Connecting to Main Mac"), ("checking", "Lost Main Mac. Checking why"),
                              ("silent", "Main Mac isn't answering"), ("stopped-on-pc", "It was stopped on Main Mac"),
                              ("pairing", "Type the code shown on Main Mac")] as [(String, String?)] {
            app = launch(mode, given: "Main Mac")
            XCTAssertTrue(app.staticTexts[title ?? "Main Mac"].waitForExistence(timeout: 12), mode)
            XCTAssertTrue(app.staticTexts["Mac"].exists, mode)
        }
        app = launch("stopped-on-pc", given: "Main Mac")
        let other = app.buttons["connect.other"]
        XCTAssertTrue(other.waitForExistence(timeout: 12), "the other computer is there to use")
        XCTAssertEqual(other.label, "Connect to Sam's MacBook Pro")
    }

    /// With two computers of one name and kind, the network name says which
    /// one a screen is about, wherever it names one.
    func testTwoOfOneNameAreToldApartEverywhere() {
        for mode in ["returning", "connecting", "checking", "silent", "stopped-on-pc", "pairing", "reconnecting"] {
            let app = launch(mode, given: "Sam's Mac", twin: true)
            XCTAssertTrue(app.staticTexts["Mac, STUDIO-PC"].waitForExistence(timeout: 12), mode)
            guard mode == "stopped-on-pc" else { continue }
            let other = app.buttons["connect.other"]
            XCTAssertTrue(other.waitForExistence(timeout: 12))
            capture("twin-\(mode)", app)
            XCTAssertEqual(other.label, "Connect to Sam's Mac (DESKTOP-K41)")
        }
    }

    func testCableBreakShowsOnlyTheWaitAndStopOverThePicture() {
        let app = launch("reconnecting-picture", given: "Main Mac")
        XCTAssertTrue(app.staticTexts["display.reconnecting"].waitForExistence(timeout: 12))
        XCTAssertFalse(app.controlsHandle.exists)
        XCTAssertFalse(app.buttons["display.useAnother"].exists)
        let stop = app.buttons["display.stop"]
        XCTAssertTrue(stop.wait(for: \.isHittable, toEqual: true, timeout: 5))
        stop.tap()
        XCTAssertTrue(app.buttons["connect.pc"].waitForExistence(timeout: 12))
    }

    /// While a picture is held, the way to another computer is one tap away.
    func testReconnectingLetsAnotherComputerBeUsed() {
        let app = launch("reconnecting", given: "Main Mac")
        XCTAssertTrue(app.staticTexts["Reconnecting to Main Mac"].waitForExistence(timeout: 12))
        capture("which-reconnecting", app)
        useAnother(app)
    }

    /// One tap is enough once the card takes touches.
    private func useAnother(_ app: XCUIApplication) {
        let pc = app.buttons["connect.pc"], button = app.buttons["display.useAnother"]
        XCTAssertTrue(button.waitForExistence(timeout: 12))
        Thread.sleep(forTimeInterval: 1)
        button.tap()
        XCTAssertTrue(pc.waitForExistence(timeout: 12))
    }

    /// The card can come up under a finger or a Pencil that is drawing.
    func testAStrokeNeverUsesAnotherComputer() {
        // The other computer is there, so its button leads to the list.
        var app = launch("reconnecting", given: "Main Mac")
        let button = app.buttons["display.useAnother"], card = app.staticTexts["display.reconnecting"]
        XCTAssertTrue(button.waitForExistence(timeout: 12))
        let spot = button.frame
        // One that was already going when it came, and ends on the button once
        // that takes taps.
        app = launch("reconnecting-touched", given: "Main Mac")
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 12))
        XCTAssertFalse(card.exists)
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: spot.midX, dy: spot.midY)).press(forDuration: 2)
        XCTAssertTrue(card.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["connect.pc"].waitForExistence(timeout: 2), "the stroke pressed the button")
        useAnother(app)
        // And one that begins while the card has just come.
        app = launch("reconnecting", given: "Main Mac", card: "untouchable")
        XCTAssertTrue(button.waitForExistence(timeout: 12))
        for _ in 0..<2 { button.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap() }
        XCTAssertFalse(app.buttons["connect.pc"].waitForExistence(timeout: 2))
        XCTAssertTrue(card.exists)
    }

    /// A PC used before is offered though the search doesn't list it.
    func testAPCUsedBeforeIsOffered() {
        let app = launch("saved")
        let pc = app.buttons["connect.pc"]
        XCTAssertTrue(pc.waitForExistence(timeout: 12), app.debugDescription)
        XCTAssertTrue(pc.label.contains("STUDIO-PC"), pc.label)
    }

    func testSavedAddressContainingAPortIsSplit() {
        let app = launch("address", ["-lastHost", "studio.local:9888", "-lastPort", "9876"])
        let host = app.textFields["connect.host"]
        XCTAssertTrue(host.waitForExistence(timeout: 12))
        XCTAssertEqual(host.value as? String, "studio.local")
        XCTAssertEqual(app.textFields["connect.port"].value as? String, "9888")
        XCTAssertTrue(app.buttons["connect.button"].isEnabled)
    }

    /// The address used last is where typing starts, and never comes over
    /// what somebody typed or took away.
    func testATypedAddressIsNotReplaced() {
        let app = launch("none", ["-lastHost", "192.168.1.77", "-lastPort", "9922"])
        let port = app.textFields["connect.port"]
        XCTAssertEqual(openAddress(app).value as? String, "192.168.1.77")
        XCTAssertEqual(port.value as? String, "9922")
        func delete(_ count: Int, of field: XCUIElement) {
            field.coordinate(withNormalizedOffset: CGVector(dx: 0.85, dy: 0.5)).tap()
            field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: count))
        }
        // On an iPad the first tap can put only the keyboard away.
        func goBack() {
            for _ in 0..<3 where !app.buttons["connect.type"].waitForExistence(timeout: 1) { app.buttons["connect.addressBack"].tap() }
        }
        delete(2, of: app.textFields["connect.host"])
        delete(1, of: port)
        goBack()
        XCTAssertEqual(openAddress(app).value as? String, "192.168.1.")
        XCTAssertEqual(port.value as? String, "992")
        delete(10, of: app.textFields["connect.host"])
        goBack()
        // Empty, it reads as its example.
        XCTAssertFalse((openAddress(app).value as? String ?? "").contains("77"))
        XCTAssertFalse(app.buttons["connect.button"].isEnabled)
        XCTAssertEqual(port.value as? String, "992")
    }

    func testCustomPortIsKeptUntilTheUserChooses() {
        let app = launch("address", ["-lastHost", "studio.local:9888", "-lastPort", "9955"])
        let keep = app.buttons["Keep 9955"]
        XCTAssertTrue(keep.waitForExistence(timeout: 12))
        XCTAssertTrue(app.buttons["Use 9888"].exists)
        XCTAssertFalse(app.buttons["connect.button"].isEnabled)
        capture("port-choice", app)
        keep.tap()
        XCTAssertEqual(app.textFields["connect.host"].value as? String, "studio.local")
        XCTAssertEqual(app.textFields["connect.port"].value as? String, "9955")
        XCTAssertTrue(app.buttons["connect.button"].isEnabled)
        XCTAssertFalse(keep.exists)
    }

    func testNothingFoundOffersTheOtherWays() {
        let app = launch("none", cable: true)
        for id in ["connect.useCable", "connect.qr", "connect.type"] {
            XCTAssertTrue(app.buttons[id].waitForExistence(timeout: 12), id)
        }
        XCTAssertTrue(app.buttons["settings.button"].isHittable)
        XCTAssertFalse(app.buttons["star.yes"].exists, "no question about a star by itself")
        capture("no-pc", app)
        app.buttons["connect.useCable"].tap()
        XCTAssertTrue(app.staticTexts["connect.usbStatus"].waitForExistence(timeout: 5))
        app.buttons["connect.cableBack"].tap()
        XCTAssertTrue(app.buttons["connect.type"].waitForExistence(timeout: 5))
    }

    /// Get help asks one question, and shows the report before it goes, with
    /// the PC's name and address out of it unless they are wanted.
    func testHelpShowsTheReportBeforeItGoes() {
        let app = launch("silent")
        XCTAssertTrue(app.buttons["connect.help"].waitForExistence(timeout: 12))
        app.buttons["connect.help"].tap()
        let goal = app.buttons["help.goal.mirror"]
        XCTAssertTrue(goal.waitForExistence(timeout: 5))
        goal.tap()
        XCTAssertTrue(goal.isSelected)
        let leaveOut = app.switches["help.leaveOut"]
        XCTAssertEqual(leaveOut.value as? String, "1", "names stay out unless they are wanted")
        app.buttons["help.details"].tap()
        let report = app.textViews["help.report"]
        XCTAssertTrue(report.waitForExistence(timeout: 5))
        let whole = expectation(for: NSPredicate(format: "value CONTAINS 'support report'"), evaluatedWith: report)
        XCTAssertEqual(XCTWaiter().wait(for: [whole], timeout: 15), .completed, report.value as? String ?? "")
        XCTAssertTrue((report.value as? String ?? "").contains("Trying to: Mirror my computer"))
        capture("help", app)
        app.buttons["help.cancel"].tap()
        XCTAssertTrue(app.buttons["connect.help"].waitForExistence(timeout: 5))
    }

    /// The PC comes back while someone writes to us: what they typed stays.
    func testHelpStaysWhenThePCComesBack() {
        let app = launch("help-back", ["-uiTestProbe", "YES"])
        let comment = app.descendants(matching: .any)["help.comment"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 12), app.debugDescription)
        comment.tap()
        comment.typeText("It went dark")
        // It is back 8 seconds after the launch.
        Thread.sleep(forTimeInterval: 9)
        XCTAssertEqual(comment.value as? String, "It went dark")
        // The picture is under it now, and doesn't take the keys.
        comment.typeText(" again")
        XCTAssertEqual(comment.value as? String, "It went dark again")
        XCTAssertEqual(app.inputs, 0)
        capture("help-pc-back", app)
        app.buttons["help.cancel"].tap()
        XCTAssertFalse(comment.waitForExistence(timeout: 2))
        XCTAssertFalse(app.buttons["connect.help"].exists, "the picture is up")
        XCTAssertFalse(app.buttons["connect.retry"].exists, "the picture is up")
    }

    /// So does Send feedback.
    func testSendFeedbackStaysWhenThePCComesBack() {
        let app = launch("feedback-back")
        let message = app.descendants(matching: .any)["feedback.message"].firstMatch
        XCTAssertTrue(message.waitForExistence(timeout: 12), app.debugDescription)
        // The PC is back 8 seconds after the launch.
        let gear = app.buttons["settings.button"]
        XCTAssertTrue(gear.waitForNonExistence(timeout: 20))
        Thread.sleep(forTimeInterval: 1)
        XCTAssertTrue(message.exists)
        app.buttons["feedback.done"].tap()
        XCTAssertTrue(app.controlsHandle.waitForExistence(timeout: 5))
    }

    /// A cable that is in and paused is one tap away on every first screen.
    func testAPausedCableIsOneTapAway() {
        for mode in ["looking-cable", "found-cable", "none-cable"] {
            let app = launch(mode, cable: true)
            let cable = app.buttons["connect.useCable"]
            XCTAssertTrue(cable.waitForExistence(timeout: 12), mode)
            XCTAssertTrue(cable.isHittable, mode)
            XCTAssertEqual(app.buttons.matching(identifier: "connect.useCable").count, 1, mode)
            capture(mode, app)
        }
    }

    /// The question about a star comes after a stream that was ended here,
    /// over the page, which stays usable. A tap thanks and fills the star in
    /// Settings; "Not now" takes it away. On which days it comes are unit
    /// tests (StarAskTests).
    func testTheStarIsAskedForOverAPageThatGoesOn() {
        // A single full-size PC card leaves no space below the last button
        // on a 390-point iPhone. Two computers use the shorter list rows.
        let mode = UIDevice.current.userInterfaceIdiom == .phone ? "two" : "found"
        var app = launchWithStar(mode: mode)
        let words = app.staticTexts["star.words"]
        // A small iPhone's page needs all the room: there it waits for another time.
        if app.frame.height < 700 {
            XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 15))
            XCTAssertFalse(words.waitForExistence(timeout: 8), "the question lies on the page")
            return
        }
        XCTAssertTrue(words.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertEqual(words.label, "Enjoying EternalMonitor?, It's free and open source. A GitHub star goes a long way")
        XCTAssertTrue(app.buttons["settings.button"].isHittable, "the page isn't held up")
        let card = app.otherElements["star.question"].frame, screen = app.frame
        XCTAssertGreaterThan(card.midY, screen.midY)
        XCTAssertLessThanOrEqual(card.maxY, screen.maxY)
        liesOnNoButton(app)
        Thread.sleep(forTimeInterval: 0.6)  // It has faded in.
        capture("star-question", app)
        app.buttons["star.notNow"].tap()
        XCTAssertTrue(gone(words, within: 5), "Not now did not take it away")

        // Something else opens: it goes by itself.
        app = launchWithStar(mode: mode)
        XCTAssertTrue(app.staticTexts["star.words"].waitForExistence(timeout: 15))
        app.buttons["settings.button"].tap()
        let row = app.buttons["settings.githubStar"].exists ? app.buttons["settings.githubStar"] : app.links["settings.githubStar"]
        XCTAssertTrue(app.swipeUp(toReveal: row))
        capture("star-settings", app)
        app.buttons["settings.done"].tap()
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["star.words"].exists)

        app = launchWithStar(mode: mode)
        XCTAssertTrue(app.buttons["star.yes"].waitForExistence(timeout: 15))
        app.buttons["star.yes"].tap()
        XCTAssertTrue(XCUIApplication(bundleIdentifier: "com.apple.mobilesafari").wait(for: .runningForeground, timeout: 15))
        app.activate()
        XCTAssertTrue(gone(app.otherElements["star.question"], within: 10), "the thanks leave by themselves")
        app.buttons["settings.button"].tap()
        XCTAssertTrue(app.swipeUp(toReveal: row))
        capture("star-settings-filled", app)
    }

    /// In the longest words, the largest text and another language: where the
    /// page needs the room, the question waits for another time.
    func testTheStarNeverLiesOnTheLargestPage() {
        for language in ["en", "de"] {
            let app = launchWithStar(["-appLanguage", language, "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
            XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 15))
            if app.staticTexts["star.words"].waitForExistence(timeout: 6) {
                XCTAssertTrue(app.buttons["star.yes"].isHittable && app.buttons["star.notNow"].isHittable)
                liesOnNoButton(app)
            }
            Thread.sleep(forTimeInterval: 0.6)  // It has faded in.
            capture("star-question-\(language)-largest", app)
        }
    }

    private func liesOnNoButton(_ app: XCUIApplication) {
        let card = app.otherElements["star.question"].frame
        for button in app.buttons.allElementsBoundByIndex where !button.identifier.hasPrefix("star.") {
            XCTAssertFalse(button.frame.intersects(card), "\(button.identifier) \(button.label) is under the question")
        }
    }

    private func launchWithStar(_ arguments: [String] = [], mode: String = "found") -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-checkForUpdates", "<false/>"] + arguments
        app.launchEnvironment["EM_UI_PREVIEW"] = mode
        app.launchEnvironment["EM_UI_STAR"] = "1"
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        return app
    }

    /// A PC older than 0.3.4: a quiet card on the Connect screen that names the PC and closes. When it shows is a
    /// unit test (OldPCTests).
    func testAnOldPCsCardNamesThePCAndCloses() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-checkForUpdates", "<false/>"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "old-pc"
        // No PC saved by an earlier test, which would be offered instead.
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        let card = app.descendants(matching: .any)["connect.oldPC"]
        XCTAssertTrue(card.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertTrue(card.label.contains("EternalMonitor on your computer is out of date"), card.label)
        XCTAssertTrue(card.label.contains("Update EternalMonitor on Studio PC for faster, steadier streaming."), card.label)
        XCTAssertTrue(card.label.contains("eternalmonitor.dev"), card.label)
        XCTAssertTrue(app.buttons["connect.type"].exists, "connecting isn't blocked")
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
        app.launchArguments = ["-didSeeOnboarding", "YES"]
        // No PC from an earlier test or on this network, so the cable is offered.
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        app.launchEnvironment["EM_UI_PREVIEW"] = "none"
        launchCleanly(app)
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        settings.tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["settings.done"].exists)
        let allowUSB = app.switches["settings.allowUSB"]
        XCTAssertTrue(app.openAdvanced(toReveal: allowUSB))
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
        settings.tap()
        XCTAssertTrue(app.openAdvanced(toReveal: allowUSB))
        XCTAssertEqual(allowUSB.value as? String, "0", "the setting is kept")
        app.buttons["settings.done"].tap()
        // Asking for the cable turns it on again.
        let useCable = app.buttons["connect.useCable"]
        XCTAssertTrue(useCable.waitForExistence(timeout: 20))
        useCable.tap()
        let listening = NSPredicate(format: "label CONTAINS %@", "Plug in the cable")
        expectation(for: listening, evaluatedWith: app.staticTexts["connect.usbStatus"])
        waitForExpectations(timeout: 5)
        app.buttons["connect.cableBack"].tap()
        XCTAssertTrue(settings.waitForExistence(timeout: 5))
        settings.tap()
        XCTAssertTrue(app.openAdvanced(toReveal: allowUSB))
        XCTAssertEqual(allowUSB.value as? String, "1")
        app.buttons["settings.done"].tap()
    }

    /// A flick or drag that starts on a row with a menu scrolls Settings and
    /// leaves the choice alone; only choosing from its menu changes it.
    func testScrollingFromARowWithAMenuKeepsTheChoice() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-settingsOnPC", "NO"]
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app)
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        let rate = app.buttons["settings.targetFPS"]
        for gesture in ["drag", "swipe"] {
            settings.tap()
            XCTAssertTrue(app.openAdvanced(), gesture)
            XCTAssertEqual(rate.value as? String, "Automatic", gesture)
            let top = rate.frame.minY
            // Start over the value, towards the side with more room: opening
            // Advanced moved it to the top, but not on an iPhone.
            let way: CGFloat = top < app.frame.height / 2 ? 300 : -300
            let start = rate.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5))
            if gesture == "drag" {
                start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: way)),
                            withVelocity: .slow, thenHoldForDuration: 0.3)
            } else {
                start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: way)),
                            withVelocity: .fast, thenHoldForDuration: 0)
            }
            XCTAssertTrue(!rate.exists || abs(rate.frame.minY - top) > 100, "the \(gesture) did not scroll Settings")
            XCTAssertFalse(app.buttons["30 fps"].exists, "the \(gesture) opened the menu")
            app.buttons["settings.done"].tap()
            XCTAssertTrue(settings.waitForExistence(timeout: 5))
        }
        settings.tap()
        XCTAssertTrue(app.openAdvanced())
        XCTAssertEqual(rate.value as? String, "Automatic", "a gesture that started on the row changed it")
        // The menu itself still works.
        rate.tap()
        XCTAssertTrue(app.chooseMenuItem("30 fps"))
        let chosen = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "30 fps"), object: rate)
        XCTAssertEqual(XCTWaiter().wait(for: [chosen], timeout: 5), .completed)
        app.buttons["settings.done"].tap()
    }

    /// The pairing code typed as the address is caught at once, instead of
    /// being read as a numeric address that never answers.
    func testPairingCodeAsAddressIsExplainedAtOnce() {
        let app = launch("none", ["-lastHost", "390 756", "-lastPort", "9876"])
        _ = openAddress(app)
        app.buttons["connect.button"].tap()
        XCTAssertTrue(app.buttons["connect.help"].waitForExistence(timeout: 3), app.debugDescription)
        XCTAssertFalse(app.buttons["connect.cancel"].exists)
        // Back to the address, still there to correct.
        app.buttons["connect.type"].tap()
        XCTAssertEqual(app.textFields["connect.host"].value as? String, "390756")
    }

    /// A search that fails for a reason other than Local Network access
    /// still offers the other ways, not Settings.
    func testAFailedSearchOffersTheOtherWays() {
        let app = launch("searchFailed")
        XCTAssertTrue(app.buttons["connect.type"].waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertFalse(app.buttons["connect.openSettings"].exists)
    }

    /// An address where nothing answers: the steps say how far it got,
    /// Cancel works during them, and then there is one thing to do.
    func testTheUnreachableCardShowsTheAddress() {
        for mode in ["error-path", "error-unreachable"] {
            let app = launch(mode)
            let address = app.staticTexts["connect.kind"]
            XCTAssertTrue(address.waitForExistence(timeout: 10), mode)
            XCTAssertEqual(address.label, "192.0.2.20")
            XCTAssertTrue(app.buttons["connect.help"].exists)
        }
    }

    func testUnreachablePCSaysWhatToDo() {
        // 192.0.2.1 is a documentation address: nothing ever answers.
        let app = launch("none", ["-lastHost", "192.0.2.1", "-lastPort", "9876"])
        _ = openAddress(app)
        let connect = app.buttons["connect.button"], cancel = app.buttons["connect.cancel"]
        connect.tap()
        XCTAssertTrue(cancel.waitForExistence(timeout: 5))
        XCTAssertTrue(app.descendants(matching: .any)["connect.step.0"].exists)
        XCTAssertEqual(app.descendants(matching: .any)["connect.step.0"].value as? String, "In progress")
        cancel.tap()
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["connect.help"].exists, "Cancel isn't a problem")

        _ = openAddress(app)
        connect.tap()
        XCTAssertTrue(app.buttons["connect.help"].waitForExistence(timeout: 25), app.debugDescription)
        // Which one depends on the network this runs on.
        XCTAssertTrue(app.buttons["connect.type"].exists || app.buttons["connect.openSettings"].exists)
        capture("pc-did-not-answer", app)
        app.buttons["connect.back"].tap()
        XCTAssertEqual(openAddress(app).value as? String, "192.0.2.1")
    }

    func testDiagnosticsCanBeCopiedAndSharedWithoutAConnection() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        app.buttons["settings.button"].tap()
        let diagnostics = app.buttons["settings.diagnostics"]
        XCTAssertTrue(app.openAdvanced(toReveal: diagnostics))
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
        let title = "EternalMonitor-\(device)-diagnostics"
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
        // iOS 17 has only its label for it.
        app.buttons.matching(NSPredicate(format: "identifier == 'header.closeButton' OR label == 'Close'")).firstMatch.tap()
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: share)
        waitForExpectations(timeout: 30)
        XCTAssertTrue(app.buttons["diagnostics.export"].isEnabled)
    }

    func testFrameRatePreference() {
        let app = XCUIApplication()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-targetFPS", "60", "-allowUSB", "NO", "-settingsOnPC", "NO"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        app.buttons["settings.button"].tap()
        let rate = app.buttons["settings.targetFPS"]
        XCTAssertTrue(app.openAdvanced(toReveal: rate))
        XCTAssertEqual(app.switches["settings.allowUSB"].value as? String, "0")
        XCTAssertEqual(rate.value as? String, "60 fps")
        rate.tap()
        app.buttons["120 fps"].tap()
        XCTAssertEqual(rate.value as? String, "120 fps")
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "settings-fps120"; shot.lifetime = .keepAlways; add(shot)
        app.terminate()
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", "NO", "-settingsOnPC", "NO"]
        launchCleanly(app)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        app.buttons["settings.button"].tap()
        XCTAssertTrue(app.openAdvanced(toReveal: rate))
        XCTAssertEqual(rate.value as? String, "120 fps")
        rate.tap()
        app.buttons["Automatic"].tap()
        XCTAssertEqual(rate.value as? String, "Automatic")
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

import XCTest

/// The first launch and the in-app language choice.
final class WelcomeTests: UITestCase {
    /// The language follows the device (English on CI's simulator), and
    /// the USB listener stays off. Launch arguments are never saved, so they
    /// don't make an install look used.
    private let arguments = ["-appLanguage", "", "-allowUSB", "NO"]

    /// A fresh install with no preferences and no paired computers.
    private func launchFresh(_ app: XCUIApplication, stayAtHello: Bool = false) {
        app.launchArguments = arguments
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app, withoutPairings: true)
        app.launchEnvironment["EM_FRESH_INSTALL"] = nil
        let proceed = app.buttons["welcome.continue"]
        XCTAssertTrue(proceed.waitForExistence(timeout: 15), app.debugDescription)
        if !stayAtHello { proceed.tap() }
    }

    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    private func capture(_ name: String, _ app: XCUIApplication) {
        // After a turn, XCTest can crop the app to its old portrait bounds.
        let screen = XCUIDevice.shared.orientation.isLandscape ? XCUIScreen.main.screenshot() : app.screenshot()
        let shot = XCTAttachment(screenshot: screen)
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    /// The handwriting can change on its own. The interface changes only
    /// through the picker. Get started opens the previews without searching.
    func testHelloKeepsTheChosenLanguageAndOnlyAppearsOnce() {
        let app = XCUIApplication()
        launchFresh(app, stayAtHello: true)
        let language = app.buttons["welcome.language"]
        let proceed = app.buttons["welcome.continue"]
        let hello = app.descendants(matching: .any)["welcome.hello"].firstMatch
        XCTAssertTrue(proceed.isHittable)
        XCTAssertTrue(language.isHittable)
        XCTAssertEqual(hello.label, "Hello")
        XCTAssertEqual(proceed.label, "Get started")
        XCTAssertFalse(app.buttons["welcome.find"].exists)
        XCTAssertFalse(app.descendants(matching: .any)["connect.progress"].exists)
        capture("hello", app)
        language.tap()
        XCTAssertTrue(app.chooseMenuItem("العربية"))
        XCTAssertTrue(proceed.wait(for: \.label, toEqual: "ابدأ", timeout: 5))
        XCTAssertEqual(hello.label, "مرحبًا")
        capture("hello-rtl", app)
        proceed.tap()
        let find = app.buttons["welcome.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 5))
        XCTAssertNotEqual(find.label, "Find my computer")
        XCTAssertFalse(app.descendants(matching: .any)["connect.progress"].exists)
        XCTAssertFalse(proceed.exists)
        launchCleanly(app, useSavedLanguage: true)
        XCTAssertTrue(find.waitForExistence(timeout: 15))
        XCTAssertFalse(proceed.exists)
        XCTAssertEqual(language.value as? String, "العربية")
        XCTAssertNotEqual(find.label, "Find my computer")
    }

    func testGetStartedStaysInReachOnItsSide() throws {
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .phone, "Only a phone has the short layout")
        let app = XCUIApplication()
        launchFresh(app, stayAtHello: true)
        rotate(.landscapeLeft)
        assertTurned(app, to: .landscapeLeft)
        let start = app.buttons["welcome.continue"]
        XCTAssertTrue(start.isHittable)
        XCTAssertTrue(app.frame.contains(start.frame))
        XCTAssertTrue(app.buttons["welcome.language"].isHittable)
        capture("hello-landscape", app)
        start.tap()
        let find = app.buttons["welcome.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 5))
        for button in [find, app.buttons["welcome.getApp"]] {
            XCTAssertTrue(button.isHittable)
            XCTAssertTrue(app.frame.contains(button.frame))
        }
        capture("previews-landscape", app)
    }

    /// The first screen follows iOS language order, even across regions.
    /// Leaving before tapping Get started must not make Hello a recurring gate.
    func testHelloUsesPreferredLanguageAndDoesNotRepeatAfterAnInterruptedLaunch() {
        let app = XCUIApplication()
        app.launchArguments = arguments + ["-AppleLanguages", "(fr-CA,en)", "-AppleLocale", "en_US"]
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app, withoutPairings: true)
        let button = app.buttons["welcome.continue"]
        XCTAssertTrue(button.waitForExistence(timeout: 15))
        XCTAssertEqual(button.label, "Commencer")
        XCTAssertEqual(app.buttons["welcome.language"].value as? String, "Français")
        XCTAssertEqual(app.descendants(matching: .any)["welcome.hello"].firstMatch.label, "Bonjour")
        app.launchEnvironment["EM_FRESH_INSTALL"] = nil
        launchCleanly(app)
        XCTAssertTrue(app.buttons["welcome.find"].waitForExistence(timeout: 15))
        XCTAssertFalse(button.exists)
    }

    /// A fresh install says the computer needs the app too. It offers that and
    /// the search, which starts only once it is tapped. Until a computer was
    /// reached, the next launch starts there again.
    func testAFreshInstallSaysTheComputerNeedsTheAppToo() {
        let app = XCUIApplication()
        launchFresh(app)
        let find = app.buttons["welcome.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertTrue(app.buttons["welcome.getApp"].isHittable)
        XCTAssertTrue(find.isHittable)
        XCTAssertTrue(app.staticTexts["Install EternalMonitor on your Windows PC or Mac too. It's free."].exists)
        XCTAssertTrue(app.buttons["welcome.language"].isHittable)
        XCTAssertFalse(app.descendants(matching: .any)["connect.progress"].exists, "searching before the button")
        capture("welcome", app)
        find.tap()
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        // Off to the Settings app and back: the search goes on.
        XCUIDevice.shared.press(.home)
        app.activate()
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        XCTAssertFalse(find.exists, "a search the person started was thrown away")
        app.launchArguments = arguments
        launchCleanly(app)
        XCTAssertTrue(find.waitForExistence(timeout: 15))
        XCTAssertTrue(app.buttons["welcome.getApp"].exists)
    }

    /// No tour is required. Language and previews are available before the
    /// first permission prompt and survive a mistaken search.
    func testChooseLanguageAndExploreBeforeFinding() {
        let app = XCUIApplication()
        app.launchEnvironment["EM_UI_PREVIEW"] = "none"
        launchFresh(app)
        let language = app.buttons["welcome.language"]
        XCTAssertTrue(language.waitForExistence(timeout: 12), app.debugDescription)
        let find = app.buttons["welcome.find"]
        let first = find.frame
        let deck = app.buttons["welcome.preview.deck"]
        deck.tap()
        XCTAssertTrue(deck.isSelected)
        XCTAssertEqual(first.minY, find.frame.minY, accuracy: 1)
        capture("deck-preview", app)
        let third = app.buttons["welcome.preview.draw"].exists ? "draw" : "camera"
        app.buttons["welcome.preview." + third].tap()
        capture(third + "-preview", app)
        XCTAssertFalse(app.descendants(matching: .any)["connect.progress"].exists)
        language.tap()
        capture("languages", app)
        XCTAssertTrue(app.chooseMenuItem("Español"))
        XCTAssertTrue(app.buttons["welcome.language"].waitForExistence(timeout: 5))
        XCTAssertNotEqual(find.label, "Find my computer")
        capture("spanish", app)
        language.tap()
        XCTAssertTrue(app.chooseMenuItem("English"))
        find.tap()
        XCTAssertTrue(app.buttons["connect.back"].waitForExistence(timeout: 5))
        app.buttons["connect.back"].tap()
        XCTAssertTrue(app.buttons["welcome.getApp"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["welcome.preview." + third].isSelected)
        app.buttons["welcome.getApp"].tap()
        XCTAssertTrue(app.buttons["getApp.share"].waitForExistence(timeout: 5))
    }

    /// Somebody without the computer's app gets its address there, can go
    /// back, and searches from there too. It is offered later as well.
    func testTheComputersAppIsOneTapAway() {
        let app = XCUIApplication()
        // The download is offered again only when the search finds no PC.
        app.launchEnvironment["EM_UI_PREVIEW"] = "none"
        launchFresh(app)
        let getApp = app.buttons["welcome.getApp"]
        XCTAssertTrue(getApp.waitForExistence(timeout: 15), app.debugDescription)
        getApp.tap()
        let address = app.staticTexts["getApp.address"]
        XCTAssertTrue(address.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertEqual(address.label, "eternalmonitor.dev")
        XCTAssertTrue(app.buttons["getApp.share"].isHittable)
        XCTAssertEqual(app.buttons["getApp.share"].label, "Share the download link")
        let copy = app.buttons["getApp.copy"]
        XCTAssertEqual(copy.label, "Copy link")
        capture("get-app", app)
        copy.tap()
        XCTAssertTrue(app.buttons["Link copied"].waitForExistence(timeout: 5))
        app.buttons["connect.back"].tap()
        XCTAssertTrue(getApp.waitForExistence(timeout: 5))
        getApp.tap()
        let find = app.buttons["getApp.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 5))
        find.tap()
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 10))
        XCTAssertFalse(address.exists)
        let later = app.buttons["connect.getApp"]
        XCTAssertTrue(later.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertTrue(later.isHittable, "in sight without scrolling")
        capture("not-found", app)
        later.tap()
        XCTAssertTrue(address.waitForExistence(timeout: 5))
    }

    /// Nothing found, and no computer before: the app may be missing there.
    /// What else to check comes when asked for, and Back undoes each step.
    func testTheChecklistWaitsToBeAskedFor() {
        let app = XCUIApplication()
        app.launchEnvironment["EM_UI_PREVIEW"] = "none"
        launchFresh(app)
        let find = app.buttons["welcome.find"], help = app.buttons["connect.troubleshoot"], type = app.buttons["connect.type"]
        XCTAssertTrue(find.waitForExistence(timeout: 15))
        find.tap()
        XCTAssertTrue(help.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.buttons["connect.getApp"].isHittable)
        XCTAssertFalse(type.exists)
        XCTAssertFalse(app.buttons["connect.useCable"].exists)
        help.tap()
        XCTAssertTrue(type.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["connect.useCable"].exists)
        XCTAssertTrue(app.buttons["connect.getApp"].isHittable, "still first in the list")
        capture("checklist", app)
        app.buttons["connect.back"].tap()
        XCTAssertTrue(help.waitForExistence(timeout: 5))
        app.buttons["connect.back"].tap()
        XCTAssertTrue(find.waitForExistence(timeout: 5))
    }

    /// Whoever chose the search too early, or said no to Local Network, gets
    /// back to where the computer's app is, and from there to the search.
    func testTheSearchLeadsBackToTheStart() {
        for mode in ["looking", "none", "searchBlocked", "found"] {
            let app = XCUIApplication()
            app.launchEnvironment["EM_UI_PREVIEW"] = mode
            launchFresh(app)
            let find = app.buttons["welcome.find"], back = app.buttons["connect.back"]
            for _ in 0..<2 {
                XCTAssertTrue(find.waitForExistence(timeout: 15), mode)
                find.tap()
                XCTAssertTrue(back.waitForExistence(timeout: 10), mode)
                if mode == "looking" {
                    XCTAssertTrue(app.buttons["connect.getApp"].isHittable, mode)
                    capture(mode, app)
                }
                back.tap()
            }
            XCTAssertTrue(app.buttons["welcome.getApp"].waitForExistence(timeout: 5), mode)
        }
    }

    /// The computer came first: its app is open, so it is one tap away.
    func testAComputerThatIsReadyIsThereAtOnce() {
        let app = XCUIApplication()
        app.launchEnvironment["EM_UI_PREVIEW"] = "found"
        launchFresh(app)
        let find = app.buttons["welcome.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 15))
        find.tap()
        XCTAssertTrue(app.buttons["connect.pc"].waitForExistence(timeout: 5))
        capture("ready", app)
    }

    /// Someone updating who used a computer goes straight to the computers.
    func testUpgraderWithAComputerSkipsSetup() {
        let app = XCUIApplication()
        // Saved while nothing here has passed the welcome screen.
        app.launchEnvironment["EM_UI_PREVIEW"] = "saved"
        app.launchArguments = arguments + ["-didSeeOnboarding", "YES"]
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        app.launchEnvironment["EM_UI_REACHED"] = "1"
        launchCleanly(app, withoutPairings: true)
        XCTAssertTrue(app.buttons["settings.button"].waitForExistence(timeout: 15))
        app.launchArguments = arguments
        app.launchEnvironment = ["EM_UI_PREVIEW": "none"]
        launchCleanly(app)
        // The checklist at once: its app is there.
        XCTAssertTrue(app.buttons["connect.type"].waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertFalse(app.buttons["welcome.continue"].exists)
        XCTAssertFalse(app.buttons["welcome.find"].exists)
        XCTAssertFalse(app.buttons["connect.troubleshoot"].exists)
        // Leaves nothing for the tests after this one.
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app, withoutPairings: true)
    }

    /// Someone who has used a computer has no first steps to go back to.
    func testAReturningUserHasNoWayIntoTheFirstSteps() {
        let app = XCUIApplication()
        app.launchArguments = arguments + ["-didSeeOnboarding", "YES"]
        app.launchEnvironment["EM_UI_PREVIEW"] = "saved"
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app, withoutPairings: true)
        let notHere = app.buttons["connect.notHere"]
        XCTAssertTrue(notHere.waitForExistence(timeout: 15), app.debugDescription)
        notHere.tap()
        XCTAssertTrue(app.buttons["connect.type"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["connect.getApp"].exists)
        // Back is the way to the list.
        app.buttons["connect.back"].tap()
        XCTAssertTrue(notHere.waitForExistence(timeout: 5))
    }

    /// Someone updating who changed a setting and never reached a computer
    /// still starts with setup, and keeps the setting.
    func testUpgraderWithoutAComputerStartsWithSetup() {
        let app = XCUIApplication()
        let arguments = arguments + ["-settingsOnPC", "NO"]
        // The earlier version: nothing saved, then Keep screen awake turned off.
        // The argument stands in for the old connect screen; it isn't saved.
        app.launchArguments = ["-didSeeOnboarding", "YES"] + arguments
        app.launchEnvironment["EM_FRESH_INSTALL"] = "1"
        launchCleanly(app, withoutPairings: true)
        app.launchEnvironment["EM_FRESH_INSTALL"] = nil
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 15))
        settings.tap()
        let awake = app.switches["settings.keepScreenAwake"]
        XCTAssertTrue(awake.waitForExistence(timeout: 5))
        XCTAssertTrue(setSwitch(awake, to: "0"), "\(awake.value ?? "nil")")
        app.buttons["settings.done"].tap()

        // The update: nothing in the launch arguments says it was used.
        app.launchArguments = arguments
        launchCleanly(app)
        let find = app.buttons["welcome.find"]
        XCTAssertTrue(find.waitForExistence(timeout: 15))
        find.tap()
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        settings.tap()
        XCTAssertTrue(awake.waitForExistence(timeout: 5))
        XCTAssertEqual(awake.value as? String, "0")
        // Leave it on for the tests after this one.
        XCTAssertTrue(setSwitch(awake, to: "1"), "\(awake.value ?? "nil")")
        app.buttons["settings.done"].tap()
    }

    /// Settings switches the language for the screen it is on and the one
    /// under it, without a relaunch, and Run setup again opens the welcome screen.
    func testSettingsLanguageAppliesAtOnceAndRunsSetupAgain() {
        let app = XCUIApplication()
        app.launchArguments = arguments
        launchCleanly(app)
        let proceed = app.buttons["welcome.continue"]
        if proceed.waitForExistence(timeout: 3) { proceed.tap() }
        // Passed by hand: a launch argument would win over what Run setup
        // again saves.
        let find = app.buttons["welcome.find"]
        if find.waitForExistence(timeout: 5) { find.tap() }
        let settings = app.buttons["settings.button"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        settings.tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5))
        let picker = app.buttons["settings.language"]
        XCTAssertTrue(app.swipeUp(toReveal: picker))
        picker.tap()
        XCTAssertTrue(app.chooseMenuItem("日本語"), app.debugDescription)
        XCTAssertTrue(app.navigationBars["設定"].waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertEqual(app.buttons["settings.done"].label, "完了")
        capture("settings-ja", app)
        app.buttons["settings.done"].tap()
        let title = app.staticTexts["connect.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 10))
        XCTAssertNotNil(title.label.rangeOfCharacter(from: CharacterSet(charactersIn: "\u{3040}"..."\u{30FF}")), title.label)

        settings.tap()
        XCTAssertTrue(picker.waitForExistence(timeout: 5) || app.swipeUp(toReveal: picker))
        XCTAssertTrue(app.swipeUp(toReveal: picker))
        picker.tap()
        XCTAssertTrue(app.chooseMenuItem("システムの言語"), app.debugDescription)
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5), app.debugDescription)
        let runSetup = app.buttons["settings.runSetup"]
        XCTAssertTrue(app.openAdvanced(toReveal: runSetup))
        runSetup.tap()
        XCTAssertTrue(find.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(proceed.exists, "Run setup again should go straight to the feature previews")
        find.tap()
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
    }

    /// Presses a Settings switch until it shows `value`. SwiftUI exposes
    /// the whole row as the switch; press its thumb, long enough for a busy
    /// simulator to see it.
    private func setSwitch(_ element: XCUIElement, to value: String) -> Bool {
        for _ in 0..<3 where element.value as? String != value {
            expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: element)
            waitForExpectations(timeout: 5)
            element.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).press(forDuration: 0.15)
            let deadline = Date().addingTimeInterval(3)
            while Date() < deadline && element.value as? String != value { Thread.sleep(forTimeInterval: 0.1) }
        }
        return element.value as? String == value
    }
}

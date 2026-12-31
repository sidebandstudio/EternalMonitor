import SwiftUI
import XCTest
@testable import EternalMonitor

final class LocalizationTests: XCTestCase {
    func testTheWelcomeArtIsBundledForBothKindsOfDevice() {
        for pencil in [true, false] {
            let features = WelcomeFeature.choices(pencil: pencil)
            XCTAssertEqual(features, [.screen, .deck, pencil ? .draw : .camera])
            for feature in features {
                XCTAssertNotNil(UIImage(named: feature.artwork), feature.artwork)
            }
        }
    }

    override func tearDown() {
        LanguageStore.shared.choice = nil
        super.tearDown()
    }

    private func table(_ code: String, _ name: String = "Localizable") throws -> [String: String] {
        let url = try XCTUnwrap(Bundle.main.url(forResource: name, withExtension: "strings",
                                                subdirectory: nil, localization: code), code)
        return try XCTUnwrap(NSDictionary(contentsOf: url) as? [String: String], code)
    }

    private func specifiers(_ text: String) -> [String] {
        let pattern = try! NSRegularExpression(pattern: #"%(?:\d+\$)?(lld|@|d)"#)
        return pattern.matches(in: text, range: NSRange(text.startIndex..., in: text))
            .map { String(text[Range($0.range(at: 1), in: text)!]) }.sorted()
    }

    /// English strings whose translations come in a separate pass. Until
    /// then every language shows them in English.
    private let awaitingTranslation: Set<String> = []

    /// The sentences about a Mac or an unknown computer are the ones about a
    /// PC in other words, in every language.
    func testEverySentenceForAnotherComputerIsOneAboutAPC() throws {
        let about = Set(try table("en", "MacWords").keys)
        XCTAssertGreaterThan(about.count, 60)
        for language in AppLanguage.allCases {
            let pcs = try table(language.rawValue)
            for name in ["MacWords", "ComputerWords"] {
                let strings = try table(language.rawValue, name)
                XCTAssertEqual(Set(strings.keys), about, "\(language.rawValue) \(name)")
                for (key, value) in strings {
                    XCTAssertNotNil(pcs[key], "\(name): \(key)")
                    XCTAssertEqual(specifiers(value), specifiers(key), "\(language.rawValue) \(name): \(key)")
                    XCTAssertNil(value.range(of: #"\bPCs?\b|ПК"#, options: .regularExpression), "\(language.rawValue) \(name): \(value)")
                }
            }
        }
        LanguageStore.shared.choice = .de
        XCTAssertEqual(L("Your PC isn't answering", on: .mac), "Dein Mac antwortet nicht")
        XCTAssertEqual(L("Your PC isn't answering", on: nil), "Dein Computer antwortet nicht")
        XCTAssertEqual(L("Your PC isn't answering", on: .windows), L("Your PC isn't answering"))
        XCTAssertEqual(L("Try again", on: .mac), L("Try again"), "this one is the same for every computer")
    }

    /// "PC" is a word of its own in these languages. "Tablet PC" is a name in Clip Studio Paint.
    func testThePCIsNamedInTheLanguagesOwnWord() throws {
        for code in ["ar", "zh-Hans", "ru"] {
            for (key, value) in try table(code) {
                let text = value.replacingOccurrences(of: "Tablet PC", with: "")
                XCTAssertNil(text.range(of: #"\bPC\b"#, options: .regularExpression), "\(code): \(key)")
            }
        }
    }

    /// A Mac sleeps too, and forgetting is about every computer. English names
    /// no kind in these, so no language does.
    func testASentenceAboutAnyComputerNamesNoPC() throws {
        for language in AppLanguage.allCases {
            let strings = try table(language.rawValue)
            for key in ["Press a key on it, then try again.", "Press a key on it. We'll connect as soon as it wakes.",
                        "Asleep. The buttons come back when it wakes up.", "Over Wi-Fi, each one asks for its code again",
                        "Remote keyboard", "None of its screens are on.", "Try again once EternalMonitor is open on it.",
                        "Turn it on and open EternalMonitor, then try again.", "We'll connect as soon as it's back.",
                        "We'll connect once it's back and EternalMonitor is open.", "Wake it up, and check that EternalMonitor is open.",
                        "We can't get its address. Scan the code it shows instead.", "To use it again, you pair it with the code it shows.",
                        "Could not remove saved pairings from this iPad.", "EternalMonitor should be open there"] {
                let text = try XCTUnwrap(strings[key], "\(language.rawValue): \(key)")
                XCTAssertNil(text.range(of: #"\bPC|ПК"#, options: .regularExpression), "\(language.rawValue): \(text)")
            }
        }
    }

    /// The button on the computer that leads to this device's settings, as
    /// host/src/i18n/strings names it. A Mac has the same one as a PC.
    func testTheWayToTheSettingsOnTheComputerNamesItsButton() {
        let button: [AppLanguage: String] = [
            .en: "iPad settings", .es: "Ajustes del iPad", .ar: "إعدادات iPad", .zhHans: "iPad 设置", .hi: "iPad की सेटिंग्स",
            .ru: "Настройки iPad", .ja: "iPadの設定", .ptBR: "Configurações do iPad", .fr: "Paramètres de l’iPad",
            .de: "iPad-Einstellungen", .ko: "iPad 설정",
        ]
        for language in AppLanguage.allCases {
            LanguageStore.shared.choice = language
            for isMac in [true, false] {
                let words = SettingsMoved(pc: "Studio", isMac: isMac).words
                XCTAssertTrue(words.contains(DeviceNoun.worded(button[language]!)), "\(language.rawValue): \(words)")
                XCTAssertTrue(words.contains("Studio"), words)
            }
        }
    }

    /// Every language has exactly English's strings, none empty, each with
    /// the same placeholders.
    func testEveryLanguageHasEveryString() throws {
        let english = try table("en")
        XCTAssertGreaterThan(english.count, 100)
        XCTAssertTrue(awaitingTranslation.isSubset(of: english.keys))
        for language in AppLanguage.allCases where language != .en {
            let strings = try table(language.rawValue)
            XCTAssertEqual(Set(strings.keys), Set(english.keys).subtracting(awaitingTranslation), language.rawValue)
            for (key, value) in strings {
                XCTAssertFalse(value.trimmingCharacters(in: .whitespaces).isEmpty, "\(language.rawValue): \(key)")
                XCTAssertEqual(specifiers(value), specifiers(key), "\(language.rawValue): \(key)")
            }
        }
    }

    /// The device's language when the app has it, otherwise English.
    func testSystemLanguageMatching() {
        XCTAssertEqual(AppLanguage.matching(["de-DE", "en-US"]), .de)
        XCTAssertEqual(AppLanguage.matching(["it-IT", "fr-FR"]), .fr)
        XCTAssertEqual(AppLanguage.matching(["it-IT"]), .en)
        XCTAssertEqual(AppLanguage.matching([]), .en)
        XCTAssertEqual(AppLanguage.matching(["zh-Hans-CN"]), .zhHans)
        XCTAssertEqual(AppLanguage.matching(["zh-CN"]), .zhHans)
        XCTAssertEqual(AppLanguage.matching(["zh-Hant-TW", "ja-JP"]), .ja)
        XCTAssertEqual(AppLanguage.matching(["pt-PT"]), .ptBR)
        XCTAssertEqual(AppLanguage.matching(["pt-BR"]), .ptBR)
        XCTAssertEqual(AppLanguage.matching(["es-419"]), .es)
        XCTAssertEqual(AppLanguage.matching(["ar-SA"]), .ar)
        XCTAssertEqual(AppLanguage.matching(["hi-IN"]), .hi)
        XCTAssertEqual(AppLanguage.matching(["en-GB", "de-DE"]), .en)
    }

    /// A choice changes every lookup at once, strings built in code
    /// included, and Arabic lays the app out right to left.
    func testChoosingALanguageSwitchesLookupsAtOnce() {
        let store = LanguageStore.shared
        store.choice = .de
        XCTAssertEqual(L("Settings"), "Einstellungen")
        XCTAssertTrue(L("Looking for \("Studio")").contains("Studio"))
        XCTAssertNotEqual(L("Looking for \("Studio")"), "Looking for Studio")
        XCTAssertEqual(store.layoutDirection, .leftToRight)
        store.choice = .ar
        XCTAssertEqual(L("Settings"), "الإعدادات")
        XCTAssertEqual(store.layoutDirection, .rightToLeft)
        XCTAssertEqual(UserDefaults.standard.string(forKey: LanguageStore.defaultsKey), "ar")
        // Not in the catalog: every language shows the key.
        XCTAssertEqual(L("Kept in English"), "Kept in English")
        store.choice = .en
        XCTAssertEqual(L("Settings"), "Settings")
        XCTAssertEqual(L("Looking for \("Studio")"), "Looking for Studio")
        store.choice = nil
        XCTAssertEqual(store.current, AppLanguage.matching(Locale.preferredLanguages))
        XCTAssertEqual(UserDefaults.standard.string(forKey: LanguageStore.defaultsKey), "")
    }

    @MainActor
    func testSystemChangesFollowPreferencesUntilAnExplicitChoice() throws {
        let suite = "LocalizationTests.\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = LanguageStore(defaults: defaults)
        store.refreshSystemLanguage(preferences: ["it-IT", "ar-EG", "de-AT"])
        XCTAssertEqual(store.current, .ar)
        XCTAssertEqual(store.layoutDirection, .rightToLeft)
        XCTAssertNil(defaults.object(forKey: LanguageStore.defaultsKey))
        store.choice = .fr
        store.refreshSystemLanguage(preferences: ["ja-JP"])
        XCTAssertEqual(store.current, .fr)
        XCTAssertEqual(LanguageStore(defaults: defaults).current, .fr)
        store.choice = nil
        store.refreshSystemLanguage(preferences: ["es-MX"])
        XCTAssertEqual(store.current, .es)
        XCTAssertEqual(store.layoutDirection, .leftToRight)
        XCTAssertNil(LanguageStore(defaults: defaults).choice)
    }

    /// A saved choice (or a launch argument) is read, not saved again.
    func testReadingTheChoiceSavesNothing() throws {
        let suite = "LocalizationTests.\(UUID())"
        let saved = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { saved.removePersistentDomain(forName: suite) }
        saved.set("ko", forKey: LanguageStore.defaultsKey)
        let before = UserDefaults.standard.string(forKey: LanguageStore.defaultsKey)
        let store = LanguageStore(defaults: saved)
        XCTAssertEqual(store.choice, .ko)
        XCTAssertEqual(store.current, .ko)
        XCTAssertEqual(UserDefaults.standard.string(forKey: LanguageStore.defaultsKey), before)
    }

    /// Setup stays the first screen until a computer was reached. A setting
    /// changed or a search started doesn't pass for that.
    func testOnlyAComputerThatWasReachedEndsSetup() {
        XCTAssertFalse(FirstRun.hasReachedComputer(saved: [:], hasPairings: false))
        let nothing: [String: Any] = [
            "didSeeOnboarding": true, "playPCaudio": false, "allowUSB": true, "deviceId": "42", "checkForUpdates": false,
            "updateDismissedBuild": 40, "lastHost": "", "recentConnections": Data("[]".utf8), "hasReachedComputer": false,
        ]
        XCTAssertFalse(FirstRun.hasReachedComputer(saved: nothing, hasPairings: false))
        XCTAssertTrue(FirstRun.hasReachedComputer(saved: nothing, hasPairings: true))
        let reached: [String: Any] = ["lastHost": "192.168.1.20", "hasReachedComputer": true, "recentConnections": Data(#"[{"isUSB":true}]"#.utf8)]
        for (key, value) in reached {
            XCTAssertTrue(FirstRun.hasReachedComputer(saved: nothing.merging([key: value]) { $1 }, hasPairings: false), key)
        }
    }

    /// The first frame shows the screen that stays: the launch screen's mark
    /// goes to the welcome screen, and a known computer needs none.
    func testTheFirstFrameIsAlreadyTheRightScreen() {
        XCTAssertFalse(FirstRun.startsWelcomed(didSee: false, saved: [:], hasPairings: false))
        // A search that led nowhere starts there again.
        XCTAssertFalse(FirstRun.startsWelcomed(didSee: true, saved: ["didSeeOnboarding": true], hasPairings: false))
        XCTAssertTrue(FirstRun.startsWelcomed(didSee: false, saved: [:], hasPairings: true))
        XCTAssertTrue(FirstRun.startsWelcomed(didSee: false, saved: ["lastHost": "192.0.2.20"], hasPairings: false))
        // A launch argument.
        XCTAssertTrue(FirstRun.startsWelcomed(didSee: true, saved: [:], hasPairings: false))
    }

    /// Only a fresh install gets the short tour. What the app saves by itself at
    /// launch doesn't count; anything a person's use saved does, a single
    /// changed setting included.
    func testTheTourIsForFreshInstallsOnly() {
        let launchWrites: [String: Any] = [
            "diagnosticsInstallationID": "A1B2", ForegroundMarker.key: ["version": "0.3.3"],
            "remoteConfigFetchedAt": Date(), "updateCheckedAt": Date(), "updateAvailableBuild": 40,
            LanguageStore.defaultsKey: "",
        ]
        XCTAssertTrue(FirstRun.isFreshInstall(saved: [:], hasPairings: false))
        XCTAssertTrue(FirstRun.isFreshInstall(saved: launchWrites, hasPairings: false))
        XCTAssertFalse(FirstRun.isFreshInstall(saved: launchWrites, hasPairings: true))
        let upgrades: [String: Any] = [
            "playPCaudio": false, "targetFPS": 120, "pictureFit": "fill", "allowUSB": false,
            "didSeeOnboarding": false, "lastHost": "192.168.1.20", "recentConnections": Data(),
            "deviceId": "42", "checkForUpdates": false, DiagnosticsUpload.enabledKey: true,
            FeedbackAsk.doneKey: true, StarAsk.closedKey: true, StarAsk.keptKey: Data(), "preferUSB": false, "promotionEnabled": false,
        ]
        for (key, value) in upgrades {
            XCTAssertFalse(FirstRun.isFreshInstall(saved: launchWrites.merging([key: value]) { $1 }, hasPairings: false), key)
        }
    }

    /// The cable's status follows the language, with the PC's name in it.
    func testUSBStatusesFollowTheLanguage() {
        LanguageStore.shared.choice = .de
        XCTAssertEqual(USBStatusText.describe("USB: connected to Studio PC"), "Per Kabel mit Studio PC verbunden.")
        XCTAssertNotEqual(USBStatusText.describe("USB: unavailable"), "The cable can't be used right now. Wi-Fi still works.")
        LanguageStore.shared.choice = .ja
        XCTAssertEqual(USBStatusText.describe("USB: connected to Studio PC"), "ケーブルで Studio PC に接続済み。")
    }
}

/// The streamed picture and the touch layer stay left to right under
/// Arabic, so a touch maps to the same PC point in every language.
@MainActor
final class RightToLeftMappingTests: XCTestCase {
    private struct Probe: UIViewRepresentable {
        let view: RelayTouchUIView
        func makeUIView(context: Context) -> RelayTouchUIView { view }
        func updateUIView(_ view: RelayTouchUIView, context: Context) {}
    }

    private func host(_ root: some View) -> UIWindow {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 1024, height: 768))
        window.rootViewController = UIHostingController(rootView: root)
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
        return window
    }

    /// Where a touch at `point` in the window lands on the PC (0...1), the
    /// way RelayTouchUIView maps it.
    private func pcPoint(_ point: CGPoint, on relay: RelayTouchUIView) -> CGPoint? {
        ContentRectMapper(viewSize: relay.bounds.size, videoSize: CGSize(width: 1920, height: 1080), fit: .fit)
            .normalize(relay.convert(point, from: nil))
            .map { CGPoint(x: Double($0.x) / 65535, y: Double($0.y) / 65535) }
    }

    /// VoiceOver doesn't promise touch where Drawing mode takes none.
    func testThePictureSaysThatFingersDoNothingInDrawingMode() {
        let previous = LanguageStore.shared.choice
        defer { LanguageStore.shared.choice = previous }
        let relay = RelayTouchUIView()
        for language in AppLanguage.allCases {
            LanguageStore.shared.choice = language
            for (mac, words) in [(false, L("Remote control surface. Touches control the PC.")),
                                 (true, L("Remote control surface. Touches control the PC.", on: .mac))] {
                relay.macKeys = mac
                for drawing in [false, true, false] {
                    relay.drawingMode = drawing
                    relay.updateLanguage()
                    XCTAssertEqual(relay.accessibilityLabel, drawing ? L("Drawing mode is on, so your fingers do nothing on the picture") : words)
                }
            }
        }
    }

    func testStreamSurfaceKeepsLeftToRightUnderArabic() throws {
        let relay = RelayTouchUIView()
        let window = host(
            ZStack { Probe(view: relay).ignoresSafeArea() }
                .streamSurfaceDirection()
                .environment(\.layoutDirection, .rightToLeft)
                .environment(\.locale, Locale(identifier: "ar"))
        )
        defer { window.isHidden = true }
        XCTAssertGreaterThan(relay.bounds.width, 0)
        XCTAssertEqual(relay.effectiveUserInterfaceLayoutDirection, .leftToRight)
        let y = window.bounds.midY
        let left = try XCTUnwrap(pcPoint(CGPoint(x: window.bounds.width * 0.1, y: y), on: relay))
        let right = try XCTUnwrap(pcPoint(CGPoint(x: window.bounds.width * 0.9, y: y), on: relay))
        XCTAssertEqual(left.x, 0.1, accuracy: 0.01, "a tap on the left must click the left of the PC")
        XCTAssertEqual(right.x, 0.9, accuracy: 0.01)
    }
}

/// A language switch relabels a keyboard bar that is already built:
/// TouchRelayView observes the language and passes it on from updateUIView.
@MainActor
final class KeyboardBarLanguageTests: XCTestCase {
    private func find<View: UIView>(_ type: View.Type, in view: UIView, where match: (View) -> Bool = { _ in true }) -> View? {
        if let view = view as? View, match(view) { return view }
        for subview in view.subviews {
            if let found = find(type, in: subview, where: match) { return found }
        }
        return nil
    }

    private func button(_ identifier: String, in view: UIView) -> UIButton? {
        find(UIButton.self, in: view) { $0.accessibilityIdentifier == identifier }
    }

    /// Waits for SwiftUI to run updateUIView after the language changed.
    private func waitUntil(_ condition: @escaping () -> Bool, _ message: String,
                           file: StaticString = #filePath, line: UInt = #line) {
        let changed = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in condition() }, object: nil)
        if XCTWaiter().wait(for: [changed], timeout: 5) != .completed { XCTFail(message, file: file, line: line) }
    }

    func testSwitchRelabelsTheBuiltBar() throws {
        let previous = LanguageStore.shared.choice
        defer { LanguageStore.shared.choice = previous }
        LanguageStore.shared.choice = .en
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 1024, height: 768))
        defer { window.isHidden = true }
        window.rootViewController = UIHostingController(rootView:
            TouchRelayView(keyboardVisible: .constant(false), active: true, onToggleControls: {}, onTouching: { _ in })
                .environmentObject(ConnectionManager())
                .environmentObject(AppSettings()))
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
        let relay = try XCTUnwrap(find(RelayTouchUIView.self, in: window))
        let input = try XCTUnwrap(find(RelayKeyboardInputView.self, in: relay))
        let bar = try XCTUnwrap(input.inputAccessoryView)
        let done = try XCTUnwrap(button("keyboard.done", in: bar))
        let control = try XCTUnwrap(button("keyboard.key.224", in: bar))
        let alt = try XCTUnwrap(button("keyboard.key.226", in: bar))
        // No session, so updateUIView turned the keyboard off; Ctrl only
        // needs it for this toggle.
        relay.keyboardSupported = true
        relay.toggleRemoteModifier(0xe0)
        XCTAssertEqual(done.configuration?.title, "Done")
        XCTAssertEqual(control.accessibilityValue, "On")
        XCTAssertEqual(alt.accessibilityValue, "Off")

        LanguageStore.shared.choice = .ar
        waitUntil({ done.configuration?.title == "تم" }, "Done did not relabel to Arabic")
        XCTAssertEqual(control.accessibilityValue, "قيد التشغيل")
        XCTAssertEqual(alt.accessibilityValue, "متوقف")

        // Home and End are read out by the names their keyboards print.
        LanguageStore.shared.choice = .de
        let home = try XCTUnwrap(button("keyboard.key.74", in: bar)), end = try XCTUnwrap(button("keyboard.key.77", in: bar))
        waitUntil({ home.accessibilityLabel == "Pos1" }, "Home is not read out in German")
        XCTAssertEqual(end.accessibilityLabel, "Ende")
        XCTAssertEqual(home.configuration?.title, "Home")

        LanguageStore.shared.choice = .en
        waitUntil({ done.configuration?.title == "Done" }, "Done did not relabel to English")
        XCTAssertEqual(control.accessibilityValue, "On")
        XCTAssertEqual(alt.accessibilityValue, "Off")
    }
}

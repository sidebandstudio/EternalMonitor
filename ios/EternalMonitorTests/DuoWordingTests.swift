import XCTest
@testable import EternalMonitor

/// On iPhone the app says "iPhone" where an iPad says "iPad". On iPad every
/// message is unchanged: the guides quote that form.
final class DuoWordingTests: XCTestCase {
    func testTheNounFollowsTheModel() {
        for model in ["iPhone19,4", "iPhone14,4", "iPhone18,2"] {
            XCTAssertEqual(DeviceNoun.noun(forModel: model), "iPhone", model)
        }
        // Anything else, including iPad apps on a Mac, stays iPad.
        for model in ["iPad16,3", "iPad14,1", "arm64", "MacBookPro18,2", ""] {
            XCTAssertEqual(DeviceNoun.noun(forModel: model), "iPad", model)
        }
        let simulated = ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"] ?? ""
        XCTAssertEqual(DeviceNoun.current, simulated.hasPrefix("iPhone") ? "iPhone" : "iPad")
    }

    /// Every iPad takes an Apple Pencil, and of the iPhones only the Duo.
    func testWhichDevicesTakeAnApplePencil() {
        for (model, takes) in [("iPad16,3", true), ("iPad7,5", true), ("iPhone19,4", true), ("iPhone18,2", false), ("iPhone12,8", false)] {
            XCTAssertEqual(DeviceNoun.takesPencil(model: model), takes, model)
        }
        XCTAssertEqual(TabletTool.first, DeviceNoun.takesPencil ? .pencil : .finger)
    }

    func testFeedbackFromIPhoneDuoNamesTheDevice() {
        let duo = Feedback.Context(appVersion: "0.3.2", build: "7", systemVersion: "27.2", model: "iPhone19,4",
                                   pcVersion: "0.3.2", connection: "Wi-Fi")
        XCTAssertEqual(Feedback.subject(.general, duo), "EternalMonitor 0.3.2 (7) for iPhone: Feedback")
        XCTAssertEqual(Feedback.body(.general, duo).components(separatedBy: "--\n").last, """
            App: EternalMonitor 0.3.2 (7) for iPhone
            iOS: 27.2
            iPhone: iPhone Duo (iPhone19,4)
            PC app: EternalMonitor 0.3.2
            Connection: Wi-Fi
            """)
        // Other iPhones give the identifier alone.
        let mini = Feedback.Context(appVersion: "0.3.2", build: "7", systemVersion: "26.2", model: "iPhone14,4",
                                    pcVersion: nil, connection: nil)
        XCTAssertTrue(Feedback.body(.general, mini).contains("\niOS: 26.2\niPhone: iPhone14,4\n"))
    }

    /// In every language, every text that names this device says iPhone on
    /// an iPhone, and an iPad shows its catalog's text untouched.
    func testTranslatedTextsNameTheDevice() throws {
        for language in AppLanguage.allCases {
            let url = try XCTUnwrap(Bundle.main.url(forResource: "Localizable", withExtension: "strings",
                                                    subdirectory: nil, localization: language.rawValue))
            let table = try XCTUnwrap(NSDictionary(contentsOf: url) as? [String: String])
            let naming = table.values.filter { $0.contains("iPad") }
            XCTAssertGreaterThan(naming.count, 10, language.rawValue)
            for text in naming {
                let phone = DeviceNoun.worded(text, phone: true)
                XCTAssertFalse(phone.contains("iPad"), phone)
                XCTAssertTrue(phone.contains("iPhone") || phone.contains("iOS"), phone)
                XCTAssertEqual(DeviceNoun.worded(text, phone: false), text)
                // Korean's particles follow the sound the word ends with.
                XCTAssertNil(phone.range(of: "iPhone(를|가|는|와|로)", options: .regularExpression), phone)
            }
        }
        XCTAssertEqual(DeviceNoun.worded("이 iPad를 PC에 연결하세요", phone: true), "이 iPhone을 PC에 연결하세요")
        XCTAssertEqual(DeviceNoun.worded("이 iPad는 온라인 상태입니다", phone: true), "이 iPhone은 온라인 상태입니다")
    }

    func testScreensAndReportsUseThisDevicesName() async {
        let noun = DeviceNoun.current
        LanguageStore.shared.choice = .en
        defer { LanguageStore.shared.choice = nil }
        XCTAssertEqual(Trouble(.wifiOff).title.text, "This \(noun) isn't on Wi-Fi")
        // What a report says about the problem.
        XCTAssertEqual(Trouble(.receiverNotReady).title.english, "Something went wrong on this \(noun)")
        XCTAssertEqual(ConnectionHelp.mobileData.evidence, "The \(noun) uses mobile data. The address is one of a home network.")
        // The PC's own words, which say iPad, are quoted as they are.
        XCTAssertEqual(L("EternalMonitor should say \"Ready for your iPad\"", quotesPC: true),
                       "EternalMonitor should say \"Ready for your iPad\"")
        let report = await SupportDiagnostics.shared.report()
        XCTAssertTrue(report.hasPrefix("EternalMonitor \(noun) support report"), String(report.prefix(60)))
    }
}

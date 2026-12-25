import SwiftUI
import XCTest
@testable import EternalMonitor

/// The rows of Settings in a narrow window, and what its switches keep.
@MainActor
final class SettingsRowTests: XCTestCase {
    private final class Frames { var of: [String: CGRect] = [:] }

    private func keep(_ keys: [String]) {
        for key in keys {
            let before = UserDefaults.standard.object(forKey: key)
            addTeardownBlock { UserDefaults.standard.set(before, forKey: key) }
        }
    }

    /// In a third of an iPad the word on a button isn't cut in two, in any
    /// language: the button goes below its label when it doesn't fit.
    func testTheButtonsWordStaysInOnePiece() async throws {
        let before = LanguageStore.shared.choice
        defer { LanguageStore.shared.choice = before }
        // The sheet's width without the page's and the row's margins.
        let width: CGFloat = 320 - 44, room = width - 36
        for language in AppLanguage.allCases {
            LanguageStore.shared.choice = language
            let rows = [(L("Frame rate"), L("Automatic")), (L("Language"), language.nativeName), (L("Language"), L("System language")),
                        (L("Forget paired computers"), L("Forget")), (L("Forget paired computers"), L("Forgotten")),
                        (L("Something not working?"), L("Get help"))]
            for size in [DynamicTypeSize.large, .xxxLarge, .accessibility2] {
                let frames = Frames()
                let page = VStack(spacing: 0) {
                    ForEach(rows, id: \.1) { title, word in
                        SettingsRow(title: title) {
                            Button(word) {}.buttonStyle(SettingsButtonStyle())
                                .onGeometryChange(for: CGRect.self) { $0.frame(in: .named("page")) } action: { frames.of[word] = $0 }
                        }
                    }
                }
                .frame(width: width)
                .coordinateSpace(name: "page")
                .environment(\.dynamicTypeSize, size)
                let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 1600))
                window.rootViewController = UIHostingController(rootView: page)
                window.isHidden = false
                let deadline = Date().addingTimeInterval(5)
                while frames.of.count < rows.count, Date() < deadline { try await Task.sleep(for: .milliseconds(10)) }
                window.isHidden = true
                for (_, word) in rows {
                    let what = "\(language.rawValue), \(size): \(word)"
                    let frame = try XCTUnwrap(frames.of[word], what)
                    let alone = UIHostingController(rootView: Button(word) {}.buttonStyle(SettingsButtonStyle()).environment(\.dynamicTypeSize, size))
                        .sizeThatFits(in: CGSize(width: 2000, height: 2000))
                    // Its own width, or the whole row's, in which it is smaller.
                    XCTAssertGreaterThanOrEqual(frame.width, min(alone.width, room - 2) - 1, what)
                    XCTAssertLessThanOrEqual(frame.height, alone.height + 1, what)
                    XCTAssertGreaterThanOrEqual(frame.minX, 17, what)
                    XCTAssertLessThanOrEqual(frame.maxX, width - 17, what)
                }
            }
        }
    }

    /// One switch for two choices. It is on when either is, and off and on
    /// again brings back exactly those.
    func testConnectByItselfKeepsBothChoices() {
        keep(["autoReconnect", "autoResumeOnForeground", "connectedByItself"])
        for (reconnects, resumes) in [(true, false), (false, true), (true, true)] {
            UserDefaults.standard.set(reconnects, forKey: "autoReconnect")
            UserDefaults.standard.set(resumes, forKey: "autoResumeOnForeground")
            let settings = AppSettings()
            XCTAssertTrue(settings.connectsByItself)
            settings.connectsByItself = true
            XCTAssertEqual([settings.autoReconnect, settings.autoResumeOnForeground], [reconnects, resumes])
            settings.connectsByItself = false
            XCTAssertEqual([settings.autoReconnect, settings.autoResumeOnForeground], [false, false])
            // Also after the app was closed.
            let later = AppSettings()
            XCTAssertFalse(later.connectsByItself)
            later.connectsByItself = true
            XCTAssertEqual([later.autoReconnect, later.autoResumeOnForeground], [reconnects, resumes])
        }
    }

    /// Off since an earlier version, which had two switches: on is both.
    func testConnectByItselfTurnsOnBothWhenNothingWasKept() {
        keep(["autoReconnect", "autoResumeOnForeground", "connectedByItself"])
        UserDefaults.standard.removeObject(forKey: "connectedByItself")
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        UserDefaults.standard.set(false, forKey: "autoResumeOnForeground")
        let settings = AppSettings()
        XCTAssertFalse(settings.connectsByItself)
        settings.connectsByItself = true
        XCTAssertEqual([settings.autoReconnect, settings.autoResumeOnForeground], [true, true])
    }

    /// The keychain can refuse. Then nothing says that they are forgotten.
    func testForgettingSaysWhetherItWorked() throws {
        let storage = Storage()
        let store = PairingStore(storage: storage)
        try store.save(token: Data(1...16), hostName: "PC", address: "192.0.2.1:9876")
        let manager = ConnectionManager(pairingStore: store, privateKeys: InMemoryKeyStore())
        storage.refuses = true
        XCTAssertFalse(manager.forgetPairedHosts())
        XCTAssertTrue(store.hasPairings)
        storage.refuses = false
        XCTAssertTrue(manager.forgetPairedHosts())
        XCTAssertFalse(store.hasPairings)
    }

    private final class Storage: PairingStorage {
        var values: [String: Data] = [:]
        var refuses = false
        func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
        func save(account: String, token: Data) throws { values[account] = token }
        func remove(account: String?) throws {
            if refuses { throw CocoaError(.fileWriteNoPermission) }
            if let account { values.removeValue(forKey: account) } else { values.removeAll() }
        }
    }
}

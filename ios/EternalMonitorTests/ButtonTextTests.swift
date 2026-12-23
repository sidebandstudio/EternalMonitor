import SwiftUI
import XCTest
@testable import EternalMonitor

/// A button is as wide as its words asked for. On a screen of three pixels to a
/// point it then offers them a hair less, so without some room to spare they
/// are cut off or wrap out of it.
@MainActor
final class ButtonTextTests: XCTestCase {
    private final class Sizes { var of: [String: CGSize] = [:] }

    private func button(_ text: String, _ style: String, _ sizes: Sizes) -> some View {
        let button = Button {} label: {
            Text(text).onGeometryChange(for: CGSize.self) { $0.size } action: { sizes.of["\(style): \(text)"] = $0 }
        }
        return Group {
            switch style {
            case "main": button.buttonStyle(ConnectButtonStyle(kind: .primary))
            case "second": button.buttonStyle(ConnectButtonStyle(kind: .secondary))
            case "settings": button.buttonStyle(SettingsButtonStyle())
            default: button.buttonStyle(PillButtonStyle())
            }
        }
    }

    /// With room for the button, its words are as wide and as high in it as they
    /// are by themselves: in every language, at small and large text, on an
    /// iPad's screen and on a finer one.
    func testAButtonsWordsFitInIt() async throws {
        let before = LanguageStore.shared.choice
        defer { LanguageStore.shared.choice = before }
        let styles = ["main", "second", "settings", "pill"]
        for language in AppLanguage.allCases {
            LanguageStore.shared.choice = language
            let words = Set([L("Try again"), L("Get help"), L("Use a cable"), L("Scan the code"), L("Cancel"), L("My PC isn't here"),
                             L("Forget"), L("Automatic"), L("System language"), L("Send feedback"), L("Not now")]).sorted()
            for size in [DynamicTypeSize.large, .xxxLarge, .accessibility3, .accessibility5] {
                for scale in [2.0, 3.0] {
                    let shown = Sizes(), alone = Sizes()
                    let page = ScrollView {
                        VStack(spacing: 0) {
                            ForEach(styles, id: \.self) { style in
                                ForEach(words, id: \.self) { text in
                                    ConnectButtons {
                                        self.button(text, style, shown)
                                        Button("OK") {}.buttonStyle(ConnectButtonStyle(kind: .primary))
                                    }
                                    .background(self.button(text, style, alone).fixedSize().hidden())
                                }
                            }
                        }
                    }
                    .environment(\.dynamicTypeSize, size)
                    .environment(\.displayScale, scale)
                    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 833.3, height: 1194))
                    window.rootViewController = UIHostingController(rootView: page)
                    window.isHidden = false
                    let count = styles.count * words.count
                    let deadline = Date().addingTimeInterval(5)
                    while min(shown.of.count, alone.of.count) < count, Date() < deadline { try await Task.sleep(for: .milliseconds(5)) }
                    window.isHidden = true
                    XCTAssertEqual(alone.of.count, count)
                    for (what, own) in alone.of {
                        let its = try XCTUnwrap(shown.of[what], what)
                        XCTAssertEqual(its.width, own.width, accuracy: 0.5, "\(what) (\(language.rawValue), \(size), \(scale)x)")
                        XCTAssertEqual(its.height, own.height, accuracy: 0.5, "\(what) (\(language.rawValue), \(size), \(scale)x)")
                    }
                }
            }
        }
    }
}

import SwiftUI
import XCTest
@testable import EternalMonitor

/// From the launch screen to the welcome screen without a seam.
@MainActor
final class LaunchMarkTests: XCTestCase {
    private func components(_ color: UIColor) -> [CGFloat] {
        var (red, green, blue, alpha): (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 0)
        color.getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        return [red, green, blue, alpha]
    }

    /// iPadOS draws the launch screen by itself: a name that isn't there is
    /// just black.
    func testTheLaunchScreenShowsTheMarkOnTheAppsBackground() throws {
        let screen = try XCTUnwrap(Bundle.main.infoDictionary?["UILaunchScreen"] as? [String: Any])
        XCTAssertEqual(screen["UIImageName"] as? String, LaunchMark.image)
        XCTAssertEqual(screen["UIImageRespectsSafeAreaInsets"] as? Bool, false, "the middle of the window")
        let color = try XCTUnwrap(UIColor(named: XCTUnwrap(screen["UIColorName"] as? String)))
        for (launch, canvas) in zip(components(color), components(UIColor(Theme.canvas))) {
            XCTAssertEqual(launch, canvas, accuracy: 0.001)
        }
        let image = try XCTUnwrap(UIImage(named: LaunchMark.image))
        XCTAssertEqual(image.size, CGSize(width: LaunchMark.size, height: LaunchMark.size))
        // No matte: nothing clips it on the launch screen.
        var corner: [UInt8] = [9, 9, 9, 9]
        let context = try XCTUnwrap(CGContext(data: &corner, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                                              space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        let pixels = try XCTUnwrap(image.cgImage?.cropping(to: CGRect(x: 0, y: 0, width: 1, height: 1)))
        context.clear(CGRect(x: 0, y: 0, width: 1, height: 1))
        context.draw(pixels, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        XCTAssertEqual(context.makeImage()?.dataProvider?.data.map { [UInt8]($0 as Data)[3] }, 0)
    }

    func testTheMarkGoesFromTheMiddleOfTheWindowToItsPlace() {
        for window in [CGRect(x: 0, y: 0, width: 393, height: 852), CGRect(x: 0, y: 0, width: 852, height: 393),
                       CGRect(x: 0, y: 0, width: 1366, height: 1024)] {
            // On the left, and on the right in Arabic.
            for x in [24, window.width - 56] {
                let frame = CGRect(x: x, y: 63, width: 32, height: 32)
                let start = LaunchMark.place(in: frame, window: window, progress: 0)
                XCTAssertEqual(frame.width * start.scale, LaunchMark.size, accuracy: 0.001)
                XCTAssertEqual(frame.midX + start.offset.width, window.midX, accuracy: 0.001)
                XCTAssertEqual(frame.midY + start.offset.height, window.midY, accuracy: 0.001)
                let end = LaunchMark.place(in: frame, window: window, progress: 1)
                XCTAssertEqual(end.scale, 1)
                XCTAssertEqual(end.offset, .zero)
            }
        }
    }

    func testHelloOnlyBelongsToAnUnopenedInstallation() {
        XCTAssertFalse(FirstRun.hasOpenedBefore([:]))
        XCTAssertFalse(FirstRun.hasOpenedBefore(["AppleLanguages": ["es-MX"]]))
        for key in [DiagnosticsUpload.identityKey, ForegroundMarker.key, LanguageStore.defaultsKey, Tour.waitsKey,
                    FirstRun.greetingCompletedKey, "hasReachedComputer", "didSeeOnboarding", "lastHost", "deviceId"] {
            XCTAssertTrue(FirstRun.hasOpenedBefore([key: true]), key)
        }
    }

    func testEveryGreetingHasDistinctStrokesInsideItsBounds() {
        var drawings = Set<String>()
        for language in AppLanguage.allCases {
            let ink = GreetingInk(language)
            XCTAssertTrue(drawings.insert(ink.path.description).inserted, language.rawValue)
            for width: CGFloat in [162, 280, 342, 550] {
                let tablet = CGSize(width: width, height: width / GreetingTablet.aspect)
                let size = GreetingTablet.writingSize(in: tablet)
                XCTAssertLessThan(size.width, tablet.width * 0.9)
                XCTAssertLessThan(size.height, tablet.height * 0.85)
                let word = ink.fitted(to: size)
                XCTAssertGreaterThan(word.width, 0, language.rawValue)
                let bounds = word.path.cgPath.boundingBoxOfPath.insetBy(dx: -word.width / 2, dy: -word.width / 2)
                XCTAssertTrue(CGRect(origin: .zero, size: size).insetBy(dx: -0.01, dy: -0.01).contains(bounds), language.rawValue)
                XCTAssertEqual(bounds.midX, size.width / 2, accuracy: 0.01)
                XCTAssertEqual(bounds.midY, size.height / 2, accuracy: 0.01)
            }
        }
    }

    /// Back, Run setup again and a new language make a new welcome screen.
    /// The app these tests run in has shown its first screen.
    func testOnlyTheFirstScreenComesFromTheLaunchScreen() {
        let shown = expectation(for: NSPredicate { _, _ in MainActor.assumeIsolated { LaunchMark.isOver } }, evaluatedWith: nil)
        wait(for: [shown], timeout: 20)
    }

    /// Info.plist alone registers the fonts.
    func testEveryFontIsThere() {
        XCTAssertEqual(FontRegistry.availablePostScriptNames, Set(AppFontFace.allCases.map(\.postScriptName)))
    }
}

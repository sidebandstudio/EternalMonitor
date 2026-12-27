import UIKit
import XCTest
@testable import EternalMonitor

/// iPadOS shrinks the software keyboard to its accessory bar in two cases:
/// the user taps the Hide Keyboard key, or a hardware keyboard starts
/// typing. Only the first one closes the remote keyboard.
@MainActor
final class KeyboardCollapseTests: XCTestCase {
    /// A key from a hardware keyboard. With no code the relay sends nothing
    /// for it.
    private final class HardwareKey: UIKey {
        private let usage: UIKeyboardHIDUsage
        init(_ usage: UIKeyboardHIDUsage) {
            self.usage = usage
            super.init()
        }
        required init?(coder: NSCoder) { nil }
        override var keyCode: UIKeyboardHIDUsage { usage }
    }

    /// A key press from a hardware keyboard.
    private final class HardwarePress: UIPress {
        private let hardwareKey: UIKey
        init(_ usage: UIKeyboardHIDUsage = .keyboardErrorRollOver) {
            hardwareKey = HardwareKey(usage)
            super.init()
        }
        override var key: UIKey? { hardwareKey }
    }

    private var window: UIWindow!
    private var relay: RelayTouchUIView!
    private var input: RelayKeyboardInputView!
    private var events: [WireInputEvent] = []
    private var dismissals = 0
    /// The simulator's real keyboard is up during these tests, and UIKit
    /// posts its true frames to the default center within milliseconds of
    /// each frame a test posts. The relay hears only this test's frames.
    private let frames = NotificationCenter()

    override func setUp() async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        window = UIWindow(windowScene: scene)
        relay = RelayTouchUIView(frame: window.bounds)
        NotificationCenter.default.removeObserver(relay!, name: UIResponder.keyboardDidChangeFrameNotification, object: nil)
        frames.addObserver(relay!, selector: Selector(("keyboardFrameChanged:")),
            name: UIResponder.keyboardDidChangeFrameNotification, object: nil)
        relay.keyboardSupported = true
        relay.onEvents = { [unowned self] in events += $0 }
        relay.onKeyboardDismiss = { [unowned self] in dismissals += 1 }
        window.addSubview(relay)
        window.makeKeyAndVisible()
        input = try XCTUnwrap(relay.subviews.compactMap { $0 as? RelayKeyboardInputView }.first)
        relay.keyboardVisible = true
        relay.updateKeyboardPresentation()
        XCTAssertTrue(input.isFirstResponder)
    }

    override func tearDown() async throws {
        input.resignFirstResponder()
        window.isHidden = true
        window = nil
    }

    /// Posts a keyboard frame of the given height at the bottom of the screen.
    private func keyboardFrame(height: CGFloat) {
        let screen = window.screen.bounds
        let frame = CGRect(x: 0, y: screen.height - height, width: screen.width, height: height)
        frames.post(name: UIResponder.keyboardDidChangeFrameNotification, object: nil,
            userInfo: [UIResponder.keyboardFrameEndUserInfoKey: frame])
    }

    private var barHeight: CGFloat { input.inputAccessoryView?.bounds.height ?? 0 }

    private func spin(_ seconds: TimeInterval) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
    }

    /// Waits until a Hide deferred by a collapse posted before now has run,
    /// and the dismissal it queues on the main queue with it. A wall-clock
    /// spin can end between the two on a loaded runner. The marker is due
    /// after the relay's 0.1 s deferral with a margin, so it runs after the
    /// Hide; its own async then runs after the dismissal queued by the Hide.
    private func settle() {
        let settled = expectation(description: "a deferred Hide and its dismissal ran")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
            DispatchQueue.main.async { settled.fulfill() }
        }
        wait(for: [settled], timeout: 30)
    }

    /// The panel opens over a held key, a held modifier and the on-screen
    /// keyboard: the PC hears that they are up, and the keyboard is still
    /// wanted when the panel closes.
    func testThePanelReleasesEveryKeyAndKeepsTheKeyboardWanted() {
        relay.toggleRemoteModifier(0xE0)
        relay.pressesBegan([HardwarePress(.keyboardA)], with: nil)
        relay.pressesBegan([HardwarePress(.keyboardLeftShift)], with: nil)
        func held() -> Set<UInt16> {
            events.filter { $0.kind == 4 }.reduce(into: []) { held, event in
                if event.phase == 0 { held.insert(event.keycode) } else { held.remove(event.keycode) }
            }
        }
        XCTAssertTrue(held().isSuperset(of: [0x04, 0xE1]), "\(held())")
        relay.active = false
        XCTAssertEqual(held(), [])
        settle()
        XCTAssertEqual(dismissals, 0, "it waits for the panel")
        XCTAssertFalse(input.isFirstResponder)
        // Nothing reaches the PC while the panel has the keys.
        let before = events.count
        relay.pressesBegan([HardwarePress(.keyboardB)], with: nil)
        relay.insertRemoteText("b")
        XCTAssertEqual(events.count, before)
        relay.active = true
        relay.keyboardVisible = true
        relay.updateKeyboardPresentation()
        XCTAssertTrue(input.isFirstResponder)
        relay.pressesBegan([HardwarePress(.keyboardB)], with: nil)
        XCTAssertEqual(held(), [0x05])
    }

    /// The panel takes the keys in the same update in which the picture gives
    /// them up, whichever comes first, and gives them back when it closes.
    func testTheOpenPanelHasTheHardwareKeyboard() {
        let keys = PanelKeys.Catcher()
        window.addSubview(keys)
        var pressed: [PanelKey] = []
        keys.pressed = { pressed.append($0) }
        keys.active = true
        relay.active = false
        settle()
        XCTAssertTrue(keys.isFirstResponder)
        for key: UIKeyboardHIDUsage in [.keyboardDownArrow, .keyboardTab, .keyboardReturnOrEnter, .keyboardSpacebar, .keyboardA, .keyboardEscape] {
            keys.pressesBegan([HardwarePress(key)], with: nil)
        }
        XCTAssertEqual(pressed, [.down, .next, .press, .press, .close])
        keys.active = false
        relay.active = true
        relay.keyboardVisible = true
        relay.updateKeyboardPresentation()
        settle()
        XCTAssertFalse(keys.isFirstResponder)
        XCTAssertTrue(input.isFirstResponder)
    }

    func testHideKeyboardKeyStillCloses() {
        keyboardFrame(height: 400)
        keyboardFrame(height: barHeight)
        settle()
        XCTAssertFalse(input.isFirstResponder)
        XCTAssertFalse(relay.keyboardVisible)
        XCTAssertEqual(dismissals, 1)
    }

    func testHardwareKeyCollapseKeepsTheKeyboard() {
        keyboardFrame(height: 400)
        relay.pressesBegan([HardwarePress()], with: nil)
        keyboardFrame(height: barHeight)
        settle()
        XCTAssertTrue(input.isFirstResponder, "The bar must stay, as with a keyboard attached from the start")
        XCTAssertTrue(relay.keyboardVisible)
        XCTAssertEqual(dismissals, 0)
        // A key straight after the collapse still reaches the PC.
        input.insertText("\n")
        XCTAssertTrue(events.contains { $0.kind == 4 && $0.phase == 0 && $0.keycode == 0x28 }, "Enter was lost")

        // The user brings the software keyboard back, then hides it.
        keyboardFrame(height: 400)
        keyboardFrame(height: barHeight)
        settle()
        XCTAssertFalse(input.isFirstResponder)
        XCTAssertEqual(dismissals, 1)
    }

    func testAnOldHardwareKeyDoesNotStopHideKeyboard() {
        keyboardFrame(height: 400)
        relay.pressesBegan([HardwarePress()], with: nil)
        spin(1.2)
        keyboardFrame(height: barHeight)
        settle()
        XCTAssertFalse(input.isFirstResponder)
        XCTAssertEqual(dismissals, 1)
    }

    /// Only a key that types counts, so a modifier held near Hide Keyboard
    /// doesn't stop it.
    func testHideKeyboardJustAfterAModifierStillCloses() {
        keyboardFrame(height: 400)
        let shift = HardwarePress(.keyboardLeftShift)
        XCTAssertEqual(shift.key?.keyCode, .keyboardLeftShift)
        relay.pressesBegan([shift], with: nil)
        keyboardFrame(height: barHeight)
        settle()
        XCTAssertFalse(input.isFirstResponder)
        XCTAssertFalse(relay.keyboardVisible)
        XCTAssertEqual(dismissals, 1)
    }

    /// A key's collapse follows it within milliseconds. One that didn't
    /// collapse the keyboard doesn't stop Hide Keyboard a moment later.
    func testHideKeyboardSoonAfterAKeyStillCloses() {
        keyboardFrame(height: 400)
        relay.pressesBegan([HardwarePress(.keyboardA)], with: nil)
        spin(0.5)
        keyboardFrame(height: barHeight)
        settle()
        XCTAssertFalse(input.isFirstResponder)
        XCTAssertFalse(relay.keyboardVisible)
        XCTAssertEqual(dismissals, 1)
    }

    /// The simulators often post the collapse a few milliseconds before the
    /// key press that caused it reaches the app.
    func testAKeyJustAfterTheCollapseKeepsTheKeyboard() {
        keyboardFrame(height: 400)
        keyboardFrame(height: barHeight)
        relay.pressesBegan([HardwarePress(.keyboardA)], with: nil)
        settle()
        XCTAssertTrue(input.isFirstResponder)
        XCTAssertTrue(relay.keyboardVisible)
        XCTAssertEqual(dismissals, 0)

        keyboardFrame(height: 400)
        keyboardFrame(height: barHeight)
        settle()
        XCTAssertFalse(input.isFirstResponder)
        XCTAssertEqual(dismissals, 1)
    }

    /// A Hide still waiting when the keyboard shows again belongs to the old
    /// keyboard and must not close the new one.
    func testAKeyboardShownAgainOutlivesTheOldHide() {
        keyboardFrame(height: 400)
        keyboardFrame(height: barHeight)
        keyboardFrame(height: 400)
        settle()
        XCTAssertTrue(input.isFirstResponder)
        XCTAssertTrue(relay.keyboardVisible)
        XCTAssertEqual(dismissals, 0)
    }

    /// Only the newest collapse can finish Hide Keyboard, so a key that
    /// explains it keeps the keyboard.
    func testAKeyAfterTwoCollapsesKeepsTheKeyboard() {
        keyboardFrame(height: 400)
        keyboardFrame(height: barHeight)
        keyboardFrame(height: 400)
        keyboardFrame(height: barHeight)
        relay.pressesBegan([HardwarePress(.keyboardA)], with: nil)
        settle()
        XCTAssertTrue(input.isFirstResponder)
        XCTAssertTrue(relay.keyboardVisible)
        XCTAssertEqual(dismissals, 0)
    }
}

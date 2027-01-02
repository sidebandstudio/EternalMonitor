import SwiftUI
import XCTest
@testable import EternalMonitor

/// A hardware keyboard in the open panel, as its keys arrive there. Nothing is
/// pressed that nobody sees.
@MainActor
final class PanelKeysTests: XCTestCase {
    private var window: UIWindow!
    private var keys: PanelKeys.Catcher!
    private var scroll: UIScrollView!
    private var manager: ConnectionManager!
    private let settings = AppSettings()
    private let model = StreamControlsModel()

    override func setUp() async throws {
        let defaults = ["controls.deckPage", "controlsShowDeck", "controlsFound", "tourWaits", "keepScreenAwake", "playPCaudio", "onlyDeck",
                        "tablet.scale", "allowUSB", "lastHost", "lastPort", "drawingMode", "controlPC"]
            .map { ($0, UserDefaults.standard.object(forKey: $0)) }
        addTeardownBlock { @MainActor in
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
        UserDefaults.standard.set(0, forKey: "controls.deckPage")
        for key in ["controlsShowDeck", "tourWaits", "allowUSB", "drawingMode"] { UserDefaults.standard.set(false, forKey: key) }
        settings.reload()
        settings.keepScreenAwake = true
        manager = ConnectionManager(pairingStore: PairingStore(storage: MemoryPairingStorage()))
        manager.findPCs = { _ in [] }
    }

    override func tearDown() async throws {
        manager.cancel()
        window?.isHidden = true
        window = nil
    }

    // MARK: - The panel

    /// The panel over a picture of `size`, open.
    private func show(_ size: CGSize = CGSize(width: 834, height: 1194), text: DynamicTypeSize = .large, rightToLeft: Bool = false) async throws {
        window = UIWindow(windowScene: try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first))
        window.frame = CGRect(origin: .zero, size: size)
        window.rootViewController = UIHostingController(rootView: StreamControls()
            .environmentObject(manager).environmentObject(settings).environmentObject(model)
            .environment(\.dynamicTypeSize, text)
            .environment(\.layoutDirection, rightToLeft ? .rightToLeft : .leftToRight))
        window.isHidden = false
        try await settle(0.1)
        model.open()
        try await settle()
        keys = try XCTUnwrap(find(PanelKeys.Catcher.self, in: window))
        scroll = try XCTUnwrap(find(UIScrollView.self, in: window))
    }

    /// The panel moves for a quarter of a second at most.
    private func settle(_ seconds: Double = 0.45) async throws { try await Task.sleep(for: .seconds(seconds)) }

    private func find<View: UIView>(_ kind: View.Type, in view: UIView) -> View? {
        (view as? View) ?? view.subviews.lazy.compactMap { self.find(kind, in: $0) }.first
    }

    private func press(_ key: PanelKey) async throws {
        keys.pressed?(key)
        try await settle(0.02)
    }

    /// Tab, until the keyboard is on `control`.
    private func go(to control: ControlPanel.Action, file: StaticString = #filePath, line: UInt = #line) async throws {
        for _ in 0..<60 where model.focus != control { try await press(.next) }
        XCTAssertEqual(model.focus, control, file: file, line: line)
        try await settle()
    }

    /// What Tab goes through, once around.
    private func round(_ key: PanelKey) async throws -> [ControlPanel.Action] {
        model.focus = nil
        var all: [ControlPanel.Action] = []
        for _ in 0..<60 {
            try await press(key)
            guard let focus = model.focus, focus != all.first else { break }
            all.append(focus)
            // The panel scrolls to it.
            try await settle(0.3)
        }
        return all
    }

    // MARK: - Another page

    /// On the microphone, then to the other tab: Space presses nothing of the
    /// page that is gone, also while that still fades.
    func testTheTabBeforeIsPressedNoMore() async throws {
        manager.previewDeck(only: false)
        try await show()
        for wait in [0, 0.1, 0.5] {
            model.page = .deck
            try await settle()
            try await go(to: .deck(2, .middle))
            let used = manager.deck.used
            withAnimation(Motion.fade) { model.page = .tiles }
            try await settle(wait)
            try await press(.press)
            XCTAssertEqual(manager.deck.used, used, "after \(wait) s")
            // The other way round.
            try await go(to: .stayAwake)
            withAnimation(Motion.fade) { model.page = .deck }
            try await settle(wait)
            try await press(.press)
            XCTAssertTrue(settings.keepScreenAwake, "after \(wait) s")
        }
        // What shows takes one press.
        model.page = .tiles
        try await settle()
        try await go(to: .stayAwake)
        try await press(.press)
        XCTAssertFalse(settings.keepScreenAwake)
    }

    /// The same for the Deck's own pages, whoever changes them.
    func testTheDecksPageBeforeIsPressedNoMore() async throws {
        manager.previewDeck(only: false)
        try await show()
        model.page = .deck
        try await settle()
        try await go(to: .deck(2, .middle))
        var used = manager.deck.used
        UserDefaults.standard.set(1, forKey: DeckPanel.pageKey)
        try await press(.press)
        XCTAssertEqual(manager.deck.used, used, "a tap on Page 2")
        try await go(to: .deck(8, .middle))
        used = manager.deck.used
        manager.deck.previewPages(notReady: nil, connected: true, mac: false, answers: true, keys: "one")
        try await settle(0.1)
        try await press(.press)
        XCTAssertEqual(manager.deck.used, used, "the computer took the page away")
        try await go(to: .deck(2, .middle))
        try await press(.press)
        XCTAssertEqual(manager.deck.used, used + 1)
    }

    /// Settings and Disconnect are below both tabs, and stay within reach of
    /// the keyboard once the tab before has faded.
    func testWhatBothTabsHaveIsReachedInBoth() async throws {
        manager.previewDeck(only: false)
        try await show()
        for page in [ControlPanel.Page.deck, .tiles, .deck] {
            withAnimation(Motion.fade) { model.page = page }
            try await settle(0.6)
            let there = try await round(.next)
            XCTAssertEqual(Array(there.suffix(2)), [.settings, .disconnect], "\(page)")
            XCTAssertEqual(Array(there.prefix(2)), [.tab(.tiles), .tab(.deck)], "\(page)")
        }
    }

    /// Its own way to Position and back keeps the keyboard's place.
    func testPositionKeepsTheKeyboardsPlace() async throws {
        manager.previewScreen(.secondScreen)
        try await show()
        try await go(to: .position)
        try await press(.press)
        XCTAssertEqual(model.page, .position)
        XCTAssertEqual(model.focus, .side(.right))
        try await settle()
        try await go(to: .done)
        try await press(.press)
        XCTAssertEqual(model.page, .tiles)
        XCTAssertEqual(model.focus, .position)
    }

    // MARK: - Switched off

    /// What the PC can't do now is no place for the keyboard, and gets no key
    /// when it is switched off under it.
    func testWhatIsSwitchedOffIsPassedOver() async throws {
        let host = FakeUDPHost()
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached {
            host.acceptSession(hostCaps: HelloAck.hostCapScreenControls, authToken: Data(repeating: 0, count: 16))
        }.value
        XCTAssertTrue(accepted)
        func hear(modes: UInt8, can: UInt8, seq: UInt32) async throws {
            host.sendScreen(ScreenState(handled: 0, can: can, busy: 0, modes: modes, mode: 1, side: 2, turn: 1, text: 2, fit: 1), seq: seq)
            let deadline = Date().addingTimeInterval(10)
            while manager.screen.state?.modes != modes, Date() < deadline { try await settle(0.01) }
            XCTAssertEqual(manager.screen.state?.modes, modes)
        }
        try await hear(modes: 0b1110, can: 0x3E, seq: 10)
        try await show()
        let all = try await round(.next)
        XCTAssertTrue(Set(all).isSuperset(of: [.mode(.mirror), .mode(.tablet), .turn, .position]), "\(all)")
        try await go(to: .mode(.tablet))
        // Mode and picture stay.
        try await hear(modes: 0b0110, can: ScreenControls.Kind.mode.bit | ScreenControls.Kind.fit.bit, seq: 11)
        try await settle(0.1)
        try await press(.press)
        XCTAssertFalse(manager.screen.isChanging(.mode))
        for key in [PanelKey.next, .previous] {
            let on = try await round(key)
            XCTAssertTrue(Set(on).isDisjoint(with: [.mode(.tablet), .turn, .position]), "\(on)")
            XCTAssertTrue(on.contains(.mode(.mirror)))
        }
        model.page = .position
        try await settle()
        let sides = try await round(.next)
        XCTAssertEqual(sides, [.done])
    }

    // MARK: - Out of sight

    /// Everything is reached both ways, in reading order, and the panel
    /// scrolls along. On an iPhone on its side Settings and Disconnect stay
    /// below what scrolls.
    func testTheKeyboardReachesEverythingAndThePanelScrollsAlong() async throws {
        let language = LanguageStore.shared.choice
        defer { LanguageStore.shared.choice = language }
        manager.previewDeck(only: false)
        let small = CGSize(width: 375, height: 667), low = CGSize(width: 667, height: 375)
        for (size, text, rightToLeft) in [(small, DynamicTypeSize.accessibility5, false), (small, .accessibility5, true), (low, .large, false)] {
            let what = "\(size) \(rightToLeft)"
            LanguageStore.shared.choice = rightToLeft ? .ar : .en
            try await show(size, text: text, rightToLeft: rightToLeft)
            XCTAssertGreaterThan(scroll.contentSize.height, scroll.bounds.height + 40, what)
            XCTAssertEqual(scroll.contentOffset.y, 0, accuracy: 1, what)
            // Up from nowhere is the last one, and there it is.
            try await press(.previous)
            XCTAssertEqual(model.focus, .disconnect, what)
            try await settle()
            if size == low, DeviceNoun.isPhone { XCTAssertEqual(scroll.contentOffset.y, 0, accuracy: 1, what) } else { XCTAssertGreaterThan(scroll.contentOffset.y, 100, what) }
            let there = try await round(.next), back = try await round(.previous)
            XCTAssertEqual(there, back.reversed(), what)
            XCTAssertEqual(there.count, Set(there).count, what)
            XCTAssertEqual(Array(there.suffix(2)), [.settings, .disconnect], what)
            XCTAssertTrue(Set(there).isSuperset(of: [.tab(.deck), .mode(.secondScreen), .mode(.tablet), .fit, .stayAwake]), "\(what) \(there)")
            // The arrows stop at the last one.
            for _ in 0..<30 { try await press(.down) }
            XCTAssertTrue([.settings, .disconnect].contains(model.focus), "\(what) \(String(describing: model.focus))")
            model.close()
            window.isHidden = true
            try await settle()
        }
    }

    /// Scrolled away with a finger, the control the keyboard is on comes back
    /// first. Only the next press is meant for it.
    func testSpaceShowsWhatWasScrolledAway() async throws {
        manager.previewDeck(only: false)
        try await show(CGSize(width: 375, height: 667), text: .accessibility5)
        try await go(to: .stayAwake)
        XCTAssertGreaterThan(scroll.contentOffset.y, 100)
        scroll.setContentOffset(.zero, animated: false)
        try await settle(0.1)
        try await press(.press)
        XCTAssertTrue(settings.keepScreenAwake)
        XCTAssertEqual(model.focus, .stayAwake)
        try await settle()
        XCTAssertGreaterThan(scroll.contentOffset.y, 100)
        try await press(.press)
        XCTAssertFalse(settings.keepScreenAwake)

        // A slider moves with the arrows.
        UserDefaults.standard.set(0.5, forKey: "tablet.scale")
        model.page = .area
        try await settle()
        try await go(to: .slider(.size))
        try await press(.right)
        XCTAssertEqual(UserDefaults.standard.double(forKey: "tablet.scale"), 0.55, accuracy: 0.001)
        for away in [CGFloat.zero, scroll.contentSize.height - scroll.bounds.height] {
            scroll.setContentOffset(CGPoint(x: 0, y: away), animated: false)
            try await settle(0.1)
            let size = UserDefaults.standard.double(forKey: "tablet.scale")
            try await press(.right)
            try await settle()
            let now = UserDefaults.standard.double(forKey: "tablet.scale")
            // From where it is in sight it moves at once.
            if scroll.contentOffset.y == away { XCTAssertGreaterThan(now, size) } else { XCTAssertEqual(now, size) }
        }
    }

    /// The same keyboard steps through a precise area without changing
    /// the pad on the glass. A full-height target has no vertical travel.
    func testPreciseMonitorAreaWithKeyboard() async throws {
        manager.previewDeck(only: false)
        UserDefaults.standard.set(0.5, forKey: "tablet.scale")
        try await show(CGSize(width: 375, height: 667), text: .accessibility5)
        model.page = .area
        try await settle()
        try await go(to: .fineArea)
        try await press(.press)
        XCTAssertTrue(model.fineArea)
        try await go(to: .editMonitor(true))
        try await press(.press)
        XCTAssertTrue(model.editingMonitor)
        try await go(to: .slider(.targetWidth))
        try await press(.left)
        XCTAssertEqual(model.tabletTarget.width, 0.999, accuracy: 0.0001)
        try await go(to: .slider(.targetX))
        try await press(.right)
        XCTAssertEqual(model.tabletTarget.horizontal, 0.501, accuracy: 0.0001)
        try await press(.next)
        XCTAssertNotEqual(model.focus, .slider(.targetY))
        XCTAssertEqual(UserDefaults.standard.double(forKey: "tablet.scale"), 0.5)
    }

    /// The panel's lower edge is dark while more follows: a control in there
    /// isn't seen either.
    func testTheDarkEdgeHides() {
        let frames = PanelFrames(), view = UUID()
        frames.window = CGRect(x: 0, y: 14, width: 300, height: 400)
        func hides(_ y: CGFloat, _ height: CGFloat = 60, in place: PanelFrames.Place = .page(.tiles)) -> Bool {
            frames.note(.init(action: .fit, place: place, frame: CGRect(x: 0, y: y, width: 100, height: height), isOn: true), of: view)
            return frames.hides(.fit)
        }
        frames.content = CGRect(x: 0, y: 14, width: 300, height: 900)
        XCTAssertEqual([hides(14), hides(322), hides(330), hides(600), hides(0)], [false, false, true, true, true])
        XCTAssertFalse(hides(600, in: .foot))
        // At the end nothing is dark.
        frames.content = CGRect(x: 0, y: -486, width: 300, height: 900)
        XCTAssertEqual([hides(350), hides(360)], [false, true])
        // One larger than the panel counts by its middle.
        XCTAssertEqual([hides(-20, 500), hides(-400, 500)], [false, true])
        XCTAssertFalse(frames.hides(.sound), "nothing is known about it")
    }

    /// A page that comes back while it still fades is there twice. The one
    /// that leaves takes nothing with it.
    func testAControlOnItsWayOutTakesNothingWithIt() {
        let frames = PanelFrames(), old = UUID(), new = UUID()
        let item = PanelFrames.Item(action: .fit, place: .page(.tiles), frame: CGRect(x: 0, y: 0, width: 10, height: 10), isOn: true)
        frames.note(item, of: old)
        frames.note(.init(action: .fit, place: .page(.tiles), frame: item.frame, isOn: false), of: new)
        XCTAssertEqual(frames.frames(in: [.page(.tiles)]), [:], "the newer one is switched off")
        frames.note(item, of: new)
        frames.note(nil, of: old)
        XCTAssertEqual(frames.frames(in: [.page(.tiles)]), [.fit: item.frame])
        XCTAssertEqual(frames.frames(in: [.page(.deck)]), [:])
    }
}

private final class MemoryPairingStorage: PairingStorage {
    var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

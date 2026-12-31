import SwiftUI
import UIKit

/// Where the panel's controls are, for the keyboard. Written during layout,
/// so it isn't observed.
final class PanelFrames {
    static let space = "panel"

    /// What a control is a part of. While a page fades out its controls are
    /// still in the view, and nothing may press them any more.
    enum Place: Hashable {
        case tour, tabs, page(ControlPanel.Page), deck(UInt32)
        /// Below what scrolls.
        case foot
        var scrolls: Bool { self != .foot && self != .tour }
    }

    struct Item: Equatable {
        let action: ControlPanel.Action
        let place: Place
        let frame: CGRect
        let isOn: Bool
    }

    /// By the view that shows it: two can show the same for a moment, one on
    /// its way out.
    private var items: [UUID: (item: Item, since: Int)] = [:]
    private var count = 0

    /// The part of the panel that scrolls, and all there is to scroll.
    var window = CGRect.zero
    var content = CGRect.zero
    /// Scrolls to a control.
    var reveal: ((ControlPanel.Action) -> Void)?

    func note(_ item: Item?, of view: UUID) {
        count += 1
        items[view] = item.map { ($0, items[view]?.since ?? count) }
    }

    /// The newest last.
    private var sorted: [Item] { items.values.sorted { $0.since < $1.since }.map(\.item) }

    /// What can be pressed in `places`, also out of sight. What stays below
    /// the scrolling part comes after all of it.
    func frames(in places: Set<Place>) -> [ControlPanel.Action: CGRect] {
        let below = max(0, content.maxY - window.maxY)
        return sorted.filter { places.contains($0.place) }.reduce(into: [:]) { frames, item in
            frames[item.action] = item.isOn ? item.frame.offsetBy(dx: 0, dy: item.place.scrolls ? 0 : below) : nil
        }
    }

    /// It is scrolled away, or in the dark at the lower edge.
    func hides(_ action: ControlPanel.Action) -> Bool {
        guard let item = sorted.last(where: { $0.action == action && $0.place.scrolls }) else { return false }
        let end = window.maxY - (content.maxY > window.maxY + MoreBelow.least ? MoreBelow.dark : 0)
        // Of one that never fits, the middle.
        guard item.frame.height <= window.height - 2 * MoreBelow.dark else {
            return item.frame.midY < window.minY || item.frame.midY > end
        }
        return item.frame.minY < window.minY - 1 || item.frame.maxY > end + 1
    }
}

extension EnvironmentValues {
    @Entry var panelPlace = PanelFrames.Place.tour
}

enum PanelKey: Equatable {
    case left, right, up, down, next, previous, press, close
}

enum PanelFocus {
    /// The control the key moves to: the nearest one on that side, what is in
    /// line with the current one first.
    static func after<ID: Hashable>(_ current: ID?, _ key: PanelKey, in frames: [ID: CGRect], rightToLeft: Bool) -> ID? {
        let ordered = frames.sorted { a, b in
            if abs(a.value.midY - b.value.midY) > min(a.value.height, b.value.height) / 2 { return a.value.midY < b.value.midY }
            return rightToLeft ? a.value.midX > b.value.midX : a.value.midX < b.value.midX
        }.map(\.key)
        guard let current, let from = frames[current], let at = ordered.firstIndex(of: current) else {
            return key == .previous ? ordered.last : ordered.first
        }
        switch key {
        case .next: return ordered[(at + 1) % ordered.count]
        case .previous: return ordered[(at + ordered.count - 1) % ordered.count]
        case .press, .close: return current
        case .left, .right, .up, .down: break
        }
        let sideways = key == .left || key == .right
        let forward: CGFloat = key == .right || key == .down ? 1 : -1
        func cost(_ to: CGRect) -> CGFloat? {
            let ahead = forward * (sideways ? to.midX - from.midX : to.midY - from.midY)
            // All of it is on that side, not only its middle.
            let gap = sideways ? max(to.minX - from.maxX, from.minX - to.maxX) : max(to.minY - from.maxY, from.minY - to.maxY)
            guard ahead > 0, gap > -4 else { return nil }
            let apart = sideways ? max(0, max(to.minY - from.maxY, from.minY - to.maxY) + 1)
                : max(0, max(to.minX - from.maxX, from.minX - to.maxX) + 1)
            let offset = sideways ? abs(to.midY - from.midY) : abs(to.midX - from.midX)
            // In the same row or column nothing else competes.
            return ahead + apart * 4 + offset / 4 + (apart > 0 ? 10_000 : 0)
        }
        let near = frames.compactMap { id, frame in cost(frame).map { (id, $0) } }.min { $0.1 < $1.1 }
        // Nothing beside it: the arrows never wrap.
        return near?.0 ?? current
    }
}

/// Takes the hardware keyboard while the panel is open, so no key reaches the
/// PC. The picture takes it back as soon as the panel closes.
struct PanelKeys: UIViewRepresentable {
    let active: Bool
    let pressed: (PanelKey) -> Void

    func makeUIView(context: Context) -> Catcher { Catcher() }

    func updateUIView(_ view: Catcher, context: Context) {
        view.pressed = pressed
        view.active = active
    }

    final class Catcher: UIView {
        var pressed: ((PanelKey) -> Void)?
        var active = false { didSet { if active != oldValue { take() } } }
        override var canBecomeFirstResponder: Bool { active }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            take()
        }

        private func take() {
            guard active else {
                if isFirstResponder { resignFirstResponder() }
                return
            }
            // The picture gives the keys up in this same update. Taken before
            // that, they would be gone again.
            DispatchQueue.main.async { [self] in
                if active, window != nil { becomeFirstResponder() }
            }
        }

        override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            let keys = active ? presses.compactMap { $0.key.flatMap(Self.key) } : []
            if keys.isEmpty { super.pressesBegan(presses, with: event) } else { keys.forEach { pressed?($0) } }
        }

        static func key(_ key: UIKey) -> PanelKey? {
            switch key.keyCode {
            case .keyboardLeftArrow: .left
            case .keyboardRightArrow: .right
            case .keyboardUpArrow: .up
            case .keyboardDownArrow: .down
            case .keyboardTab: key.modifierFlags.contains(.shift) ? .previous : .next
            case .keyboardReturnOrEnter, .keypadEnter, .keyboardSpacebar: .press
            case .keyboardEscape: .close
            default: nil
            }
        }
    }
}

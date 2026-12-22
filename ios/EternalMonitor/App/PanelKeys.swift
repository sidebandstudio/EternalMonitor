import SwiftUI
import UIKit

/// Where the panel's controls are, for the arrow keys. Written during
/// layout, so it isn't observed.
final class PanelFrames {
    static let space = "panel"
    var of: [ControlPanel.Action: CGRect] = [:]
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

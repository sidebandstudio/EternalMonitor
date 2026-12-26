import SwiftUI

/// Tells at once that a finger, the Pencil or a click is on a key. A button in
/// something that scrolls hears of it late, because the touch could be the
/// start of a swipe. The button still does the pressing.
struct KeyTouch: UIViewRepresentable {
    /// Down with the place in the window, and up with nil.
    let changed: (CGPoint?) -> Void

    func makeUIView(context: Context) -> KeyPlace { KeyPlace() }
    func updateUIView(_ place: KeyPlace, context: Context) { place.changed = changed }

    /// Where the key is.
    final class KeyPlace: UIView {
        var changed: (CGPoint?) -> Void = { _ in }
        private weak var watcher: KeyWatcher?

        override init(frame: CGRect) {
            super.init(frame: frame)
            isUserInteractionEnabled = false
            isAccessibilityElement = false
        }

        required init?(coder: NSCoder) { nil }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            watcher?.places.remove(self)
            guard window != nil, let page = sequence(first: self as UIResponder, next: \.next).lazy.compactMap({ $0 as? UIViewController }).first?.view else { return }
            let watcher = page.gestureRecognizers?.lazy.compactMap { $0 as? KeyWatcher }.first ?? {
                let new = KeyWatcher()
                page.addGestureRecognizer(new)
                return new
            }()
            watcher.places.add(self)
            self.watcher = watcher
        }

    }
}

extension UIView {
    /// Not under the edge of what it scrolls in. `point` is in the window.
    func isSeen(at point: CGPoint) -> Bool {
        guard window != nil, bounds.contains(convert(point, from: nil)) else { return false }
        return scrolls.allSatisfy { $0.bounds.contains($0.convert(point, from: nil)) }
    }

    var scrolls: [UIScrollView] { sequence(first: self, next: \.superview).compactMap { $0 as? UIScrollView } }
}

/// Watches the touches of a whole page and takes none of them.
final class KeyWatcher: UIGestureRecognizer, UIGestureRecognizerDelegate {
    let places = NSHashTable<KeyTouch.KeyPlace>.weakObjects()
    private var down: [ObjectIdentifier: (place: KeyTouch.KeyPlace, from: CGPoint)] = [:]
    /// From here on it is a swipe.
    private static let slop: CGFloat = 12

    init() {
        super.init(target: nil, action: nil)
        cancelsTouchesInView = false
        delaysTouchesBegan = false
        delaysTouchesEnded = false
        delegate = self
    }

    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool { true }
    override func canPrevent(_ other: UIGestureRecognizer) -> Bool { false }
    override func canBePrevented(by other: UIGestureRecognizer) -> Bool { false }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        for touch in touches {
            let point = touch.location(in: nil)
            // The smallest: a part of a key lies on the key.
            guard let place = places.allObjects.filter({ $0.isSeen(at: point) })
                .min(by: { $0.bounds.width * $0.bounds.height < $1.bounds.width * $1.bounds.height }) else { continue }
            down[ObjectIdentifier(touch)] = (place, point)
            place.changed(point)
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        for touch in touches {
            guard let (place, from) = down[ObjectIdentifier(touch)] else { continue }
            let point = touch.location(in: nil)
            let scrolls = hypot(point.x - from.x, point.y - from.y) > Self.slop && place.scrolls.contains { $0.isDragging }
            if scrolls || !place.isSeen(at: point) { up(touch) }
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) { end(touches) }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) { end(touches) }

    private func end(_ touches: Set<UITouch>) {
        touches.forEach(up)
        // It never recognizes anything, so that it is never in the way.
        if down.isEmpty { state = .failed }
    }

    private func up(_ touch: UITouch) { down.removeValue(forKey: ObjectIdentifier(touch))?.place.changed(nil) }

    override func reset() {
        down.values.forEach { $0.place.changed(nil) }
        down = [:]
    }
}

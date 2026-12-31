import SwiftUI
import UIKit

/// Lies over what the Pencil draws on. It hears the squeeze and the double-tap.
/// While the quick menu is open every touch is its own, to the end, so nothing
/// of the tap that chooses or closes can draw. Otherwise it isn't there.
struct PencilGestures: UIViewRepresentable {
    let menu: QuickMenuModel
    let active: Bool

    func makeUIView(context: Context) -> PencilGestureView { PencilGestureView(menu: menu) }
    func updateUIView(_ view: PencilGestureView, context: Context) { view.active = active }
    static func dismantleUIView(_ view: PencilGestureView, coordinator: ()) { view.menu.close() }
}

final class PencilGestureView: UIView, UIPencilInteractionDelegate {
    let menu: QuickMenuModel
    var active = true { didSet { if !active { menu.close() } } }
    private let system: (PencilGesture) -> UIPencilPreferredAction
    private var touch: UITouch?
    /// The side of a hand is wider.
    private static let widestFinger: CGFloat = 45

    init(menu: QuickMenuModel, system: @escaping (PencilGesture) -> UIPencilPreferredAction = { $0.system }) {
        self.menu = menu
        self.system = system
        super.init(frame: .zero)
        isMultipleTouchEnabled = true
        backgroundColor = .clear
        let interaction = UIPencilInteraction()
        interaction.delegate = self
        addInteraction(interaction)
        // The pad has one too. Which of them hears the tip while the menu is
        // open is up to iPadOS.
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(hovered(_:)))
        hover.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.pencil.rawValue)]
        addGestureRecognizer(hover)
        NotificationCenter.default.addObserver(self, selector: #selector(leave),
            name: UIApplication.willResignActiveNotification, object: nil)
    }

    required init?(coder: NSCoder) { nil }

    // A representable's container can ask whether the point is inside before
    // UIKit looks for the view that will take the touch.
    override func point(inside point: CGPoint, with event: UIEvent?) -> Bool {
        menu.isOpen && super.point(inside: point, with: event)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        // Turned, or its window has another size.
        let screen = convert(bounds.inset(by: safeAreaInsets), to: nil)
        if screen != menu.screen { menu.close() }
        menu.screen = screen
        menu.scale = Self.scale(for: traitCollection.preferredContentSizeCategory)
    }

    static func scale(for text: UIContentSizeCategory) -> CGFloat {
        min(1.5, max(1, UIFontMetrics(forTextStyle: .footnote)
            .scaledValue(for: 13, compatibleWith: UITraitCollection(preferredContentSizeCategory: text)) / 13))
    }

    @objc private func leave() { menu.close() }

    // MARK: The Pencil's own gestures

    /// "Off" in the iPad's settings is off here too.
    func hears(_ gesture: PencilGesture) -> Bool { active && system(gesture) != .ignore }

    @available(iOS 17.5, *)
    func pencilInteraction(_ interaction: UIPencilInteraction, didReceiveTap tap: UIPencilInteraction.Tap) {
        if hears(.doubleTap) { menu.doubleTap(at: tap.hoverPose.map { convert($0.location, to: nil) }) }
    }

    func pencilInteractionDidTap(_ interaction: UIPencilInteraction) {
        // Later versions call the one above.
        if #available(iOS 17.5, *) { return }
        if hears(.doubleTap) { menu.doubleTap(at: nil) }
    }

    @available(iOS 17.5, *)
    func pencilInteraction(_ interaction: UIPencilInteraction, didReceiveSqueeze squeeze: UIPencilInteraction.Squeeze) {
        guard hears(.squeeze) else {
            // If the system setting changed during a hold, still release it.
            menu.squeeze(.cancelled, at: nil)
            return
        }
        let tip = squeeze.hoverPose.map { convert($0.location, to: nil) }
        switch squeeze.phase {
        case .began: menu.squeeze(.began, at: tip)
        case .changed: menu.squeeze(.changed, at: tip)
        case .ended: menu.squeeze(.ended, at: tip)
        case .cancelled: menu.squeeze(.cancelled, at: tip)
        @unknown default: menu.squeeze(.cancelled, at: tip)
        }
    }

    // MARK: Touches, while it is open

    @objc private func hovered(_ gesture: UIHoverGestureRecognizer) {
        if gesture.state == .began || gesture.state == .changed { menu.hover(at: gesture.location(in: nil)) }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        // The tip first, also when a hand comes down with it.
        for touch in touches.sorted(by: { a, _ in a.type == .pencil }) {
            let isFinger = touch.type != .pencil
            guard self.touch == nil || !isFinger, !isFinger || touch.majorRadius < Self.widestFinger else { continue }
            self.touch = touch
            menu.down(at: touch.location(in: nil), isFinger: isFinger)
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let touch, touches.contains(touch) { menu.move(to: touch.location(in: nil)) }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch, touches.contains(touch) else { return }
        self.touch = nil
        menu.up(at: touch.location(in: nil))
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch, touches.contains(touch) else { return }
        self.touch = nil
        menu.cancelTouch()
    }
}

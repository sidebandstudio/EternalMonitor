import GameController
import SwiftUI
import UIKit

/// Whether the bar at the top of the picture is there. Settings can hide it,
/// and nobody is ever left without a way to the panel: a finger held in its
/// place opens it, and so does `key` on a keyboard. The app says so once
/// before the bar goes for the first time.
enum HandleShows: Equatable {
    case bar
    /// With what to do once it is gone.
    case lastTime
    case hidden

    /// `opened`: the panel was open before, so the bar is known. `settled`:
    /// the picture has been there for a moment. `assisted`: VoiceOver or
    /// Switch Control goes from one thing to the next and can't hold a place.
    static func now(hides: Bool, told: Bool, opened: Bool, settled: Bool, assisted: Bool) -> Self {
        guard hides, opened, settled, !assisted else { return .bar }
        return told ? .hidden : .lastTime
    }

    static let toldKey = "controlsHiddenTold"
    /// How long the bar is there at the start, so its place is seen again.
    static let settles: TimeInterval = 3
    static let key = "⌃⌥⌘↓"
}

enum Keyboards {
    /// A keyboard with keys is connected.
    static var isThere: Bool { GCKeyboard.coalesced != nil }
}

/// The last thing under the bar before it is hidden for the first time.
struct HandleGoes: View {
    let done: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(L("This bar is hidden from now on. To open the controls, hold a finger here."))
                    .font(.app(16, .semibold, relativeTo: .callout))
                if Keyboards.isThere {
                    Text(L("On a keyboard, press \(HandleShows.key)."))
                        .font(.app(15, relativeTo: .callout))
                }
            }
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("display.handleGoes")
            Button(action: done) {
                Text(L("OK"))
                    .font(.app(16, .semibold, relativeTo: .callout))
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .background(RoundedRectangle(cornerRadius: 11, style: .continuous).fill(Theme.onAccent.opacity(0.12)))
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("display.handleGoes.ok")
        }
        .foregroundStyle(Theme.onAccent)
        .padding(14)
        .frame(maxWidth: 330)
        .background(RoundedRectangle(cornerRadius: 16, style: .continuous).fill(Theme.accent))
        .background(alignment: .top) {
            RoundedRectangle(cornerRadius: 3).fill(Theme.accent)
                .frame(width: 14, height: 14).rotationEffect(.degrees(45)).offset(y: -6)
        }
        .dynamicTypeSize(...(DeviceNoun.isPhone ? .xxxLarge : .accessibility3))
    }
}

/// A finger held here opens the panel. The picture under it gets every other
/// touch, and this one is taken back from it.
struct HandleHold: UIViewRepresentable {
    static let size = CGSize(width: 120, height: 56)
    /// Sooner than the right click it would be on the PC.
    static let seconds = TimeInterval(TouchRelayMachine.holdRightClickUs) / 1_000_000 - 0.1

    let held: () -> Void

    func makeUIView(context: Context) -> Place { Place() }
    func updateUIView(_ view: Place, context: Context) { view.held = held }

    final class Place: UIView, UIGestureRecognizerDelegate {
        var held: (() -> Void)?
        private lazy var hold: OneFingerHold = {
            let hold = OneFingerHold(target: self, action: #selector(holds(_:)))
            hold.minimumPressDuration = HandleHold.seconds
            hold.delegate = self
            // A Pencil draws here.
            hold.allowedTouchTypes = [UITouch.TouchType.direct, .indirectPointer].map { NSNumber(value: $0.rawValue) }
            return hold
        }()

        init() {
            super.init(frame: .zero)
            isUserInteractionEnabled = false
        }

        @available(*, unavailable) required init?(coder: NSCoder) { nil }

        override func willMove(toWindow window: UIWindow?) {
            super.willMove(toWindow: window)
            hold.view?.removeGestureRecognizer(hold)
            window?.addGestureRecognizer(hold)
        }

        @objc private func holds(_ hold: UILongPressGestureRecognizer) { if hold.state == .began { held?() } }

        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            bounds.contains(touch.location(in: self))
        }
        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool { true }
    }

    /// Not while anything else is on the glass: a drawing hand rests on it.
    private final class OneFingerHold: UILongPressGestureRecognizer {
        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesBegan(touches, with: event)
            if (event.allTouches ?? touches).filter({ $0.phase != .ended && $0.phase != .cancelled }).count > 1 { state = .failed }
        }
    }
}

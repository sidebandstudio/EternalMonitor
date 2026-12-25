#if DEBUG
import SwiftUI

/// Debug builds only: a Pencil for the quick menu, because no simulator has
/// one. `EM_UI_PENCIL` says what it does, step by step, and it goes into the
/// same code as a real one's. Places are fractions of the pad.
///
/// `over 0.5,0.5` the tip is there, `go 0.6,0.4,200` it moves there in 200 ms,
/// `squeeze`, `let-go` and `cancel` are the squeeze, `tap 0.5,0.5` touches the
/// glass and `line 0.5,0.5,0.7,0.6,300` draws on it, `wait 500` waits. Steps
/// are separated by `;`, and `again` starts over.
@MainActor
enum PencilPlayer {
    private static let script = ProcessInfo.processInfo.environment["EM_UI_PENCIL"]
    private static var player: Task<Void, Never>?

    final class Shown: ObservableObject {
        @Published var tip: CGPoint?
        @Published var isDown = false
        @Published var isSqueezed = false
    }
    static let shown = Shown()

    static func prepare(_ menu: QuickMenuModel) {
        let number = ProcessInfo.processInfo.environment["EM_UI_PENCIL_PLACES"].flatMap(Int.init) ?? 6
        let own: [(String, String)] = switch LanguageStore.shared.current {
        case .de: [("Pinsel", "brush"), ("Wiederholen", "redo"), ("Größerer Pinsel", "bigger"), ("Radiergummi", "eraser"),
                   ("Kleinerer Pinsel", "smaller"), ("Rückgängig", "undo"), ("Rechtsklick", "right_click"), ("Speichern", "save")]
        case .ar: [("الفرشاة", "brush"), ("إعادة", "redo"), ("فرشاة أكبر", "bigger"), ("الممحاة", "eraser"),
                   ("فرشاة أصغر", "smaller"), ("تراجع", "undo"), ("نقرة يمنى", "right_click"), ("حفظ", "save")]
        default: [("Brush", "brush"), ("Redo", "redo"), ("Bigger brush", "bigger"), ("Eraser", "eraser"),
                  ("Smaller brush", "smaller"), ("Undo", "undo"), ("Right-click", "right_click"), ("Save", "save")]
        }
        menu.places = own.prefix(number).enumerated().map { .init(id: UInt32($0.offset), name: $0.element.0, symbol: $0.element.1) }
        menu.run = { place, _ in UITestProbe.shared.ran(place.symbol) }
    }

    static func play(on pad: any PencilPlayed) {
        guard let script, player == nil else { return }
        player = Task { [weak pad] in
            try? await Task.sleep(for: .seconds(2))
            let steps = script.split(separator: ";").map { $0.split(whereSeparator: { " ,".contains($0) }).map(String.init) }
            var at = CGPoint(x: 0.5, y: 0.5)
            repeat {
                for step in steps {
                    guard let pad, let name = step.first else { return }
                    let numbers = step.dropFirst().compactMap(Double.init)
                    func point(_ first: Int) -> CGPoint { CGPoint(x: numbers[first], y: numbers[first + 1]) }
                    switch name {
                    case "over": at = point(0); pad.play(.over, at)
                    case "go": at = await go(pad, .over, from: at, to: point(0), ms: numbers[2])
                    case "squeeze": shown.isSqueezed = true; pad.menu?.squeeze(.began, at: inWindow(at, pad))
                    case "let-go": shown.isSqueezed = false; pad.menu?.squeeze(.ended, at: inWindow(at, pad))
                    case "cancel": shown.isSqueezed = false; pad.menu?.squeeze(.cancelled, at: nil)
                    case "tap", "line":
                        at = point(0)
                        shown.isDown = true
                        pad.play(.down, at)
                        if name == "line" { at = await go(pad, .drawn, from: at, to: point(2), ms: numbers[4]) }
                        else { try? await Task.sleep(for: .milliseconds(80)) }
                        pad.play(.up, at)
                        shown.isDown = false
                    case "wait": try? await Task.sleep(for: .milliseconds(numbers[0]))
                    default: break
                    }
                }
            } while steps.last == ["again"] && !Task.isCancelled
        }
    }

    static func inWindow(_ at: CGPoint, _ pad: any PencilPlayed) -> CGPoint {
        CGPoint(x: pad.place.minX + at.x * pad.place.width, y: pad.place.minY + at.y * pad.place.height)
    }

    private static func go(_ pad: any PencilPlayed, _ what: PencilStep, from: CGPoint, to: CGPoint, ms: Double) async -> CGPoint {
        let began = ContinuousClock.now
        while true {
            let part = min(1, Double((ContinuousClock.now - began) / .milliseconds(1)) / max(1, ms))
            let eased = part * part * (3 - 2 * part)
            pad.play(what, CGPoint(x: from.x + (to.x - from.x) * eased, y: from.y + (to.y - from.y) * eased))
            if part == 1 { return to }
            try? await Task.sleep(for: .milliseconds(8))
        }
    }

    /// Where it is, for whoever looks at a film.
    struct Tip: View {
        @ObservedObject private var shown = PencilPlayer.shown

        var body: some View {
            GeometryReader { proxy in
                if let tip = shown.tip {
                    Image(systemName: "pencil")
                        .font(.system(size: 34, weight: .light))
                        .foregroundStyle(shown.isSqueezed ? Color.orange : .white)
                        .shadow(color: .black, radius: 3)
                        // Its lower left corner is the tip.
                        .offset(x: 15, y: shown.isDown ? -15 : -20)
                        .position(x: tip.x - proxy.frame(in: .global).minX, y: tip.y - proxy.frame(in: .global).minY)
                }
            }
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        }
    }
}

enum PencilStep { case over, down, drawn, up }

/// A pad the player can draw on.
@MainActor
protocol PencilPlayed: UIView, PencilPad {
    var menu: QuickMenuModel? { get }
    /// `point` is in the pad's own view.
    func play(_ step: PencilStep, on point: CGPoint)
}

extension PencilPlayed {
    fileprivate func play(_ step: PencilStep, _ at: CGPoint) {
        let point = PencilPlayer.inWindow(at, self)
        PencilPlayer.shown.tip = point
        // As `PencilGestureView` gets every touch that begins while it is open.
        if step == .down { PencilTouch.isMenus = menu?.isOpen == true }
        guard step != .over, PencilTouch.isMenus, let menu else { return play(step, on: convert(point, from: nil)) }
        switch step {
        case .down: menu.down(at: point, isFinger: false)
        case .drawn: menu.move(to: point)
        case .up: menu.up(at: point)
        case .over: break
        }
    }
}

@MainActor private enum PencilTouch { static var isMenus = false }
#endif

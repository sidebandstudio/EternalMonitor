#if DEBUG
import SwiftUI

/// Debug builds only: a Pencil for the quick menu, because no simulator has
/// one. `EM_UI_PENCIL` says what it does, step by step, and it goes into the
/// same code as a real one's. Places are fractions of the pad. For the menu,
/// which has a fixed size in points, `go-by` and `tap-by` take offsets in
/// points from the last position of the tip.
///
/// `over 0.5,0.5` the tip is there, `go 0.6,0.4,200` it moves there in 200 ms,
/// `squeeze`, `let-go` and `cancel` are the squeeze, `double` the double-tap, `tap 0.5,0.5` touches the
/// glass and `line 0.5,0.5,0.7,0.6,300` draws on it, `wait 500` waits. Steps
/// are separated by `;`, `checkpoint` records the number of presses so far
/// and `again` starts over.
@MainActor
enum PencilPlayer {
    private static let script = ProcessInfo.processInfo.environment["EM_UI_PENCIL"]
    static var isThere: Bool { script != nil }
    static let holdSupport: UInt32 = ProcessInfo.processInfo.environment["EM_UI_PENCIL_HOLD"] == "1" ? HelloAck.morePencilHold : 0
    private static var player: Task<Void, Never>?

    final class Shown: ObservableObject {
        @Published var tip: CGPoint?
        @Published var isDown = false
        @Published var isSqueezed = false
    }
    static let shown = Shown()

    /// What `EM_UI_PENCIL_PLACES` says: a number of actions, or none for a
    /// computer from before the menu.
    static let computer = PencilsComputer(places: ProcessInfo.processInfo.environment["EM_UI_PENCIL_PLACES"].flatMap(Int.init) ?? 6)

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
                    @MainActor func destination() -> CGPoint {
                        guard name.hasSuffix("-by") else { return point(0) }
                        let size = pad.place.size
                        return CGPoint(x: at.x + numbers[0] / max(1, size.width),
                                       y: at.y + numbers[1] / max(1, size.height))
                    }
                    switch name {
                    case "over": at = point(0); pad.play(.over, at)
                    case "go", "go-by": at = await go(pad, .over, from: at, to: destination(), ms: numbers[2])
                    case "squeeze": shown.isSqueezed = true; pad.menu?.squeeze(.began, at: inWindow(at, pad))
                    case "let-go": shown.isSqueezed = false; pad.menu?.squeeze(.ended, at: inWindow(at, pad))
                    case "cancel": shown.isSqueezed = false; pad.menu?.squeeze(.cancelled, at: nil)
                    case "double": pad.menu?.doubleTap(at: inWindow(at, pad))
                    case "tap", "tap-by", "line":
                        at = destination()
                        shown.isDown = true
                        pad.play(.down, at)
                        if name == "line" { at = await go(pad, .drawn, from: at, to: point(2), ms: numbers[4]) }
                        else { try? await Task.sleep(for: .milliseconds(80)) }
                        pad.play(.up, at)
                        shown.isDown = false
                    case "checkpoint": UITestProbe.shared.pencilCheckpoint()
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

/// The other side of the talk, as `host/src/deck` answers it: the quick menu,
/// what can be in it, and what was pressed.
@MainActor
final class PencilsComputer {
    private typealias Button = [String: Any]
    private var places: [Button]?
    private var looking = true
    private var last = 0
    private var actions: [(id: String, name: String, symbol: String)] {
        DrawingAction.allCases.map { ($0.rawValue, $0.name, $0.rawValue) }
            + [("copy", L("Copy"), "copy"), ("paste", L("Paste"), "paste"), ("save", L("Save"), "save"), ("search", L("Search"), "search")]
    }
    private static let first = ["brush", "redo", "bigger", "eraser", "smaller", "undo", "right_click", "save"]

    init(places: Int) {
        if places > 0 { self.places = Self.first.prefix(places).map { button($0) } }
    }

    private func button(_ id: String) -> Button {
        last += 1
        let action = actions.first { $0.id == id }
        return ["id": last, "form": "button", "name": action?.name ?? id, "symbol": action?.symbol ?? "keys", "does": action?.name ?? id]
    }

    func talk(to deck: DeckModel) {
        deck.start(with: "STUDIO-PC", hasPencil: true) { [weak self, weak deck] message in
            guard let self, let object = try? JSONSerialization.jsonObject(with: message) as? [String: [String: Any]] else { return }
            let answers = object.flatMap { self.answers($0, $1) }
            Task { @MainActor in
                for answer in answers { deck?.hear((try? JSONSerialization.data(withJSONObject: answer)) ?? Data()) }
            }
        }
    }

    private var pages: [String: Any] {
        var said: [String: Any] = ["computer": "STUDIO-PC", "pages": [Any](), "undo": false]
        if let places { said["pencil"] = ["places": places] }
        return ["pages": said]
    }

    private func answers(_ name: String, _ said: [String: Any]) -> [[String: Any]] {
        func done(_ says: String? = nil) -> [String: Any] {
            ["done": ["n": said["n"] ?? 0, "ok": says == nil, "says": says as Any? ?? NSNull()]]
        }
        switch name {
        case "hello":
            looking = true
            return [pages, ["pc": ["ready": true]]]
        case "look":
            looking = said["on"] as? Bool == true
            return looking ? [pages] : []
        case "press":
            guard let place = places?.first(where: { $0["id"] as? Int == said["button"] as? Int }) else { return [done("Gone")] }
            UITestProbe.shared.ran(place["symbol"] as? String ?? "")
            return [done()]
        case "draw":
            UITestProbe.shared.ran("one:\(said["what"] ?? "")")
            return [done()]
        case "find":
            guard looking else { return [] }
            func group(_ id: String, _ name: String, _ of: some Sequence<(id: String, name: String, symbol: String)>) -> [String: Any] {
                ["id": id, "name": name, "searching": false, "offers": of.map { ["id": $0.id, "name": $0.name, "symbol": $0.symbol] }]
            }
            return [["offers": ["n": said["n"] ?? 0, "groups": [group("drawing", "Drawing tools", actions.prefix(7)),
                                                                group("shortcuts", "Shortcuts", actions.dropFirst(7))]]]]
        case "change":
            guard let wish = (said["do"] as? [String: Any])?["pencil"], var places else { return [done("Unknown")] }
            let (what, how) = (wish as? [String: [String: Any]])?.first ?? ("reset", [:])
            let at = places.firstIndex { $0["id"] as? Int == how["place"] as? Int }
            let new = how["offer"] as? String ?? (how["keys"] as? [String: Any])?["key"] as? String ?? ""
            switch what {
            case "add": places.insert(button(new), at: min(how["at"] as? Int ?? 0, places.count))
            case "set": if let at { places[at] = button(new) }
            case "remove": if let at { places.remove(at: at) }
            case "move": if let at { let moved = places.remove(at: at); places.insert(moved, at: min(how["at"] as? Int ?? 0, places.count)) }
            default: places = Self.first.prefix(6).map { button($0) }
            }
            self.places = places
            return looking ? [pages, done()] : [done()]
        default: return []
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

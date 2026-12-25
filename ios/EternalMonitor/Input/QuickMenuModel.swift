import SwiftUI

/// What the Pencil draws on: the graphics tablet or the computer's picture.
@MainActor
protocol PencilPad: AnyObject {
    /// In the window, as every place here.
    var place: CGRect { get }
    /// Where the tip was seen last.
    var lastTip: CGPoint? { get }
    /// The tip is on the glass.
    var isDrawing: Bool { get }
    /// The computer hears nothing more of the Pencil until it moves again.
    func leaveComputer()
}

/// The quick menu on the screen: what is in it, where it is, and what comes of
/// it. `QuickMenu` has the rules.
@MainActor
final class QuickMenuModel: ObservableObject {
    struct Place: Identifiable, Equatable {
        let id: UInt32
        var name: String
        var symbol: String
    }

    /// The menu as it is drawn. It stays while the menu leaves.
    struct Ring: Equatable {
        var places: [Place]
        var shape: QuickMenuShape
        var middle: CGPoint
        var start: CGPoint
        var isOpen = true
        var over: Int?
        /// The tip has left the middle, or the squeeze has ended.
        var showsWayOut = false
        /// The action that ran.
        var ran: Int?
    }

    @Published private(set) var ring: Ring?
    var places: [Place] = []
    /// Runs an action. `at` is where the tip was when the menu opened.
    var run: (_ place: Place, _ at: CGPoint) -> Void = { _, _ in }
    weak var pad: PencilPad?
    /// Where the menu can be when the pad is smaller than it is.
    var screen = CGRect.zero
    /// The menu grows with the text.
    var scale: CGFloat = 1

    private var menu = QuickMenu()
    private var leaving: Task<Void, Never>?
    /// Longer than it takes to leave.
    private static let secondsToLeave = 0.5
    private let clock: () -> TimeInterval

    init(clock: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.clock = clock
    }

    /// While it is, the computer gets nothing from the Pencil.
    var isOpen: Bool { menu.isOpen }

    enum Squeeze { case began, changed, ended, cancelled }

    func squeeze(_ phase: Squeeze, at tip: CGPoint?) {
        switch phase {
        case .began:
            if menu.isOpen { close() } else { open(at: tip, held: true) }
        case .changed:
            if let tip { hover(at: tip) }
        case .ended:
            guard menu.phase == .held else { return }
            if let tip { hover(at: tip) }
            finish(change { $0.release(time: clock()) })
        case .cancelled:
            if menu.phase == .held { close() }
        }
    }

    /// Opens it for a tap, or closes it.
    func toggle(at tip: CGPoint?) {
        if menu.isOpen { close() } else { open(at: tip, held: false) }
    }

    private func open(at tip: CGPoint?, held: Bool) {
        guard let pad, !pad.isDrawing, places.count >= 1 else { return }
        var shape = QuickMenuShape(count: min(places.count, QuickMenuShape.most))
        let room = shape.fits(in: pad.place.insetBy(dx: Self.margin, dy: Self.margin).size) ? pad.place : screen
        let inside = room.insetBy(dx: Self.margin, dy: Self.margin)
        // Big text makes it bigger, as far as there is room.
        shape.scale = min(scale, max(1, min(inside.width / shape.bounds.width, inside.height / shape.bounds.height)))
        let start = tip ?? pad.lastTip ?? CGPoint(x: pad.place.midX, y: pad.place.midY)
        leaving?.cancel()
        pad.leaveComputer()
        menu.open(shape, at: start, in: inside, held: held, time: clock())
        ring = Ring(places: Array(places.prefix(shape.count)), shape: shape, middle: menu.middle, start: start, showsWayOut: !held)
        Haptics.prepare(.choice)
    }

    private static let margin: CGFloat = 8

    /// Nothing runs.
    func close() {
        guard menu.isOpen else { return }
        change { $0.close() }
    }

    func hover(at point: CGPoint) {
        guard menu.isOpen else { return }
        change(at: point) { $0.hover(at: point, time: clock()) }
    }

    func down(at point: CGPoint, isFinger: Bool) {
        change(at: point) { $0.down(at: point, isFinger: isFinger, time: clock()) }
    }

    func move(to point: CGPoint) { change(at: point) { $0.move(to: point) } }
    func up(at point: CGPoint) { finish(change { $0.up(at: point, time: clock()) }) }
    func cancelTouch() { change { $0.cancelTouch() } }

    /// For VoiceOver and Switch Control, which press an action by its name.
    func choose(_ place: Int) {
        guard menu.isOpen else { return }
        change { $0.close() }
        finish(place)
    }

    private func finish(_ place: Int?) {
        guard let place, let ring, place < ring.places.count else { return }
        self.ring?.ran = place
        Haptics.play(.key, at: ring.start)
        run(ring.places[place], ring.start)
    }

    /// Takes it off the screen once it has left, unless it is open again.
    private func leave() {
        leaving?.cancel()
        leaving = Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.secondsToLeave))
            if !Task.isCancelled { self?.ring = nil }
        }
    }

    /// Changes the rules' state and shows what became of it.
    @discardableResult
    private func change<T>(at point: CGPoint? = nil, _ change: (inout QuickMenu) -> T) -> T {
        let result = change(&menu)
        guard var next = ring else { return result }
        let before = next.over
        next.isOpen = menu.isOpen
        if menu.isOpen {
            next.over = menu.over
            next.showsWayOut = menu.moved || menu.phase == .waiting
        }
        if next != ring { ring = next }
        if !menu.isOpen { leave() }
        if menu.isOpen, let over = next.over, over != before { Haptics.play(.choice, at: point) }
        return result
    }
}

import SwiftUI

/// What the Pencil draws on: the graphics tablet or the computer's picture.
@MainActor
protocol PencilPad: AnyObject {
    /// In the window, as every place here.
    var place: CGRect { get }
    /// Where the tip was seen last.
    var lastTip: CGPoint? { get }
    /// The tip is on the glass, or a squeeze holds something.
    var isDrawing: Bool { get }
    /// The computer hears nothing more of the Pencil until it moves again.
    func leaveComputer()
    /// What the computer calls this place in the window.
    func tip(at point: CGPoint) -> DeckTip?
    /// Holds this down on the computer until `letGo`. `tip` is where the tip
    /// is, if the squeeze says so. `midStroke`: also while the tip is on the
    /// glass. Whether it does.
    func hold(_ hold: PencilHold, at tip: CGPoint?, midStroke: Bool) -> Bool
    /// The squeeze says where the tip is now.
    func holdMoved(to tip: CGPoint)
    /// Whatever is held goes up. Nothing is, most of the time.
    func letGo()
}

/// The quick menu on the screen: what is in it, where it is, and what comes of
/// it. `QuickMenu` has the rules.
@MainActor
final class QuickMenuModel: ObservableObject {
    struct Place: Identifiable, Equatable {
        let id: UInt32
        var name: String
        var symbol: String
        /// A program's own icon.
        var image: UIImage?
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

    /// Why nothing came of a choice, where it was made.
    struct Note: Equatable {
        var text: String
        var at: CGPoint
    }

    @Published private(set) var ring: Ring?
    @Published private(set) var note: Note?
    /// None without a computer that has them: then there is no menu.
    var places: [Place] = [] { didSet { if places.isEmpty, !oldValue.isEmpty { close() } } }
    /// Runs an action. `at` is where the tip was when the menu opened.
    var run: (_ place: Place, _ at: CGPoint) -> Void = { _, _ in }
    /// Runs the one action a gesture was set to.
    var perform: (_ action: DrawingAction, _ at: CGPoint) -> Void = { _, _ in }
    /// It opens or closes.
    var onOpen: (Bool) -> Void = { _ in }
    weak var pad: PencilPad?
    /// Where the menu can be when the pad is smaller than it is.
    var screen = CGRect.zero
    /// The menu grows with the text.
    var scale: CGFloat = 1

    private var menu = QuickMenu()
    private var leaving: Task<Void, Never>?
    private var noting: Task<Void, Never>?
    /// Where the last choice was made.
    private var last: CGPoint?
    /// Longer than it takes to leave.
    private static let secondsToLeave = 0.5
    private let clock: () -> TimeInterval
    private let does: (PencilGesture) -> PencilDoes
    private let holdsMidStroke: () -> Bool

    init(clock: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
         does: @escaping (PencilGesture) -> PencilDoes = { $0.does },
         holdsMidStroke: @escaping () -> Bool = { UserDefaults.standard.bool(forKey: PencilHold.midStrokeKey) }) {
        self.clock = clock
        self.does = does
        self.holdsMidStroke = holdsMidStroke
    }

    /// While it is, the computer gets nothing from the Pencil.
    var isOpen: Bool { menu.isOpen }

    enum Squeeze { case began, changed, ended, cancelled }

    func squeeze(_ phase: Squeeze, at tip: CGPoint?) {
        switch phase {
        case .began: begin(.squeeze, at: tip, held: true)
        case .changed:
            if let tip {
                hover(at: tip)
                pad?.holdMoved(to: tip)
            }
        case .ended:
            pad?.letGo()
            guard menu.phase == .held else { return }
            if let tip { hover(at: tip) }
            finish(change { $0.release(time: clock()) })
        case .cancelled:
            pad?.letGo()
            if menu.phase == .held { close() }
        }
    }

    func doubleTap(at tip: CGPoint?) { begin(.doubleTap, at: tip, held: false) }

    /// While the menu is open, either gesture only closes it.
    private func begin(_ gesture: PencilGesture, at tip: CGPoint?, held: Bool) {
        if menu.isOpen { return close() }
        switch does(gesture) {
        case .menu: open(at: tip, held: held)
        case .nothing: break
        case .hold(let hold):
            guard held, let pad, pad.hold(hold, at: tip, midStroke: holdsMidStroke()) else { return }
            note = nil
            Haptics.play(.key, at: whereItIs(tip, on: pad))
        case .action(let action):
            // Without places the computer has none of this.
            guard let pad, !pad.isDrawing, !places.isEmpty else { return }
            let at = whereItIs(tip, on: pad)
            note = nil
            last = at
            Haptics.play(.key, at: at)
            perform(action, at)
        }
    }

    private func whereItIs(_ tip: CGPoint?, on pad: PencilPad) -> CGPoint {
        tip ?? pad.lastTip ?? CGPoint(x: pad.place.midX, y: pad.place.midY)
    }

    private func open(at tip: CGPoint?, held: Bool) {
        guard let pad, !pad.isDrawing, places.count >= 1 else { return }
        var shape = QuickMenuShape(count: min(places.count, QuickMenuShape.most))
        let room = shape.fits(in: pad.place.insetBy(dx: Self.margin, dy: Self.margin).size) ? pad.place : screen
        let inside = room.insetBy(dx: Self.margin, dy: Self.margin)
        // Big text makes it bigger, as far as there is room.
        shape.scale = min(scale, max(1, min(inside.width / shape.bounds.width, inside.height / shape.bounds.height)))
        let start = whereItIs(tip, on: pad)
        leaving?.cancel()
        note = nil
        pad.leaveComputer()
        menu.open(shape, at: start, in: inside, held: held, time: clock())
        ring = Ring(places: Array(places.prefix(shape.count)), shape: shape, middle: menu.middle, start: start, showsWayOut: !held)
        Haptics.prepare(.choice)
        onOpen(true)
    }

    private static let margin: CGFloat = 8

    /// Nothing runs, and nothing stays held.
    func close() {
        pad?.letGo()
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
        last = ring.start
        run(ring.places[place], ring.start)
    }

    /// Says for a moment why nothing came of the last choice.
    func tell(_ why: String) {
        guard let pad else { return }
        note = Note(text: why, at: last ?? CGPoint(x: pad.place.midX, y: pad.place.midY))
        AccessibilityNotification.Announcement(why).post()
        noting?.cancel()
        noting = Task { [weak self] in
            try? await Task.sleep(for: .seconds(DeckModel.secondsToTell))
            if !Task.isCancelled { self?.note = nil }
        }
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
        if next.isOpen, !menu.isOpen { onOpen(false) }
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

import Combine
import SwiftUI

/// Where a button is, or would be.
struct DeckPlace: Equatable {
    var page: UInt32
    /// A sequential index on an automatic page, a cell on a fixed page.
    var at: Int
}

extension [Deck.Page] {
    func place(of button: UInt32) -> DeckPlace? {
        for page in self {
            if let at = page.buttons.firstIndex(where: { $0.id == button }) {
                return DeckPlace(page: page.id, at: page.buttons[at].slot ?? at)
            }
        }
        return nil
    }

    /// The same if there is no such button or page.
    func moving(_ button: UInt32, to place: DeckPlace) -> Self {
        guard let from = self.place(of: button), let old = firstIndex(where: { $0.id == from.page }),
              let new = firstIndex(where: { $0.id == place.page }) else { return self }
        guard let index = self[old].buttons.firstIndex(where: { $0.id == button }) else { return self }
        var pages = self
        var moved = pages[old].buttons.remove(at: index)
        if let grid = pages[new].grid {
            if let other = pages[new].buttons.firstIndex(where: { $0.slot == place.at }) {
                guard old == new else { return self }
                pages[new].buttons[other].slot = moved.slot
            }
            moved.slot = place.at
            pages[new].buttons.append(moved)
            guard grid.holds(pages[new].buttons) else { return self }
            pages[new].buttons.sort { ($0.slot ?? 0) < ($1.slot ?? 0) }
        } else {
            moved.slot = nil
            pages[new].buttons.insert(moved, at: Swift.min(Swift.max(0, place.at), pages[new].buttons.count))
        }
        return pages
    }

    func moveRequest(_ button: UInt32, to place: DeckPlace) -> DeckSaid.Change {
        guard let page = first(where: { $0.id == place.page }), page.grid != nil else {
            return .move(button, page: place.page, at: place.at)
        }
        let other = page.buttons.first { $0.slot == place.at && $0.id != button }
        return .pin(button, page: page.id, slot: place.at, swap: other?.id)
    }
}

/// How a page lies in the room for the keys, from left to right.
struct DeckPlan {
    var page: UInt32
    var widths: [Int]
    var columns: Int
    var cell: CGSize
    var spacing: CGFloat
    var origin = CGPoint.zero

    func frame(of at: Int) -> CGRect {
        let place = DeckFlow.places(widths, columns: columns)[at]
        return frame(slot: place.row * columns + place.column, width: widths[at])
    }

    func frame(slot: Int, width: Int) -> CGRect {
        CGRect(x: origin.x + CGFloat(slot % columns) * (cell.width + spacing), y: origin.y + CGFloat(slot / columns) * (cell.height + spacing),
               width: CGFloat(width) * (cell.width + spacing) - spacing, height: cell.height)
    }
}

/// Every place a button can go to on the pages someone sees, laid out as the
/// page would be with the button there. So where it lands depends on where it
/// is held and on nothing else.
struct DeckPlaces {
    struct Choice: Equatable {
        let place: DeckPlace
        let frame: CGRect
        let cell: CGSize
    }

    let choices: [Choice]

    /// `mirrored`: as wide as the room is, where one reads from right to left.
    init(for button: UInt32, on pages: [Deck.Page], mirrored: CGFloat? = nil, plans: ([Deck.Page]) -> [DeckPlan]) {
        let from = pages.place(of: button)
        choices = plans(pages).flatMap { current -> [Choice] in
            let id = current.page
            if let grid = pages.first(where: { $0.id == id })?.grid {
                guard let width = pages.lazy.flatMap(\.buttons).first(where: { $0.id == button })?.form.width else { return [] }
                return (0..<grid.count).compactMap { slot in
                    let place = DeckPlace(page: id, at: slot)
                    guard pages.moving(button, to: place).place(of: button) == place else { return nil }
                    var frame = current.frame(slot: slot, width: width)
                    if let mirrored { frame.origin.x = mirrored - frame.maxX }
                    return Choice(place: place, frame: frame, cell: current.cell)
                }
            }
            let others = pages.first { $0.id == id }?.buttons.filter { $0.id != button }.count ?? 0
            return (0...others).compactMap { at in
                let place = DeckPlace(page: id, at: at), after = pages.moving(button, to: place)
                guard let page = after.first(where: { $0.id == id }), place == from || DeckFlow.fits(page.buttons.map(\.form)),
                      let plan = plans(after).first(where: { $0.page == id }) else { return nil }
                var frame = plan.frame(of: at)
                if let mirrored { frame.origin.x = mirrored - frame.maxX }
                return Choice(place: place, frame: frame, cell: plan.cell)
            }
        }
    }

    subscript(place: DeckPlace) -> Choice? { choices.first { $0.place == place } }

    /// Between two places it stays at the one it has.
    func nearest(to center: CGPoint, now: DeckPlace) -> Choice? {
        func distance(_ choice: Choice) -> CGFloat { hypot(choice.frame.midX - center.x, choice.frame.midY - center.y) }
        guard let best = choices.min(by: { distance($0) < distance($1) }) else { return nil }
        guard let there = self[now], distance(there) - distance(best) < 0.12 * min(there.cell.width, there.cell.height) else { return best }
        return there
    }
}

/// A button that is held lifts, and the others make room for it as it is
/// moved. Only when it is let go does the computer hear of it.
@MainActor
final class DeckMover: ObservableObject {
    struct Held: Equatable {
        let button: UInt32
        /// Where the computer has it.
        var from: DeckPlace
        /// Where it would land now.
        var to: DeckPlace
    }

    /// What is lifted, drawn over everything else, in the window.
    final class Lifted: ObservableObject {
        @Published var center = CGPoint.zero
        @Published var size = CGSize.zero
        @Published var cell = CGSize.zero
        /// Larger than its place, with a shadow under it.
        @Published var isUp = false
        @Published var isGone = false
    }

    /// The room for the keys, as the view that shows them lays it out.
    struct Room {
        /// The pages someone sees, if they had these buttons.
        var plans: ([Deck.Page]) -> [DeckPlan] = { _ in [] }
        var seen: [UInt32] = []
        /// To the next page or the one before. Nil: all of them are there.
        var turn: ((_ forward: Bool) -> Void)?
        var isMirrored = false
        /// Nothing can be lifted: it is dark, or a sheet is over the keys.
        var isOff = false
    }

    @Published private(set) var held: Held?
    let lifted = Lifted()

    private weak var model: DeckModel?
    private weak var field: DeckField.Field?
    private var room = Room()
    private let spots = NSHashTable<DeckSpot.Spot>.weakObjects()
    private var watching: Set<AnyCancellable> = []

    private var places: DeckPlaces?
    /// Where the finger is in the window, where it was first, and how far the
    /// button's middle is from it.
    private var finger = CGPoint.zero, start = CGPoint.zero, grip = CGSize.zero
    private var hasMoved = false
    private var order: [[UInt32]] = []
    /// It is on its way to its place, and nobody holds it any more.
    private var settling: Task<Void, Never>?
    private var turning: Task<Void, Never>?

    /// Until it lies still.
    static let secondsToSettle = 0.5
    /// How long it is held at the edge until the page turns, and the next one.
    static let secondsToTurn = 0.6, secondsToTurnAgain = 0.9
    /// Closer to the edge than this, or this much of it outside.
    private static let edge: CGFloat = 32, outside: CGFloat = 0.3
    /// Less than this is no move.
    private static let slop: CGFloat = 10

    /// The pages with the held button where it would land.
    func arranged(_ pages: [Deck.Page]) -> [Deck.Page] {
        guard let held else { return pages }
        return pages.moving(held.button, to: held.to)
    }

    /// False for the touch that lifted a button: it presses nothing, however
    /// late the system says that it ended.
    private(set) var takesPresses = true
    private var lifting: Task<Void, Never>?

    /// Another touch than the one that lifted something.
    func newTouch() {
        lifting?.cancel()
        takesPresses = true
    }

    /// `isDown`: whether the touch that lifts the button is still there.
    private func pressNothing(while isDown: @escaping () -> Bool) {
        lifting?.cancel()
        takesPresses = false
        lifting = Task { [weak self] in
            while isDown(), !Task.isCancelled { try? await Task.sleep(for: .milliseconds(100)) }
            // For who presses without touching: VoiceOver, or a keyboard.
            try? await Task.sleep(for: .seconds(1))
            if !Task.isCancelled { self?.takesPresses = true }
        }
    }

    // MARK: Where everything is

    func show(_ model: DeckModel) {
        guard model !== self.model else { return }
        self.model = model
        // The computer went away, or changed the buttons itself.
        watching = [
            model.$isConnected.dropFirst().sink { [weak self] in if !$0 { self?.putBack() } },
            model.$deck.dropFirst().map { $0.pages.map(Self.order) ?? [] }.removeDuplicates().sink { [weak self] order in
                guard let self, self.held != nil, self.settling == nil, order != self.order else { return }
                self.end()
            },
        ]
    }

    func field(_ field: DeckField.Field, is room: Room) {
        let turned = room.seen != self.room.seen
        (self.field, self.room) = (field, room)
        guard turned || room.isOff, held != nil, settling == nil else { return }
        // Not while the view is being drawn.
        Task { @MainActor [weak self] in
            guard let self else { return }
            if self.room.isOff { putBack() } else { look() }
        }
    }

    func leave(_ field: DeckField.Field) {
        guard field === self.field else { return }
        end()
        (self.field, room) = (nil, Room())
    }

    func add(_ spot: DeckSpot.Spot) { spots.add(spot) }

    private func spot(_ kind: DeckSpot.Kind) -> DeckSpot.Spot? { spots.allObjects.first { $0.kind == kind && $0.window != nil } }

    /// How far down the keys of a page begin. A low screen scrolls.
    func top(of page: UInt32) -> CGFloat? {
        guard let field, let grid = spot(.grid(page)) else { return nil }
        return grid.convert(CGPoint.zero, to: field).y
    }

    /// The button there, but for its own parts.
    func button(at point: CGPoint) -> UInt32? {
        guard !room.isOff, model?.isConnected == true else { return nil }
        let there = spots.allObjects.filter { $0.isSeen(at: point) }
        guard !there.contains(where: { $0.kind == .part }) else { return nil }
        return there.lazy.compactMap { if case .button(let id) = $0.kind { id } else { nil } }.first
    }

    // MARK: Holding it

    func lift(_ button: UInt32, at point: CGPoint, while isDown: @escaping () -> Bool = { false }) -> Bool {
        end()
        guard let model, let field, let pages = model.deck.pages, let from = pages.place(of: button) else { return false }
        // First of all: it says how the pages are laid out from now on.
        held = Held(button: button, from: from, to: from)
        let places = places(for: button, on: pages)
        guard let choice = places[from] else {
            held = nil
            return false
        }
        self.places = places
        order = Self.order(pages)
        (finger, start, hasMoved) = (point, point, false)
        let frame = field.convert(choice.frame, to: nil)
        grip = CGSize(width: frame.midX - point.x, height: frame.midY - point.y)
        (lifted.center, lifted.size, lifted.cell, lifted.isGone) = (CGPoint(x: frame.midX, y: frame.midY), frame.size, choice.cell, false)
        withAnimation(Motion.slide) { lifted.isUp = true }
        pressNothing(while: isDown)
        model.touch()
        Haptics.play(.lift, at: point)
        Haptics.prepare(.choice)
        return true
    }

    func drag(to point: CGPoint) {
        guard held != nil, settling == nil else { return }
        finger = point
        if hypot(point.x - start.x, point.y - start.y) > Self.slop { hasMoved = true }
        lifted.center = CGPoint(x: point.x + grip.width, y: point.y + grip.height)
        guard hasMoved else { return }
        land()
        watchTheEdge()
    }

    func letGo() {
        guard let held, let model, settling == nil else { return }
        turning?.cancel()
        guard hasMoved else {
            settle(at: held.from)
            return openMenu(held.button)
        }
        Haptics.play(.drop, at: finger)
        // It is over a page that has no room for it. The computer says so.
        if let places, places.choices.isEmpty, let page = room.seen.first {
            model.change(.move(held.button, page: page, at: 1_000), showsAtOnce: false)
            return back()
        }
        if held.to != held.from {
            self.held?.from = held.to
            order = Self.order((model.deck.pages ?? []).moving(held.button, to: held.to))
            model.change((model.deck.pages ?? []).moveRequest(held.button, to: held.to))
        }
        settle(at: held.to)
    }

    /// Something came in between: it goes back to where it was.
    func putBack() {
        if held != nil, settling == nil { back() }
    }

    /// The room changed. Nothing stays lifted, and nothing slides through it.
    func end() {
        turning?.cancel()
        settling?.cancel()
        (settling, places) = (nil, nil)
        guard held != nil else { return }
        held = nil
        lifted.isUp = false
    }

    private func back() {
        guard let held else { return }
        withAnimation(Motion.slide) { self.held?.to = held.from }
        settle(at: held.from)
    }

    private func settle(at place: DeckPlace) {
        guard let model, let held, let field else { return end() }
        turning?.cancel()
        let pages = (model.deck.pages ?? []).moving(held.button, to: place)
        let choice = places(for: held.button, on: pages)[place]
        withAnimation(Motion.slide) {
            lifted.isUp = false
            if let choice {
                let frame = field.convert(choice.frame, to: nil)
                (lifted.center, lifted.size, lifted.cell) = (CGPoint(x: frame.midX, y: frame.midY), frame.size, choice.cell)
            } else {
                // Its page isn't the one that shows.
                lifted.isGone = true
            }
        }
        settling = Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.secondsToSettle))
            if !Task.isCancelled { withAnimation(Motion.slide) { self?.end() } }
        }
    }

    private static func order(_ pages: [Deck.Page]) -> [[UInt32]] {
        pages.map { page in
            let layout = [page.id, UInt32(page.grid?.columns ?? 0), UInt32(page.grid?.rows ?? 0)]
            return layout + page.buttons.flatMap { [$0.id, UInt32(clamping: $0.slot ?? 0)] }
        }
    }

    private func places(for button: UInt32, on pages: [Deck.Page]) -> DeckPlaces {
        DeckPlaces(for: button, on: pages, mirrored: room.isMirrored ? field?.bounds.width : nil, plans: room.plans)
    }

    /// Another page shows.
    private func look() {
        guard let held, settling == nil, let pages = model?.deck.pages else { return }
        places = places(for: held.button, on: pages)
        land()
    }

    private func land() {
        guard let held, let field, let choice = places?.nearest(to: field.convert(lifted.center, from: nil), now: held.to),
              choice.place != held.to else { return }
        // As large as its place, and held where it was.
        let wide = choice.frame.width / max(1, lifted.size.width), high = choice.frame.height / max(1, lifted.size.height)
        grip = CGSize(width: grip.width * wide, height: grip.height * high)
        withAnimation(Motion.slide) {
            self.held?.to = choice.place
            (lifted.size, lifted.cell) = (choice.frame.size, choice.cell)
            lifted.center = CGPoint(x: finger.x + grip.width, y: finger.y + grip.height)
        }
        Haptics.play(.choice, at: finger)
    }

    /// Held at the edge for a moment, it goes to the next page.
    private func watchTheEdge() {
        guard edgeAhead != nil else {
            turning?.cancel()
            turning = nil
            return
        }
        guard turning == nil else { return }
        turning = Task { [weak self] in
            var wait = Self.secondsToTurn
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(wait))
                guard !Task.isCancelled, let self, let forward = self.edgeAhead else { return }
                self.room.turn?(forward)
                wait = Self.secondsToTurnAgain
            }
        }
    }

    /// Whether it is held at the edge to the next page or the one before.
    private var edgeAhead: Bool? {
        guard room.turn != nil, let field else { return nil }
        let area = field.convert(field.bounds, to: nil), half = lifted.size.width / 2, out = Self.outside * lifted.size.width
        let left = finger.x < min(area.minX + Self.edge, start.x - Self.edge / 2) || lifted.center.x - half < area.minX - out
        let right = finger.x > max(area.maxX - Self.edge, start.x + Self.edge / 2) || lifted.center.x + half > area.maxX + out
        guard left != right else { return nil }
        return right != room.isMirrored
    }

    // MARK: Its menu

    func openMenu(_ button: UInt32) {
        guard let field, let spot = spot(.button(button)) else { return }
        field.open(spot.menu(), at: spot.convert(spot.bounds, to: field))
    }
}

/// What can be done to a button, for a menu and for VoiceOver.
struct DeckMenu {
    struct Item: Identifiable {
        let title: String
        var symbol = ""
        var removes = false
        /// VoiceOver has no menus in its menu, so this goes with them.
        var spoken: String?
        var items: [Item] = []
        var act: () -> Void = {}
        var id: String { spoken ?? title }
    }

    var says = ""
    var items: [Item] = []

    @MainActor var elements: [UIMenuElement] { items.map(Self.element) }

    @MainActor private static func element(_ item: Item) -> UIMenuElement {
        let image = item.symbol.isEmpty ? nil : UIImage(systemName: item.symbol)
        guard item.items.isEmpty else { return UIMenu(title: item.title, image: image, children: item.items.map(element)) }
        return UIAction(title: item.title, image: image, attributes: item.removes ? .destructive : []) { _ in item.act() }
    }

    /// All of them in one row.
    var flat: [Item] { items.flatMap { $0.items.isEmpty ? [$0] : $0.items } }
}

// MARK: - In the window

/// Lies behind the keys and says how much room there is.
struct DeckField: UIViewRepresentable {
    let mover: DeckMover
    let room: DeckMover.Room

    func makeUIView(context: Context) -> Field { Field(mover: mover) }
    func updateUIView(_ field: Field, context: Context) { mover.field(field, is: room) }

    final class Field: UIView {
        private weak var mover: DeckMover?
        private let hold: DeckHold
        private let fingers: DeckFingers
        private var size = CGSize.zero

        init(mover: DeckMover) {
            self.mover = mover
            fingers = DeckFingers(mover: mover)
            hold = DeckHold(mover: mover, fingers: fingers)
            super.init(frame: .zero)
            NotificationCenter.default.addObserver(self, selector: #selector(interrupted), name: UIApplication.willResignActiveNotification, object: nil)
        }

        required init?(coder: NSCoder) { nil }

        /// Only its menu is there to touch.
        override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
            let hit = super.hitTest(point, with: event)
            return hit === self ? nil : hit
        }

        @objc private func interrupted() { hold.stop() }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            for own in [hold, fingers] { own.view?.removeGestureRecognizer(own) }
            fingers.reset()
            guard window != nil else {
                mover?.leave(self)
                return
            }
            // On the whole page: the button's own view can go to another page
            // while it is held.
            let page = sequence(first: self as UIResponder, next: \.next).lazy.compactMap { $0 as? UIViewController }.first?.view
            for own in [hold, fingers] { page?.addGestureRecognizer(own) }
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            guard bounds.size != size else { return }
            // Turned or folded.
            if size != .zero {
                hold.stop()
                mover?.end()
            }
            size = bounds.size
        }

        func open(_ menu: DeckMenu, at frame: CGRect) {
            guard #available(iOS 17.4, *) else { return openSheet(menu, at: frame) }
            subviews.forEach { $0.removeFromSuperview() }
            let button = MenuButton(frame: beside(frame))
            button.menu = UIMenu(title: menu.says, children: menu.elements)
            button.preferredMenuElementOrder = .fixed
            button.showsMenuAsPrimaryAction = true
            button.isAccessibilityElement = false
            addSubview(button)
            button.performPrimaryAction()
        }

        /// Where the menu comes from, so that one sees whose it is: under the
        /// button, above it, or next to one in the middle. The system opens it
        /// to the side with more room, with its middle over this place.
        private func beside(_ frame: CGRect) -> CGRect {
            let place = convert(frame, to: nil), room = window?.bounds ?? .zero, half: CGFloat = 125
            let under = CGRect(x: frame.minX, y: frame.maxY, width: frame.width, height: 1)
            if place.maxY <= room.midY { return under }
            if place.minY >= room.midY { return CGRect(x: frame.minX, y: frame.minY - 1, width: frame.width, height: 1) }
            if room.maxX - place.maxX >= 2 * half + 20 { return CGRect(x: frame.maxX + half, y: frame.minY, width: 1, height: 1) }
            if place.minX - room.minX >= 2 * half + 20 { return CGRect(x: frame.minX - half - 1, y: frame.minY, width: 1, height: 1) }
            return under
        }

        /// Before iOS 17.4 no app can open a menu by itself.
        private func openSheet(_ menu: DeckMenu, at frame: CGRect) {
            let sheet = UIAlertController(title: nil, message: menu.says.isEmpty ? nil : menu.says, preferredStyle: .actionSheet)
            for item in menu.flat {
                sheet.addAction(UIAlertAction(title: item.spoken ?? item.title, style: item.removes ? .destructive : .default) { _ in item.act() })
            }
            sheet.addAction(UIAlertAction(title: L("Cancel"), style: .cancel))
            sheet.popoverPresentationController?.sourceView = self
            sheet.popoverPresentationController?.sourceRect = frame
            sheet.overrideUserInterfaceStyle = .dark
            hold.view?.window?.rootViewController?.present(sheet, animated: true)
        }
    }

    /// Nobody sees it. The menu comes out of it, and it goes with the menu.
    private final class MenuButton: UIButton {
        override func contextMenuInteraction(_ interaction: UIContextMenuInteraction, willEndFor configuration: UIContextMenuConfiguration,
                                             animator: (any UIContextMenuInteractionAnimating)?) {
            super.contextMenuInteraction(interaction, willEndFor: configuration, animator: animator)
            guard let animator else { return removeFromSuperview() }
            animator.addCompletion { [weak self] in self?.removeFromSuperview() }
        }
    }
}

/// Marks where a button, a part of it or a page's keys are.
struct DeckSpot: UIViewRepresentable {
    enum Kind: Equatable {
        case button(UInt32), grid(UInt32)
        /// Has its own use for a finger that stays.
        case part
    }

    let mover: DeckMover
    let kind: Kind
    var menu: () -> DeckMenu = { DeckMenu() }

    func makeUIView(context: Context) -> Spot { Spot() }
    func updateUIView(_ spot: Spot, context: Context) {
        (spot.kind, spot.menu) = (kind, menu)
        mover.add(spot)
    }

    final class Spot: UIView {
        var kind = Kind.part
        var menu: () -> DeckMenu = { DeckMenu() }

        override init(frame: CGRect) {
            super.init(frame: frame)
            isUserInteractionEnabled = false
            isAccessibilityElement = false
        }

        required init?(coder: NSCoder) { nil }
    }
}

/// One finger, the Pencil or a click that stays where it is for a moment, and
/// everything it does then. Until that moment it is a press or a swipe.
final class DeckHold: UIGestureRecognizer {
    private weak var mover: DeckMover?
    private var touch: UITouch?
    private var from = CGPoint.zero
    private var waiting: Task<Void, Never>?

    static let seconds = 0.4
    private static let slop: CGFloat = 10

    private let fingers: DeckFingers

    init(mover: DeckMover, fingers: DeckFingers) {
        self.mover = mover
        self.fingers = fingers
        super.init(target: nil, action: nil)
        delaysTouchesEnded = false
    }

    private var isHolding: Bool { state == .began || state == .changed }

    /// Only a swipe ends it, and only before it began.
    override func canBePrevented(by other: UIGestureRecognizer) -> Bool { !isHolding && other.view is UIScrollView }

    /// Something came in between.
    func stop() {
        waiting?.cancel()
        if isHolding { state = .cancelled } else if state == .possible, touch != nil { state = .failed }
        mover?.putBack()
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        guard touch == nil, touches.count == 1, let first = touches.first else { return stop() }
        from = first.location(in: nil)
        guard let mover, let button = mover.button(at: from) else { return state = .failed }
        touch = first
        if event.buttonMask.contains(.secondary) {
            state = .failed
            return mover.openMenu(button)
        }
        waiting = Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.seconds))
            guard !Task.isCancelled, let self, self.state == .possible, let touch = self.touch else { return }
            self.state = mover.lift(button, at: touch.location(in: nil), while: { [fingers = self.fingers] in fingers.areDown }) ? .began : .failed
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        guard let touch, touches.contains(touch) else { return }
        let point = touch.location(in: nil)
        if isHolding {
            state = .changed
            mover?.drag(to: point)
        } else if hypot(point.x - from.x, point.y - from.y) > Self.slop {
            waiting?.cancel()
            state = .failed
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        waiting?.cancel()
        guard isHolding else { return state = .failed }
        state = .ended
        mover?.letGo()
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) { stop() }

    override func reset() {
        waiting?.cancel()
        touch = nil
        // However it ended: nothing stays lifted.
        mover?.putBack()
    }
}

/// Knows whether a finger is on the page, whatever became of its touch for
/// everything else there. It takes none.
final class DeckFingers: UIGestureRecognizer {
    private weak var mover: DeckMover?
    private var down: Set<ObjectIdentifier> = []
    var areDown: Bool { !down.isEmpty }

    init(mover: DeckMover) {
        self.mover = mover
        super.init(target: nil, action: nil)
        cancelsTouchesInView = false
        delaysTouchesBegan = false
        delaysTouchesEnded = false
    }

    override func canPrevent(_ other: UIGestureRecognizer) -> Bool { false }
    override func canBePrevented(by other: UIGestureRecognizer) -> Bool { false }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        // Nothing else is down, also when the end of an earlier one was missed.
        if event.allTouches?.count == touches.count { down = [] }
        if down.isEmpty { mover?.newTouch() }
        down.formUnion(touches.map(ObjectIdentifier.init))
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) { end(touches) }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) { end(touches) }

    private func end(_ touches: Set<UITouch>) {
        down.subtract(touches.map(ObjectIdentifier.init))
        // It never recognizes anything, so that it is never in the way.
        if down.isEmpty { state = .failed }
    }

    override func reset() { down = [] }
}

// MARK: - What is lifted

/// The lifted button, over everything else that is there.
struct DeckLifted: View {
    @ObservedObject var mover: DeckMover
    @ObservedObject var lifted: DeckMover.Lifted
    @ObservedObject var model: DeckModel
    /// On a screen of its own the buttons are keys.
    let isKeys: Bool
    var editor: DeckEditor?

    @Environment(\.layoutDirection) private var direction
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { room in
            if let held = mover.held, let page = model.deck.pages?.first(where: { $0.buttons.contains { $0.id == held.button } }),
               let at = page.buttons.firstIndex(where: { $0.id == held.button }) {
                let origin = room.frame(in: .global).origin, look = DeckTile.Look(cell: lifted.cell, isKeys: isKeys)
                DeckTile(model: model, mover: mover, button: page.buttons[at], editor: editor, page: page, at: at, look: look,
                         focus: nil, frames: nil, isLifted: true)
                    .dynamicTypeSize(...look.largestText)
                    .environment(\.layoutDirection, direction)
                    .frame(width: lifted.size.width, height: lifted.size.height)
                    .background(RoundedRectangle(cornerRadius: look.radius, style: .continuous).fill(Theme.canvas))
                    .compositingGroup()
                    .shadow(color: .black.opacity(lifted.isUp ? 0.6 : 0), radius: 18, y: 10)
                    .scaleEffect(lifted.isUp && !reduceMotion ? 1.07 : 1)
                    .opacity(lifted.isGone ? 0 : 1)
                    .position(x: lifted.center.x - origin.x, y: lifted.center.y - origin.y)
                    .transition(.identity)
            }
        }
        .environment(\.layoutDirection, .leftToRight)
        .foregroundStyle(Theme.text)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

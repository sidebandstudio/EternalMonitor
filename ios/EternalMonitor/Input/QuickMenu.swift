import CoreGraphics
import Foundation

/// Where the actions of the quick menu are: on a circle, the first one at the
/// top and the others clockwise. The same in every language, because a flick
/// is learned by its direction.
struct QuickMenuShape: Equatable {
    static let fewest = 4, most = 8

    let count: Int
    /// Bigger with bigger text.
    var scale: CGFloat = 1

    var key: CGSize { CGSize(width: 94 * scale, height: 72 * scale) }

    /// As close to the tip as the keys can be without touching each other.
    var radius: CGFloat { (count <= 5 ? 108 : count == 6 ? 116 : count == 7 ? 128 : 142) * scale }

    /// The way out: nothing is chosen this close to the middle.
    static let middle: CGFloat = 30

    /// Farther out a tap is beside the menu.
    var reach: CGFloat { radius + 62 * scale }

    private var step: CGFloat { 2 * .pi / CGFloat(max(1, count)) }

    /// From the middle of the menu.
    func offset(_ place: Int) -> CGPoint {
        let angle = CGFloat(place) * step
        return CGPoint(x: sin(angle) * radius, y: -cos(angle) * radius)
    }

    func frame(_ place: Int, around middle: CGPoint) -> CGRect {
        let offset = offset(place)
        return CGRect(x: middle.x + offset.x - key.width / 2, y: middle.y + offset.y - key.height / 2,
                      width: key.width, height: key.height)
    }

    /// All of it, around its middle.
    var bounds: CGRect {
        (0..<count).reduce(CGRect.null) { $0.union(frame($1, around: .zero)) }
    }

    /// `tip`, or as near to it as leaves the whole menu in `room`.
    func middle(at tip: CGPoint, in room: CGRect) -> CGPoint {
        func inside(_ at: CGFloat, _ low: CGFloat, _ high: CGFloat) -> CGFloat {
            low <= high ? min(high, max(low, at)) : (low + high) / 2
        }
        let all = bounds
        return CGPoint(x: inside(tip.x, room.minX - all.minX, room.maxX - all.maxX),
                       y: inside(tip.y, room.minY - all.minY, room.maxY - all.maxY))
    }

    func fits(in room: CGSize) -> Bool { bounds.width <= room.width && bounds.height <= room.height }

    /// The action in the direction of `point`. `held` stays a little beyond
    /// its border, so that it doesn't flicker there.
    func place(towards point: CGPoint, from middle: CGPoint, held: Int?) -> Int? {
        let x = point.x - middle.x, y = point.y - middle.y
        guard count > 0, hypot(x, y) > Self.middle else { return nil }
        let turns = atan2(x, -y) / step
        if let held, held < count {
            var away = (turns - CGFloat(held)).truncatingRemainder(dividingBy: CGFloat(count))
            if away > CGFloat(count) / 2 { away -= CGFloat(count) }
            if away < -CGFloat(count) / 2 { away += CGFloat(count) }
            if abs(away) < 0.58 { return held }
        }
        return (Int(turns.rounded()) + count) % count
    }
}

/// What the quick menu does, without a screen or a Pencil.
///
/// A squeeze opens it. Let go where it began, it stays open for a tap. Let go
/// over an action, that runs. The way out is always the middle.
struct QuickMenu: Equatable {
    enum Phase { case closed, held, waiting }

    /// Until then a movement is a flick, which counts from where the squeeze
    /// began. Later the person has seen the menu and goes to what is there.
    /// The two differ only near an edge, where the menu has moved in.
    static let flick: TimeInterval = 0.4
    /// A finger that stays longer rests.
    static let tap: TimeInterval = 0.6
    /// A hand that is still moves this much.
    private static let still: CGFloat = 16

    private(set) var phase = Phase.closed
    private(set) var shape = QuickMenuShape(count: 0)
    /// Its middle, and where the tip was when it opened.
    private(set) var middle = CGPoint.zero
    private(set) var start = CGPoint.zero
    /// The action that would run now.
    private(set) var over: Int?
    /// The tip has left the middle, so letting go doesn't leave the menu open.
    private(set) var moved = false

    private var opened: TimeInterval = 0
    /// Where a flick was when it counted last.
    private var flicked: CGPoint?
    private var contact: Contact?

    private struct Contact: Equatable {
        let isFinger: Bool
        let at: CGPoint
        let time: TimeInterval
    }

    var isOpen: Bool { phase != .closed }

    /// `held`: by a squeeze that goes on.
    mutating func open(_ shape: QuickMenuShape, at tip: CGPoint, in room: CGRect, held: Bool, time: TimeInterval) {
        self = QuickMenu()
        guard shape.count > 0 else { return }
        phase = held ? .held : .waiting
        self.shape = shape
        start = tip
        middle = shape.middle(at: tip, in: room)
        opened = time
    }

    mutating func close() {
        phase = .closed
        over = nil
        contact = nil
    }

    /// The tip is over the glass at `point`.
    mutating func hover(at point: CGPoint, time: TimeInterval) {
        switch phase {
        case .closed: return
        case .waiting:
            if contact == nil { over = chosen(at: point) }
        case .held:
            let out = distance(point, start) > QuickMenuShape.middle
            if out { moved = true }
            over = out ? aimed(at: point, time: time) : nil
        }
    }

    /// The squeeze ended. The action it ended on, if any.
    mutating func release(time: TimeInterval) -> Int? {
        guard phase == .held else { return nil }
        guard moved else {
            phase = .waiting
            over = nil
            return nil
        }
        return finish()
    }

    /// The tip or a finger touches the glass.
    mutating func down(at point: CGPoint, isFinger: Bool, time: TimeInterval) {
        switch phase {
        case .closed: return
        case .held:
            // Someone draws. A hand may rest.
            if !isFinger { close() }
        case .waiting:
            // The tip takes over from a finger, never the other way round.
            if let contact, !contact.isFinger || isFinger { return }
            over = chosen(at: point)
            if over == nil, !isFinger { return close() }
            contact = Contact(isFinger: isFinger, at: point, time: time)
        }
    }

    mutating func move(to point: CGPoint) {
        guard phase == .waiting, contact != nil else { return }
        over = chosen(at: point)
    }

    /// It lifts. The action it was on, if any.
    mutating func up(at point: CGPoint, time: TimeInterval) -> Int? {
        guard phase == .waiting, let contact else { return nil }
        move(to: point)
        if over != nil || !contact.isFinger { return finish() }
        self.contact = nil
        // The side of a hand that comes down beside the menu closes nothing.
        let isTap = time - contact.time < Self.tap && distance(point, contact.at) < Self.still
        if isTap { close() }
        return nil
    }

    /// iPadOS took the touch away.
    mutating func cancelTouch() {
        guard contact != nil else { return }
        contact = nil
        over = nil
    }

    private mutating func finish() -> Int? {
        let ran = over
        close()
        return ran
    }

    private func chosen(at point: CGPoint) -> Int? {
        distance(point, middle) <= shape.reach ? shape.place(towards: point, from: middle, held: over) : nil
    }

    private mutating func aimed(at point: CGPoint, time: TimeInterval) -> Int? {
        // The visible middle always cancels, even while a flick near an
        // edge is still measured from the original tip position.
        guard distance(point, middle) > QuickMenuShape.middle else {
            flicked = nil
            return nil
        }
        if middle == start { return shape.place(towards: point, from: start, held: over) }
        // What is under the tip counts, but not the action it began on.
        let under = (0..<shape.count).first { shape.frame($0, around: middle).contains(point) }
        if let under, !shape.frame(under, around: middle).contains(start) { return under }
        if time - opened < Self.flick {
            flicked = point
            return shape.place(towards: point, from: start, held: over)
        }
        if let flicked, distance(point, flicked) < Self.still { return over }
        flicked = nil
        return shape.place(towards: point, from: middle, held: over)
    }

    private func distance(_ a: CGPoint, _ b: CGPoint) -> CGFloat { hypot(a.x - b.x, a.y - b.y) }
}

import UIKit

/// Lines on the pad, for a hand whose eyes are on the PC's monitor. The cells
/// are square and counted from the middle.
enum TabletGrid: String, CaseIterable {
    case off, wide, fine

    var next: Self { self == .off ? .wide : self == .wide ? .fine : .off }

    /// From the middle to the nearer edges.
    private var cells: CGFloat { self == .fine ? 8 : 4 }

    /// How far the lines are from the middle one, to one side.
    func lines(across length: CGFloat, in size: CGSize) -> [CGFloat] {
        let cell = min(size.width, size.height) / 2 / cells
        guard self != .off, cell > 0 else { return [] }
        // One close to the pad's frame would look like a second frame.
        return Array(stride(from: cell, through: length / 2 - cell / 4, by: cell))
    }
}

/// What was drawn, on this device.
enum TabletStrokes: String, CaseIterable {
    case off, fading

    var next: Self { self == .off ? .fading : .off }
}

/// One stroke, or a part of a long one, as a filled shape: its width follows
/// the pressure.
struct InkLine {
    struct Dot: Equatable {
        var x: CGFloat, y: CGFloat
        /// Half the width.
        var r: CGFloat

        func middle(_ b: Dot) -> Dot { Dot(x: (x + b.x) / 2, y: (y + b.y) / 2, r: (r + b.r) / 2) }
        func distance(_ b: Dot) -> CGFloat { hypot(b.x - x, b.y - y) }
    }

    private let path = CGMutablePath()
    /// The curve is done up to here: halfway to the last dot.
    private(set) var end: Dot
    private(set) var last: Dot
    private(set) var count = 1

    /// `last` when it goes on from another line, which it then overlaps.
    init(from start: Dot, last: Dot? = nil) {
        end = start
        self.last = last ?? start
        circle(start)
    }

    mutating func add(_ dot: Dot) {
        // A tip held still says so 240 times a second.
        guard last.distance(dot) >= 0.5 || dot.r > last.r else { return }
        let start = end, bend = last, goal = last.middle(dot)
        let steps = min(16, max(1, ((start.distance(bend) + bend.distance(goal)) / 4).rounded(.up)))
        for step in 1...Int(steps) {
            let t = CGFloat(step) / steps
            func curve(_ a: CGFloat, _ b: CGFloat, _ c: CGFloat) -> CGFloat {
                (1 - t) * (1 - t) * a + 2 * t * (1 - t) * b + t * t * c
            }
            let next = Dot(x: curve(start.x, bend.x, goal.x), y: curve(start.y, bend.y, goal.y), r: curve(start.r, bend.r, goal.r))
            Self.segment(path, end, next)
            end = next
        }
        last = dot
        count += 1
    }

    /// As far as it is done.
    var curve: CGPath { path.copy() ?? path }

    /// With the straight way to where the tip is now.
    var shape: CGPath {
        guard end != last, let whole = path.mutableCopy() else { return curve }
        Self.segment(whole, end, last)
        return whole
    }

    private func circle(_ dot: Dot) { Self.circle(path, dot) }

    private static func circle(_ path: CGMutablePath, _ dot: Dot) {
        path.addEllipse(in: CGRect(x: dot.x - dot.r, y: dot.y - dot.r, width: 2 * dot.r, height: 2 * dot.r))
    }

    private static func segment(_ path: CGMutablePath, _ a: Dot, _ b: Dot) {
        let length = a.distance(b)
        if length > 0 {
            let x = (a.y - b.y) / length, y = (b.x - a.x) / length
            // The same way round as a circle, or both would make a hole.
            path.addLines(between: [CGPoint(x: a.x - x * a.r, y: a.y - y * a.r), CGPoint(x: b.x - x * b.r, y: b.y - y * b.r),
                                    CGPoint(x: b.x + x * b.r, y: b.y + y * b.r), CGPoint(x: a.x + x * a.r, y: a.y + y * a.r)])
            path.closeSubpath()
        }
        circle(path, b)
    }
}

/// What was just drawn, on this device only. The PC has the drawing, and
/// doesn't tell about its undo or its eraser. So this only shows what the hand
/// did a moment ago.
///
/// It gets the events after the PC did, and draws once a frame. Between
/// strokes nothing runs.
final class TabletInk: UIView {
    /// Seconds after the pen was lifted.
    static let holds = 5.0
    static let fades = 0.6
    /// A stroke that goes on for longer than this counts as several. In
    /// microseconds.
    static let longest: UInt64 = 20_000_000
    /// Only the last part is drawn anew while the pen moves.
    static let dotsInAPart = 48

    private final class Stroke {
        let layer = CALayer()
        var part = CAShapeLayer()
        var line: InkLine
        /// In microseconds, as the events have it.
        let began: UInt64

        init(_ line: InkLine, at time: UInt64) { (self.line, began) = (line, time) }
    }

    var strokes = TabletStrokes.fading { didSet { if strokes != oldValue { clear() } } }
    /// Else every line is as wide as at half the pressure.
    var showsPressure = true
    private var stroke: Stroke?
    private let holds: Double

    init(holds: Double = TabletInk.holds) {
        self.holds = holds
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        clipsToBounds = true
    }

    required init?(coder: NSCoder) { nil }

    /// Strokes on the pad, also those that fade right now.
    var count: Int { layer.sublayers?.count ?? 0 }
    var parts: Int { layer.sublayers?.reduce(0) { $0 + ($1.sublayers?.count ?? 0) } ?? 0 }

    func clear() {
        stroke = nil
        layer.sublayers?.forEach { $0.removeFromSuperlayer() }
    }

    /// What the pen or the finger did, in the pad's own coordinates.
    func show(_ events: [WireInputEvent]) {
        guard strokes != .off else { return }
        for event in events where event.buttons != 0 {
            guard event.phase <= TouchRelayMachine.Phase.moved else { lift(); continue }
            let dot = InkLine.Dot(x: CGFloat(event.xNorm) / 65535 * bounds.width, y: CGFloat(event.yNorm) / 65535 * bounds.height,
                                  r: Self.width(showsPressure ? event.pressureX1000 : 500) / 2)
            if event.phase == TouchRelayMachine.Phase.began {
                begin(InkLine(from: dot), at: event.clientTimeUs)
            } else {
                go(to: dot, at: event.clientTimeUs)
            }
        }
    }

    static func width(_ pressure: UInt16) -> CGFloat { 1.5 + 5 * CGFloat(min(1000, pressure)) / 1000 }

    private func begin(_ line: InkLine, at time: UInt64) {
        lift()
        let stroke = Stroke(line, at: time)
        add(stroke.part, to: stroke)
        layer.addSublayer(stroke.layer)
        self.stroke = stroke
        setNeedsLayout()
    }

    private func go(to dot: InkLine.Dot, at time: UInt64) {
        guard let stroke else { return }
        stroke.line.add(dot)
        setNeedsLayout()
        guard stroke.line.count >= Self.dotsInAPart else { return }
        let more = InkLine(from: stroke.line.end, last: stroke.line.last)
        if time > stroke.began + Self.longest {
            begin(more, at: time)
        } else {
            stroke.part.path = stroke.line.curve
            stroke.line = more
            stroke.part = CAShapeLayer()
            add(stroke.part, to: stroke)
        }
    }

    private func add(_ part: CAShapeLayer, to stroke: Stroke) {
        part.fillColor = UIColor(Theme.text).cgColor
        part.contentsScale = max(1, traitCollection.displayScale)
        stroke.layer.addSublayer(part)
    }

    /// Once a frame, however many events there were.
    override func layoutSubviews() {
        super.layoutSubviews()
        if let stroke { stroke.part.path = stroke.line.shape }
    }

    private func lift() {
        guard let stroke else { return }
        self.stroke = nil
        stroke.part.path = stroke.line.shape
        DispatchQueue.main.asyncAfter(deadline: .now() + holds) { [weak layer = stroke.layer] in layer.map(Self.fade) }
    }

    private static func fade(_ layer: CALayer) {
        guard !UIAccessibility.isReduceMotionEnabled else { return layer.removeFromSuperlayer() }
        CATransaction.begin()
        CATransaction.setCompletionBlock { layer.removeFromSuperlayer() }
        let animation = CABasicAnimation(keyPath: "opacity")
        animation.fromValue = 1
        animation.toValue = 0
        animation.duration = fades
        layer.opacity = 0
        layer.add(animation, forKey: "fade")
        CATransaction.commit()
    }
}

import SwiftUI
import UIKit

/// Placement is a fraction of the *unused* space. Changing the monitor,
/// orientation or window size keeps the selected area on the iPad.
struct TabletLayout: Equatable {
    var scale = 1.0
    var horizontal = 0.5
    var vertical = 0.5
    var matchDisplay = true

    func rect(in available: CGSize, display: CGSize) -> CGRect {
        guard available.width > 0, available.height > 0,
              display.width > 0, display.height > 0 else { return .zero }
        let fit = matchDisplay
            ? ContentRectMapper(viewSize: available, videoSize: display).contentRect.size
            : available
        let size = min(1, max(0.2, scale))
        let w = fit.width * size
        let h = fit.height * size
        return CGRect(x: (available.width - w) * min(1, max(0, horizontal)),
                      y: (available.height - h) * min(1, max(0, vertical)), width: w, height: h)
    }

    /// The PC numbers its mappings, and having none, in order.
    static func newer(_ config: StreamConfig, than current: StreamConfig?) -> StreamConfig {
        guard let current, Int32(bitPattern: config.streamEpoch &- current.streamEpoch) < 0 else { return config }
        return current
    }

    /// The surface itself has the selected size. A stroke that leaves it
    /// still gets an up event at the edge, but cannot begin outside it.
    static func point(_ location: CGPoint, in bounds: CGRect, clamp: Bool) -> TouchRelayMachine.Point? {
        guard bounds.width > 0, bounds.height > 0, location.x.isFinite, location.y.isFinite,
              clamp || bounds.contains(location) else { return nil }
        func normalized(_ fraction: CGFloat) -> UInt16 {
            UInt16((min(1, max(0, fraction)) * 65535).rounded())
        }
        return .init(x: normalized((location.x - bounds.minX) / bounds.width),
                     y: normalized((location.y - bounds.minY) / bounds.height))
    }
}

enum TabletTool: String, CaseIterable {
    case pencil, finger

    /// What a new graphics tablet starts with.
    static let first = DeviceNoun.takesPencil ? pencil : finger

    /// Native Pencil carries pressure, tilt and hover. A finger, or a PC
    /// without pen support, gets absolute mouse input without a drag delay.
    /// `moveOnly`: a contact moves the pointer and never presses, for a Pencil
    /// that cannot hover. Lifting it leaves the pointer where it is.
    func packet(_ event: WireInputEvent, nativePen: Bool, moveOnly: Bool) -> WireInputEvent? {
        if self == .pencil && nativePen && !moveOnly { return event }
        let hover = moveOnly || event.buttons == 0
        if hover && event.phase > TouchRelayMachine.Phase.moved { return nil }
        return WireInputEvent(kind: hover ? 6 : 2,
                              phase: hover ? TouchRelayMachine.Phase.moved : event.phase,
                              buttons: hover ? 0 : event.buttons,
                              eventId: 0, xNorm: event.xNorm, yNorm: event.yNorm,
                              clientTimeUs: event.clientTimeUs)
    }
}

struct TabletInput: UIViewRepresentable {
    @EnvironmentObject var connection: ConnectionManager
    let tool: TabletTool
    let moveOnly: Bool
    let active: Bool
    let rect: CGRect
    let target: TabletTarget
    let strokes: TabletStrokes
    let onTouching: (Bool) -> Void

    func makeUIView(context: Context) -> TabletPad {
        let view = TabletPad()
        view.menu = connection.quickMenu
        connection.quickMenu.pad = view
        view.send = { [weak connection] events in
            #if DEBUG
            if UIPreview.mode == "tablet", events.contains(where: { $0.phase == TouchRelayMachine.Phase.began }) {
                UITestProbe.shared.tabletPressed()
            }
            #endif
            connection?.sendInputs(events)
        }
        view.onTouching = onTouching
        #if DEBUG
        PencilPlayer.play(on: view)
        if UIPreview.writes { DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak view] in view?.writeSomething() } }
        #endif
        return view
    }

    func updateUIView(_ view: TabletPad, context: Context) {
        view.supportsHolds = connection.sessionHasPencilHold
        view.configure(tool: tool, nativePen: connection.sessionHasPen, moveOnly: moveOnly,
                       mapping: UInt16(truncatingIfNeeded: connection.hostStreamConfig?.streamEpoch ?? 0),
                       rect: rect, active: active, strokes: strokes, target: target)
    }

    static func dismantleUIView(_ view: TabletPad, coordinator: ()) { view.cancel() }
}

/// Accept just one contact of the chosen kind. In Pencil mode a resting
/// hand cannot click, move the pointer or end a stroke.
///
/// Every event names the PC's mapping it was drawn on and the contact it
/// belongs to, so the PC never carries a stroke to another display. Wi-Fi can
/// lose a lift, so while nothing touches the pad it keeps saying so.
final class TabletPad: UIView {
    /// How often an untouched pad says so.
    static let restInterval = 0.5
    /// Across pads: a new pad's first contact is not the last one's.
    private static var contacts: UInt8 = 0

    var send: (([WireInputEvent]) -> Void)?
    var onTouching: ((Bool) -> Void)?
    private var tool = TabletTool.pencil
    private var nativePen = false
    var supportsHolds = false { didSet { if !supportsHolds { letGo() } } }
    private var moveOnly = false
    private var mapping: UInt16 = 0
    private var target = TabletTarget()
    private var restTimer: Timer?
    private var lastSent = -Double.infinity
    private var rect = CGRect.zero
    private var contact: UITouch? { didSet { if (contact == nil) != (oldValue == nil) { onTouching?(contact != nil) } } }
    private var relay = PencilRelayMachine()
    private var held = PencilHoldMachine()
    var pressure = PencilPressure.shared
    let ink = TabletInk()
    weak var menu: QuickMenuModel?
    /// Where the tip was last, over the pad or on it.
    private var tip: CGPoint?

    override init(frame: CGRect) {
        super.init(frame: frame)
        isMultipleTouchEnabled = true
        ink.frame = bounds
        ink.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        addSubview(ink)
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(hovered(_:)))
        hover.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.pencil.rawValue)]
        addGestureRecognizer(hover)
        NotificationCenter.default.addObserver(self, selector: #selector(cancel),
            name: UIApplication.willResignActiveNotification, object: nil)
    }

    required init?(coder: NSCoder) { nil }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        restTimer?.invalidate()
        restTimer = nil
        guard window != nil else { return }
        let timer = Timer(timeInterval: Self.restInterval, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.rest() }
        }
        // Also while a slider in the panel is dragged.
        RunLoop.main.add(timer, forMode: .common)
        restTimer = timer
    }

    func configure(tool: TabletTool, nativePen: Bool, moveOnly: Bool, mapping: UInt16, rect: CGRect, active: Bool,
                   strokes: TabletStrokes = .fading, target: TabletTarget = TabletTarget()) {
        // Release under the old settings: a contact that pressed must lift.
        // One that began on another mapping has to lift and touch again.
        if tool != self.tool || nativePen != self.nativePen || moveOnly != self.moveOnly
            || mapping != self.mapping || rect != self.rect || target != self.target || !active {
            cancel()
            menu?.close()
        }
        // Another monitor or another area: what was drawn isn't there.
        if mapping != self.mapping || rect != self.rect || target != self.target { ink.clear() }
        ink.showsPressure = tool == .pencil && nativePen
        ink.strokes = moveOnly ? .off : strokes
        self.tool = tool
        self.nativePen = nativePen
        self.moveOnly = moveOnly
        self.mapping = mapping
        self.target = target
        self.rect = rect
        isUserInteractionEnabled = active
    }

    private func emit(_ events: [WireInputEvent]) {
        guard !events.isEmpty else { return }
        lastSent = CACurrentMediaTime()
        send?(events.compactMap { event in
            var packet = tool.packet(event, nativePen: nativePen, moveOnly: moveOnly)
            packet?.keycode = mapping
            if event.buttons != 0 { packet?.modifiers = Self.contacts }
            return packet.map(target.project)
        })
        // The PC first.
        ink.show(events)
    }

    /// Nothing touches the pad. It moves nothing on the PC. Not right after
    /// a lift: overtaking it, this would cancel the stroke's end.
    func rest() {
        guard !relay.isDown, !held.isPressed, CACurrentMediaTime() - lastSent >= Self.restInterval else { return }
        send?([WireInputEvent(kind: 6, phase: TouchRelayMachine.Phase.cancelled, buttons: 0, eventId: 0,
                              xNorm: 0, yNorm: 0, keycode: mapping, clientTimeUs: 0)])
    }

    @objc func cancel() {
        contact = nil
        letGo()
        emit(relay.cancel())
    }

    private func reading(_ touch: UITouch, clamp: Bool) -> PencilReading? {
        guard let point = TabletLayout.point(touch.preciseLocation(in: self), in: bounds, clamp: clamp) else { return nil }
        return PencilReading(point: point, force: touch.force, maximumForce: touch.maximumPossibleForce,
                             altitude: touch.altitudeAngle, azimuth: touch.azimuthAngle(in: self),
                             timeUs: UInt64(max(0, touch.timestamp) * 1_000_000),
                             expectsForce: touch.estimatedPropertiesExpectingUpdates.contains(.force))
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        let kind: UITouch.TouchType = tool == .pencil ? .pencil : .direct
        guard contact == nil, let touch = touches.first(where: { $0.type == kind }),
              let sample = reading(touch, clamp: false) else { return }
        // It draws nothing until it lifts, also when the squeeze ends first.
        if held.isMouse { drag(to: touch.preciseLocation(in: self)) } else { press(sample) }
        contact = touch
    }

    func press(_ sample: PencilReading) {
        cancel()
        Self.contacts &+= 1
        relay.pressure = tool == .pencil ? pressure : nil
        emit(relay.began(sample))
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let contact, touches.contains(contact) else { return }
        if held.isMouse { return drag(to: contact.preciseLocation(in: self)) }
        // Measured samples only. The host cannot retract predicted ink.
        let samples = event?.coalescedTouches(for: contact) ?? [contact]
        move(samples.compactMap { reading($0, clamp: true) })
    }

    func move(_ samples: [PencilReading]) { emit(samples.flatMap { relay.moved($0) }) }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let contact, touches.contains(contact) else { return }
        touchesMoved(touches, with: event)
        tip = contact.location(in: self)
        held.left()
        emit(relay.ended(reading(contact, clamp: true), cancelled: false))
        self.contact = nil
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let contact, touches.contains(contact) { cancel() }
    }

    @objc private func hovered(_ gesture: UIHoverGestureRecognizer) {
        let isOver = gesture.state == .began || gesture.state == .changed
        hover(isOver ? gesture.location(in: self) : nil, altitude: gesture.altitudeAngle, azimuth: gesture.azimuthAngle(in: self))
    }

    /// The tip is over the pad, or no longer.
    func hover(_ location: CGPoint?, altitude: CGFloat, azimuth: CGFloat) {
        if let menu, menu.isOpen {
            if let location { menu.hover(at: convert(location, to: nil)) }
            return
        }
        guard tool == .pencil, contact == nil else { return }
        if let location { tip = location }
        if held.isMouse {
            if let location { drag(to: location) } else { held.left() }
            return
        }
        if let point = location.flatMap({ TabletLayout.point($0, in: bounds, clamp: false) }) {
            emit(relay.hover(PencilReading(point: point, force: 0, maximumForce: 1, altitude: altitude, azimuth: azimuth,
                                           timeUs: ControlChannel.clientNowUs())))
        } else {
            emit(relay.hover(nil))
        }
    }
}

extension TabletPad: PencilPad {
    var place: CGRect { convert(bounds, to: nil) }
    var lastTip: CGPoint? { tip.map { convert($0, to: nil) } }
    var isDrawing: Bool { relay.isDown || contact != nil || held.what != nil }
    func leaveComputer() { cancel() }
    func tip(at point: CGPoint) -> DeckTip? {
        TabletLayout.point(convert(point, from: nil), in: bounds, clamp: true).map {
            let mapped = target.point(x: $0.x, y: $0.y)
            return DeckTip(x: mapped.x, y: mapped.y, map: mapping)
        }
    }

    /// A graphics tablet has no keys. Keep drawing if the host does not
    /// accept the middle button or the pad may only move the pointer.
    func hold(_ hold: PencilHold, at tip: CGPoint?, midStroke: Bool) -> Bool {
        guard hold == .middle, supportsHolds, !moveOnly, tool == .pencil, isUserInteractionEnabled,
              held.what == nil, midStroke || !isDrawing else { return false }
        // The pen goes first. The line so far stays.
        emit(relay.isDown ? relay.ended(nil, cancelled: false) : relay.cancel())
        sendHeld(held.began(hold, at: tip.flatMap { TabletLayout.point(convert($0, from: nil), in: bounds, clamp: false) }, isMac: false))
        return true
    }

    func holdMoved(to tip: CGPoint) {
        // The tip on the glass says it better.
        if held.isMouse, contact == nil { drag(to: convert(tip, from: nil)) }
    }

    private func drag(to location: CGPoint) {
        sendHeld(held.moved(to: TabletLayout.point(location, in: bounds, clamp: held.isPressed)))
    }

    /// Should this not arrive, the pad at rest says it again.
    func letGo() { sendHeld(held.ended()) }

    /// Each press of the button is a contact of its own.
    private func sendHeld(_ events: [WireInputEvent]) {
        guard !events.isEmpty else { return }
        lastSent = CACurrentMediaTime()
        send?(events.map { event in
            if event.phase == TouchRelayMachine.Phase.began { Self.contacts &+= 1 }
            var event = event
            (event.keycode, event.modifiers) = (mapping, Self.contacts)
            return target.project(event)
        })
    }
}

#if DEBUG
extension TabletPad: PencilPlayed {
    func play(_ step: PencilStep, on location: CGPoint) {
        guard step != .over, !held.isMouse else { return hover(location, altitude: 1, azimuth: 0) }
        guard let point = TabletLayout.point(location, in: bounds, clamp: true) else { return }
        let sample = PencilReading(point: point, force: 0.5, maximumForce: 1, altitude: 1, azimuth: 0, timeUs: ControlChannel.clientNowUs())
        switch step {
        case .down: press(sample)
        case .drawn: move([sample])
        case .over, .up:
            tip = location
            emit(relay.ended(sample, cancelled: false))
        }
    }

    /// A line of writing with changing pressure, for pictures: no simulator
    /// has a Pencil.
    fileprivate func writeSomething() {
        onTouching?(true)
        for line in 0..<2 {
            func sample(_ i: Int) -> PencilReading {
                let t = Double(i) / 480
                let x = 0.14 + 0.03 * Double(line) + 0.55 * t + 0.028 * sin(t * 62)
                let y = 0.26 + 0.2 * Double(line) + (0.045 + 0.03 * sin(t * 17 + Double(line))) * cos(t * 62)
                return PencilReading(point: .init(x: UInt16(x * 65535), y: UInt16(y * 65535)), force: 0.45 - 0.4 * sin(t * 62),
                                     maximumForce: 1, altitude: 1, azimuth: 0, timeUs: UInt64(line * 1000 + i) * 4167)
            }
            press(sample(1))
            move((2..<480).map(sample))
            cancel()
        }
        onTouching?(false)
    }
}
#endif

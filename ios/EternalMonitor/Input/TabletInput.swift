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

    func makeUIView(context: Context) -> TabletPad {
        let view = TabletPad()
        view.send = { [weak connection] events in
            #if DEBUG
            if UIPreview.mode == "tablet", events.contains(where: { $0.phase == TouchRelayMachine.Phase.began }) {
                UITestProbe.shared.tabletPressed()
            }
            #endif
            connection?.sendInputs(events)
        }
        return view
    }

    func updateUIView(_ view: TabletPad, context: Context) {
        view.configure(tool: tool, nativePen: connection.sessionHasPen, moveOnly: moveOnly,
                       mapping: UInt16(truncatingIfNeeded: connection.hostStreamConfig?.streamEpoch ?? 0),
                       rect: rect, active: active)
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
    private var tool = TabletTool.pencil
    private var nativePen = false
    private var moveOnly = false
    private var mapping: UInt16 = 0
    private var restTimer: Timer?
    private var lastSent = -Double.infinity
    private var rect = CGRect.zero
    private var contact: UITouch?
    private var relay = PencilRelayMachine()

    override init(frame: CGRect) {
        super.init(frame: frame)
        isMultipleTouchEnabled = true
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
        // Also while a slider in Active area is dragged.
        RunLoop.main.add(timer, forMode: .common)
        restTimer = timer
    }

    func configure(tool: TabletTool, nativePen: Bool, moveOnly: Bool, mapping: UInt16, rect: CGRect, active: Bool) {
        // Release under the old settings: a contact that pressed must lift.
        // One that began on another mapping has to lift and touch again.
        if tool != self.tool || nativePen != self.nativePen || moveOnly != self.moveOnly
            || mapping != self.mapping || rect != self.rect || !active { cancel() }
        self.tool = tool
        self.nativePen = nativePen
        self.moveOnly = moveOnly
        self.mapping = mapping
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
            return packet
        })
    }

    /// Nothing touches the pad. It moves nothing on the PC. Not right after
    /// a lift: overtaking it, this would cancel the stroke's end.
    func rest() {
        guard !relay.isDown, CACurrentMediaTime() - lastSent >= Self.restInterval else { return }
        send?([WireInputEvent(kind: 6, phase: TouchRelayMachine.Phase.cancelled, buttons: 0, eventId: 0,
                              xNorm: 0, yNorm: 0, keycode: mapping, clientTimeUs: 0)])
    }

    @objc func cancel() {
        contact = nil
        let pressed = relay.isDown
        emit(relay.cancel())
        if pressed { savePencilLesson() }
    }

    /// A stroke here teaches the same as one on the picture.
    private func savePencilLesson() {
        guard tool == .pencil else { return }
        PencilPressure.session = relay.pressure
        if DeviceNoun.isPhone { PencilPressure.logStroke(relay.pressure) }
    }

    private func reading(_ touch: UITouch, clamp: Bool, atLift: Bool = false) -> PencilReading? {
        guard let point = TabletLayout.point(touch.preciseLocation(in: self), in: bounds, clamp: clamp) else { return nil }
        return PencilReading(point: point, force: touch.force, maximumForce: touch.maximumPossibleForce,
                             altitude: touch.altitudeAngle, azimuth: touch.azimuthAngle(in: self),
                             timeUs: UInt64(max(0, touch.timestamp) * 1_000_000),
                             forceIsFinal: !touch.estimatedPropertiesExpectingUpdates.contains(.force),
                             atLift: atLift)
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        let kind: UITouch.TouchType = tool == .pencil ? .pencil : .direct
        guard contact == nil, let touch = touches.first(where: { $0.type == kind }),
              let sample = reading(touch, clamp: false) else { return }
        press(sample)
        contact = touch
    }

    func press(_ sample: PencilReading) {
        cancel()
        Self.contacts &+= 1
        relay.pressure = PencilPressure.session
        emit(relay.began(sample))
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let contact, touches.contains(contact) else { return }
        // Measured samples only. The host cannot retract predicted ink.
        let samples = event?.coalescedTouches(for: contact) ?? [contact]
        let lifting = contact.phase == .ended
        let packets = samples.enumerated().compactMap { index, sample in
            reading(sample, clamp: true, atLift: lifting && index == samples.count - 1)
        }.flatMap { relay.moved($0) }
        emit(packets)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let contact, touches.contains(contact) else { return }
        touchesMoved(touches, with: event)
        emit(relay.ended(reading(contact, clamp: true, atLift: true), cancelled: false))
        savePencilLesson()
        self.contact = nil
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let contact, touches.contains(contact) { cancel() }
    }

    @objc private func hovered(_ gesture: UIHoverGestureRecognizer) {
        guard tool == .pencil, contact == nil else { return }
        if (gesture.state == .began || gesture.state == .changed),
           let point = TabletLayout.point(gesture.location(in: self), in: bounds, clamp: false) {
            emit(relay.hover(PencilReading(point: point, force: 0, maximumForce: 1,
                altitude: gesture.altitudeAngle, azimuth: gesture.azimuthAngle(in: self),
                timeUs: ControlChannel.clientNowUs())))
        } else {
            emit(relay.hover(nil))
        }
    }
}

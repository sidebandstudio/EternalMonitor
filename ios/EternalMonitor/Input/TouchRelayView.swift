import SwiftUI
import UIKit

/// Full-screen touch layer that relays gestures to the host PC. Present only
/// when input relay is negotiated; SwiftUI controls above it (the handle, the panel)
/// still hit-test first.
struct TouchRelayView: UIViewRepresentable {
    @EnvironmentObject var connectionManager: ConnectionManager
    @EnvironmentObject var settings: AppSettings
    @ObservedObject private var language = LanguageStore.shared
    @Binding var keyboardVisible: Bool
    var active: Bool
    var onToggleControls: () -> Void
    /// Whether anything is held on the picture.
    var onTouching: (Bool) -> Void

    func makeUIView(context: Context) -> RelayTouchUIView {
        let view = RelayTouchUIView()
        view.fingers = connectionManager.fingers
        view.menu = connectionManager.quickMenu
        connectionManager.quickMenu.pad = view
        view.onEvents = { [weak connectionManager] events in
            connectionManager?.sendInputs(events)
        }
        view.onRelease = { [weak connectionManager] events in
            connectionManager?.sendRelease(events)
        }
        view.onFingers = { [weak connectionManager] fingers, again in
            connectionManager?.sendFingers(fingers, again: again)
        }
        view.onKeyboardDismiss = { keyboardVisible = false }
        view.onToggleControls = onToggleControls
        view.onTouching = onTouching
        #if DEBUG
        PencilPlayer.play(on: view)
        #endif
        return view
    }

    func updateUIView(_ view: RelayTouchUIView, context: Context) {
        view.videoSize = connectionManager.videoSize
        view.pictureFit = settings.pictureFit
        view.onToggleControls = onToggleControls
        // On a Mac, Command is Command.
        view.commandAsControl = settings.commandAsControl && !connectionManager.sessionHostIsMac
        view.keyboardKind = connectionManager.sessionKind ?? .windows
        view.keyboardSupported = connectionManager.sessionHasKeyboard
        view.supportsHolds = connectionManager.sessionHasPencilHold
        view.nativePenSupported = connectionManager.sessionHasPen
        view.drawingMode = connectionManager.sessionDrawingMode
        view.fingersAreTouch = settings.fingersAreTouch && connectionManager.sessionHasTouchscreen
        view.active = active
        view.keyboardVisible = keyboardVisible
        view.updateKeyboardPresentation()
        view.updateLanguage()
    }
}

final class RelayTouchUIView: UIView {
    var onEvents: (([WireInputEvent]) -> Void)?
    /// The end of what a squeeze held, which must arrive.
    var onRelease: (([WireInputEvent]) -> Void)?
    /// How the fingers are, and whether one just came down or lifted.
    var onFingers: ((Fingers, Bool) -> Void)?
    var onKeyboardDismiss: (() -> Void)?
    var commandAsControl = true
    var keyboardKind: Computer.Kind = .windows {
        didSet {
            guard oldValue != keyboardKind else { return }
            keyboardInput.keyboardKind = keyboardKind
            keyboard.marksTypedKeys = keyboardKind == .mac
        }
    }
    var supportsHolds = false { didSet { if !supportsHolds { letGo() } } }
    var keyboardSupported = false { didSet { if !keyboardSupported { letGo() } } }
    var nativePenSupported = false
    var drawingMode = false
    /// Fingers are a Windows touchscreen's, not the mouse. What is held when
    /// that changes ends, and counts again after it lifts.
    var fingersAreTouch = false {
        didSet { if oldValue != fingersAreTouch { pictureMoved() } }
    }
    var keyboardVisible = false
    var active = true { didSet { if !active && oldValue { cancelInput(); resignFirstResponder(); keyboardInput.resignFirstResponder() } } }
    override var canBecomeFirstResponder: Bool { active }
    var onToggleControls: (() -> Void)?
    var onTouching: ((Bool) -> Void)?
    var videoSize: CGSize = .zero {
        didSet {
            // A new PC resolution moves the picture or changes what it maps to.
            if oldValue != videoSize { pictureMoved() }
            machine.videoPixelSize = videoSize
        }
    }
    /// Must match the renderer's mode so a touch lands under the finger.
    var pictureFit: PictureFit = .fit {
        didSet { if oldValue != pictureFit { pictureMoved() } }
    }

    private var machine = TouchRelayMachine()
    var pressure = PencilPressure.shared { didSet { pencil.pressure = pressure } }
    private var pencil = PencilRelayMachine()
    private var pencilTouch: UITouch?
    weak var menu: QuickMenuModel?
    /// Where the Pencil's tip was last, over the picture or on it.
    private var tip: CGPoint?
    /// It is on the glass, as a pen or as the mouse.
    private var tipIsDown = false
    private var held = PencilHoldMachine()
    private var ignoredTouches = Set<UITouch>()
    var fingers = FingerRelayMachine()
    /// The touches that came down as a touchscreen's, to their end.
    private var fingerTouches = Set<UITouch>()
    private var fingerTimer: Timer?
    /// The fingers whose mean the scroll follows.
    private var scrollTouches = Set<UITouch>()
    private var inputBounds = CGSize.zero
    private var keyboard = KeyboardRelayMachine()
    private var pointer = PointerRelayMachine()
    private lazy var keyboardInput: RelayKeyboardInputView = {
        let view = RelayKeyboardInputView(frame: CGRect(x: 0, y: 0, width: 1, height: 1))
        view.relay = self
        view.onDismiss = { [weak self] in self?.onKeyboardDismiss?() }
        view.isAccessibilityElement = false
        view.accessibilityLabel = L("Remote keyboard")
        view.accessibilityIdentifier = "keyboard.input"
        view.accessibilityTraits = .allowsDirectInteraction
        addSubview(view)
        return view
    }()
    private var holdTimer: DispatchWorkItem?
    private var hudTapFired = false
    private var softwareKeyboardPresented = false
    /// When the last hardware key press arrived, until it explains a collapse.
    private var hardwareKeyUptime: TimeInterval?
    /// A collapse waiting to finish Hide Keyboard unless a key explains it.
    private var pendingHide: DispatchWorkItem?
    /// How long after a hardware key its collapse can come. The iOS 18.6 and
    /// 27.0 simulators took 5 to 18 ms, apart from 333 and 379 ms on an
    /// overloaded host.
    private static let keyBeforeCollapse: TimeInterval = 0.3
    /// How long after a collapse its key can reach the app. The simulators
    /// took 2 to 6 ms. Hide Keyboard finishes this much later.
    private static let collapseBeforeKey: TimeInterval = 0.1

    override init(frame: CGRect) {
        super.init(frame: frame)
        isMultipleTouchEnabled = true
        backgroundColor = .clear
        // VoiceOver: this surface IS the remote pointer — pass touches
        // straight through instead of narrating them.
        isAccessibilityElement = true
        accessibilityLabel = L("Remote control surface. Touches control the PC.")
        accessibilityTraits = .allowsDirectInteraction
        accessibilityIdentifier = "display.relay"
        let scroll = UIPanGestureRecognizer(target: self, action: #selector(pointerScrolled(_:)))
        scroll.allowedScrollTypesMask = .all
        scroll.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]
        scroll.cancelsTouchesInView = false
        addGestureRecognizer(scroll)
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(pointerHovered(_:)))
        hover.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]
        addGestureRecognizer(hover)
        let pencilHover = UIHoverGestureRecognizer(target: self, action: #selector(pencilHovered(_:)))
        pencilHover.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.pencil.rawValue)]
        addGestureRecognizer(pencilHover)
        NotificationCenter.default.addObserver(self, selector: #selector(cancelInput),
            name: UIApplication.willResignActiveNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(resumeInput),
            name: UIApplication.didBecomeActiveNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(keyboardFrameChanged(_:)),
            name: UIResponder.keyboardDidChangeFrameNotification, object: nil)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    private var mapper: ContentRectMapper {
        ContentRectMapper(viewSize: bounds.size, videoSize: videoSize, fit: pictureFit)
    }

    private func norm(_ touch: UITouch) -> TouchRelayMachine.Point? {
        mapper.normalize(touch.location(in: self)).map {
            TouchRelayMachine.Point(x: $0.x, y: $0.y)
        }
    }

    private func fingersDown(in event: UIEvent?) -> Set<UITouch> {
        event?.allTouches?.filter {
            $0.type == .direct && !ignoredTouches.contains($0) && !fingerTouches.contains($0)
                && ($0.phase == .began || $0.phase == .moved || $0.phase == .stationary)
        } ?? []
    }

    /// A finger that joins or lifts moves the mean of them all, and nothing
    /// on the screen: a scroll goes on from the new mean.
    private func noteFingers(in event: UIEvent?) {
        let touches = fingersDown(in: event)
        guard touches != scrollTouches else { return }
        scrollTouches = touches
        machine.fingersChanged(centroid: centroid(of: event))
    }

    private func centroid(of event: UIEvent?) -> TouchRelayMachine.Point? {
        let touches = fingersDown(in: event)
        guard !touches.isEmpty else { return nil }
        var sum = CGPoint.zero
        for touch in touches {
            let p = touch.location(in: self)
            sum.x += p.x
            sum.y += p.y
        }
        let mean = CGPoint(x: sum.x / CGFloat(touches.count), y: sum.y / CGFloat(touches.count))
        return mapper.normalize(mean).map { TouchRelayMachine.Point(x: $0.x, y: $0.y) }
    }

    private func run(_ outputs: [TouchRelayMachine.Output]) {
        var lastID: UInt32?
        var events: [WireInputEvent] = []
        for output in outputs {
            switch output {
            case .send(let event):
                // The connection now owns edge duplication and the shared ID sequence.
                if lastID != event.eventId { events.append(event); lastID = event.eventId }
            case .toggleHUD: onToggleControls?()
            }
        }
        onEvents?(events)
        // Once the computer has it, and never in the way of the next touch.
        if let moment = TouchRelayMachine.feel(of: events) {
            DispatchQueue.main.async { Haptics.play(moment) }
        }
    }

    /// Tells the PC how the fingers are, and goes on until it needn't know.
    private func sayFingers(edge: Bool) {
        onFingers?(fingers.message(timeUs: ControlChannel.clientNowUs()), edge)
        fingerTimer?.invalidate()
        fingerTimer = nil
        guard fingers.needsRepeat else { return }
        let timer = Timer(timeInterval: FingerRelayMachine.repeatSeconds, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                // In a new session there is nothing to repeat.
                guard let self, self.fingers.needsRepeat else { return }
                self.sayFingers(edge: false)
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        fingerTimer = timer
    }

    /// This view's fingers still down send nothing more until they lift.
    private func cancelFingers() {
        let touches = Set(fingerTouches.map { ObjectIdentifier($0) })
        if fingers.cancel(touches, timeUs: ControlChannel.clientNowUs()) { sayFingers(edge: true) }
    }

    /// On the picture's edge when the finger went past it.
    private func fingerPoint(_ touch: UITouch) -> TouchRelayMachine.Point? {
        clamped(touch.location(in: self)).flatMap(point)
    }

    private func fingerRadius(_ touch: UITouch) -> UInt16 {
        let width = mapper.contentRect.width
        return width > 0 ? UInt16(min(65535, max(0, touch.majorRadius / width * 65535))) : 0
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { cancelInput() } else { updateKeyboardPresentation() }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        // Rotation changes the mapping under every held contact. Release
        // before a later sample could click or draw across the new picture.
        if inputBounds != bounds.size { pictureMoved() }
        inputBounds = bounds.size
    }

    func updateKeyboardPresentation() {
        guard window != nil, active else { return }
        let showingKeyboard = keyboardVisible && keyboardSupported
        // An accessible parent hides its children from VoiceOver and XCTest.
        // Expose the active responder so typing reaches the remote keyboard.
        isAccessibilityElement = !showingKeyboard
        keyboardInput.isAccessibilityElement = showingKeyboard
        if showingKeyboard {
            if !keyboardInput.isFirstResponder { keyboardInput.becomeFirstResponder() }
        } else {
            if keyboardInput.isFirstResponder {
                onEvents?(keyboard.cancel())
                keyboardInput.updateSticky(keyboard.sticky)
                keyboardInput.resignFirstResponder()
            }
            if !isFirstResponder { becomeFirstResponder() }
        }
    }

    @objc private func resumeInput() { updateKeyboardPresentation() }

    func updateLanguage() {
        accessibilityLabel = drawingMode ? L("Drawing mode is on, so your fingers do nothing on the picture")
            : L("Remote control surface. Touches control the PC.", on: keyboardKind)
        keyboardInput.updateLanguage()
    }

    @objc private func keyboardFrameChanged(_ notification: Notification) {
        guard keyboardVisible, keyboardInput.isFirstResponder, let window,
              let frame = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect else { return }
        let visible = window.bounds.intersection(window.screen.coordinateSpace.convert(frame, to: window))
        let accessoryHeight = keyboardInput.inputAccessoryView?.bounds.height ?? 0
        if !visible.isNull && visible.height > accessoryHeight + window.safeAreaInsets.bottom + 1 {
            if !softwareKeyboardPresented { hardwareKeyUptime = nil }
            // Shown again: a Hide still waiting belongs to the old keyboard.
            pendingHide?.cancel()
            pendingHide = nil
            softwareKeyboardPresented = true
        } else if softwareKeyboardPresented {
            // The system Hide Keyboard key leaves an accessory-only responder.
            // Finish that dismissal, while still permitting an accessory bar
            // when a physical keyboard was attached from the start.
            softwareKeyboardPresented = false
            // A hardware keyboard's first key shrinks the software keyboard
            // the same way. Keep the bar then, or the keys typed next are lost.
            // The key can arrive just before the collapse or just after it.
            if let hardwareKeyUptime, ProcessInfo.processInfo.systemUptime - hardwareKeyUptime < Self.keyBeforeCollapse {
                self.hardwareKeyUptime = nil
                return
            }
            let hide = DispatchWorkItem { [weak self] in
                guard let self else { return }
                pendingHide = nil
                keyboardVisible = false
                keyboardInput.resignFirstResponder()
            }
            // Only the newest collapse can finish Hide Keyboard.
            pendingHide?.cancel()
            pendingHide = hide
            DispatchQueue.main.asyncAfter(deadline: .now() + Self.collapseBeforeKey, execute: hide)
        }
    }

    func keyboardDidResign() {
        pendingHide?.cancel()
        pendingHide = nil
        keyboardVisible = false
        softwareKeyboardPresented = false
        onEvents?(keyboard.cancel())
        keyboardInput.updateSticky(keyboard.sticky)
        // The panel is open: the keyboard comes back when it closes.
        guard active else { return }
        // UIKit's Hide Keyboard key also dismisses the responder. Keep the
        // SwiftUI toggle in sync without changing it during updateUIView.
        DispatchQueue.main.async { [weak self] in self?.onKeyboardDismiss?() }
    }

    @objc private func cancelInput() {
        menu?.close()
        letGo()
        tipIsDown = false
        onTouching?(false)
        holdTimer?.cancel()
        holdTimer = nil
        onEvents?(keyboard.cancel() + pointer.ended(at: nil) + pencil.cancel())
        pencilTouch = nil
        ignoredTouches.removeAll()
        cancelFingers()
        // Cancel active touch edges without toggling the HUD.
        run(machine.threeFingerTap(timeUs: ControlChannel.clientNowUs()).filter {
            if case .toggleHUD = $0 { return false }; return true
        })
        machine = TouchRelayMachine()
        machine.videoPixelSize = videoSize
        keyboardInput.updateSticky(keyboard.sticky)
    }

    /// The picture moved under the contacts: Fit or Fill changed, the iPad
    /// rotated, or the PC changed resolution. End every gesture where it was,
    /// as a three-finger tap does: a pending tap never clicks, a held button
    /// is cancelled at the last point sent, and fingers still down are
    /// ignored until they all lift.
    /// Keys stay held; they don't depend on the picture.
    private func pictureMoved() {
        menu?.close()
        letGo()
        tip = nil
        endContacts(pencil.cancel())
    }

    /// Ends the Pencil as said, and every other gesture where it was.
    private func endContacts(_ pencilEnds: [WireInputEvent]) {
        holdTimer?.cancel()
        holdTimer = nil
        // Keep tracking a cancelled tip until it lifts: its samples send
        // nothing more, and palms that land meanwhile are still rejected.
        onEvents?(pointer.ended(at: nil) + pencilEnds)
        cancelFingers()
        run(machine.threeFingerTap(timeUs: ControlChannel.clientNowUs()).filter {
            if case .toggleHUD = $0 { return false }; return true
        })
    }

    private static let modifierUsages: Set<UIKeyboardHIDUsage> = [
        .keyboardCapsLock, .keyboardLeftControl, .keyboardLeftShift, .keyboardLeftAlt, .keyboardLeftGUI,
        .keyboardRightControl, .keyboardRightShift, .keyboardRightAlt, .keyboardRightGUI,
    ]

    private func modifierBits(_ flags: UIKeyModifierFlags) -> UInt8 {
        (flags.contains(.shift) ? 1 : 0) | (flags.contains(.control) ? 2 : 0)
            | (flags.contains(.alternate) ? 4 : 0) | (flags.contains(.command) ? 8 : 0)
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        // Only a key that types counts, so a modifier held near Hide Keyboard
        // doesn't stop it.
        if presses.contains(where: { $0.key.map { !Self.modifierUsages.contains($0.keyCode) } ?? false }) {
            if let pendingHide {
                pendingHide.cancel()
                self.pendingHide = nil
            } else {
                hardwareKeyUptime = ProcessInfo.processInfo.systemUptime
            }
        }
        guard active, keyboardSupported else { return super.pressesBegan(presses, with: event) }
        for press in presses {
            guard let key = press.key else { continue }
            if key.keyCode == .keyboardDownArrow, key.modifierFlags.isSuperset(of: [.control, .alternate, .command]) {
                // The one key that is this app's, for the panel.
                onEvents?(keyboard.cancel())
                keyboardInput.updateSticky(keyboard.sticky)
                onToggleControls?()
                return
            }
            onEvents?(keyboard.hardware(usage: UInt16(key.keyCode.rawValue), down: true,
                modifiers: modifierBits(key.modifierFlags), commandAsControl: commandAsControl))
        }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        guard active, keyboardSupported else { return super.pressesEnded(presses, with: event) }
        for press in presses {
            guard let key = press.key else { continue }
            onEvents?(keyboard.hardware(usage: UInt16(key.keyCode.rawValue), down: false,
                modifiers: modifierBits(key.modifierFlags), commandAsControl: commandAsControl))
        }
        keyboardInput.updateSticky(keyboard.sticky)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        onEvents?(keyboard.cancel())
        keyboardInput.updateSticky(keyboard.sticky)
    }

    func insertRemoteText(_ text: String) {
        guard active, keyboardSupported else { return }
        onEvents?(keyboard.text(text)); keyboardInput.updateSticky(keyboard.sticky)
    }
    func tapRemoteKey(_ usage: UInt16) {
        guard active, keyboardSupported else { return }
        onEvents?(keyboard.tap(usage)); keyboardInput.updateSticky(keyboard.sticky)
    }
    func toggleRemoteModifier(_ usage: UInt16) {
        guard active, keyboardSupported else { return }
        onEvents?(keyboard.toggleSticky(usage)); keyboardInput.updateSticky(keyboard.sticky)
    }

    private func point(_ location: CGPoint) -> TouchRelayMachine.Point? {
        mapper.normalize(location).map { TouchRelayMachine.Point(x: $0.x, y: $0.y) }
    }

    @objc private func pointerHovered(_ gesture: UIHoverGestureRecognizer) {
        guard active, keyboardSupported, !pencil.isDown, !held.isMouse, gesture.state == .began || gesture.state == .changed else { return }
        onEvents?(pointer.hover(at: point(gesture.location(in: self)), timeUs: ControlChannel.clientNowUs()))
    }

    @objc private func pointerScrolled(_ gesture: UIPanGestureRecognizer) {
        guard active, keyboardSupported, !pencil.isDown, !held.isMouse else { return }
        let delta = gesture.translation(in: self)
        gesture.setTranslation(.zero, in: self)
        let rect = mapper.contentRect
        guard rect.width > 0, rect.height > 0 else { return }
        onEvents?(pointer.scroll(at: point(gesture.location(in: self)),
            delta: CGSize(width: delta.x * videoSize.width / rect.width,
                          height: delta.y * videoSize.height / rect.height)))
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard active else { return }
        onTouching?(true)
        if touches.contains(where: { $0.type == .pencil }) { tipIsDown = true }
        let now = ControlChannel.clientNowUs()
        // Process Pencil first even when UIKit delivers palm and tip together.
        if held.isMouse, let touch = touches.first(where: { $0.type == .pencil }) {
            // It draws nothing until it lifts, also when the squeeze ends first.
            pencilTouch = touch
            ignoredTouches.insert(touch)
            drag(to: touch.preciseLocation(in: self))
        } else if nativePenSupported, let touch = touches.first(where: { $0.type == .pencil }) {
            if let reading = pencilReading(touch) {
                holdTimer?.cancel()
                cancelFingers()
                run(machine.threeFingerTap(timeUs: now).filter {
                    if case .toggleHUD = $0 { return false }; return true
                })
                machine = TouchRelayMachine()
                machine.videoPixelSize = videoSize
                ignoredTouches.formUnion(event?.allTouches?.filter { $0.type != .pencil } ?? [])
                onEvents?(pointer.ended(at: nil) + pencil.began(reading))
                pencilTouch = touch
            }
        }
        var newFinger = false
        for touch in touches {
            if touch.type == .pencil && (nativePenSupported || drawingMode) { continue }
            if touch.type != .indirectPointer && (drawingMode || held.isMouse || pencilTouch != nil || ignoredTouches.contains(touch)) {
                ignoredTouches.insert(touch)
                continue
            }
            if pencil.isDown || held.isMouse { continue }
            if touch.type == .indirectPointer {
                if keyboardSupported { onEvents?(pointer.began(at: norm(touch), mask: UInt8(truncatingIfNeeded: event?.buttonMask.rawValue ?? 1))) }
                continue
            }
            if fingersAreTouch, touch.type == .direct {
                fingerTouches.insert(touch)
                if fingers.began(ObjectIdentifier(touch), at: norm(touch), radius: fingerRadius(touch)) { newFinger = true }
                continue
            }
            let isPencil = touch.type == .pencil
            if isPencil, let reading = pencilReading(touch, clamp: true) { pressure.began(reading) }
            run(machine.touchBegan(
                at: norm(touch),
                isPencil: isPencil,
                // Known only when it isn't measured; a measured one follows with the first move.
                pressure: isPencil && pressure.isSteady ? PencilPressure.steadyPressure : 0,
                timeUs: now
            ))
        }

        noteFingers(in: event)
        if newFinger { sayFingers(edge: true) }

        let activeCount = event?.allTouches?.filter {
            $0.type == .direct && !ignoredTouches.contains($0) && !fingerTouches.contains($0) && $0.phase != .ended && $0.phase != .cancelled
        }.count ?? 0
        if activeCount >= 3 && !hudTapFired {
            hudTapFired = true
            run(machine.threeFingerTap(timeUs: now))
        }

        guard activeCount > 0, !pencil.isDown, !drawingMode else { return }
        holdTimer?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.run(self.machine.holdTimerFired(timeUs: ControlChannel.clientNowUs()))
        }
        holdTimer = work
        DispatchQueue.main.asyncAfter(
            deadline: .now() + .microseconds(Int(TouchRelayMachine.holdRightClickUs)),
            execute: work
        )
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard active else { return }
        if held.isMouse, let touch = touches.first(where: { $0.type == .pencil }) { drag(to: touch.preciseLocation(in: self)) }
        if let pencilTouch, touches.contains(pencilTouch) {
            let samples = event?.coalescedTouches(for: pencilTouch) ?? [pencilTouch]
            let events = samples.compactMap { pencilReading($0, clamp: true) }.flatMap { pencil.moved($0) }
            onEvents?(events)
            return
        }
        var moved = false
        for touch in touches where fingerTouches.contains(touch) {
            if fingers.moved(ObjectIdentifier(touch), to: fingerPoint(touch), radius: fingerRadius(touch)) { moved = true }
        }
        if moved { sayFingers(edge: false) }
        guard !pencil.isDown, !held.isMouse, let touch = touches.first(where: {
            !ignoredTouches.contains($0) && !fingerTouches.contains($0) && (!drawingMode || $0.type == .indirectPointer)
                && (!nativePenSupported || $0.type != .pencil)
        }) else { return }
        if touch.type == .indirectPointer {
            if keyboardSupported { onEvents?(pointer.moved(to: norm(touch))) }
            return
        }
        var force = touch.maximumPossibleForce > 0 ? touch.force / touch.maximumPossibleForce : 0
        if touch.type == .pencil {
            if let reading = pencilReading(touch, clamp: true) { pressure.moved(reading) }
            if pressure.isSteady { force = CGFloat(PencilPressure.steadyPressure) / 1000 }
        }
        noteFingers(in: event)
        run(machine.touchMoved(
            to: norm(touch),
            centroid: centroid(of: event),
            isPencil: touch.type == .pencil,
            force: force,
            timeUs: ControlChannel.clientNowUs()
        ))
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        finish(touches, with: event, cancelled: false)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        finish(touches, with: event, cancelled: true)
    }

    private func finish(_ touches: Set<UITouch>, with event: UIEvent?, cancelled: Bool) {
        let now = ControlChannel.clientNowUs()
        if let touch = touches.first(where: { $0.type == .pencil }) {
            tip = touch.location(in: self)
            tipIsDown = false
            if cancelled { letGo() }
            if held.isMouse {
                drag(to: touch.preciseLocation(in: self))
                held.left()
            }
        }
        if let pencilTouch, touches.contains(pencilTouch) {
            if !cancelled {
                let samples = event?.coalescedTouches(for: pencilTouch) ?? []
                onEvents?(samples.compactMap { pencilReading($0, clamp: true) }.flatMap { pencil.moved($0) })
            }
            onEvents?(pencil.ended(pencilReading(pencilTouch, clamp: true), cancelled: cancelled))
            self.pencilTouch = nil
        }
        var lifted = false
        for touch in touches {
            if fingerTouches.remove(touch) != nil {
                ignoredTouches.remove(touch)
                if fingers.ended(ObjectIdentifier(touch), at: fingerPoint(touch), cancelled: cancelled, timeUs: now) { lifted = true }
                continue
            }
            if ignoredTouches.remove(touch) != nil { continue }
            if touch.type == .pencil && (nativePenSupported || drawingMode) { continue }
            if pencil.isDown || (drawingMode && touch.type != .indirectPointer) { continue }
            if touch.type == .indirectPointer {
                if keyboardSupported { onEvents?(pointer.ended(at: norm(touch), remainingMask: UInt8(truncatingIfNeeded: event?.buttonMask.rawValue ?? 0))) }
                continue
            }
            if touch.type == .pencil { pressure.ended(completed: !cancelled) }
            run(machine.touchEnded(at: norm(touch), cancelled: cancelled, timeUs: now))
        }
        noteFingers(in: event)
        if lifted { sayFingers(edge: true) }
        let remaining = event?.allTouches?.filter { $0.phase != .ended && $0.phase != .cancelled }.count ?? 0
        if remaining == 0 {
            holdTimer?.cancel()
            holdTimer = nil
            hudTapFired = false
            onTouching?(false)
        }
    }

    private func clamped(_ location: CGPoint) -> CGPoint? {
        let rect = mapper.visibleRect
        guard rect.width > 0, rect.height > 0 else { return nil }
        return CGPoint(x: min(rect.maxX, max(rect.minX, location.x)), y: min(rect.maxY, max(rect.minY, location.y)))
    }

    private func pencilReading(_ touch: UITouch, clamp: Bool = false) -> PencilReading? {
        var location = touch.preciseLocation(in: self)
        if clamp {
            guard let inside = clamped(location) else { return nil }
            location = inside
        }
        guard let point = point(location) else { return nil }
        return PencilReading(point: point, force: touch.force, maximumForce: touch.maximumPossibleForce,
            altitude: touch.altitudeAngle, azimuth: touch.azimuthAngle(in: self),
            timeUs: UInt64(max(0, touch.timestamp) * 1_000_000),
            expectsForce: touch.estimatedPropertiesExpectingUpdates.contains(.force))
    }

    @objc private func pencilHovered(_ gesture: UIHoverGestureRecognizer) {
        let isOver = gesture.state == .began || gesture.state == .changed
        hover(isOver ? gesture.location(in: self) : nil, altitude: gesture.altitudeAngle, azimuth: gesture.azimuthAngle(in: self))
    }

    /// The tip is over the picture, or no longer.
    private func hover(_ location: CGPoint?, altitude: CGFloat, azimuth: CGFloat) {
        guard active else { return }
        if let menu, menu.isOpen {
            if let location { menu.hover(at: convert(location, to: nil)) }
            return
        }
        if let location { tip = location }
        if held.isMouse {
            // Hovering also ends where the tip touches.
            if let location { drag(to: location) } else if !tipIsDown { held.left() }
            return
        }
        guard nativePenSupported, !pencil.isDown else { return }
        if let point = location.flatMap(point) {
            onEvents?(pencil.hover(PencilReading(point: point, force: 0, maximumForce: 1, altitude: altitude, azimuth: azimuth,
                                                 timeUs: ControlChannel.clientNowUs())))
        } else {
            onEvents?(pencil.hover(nil))
        }
    }
}

extension RelayTouchUIView: PencilPad {
    var place: CGRect { convert(bounds, to: nil) }
    var lastTip: CGPoint? { tip.map { convert($0, to: nil) } }
    var isDrawing: Bool { tipIsDown || pencil.isDown || held.what != nil }
    func leaveComputer() { onEvents?(pencil.cancel()) }
    func tip(at point: CGPoint) -> DeckTip? {
        clamped(convert(point, from: nil)).flatMap(self.point).map { DeckTip(x: $0.x, y: $0.y) }
    }

    /// The computer takes keys and a mouse's other buttons, or neither.
    func hold(_ hold: PencilHold, at tip: CGPoint?, midStroke: Bool) -> Bool {
        guard active, supportsHolds, keyboardSupported, held.what == nil, midStroke || !isDrawing else { return false }
        if hold == .middle {
            // Windows takes a pen before a mouse, so the pen goes first. The
            // line so far stays.
            endContacts(pencil.isDown ? pencil.ended(nil, cancelled: false) : pencil.cancel())
        }
        let events = held.began(
            hold, at: tip.flatMap { point(convert($0, from: nil)) }, isMac: keyboardKind == .mac)
        onEvents?(keyboard.pencil(events))
        return true
    }

    func holdMoved(to tip: CGPoint) {
        // The tip on the glass says it better.
        if held.isMouse, !tipIsDown { drag(to: convert(tip, from: nil)) }
    }

    /// The button is pressed on the picture only. A drag past it stays on its edge.
    private func drag(to location: CGPoint) {
        let events = held.moved(to: (held.isPressed ? clamped(location) : location).flatMap(point))
        if !events.isEmpty { onEvents?(events) }
    }

    func letGo() {
        let events = keyboard.pencil(held.ended())
        if !events.isEmpty { (onRelease ?? onEvents)?(events) }
    }
}

#if DEBUG
extension RelayTouchUIView: PencilPlayed {
    func play(_ step: PencilStep, on location: CGPoint) {
        if step != .over { tipIsDown = step != .up }
        guard step != .over, !held.isMouse else { return hover(location, altitude: 1, azimuth: 0) }
        guard let point = clamped(location).flatMap(point) else { return }
        let sample = PencilReading(point: point, force: 0.5, maximumForce: 1, altitude: 1, azimuth: 0, timeUs: ControlChannel.clientNowUs())
        switch step {
        case .down: onEvents?(pencil.began(sample))
        case .drawn: onEvents?(pencil.moved(sample))
        case .over, .up:
            tip = location
            onEvents?(pencil.ended(sample, cancelled: false))
        }
    }
}
#endif

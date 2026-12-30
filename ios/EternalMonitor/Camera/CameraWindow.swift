import SwiftUI

/// Shows the camera's question, its red edge and Stop in a window of their
/// own, over sheets and all else in the app. iPadOS draws only the keyboard
/// over it: Stop and the edge stay above that, and it goes away while the
/// question is there. The window exists only while there is something to show,
/// and touches beside its controls go to the window below.
struct CameraLayer: ViewModifier {
    @ObservedObject var model: CameraModel
    @ObservedObject var microphone: MicCapture
    /// The PC's screen is on this device. Else the camera has it all.
    let overPicture: Bool
    @State private var notice: CameraNotice?
    @State private var stopHeight: CGFloat = 0

    func body(content: Content) -> some View {
        content
            .environment(\.micStopRoom, microphone.phase == .off ? 0 : stopHeight)
            .background(CameraWindowHolder(isShown: hasItAll || model.phase.isFilming || notice != nil || microphone.phase != .off,
                                           hasItAll: hasItAll,
                                           overlay: CameraOverlay(model: model, microphone: microphone, overPicture: overPicture,
                                                                  notice: $notice, stopHeight: $stopHeight))
                .accessibilityHidden(true))
            .onChange(of: model.phase) { old, new in
                notice = CameraNotice(from: old, to: new, overPicture: overPicture)
                if let words = notice?.words ?? announcement(from: old, to: new) { AccessibilityNotification.Announcement(words).post() }
            }
            .task(id: notice) {
                guard let shown = notice else { return }
                try? await Task.sleep(for: .seconds(shown.asksAgain || shown.offersAgain ? 8 : 4))
                if !Task.isCancelled { notice = nil }
            }
    }

    /// Nothing below can be touched.
    private var hasItAll: Bool {
        if model.asksAbout != nil { return true }
        return switch model.phase {
        case .idle: false
        case .asking, .off(.notAllowed): true
        case .starting, .on, .off: !overPicture
        }
    }

    private func announcement(from old: CameraModel.Phase, to new: CameraModel.Phase) -> String? {
        !old.isFilming && new.isFilming ? L("Camera on") : nil
    }
}

extension View {
    /// Touches here are the camera's, also while the rest goes to the window
    /// below.
    func takesTouches() -> some View { modifier(TakesTouches()) }
}

private struct TakesTouches: ViewModifier {
    @State private var id = UUID()
    @Environment(\.cameraControls) private var controls

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { controls?.places[id] = $0 }
            .onDisappear { controls?.places[id] = nil }
    }
}

/// Where the camera's controls are, in the window.
@MainActor
private final class CameraControls {
    var places: [UUID: CGRect] = [:]
}

private struct CameraControlsKey: EnvironmentKey {
    static let defaultValue: CameraControls? = nil
}

private extension EnvironmentValues {
    var cameraControls: CameraControls? {
        get { self[CameraControlsKey.self] }
        set { self[CameraControlsKey.self] = newValue }
    }
}

private struct CameraWindowHolder: UIViewRepresentable {
    let isShown: Bool
    let hasItAll: Bool
    let overlay: CameraOverlay

    func makeUIView(context: Context) -> Holder { Holder() }
    func updateUIView(_ view: Holder, context: Context) { view.show(self) }
    static func dismantleUIView(_ view: Holder, coordinator: ()) { view.close() }

    final class Holder: UIView {
        private var top: CameraWindow?
        private var last: CameraWindowHolder?
        private var closes: Task<Void, Never>?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            if window == nil { close() } else if let last { show(last) }
        }

        func show(_ holder: CameraWindowHolder) {
            last = holder
            guard let scene = window?.windowScene else { return }
            guard holder.isShown || top != nil else { return }
            if top == nil { top = CameraWindow(scene) }
            top?.show(holder.overlay, hasItAll: holder.hasItAll)
            closes?.cancel()
            guard !holder.isShown else { return }
            // Once it has faded out.
            closes = Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(300))
                if !Task.isCancelled { self?.close() }
            }
        }

        func close() {
            top?.hasItAll = false
            top?.isHidden = true
            top = nil
        }
    }
}

private final class CameraWindow: UIWindow {
    /// Before iPadOS drew the keyboard itself, its window was at ten million.
    private static let overTheKeyboard = UIWindow.Level(10_000_001)

    private let controls = CameraControls()
    /// Keys and all touches come here. The keyboard is the key window's.
    var hasItAll = false {
        didSet {
            guard hasItAll != oldValue else { return }
            accessibilityViewIsModal = hasItAll
            if hasItAll { makeKey() } else { below?.makeKey() }
        }
    }
    private var below: UIWindow? { windowScene?.windows.first { !($0 is CameraWindow) } }

    init(_ scene: UIWindowScene) {
        super.init(windowScene: scene)
        windowLevel = Self.overTheKeyboard
        backgroundColor = .clear
        overrideUserInterfaceStyle = .dark
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func show(_ overlay: CameraOverlay, hasItAll: Bool) {
        let content = AnyView(overlay.environment(\.cameraControls, controls).appLanguage())
        if let page = rootViewController as? Page {
            page.rootView = content
        } else {
            let page = Page(rootView: content)
            page.view.backgroundColor = .clear
            rootViewController = page
            isHidden = false
        }
        self.hasItAll = hasItAll
        (rootViewController as? Page)?.follow()
    }

    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        guard hasItAll || controls.places.values.contains(where: { $0.contains(point) }) else { return nil }
        return super.hitTest(point, with: event)
    }

    /// The top window decides about the status bar and the like. This one
    /// leaves them as the window below has them.
    private final class Page: UIHostingController<AnyView> {
        private var top: CameraWindow? { view.window as? CameraWindow }
        private var below: UIViewController? { top?.below?.rootViewController }

        func follow() {
            setNeedsStatusBarAppearanceUpdate()
            setNeedsUpdateOfHomeIndicatorAutoHidden()
            setNeedsUpdateOfScreenEdgesDeferringSystemGestures()
            setNeedsUpdateOfPrefersPointerLocked()
        }

        override var prefersStatusBarHidden: Bool { super.prefersStatusBarHidden || below?.prefersStatusBarHidden == true }
        override var preferredStatusBarStyle: UIStatusBarStyle { .lightContent }
        override var prefersHomeIndicatorAutoHidden: Bool { below?.prefersHomeIndicatorAutoHidden == true }
        override var prefersPointerLocked: Bool { top?.hasItAll == false && below?.prefersPointerLocked == true }
        override var preferredScreenEdgesDeferringSystemGestures: UIRectEdge { below?.preferredScreenEdgesDeferringSystemGestures ?? [] }
    }
}

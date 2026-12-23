import AVFoundation
import SwiftUI

/// While a program on the PC wants the camera: the question, and from the yes
/// on a red edge, oneself, and Stop. `CameraLayer` puts it over everything.
struct CameraOverlay: View {
    @ObservedObject var model: CameraModel
    /// The PC's screen is on this device. Else the camera has it all.
    let overPicture: Bool
    @Binding var notice: CameraNotice?
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            switch model.phase {
            case .idle:
                EmptyView()
            case .asking:
                question(refused: false)
            case .off(.notAllowed):
                question(refused: true)
            case .starting(let side):
                camera(side, limit: nil)
            case .on(let side, let limit):
                camera(side, limit: limit)
            case .off:
                if !overPicture { CameraWaits(model: model).transition(.opacity) }
            }
            if let notice {
                CameraNoticeView(notice: notice) {
                    self.notice = nil
                    model.ask()
                }
                .takesTouches()
                .frame(maxHeight: .infinity, alignment: .bottom)
                .padding(.bottom, 24)
                .transition(.opacity)
            }
        }
        .animation(Motion.fade, value: model.phase)
        .animation(Motion.fade, value: notice)
    }

    @ViewBuilder
    private func camera(_ side: CameraSide, limit: CameraQuality.Limit?) -> some View {
        if overPicture {
            CameraBar(model: model, side: side, limit: limit)
                .takesTouches()
                .padding(12)
                .frame(maxHeight: .infinity, alignment: .bottom)
                .transition(reduceMotion ? .opacity : .move(edge: .bottom).combined(with: .opacity))
        } else {
            CameraScreen(model: model, side: side, limit: limit).transition(.opacity)
        }
        RedEdge()
    }

    private func question(refused: Bool) -> some View {
        ZStack {
            Color.black.opacity(0.5).ignoresSafeArea().accessibilityHidden(true)
            CameraQuestion(model: model, refused: refused)
        }
        .transition(.opacity)
        .accessibilityAddTraits(.isModal)
    }
}

/// "Zoom wants to use this iPad's camera.": Front, Back or Not now.
private struct CameraQuestion: View {
    @ObservedObject var model: CameraModel
    let refused: Bool
    @Environment(\.openURL) private var openURL
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        // Where the largest text doesn't fit, only the words scroll: the answers
        // stay in view, in a low window beside them.
        ViewThatFits(in: .vertical) {
            card { VStack(spacing: 17) { words; answers } }
                .frame(maxWidth: 460)
            card { VStack(spacing: 17) { ScrollView { words }.frame(minHeight: 140, idealHeight: 140, maxHeight: .infinity); answers } }
                .frame(maxWidth: 460)
            card { HStack(spacing: 17) { ScrollView { words }; answers } }
                .frame(maxWidth: 760)
        }
        .padding(16)
    }

    private var title: String {
        let device = UIDevice.current.model
        return model.program.map { L("\($0) wants to use this \(device)'s camera.") }
            ?? L("A program on \(model.pc) wants to use this \(device)'s camera.")
    }

    private func card(@ViewBuilder _ content: () -> some View) -> some View {
        content()
            .multilineTextAlignment(.center)
            .padding(22)
            .frame(maxWidth: .infinity)
            .background(Theme.surface, in: RoundedRectangle(cornerRadius: 26, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 26, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("camera.question")
    }

    private var words: some View {
        VStack(spacing: 0) {
            Image(systemName: "video.fill")
                .font(.system(size: 22, weight: .semibold))
                .foregroundStyle(Theme.text)
                .frame(width: 56, height: 56)
                .background(Theme.surfaceRaised, in: Circle())
                .accessibilityHidden(true)
            Text(title)
                .font(.app(23, .semibold, relativeTo: .title2))
                .foregroundStyle(Theme.text)
                .accessibilityAddTraits(.isHeader)
                .padding(.top, 12)
            Text(refused ? L("The camera is turned off for EternalMonitor in Settings.") : L("It stays off until you choose. No sound is sent."))
                .font(.app(16, relativeTo: .body))
                .foregroundStyle(Theme.textMuted)
                .padding(.top, 7)
        }
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity)
    }

    private var answers: some View {
        VStack(spacing: 10) {
            if refused {
                Button(L("Open Settings")) {
                    if let settings = URL(string: UIApplication.openSettingsURLString) { openURL(settings) }
                }
                .buttonStyle(PrimaryButtonStyle())
                .accessibilityIdentifier("camera.settings")
            } else {
                let sides = textSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 10)) : AnyLayout(HStackLayout(spacing: 10))
                sides {
                    ForEach(CameraSide.allCases, id: \.self) { side in
                        Button(side.name) { model.start(side) }
                            .buttonStyle(PrimaryButtonStyle())
                            .accessibilityLabel(side.fullName)
                            .accessibilityIdentifier("camera.\(side)")
                    }
                }
            }
            Button(L("Not now")) { model.notNow() }
                .buttonStyle(SecondaryButtonStyle())
                .accessibilityIdentifier("camera.notNow")
        }
        // Else the two sides' buttons stay low under large text.
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity)
    }
}

/// Oneself over the whole screen, when the PC's screen isn't here.
private struct CameraScreen: View {
    @ObservedObject var model: CameraModel
    let side: CameraSide
    let limit: CameraQuality.Limit?

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            CameraPreview(session: model.session, phase: model.phase).ignoresSafeArea()
            VStack(alignment: .leading) {
                VStack(alignment: .leading, spacing: 2) {
                    CameraOnLabel()
                    if let limit { Text(limit.words).font(.app(14, relativeTo: .footnote)).foregroundStyle(Theme.text) }
                }
                .padding(.horizontal, 15)
                .padding(.vertical, 9)
                .background(Theme.canvas.opacity(0.85), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .accessibilityElement(children: .combine)
                Spacer()
                HStack(spacing: 10) {
                    FlipButton(model: model, side: side)
                    Button(L("Stop the camera")) { model.stop() }
                        .buttonStyle(StopButtonStyle(fills: true))
                        .accessibilityIdentifier("camera.stop")
                }
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
            }
            .padding(24)
        }
        .statusBarHidden()
    }
}

/// Over the PC's screen: small, at the bottom.
private struct CameraBar: View {
    @ObservedObject var model: CameraModel
    let side: CameraSide
    let limit: CameraQuality.Limit?

    var body: some View {
        // Oneself is smaller on a narrow screen, so that the words fit. The
        // largest text has its own row.
        ViewThatFits(in: .horizontal) {
            card { HStack(spacing: 13) { preview(88); words; buttons } }
            card { HStack(spacing: 13) { preview(44); words; buttons } }
            card { HStack(spacing: 13) { words; buttons } }
            card { VStack(alignment: .leading, spacing: 9) { words; buttons } }
        }
        // It lies over the PC's screen: more would cover too much of it.
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("camera.bar")
    }

    private func preview(_ width: CGFloat) -> some View {
        CameraPreview(session: model.session, phase: model.phase)
            .frame(width: width, height: 60)
            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    private var words: some View {
        VStack(alignment: .leading, spacing: 2) {
            CameraOnLabel()
            Text(limit?.words ?? side.fullName)
                .font(.app(14, relativeTo: .footnote))
                .foregroundStyle(Theme.textMuted)
                // Long words take a second line instead of oneself's place.
                .frame(idealWidth: 90, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }

    private var buttons: some View {
        HStack(spacing: 13) {
            FlipButton(model: model, side: side)
            Button { model.stop() } label: { Text(L("Stop")).lineLimit(1) }
                .buttonStyle(StopButtonStyle(fills: false))
                .accessibilityLabel(L("Stop the camera"))
                .accessibilityIdentifier("camera.stop")
        }
        .fixedSize()
    }

    private func card(@ViewBuilder _ content: () -> some View) -> some View {
        content()
            .padding(9)
            .background(Theme.surface.opacity(0.97), in: RoundedRectangle(cornerRadius: 22, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
            .shadow(color: .black.opacity(0.5), radius: 18, y: 8)
    }
}

private struct CameraOnLabel: View {
    var body: some View {
        HStack(spacing: 9) {
            Circle().fill(CameraRed.light).frame(width: 9, height: 9)
            Text(L("Camera on")).font(.app(16, .semibold, relativeTo: .body)).foregroundStyle(Theme.text)
                .lineLimit(1)
        }
    }
}

private struct FlipButton: View {
    @ObservedObject var model: CameraModel
    let side: CameraSide

    var body: some View {
        Button { model.flip() } label: { Image(systemName: "arrow.triangle.2.circlepath.camera").font(.system(size: 19, weight: .medium)) }
            .buttonStyle(FlipButtonStyle())
            .accessibilityLabel(L("Use the other camera"))
            .accessibilityValue(side.fullName)
            .accessibilityIdentifier("camera.flip")
    }

    private struct FlipButtonStyle: ButtonStyle {
        func makeBody(configuration: Configuration) -> some View {
            configuration.label
                .foregroundStyle(Theme.text)
                .frame(width: 52, height: 52)
                .background(Theme.surfaceRaised.opacity(0.95), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .opacity(configuration.isPressed ? 0.7 : 1)
        }
    }
}

/// While the camera is off and has the screen to itself.
private struct CameraWaits: View {
    @ObservedObject var model: CameraModel

    var body: some View {
        VStack(spacing: 8) {
            Text(model.program ?? model.pc).font(.app(24, .semibold, relativeTo: .title2)).foregroundStyle(Theme.text)
            Text(L("It would still like to use the camera."))
                .font(.app(16, relativeTo: .body)).foregroundStyle(Theme.textMuted)
                .multilineTextAlignment(.center)
            Button { model.ask() } label: { Label(L("Choose a camera"), systemImage: "video") }
                .buttonStyle(SecondaryButtonStyle())
                .frame(maxWidth: 280)
                .padding(.top, 14)
                .accessibilityIdentifier("camera.askAgain")
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.canvas.ignoresSafeArea())
    }
}

/// In Settings. Off, no program can even ask.
struct CameraSwitch: View {
    @ObservedObject var model: CameraModel

    var body: some View {
        SettingsSwitch(title: L("Camera for video calls"), detail: L("For programs on your PC. You are asked each time."),
                       isOn: $model.isSwitchedOn, id: "settings.camera")
    }
}

/// What just happened, for a moment. Over the PC's screen also the way back
/// to the question.
struct CameraNotice: Equatable {
    var words: String
    var asksAgain = false

    @MainActor
    init?(from old: CameraModel.Phase, to new: CameraModel.Phase, overPicture: Bool) {
        let device = UIDevice.current.model
        switch new {
        case .off(.ended(.tooWarm)):
            words = L("The \(device) got too warm. The camera is off.")
        case .off(.ended(.noCamera)):
            words = L("The camera stopped. Another app may be using it.")
        case .off(.ended(.notAlone)):
            words = L("The camera only works while no other app is on the screen.")
        case .off(.ended(.noPicture)):
            words = L("No picture came from the camera, so it is off.")
        case .off(.notNow) where overPicture, .off(.stopped) where overPicture:
            words = L("The PC wants the camera")
            asksAgain = true
        case .idle:
            guard old.isFilming else { return nil }
            words = L("The camera is off")
        default: return nil
        }
    }
}

private struct CameraNoticeView: View {
    let notice: CameraNotice
    let ask: () -> Void

    var body: some View {
        if notice.asksAgain {
            Button(action: ask) { Label(notice.words, systemImage: "video") }
                .buttonStyle(PillButtonStyle(fill: Theme.surfaceRaised))
                .accessibilityIdentifier("camera.askAgain")
        } else {
            Text(notice.words)
                .font(.app(16, .medium, relativeTo: .body))
                .foregroundStyle(Theme.text)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 20)
                .padding(.vertical, 12)
                .background(Theme.surfaceRaised, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
                .padding(.horizontal, 16)
                .allowsHitTesting(false)
                .accessibilityIdentifier("camera.notice")
        }
    }
}

private enum CameraRed {
    static let light = Color(hex: 0xEF4444)
    static let button = Color(hex: 0xDC2626)
}

/// Around the whole screen while the camera is on, or what the keyboard
/// leaves of it.
private struct RedEdge: View {
    var body: some View {
        RoundedRectangle(cornerRadius: 18, style: .continuous)
            .strokeBorder(CameraRed.light, lineWidth: 6)
            .ignoresSafeArea(.container)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}

private struct StopButtonStyle: ButtonStyle {
    let fills: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.app(16, .semibold, relativeTo: .headline))
            .foregroundStyle(.white)
            .padding(.horizontal, 18)
            .frame(maxWidth: fills ? .infinity : nil, minHeight: 52)
            .background(CameraRed.button, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            .opacity(configuration.isPressed ? 0.8 : 1)
    }
}

extension CameraSide {
    /// On the two buttons of the question.
    var name: String { self == .front ? L("camera.front") : L("camera.back") }
    var fullName: String { self == .front ? L("Front camera") : L("Back camera") }
}

private extension CameraQuality.Limit {
    @MainActor var words: String {
        switch self {
        case .warm: L("Less sharp, the \(UIDevice.current.model) is warm")
        case .network: L("Less sharp, the connection is weak")
        }
    }
}

/// Oneself, as in a mirror with the front camera. The PC gets the picture the
/// way round it is.
private struct CameraPreview: UIViewRepresentable {
    let session: AVCaptureSession?
    /// With it changes the camera in the session.
    let phase: CameraModel.Phase

    func makeUIView(context: Context) -> PreviewView {
        let view = PreviewView()
        view.isAccessibilityElement = false
        view.backgroundColor = UIColor(Theme.surfaceRaised)
        return view
    }

    func updateUIView(_ view: PreviewView, context: Context) { view.show(session) }

    static func dismantleUIView(_ view: PreviewView, coordinator: ()) { view.show(nil) }

    final class PreviewView: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        private var preview: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
        private var rotation: AVCaptureDevice.RotationCoordinator?
        private var rotates: NSKeyValueObservation?
        private weak var camera: AVCaptureDevice?

        func show(_ session: AVCaptureSession?) {
            if preview.session !== session {
                preview.session = session
                preview.videoGravity = .resizeAspectFill
            }
            let camera = (session?.inputs.first as? AVCaptureDeviceInput)?.device
            guard camera !== self.camera else { return }
            self.camera = camera
            rotates = nil
            rotation = camera.map { AVCaptureDevice.RotationCoordinator(device: $0, previewLayer: preview) }
            rotates = rotation?.observe(\.videoRotationAngleForHorizonLevelPreview, options: .initial) { [weak self] rotation, _ in
                let angle = rotation.videoRotationAngleForHorizonLevelPreview
                DispatchQueue.main.async {
                    guard let connection = self?.preview.connection, connection.isVideoRotationAngleSupported(angle) else { return }
                    connection.videoRotationAngle = angle
                }
            }
        }
    }
}

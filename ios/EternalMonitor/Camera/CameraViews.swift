import AVFoundation
import SwiftUI

/// CameraLayer keeps the consent prompt, preview, status and Stop above the app.
struct CameraOverlay: View {
    @ObservedObject var model: CameraModel
    @ObservedObject var microphone: MicCapture
    /// The PC's screen is on this device. Else the camera has it all.
    let overPicture: Bool
    @Binding var notice: CameraNotice?
    var stopHeight: Binding<CGFloat> = .constant(0)
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            // One view from the yes on: the first picture changes only what it
            // says.
            if let (side, limit) = model.phase.filming { camera(side, limit: limit) } else { idle }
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
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .safeAreaInset(edge: .top, spacing: 0) {
            MicStop(mic: microphone)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { stopHeight.wrappedValue = $0 }
        }
        .animation(Motion.fade, value: model.phase)
        .animation(Motion.fade, value: model.asksAbout)
        .animation(Motion.fade, value: notice)
    }

    @ViewBuilder
    private var idle: some View {
        switch model.phase {
        case .asking:
            question(.camera)
        case .off(.notAllowed):
            question(.refused)
        case .off:
            if !overPicture { CameraWaits(model: model).transition(.opacity) }
        case .idle, .starting, .on:
            EmptyView()
        }
    }

    @ViewBuilder
    private func camera(_ side: CameraSide, limit: CameraQuality.Limit?) -> some View {
        // The question has a Stop of its own.
        if overPicture, model.asksAbout == nil {
            CameraBar(model: model, side: side, limit: limit)
                .takesTouches()
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { model.barHeight = $0 }
                .padding(CameraModel.barMargin)
                .frame(maxHeight: .infinity, alignment: .bottom)
                .transition(reduceMotion ? .opacity : .move(edge: .bottom).combined(with: .opacity))
        } else if !overPicture {
            CameraScreen(model: model, side: side, limit: limit).transition(.opacity)
        }
        if let other = model.asksAbout { question(.other(other)) }
    }

    private func question(_ about: CameraQuestion.About) -> some View {
        ZStack {
            Color.black.opacity(0.5).ignoresSafeArea().accessibilityHidden(true)
            CameraQuestion(model: model, about: about)
        }
        .transition(.opacity)
        // The window is modal so VoiceOver can still reach Microphone Stop.
    }
}

/// "“Zoom” wants to use this iPad's camera.": Front, Back or Not now. Or while
/// the camera is on, whether another program may see it, too.
private struct CameraQuestion: View {
    enum About: Equatable {
        case camera
        /// The app may not use the camera.
        case refused
        case other(CameraWanted.Other)
    }

    @ObservedObject var model: CameraModel
    let about: About
    @Environment(\.openURL) private var openURL
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        // Where the largest text doesn't fit, the question and the answers stay
        // in view, in a low window beside each other. Only the rest scrolls.
        ViewThatFits(in: .vertical) {
            card {
                VStack(spacing: 17) {
                    VStack(spacing: 7) { icon; title; detail }
                        .fixedSize(horizontal: false, vertical: true)
                    answers
                }
            }
            .frame(maxWidth: 460)
            card { VStack(spacing: 17) { shortWords(scrolls: 60); answers } }
                .frame(maxWidth: 460)
            card {
                HStack(spacing: 17) {
                    shortWords(scrolls: 0)
                    // Larger, the longest word breaks.
                    answers.dynamicTypeSize(...DynamicTypeSize.accessibility3)
                }
            }
                .frame(maxWidth: 760)
        }
        .padding(16)
    }

    private var question: String {
        let device = UIDevice.current.model
        if case .other(let other) = about {
            return other.program.map { L("“\($0)” wants to use the camera, too.") }
                ?? L("Another program on \(model.pc) wants to use the camera, too.")
        }
        return model.program.map { L("“\($0)” wants to use this \(device)'s camera.") }
            ?? L("A program on \(model.pc) wants to use this \(device)'s camera.")
    }

    private var rest: String {
        switch about {
        case .camera: L("The camera stays off until you choose. Microphone sharing is separate.")
        case .refused: L("The camera is turned off for EternalMonitor in Settings.")
        case .other: L("No program sees the camera until you choose.")
        }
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

    private var icon: some View {
        Image(systemName: "video.fill")
            .font(.system(size: 22, weight: .semibold))
            .foregroundStyle(Theme.text)
            .frame(width: 56, height: 56)
            .background(Theme.surfaceRaised, in: Circle())
            .padding(.bottom, 5)
            .accessibilityHidden(true)
    }

    private var title: some View {
        Text(question.keptTogether)
            .accessibilityLabel(question)
            .font(.app(23, .semibold, relativeTo: .title2))
            .foregroundStyle(Theme.text)
            .frame(maxWidth: .infinity)
            .accessibilityAddTraits(.isHeader)
            .accessibilityIdentifier("camera.title")
    }

    private var detail: some View {
        Text(rest)
            .font(.app(16, relativeTo: .body))
            .foregroundStyle(Theme.textMuted)
            .frame(maxWidth: .infinity)
    }

    /// All of the question, whatever it costs the rest.
    private func shortWords(scrolls height: CGFloat) -> some View {
        VStack(spacing: 7) {
            title.minimumScaleFactor(0.5).layoutPriority(1)
            ScrollView { detail }.frame(minHeight: height, idealHeight: height, maxHeight: 120)
        }
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
    }

    private var answers: some View {
        VStack(spacing: 10) {
            switch about {
            case .camera:
                let sides = textSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 10)) : AnyLayout(HStackLayout(spacing: 10))
                sides {
                    ForEach(CameraSide.allCases, id: \.self) { side in
                        Button(side.name) { model.start(side) }
                            .buttonStyle(PrimaryButtonStyle())
                            .accessibilityLabel(side.fullName)
                            .accessibilityIdentifier("camera.\(side)")
                    }
                }
            case .refused:
                Button(L("Open Settings")) {
                    if let settings = URL(string: UIApplication.openSettingsURLString) { openURL(settings) }
                }
                .buttonStyle(PrimaryButtonStyle())
                .accessibilityIdentifier("camera.settings")
            case .other:
                Button(L("Allow")) { model.answerOther(maySee: true) }
                    .buttonStyle(PrimaryButtonStyle())
                    .accessibilityIdentifier("camera.allow")
            }
            Button(L("Not now")) {
                if case .other = about { model.answerOther(maySee: false) } else { model.notNow() }
            }
            .buttonStyle(SecondaryButtonStyle())
            .accessibilityIdentifier("camera.notNow")
            if case .other = about {
                Button(L("Stop the camera")) { model.stop() }
                    .buttonStyle(StopButtonStyle(fills: true))
                    .accessibilityIdentifier("camera.stop")
            }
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
            CameraPreview(preview: model.previewLayer, phase: model.phase).ignoresSafeArea()
            if model.asksAbout == nil { controls }
        }
        .statusBarHidden()
    }

    private var controls: some View {
        VStack(alignment: .leading) {
            VStack(alignment: .leading, spacing: 2) {
                CameraOnLabel(model: model)
                if let words = model.whatHelps ?? limit?.words {
                    Text(words).font(.app(14, relativeTo: .footnote)).foregroundStyle(Theme.text)
                }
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
        // Any larger, and a narrow screen breaks a long word or cuts the
        // sentence off.
        .dynamicTypeSize(...DynamicTypeSize.accessibility3)
        .padding(24)
    }
}

/// Over the desktop, keep Stop separate from the disclosure hit target.
struct CompactCameraBar: View {
    let expand: () -> Void
    let stop: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Button(action: expand) {
                HStack(spacing: 6) {
                    Circle().fill(CameraRed.light).frame(width: 9, height: 9)
                    Text(L("Camera on"))
                        .font(.app(13, .semibold, relativeTo: .subheadline))
                        .foregroundStyle(Theme.text)
                        .lineLimit(2)
                }
                .padding(.leading, 10)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("camera.expand")
            .accessibilityHint(L("Show"))
            Button(action: stop) {
                Text(L("Stop"))
                    .font(.app(14, .semibold, relativeTo: .subheadline))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 12)
                    .frame(minWidth: 52, minHeight: 34)
                    .background(CameraRed.button, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .fixedSize()
            .accessibilityLabel(L("Stop the camera"))
            .accessibilityIdentifier("camera.stop")
        }
        .padding(.trailing, 6)
        .padding(.vertical, 1)
        .background(Theme.surface.opacity(0.97), in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous)
            .strokeBorder(Theme.borderStrong, lineWidth: 1).allowsHitTesting(false))
        .shadow(color: .black.opacity(0.24), radius: 6, y: 2)
    }
}

/// The compact status opens the preview and camera switch. Keep warnings
/// readable whenever another program blocks the feed or quality is limited.
private struct CameraBar: View {
    @ObservedObject var model: CameraModel
    let side: CameraSide
    let limit: CameraQuality.Limit?

    private var needsDetails: Bool { model.hiddenBy != nil || limit != nil }

    var body: some View {
        Group {
            if model.previewExpanded || needsDetails {
                details
            } else {
                CompactCameraBar(expand: { model.previewExpanded = true }, stop: { model.stop() })
            }
        }
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("camera.bar")
    }

    private var details: some View {
        // Oneself is smaller on a narrow screen, so that the words fit. The
        // largest text has its own row.
        ViewThatFits(in: .horizontal) {
            card { HStack(spacing: 13) { preview(88); words; buttons } }
            card { HStack(spacing: 13) { preview(44); words; buttons } }
            card { HStack(spacing: 13) { words; buttons } }
            card { VStack(alignment: .leading, spacing: 9) { words; buttons } }
        }
    }

    private func preview(_ width: CGFloat) -> some View {
        CameraPreview(preview: model.previewLayer, phase: model.phase)
            .frame(width: width, height: 60)
            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder private var words: some View {
        if needsDetails {
            descriptionLabel
        } else {
            Button { model.previewExpanded = false } label: {
                HStack(spacing: 6) {
                    descriptionLabel
                    Image(systemName: "chevron.down")
                        .font(.system(size: 11, weight: .bold))
                        .foregroundStyle(Theme.textMuted)
                }
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("camera.collapse")
            .accessibilityHint(L("Close"))
        }
    }

    private var descriptionLabel: some View {
        VStack(alignment: .leading, spacing: 2) {
            CameraOnLabel(model: model).lineLimit(1)
            Text(model.whatHelps ?? limit?.words ?? side.fullName)
                .font(.app(14, relativeTo: .footnote))
                .foregroundStyle(model.whatHelps == nil ? Theme.textMuted : Theme.text)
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

private extension CameraModel {
    /// While no program sees a camera that is on.
    var whatHelps: String? {
        hiddenBy.map { other in
            other.program.map { L("Close “\($0)” on your PC to go on.") } ?? L("Close the other program on your PC to go on.")
        }
    }
}

private struct CameraOnLabel: View {
    @ObservedObject var model: CameraModel

    var body: some View {
        HStack(spacing: 9) {
            Circle().fill(CameraRed.light).frame(width: 9, height: 9)
            Text(model.hiddenBy == nil ? L("Camera on") : L("No program sees the camera")).font(.app(16, .semibold, relativeTo: .body)).foregroundStyle(Theme.text)
                .minimumScaleFactor(0.6)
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
        SettingsSwitch(title: L("Camera for video calls"), detail: L("For programs on your computer. You are asked each time."),
                       isOn: $model.isSwitchedOn, id: "settings.camera")
    }
}

/// What just happened, for a moment. Over the PC's screen also the way back
/// to the question.
struct CameraNotice: Equatable {
    var words: String
    /// The words are a button that asks again.
    var asksAgain = false
    /// A button that asks again is under the words.
    var offersAgain = false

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
            // Else there is one on the screen already.
            offersAgain = overPicture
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
            VStack(spacing: 10) {
                Text(notice.words)
                    .font(.app(16, .medium, relativeTo: .body))
                    .foregroundStyle(Theme.text)
                    .multilineTextAlignment(.center)
                    .accessibilityIdentifier("camera.notice")
                if notice.offersAgain {
                    Button(action: ask) { Label(L("Choose a camera"), systemImage: "video") }
                        .buttonStyle(PillButtonStyle())
                        .accessibilityIdentifier("camera.askAgain")
                }
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
            .background(Theme.surfaceRaised, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
            .padding(.horizontal, 16)
            // What is under it can be touched.
            .allowsHitTesting(notice.offersAgain)
        }
    }
}

private enum CameraRed {
    static let light = Color(hex: 0xEF4444)
    static let button = Color(hex: 0xDC2626)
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
/// way round it is. The camera's own layer moves here and away again, so that
/// no view changes anything about a camera that runs.
private struct CameraPreview: UIViewRepresentable {
    let preview: CameraPreviewLayer?
    /// The model says nothing when there is a layer. This changes then.
    let phase: CameraModel.Phase

    func makeUIView(context: Context) -> Host {
        let view = Host()
        view.isAccessibilityElement = false
        view.backgroundColor = UIColor(Theme.surfaceRaised)
        view.clipsToBounds = true
        return view
    }

    func updateUIView(_ view: Host, context: Context) { view.show(preview) }

    static func dismantleUIView(_ view: Host, coordinator: ()) { view.show(nil) }

    final class Host: UIView {
        private var preview: CameraPreviewLayer?

        func show(_ new: CameraPreviewLayer?) {
            guard new !== preview else { return }
            // Another view may have it by now.
            if preview?.superlayer === layer { preview?.removeFromSuperlayer() }
            preview = new
            take()
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            take()
        }

        /// The view that came to the screen last shows it.
        private func take() {
            guard window != nil, let preview, preview.superlayer !== layer else { return }
            layer.addSublayer(preview)
            fit()
            // Not within the view's own update.
            DispatchQueue.main.async { preview.onShown?() }
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            fit()
        }

        private func fit() {
            guard let preview, preview.superlayer === layer else { return }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            preview.frame = bounds
            CATransaction.commit()
        }
    }
}

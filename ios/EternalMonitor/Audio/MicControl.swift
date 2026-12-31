import AVFoundation
import Combine
import SwiftUI

/// The panel offers a choice. Nothing on the PC can press this button.
struct MicControl: View {
    @ObservedObject var mic: MicCapture
    @Binding var choice: MicCapture.Offer?
    let linux: Bool
    let focus: Bool
    let frames: PanelFrames
    let open: () -> Void

    var body: some View {
        if mic.offer != nil {
            VStack(alignment: .leading, spacing: 8) {
                Button(action: open) {
                    HStack(spacing: 12) {
                        Image(systemName: mic.phase == .live ? "mic.fill" : "mic")
                            .font(.system(size: 18))
                            .foregroundStyle(mic.phase == .live ? Theme.danger : Theme.textMuted)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(L("Microphone")).font(.app(15, .medium, relativeTo: .subheadline))
                            Text(detail).font(.app(13.5, relativeTo: .footnote)).foregroundStyle(Theme.textMuted)
                        }
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.forward").foregroundStyle(Theme.textMuted)
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 11)
                    .frame(maxWidth: .infinity, minHeight: 62)
                }
                .buttonStyle(PanelButtonStyle(fill: Theme.surfaceRaised, focused: focus))
                .accessibilityIdentifier("mic.setup")
                .panelItem(.microphone, frames)
                .sheet(item: $choice) { offer in
                    MicChoice(mic: mic, offer: offer, choice: $choice, linux: linux).belowMicrophone().appLanguage()
                }
                .onChange(of: mic.phase) { _, _ in choice = nil }
                .onChange(of: mic.offer) { _, current in
                    if current != choice { choice = nil }
                }
                .onDisappear { choice = nil }
                if mic.phase == .live, !mic.preparing {
                    // Beside the button, so that VoiceOver reads it by itself.
                    MicLevelReader(mic: mic) { MicMeter(level: $0) }
                        .padding(.horizontal, 16)
                }
            }
        }
    }

    private var detail: String {
        if mic.preparing { return L("Starting microphone…") }
        if mic.phase == .live {
            if mic.enhanced { return L("Microphone on · Voice processing") }
            return mic.enhancement ? L("Microphone on · Voice processing unavailable") : L("Microphone on · Original audio")
        }
        if mic.automatic { return L("Automatic sharing is on") }
        return L("Off")
    }
}

/// Keep the one-time action first. Configuring the sound never grants access.
private struct MicChoice: View {
    @ObservedObject var mic: MicCapture
    let offer: MicCapture.Offer
    @Binding var choice: MicCapture.Offer?
    let linux: Bool
    @State private var height: CGFloat = 470

    var body: some View {
        ScrollView {
            VStack(spacing: 18) {
                HStack(spacing: 12) {
                    Image(systemName: "mic.fill")
                        .font(.system(size: 22))
                        .frame(width: 46, height: 46)
                        .background(Theme.surfaceRaised, in: Circle())
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(L("Microphone"))
                            .font(.app(22, .semibold, relativeTo: .title2))
                            .accessibilityAddTraits(.isHeader)
                        Text(verbatim: offer.computer)
                            .font(.app(16, .medium, relativeTo: .body))
                            .lineLimit(2)
                    }
                    Spacer(minLength: 0)
                    Button { choice = nil } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 15, weight: .semibold))
                            .frame(width: 44, height: 44)
                            .background(Theme.surfaceRaised, in: Circle())
                    }
                    .accessibilityLabel(L("Cancel"))
                    .keyboardShortcut(.cancelAction)
                }
                Text(linux
                    ? L("Apps on this PC can hear you through PipeWire. If you share automatically, the mic starts each time you connect. Stop keeps it off until you share again or reconnect.")
                    : L("Apps on this PC can hear you through Steam Streaming Microphone. If you share automatically, the mic starts each time you connect. Stop keeps it off until you share again or reconnect."))
                    .font(.app(16, relativeTo: .body))
                    .lineSpacing(3)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if mic.phase == .off, mic.available {
                    Toggle(isOn: Binding(get: { mic.enhancement }, set: { enabled in
                        guard choice == offer, mic.offer == offer else { return }
                        mic.setEnhancement(enabled)
                    })) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(L("Use voice processing"))
                                .font(.app(16, .medium, relativeTo: .body))
                            Text(L("Voice processing reduces echo and noise."))
                                .font(.app(14, relativeTo: .footnote))
                                .foregroundStyle(Theme.textMuted)
                        }
                        .fixedSize(horizontal: false, vertical: true)
                    }
                    .tint(Theme.accent)
                    .accessibilityIdentifier("mic.voice")
                    .frame(minHeight: 44)
                }
                VStack(spacing: 10) {
                    if mic.phase != .off {
                        Button(L("Stop")) { choose { mic.stop() } }
                            .buttonStyle(SecondaryButtonStyle(foreground: Theme.danger))
                    } else if mic.available {
                        Button { choose { mic.startDisplay() } } label: {
                            Text(L("Share this time")).padding(.horizontal, 10)
                        }
                        .buttonStyle(PrimaryButtonStyle())
                        if !mic.automatic {
                            Button { choose { mic.setAutomatic(true) } } label: {
                                Text(L("Share automatically with this PC")).padding(.horizontal, 10)
                            }
                            .buttonStyle(SecondaryButtonStyle())
                        }
                    }
                    if mic.automatic {
                        Button(L("Turn off automatic sharing")) { choose { mic.setAutomatic(false) } }
                            .buttonStyle(SecondaryButtonStyle(foreground: Theme.danger))
                    }
                }
                .multilineTextAlignment(.center)
            }
            .frame(maxWidth: 500)
            .padding(24)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = ceil($0) }
            .frame(maxWidth: .infinity)
        }
        .scrollBounceBehavior(.basedOnSize)
        .foregroundStyle(Theme.text)
        .buttonStyle(.plain)
        .presentationBackground(Color(hex: 0x111113))
        .presentationCornerRadius(28)
        .presentationDetents([.height(height), .large])
        .accessibilityAction(.escape) { choice = nil }
    }

    private func choose(_ action: () -> Void) {
        guard choice == offer, mic.offer == offer else { return }
        choice = nil
        action()
    }
}

/// The microphone lives in a different window. Reserve space only for app
/// controls, never for the picture or its input coordinates.
extension EnvironmentValues {
    @Entry var micStopRoom: CGFloat = 0
}

extension View {
    func belowMicrophone() -> some View { modifier(BelowMicrophone()) }
}

private struct BelowMicrophone: ViewModifier {
    @Environment(\.micStopRoom) private var room

    func body(content: Content) -> some View {
        content.padding(.top, room)
    }
}

/// The same window as the camera question, above the app's sheets. Only the
/// visible button takes touches when this is the only overlay.
struct MicStop: View {
    @ObservedObject var mic: MicCapture

    var body: some View {
        if mic.phase != .off {
            Button { mic.stop() } label: {
                HStack(spacing: 8) {
                    if mic.phase == .live {
                        MicLevelReader(mic: mic) { MicBadge(level: $0) }
                    }
                    Image(systemName: "stop.fill").accessibilityHidden(true)
                    Text(mic.phase == .live ? L("Microphone on · Stop") : L("Cancel microphone"))
                }
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .multilineTextAlignment(.leading)
                .padding(.horizontal, 14).padding(.vertical, 6)
                .frame(minHeight: 44)
                .background(mic.phase == .live ? Color(hex: 0xAC1B32) : Theme.surfaceRaised, in: Capsule())
                .foregroundStyle(.white)
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("mic.stop")
            .accessibilitySortPriority(2)
            .takesTouches()
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// Closing the controls must never end sharing or detach the lifecycle hooks.
struct MicLifetime: ViewModifier {
    @ObservedObject var mic: MicCapture
    @Environment(\.scenePhase) private var scene

    func body(content: Content) -> some View {
        content
            .alert(L("Microphone"), isPresented: Binding(get: { mic.error != nil }, set: { if !$0 { mic.error = nil } })) {
                Button(L("OK")) { mic.error = nil }
            } message: { Text(mic.error ?? "") }
            .onChange(of: scene) { _, phase in
                if phase == .background || (phase == .inactive && (mic.phase == .live || mic.preparing)) { mic.stop() }
            }
            .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.interruptionNotification)
                .receive(on: DispatchQueue.main)) { note in
                if note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt == AVAudioSession.InterruptionType.began.rawValue {
                    mic.stop()
                }
            }
            .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.routeChangeNotification)
                .receive(on: DispatchQueue.main)) { note in
                // Don't silently switch a live recording to a different input.
                guard mic.phase == .live || mic.preparing,
                      let code = note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt,
                      let reason = AVAudioSession.RouteChangeReason(rawValue: code),
                      reason == .oldDeviceUnavailable || reason == .newDeviceAvailable else { return }
                mic.stop(L("The audio input changed. Start the microphone again."))
            }
            .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.mediaServicesWereResetNotification)
                .receive(on: DispatchQueue.main)) { _ in
                if mic.phase != .off { mic.stop(L("Microphone capture was interrupted.")) }
            }
            .onDisappear { mic.stop() }
    }
}

/// Bars beside a microphone that follow its level and rest in silence. The
/// outer pair follows louder syllables.
struct MicBadge: View {
    let level: MicLevel

    var waveHeights: (inner: CGFloat, outer: CGFloat) {
        let amplitude = CGFloat(1 - level.db / MicLevel.floor)
        return (1 + 10 * amplitude, 0.5 + 6 * amplitude * amplitude)
    }

    var body: some View {
        let waves = waveHeights
        HStack(spacing: 1.5) {
            bar(waves.outer)
            bar(waves.inner)
            Image(systemName: "mic.fill").padding(.horizontal, 1)
            bar(waves.inner)
            bar(waves.outer)
        }
        .accessibilityHidden(true)
    }

    private func bar(_ height: CGFloat) -> some View {
        Capsule().frame(width: 1.55, height: height)
    }
}

/// The input on the iPad, before the PC processes it.
struct MicMeter: View {
    let level: MicLevel

    var body: some View {
        Canvas { context, size in
            let count = 20, gap: CGFloat = 1.5
            let step = (size.width + gap) / CGFloat(count)
            for i in 0..<count {
                let threshold = MicLevel.floor + Double(i) * 3
                let color = i == 19 ? Theme.danger : (i >= 17 ? Theme.warning : Theme.accent)
                let bar = CGRect(x: CGFloat(i) * step, y: 0, width: step - gap, height: size.height)
                context.fill(Path(roundedRect: bar, cornerRadius: 1.2),
                             with: .color(level.db > threshold ? color : Theme.text.opacity(0.18)))
            }
        }
        .frame(height: 5)
        .flipsForRightToLeftLayoutDirection(true)
        .accessibilityElement()
        .accessibilityLabel(L("Microphone input level"))
        .accessibilityValue(Text(verbatim: "\(Int(level.db.rounded())) dBFS"))
        .accessibilityAddTraits(.updatesFrequently)
        .accessibilityIdentifier("mic.level")
    }
}

/// Reads the level only in the small view that shows it, never through the
/// shared connection model or the screen's renderer.
struct MicLevelReader<Content: View>: View {
    let mic: MicCapture
    @ViewBuilder let content: (MicLevel) -> Content

    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.05)) { _ in content(mic.level) }
    }
}

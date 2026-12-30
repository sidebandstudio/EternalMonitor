import AVFoundation
import SwiftUI

/// The panel offers a choice. Nothing on the PC can press this button.
struct MicControl: View {
    @ObservedObject var mic: MicCapture
    @Binding var choice: MicCapture.Offer?
    let focus: Bool
    let frames: PanelFrames
    let open: () -> Void

    var body: some View {
        if mic.offer != nil {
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
            .confirmationDialog(choice?.computer ?? "", isPresented: Binding(
                get: { choice != nil }, set: { if !$0 { choice = nil } }
            ), titleVisibility: .visible, presenting: choice) { offer in
                if mic.phase != .off {
                    Button(L("Stop"), role: .destructive) { if mic.offer == offer { mic.stop() } }
                } else if mic.available {
                    Button(L("Share this time")) { if mic.offer == offer { mic.startDisplay() } }
                    if !mic.automatic {
                        Button(L("Share automatically with this PC")) { if mic.offer == offer { mic.setAutomatic(true) } }
                    }
                }
                if mic.automatic {
                    Button(L("Turn off automatic sharing"), role: .destructive) {
                        if mic.offer == offer { mic.setAutomatic(false) }
                    }
                }
                Button(L("Cancel"), role: .cancel) {}
            } message: { _ in
                Text(L("Apps on this PC can hear you through Steam Streaming Microphone. Automatic sharing starts when you connect to this PC. Stop ends sharing for this connection."))
            }
            .onChange(of: mic.offer) { _, current in
                if current != choice { choice = nil }
            }
            .onDisappear { choice = nil }
        }
    }

    private var detail: String {
        if mic.phase == .live { return L("Microphone on") }
        if mic.automatic { return L("Automatic sharing is on") }
        return L("Off")
    }
}

/// The same window as the camera question, above the app's sheets. Only the
/// visible button takes touches when this is the only overlay.
struct MicStop: View {
    @ObservedObject var mic: MicCapture

    var body: some View {
        if mic.phase != .off {
            Button { mic.stop() } label: {
                Label(mic.phase == .live ? L("Microphone on · Stop") : L("Cancel microphone"),
                      systemImage: mic.phase == .live ? "mic.fill" : "stop.fill")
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
                if phase == .background || (phase == .inactive && mic.phase == .live) { mic.stop() }
            }
            .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.interruptionNotification)) { note in
                if note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt == AVAudioSession.InterruptionType.began.rawValue {
                    mic.stop()
                }
            }
            .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.routeChangeNotification)) { note in
                // Don't silently switch a live recording to a different input.
                guard mic.phase == .live,
                      let code = note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt,
                      let reason = AVAudioSession.RouteChangeReason(rawValue: code),
                      reason == .oldDeviceUnavailable || reason == .newDeviceAvailable else { return }
                mic.stop(L("The audio input changed. Start the microphone again."))
            }
            .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.mediaServicesWereResetNotification)) { _ in
                if mic.phase != .off { mic.stop(L("Microphone capture was interrupted.")) }
            }
            .onDisappear { mic.stop() }
    }
}

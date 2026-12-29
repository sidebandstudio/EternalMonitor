import SwiftUI
import AVFoundation

/// A host offer makes the choice available. Only the person on the device
/// can grant permission, once or for future connections to this paired PC.
struct MicControl: View {
    @ObservedObject var mic: MicCapture
    let panelOpen: Bool
    @State private var setup = false
    @Environment(\.scenePhase) private var scene

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if mic.phase != .off {
                Button { mic.stop() } label: {
                    Label(mic.phase == .live ? "Microphone on · Stop" : "Cancel microphone",
                          systemImage: mic.phase == .live ? "mic.fill" : "stop.fill")
                        .padding(.horizontal, 12).frame(minHeight: 44)
                        .background(mic.phase == .live ? Color.red : .indigo, in: Capsule())
                        .foregroundStyle(.white)
                }.accessibilityIdentifier("mic.stop")
                if mic.automatic && panelOpen {
                    Button("Turn off automatic sharing") { mic.setAutomatic(false) }
                        .buttonStyle(.borderedProminent)
                }
            } else if panelOpen && (mic.available || mic.automatic) {
                Button { setup = true } label: {
                    Label("Microphone", systemImage: "mic")
                        .padding(.horizontal, 12).frame(minHeight: 44)
                        .background(.regularMaterial, in: Capsule())
                }.accessibilityIdentifier("mic.setup")
            }
        }
        .font(.subheadline.bold())
        .padding(14)
        .confirmationDialog("Microphone · \(mic.computer)", isPresented: $setup, titleVisibility: .visible) {
            if mic.available {
                Button("Share this time") { mic.startDisplay() }
            }
            if mic.automatic {
                Button("Turn off automatic sharing", role: .destructive) { mic.setAutomatic(false) }
            } else if mic.available {
                Button("Share automatically with this PC") { mic.setAutomatic(true) }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Apps on this PC can hear you through Steam Streaming Microphone. Automatic sharing starts whenever you connect to this PC. Stop ends sharing for this connection.")
        }
        .alert("Microphone", isPresented: Binding(get: { mic.error != nil }, set: { if !$0 { mic.error = nil } })) {
            Button("OK") { mic.error = nil }
        } message: { Text(mic.error ?? "") }
        .onChange(of: scene) { _, phase in
            if phase == .background || (phase == .inactive && mic.phase != .permission) { mic.stop() }
        }
        .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.interruptionNotification)) { note in
            if note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt == AVAudioSession.InterruptionType.began.rawValue {
                mic.stop()
            }
        }
        .onDisappear { mic.stop() }
    }
}

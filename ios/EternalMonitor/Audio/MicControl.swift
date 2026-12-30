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
                MicStatus(mic: mic, status: status, expanded: panelOpen)
                if mic.automatic && panelOpen {
                    Button("Turn off automatic sharing") { mic.setAutomatic(false) }
                        .buttonStyle(.borderedProminent)
                }
            } else if panelOpen && (mic.available || mic.automatic) {
                Button { setup = true } label: {
                    MicSetupLabel()
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("mic.setup")
            }
        }
        .font(.app(15, .semibold, relativeTo: .subheadline))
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
            Button(mic.enhancement ? "Use original audio" : "Use voice processing") {
                mic.setEnhancement(!mic.enhancement)
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Apps on this PC can hear you through Steam Streaming Microphone. Automatic sharing starts whenever you connect to this PC. Stop ends sharing for this connection. \(mic.enhancement ? "Voice processing is on when supported." : "Original audio is selected.")")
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

    private var status: String {
        if mic.phase != .live { return "Waiting for permission" }
        if mic.preparing { return "Starting microphone…" }
        if mic.enhanced { return "Voice" }
        return mic.enhancement ? "Original (fallback)" : "Original"
    }
}

private struct MicSurface: ViewModifier {
    func body(content: Content) -> some View {
        content
            .foregroundStyle(Theme.text)
            .background(Theme.surface.opacity(0.96), in: Capsule())
            .overlay(Capsule().strokeBorder(Theme.borderStrong, lineWidth: 1).allowsHitTesting(false))
            .shadow(color: .black.opacity(0.24), radius: 6, y: 2)
    }
}

struct MicSetupLabel: View {
    var body: some View {
        HStack(spacing: 9) {
            MicBadge(level: nil)
            Text("Microphone").font(.app(15, .semibold, relativeTo: .subheadline))
            Image(systemName: "chevron.down")
                .font(.system(size: 11, weight: .bold))
                .foregroundStyle(Theme.textMuted)
                .accessibilityHidden(true)
        }
        .padding(.leading, 6)
        .padding(.trailing, 15)
        .frame(minHeight: 44)
        .modifier(MicSurface())
    }
}

/// The outer pair follows louder syllables. A missing level denotes setup,
/// where the mark is static. Silence during capture rests at the minimum.
struct MicBadge: View {
    let level: MicLevel?

    var waveHeights: (inner: CGFloat, outer: CGFloat) {
        guard let level else { return (7, 3) }
        let amplitude = CGFloat(1 - level.db / MicLevel.floor)
        return (1 + 10 * amplitude, 0.5 + 6 * amplitude * amplitude)
    }

    var body: some View {
        let active = level != nil
        let ink = active ? Theme.onAccent : Theme.accent
        let waves = waveHeights
        Canvas { context, _ in
            context.translateBy(x: 16, y: 16)
            context.fill(Path(roundedRect: CGRect(x: -3.3, y: -8, width: 6.6, height: 11),
                              cornerRadius: 3.3), with: .color(ink))
            var lines = Path()
            lines.move(to: CGPoint(x: -5.75, y: -0.7))
            lines.addArc(center: CGPoint(x: 0, y: 0.1), radius: 5.75,
                         startAngle: .degrees(180), endAngle: .zero, clockwise: true)
            lines.addLine(to: CGPoint(x: 5.75, y: -0.7))
            lines.move(to: CGPoint(x: 0, y: 6))
            lines.addLine(to: CGPoint(x: 0, y: 8))
            lines.move(to: CGPoint(x: -2.7, y: 8))
            lines.addLine(to: CGPoint(x: 2.7, y: 8))
            for x: CGFloat in [-12, -9, 9, 12] {
                let half = (abs(x) == 9 ? waves.inner : waves.outer) / 2
                lines.move(to: CGPoint(x: x, y: -half))
                lines.addLine(to: CGPoint(x: x, y: half))
            }
            context.stroke(lines, with: .color(ink), style: StrokeStyle(lineWidth: 1.55, lineCap: .round))
        }
        .frame(width: 32, height: 32)
        .background {
            if active {
                Circle().fill(LinearGradient(colors: [Color(hex: 0xEFFF7B), Color(hex: 0xDFF52E)],
                                             startPoint: .top, endPoint: .bottom))
            } else {
                Circle().fill(Theme.accent.opacity(0.12))
            }
        }
        .accessibilityHidden(true)
    }
}

/// Refresh only the small overlay while audio is live. Keep this state out
/// of the shared connection model and the screen renderer.
private struct MicStatus: View {
    @ObservedObject var mic: MicCapture
    let status: String
    let expanded: Bool
    @State private var level = MicLevel()

    var body: some View {
        let ready = mic.phase == .live && !mic.preparing
        MicStatusPill(status: status, live: mic.phase == .live, preparing: mic.preparing,
                      expanded: expanded, level: level) { mic.stop() }
            .task(id: ready) {
                level = MicLevel()
                guard ready else { return }
                var previous = ProcessInfo.processInfo.systemUptime
                while !Task.isCancelled {
                    let time = ProcessInfo.processInfo.systemUptime
                    var next = level
                    next.update(peak: mic.takeInputPeak(), elapsed: time - previous)
                    if next != level { level = next }
                    previous = time
                    do { try await Task.sleep(for: .milliseconds(50)) } catch { return }
                }
            }
    }
}

private struct MicReadout: View {
    let status: String
    let expanded: Bool
    let level: MicLevel

    private var reading: String {
        level.db <= MicLevel.floor ? "At or below −60 dBFS" : "\(Int(level.db.rounded())) dBFS"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                Text(status)
                    .font(.app(15, .semibold, relativeTo: .subheadline))
                    .lineLimit(2)
                    .accessibilityLabel("Microphone on, \(status)")
                    .accessibilityIdentifier("mic.mode")
                if expanded {
                    Spacer(minLength: 0)
                    Text(level.db <= MicLevel.floor ? "— dBFS" : reading)
                        .font(.app(11, .monoMedium, relativeTo: .caption2))
                        .foregroundStyle(Theme.textMuted)
                        .fixedSize()
                        .accessibilityHidden(true)
                }
            }
            Canvas { context, size in
                let count = 20
                let gap: CGFloat = expanded ? 1.5 : 1
                let step = (size.width + gap) / CGFloat(count)
                for i in 0..<count {
                    let threshold = MicLevel.floor + Double(i) * 3
                    let color = i == 19 ? Theme.danger : (i >= 17 ? Theme.warning : Theme.accent)
                    let bar = CGRect(x: CGFloat(i) * step, y: 0, width: step - gap, height: size.height)
                    context.fill(Path(roundedRect: bar, cornerRadius: 1.2),
                                 with: .color(level.db > threshold ? color : .white.opacity(0.18)))
                }
            }
            .frame(height: 5)
            .accessibilityElement()
            .accessibilityLabel("Microphone input level")
            .accessibilityValue(reading)
            .accessibilityAddTraits(.updatesFrequently)
            .accessibilityIdentifier("mic.level")
        }
        .frame(minWidth: expanded ? 146 : 72)
        .fixedSize(horizontal: true, vertical: false)
        .padding(.vertical, 6)
        .dynamicTypeSize(...DynamicTypeSize.xLarge)
    }
}

/// Only the trailing control stops capture. Tapping the mode or level is inert.
struct MicStatusPill: View {
    let status: String
    let live: Bool
    let preparing: Bool
    let expanded: Bool
    let level: MicLevel
    let stop: () -> Void

    var body: some View {
        HStack(spacing: 9) {
            if live && !preparing {
                MicBadge(level: level)
                MicReadout(status: status, expanded: expanded, level: level)
            } else {
                ProgressView().tint(Theme.accent).frame(width: 32, height: 32)
                    .accessibilityHidden(true)
                Text(status).lineLimit(2).accessibilityIdentifier("mic.mode")
            }
            Button(action: stop) {
                HStack(spacing: 6) {
                    Image(systemName: live ? "stop.fill" : "xmark")
                        .font(.system(size: 12, weight: .bold))
                        .frame(width: 32, height: 32)
                        .background(Theme.danger.opacity(0.14), in: Circle())
                    if expanded || !live {
                        Text(live ? "Stop" : "Cancel")
                            .font(.app(15, .semibold, relativeTo: .subheadline))
                            .fixedSize()
                            .padding(.trailing, 14)
                    }
                }
                .foregroundStyle(Theme.danger)
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(live ? "Stop" : "Cancel")
            .accessibilityIdentifier("mic.stop")
        }
        .padding(.leading, 6)
        .modifier(MicSurface())
    }
}

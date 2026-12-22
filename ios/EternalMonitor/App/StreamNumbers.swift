import SwiftUI

/// The stream's numbers while the panel is open, and all of them after a tap.
struct StreamNumbers: View {
    @EnvironmentObject private var connectionManager: ConnectionManager
    @EnvironmentObject private var settings: AppSettings
    @State private var showQualityPopover = false

    private var transportName: String {
        connectionManager.transportMode == "WiFi" ? "Wi-Fi" : connectionManager.transportMode
    }

    private var audioPlaying: Bool {
        connectionManager.audioStats.playing && settings.playPCaudio
    }

    var body: some View {
        Button { showQualityPopover.toggle() } label: {
            HStack(spacing: 12) {
                stat("\(Int(connectionManager.fps))", unit: "fps")
                separator
                stat(connectionManager.stats.e2eMs.map { String(format: "%.0f", $0) } ?? "–", unit: "ms")
                separator
                Text(transportName)
                    .font(.app(13, .medium, relativeTo: .footnote))
                    .foregroundStyle(Theme.text)
                if connectionManager.sessionHasAudio {
                    Image(systemName: audioPlaying ? "speaker.wave.2.fill" : "speaker.slash.fill")
                        .font(.system(size: 12))
                        .foregroundStyle(audioPlaying ? Theme.text : Theme.textFaint)
                }
                qualityBars
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 38)
            .background(Capsule().fill(Theme.canvas.opacity(0.88)))
        }
        .buttonStyle(.plain)
        .popover(isPresented: $showQualityPopover) {
            qualityPopover
                .padding(18)
                .frame(minWidth: 300)
                .background(Theme.surface)
                .presentationCompactAdaptation(.popover)
        }
        #if DEBUG
        .onAppear { if UIPreview.opensQuality { showQualityPopover = true } }
        #endif
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(hudAccessibilitySummary)
        .accessibilityAddTraits(.isButton)
        .accessibilityHint("Show connection quality details")
        .accessibilityIdentifier("display.hud")
    }

    private var hudAccessibilitySummary: String {
        let latency = connectionManager.stats.e2eMs.map { String(format: "%.0f milliseconds", $0) }
            ?? "unknown latency"
        return "Stream statistics: \(Int(connectionManager.fps)) frames per second, "
            + "\(latency), \(connectionManager.transportMode), \(connectionManager.stats.bars) of 4 signal bars, "
            + (audioPlaying ? "PC audio playing" : "PC audio muted or unavailable")
    }

    private var qualityBars: some View {
        let bars = connectionManager.stats.bars
        let color = Theme.quality(bars: bars)
        return HStack(alignment: .bottom, spacing: 2) {
            ForEach(0..<4, id: \.self) { idx in
                RoundedRectangle(cornerRadius: 1)
                    .fill(idx < bars ? color : Color.white.opacity(0.18))
                    .frame(width: 3, height: CGFloat(5 + idx * 3))
            }
        }
        .frame(height: 14)
        .animation(Motion.fade, value: bars)
        // Bars rise left to right, and a number keeps its unit after it,
        // in every language.
        .environment(\.layoutDirection, .leftToRight)
    }

    private var qualityPopover: some View {
        let q = connectionManager.stats
        return VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Connection quality")
                    .font(.app(17, .semibold, relativeTo: .headline))
                    .foregroundStyle(Theme.text)
                Text("\(transportName) · measured on this iPad")
                    .font(.app(13, relativeTo: .footnote))
                    .foregroundStyle(Theme.textMuted)
            }
            Grid(alignment: .leading, horizontalSpacing: 28, verticalSpacing: 14) {
                GridRow {
                    metric("Loss", String(format: "%.1f", q.lossPercent), "%", color: q.lossPercent < 3 ? Theme.text : Theme.warning)
                    metric("Round trip", q.rttMs.map { String(format: "%.0f", $0) } ?? "–", "ms")
                    metric("Dropped", "\(q.framesDropped)", "")
                }
                GridRow {
                    metric("Repaired", "\(q.fragsRepaired)", "")
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Repaired fragments")
                        .accessibilityValue("\(q.fragsRepaired)")
                        .accessibilityIdentifier("quality.repaired")
                    metric("Jitter", String(format: "%.1f", q.jitterMs), "ms")
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Jitter")
                        .accessibilityValue(String(format: "%.1f milliseconds", q.jitterMs))
                        .accessibilityIdentifier("quality.jitter")
                    metric("Latency", q.e2eMs.map { String(format: "%.0f", $0) } ?? "–", "ms")
                }
            }
        }
    }

    private func metric(_ label: String, _ value: String, _ unit: String, color: Color = Theme.text) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label)
                .font(.app(12, relativeTo: .caption))
                .foregroundStyle(Theme.textMuted)
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(value)
                    .font(.appMono(20, medium: true, relativeTo: .title3))
                    .foregroundStyle(color)
                if !unit.isEmpty {
                    Text(unit)
                        .font(.app(12, relativeTo: .caption))
                        .foregroundStyle(Theme.textMuted)
                }
            }
            .environment(\.layoutDirection, .leftToRight)
        }
    }

    private func stat(_ value: String, unit: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 3) {
            Text(value)
                .font(.appMono(14, medium: true, relativeTo: .footnote))
                .foregroundStyle(Theme.text)
                .monospacedDigit()
                // Digits roll to the new value instead of snapping.
                .contentTransition(.numericText())
                .animation(Motion.fade, value: value)
            Text(unit)
                .font(.app(11, relativeTo: .caption2))
                .foregroundStyle(Theme.textMuted)
        }
        // A one-digit value leaves the pill too narrow for "fps" otherwise.
        .fixedSize()
        .environment(\.layoutDirection, .leftToRight)
    }

    private var separator: some View {
        Rectangle()
            .fill(Color.white.opacity(0.16))
            .frame(width: 1, height: 14)
    }
}

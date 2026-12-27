import SwiftUI

/// The stream's numbers while the panel is open, and all of them after a tap.
struct StreamNumbers: View {
    @EnvironmentObject private var connectionManager: ConnectionManager
    @EnvironmentObject private var settings: AppSettings
    @ObservedObject private var language = LanguageStore.shared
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
            // In one line on a narrow iPhone too.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility1 : .accessibility5))
            .padding(.horizontal, 14)
            .frame(minHeight: 38)
            .background(Capsule().fill(Theme.canvas.opacity(0.88)))
        }
        .buttonStyle(.plain)
        .popover(isPresented: $showQualityPopover) {
            qualityPopover
                // Three columns of numbers don't fit on an iPhone any larger.
                .dynamicTypeSize(...(DeviceNoun.isPhone ? .xxxLarge : .accessibility5))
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
        .accessibilityHint(L("Show connection quality details"))
        .accessibilityIdentifier("display.hud")
    }

    private var hudAccessibilitySummary: String {
        let latency = connectionManager.stats.e2eMs.map { L("\(String(format: "%.0f", $0)) milliseconds") }
            ?? L("unknown latency")
        return [L("Stream statistics: \(Int(connectionManager.fps)) frames per second"), latency, transportName,
                L("\(connectionManager.stats.bars) of 4 signal bars"),
                audioPlaying ? L("PC audio playing", on: connectionManager.sessionKind) : L("PC audio muted or unavailable", on: connectionManager.sessionKind)].joined(separator: ", ")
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
                Text(L("Connection quality"))
                    .font(.app(17, .semibold, relativeTo: .headline))
                    .foregroundStyle(Theme.text)
                Text(L("\(transportName) · measured on this iPad"))
                    .font(.app(13, relativeTo: .footnote))
                    .foregroundStyle(Theme.textMuted)
            }
            Grid(alignment: .leading, horizontalSpacing: 28, verticalSpacing: 14) {
                GridRow {
                    metric(L("Loss"), String(format: "%.1f", q.lossPercent), "%", color: q.lossPercent < 3 ? Theme.text : Theme.warning)
                    metric(L("Round trip"), q.rttMs.map { String(format: "%.0f", $0) } ?? "–", "ms")
                    metric(L("Dropped"), "\(q.framesDropped)", "")
                }
                GridRow {
                    metric(L("Repaired"), "\(q.fragsRepaired)", "")
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(L("Repaired fragments"))
                        .accessibilityValue("\(q.fragsRepaired)")
                        .accessibilityIdentifier("quality.repaired")
                    metric(L("Jitter"), String(format: "%.1f", q.jitterMs), "ms")
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(L("Jitter"))
                        .accessibilityValue(L("\(String(format: "%.1f", q.jitterMs)) milliseconds"))
                        .accessibilityIdentifier("quality.jitter")
                    metric(L("Latency"), q.e2eMs.map { String(format: "%.0f", $0) } ?? "–", "ms")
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

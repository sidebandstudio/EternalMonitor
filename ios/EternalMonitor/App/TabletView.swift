import SwiftUI

/// Input-only sessions have no Metal view, frame clock or video HUD.
struct TabletView: View {
    @EnvironmentObject private var connection: ConnectionManager
    @EnvironmentObject private var controls: StreamControlsModel
    @ObservedObject private var language = LanguageStore.shared
    @AppStorage("tablet.scale") private var scale = 1.0
    @AppStorage("tablet.horizontal") private var horizontal = 0.5
    @AppStorage("tablet.vertical") private var vertical = 0.5
    @AppStorage("tablet.matchDisplay") private var matchDisplay = true
    @AppStorage("tablet.tool") private var tool = TabletTool.first
    @AppStorage("tablet.moveOnly") private var moveOnly = false
    @AppStorage("hidesHandle") private var hidesHandle = false
    @AppStorage(HandleShows.toldKey) private var toldHandleGoes = false
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @Environment(\.accessibilitySwitchControlEnabled) private var switchControl

    private var layout: TabletLayout {
        TabletLayout(scale: scale, horizontal: horizontal, vertical: vertical, matchDisplay: matchDisplay)
    }

    private var display: CGSize {
        guard let config = connection.hostStreamConfig else { return .zero }
        return CGSize(width: Int(config.width), height: Int(config.height))
    }

    private var blank: Bool { controls.dimmed && ready }
    private var ready: Bool { !connection.signalLost && display.width > 0 && display.height > 0 }

    var body: some View {
        VStack(spacing: 0) {
            // The handle's own strip, so it never covers the pad.
            Color.clear.frame(height: 44)
            GeometryReader { proxy in
                let rect = layout.rect(in: proxy.size, display: display)
                if ready {
                    ZStack {
                        if !blank {
                            guides(rect.size)
                                .allowsHitTesting(false)
                        }
                        TabletInput(tool: tool, moveOnly: moveOnly, active: !controls.takesInput, rect: rect,
                                    onTouching: { controls.touching($0) })
                    }
                    .frame(width: rect.width, height: rect.height)
                    .position(x: rect.midX, y: rect.midY)
                } else {
                    unavailable
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .padding(.horizontal, 24)
            .padding(.bottom, 24)
            .streamSurfaceDirection()
        }
        .foregroundStyle(Theme.text)
        .background((blank ? Color.black : Theme.canvas).ignoresSafeArea())
        .statusBarHidden()
        .edgeTouchesFirst()
        .onChange(of: ready) { _, available in
            if !available { controls.dimmed = false }
        }
    }

    private func guides(_ size: CGSize) -> some View {
        ZStack {
            Rectangle().fill(Theme.surface)
            // A quiet reference grid stays still under the hand.
            Canvas { context, size in
                var grid = Path()
                for i in 1..<4 {
                    let x = size.width * CGFloat(i) / 4
                    let y = size.height * CGFloat(i) / 4
                    grid.move(to: CGPoint(x: x, y: 0))
                    grid.addLine(to: CGPoint(x: x, y: size.height))
                    grid.move(to: CGPoint(x: 0, y: y))
                    grid.addLine(to: CGPoint(x: size.width, y: y))
                }
                context.stroke(grid, with: .color(Theme.border), lineWidth: 0.5)
                let inset: CGFloat = 1
                let arm = min(20, size.width / 6, size.height / 6)
                for x in [inset, size.width - inset] {
                    for y in [inset, size.height - inset] {
                        var corner = Path()
                        corner.move(to: CGPoint(x: x, y: y + (y == inset ? arm : -arm)))
                        corner.addLine(to: CGPoint(x: x, y: y))
                        corner.addLine(to: CGPoint(x: x + (x == inset ? arm : -arm), y: y))
                        context.stroke(corner, with: .color(Theme.accent), lineWidth: 2)
                    }
                }
            }
            Rectangle().strokeBorder(Theme.borderStrong)
            if size.width > 250 && size.height > 125 {
                // The whole of it, or on a small area its first line.
                ViewThatFits(in: .vertical) {
                    hint(whole: true)
                    hint(whole: false)
                }
                .padding(3) // Beside the frame, not over it.
            }
        }
        .clipped()
        .accessibilityElement(children: .combine)
    }

    private func hint(whole: Bool) -> some View {
        VStack(spacing: 8) {
            Image(systemName: tool == .pencil ? "applepencil" : "hand.point.up.left")
                .font(.system(size: 26))
                .foregroundStyle(Theme.accent)
                .accessibilityHidden(true)
            Text(tool == .pencil ? L("Use Apple Pencil here") : L("Use your finger here"))
                .font(.app(17, .medium))
            if whole {
                VStack(spacing: 3) {
                    Text(L("It appears on your PC's \(String(Int(display.width))) × \(String(Int(display.height))) monitor."))
                    Text(L("Open a drawing app on the PC first, such as Paint."))
                    if tool == .pencil {
                        Text(hidesHandle && toldHandleGoes && !voiceOver && !switchControl
                             ? L("To draw with a finger, open the controls: hold a finger at the top.")
                             : L("To draw with a finger, tap the bar at the top."))
                    }
                }
                .font(.app(14))
                .foregroundStyle(Theme.textMuted)
            }
        }
        .multilineTextAlignment(.center)
        .padding(12)
        .background(Theme.surface)
    }

    private var unavailable: some View {
        VStack(spacing: 12) {
            Image(systemName: connection.signalLost ? "wifi.slash" : "display.trianglebadge.exclamationmark")
                .font(.title)
                .foregroundStyle(Theme.warning)
            Text(connection.signalLost ? L("Reconnecting to your PC…") : L("The monitor you draw on isn't connected"))
                .font(.app(20, .semibold))
            Text(connection.signalLost ? L("Input is paused until the connection returns.")
                 : L("Connect it again, or click another monitor in EternalMonitor on the PC."))
                .font(.app(15))
                .foregroundStyle(Theme.textMuted)
        }
        .multilineTextAlignment(.center)
    }
}

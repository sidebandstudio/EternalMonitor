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
    @AppStorage("tablet.grid") private var grid = TabletGrid.wide
    @AppStorage("tablet.strokes") private var strokes = TabletStrokes.fading
    @AppStorage("hidesHandle") private var hidesHandle = false
    @AppStorage(HandleShows.toldKey) private var toldHandleGoes = false
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @Environment(\.accessibilitySwitchControlEnabled) private var switchControl
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// The pad was touched, and not left alone since.
    @State private var drew = false
    @State private var alone: Task<Void, Never>?
    private static let aloneAfter = 120.0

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
                let rect = layout.rect(in: proxy.size, display: controls.tabletTarget.rect(in: display).size)
                if ready {
                    ZStack {
                        if !blank {
                            guides(rect.size)
                                .allowsHitTesting(false)
                        }
                        TabletInput(tool: tool, moveOnly: moveOnly, active: !controls.takesInput, rect: rect,
                                    target: controls.tabletTarget, strokes: blank ? .off : strokes,
                                    onTouching: touching)
                    }
                    .frame(width: rect.width, height: rect.height)
                    .position(x: rect.midX, y: rect.midY)
                    .onChange(of: proxy.size, initial: true) { _, size in controls.tabletSpace = size }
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
        .overlay { QuickMenuLayer(menu: connection.quickMenu, active: ready && !controls.takesInput) }
        .statusBarHidden()
        .edgeTouchesFirst()
        .onChange(of: ready) { _, available in
            if !available { controls.dimmed = false }
        }
        // A new pad.
        .onChange(of: connection.hostStreamConfig?.streamEpoch) {
            drew = false
            controls.clearMonitorArea()
        }
        .onDisappear {
            alone?.cancel()
            controls.clearMonitorArea()
        }
    }

    private func guides(_ size: CGSize) -> some View {
        ZStack {
            TabletGuides(grid: grid).equatable()
            if size.width > 250 && size.height > 125 {
                // The whole of it, or on a small area its first line.
                ViewThatFits(in: .vertical) {
                    hint(whole: true)
                    hint(whole: false)
                }
                .padding(3) // Beside the frame, not over it.
                .opacity(drew ? 0 : 1)
            }
        }
        .clipped()
        .accessibilityElement()
        .accessibilityLabel(steps.joined(separator: " "))
    }

    /// What to do first.
    private var steps: [String] {
        [tool == .pencil ? L("Use Apple Pencil here") : L("Use your finger here"),
         L("It appears on your PC's \(String(Int(display.width))) × \(String(Int(display.height))) monitor."),
         L("Open a drawing app on the PC first, such as Paint.")]
            + (tool == .finger ? [] :
                [hidesHandle && toldHandleGoes && !voiceOver && !switchControl
                 ? L("To draw with a finger, open the controls: hold a finger at the top.")
                 : L("To draw with a finger, tap the bar at the top.")])
    }

    private func hint(whole: Bool) -> some View {
        VStack(spacing: 8) {
            Image(systemName: tool == .pencil ? "applepencil" : "hand.point.up.left")
                .font(.system(size: 26))
                .foregroundStyle(Theme.accent)
            Text(steps[0])
                .font(.app(17, .medium))
            if whole {
                VStack(spacing: 3) {
                    ForEach(steps.dropFirst(), id: \.self) { Text($0) }
                }
                .font(.app(14))
                .foregroundStyle(Theme.textMuted)
            }
        }
        .multilineTextAlignment(.center)
        .padding(12)
        .background(Theme.surface)
    }

    /// The first steps give way to the drawing, and are there again for
    /// whoever takes up a pad that was left alone.
    private func touching(_ down: Bool) {
        controls.touching(down)
        alone?.cancel()
        if down {
            if !drew { withAnimation(reduceMotion ? nil : Motion.fade) { drew = true } }
        } else {
            alone = Task {
                try? await Task.sleep(for: .seconds(Self.aloneAfter))
                guard !Task.isCancelled else { return }
                withAnimation(reduceMotion ? nil : Motion.fade) { drew = false }
            }
        }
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

/// The pad's frame, its corners and the grid. They stay still under the hand.
struct TabletGuides: View, Equatable {
    let grid: TabletGrid
    @Environment(\.displayScale) private var scale

    static func == (a: Self, b: Self) -> Bool { a.grid == b.grid }

    var body: some View {
        ZStack {
            Rectangle().fill(Theme.surface)
            Canvas { context, size in
                let middle = CGPoint(x: size.width / 2, y: size.height / 2)
                func sharp(_ at: CGFloat) -> CGFloat { (at * scale).rounded() / scale }
                func line(_ from: CGPoint, _ to: CGPoint) -> Path {
                    Path { $0.move(to: from); $0.addLine(to: to) }
                }
                var lines = Path()
                for (length, upright) in [(size.width, true), (size.height, false)] {
                    for away in grid.lines(across: length, in: size) {
                        for at in [length / 2 - away, length / 2 + away].map(sharp) {
                            lines.addPath(upright ? line(CGPoint(x: at, y: 0), CGPoint(x: at, y: size.height))
                                          : line(CGPoint(x: 0, y: at), CGPoint(x: size.width, y: at)))
                        }
                    }
                }
                // Many lines need less of it.
                context.stroke(lines, with: .color(.white.opacity(grid == .fine ? 0.14 : 0.2)), lineWidth: 1)
                if grid != .off {
                    // The middle is found at a glance.
                    var cross = line(CGPoint(x: sharp(middle.x), y: 0), CGPoint(x: sharp(middle.x), y: size.height))
                    cross.addPath(line(CGPoint(x: 0, y: sharp(middle.y)), CGPoint(x: size.width, y: sharp(middle.y))))
                    context.stroke(cross, with: .color(.white.opacity(0.38)), lineWidth: 1)
                }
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
        }
    }
}

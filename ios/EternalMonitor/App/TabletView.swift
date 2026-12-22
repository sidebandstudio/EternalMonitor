import SwiftUI

/// Input-only sessions have no Metal view, frame clock or video HUD.
struct TabletView: View {
    @EnvironmentObject private var connection: ConnectionManager
    @AppStorage("tablet.scale") private var scale = 1.0
    @AppStorage("tablet.horizontal") private var horizontal = 0.5
    @AppStorage("tablet.vertical") private var vertical = 0.5
    @AppStorage("tablet.matchDisplay") private var matchDisplay = true
    @AppStorage("tablet.tool") private var tool = TabletTool.pencil
    @AppStorage("tablet.moveOnly") private var moveOnly = false
    @State private var editing = false
    @State private var blank = false

    private var layout: TabletLayout {
        TabletLayout(scale: scale, horizontal: horizontal, vertical: vertical, matchDisplay: matchDisplay)
    }

    private var display: CGSize {
        guard let config = connection.hostStreamConfig else { return .zero }
        return CGSize(width: Int(config.width), height: Int(config.height))
    }

    private var ready: Bool { !connection.signalLost && display.width > 0 && display.height > 0 }

    var body: some View {
        VStack(spacing: 0) {
            // Reserve the same strip when blank so the pad never moves.
            ZStack {
                if blank && ready {
                    Button { blank = false } label: {
                        Color.clear.contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(L("Show tablet controls"))
                    .accessibilityIdentifier("tablet.wake")
                } else {
                    toolbar
                }
            }
            .frame(height: 68)
            GeometryReader { proxy in
                let rect = layout.rect(in: proxy.size, display: display)
                if ready {
                    ZStack {
                        if !blank {
                            guides(rect.size)
                                .allowsHitTesting(false)
                        }
                        TabletInput(tool: tool, moveOnly: moveOnly, active: !editing, rect: rect)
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
        .background((blank && ready ? Color.black : Theme.canvas).ignoresSafeArea())
        .statusBarHidden()
        .persistentSystemOverlays(.hidden)
        .onChange(of: ready) { _, available in
            if !available { blank = false }
        }
    }

    private var toolbar: some View {
        HStack(spacing: 12) {
            StatusDot(color: ready ? Theme.accent : Theme.warning)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                Text(L("Graphics tablet"))
                    .font(.app(18, .semibold, relativeTo: .headline))
                    .accessibilityAddTraits(.isHeader)
                Text([connection.hostInfo?.hostName, connection.transportMode,
                      ready ? "\(Int(display.width)) × \(Int(display.height))" : nil]
                    .compactMap { $0 }.joined(separator: "  ·  "))
                    .font(.app(13, .regular, relativeTo: .caption))
                    .foregroundStyle(Theme.textMuted)
            }
            .lineLimit(1)
            .minimumScaleFactor(DeviceNoun.isPhone ? 0.7 : 1)
            Spacer(minLength: 0)
            Button { editing = true } label: {
                toolbarLabel(L("Active area"), "slider.horizontal.3")
            }
            .accessibilityIdentifier("tablet.area")
            .popover(isPresented: $editing) { editor }
            Button { blank = true } label: {
                toolbarLabel(L("Blank screen"), "moon")
            }
            .accessibilityHint(L("Tap the top edge to show controls again."))
            .accessibilityIdentifier("tablet.blank")
            .disabled(!ready)
            .opacity(ready ? 1 : 0.5)
            Button { connection.cancel() } label: {
                toolbarLabel(L("Disconnect"), "xmark")
            }
            .foregroundStyle(Theme.danger)
            .accessibilityIdentifier("tablet.disconnect")
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 24)
    }

    private func toolbarLabel(_ title: String, _ icon: String) -> some View {
        ViewThatFits(in: .horizontal) {
            Label(title, systemImage: icon).fixedSize()
            Image(systemName: icon)
        }
        .font(.app(14, .medium, relativeTo: .subheadline))
        .padding(.horizontal, 14)
        .frame(minWidth: 44, minHeight: 44)
        .background(Theme.surfaceRaised, in: Capsule())
        .accessibilityLabel(title)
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
                VStack(spacing: 8) {
                    Image(systemName: tool == .pencil ? "applepencil" : "hand.point.up.left")
                        .font(.system(size: 26))
                        .foregroundStyle(Theme.accent)
                        .accessibilityHidden(true)
                    Text(tool == .pencil ? L("Use Apple Pencil here") : L("Use your finger here"))
                        .font(.app(17, .medium))
                    Text(tool == .pencil ? L("For touch, choose Finger in Active area.")
                         : L("Watch your PC display as you draw."))
                        .font(.app(14))
                        .foregroundStyle(Theme.textMuted)
                }
                .multilineTextAlignment(.center)
                .padding(12)
                .background(Theme.surface)
            }
            if size.width > 320 && size.height > 200 {
                Text(L("Tap the top edge to exit Blank screen."))
                    .font(.app(13, .regular, relativeTo: .caption))
                    .foregroundStyle(Theme.textMuted)
                    .frame(maxHeight: .infinity, alignment: .bottom)
                    .padding(16)
            }
        }
        .clipped()
        .accessibilityElement(children: .combine)
    }

    private var unavailable: some View {
        VStack(spacing: 12) {
            Image(systemName: connection.signalLost ? "wifi.slash" : "display.trianglebadge.exclamationmark")
                .font(.title)
                .foregroundStyle(Theme.warning)
            Text(connection.signalLost ? L("Reconnecting to your PC…") : L("Waiting for a display"))
                .font(.app(20, .semibold))
            Text(connection.signalLost ? L("Input is paused until the connection returns.")
                 : L("On your PC, open Stream and choose a connected display under Map to."))
                .font(.app(15))
                .foregroundStyle(Theme.textMuted)
        }
        .multilineTextAlignment(.center)
    }

    private var editor: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                HStack {
                    Text(L("Active area")).font(.app(21, .semibold, relativeTo: .headline))
                    Spacer()
                    Button(L("Done")) { editing = false }
                        .font(.app(16, .medium))
                        .frame(minHeight: 44)
                        .accessibilityIdentifier("tablet.done")
                }
                Picker(L("Input"), selection: $tool) {
                    Text(L("Apple Pencil")).tag(TabletTool.pencil)
                    Text(L("Finger")).tag(TabletTool.finger)
                }
                .pickerStyle(.segmented)
                Toggle(L("Move without clicking"), isOn: $moveOnly)
                    .accessibilityIdentifier("tablet.moveOnly")
                Text(moveOnly ? L("The pointer moves without clicking. Use your keyboard or mouse to click.")
                     : tool == .finger ? L("Touch to click. Drag to draw or move the pointer.")
                     : connection.sessionHasPen ? DeviceNoun.worded(L("Rest your hand on the iPad. Only Apple Pencil controls the PC."))
                     : L("This PC accepts Apple Pencil as a mouse. Pressure and tilt are unavailable."))
                    .font(.app(14))
                    .foregroundStyle(Theme.textMuted)
                Toggle(L("Match display proportions"), isOn: $matchDisplay)
                slider(L("Size"), $scale, range: 0.2...1)
                slider(L("Horizontal position"), $horizontal)
                slider(L("Vertical position"), $vertical)
                Button(L("Reset area")) {
                    scale = 1
                    horizontal = 0.5
                    vertical = 0.5
                    matchDisplay = true
                }
                .buttonStyle(SecondaryButtonStyle())
                .accessibilityIdentifier("tablet.reset")
            }
            .padding(24)
        }
        .font(.app(16))
        .foregroundStyle(Theme.text)
        .tint(Theme.accent)
        .frame(idealWidth: 390, idealHeight: 620)
        .background(Theme.surface)
        .presentationDetents([.large])
        .preferredColorScheme(.dark)
    }

    private func slider(_ title: String, _ value: Binding<Double>, range: ClosedRange<Double> = 0...1) -> some View {
        VStack(spacing: 4) {
            HStack {
                Text(title)
                Spacer()
                Text(value.wrappedValue, format: .percent.precision(.fractionLength(0)))
                    .font(.appMono(14)).foregroundStyle(Theme.textMuted)
            }
            .accessibilityHidden(true)
            Slider(value: value, in: range, step: 0.01) { Text(title) }
                .accessibilityValue(Text(value.wrappedValue, format: .percent.precision(.fractionLength(0))))
        }
    }
}

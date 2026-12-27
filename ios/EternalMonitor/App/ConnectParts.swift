import SwiftUI

// The pieces the connect screens share: one centred page, the PC as a
// picture of its monitor, a list of steps, and the buttons.

extension EnvironmentValues {
    /// An iPhone on its side: wide, with little room from top to bottom.
    @Entry var lowScreen = false
}

extension CGSize {
    /// The room an iPhone on its side leaves. iPhone Duo has more both ways.
    var isLowScreen: Bool { DeviceNoun.isPhone && height < 430 && width > height }

    /// The same for a connect screen: a closed iPhone Duo on its side has no
    /// room for the large pictures and the buttons under them either.
    var isLowPage: Bool { DeviceNoun.isPhone && height < 470 && width > height }
}

/// A connect screen: its content in the middle, scrolling when large text or
/// a small window needs the room.
struct ConnectPage<Content: View>: View {
    var glows = false
    var margin: CGFloat = 54
    @ViewBuilder let content: Content

    var body: some View {
        GeometryReader { geometry in
            let low = geometry.size.isLowPage
            ScrollView {
                VStack(spacing: 0) { content }
                    // Known with the layout itself: by way of a state it would come a pass later, or be dropped.
                    .background {
                        GeometryReader { Color.clear.preference(key: PageEnd.self, value: $0.frame(in: .global).maxY) }
                    }
                    .environment(\.lowScreen, low)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, geometry.size.width < 500 ? 24 : 60)
                    .padding(.vertical, low ? min(margin, 16) : margin)
                    .frame(maxWidth: .infinity, minHeight: geometry.size.height)
            }
            .scrollsBesideTheCamera()
            .scrollBounceBehavior(.basedOnSize)
            .scrollIndicatorsFlash(onAppear: true)
            .background { if glows { ConnectGlow() } }
            .overlayPreferenceValue(PageEnd.self, alignment: .bottom) { end in
                // Not when the last button is all there beside the line at the edge.
                let below = geometry.safeAreaInsets.bottom
                if let end, end > geometry.frame(in: .global).maxY + max(below - 8, 4) { goesOn(below: below) }
            }
        }
    }

    /// The page fades out where it goes on, also when a row ends at the edge.
    private func goesOn(below: CGFloat) -> some View {
        LinearGradient(stops: [.init(color: Theme.canvas.opacity(0), location: 0), .init(color: Theme.canvas.opacity(0.92), location: 0.8)],
                       startPoint: .top, endPoint: .bottom)
            .frame(height: 44 + below)
            .offset(y: below)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}

extension View {
    /// For a scroll view: on its side, the strip beside an iPhone's camera
    /// scrolls the page too. What is on the page stays where it is.
    func scrollsBesideTheCamera() -> some View {
        GeometryReader { geometry in
            contentMargins(.leading, geometry.safeAreaInsets.leading, for: .scrollContent)
                .contentMargins(.trailing, geometry.safeAreaInsets.trailing, for: .scrollContent)
                .ignoresSafeArea(.container, edges: .horizontal)
        }
    }

    /// In a window of its own on an iPad, the window's own buttons lie over
    /// the upper corner. What is there makes room for them, at the full size
    /// it stays where it is.
    @ViewBuilder func besideWindowButtons(_ edges: Edge.Set) -> some View {
        #if compiler(>=6.2)
        if #available(iOS 26, *), !DeviceNoun.isPhone { containerCornerOffset(edges, sizeToFit: true) } else { self }
        #else
        self
        #endif
    }
}

extension String {
    /// No line ends inside "Wi-Fi", or between an Arabic article and the name it belongs to.
    var keptTogether: String {
        replacingOccurrences(of: "Wi-Fi", with: "Wi\u{2060}-\u{2060}Fi").replacingOccurrences(of: "\u{0640} ", with: "\u{0640}\u{00A0}")
    }
}

/// Where the last thing on a connect screen's page ends, from the top of the
/// app's window. Nil until it is measured.
struct PageEnd: PreferenceKey {
    static let defaultValue: CGFloat? = nil
    static func reduce(value: inout CGFloat?, nextValue: () -> CGFloat?) {
        if let next = nextValue() { value = max(value ?? next, next) }
    }
}

/// The logo's lime, very faint, from the top edge.
struct ConnectGlow: View {
    var body: some View {
        GeometryReader { geometry in
            EllipticalGradient(colors: [Color(hex: 0x1C1F0D), .clear], center: .init(x: 0.5, y: 0.5))
                .frame(width: geometry.size.width * 1.2, height: geometry.size.height)
                .position(x: geometry.size.width / 2, y: 0)
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

struct ConnectTitle: View {
    let text: String
    var size: CGFloat = 34
    @Environment(\.lowScreen) private var low

    var body: some View {
        Text(text.keptTogether)
            .accessibilityLabel(text)
            .font(.app(size, .semibold, relativeTo: .largeTitle))
            // Larger, the app's name doesn't fit across an iPhone. It needs some of the page's margin too.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility1 : .accessibility5))
            .foregroundStyle(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            // On its side the buttons in the corners are beside it.
            .padding(.horizontal, low ? 24 : DeviceNoun.isPhone ? -8 : 0)
            .accessibilityAddTraits(.isHeader)
            .accessibilityIdentifier("connect.title")
    }
}

struct ConnectText: View {
    let text: String

    var body: some View {
        Text(text.keptTogether)
            .accessibilityLabel(text)
            .font(.app(19, relativeTo: .title3))
            // The app's name in one piece on the narrowest iPhone.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility4 : .accessibility5))
            .lineSpacing(4)
            .foregroundStyle(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: 560)
            .padding(.top, 12)
            .accessibilityIdentifier("connect.detail")
    }
}

/// Something is going on: a spinner and what it is.
struct ConnectProgress: View {
    let text: String
    @Environment(\.lowScreen) private var low

    var body: some View {
        HStack(spacing: 12) {
            ProgressView().tint(Theme.accent)
            Text(text)
                .font(.app(17, relativeTo: .body))
                // Larger, a long word breaks on an iPhone.
                .dynamicTypeSize(...(low ? .accessibility1 : DeviceNoun.isPhone ? .accessibility2 : .accessibility5))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("connect.progress")
    }
}

/// The connect screens' buttons, sized for a finger on a large screen.
struct ConnectButtonStyle: ButtonStyle {
    enum Kind { case primary, secondary, quiet }
    var kind: Kind
    var fills = false
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: 15, style: .continuous)
        ButtonText { configuration.label }
            .font(.app(18, kind == .primary ? .semibold : .medium, relativeTo: .headline))
            // Larger, a long word doesn't fit across an iPhone.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility3 : .accessibility5))
            .multilineTextAlignment(.center)
            .padding(.horizontal, 24)
            .padding(.vertical, 8)
            .frame(maxWidth: fills ? .infinity : nil, minHeight: 54)
            .foregroundStyle(kind == .primary ? Theme.onAccent : kind == .secondary ? Theme.text : Theme.textMuted)
            .background(shape.fill(kind == .primary ? Theme.accent : kind == .secondary ? Theme.surfaceRaised : .clear))
            .overlay(shape.strokeBorder(kind == .secondary ? Theme.borderStrong : .clear, lineWidth: 1))
            .contentShape(shape)
            .contentShape(.hoverEffect, shape)
            .hoverEffect(.highlight)
            .opacity(!isEnabled ? 0.4 : configuration.isPressed ? 0.82 : 1)
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .animation(Motion.press, value: configuration.isPressed)
    }
}

/// A button's text, offered half a point more than its button leaves it. On a
/// screen of three pixels to a point, a hair is lost off the width the text asked
/// for, and it would be cut off or wrap out of its button.
struct ButtonText: Layout {
    private func roomy(_ proposal: ProposedViewSize) -> ProposedViewSize {
        ProposedViewSize(width: proposal.width.map { $0 + 0.5 }, height: proposal.height)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        subviews.first?.sizeThatFits(roomy(proposal)) ?? .zero
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: CGPoint(x: bounds.midX, y: bounds.midY), anchor: .center, proposal: roomy(.init(bounds.size)))
    }
}

/// Buttons side by side, or one under the other when they don't fit. A phone
/// on its side has no height for that, so they take a second row.
struct ConnectButtons<Content: View>: View {
    @ViewBuilder let content: Content
    @Environment(\.lowScreen) private var low

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) { content }
            if low {
                FlowRow(spacing: 10, centered: true) { content }
            } else {
                VStack(spacing: 10) { content }
            }
        }
    }
}

/// A computer, as its screen: a Windows PC's monitor, a Mac's laptop, or for
/// one that doesn't say which it is, a monitor without anything of either.
/// `empty` is the place where one will show up.
struct PCPicture: View {
    var kind: Computer.Kind?
    var empty = false
    var width: CGFloat = 250

    var body: some View {
        Group {
            if kind == .mac { MacPicture(width: width) } else { monitor }
        }
        // As high as a monitor, so names under them stand on one line.
        .frame(height: width * 0.684, alignment: .bottom)
        .environment(\.layoutDirection, .leftToRight)
        .accessibilityHidden(true)
    }

    private var monitor: some View {
        let unit = width / 250
        return VStack(spacing: 0) {
            Group {
                if empty { EmptyScreen() } else { Image("PCDesktop").resizable().scaledToFill() }
            }
            .frame(width: width - 12 * unit, height: width * 0.6 - 12 * unit)
            .overlay(alignment: .bottom) { if kind == .windows { Taskbar() } }
            .clipShape(RoundedRectangle(cornerRadius: 3 * unit, style: .continuous))
            .padding(6 * unit)
            .background(RoundedRectangle(cornerRadius: 9 * unit, style: .continuous).fill(Color(hex: 0x2B2C31)))
            Rectangle().fill(Color(hex: 0x24252A)).frame(width: 26 * unit, height: 17 * unit)
            Capsule().fill(Color(hex: 0x2B2C31)).frame(width: 84 * unit, height: 4 * unit)
        }
    }

    /// Windows' taskbar with its row of buttons, over the picture.
    private struct Taskbar: View {
        var body: some View {
            Canvas { context, size in
                let bar = CGRect(x: 0, y: size.height * 0.91, width: size.width, height: size.height * 0.09)
                context.fill(Path(bar), with: .color(Color(hex: 0x20252D)))
                let row = size.width * 0.34, height = size.height * 0.044
                for index in 0..<5 {
                    let button = CGRect(x: (size.width - row) / 2 + row * 0.215 * CGFloat(index), y: bar.midY - height / 2,
                                        width: row * 0.14, height: height)
                    context.fill(Path(roundedRect: button, cornerRadius: height * 0.15), with: .color(Color(hex: 0xCFD3DA)))
                }
            }
        }
    }

    /// A Mac laptop with its menu bar and dock.
    private struct MacPicture: View {
        let width: CGFloat

        var body: some View {
            let screen = CGSize(width: width * 0.86, height: width * 0.86 * 0.625)
            let edge = width * 0.024
            let top = UnevenRoundedRectangle(topLeadingRadius: width * 0.04, topTrailingRadius: width * 0.04, style: .continuous)
            let foot = UnevenRoundedRectangle(bottomLeadingRadius: width * 0.03, bottomTrailingRadius: width * 0.03, style: .continuous)
            VStack(spacing: 0) {
                desktop
                    .frame(width: screen.width - 2 * edge, height: screen.height - 2 * edge)
                    .clipShape(UnevenRoundedRectangle(topLeadingRadius: width * 0.02, topTrailingRadius: width * 0.02, style: .continuous))
                    .padding(edge)
                    .background(top.fill(Color(hex: 0x1B1C20)))
                    .overlay(top.strokeBorder(Color(hex: 0x34353B), lineWidth: 1))
                foot.fill(Color(hex: 0x3A3B42))
                    .overlay(alignment: .top) {
                        Rectangle().fill(Color(hex: 0x55565E)).frame(width: width * 0.16, height: width * 0.015)
                    }
                    .frame(width: width, height: width * 0.034)
            }
        }

        private var desktop: some View {
            ZStack {
                LinearGradient(stops: [.init(color: Color(hex: 0x22315F), location: 0), .init(color: Color(hex: 0x5B4B86), location: 0.7)],
                               startPoint: .top, endPoint: .bottom)
                EllipticalGradient(colors: [Color(hex: 0xB8577C), Color(hex: 0xB8577C).opacity(0)],
                                   center: .init(x: 0.9, y: 1), endRadiusFraction: 0.58)
                EllipticalGradient(colors: [Color(hex: 0xF0A36B), Color(hex: 0xF0A36B).opacity(0)],
                                   center: .init(x: 0.2, y: 1.05), endRadiusFraction: 0.5)
                Canvas { context, size in
                    let bar = CGRect(x: 0, y: 0, width: size.width, height: size.height * 0.06)
                    context.fill(Path(bar), with: .color(.white.opacity(0.25)))
                    context.fill(Path(bar.insetBy(dx: size.width * 0.425, dy: 0)), with: .color(Color(hex: 0x0B0B0D)))
                    let dock = CGRect(x: size.width * 0.22, y: size.height * 0.865, width: size.width * 0.56, height: size.height * 0.095)
                    context.fill(Path(roundedRect: dock, cornerRadius: dock.height * 0.28), with: .color(.white.opacity(0.2)))
                    let row = dock.insetBy(dx: dock.width * 0.06, dy: dock.height * 0.21)
                    for index in 0..<7 {
                        let icon = CGRect(x: row.minX + row.width * 0.151 * CGFloat(index), y: row.minY, width: row.width * 0.094, height: row.height)
                        context.fill(Path(icon), with: .color(.white.opacity(0.75)))
                    }
                }
            }
        }
    }

    private struct EmptyScreen: View {
        var body: some View {
            Canvas { context, size in
                context.fill(Path(CGRect(origin: .zero, size: size)), with: .color(Color(hex: 0x17171A)))
                let step: CGFloat = 25.5
                var x = -size.height
                while x < size.width {
                    var stripe = Path()
                    stripe.move(to: CGPoint(x: x, y: size.height))
                    stripe.addLine(to: CGPoint(x: x + size.height, y: 0))
                    context.stroke(stripe, with: .color(Color(hex: 0x1D1D21)), lineWidth: 9)
                    x += step
                }
            }
        }
    }
}

/// A PC's picture with what belongs to it below, or beside it on a low screen.
struct PCAndWords<Content: View>: View {
    var kind: Computer.Kind?
    var empty = false
    var width: CGFloat = 250
    var spacing: CGFloat = 15
    @ViewBuilder let content: Content
    @Environment(\.lowScreen) private var low

    var body: some View {
        let layout = low ? AnyLayout(HStackLayout(spacing: 24)) : AnyLayout(VStackLayout(spacing: spacing))
        layout {
            PCPicture(kind: kind, empty: empty, width: low ? 150 : width)
                .padding(.bottom, empty || low ? 0 : 4)
            VStack(spacing: spacing) { content }
                .frame(maxWidth: low ? .infinity : nil)
        }
    }
}

/// The computer's name. A new one, set on the computer, shows itself for a
/// moment.
struct ComputerNameText: View {
    let name: String
    var size: CGFloat = 22
    @State private var isNew = false

    var body: some View {
        Text(verbatim: name)
            .font(.app(size, .semibold, relativeTo: .title3))
            .foregroundStyle(isNew ? Theme.accent : Theme.text)
            .contentTransition(.opacity)
            .animation(Motion.fade, value: name)
            // On an iPhone a long word gets smaller before it breaks.
            .lineLimit(DeviceNoun.isPhone ? min(4, max(1, name.split(separator: " ").count)) : nil)
            .minimumScaleFactor(DeviceNoun.isPhone ? 0.4 : 1)
            .fixedSize(horizontal: false, vertical: true)
            .onChange(of: name) { _, _ in
                isNew = true
                withAnimation(.easeOut(duration: 0.7).delay(0.5)) { isNew = false }
            }
    }
}

/// "Windows PC" or "Mac", with what else there is to say about it: for one of
/// two with the same name, the network name. Nothing for a computer that
/// doesn't tell.
struct KindLine: View {
    let pc: Computer?
    /// Replaces the plain words.
    var text: String?
    var size: CGFloat = 16

    var body: some View {
        if let words = text ?? pc?.kindWords {
            HStack(spacing: 6) {
                if let kind = pc?.kind { Image(systemName: kind.symbol).accessibilityHidden(true) }
                Text(words)
            }
            .font(.app(size, relativeTo: .callout))
            // "Windows" stays in one piece in the narrow rows of an iPhone.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility2 : .accessibility5))
            .foregroundStyle(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("connect.kind")
        }
    }
}

/// The card a PC's picture sits on.
struct PCCardBackground: ViewModifier {
    var padding: CGFloat = 24

    func body(content: Content) -> some View {
        content
            .padding(padding)
            .frame(maxWidth: .infinity)
            .background(RoundedRectangle(cornerRadius: 26, style: .continuous).fill(Theme.surface))
            .overlay(RoundedRectangle(cornerRadius: 26, style: .continuous).strokeBorder(Color(hex: 0x34343B), lineWidth: 1))
    }
}

/// A PC to connect to: the whole card is the button.
struct PCCard: View {
    let computer: Computer
    /// The kind, with what tells it from another of the same name.
    var kind: String?
    var note: String?
    var pictureWidth: CGFloat = 250
    var prominent = true
    var ready = true
    let connect: () -> Void

    var body: some View {
        Button(action: connect) {
            PCAndWords(kind: computer.kind, width: pictureWidth) {
                VStack(spacing: 4) {
                    ComputerNameText(name: computer.name)
                    KindLine(pc: computer, text: kind)
                }
                if let note { PCNote(text: note) }
                // Side by side, the buttons stand on one line.
                if !prominent { Spacer(minLength: 0) }
                Group {
                    if ready { Text(L("Connect")) } else { ProgressView().tint(Theme.textMuted) }
                }
                .font(.app(18, prominent ? .semibold : .medium, relativeTo: .headline))
                .foregroundStyle(prominent && ready ? Theme.onAccent : Theme.text)
                .padding(.vertical, 8)
                .frame(maxWidth: .infinity, minHeight: 54)
                .background(
                    RoundedRectangle(cornerRadius: 15, style: .continuous)
                        .fill(prominent && ready ? Theme.accent : Theme.surfaceRaised)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 15, style: .continuous)
                        .strokeBorder(prominent && ready ? .clear : Theme.borderStrong, lineWidth: 1)
                )
            }
        }
        .buttonStyle(PCCardStyle())
        .disabled(!ready)
        .modifier(PCButton(label: [computer.name, kind ?? computer.kindWords, note], ready: ready, connect: connect))
    }

    private struct PCCardStyle: ButtonStyle {
        func makeBody(configuration: Configuration) -> some View {
            let shape = RoundedRectangle(cornerRadius: 26, style: .continuous)
            configuration.label
                .modifier(PCCardBackground())
                .overlay(shape.strokeBorder(configuration.isPressed ? Theme.accent : .clear, lineWidth: 1))
                .contentShape(shape)
                .contentShape(.hoverEffect, shape)
                .hoverEffect(.highlight)
                .scaleEffect(configuration.isPressed ? 0.985 : 1)
                .animation(Motion.press, value: configuration.isPressed)
        }
    }
}

/// One of several PCs in a narrow window: the whole row is the button.
struct PCRow: View {
    let computer: Computer
    var kind: String?
    var note: String?
    var ready = true
    let connect: () -> Void

    var body: some View {
        Button(action: connect) {
            HStack(spacing: 12) {
                PCPicture(kind: computer.kind, width: 80)
                VStack(alignment: .leading, spacing: 4) {
                    ComputerNameText(name: computer.name, size: 18)
                    KindLine(pc: computer, text: kind, size: 14.5)
                    if let note { PCNote(text: note) }
                }
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                if ready {
                    Image(systemName: "chevron.forward")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Theme.textFaint)
                } else {
                    ProgressView().tint(Theme.textMuted)
                }
            }
            .padding(14)
            .frame(minHeight: 92)
        }
        .buttonStyle(RowButtonStyle())
        .background(Theme.surface)
        .clipShape(RoundedRectangle(cornerRadius: 20, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).strokeBorder(Color(hex: 0x34343B), lineWidth: 1))
        .disabled(!ready)
        .modifier(PCButton(label: [computer.name, kind ?? computer.kindWords, note], ready: ready, connect: connect))
    }
}

private struct PCNote: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.app(15, relativeTo: .callout))
            .foregroundStyle(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// A PC's card or row as one button for VoiceOver.
private struct PCButton: ViewModifier {
    let label: [String?]
    let ready: Bool
    let connect: () -> Void

    func body(content: Content) -> some View {
        content
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text(verbatim: label.compactMap { $0 }.joined(separator: ". ")))
            .accessibilityHint(ready ? L("Connects to this computer") : "")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction(.default, connect)
            .accessibilityIdentifier("connect.pc")
    }
}

/// What has happened so far, from real events.
struct ConnectSteps: View {
    struct Step: Identifiable {
        enum State { case done, current, waiting, failed }
        let id: Int
        let text: String
        let state: State
    }

    let steps: [Step]
    @ScaledMetric(relativeTo: .body) private var markSize: CGFloat = 22

    var body: some View {
        VStack(spacing: 0) {
            ForEach(steps) { step in
                if step.id > 0 { Rectangle().fill(Theme.border).frame(height: 1) }
                HStack(spacing: 14) {
                    mark(step.state).frame(width: markSize, height: markSize).accessibilityHidden(true)
                    Text(step.text)
                        .font(.app(17, relativeTo: .body))
                        .foregroundStyle(step.state == .waiting ? Theme.textMuted : Theme.text)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 18)
                .padding(.vertical, 14)
                .accessibilityElement(children: .combine)
                .accessibilityValue(value(step.state))
                .accessibilityIdentifier("connect.step.\(step.id)")
            }
        }
        .background(RoundedRectangle(cornerRadius: 18, style: .continuous).fill(Theme.surface))
        .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(Theme.border, lineWidth: 1))
        .frame(maxWidth: 560)
    }

    @ViewBuilder private func mark(_ state: Step.State) -> some View {
        switch state {
        case .done:
            Image(systemName: "checkmark").font(.system(size: markSize * 0.77, weight: .semibold)).foregroundStyle(Theme.accent)
                .transition(.opacity)
        case .current:
            ProgressView().tint(Theme.accent).transition(.opacity)
        case .waiting:
            Circle().fill(Theme.textFaint).frame(width: 7, height: 7).transition(.opacity)
        case .failed:
            Image(systemName: "xmark").font(.system(size: markSize * 0.73, weight: .semibold)).foregroundStyle(Theme.warning)
                .transition(.opacity)
        }
    }

    private func value(_ state: Step.State) -> String {
        switch state {
        case .done: return L("Done")
        case .current: return L("In progress")
        case .waiting: return L("Not yet")
        case .failed: return ""
        }
    }
}

/// A round button in a top corner of a connect screen.
struct CornerButton: View {
    let symbol: String
    let label: String
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 20, weight: .medium))
                .foregroundStyle(Theme.textMuted)
                .frame(width: 50, height: 50)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .hoverEffect(.highlight)
        .accessibilityLabel(label)
        .accessibilityIdentifier(id)
    }
}

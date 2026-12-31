import SwiftUI

/// A preview is never a mode change. Connecting still uses the computer's
/// settings, and exploring here never starts discovery or asks for permission.
enum WelcomeFeature: String {
    case screen, deck, draw, camera

    static func choices(pencil: Bool) -> [Self] {
        [.screen, .deck, pencil ? .draw : .camera]
    }

    var title: String {
        switch self {
        case .screen: L("Screen")
        case .deck: L("Deck")
        case .draw: L("Draw")
        case .camera: L("Camera")
        }
    }

    var artwork: String {
        switch self {
        case .screen: "welcome-second-screen"
        case .deck: "welcome-deck"
        case .draw: "welcome-drawing"
        case .camera: "welcome-webcam"
        }
    }

    var headline: String {
        switch self {
        case .screen: L("Turn your iPad into a second screen")
        case .deck: L("Your shortcuts, one tap away")
        case .draw: L("Draw with Apple Pencil in Windows apps")
        case .camera: L("Use your iPad as a webcam on Windows 11")
        }
    }
}

/// The mark in the middle of the launch screen (`UILaunchScreen` in
/// Info.plist), which goes from there to its place on the welcome screen.
enum LaunchMark {
    /// True on existing installs and as soon as the first screen appears.
    /// Back, a language change and Run setup again never repeat the intro.
    @MainActor static var isOver = false
    static let image = "LogoImage"
    static let size: CGFloat = 96

    /// How much larger than in `frame` the mark is and how far from it, on
    /// its way from the middle of `window` (0) to its place (1).
    static func place(in frame: CGRect, window: CGRect, progress: CGFloat) -> (scale: CGFloat, offset: CGSize) {
        guard frame.width > 0 else { return (1, .zero) }
        let left = 1 - progress
        return (1 + (size / frame.width - 1) * left,
                CGSize(width: (window.midX - frame.midX) * left, height: (window.midY - frame.midY) * left))
    }
}

private struct FromLaunchScreen: ViewModifier {
    let progress: CGFloat
    let window: CGRect

    func body(content: Content) -> some View {
        content
            .visualEffect { [progress, window] content, proxy in
                let place = LaunchMark.place(in: proxy.frame(in: .global), window: window, progress: progress)
                return content.scaleEffect(place.scale).offset(place.offset)
            }
            // The offset is to the right in every language.
            .environment(\.layoutDirection, .leftToRight)
    }
}

/// The greeting and previews share a header. The selected feature survives
/// a fold, a language change and a trip back from Find.
struct WelcomeScreen: View {
    @Binding var feature: WelcomeFeature
    let find: () -> Void
    let getApp: () -> Void
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.dynamicTypeSize) private var textSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var direction
    /// The mark left the middle of the launch screen, and the page is there.
    @State private var landed = LaunchMark.isOver
    @State private var greeting = Greeting.startsHere
    private let choices = WelcomeFeature.choices(pencil: DeviceNoun.takesPencil)

    var body: some View {
        GeometryReader { proxy in
            let size = proxy.size
            let short = size.height < 490
            let wide = size.width >= (short ? 570 : 740) && size.width > size.height && !textSize.isAccessibilitySize
            let tablet = !wide && size.width >= 650 && size.height >= 880
            let compact = size.height < 710 || size.width < 355
            let inset: CGFloat = short ? 12 : compact ? 18 : 24
            let layout = wide ? AnyLayout(HStackLayout(spacing: short ? 24 : 44)) : AnyLayout(VStackLayout(spacing: compact ? 14 : 18))
            ScrollView {
                VStack(spacing: short ? 2 : 8) {
                    header(window: window(proxy), height: size.height)
                        // The mark comes in over the page.
                        .zIndex(1)
                    Group {
                        if greeting {
                            Greeting(availableHeight: size.height) {
                                withAnimation(reduceMotion ? Motion.fade : Motion.screen) { greeting = false }
                            }
                            .transition(.opacity)
                        } else {
                            layout {
                                showcase(height: artworkHeight(in: size, wide: wide, tablet: tablet, compact: compact),
                                         small: short || compact)
                                    .frame(maxWidth: tablet ? 600 : wide ? 460 : 430)
                                setup(compact: short || compact)
                                    .frame(maxWidth: tablet ? 480 : wide ? 390 : 420)
                            }
                            .transition(.opacity)
                        }
                    }
                    .frame(maxWidth: .infinity, minHeight: max(0, size.height - (short ? 66 : 100)))
                    .modifier(arrives)
                }
                .frame(maxWidth: 960)
                .padding(.horizontal, inset)
                .padding(.vertical, short ? 4 : 10)
                .frame(maxWidth: .infinity, minHeight: size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
            .multilineTextAlignment(.center)
            .besideWindowButtons(.horizontal)
        }
        // The controls work while the mark is on its way.
        .onAppear { landed = true }
    }

    private var arrives: Arrives { Arrives(landed: landed, reduceMotion: reduceMotion) }

    /// The page around the mark.
    private struct Arrives: ViewModifier {
        let landed: Bool
        let reduceMotion: Bool

        func body(content: Content) -> some View {
            content.opacity(landed ? 1 : 0).animation(reduceMotion ? Motion.fade : Motion.arriveAround, value: landed)
        }
    }

    /// The whole window, where the launch screen had its mark in the middle.
    private func window(_ proxy: GeometryProxy) -> CGRect {
        let page = proxy.frame(in: .global), edges = proxy.safeAreaInsets
        let left = direction == .leftToRight ? edges.leading : edges.trailing
        return CGRect(x: page.minX - left, y: page.minY - edges.top,
                      width: page.width + edges.leading + edges.trailing, height: page.height + edges.top + edges.bottom)
    }

    private func artworkHeight(in size: CGSize, wide: Bool, tablet: Bool, compact: Bool) -> CGFloat {
        if size.height < 490 { return max(88, size.height - 155) }
        if wide { return 305 }
        if tablet { return min(410, size.height * 0.34) }
        return compact ? 155 : min(254, size.height * 0.27)
    }

    private func header(window: CGRect, height: CGFloat) -> some View {
        HStack(spacing: 8) {
            if !Distribution.isDeveloper {
                // With Reduce Motion it fades in where it stays.
                LogoMark(size: 32)
                    .modifier(FromLaunchScreen(progress: landed || reduceMotion ? 1 : 0, window: window))
                    .animation(reduceMotion ? nil : Motion.arrive, value: landed)
                    .opacity(landed || !reduceMotion ? 1 : 0)
                    .animation(Motion.fade, value: landed)
            }
            else { Color.clear.frame(width: 50, height: 32) }
            ViewThatFits(in: .horizontal) {
                Text(verbatim: "EternalMonitor").font(.app(17, .semibold)).fixedSize()
                Color.clear.frame(width: 0, height: 1)
            }
            .modifier(arrives)
            Spacer(minLength: 2)
            WelcomeLanguageMenu()
                .overlay(alignment: .bottom) {
                    if greeting {
                        LanguageHint(availableHeight: height)
                    }
                }
                .modifier(arrives)
                .layoutPriority(1)
        }
    }

    private func showcase(height: CGFloat, small: Bool) -> some View {
        VStack(spacing: small ? 6 : 12) {
            if !textSize.isAccessibilitySize {
                Image(feature.artwork)
                    .resizable()
                    .scaledToFit()
                    .frame(maxWidth: .infinity)
                    .frame(height: height)
                    .id(feature)
                    .transition(.opacity)
                    .animation(reduceMotion ? nil : Motion.fade, value: feature)
                    .accessibilityHidden(true)
                    .contentShape(Rectangle())
                    .simultaneousGesture(DragGesture(minimumDistance: 25).onEnded { event in
                        let delta = event.translation
                        guard abs(delta.width) > max(35, abs(delta.height) * 1.3),
                              let index = choices.firstIndex(of: feature) else { return }
                        let forward = (delta.width < 0) == (direction == .leftToRight)
                        let next = index + (forward ? 1 : -1)
                        if choices.indices.contains(next) { select(choices[next]) }
                    })
            }
            let layout = textSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 2)) : AnyLayout(HStackLayout(spacing: 2))
            layout {
                ForEach(choices, id: \.self) { choice in
                    Button { select(choice) } label: {
                        Text(choice.title)
                            .font(.app(15, .medium, relativeTo: .subheadline))
                            .foregroundStyle(feature == choice ? Theme.accent : Theme.textMuted)
                            .frame(maxWidth: .infinity, minHeight: 44)
                            .background {
                                if feature == choice {
                                    RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Theme.accent.opacity(0.10))
                                }
                            }
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(feature == choice ? .isSelected : [])
                    .accessibilityIdentifier("welcome.preview." + choice.rawValue)
                }
            }
            .padding(3)
            .background(Theme.surface, in: RoundedRectangle(cornerRadius: 15, style: .continuous))
            .frame(maxWidth: 370)
        }
    }

    private func select(_ choice: WelcomeFeature) {
        guard feature != choice else { return }
        Haptics.play(.choice)
        withAnimation(reduceMotion ? nil : Motion.fade) { feature = choice }
        AccessibilityNotification.Announcement(choice.headline).post()
    }

    private func setup(compact: Bool) -> some View {
        VStack(spacing: compact ? 10 : 14) {
            // Reserve the tallest translation so the two actions never move
            // when a different preview is chosen.
            ZStack {
                ForEach(choices, id: \.self) { choice in
                    Text(choice.headline.keptTogether.replacingOccurrences(of: "Windows 11", with: "Windows\u{00A0}11"))
                        .font(.app(compact ? 25 : 31, .semibold, relativeTo: .largeTitle))
                        .foregroundStyle(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .opacity(feature == choice ? 1 : 0)
                        .accessibilityHidden(feature != choice)
                        .accessibilityLabel(choice.headline)
                        .accessibilityAddTraits(.isHeader)
                        .accessibilityIdentifier("connect.title")
                }
            }
            Text(L("Install EternalMonitor on your Windows PC or Mac too. It's free."))
                .font(.app(compact ? 16 : 18, relativeTo: .body))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            Button {
                Haptics.play(.choice)
                getApp()
            } label: { Text(L("Get it on my computer")) }
            .buttonStyle(ConnectButtonStyle(kind: .primary, fills: true))
            .keyboardShortcut(.defaultAction)
            .accessibilityIdentifier("welcome.getApp")
            .padding(.top, compact ? 3 : 8)
            Button {
                Haptics.play(.choice)
                find()
            } label: { Text(L("Find my computer")) }
            .buttonStyle(ConnectButtonStyle(kind: .secondary, fills: true))
            .accessibilityIdentifier("welcome.find")
            Text(L("Already open there? We'll find it on your Wi-Fi. If iPadOS asks, tap Allow.").keptTogether)
                .font(.app(14, relativeTo: .footnote))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Draw once beneath the actual menu, independent of the greeting's language.
private struct LanguageHint: View {
    let availableHeight: CGFloat
    @Environment(\.layoutDirection) private var direction
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var drawn = false
    @State private var finished = false

    // The tip is at the top center, just outside the menu's tap target.
    private static let arrow = Path { pen in
        pen.move(to: CGPoint(x: 5, y: 94))
        pen.addCurve(to: CGPoint(x: 53, y: 50), control1: CGPoint(x: 42, y: 90), control2: CGPoint(x: 77, y: 65))
        pen.addCurve(to: CGPoint(x: 46, y: 65), control1: CGPoint(x: 33, y: 37), control2: CGPoint(x: 18, y: 65))
        pen.addCurve(to: CGPoint(x: 100, y: 4), control1: CGPoint(x: 76, y: 65), control2: CGPoint(x: 101, y: 34))
        pen.move(to: CGPoint(x: 85, y: 20))
        pen.addQuadCurve(to: CGPoint(x: 100, y: 4), control: CGPoint(x: 91, y: 11))
        pen.addQuadCurve(to: CGPoint(x: 110, y: 23), control: CGPoint(x: 107, y: 15))
    }

    var body: some View {
        let scale = min(1, max(0, (availableHeight - 270) / 270))
        Self.arrow
            .applying(CGAffineTransform(scaleX: scale, y: scale))
            .trim(from: 0, to: drawn || reduceMotion ? 1 : 0)
            .stroke(Theme.accent, style: StrokeStyle(lineWidth: 2.8, lineCap: .round, lineJoin: .round))
            .frame(width: 200 * scale, height: 100 * scale)
            .environment(\.layoutDirection, .leftToRight)
            .scaleEffect(x: direction == .rightToLeft ? -1 : 1, y: 1)
            .offset(y: 100 * scale)
            .opacity(finished || scale < 0.35 ? 0 : 1)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .task {
                do {
                    try await Task.sleep(for: .milliseconds(1300))
                    withAnimation(.easeInOut(duration: 0.70)) { drawn = true }
                    try await Task.sleep(for: .seconds(3))
                    withAnimation(Motion.fade) { finished = true }
                } catch { /* Leaving Hello cancels the cue. */ }
            }
    }
}

struct WelcomeLanguageMenu: View {
    @ObservedObject private var language = LanguageStore.shared

    var body: some View {
        Menu {
            Picker(L("Language"), selection: $language.choice) {
                Text(L("System language")).tag(AppLanguage?.none)
                ForEach(AppLanguage.allCases) { option in
                    Text(verbatim: option.nativeName).tag(AppLanguage?.some(option))
                }
            }.pickerStyle(.inline).labelsHidden()
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "globe")
                Text(verbatim: language.current.nativeName)
                Image(systemName: "chevron.down").font(.system(size: 11, weight: .semibold))
            }
            .font(.app(15, .medium, relativeTo: .subheadline))
            .foregroundStyle(Theme.text)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .accessibilityLabel(L("Language"))
        .accessibilityValue(language.current.nativeName)
        .accessibilityIdentifier("welcome.language")
    }
}

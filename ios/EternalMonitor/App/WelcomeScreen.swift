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

/// A single page, with a stable action area and no timed slides. The same
/// selection lives through a fold, a language change and a trip back from Find.
struct WelcomeScreen: View {
    @Binding var feature: WelcomeFeature
    let find: () -> Void
    let getApp: () -> Void
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.dynamicTypeSize) private var textSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var direction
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
                    header
                    layout {
                        showcase(height: artworkHeight(in: size, wide: wide, tablet: tablet, compact: compact),
                                 small: short || compact)
                            .frame(maxWidth: tablet ? 600 : wide ? 460 : 430)
                        setup(compact: short || compact)
                            .frame(maxWidth: tablet ? 480 : wide ? 390 : 420)
                    }
                    .frame(maxWidth: .infinity, minHeight: max(0, size.height - (short ? 66 : 100)))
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
    }

    private func artworkHeight(in size: CGSize, wide: Bool, tablet: Bool, compact: Bool) -> CGFloat {
        if size.height < 490 { return max(88, size.height - 155) }
        if wide { return 305 }
        if tablet { return min(410, size.height * 0.34) }
        return compact ? 155 : min(254, size.height * 0.27)
    }

    private var header: some View {
        HStack(spacing: 8) {
            if !Distribution.isDeveloper { LogoMark(size: 32) }
            else { Color.clear.frame(width: 50, height: 32) }
            ViewThatFits(in: .horizontal) {
                Text(verbatim: "EternalMonitor").font(.app(17, .semibold)).fixedSize()
                Color.clear.frame(width: 0, height: 1)
            }
            Spacer(minLength: 2)
            WelcomeLanguageMenu().layoutPriority(1)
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

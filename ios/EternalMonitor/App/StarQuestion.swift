import SwiftUI
import UIKit

/// "Enjoying EternalMonitor?" at the lower edge of the connect screen, over
/// the page and without holding it up, where nothing is under it. When it
/// comes is up to `StarAsk`.
struct StarQuestion: View {
    enum Phase { case asks, thanks }

    static let comes = Animation.easeOut(duration: 0.22)
    static let goes = Animation.easeOut(duration: 0.16)

    let phase: Phase
    let shows: Bool
    let star: () -> Void
    let notNow: () -> Void
    @ObservedObject private var language = LanguageStore.shared

    private var title: String { L("Enjoying EternalMonitor?") }
    private var words: String { L("It's free and open source. A GitHub star goes a long way :)") }

    /// Without the smiley, which would be read as a colon and a bracket.
    private var spoken: String {
        words.hasSuffix(":)") ? words.dropLast(2).trimmingCharacters(in: .whitespaces) : words
    }

    var body: some View {
        card
            .frame(maxWidth: DeviceNoun.isPhone ? 520 : 420)
            // It stays a small card: the page is for something else.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility1 : .accessibility2))
            .onChange(of: shows) { _, shows in
                guard shows else { return }
                var said = AttributedString("\(title) \(spoken)")
                said.accessibilitySpeechAnnouncementPriority = .low
                AccessibilityNotification.Announcement(said).post()
            }
    }

    private var card: some View {
        let shape = RoundedRectangle(cornerRadius: 20, style: .continuous)
        return ZStack {
            // It keeps its size to say thank you.
            question
                .opacity(phase == .asks ? 1 : 0)
                .accessibilityHidden(phase != .asks)
                .allowsHitTesting(phase == .asks)
            if phase == .thanks {
                HStack(spacing: 10) {
                    Image(systemName: "star.fill").foregroundStyle(Theme.accent).accessibilityHidden(true)
                    Text(L("Thank you!")).foregroundStyle(Theme.text)
                }
                .font(.app(18, .semibold, relativeTo: .headline))
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("star.thanks")
                .transition(.opacity)
            }
        }
        .padding(DeviceNoun.isPhone ? 14 : 18)
        .background(shape.fill(Theme.surfaceRaised))
        .overlay(shape.strokeBorder(Theme.borderStrong, lineWidth: 1))
        .shadow(color: .black.opacity(0.4), radius: 24, y: 10)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("star.question")
        .accessibilityAction(.escape, notNow)
    }

    private var question: some View {
        VStack(alignment: .leading, spacing: DeviceNoun.isPhone ? 10 : 14) {
            VStack(alignment: .leading, spacing: DeviceNoun.isPhone ? 2 : 4) {
                Text(title)
                    .font(.app(18, .semibold, relativeTo: .headline))
                    .foregroundStyle(Theme.text)
                Text(words)
                    .accessibilityLabel(spoken)
                    .font(.app(15, relativeTo: .callout))
                    .foregroundStyle(Theme.textMuted)
            }
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("star.words")
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) { buttons }
                VStack(alignment: .leading, spacing: 10) { buttons }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private var buttons: some View {
        Button(action: star) { Label(L("Star on GitHub"), systemImage: "star") }
            .buttonStyle(PillButtonStyle(foreground: Theme.onAccent, fill: Theme.accent))
            .accessibilityIdentifier("star.yes")
        Button(L("Not now"), action: notNow)
            .buttonStyle(PillButtonStyle())
            .accessibilityIdentifier("star.notNow")
    }
}

/// Moves a view that was added just now. `.offset` would put it in its place
/// at once and only fade it in.
struct Lowered: GeometryEffect {
    var by: CGFloat
    var animatableData: CGFloat {
        get { by }
        set { by = newValue }
    }

    func effectValue(size: CGSize) -> ProjectionTransform {
        ProjectionTransform(CGAffineTransform(translationX: 0, y: by))
    }
}

/// Opens the repository, from wherever the star is tapped. Nobody is asked
/// for it afterwards.
struct StarLink<Label: View>: View {
    let id: String
    @ViewBuilder let label: Label
    @EnvironmentObject private var connectionManager: ConnectionManager
    @Environment(\.openURL) private var openURL

    var body: some View {
        Button {
            connectionManager.starTapped()
            if let url = URL(string: Feedback.repoURL) { openURL(url) }
        } label: { label }
            .buttonStyle(RowButtonStyle())
            .accessibilityRemoveTraits(.isButton)
            .accessibilityAddTraits(.isLink)
            .accessibilityIdentifier(id)
    }
}

/// Counts the touches in the window and takes none of them: nobody is asked
/// anything while they are doing something.
struct TouchCount: UIViewRepresentable {
    final class Count { var touches = 0 }

    let count: Count

    func makeUIView(context: Context) -> Watched { Watched(count) }
    func updateUIView(_ view: Watched, context: Context) {}

    final class Watched: UIView {
        private let watcher: Watcher

        init(_ count: Count) {
            watcher = Watcher(count)
            super.init(frame: .zero)
            isUserInteractionEnabled = false
        }

        @available(*, unavailable) required init?(coder: NSCoder) { nil }

        override func willMove(toWindow window: UIWindow?) {
            super.willMove(toWindow: window)
            watcher.view?.removeGestureRecognizer(watcher)
            window?.addGestureRecognizer(watcher)
        }
    }

    final class Watcher: UIGestureRecognizer, UIGestureRecognizerDelegate {
        private let count: Count

        init(_ count: Count) {
            self.count = count
            super.init(target: nil, action: nil)
            cancelsTouchesInView = false
            delaysTouchesBegan = false
            delaysTouchesEnded = false
            delegate = self
        }

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
            count.touches += 1
            state = .failed
        }

        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool { true }
        override func canPrevent(_ other: UIGestureRecognizer) -> Bool { false }
        override func canBePrevented(by other: UIGestureRecognizer) -> Bool { false }
    }
}

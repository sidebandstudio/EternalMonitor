import SwiftUI

/// The greeting is artwork. Only the language picker writes to LanguageStore.
struct Greeting: View {
    let availableHeight: CGFloat
    private var short: Bool { availableHeight < 490 }
    let proceed: () -> Void

    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @Environment(\.scenePhase) private var scenePhase

    @MainActor static var startsHere: Bool {
        guard !LaunchMark.isOver else { return false }
        #if DEBUG
        if UIPreview.opensWelcome { return false }
        #endif
        return FirstRun.isFreshInstall(saved: FirstRun.saved, hasPairings: PairingStore.shared.hasPairings)
    }

    var body: some View {
        VStack(spacing: short ? 8 : 16) {
            Spacer(minLength: 0)
            GreetingTablet()
                .overlay {
                    GeometryReader { proxy in
                        let size = GreetingTablet.writingSize(in: proxy.size)
                        Writing(first: language.current, cycles: !reduceMotion && !voiceOver && language.choice == nil && scenePhase == .active)
                            .id(language.current)
                            .frame(width: size.width, height: size.height)
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }
                .frame(maxWidth: 550, maxHeight: max(112, availableHeight - (short ? 212 : 365)))
                .environment(\.layoutDirection, .leftToRight)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(L("Hello"))
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("welcome.hello")
            Spacer(minLength: 0)
            Button {
                UserDefaults.standard.set(true, forKey: FirstRun.greetingCompletedKey)
                Haptics.play(.choice)
                proceed()
                AccessibilityNotification.ScreenChanged().post()
            } label: {
                HStack(spacing: 10) {
                    Text(L("Get started"))
                    Image(systemName: "arrow.forward").accessibilityHidden(true)
                }
            }
            .buttonStyle(ConnectButtonStyle(kind: .primary, fills: true))
            .frame(maxWidth: 420)
            .keyboardShortcut(.defaultAction)
            .accessibilityIdentifier("welcome.continue")
        }
    }

    /// The ink changes within fixed bounds, so the controls stay still.
    /// A picker selection, VoiceOver or Reduce Motion leaves a steady word.
    private struct Writing: View {
        let first: AppLanguage
        let cycles: Bool
        @State private var current: AppLanguage?
        @State private var written = false
        @State private var fading = false

        var body: some View {
            GeometryReader { proxy in
                let ink = GreetingInk(cycles ? current ?? first : first).fitted(to: proxy.size)
                ink.path
                    .trim(from: 0, to: written || !cycles ? 1 : 0)
                    .stroke(Theme.text, style: StrokeStyle(lineWidth: ink.width, lineCap: .round, lineJoin: .round))
                    .opacity(cycles && fading ? 0 : 1)
            }
            .task(id: cycles) {
                guard cycles else { return }
                let languages = AppLanguage.allCases
                var index = languages.firstIndex(of: first) ?? 0
                current = first
                written = false
                fading = false
                do {
                    // Give the launch mark room to move clear of the first word.
                    try await Task.sleep(for: .milliseconds(530))
                    while !Task.isCancelled {
                        withAnimation(.timingCurve(0.28, 0.10, 0.49, 1, duration: 1.05)) { written = true }
                        try await Task.sleep(for: .milliseconds(1950))
                        withAnimation(.easeInOut(duration: 0.26)) { fading = true }
                        try await Task.sleep(for: .milliseconds(280))
                        index = (index + 1) % languages.count
                        written = false
                        current = languages[index]
                        fading = false
                        try await Task.sleep(for: .milliseconds(45))
                    }
                } catch { /* Leaving the greeting cancels its task. */ }
            }
        }
    }
}

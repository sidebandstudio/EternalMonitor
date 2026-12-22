import SwiftUI
import UIKit

/// Opens the EternalMonitor page in TestFlight, or the web invite when the
/// TestFlight app is missing (it then offers to install TestFlight).
@MainActor
enum TestFlightLink {
    /// What to open for `app`. The invite is the public app's, so a test app
    /// gets TestFlight itself, where its own builds are.
    nonisolated static func page(for app: InstalledApp, invite: URL) -> URL {
        app.receivesPublicUpdates ? invite : URL(string: "https://testflight.apple.com")!
    }

    static func open() {
        let join = page(for: .current, invite: UpdateChecker.shared.joinURL)
        var components = URLComponents(url: join, resolvingAgainstBaseURL: false)
        components?.scheme = "itms-beta"
        guard let app = components?.url else {
            UIApplication.shared.open(join)
            return
        }
        UIApplication.shared.open(app) { opened in
            if !opened { UIApplication.shared.open(join) }
        }
    }
}

/// Connect screen: a newer build is ready in TestFlight.
struct UpdateBanner: View {
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var updates = UpdateChecker.shared

    var body: some View {
        if let banner = updates.banner {
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: "arrow.down.circle.fill")
                    .font(.system(size: 18))
                    .foregroundStyle(Theme.accent)
                    .padding(.top, 1)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 10) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(banner.title)
                            .font(.app(15, .semibold, relativeTo: .headline))
                            .foregroundStyle(Theme.text)
                        Text(banner.detail)
                            .font(.app(13.5, relativeTo: .footnote))
                            .foregroundStyle(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Button { TestFlightLink.open() } label: { Text(verbatim: "Open TestFlight") }
                        .buttonStyle(PillButtonStyle(foreground: Theme.onAccent, fill: Theme.accent))
                        .accessibilityIdentifier("update.openTestFlight")
                }
                Spacer(minLength: 0)
                Button {
                    withAnimation { updates.dismissBanner() }
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(Theme.textMuted)
                        .frame(width: 28, height: 28)
                }
                .accessibilityLabel(L("Hide update notice"))
                .accessibilityIdentifier("update.dismiss")
            }
            .card(padding: 16, tint: Theme.accent)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("update.banner")
            .transition(.opacity.combined(with: .move(edge: .top)))
        }
    }
}

/// Connect screen: the PC this iPad found or streamed from runs an
/// EternalMonitor older than 0.3.4. Quiet, and only in the screen's flow.
struct OldPCCard: View {
    let card: OldPCPrompt.Card
    let close: () -> Void

    var body: some View {
        let title = L("Your PC app is out of date")
        let detail = L("Update EternalMonitor on \(card.pc) for faster, steadier streaming. Download it on the PC from eternalmonitor.dev.")
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: "desktopcomputer")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(Theme.accent)
                .frame(width: 34, height: 34)
                .background(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(Theme.accent.opacity(0.1))
                )
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.app(15, .semibold, relativeTo: .subheadline))
                    .foregroundStyle(Theme.text)
                Text(detail)
                    .font(.app(13, relativeTo: .footnote))
                    .foregroundStyle(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("connect.oldPC")
            Spacer(minLength: 0)
            Button(action: close) {
                Image(systemName: "xmark")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Theme.textFaint)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .padding(.top, -6)
            .accessibilityLabel(Text(verbatim: L("Close")))
            .accessibilityIdentifier("connect.oldPCClose")
        }
        .card(padding: 12)
        .transition(.opacity)
    }
}

/// Connect screen: a small card over the screen when a newer build is ready.
/// `allowed` is false while the user is busy (connecting, typing, or in a
/// sheet). The Connect screen is never on screen during a stream.
struct UpdatePopup: View {
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var updates = UpdateChecker.shared
    let allowed: Bool

    var body: some View {
        ZStack {
            if allowed, let popup = updates.popup {
                Color.black.opacity(0.55)
                    .ignoresSafeArea()
                    .onTapGesture { close() }
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 18) {
                    Image(systemName: "arrow.down.circle.fill")
                        .font(.system(size: 30))
                        .foregroundStyle(Theme.accent)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 6) {
                        Text(popup.title)
                            .font(.app(20, .semibold, relativeTo: .title3))
                            .foregroundStyle(Theme.text)
                        Text(popup.message)
                            .font(.app(15, .medium, relativeTo: .body))
                            .foregroundStyle(Theme.text)
                        if let note = popup.note {
                            Text(note)
                                .font(.app(14, relativeTo: .callout))
                                .foregroundStyle(Theme.textMuted)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    HStack(spacing: 10) {
                        Spacer(minLength: 0)
                        Button(L("Later")) { close() }
                            .buttonStyle(PillButtonStyle())
                            .accessibilityIdentifier("updatePopup.later")
                        Button {
                            close()
                            TestFlightLink.open()
                        } label: {
                            Text(verbatim: "Open TestFlight")
                        }
                        .buttonStyle(PillButtonStyle(foreground: Theme.onAccent, fill: Theme.accent))
                        .accessibilityIdentifier("updatePopup.openTestFlight")
                    }
                }
                .card(padding: 24)
                .frame(maxWidth: 420)
                .padding(24)
                .accessibilityElement(children: .contain)
                .accessibilityAddTraits(.isModal)
                .accessibilityIdentifier("update.popup")
                .transition(.opacity.combined(with: .scale(scale: 0.96)))
            }
        }
        .animation(.easeInOut(duration: 0.2), value: allowed && updates.popup != nil)
    }

    private func close() {
        updates.closePopup()
    }
}

/// About: automatic checks and, when there is one, the waiting update.
struct UpdateSettings: View {
    @ObservedObject private var updates = UpdateChecker.shared
    @ObservedObject private var language = LanguageStore.shared

    var body: some View {
        SettingsCard {
            if updates.distribution == .appStore {
                Button { UIApplication.shared.open(Distribution.appStoreURL) } label: {
                    SettingsAction(title: L("Open App Store"), symbol: "arrow.up.forward")
                }
                .buttonStyle(RowButtonStyle())
                .accessibilityIdentifier("settings.openAppStore")
                SettingsLine()
            } else if let available = updates.waiting {
                Button { TestFlightLink.open() } label: {
                    SettingsAction(title: L("Open TestFlight"),
                                   detail: L("Version \("\(available.version) (\(available.build))") is ready"), symbol: "arrow.up.forward")
                }
                .buttonStyle(RowButtonStyle())
                .accessibilityIdentifier("settings.openTestFlight")
                SettingsLine()
            }
            SettingsSwitch(title: L("Check for updates automatically"),
                           detail: updates.distribution == .appStore ? L("Also tells you when your PC needs an update")
                               : L("Turn on Automatic Updates in TestFlight to get them by themselves"),
                           isOn: $updates.automatic, id: "settings.checkForUpdates")
        }
    }
}

extension UpdateChecker {
    /// The newer build Settings offers. The App Store brings its own.
    var waiting: UpdateManifest.IPad? { distribution != .appStore && automatic ? available : nil }
}

/// Where this app is updated.
@MainActor
enum IPadUpdate {
    static var title: String {
        Distribution.current == .appStore ? L("Open the App Store") : L("Open TestFlight")
    }

    static func open() {
        if Distribution.current == .appStore { UIApplication.shared.open(Distribution.appStoreURL) } else { TestFlightLink.open() }
    }
}

import SwiftUI
import UIKit

/// Opens the EternalMonitor page in TestFlight, or the web invite when the
/// TestFlight app is missing (it then offers to install TestFlight).
@MainActor
enum TestFlightLink {
    static func open() {
        let join = UpdateChecker.shared.joinURL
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
                .accessibilityLabel("Hide update notice")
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
                        Button("Later") { close() }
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

/// Settings: automatic checks and, when there is one, the waiting update.
struct UpdateSettingsSection: View {
    @ObservedObject private var updates = UpdateChecker.shared
    @ObservedObject private var language = LanguageStore.shared

    var body: some View {
        Section {
            Toggle(isOn: $updates.automatic) {
                label(L("Check for updates automatically"), "arrow.triangle.2.circlepath")
            }
            .accessibilityIdentifier("settings.checkForUpdates")
            if updates.distribution == .appStore {
                Button { UIApplication.shared.open(Distribution.appStoreURL) } label: {
                    label(L("Open App Store"), "arrow.up.forward.app")
                }
                .accessibilityHint("Opens EternalMonitor in the App Store to check for \(DeviceNoun.current) updates")
                .accessibilityIdentifier("settings.openAppStore")
            } else if updates.automatic, let available = updates.available {
                Button { TestFlightLink.open() } label: {
                    HStack {
                        label("A new version is ready in TestFlight", "arrow.down.circle")
                        Spacer()
                        Text(L("Open TestFlight"))
                            .font(.app(15, relativeTo: .callout))
                            .foregroundStyle(Theme.accent)
                    }
                }
                .accessibilityLabel("A new version is ready in TestFlight. Version \(available.version), build \(available.build).")
                .accessibilityHint("Opens TestFlight")
                .accessibilityIdentifier("settings.openTestFlight")
            }
        } header: {
            Text(L("Updates").uppercased())
                .font(.app(12, .medium, relativeTo: .caption))
                .tracking(1.1)
                .foregroundStyle(Theme.textFaint)
        } footer: {
            Group {
                if updates.distribution == .appStore {
                    Text("The App Store manages \(DeviceNoun.current) updates. Automatic checks here tell you when the Windows app has an update.")
                } else {
                    Text("Turn on Automatic Updates in TestFlight to get new \(DeviceNoun.current) builds. Update the Windows app when it asks.")
                }
            }
            .font(.app(13, relativeTo: .footnote))
            .foregroundStyle(Theme.textFaint)
        }
        .listRowBackground(Theme.surfaceRaised)
    }

    private func label(_ title: String, _ symbol: String) -> some View {
        Label {
            Text(title)
                .font(.app(16, relativeTo: .body))
                .foregroundStyle(Theme.text)
        } icon: {
            Image(systemName: symbol)
                .foregroundStyle(Theme.textMuted)
        }
    }
}

/// The button under a version-mismatch error, on the side that can act. A
/// test app has no button: the link opens the public app.
struct VersionMismatchAction: View {
    let mismatch: VersionMismatch?

    var body: some View {
        if mismatch?.opensIPadUpdate == true && InstalledApp.current.receivesPublicUpdates {
            if Distribution.current == .appStore {
                Button { UIApplication.shared.open(Distribution.appStoreURL) } label: { Text(verbatim: "Open App Store") }
                    .buttonStyle(PillButtonStyle(foreground: Theme.onAccent, fill: Theme.accent))
                    .accessibilityIdentifier("mismatch.openAppStore")
            } else {
                Button { TestFlightLink.open() } label: { Text(verbatim: "Open TestFlight") }
                    .buttonStyle(PillButtonStyle(foreground: Theme.onAccent, fill: Theme.accent))
                    .accessibilityIdentifier("mismatch.openTestFlight")
            }
        }
    }
}

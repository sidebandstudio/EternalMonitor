import SwiftUI

private struct DiagnosticsExport: Identifiable {
    let id = UUID()
    let url: URL
}

private struct DiagnosticsShareSheet: UIViewControllerRepresentable {
    let url: URL
    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [url], applicationActivities: nil)
    }
    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

/// The connection as it is now, and the report support asks for.
struct DiagnosticsView: View {
    let done: () -> Void
    @EnvironmentObject private var settings: AppSettings
    @EnvironmentObject private var connectionManager: ConnectionManager
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var computers = ComputerNames.shared
    @State private var exported: DiagnosticsExport?
    @State private var preparing = false
    @State private var error: String?
    @State private var copied = false
    @State private var supportIDCopied = false
    private let supportID = DiagnosticsUpload.shared.installationID
    @AppStorage(DiagnosticsUpload.enabledKey) private var uploadEnabled = true
    @State private var uploadStatus = "Checking automatic upload"

    var body: some View {
        SettingsPage(title: L("Diagnostics"), done: done) {
            connectedPC
            SettingsCard {
                action(copied ? L("Diagnostics copied") : L("Copy diagnostics"), "doc.on.doc", "diagnostics.copy") {
                    Task {
                        UIPasteboard.general.string = await SupportDiagnostics.shared.report()
                        copied = true
                    }
                }
                SettingsLine()
                action(preparing ? L("Preparing diagnostics") : L("Export diagnostics"), "square.and.arrow.up", "diagnostics.export") {
                    preparing = true
                    error = nil
                    Task {
                        do {
                            let url = try await SupportDiagnostics.shared.export()
                            exported = DiagnosticsExport(url: url)
                        } catch { self.error = error.localizedDescription }
                        preparing = false
                    }
                }
                .disabled(preparing)
                if let error {
                    SettingsLine()
                    SettingsRow(title: L("Could not export diagnostics"), detail: error) { EmptyView() }
                }
            }
            SettingsNote(text: L("The report has device and app versions, connection history, stream statistics and errors, also from before the app was restarted. It includes the name and address of the computer you connect to. Pairing codes and tokens are removed."))
            SettingsCard {
                SettingsRow(title: L("Support ID"), detail: supportID) { EmptyView() }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("diagnostics.supportID")
                SettingsLine()
                action(supportIDCopied ? L("Support ID copied") : L("Copy Support ID"), "doc.on.doc", "diagnostics.copySupportID") {
                    UIPasteboard.general.string = supportID
                    supportIDCopied = true
                }
            }
            SettingsNote(text: L("Include this ID when you write to us, so we can find the diagnostics this iPad shared."))
            if DeviceNoun.takesPencil {
                SettingsCard {
                    SettingsRow(title: "Apple Pencil",
                                detail: PencilPressure.shared.report ?? L("Draw a line with your Pencil while connected, then come back here.")) { EmptyView() }
                        .accessibilityElement(children: .combine)
                        .accessibilityIdentifier("diagnostics.pencil")
                }
                SettingsNote(text: L("What your Pencil reported for its last line. Include it when you write to us about drawing."))
            }
            // Below the action rows: the status line grows from one line to
            // several when it loads, and above them it moved Copy and Export
            // down under a finger about to tap them.
            SettingsCard {
                SettingsSwitch(title: L("Share technical details"), detail: L("Never what is on your screen"),
                               isOn: $uploadEnabled, id: "diagnostics.automaticUpload")
                    .onChange(of: uploadEnabled) { _, enabled in DiagnosticsUpload.shared.setEnabled(enabled) }
                SettingsLine()
                Text(uploadStatus)
                    .font(.appMono(13, relativeTo: .footnote))
                    .foregroundStyle(Theme.textMuted)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(18)
                    .environment(\.layoutDirection, .leftToRight)
                    .accessibilityIdentifier("diagnostics.uploadStatus")
            }
            SettingsNote(text: L("Device details, app errors and stream statistics go to EternalMonitor support while the app runs. What couldn't be sent is sent later. The computer's address is in them. Your screen, sound and pairing codes never are."))
        }
        .task {
            while !Task.isCancelled {
                uploadStatus = await DiagnosticsUpload.shared.status()
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
        .sheet(item: $exported) { item in DiagnosticsShareSheet(url: item.url) }
    }

    private func action(_ title: String, _ symbol: String, _ id: String, perform: @escaping () -> Void) -> some View {
        Button(action: perform) { SettingsAction(title: title, symbol: symbol) }
            .buttonStyle(RowButtonStyle())
            .accessibilityIdentifier(id)
    }

    // MARK: - The PC

    /// Live values from HELLO_ACK, refreshed by heartbeats.
    @ViewBuilder private var connectedPC: some View {
        if let computer = connectionManager.sessionComputer, let config = connectionManager.hostStreamConfig {
            SettingsCard {
                SettingsValue(title: computer.kind?.words ?? L("PC", on: nil), value: computer.fullInText)
                SettingsLine()
                SettingsValue(title: L("Resolution"),
                              value: L("\(Int(config.width)) × \(Int(config.height)) at \(Int(config.fps)) fps"))
                SettingsLine()
                SettingsValue(title: L("Video format"), value: config.codec == StreamConfig.codecHEVC ? "HEVC (H.265)" : "H.264")
                SettingsLine()
                SettingsValue(title: L("Data rate"), value: String(format: "%.1f Mbps", Double(config.bitrateBps) / 1_000_000.0))
                SettingsLine()
                SettingsValue(title: L("Audio"), value: audioDescription, id: "settings.hostAudio")
            }
            SettingsNote(text: L("You change these in EternalMonitor on your PC.", on: connectionManager.sessionKind))
        } else {
            SettingsCard { SettingsValue(title: L("PC", on: nil), value: L("Not connected")) }
        }
    }

    private var audioDescription: String {
        if connectionManager.sessionDrawingMode { return L("Muted for drawing") }
        if !settings.playPCaudio { return L("Muted") }
        if connectionManager.audioStats.error != nil { return L("Audio unavailable. Reconnect to retry.") }
        guard connectionManager.audioStats.playing else { return L("Unavailable") }
        return "Opus 128 kbps, buffer \(connectionManager.audioStats.targetMs) ms"
    }
}

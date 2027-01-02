import SwiftUI

@main
struct EternalMonitorApp: App {
    @StateObject private var connectionManager = ConnectionManager()
    @StateObject private var settings = AppSettings()
    @Environment(\.scenePhase) private var scenePhase

    init() {
        #if DEBUG
        // A fresh install clears preferences but keeps Keychain entries.
        // A UI test can separately clear its own simulator pairings.
        let environment = ProcessInfo.processInfo.environment
        if environment["EM_FRESH_INSTALL"] == "1", let id = Bundle.main.bundleIdentifier {
            UserDefaults.standard.removePersistentDomain(forName: id)
        }
        #if targetEnvironment(simulator)
        if environment["EM_NO_PAIRINGS"] == "1" { try? KeychainPairingStorage.resetUITestPairings() }
        #endif
        #endif
        // Before diagnostics and crash reporting write this launch's records.
        LaunchMark.isOver = FirstRun.hasOpenedBefore(FirstRun.saved)
        // A backup of an iPad or a Duo can be put on another iPhone.
        if !DeviceNoun.takesPencil {
            for key in ["tablet.tool", "drawingMode"] { UserDefaults.standard.removeObject(forKey: key) }
        }
        SupportDiagnostics.shared.recordDeviceSnapshot()
        SupportDiagnostics.shared.record("info", "update",
            RemoteConfig.summary(RemoteConfig.launch, rollout: UpdateChecker.shared.available?.rollout))
        CrashReporting.shared.start()
    }

    /// Not while a unit test or a preview has the app.
    private var returnsAtLaunch: Bool {
        #if DEBUG
        return UIPreview.mode.isEmpty && ProcessInfo.processInfo.environment["XCTestBundlePath"] == nil
        #else
        return true
        #endif
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environmentObject(connectionManager)
                .environmentObject(settings)
                .preferredColorScheme(.dark)
                .onAppear {
                    // Whatever came first took the launch screen's place.
                    LaunchMark.isOver = true
                    connectionManager.settings = settings
                    if E2E.autoconnectTarget == nil {
                        WhatsNew.shared.start(isNew: FirstRun.isFreshInstall(saved: FirstRun.saved, hasPairings: PairingStore.shared.hasPairings))
                    }
                    // First what is new, then the picture.
                    connectionManager.waitsForWhatsNew = WhatsNew.shared.page != nil
                    connectionManager.refreshUSBAvailability()
                    UpdateChecker.shared.checkIfDue()
                    // Automated end-to-end harness: EM_AUTOCONNECT=host:port
                    // connects immediately, bypassing the connect screen.
                    if let target = E2E.autoconnectTarget {
                        connectionManager.connect(host: target.host, port: target.port, token: target.token,
                                                  scan: target.scan, found: target.found)
                    } else if returnsAtLaunch, !connectionManager.waitsForWhatsNew {
                        connectionManager.returnToLastPC()
                    }
                    #if DEBUG
                    UIPreview.apply(to: connectionManager)
                    #endif
                }
                .onChange(of: settings.allowUSB) { _, _ in
                    connectionManager.refreshUSBAvailability()
                }
                .onReceive(NotificationCenter.default.publisher(for: NSLocale.currentLocaleDidChangeNotification)) { _ in
                    LanguageStore.shared.refreshSystemLanguage()
                }
                .onChange(of: settings.autoReconnect) { _, _ in
                    connectionManager.automaticReconnectChanged()
                }
                .onChange(of: settings.playPCaudio) { _, enabled in
                    connectionManager.refreshAudioPreference(enabled)
                }
                .onReceive(NotificationCenter.default.publisher(for: UIApplication.didReceiveMemoryWarningNotification)) { _ in
                    let footprint = MemoryFootprint.megabytes().map(String.init) ?? "unknown"
                    let video = connectionManager.videoSize
                    SupportDiagnostics.shared.record("warning", "device", "Memory warning footprint_mb=\(footprint) video=\(Int(video.width))x\(Int(video.height)) state=\(connectionManager.state)")
                }
                .onReceive(NotificationCenter.default.publisher(for: ProcessInfo.thermalStateDidChangeNotification)) { _ in
                    SupportDiagnostics.shared.record("warning", "device", "Thermal state changed to \(ProcessInfo.processInfo.thermalState.rawValue)")
                }
                .onReceive(NotificationCenter.default.publisher(for: UIApplication.willTerminateNotification)) { _ in
                    CrashReporting.shared.marker.clear()
                }
                .onChange(of: connectionManager.state) { _, state in
                    CrashReporting.shared.marker.update(state)
                }
                .onReceive(NotificationCenter.default.publisher(for: UIApplication.willResignActiveNotification)) { _ in
                    DiagnosticsUpload.shared.flushSoon()
                    connectionManager.prepareForBackground()
                }
        }
        .onChange(of: scenePhase) { _, phase in
            SupportDiagnostics.shared.record("info", "lifecycle", "scene=\(phase)")
            E2E.emit("E2E_SCENE phase=\(phase) uptime=\(ProcessInfo.processInfo.systemUptime)")
            // A backgrounded app cannot keep receiving UDP; tell the host
            // goodbye so it stops streaming (and can tear the virtual display
            // down) instead of timing out on liveness. Coming back to the
            // foreground resumes the interrupted session (opt-out toggle).
            if phase == .background {
                connectionManager.camera.leftTheScreen()
                CrashReporting.shared.marker.clear()
                connectionManager.handleAppBackgrounded()
            } else if phase == .active {
                LanguageStore.shared.refreshSystemLanguage()
                CrashReporting.shared.marker.activated(connectionManager.state)
                connectionManager.handleAppForegrounded()
                UpdateChecker.shared.checkIfDue()
            }
        }
    }
}

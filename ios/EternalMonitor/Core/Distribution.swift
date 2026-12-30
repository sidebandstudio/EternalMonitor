import Foundation

/// Where this build reaches people, fixed when it is archived
/// (`scripts/testflight-local.sh --app-store`). App Review runs a store build
/// in the same sandbox as TestFlight, so the receipt can't tell them apart,
/// and Apple turns away store builds that mention TestFlight or a beta.
enum Distribution: Equatable {
    case testFlight
    case appStore
    case developer

    static var isDeveloper: Bool { current == .developer }

    static var buildLabel: String {
        let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "unknown"
        guard isDeveloper else { return build }
        let revision = Bundle.main.object(forInfoDictionaryKey: "EMDevRevision") as? String ?? "local"
        return "\(build) · DEV · \(revision)"
    }

    static let current = Distribution(
        infoValue: Bundle.main.object(forInfoDictionaryKey: "EMDistribution") as? String,
        environment: ProcessInfo.processInfo.environment
    )

    /// EternalMonitor's page in the App Store.
    static let appStoreURL = URL(string: "https://apps.apple.com/app/id6774838098")!

    /// Ordinary debug builds can simulate either published channel for UI tests.
    /// The separate developer project always keeps its own identity.
    init(infoValue: String?, environment: [String: String] = [:]) {
        if infoValue == "Developer" {
            self = .developer
            return
        }
        var value = infoValue
        #if DEBUG
        if let override = environment["EM_DISTRIBUTION"] { value = override }
        #endif
        self = value == "AppStore" ? .appStore : .testFlight
    }
}

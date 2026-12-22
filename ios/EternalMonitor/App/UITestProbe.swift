#if DEBUG
import SwiftUI

/// For UI tests launched with `-uiTestProbe YES`: what a starved test
/// runner can miss while it lasts, as a lost signal that has already come
/// back. ContentView shows it on an invisible element, `debug.probe`, which
/// stays through a reconnect.
final class UITestProbe: ObservableObject {
    static let shared = UITestProbe()

    @Published private(set) var signalLosses = 0
    @Published private(set) var tabletPresses = 0

    func tabletPressed() { tabletPresses += 1 }
    /// How often the handle left because something was held.
    @Published private(set) var handleLeft = 0

    func handleIsAway() { handleLeft += 1 }

    func signalLost() { signalLosses += 1 }

    struct Element: View {
        @ObservedObject private var probe = UITestProbe.shared

        var body: some View {
            if UserDefaults.standard.bool(forKey: "uiTestProbe") {
                Color.clear
                    .frame(width: 1, height: 1)
                    .accessibilityElement()
                    .accessibilityIdentifier("debug.probe")
                    .accessibilityValue("signalLosses=\(probe.signalLosses) tabletPresses=\(probe.tabletPresses) handleLeft=\(probe.handleLeft)")
                    .allowsHitTesting(false)
            }
        }
    }
}
#endif

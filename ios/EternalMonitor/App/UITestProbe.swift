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
    @Published private(set) var inputs = 0

    func tabletPressed() { tabletPresses += 1 }

    /// Record at the end of a scripted stroke, even if XCTest only sees
    /// the screen after the next one.
    @Published private(set) var pencilCheckpoints: [Int] = []
    func pencilCheckpoint() { pencilCheckpoints.append(tabletPresses) }

    /// Something was typed or touched for the PC.
    func sentInput() {
        // A view update can synchronously end a hovering or held Pencil.
        // The input itself goes out at once. Publish the debug count later.
        DispatchQueue.main.async { self.inputs += 1 }
    }

    /// What the Pencil's quick menu did.
    @Published private(set) var ranFromMenu: [String] = []
    func ran(_ action: String) { ranFromMenu.append(action) }

    func signalLost() { signalLosses += 1 }

    /// How often a stream started, and how often a lost one was given up.
    @Published private(set) var connects = 0
    @Published private(set) var reconnects = 0

    func connected() { connects += 1 }
    func reconnecting() { reconnects += 1 }

    struct Element: View {
        @ObservedObject private var probe = UITestProbe.shared

        var body: some View {
            if UserDefaults.standard.bool(forKey: "uiTestProbe") {
                Color.clear
                    .frame(width: 1, height: 1)
                    .accessibilityElement()
                    .accessibilityIdentifier("debug.probe")
                    .accessibilityValue("signalLosses=\(probe.signalLosses) connects=\(probe.connects) reconnects=\(probe.reconnects) tabletPresses=\(probe.tabletPresses) inputs=\(probe.inputs) checkpoints=\(probe.pencilCheckpoints.map(String.init).joined(separator: ",")) menu=\(probe.ranFromMenu.joined(separator: ","))")
                    .allowsHitTesting(false)
            }
        }
    }
}
#endif

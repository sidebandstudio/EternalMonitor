import SwiftUI

struct ContentView: View {
    @EnvironmentObject var connectionManager: ConnectionManager
    @StateObject private var controls = StreamControlsModel()
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var whatsNew = WhatsNew.shared
    /// Whether this device shows only buttons. Nil until someone chose.
    @AppStorage(ConnectionManager.onlyDeckKey) private var onlyDeck: Bool?

    /// Also between two sessions, while the PC changes its mode.
    private var showsControls: Bool {
        !connectionManager.showsOnlyDeck && !connectionManager.missesDeck
            && (connectionManager.state == .connected || connectionManager.modeOnItsWay != nil)
    }

    private var pc: String { connectionManager.sessionComputer?.fullInText ?? L("Your PC") }

    private var isPhone: Bool {
        #if DEBUG
        if UIPreview.mode == "role" { return true }
        #endif
        return UIDevice.current.userInterfaceIdiom == .phone
    }

    /// A phone is asked once what it is to be.
    private var asksForRole: Bool {
        onlyDeck == nil && !connectionManager.sessionWantsOnlyDeck && isPhone
            && connectionManager.state == .connected && connectionManager.sessionHasDeck
    }

    var body: some View {
        Group {
            // It stays while the connection comes back.
            if connectionManager.showsOnlyDeck {
                DeckScreen(model: connectionManager.deck)
            } else { switch connectionManager.state {
            case .disconnected, .connecting:
                if connectionManager.modeOnItsWay != nil {
                    // The picture is on its way. The page for connecting
                    // would show through the words about that.
                    Theme.canvas
                        .ignoresSafeArea()
                        .statusBarHidden()
                        .edgeTouchesFirst()
                } else {
                    ConnectView(help: $controls.help, feedback: $controls.feedback)
                }
            case .connected:
                if connectionManager.missesDeck {
                    DeckMissing(pc: pc, showScreen: { connectionManager.beOnlyDeck(false) }, disconnect: connectionManager.cancel)
                } else if connectionManager.sessionTabletMode {
                    TabletView()
                } else {
                    DisplayView()
                }
            } }
        }
        // The panel and a change of mode are all there is to hear.
        .accessibilityHidden(showsControls && (controls.isOpen || connectionManager.modeOnItsWay != nil))
        .overlay { if showsControls { StreamControls(asksForRole: asksForRole) } }
        .overlay {
            if asksForRole {
                RoleChoice(pc: pc, mac: connectionManager.sessionHostIsMac) { only in
                    if only { connectionManager.beOnlyDeck(true) } else { onlyDeck = false }
                }
                .transition(.opacity)
            }
        }
        .animation(Motion.fade, value: asksForRole)
        // It is modal. Hiding the page behind it as well can leave that page's
        // buttons without their place afterwards.
        .overlay {
            if let since = whatsNew.page {
                WhatsNewView(since: since, afterUpdate: true) {
                    whatsNew.leave()
                    connectionManager.goOnAfterWhatsNew()
                }
                .transition(.opacity)
            }
        }
        .animation(Motion.fade, value: whatsNew.page == nil)
        // Never over the PC's picture. It stays in Settings.
        .onChange(of: connectionManager.state) { _, state in
            guard state == .connected else { return }
            whatsNew.leave()
            connectionManager.waitsForWhatsNew = false
        }
        .onChange(of: language.current) { _, language in connectionManager.deck.changeLanguage(language) }
        .modifier(CameraLayer(model: connectionManager.camera, overPicture: connectionManager.state == .connected))
        .environmentObject(controls)
        .onChange(of: showsControls) { _, shown in if !shown { controls.reset() } }
        .environment(\.openHelp) { controls.help = HelpRequest(problem: nil, context: connectionManager.feedbackContext) }
        .environment(\.openFeedback) {
            let request = await FeedbackRequest.make(.general, context: connectionManager.feedbackContext)
            if controls.feedback == nil { controls.feedback = request }
        }
        .sheet(item: $controls.help) { HelpSheet(request: $0).appLanguage() }
        .feedbackSheet($controls.feedback)
        .overlay(alignment: .top) { CableNotice(shown: connectionManager.nowUsingCable) }
        .appLanguage()
        #if DEBUG
        .overlay(alignment: .topLeading) { UITestProbe.Element() }
        #endif
    }
}

/// The cable took over from Wi-Fi. Says so for a moment and takes no taps.
private struct CableNotice: View {
    let shown: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        ZStack {
            if shown {
                Label(L("Now using the cable"), systemImage: "cable.connector")
                    .font(.app(17, .medium, relativeTo: .body))
                    .foregroundStyle(Theme.text)
                    .padding(.horizontal, 20)
                    .frame(minHeight: 50)
                    .background(Capsule().fill(Theme.surfaceRaised))
                    .overlay(Capsule().strokeBorder(Theme.borderStrong, lineWidth: 1))
                    // Below the handle, and below the stream's numbers, which reach the middle in very large text.
                    .padding(.top, textSize.isAccessibilitySize ? 100 : 60)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(y: -8)))
                    .onAppear { AccessibilityNotification.Announcement(L("Now using the cable")).post() }
                    .accessibilityIdentifier("cable.notice")
            }
        }
        .animation(Motion.screen, value: shown)
        .allowsHitTesting(false)
    }
}

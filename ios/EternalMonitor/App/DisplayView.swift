import SwiftUI

struct DisplayView: View {
    @EnvironmentObject var connectionManager: ConnectionManager
    @EnvironmentObject var controls: StreamControlsModel
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var computers = ComputerNames.shared
    // The picture fades in once the view is on screen.
    @State private var appeared = false
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            // Full-bleed video, left to right in every language.
            ZStack {
                MetalView()
                    .ignoresSafeArea()
                    .opacity(appeared ? 1 : 0)

                #if DEBUG
                if UIPreview.showsBackdrop { UIPreview.Backdrop() }
                #endif

                if connectionManager.sessionHasControl {
                    // Every touch belongs to the PC, except three fingers at
                    // once: they open the panel, as its handle does. As a
                    // touchscreen's, three fingers belong to Windows too.
                    TouchRelayView(keyboardVisible: $controls.keyboard,
                                   active: !controls.takesInput && !connectionManager.signalLost
                                       && connectionManager.modeOnItsWay == nil,
                                   onToggleControls: { controls.open() }, onTouching: { controls.touching($0) })
                        .ignoresSafeArea()
                }
            }
            .streamSurfaceDirection()

            if connectionManager.picturePaused && (scenePhase != .active || connectionManager.pcLocked) {
                Color.black.ignoresSafeArea()
            }
            if connectionManager.showsPictureWait && !connectionManager.waitingForCapture {
                PictureWait(stop: connectionManager.cancel)
                    .frame(maxHeight: .infinity, alignment: .top)
                    .padding(.top, 12)
            } else if connectionManager.signalLost && !connectionManager.waitingForCapture {
                Color(hex: 0x0A0A0B).opacity(0.66).ignoresSafeArea().allowsHitTesting(false).transition(.opacity)
                ReconnectingCard(pc: connectionManager.attemptComputer, useAnother: connectionManager.cancel)
                    .transition(.opacity.combined(with: .scale(scale: 0.96)))
            } else if connectionManager.pcLocked {
                capturePill(pcLockedText, symbol: "lock.fill", id: "display.pcLocked")
                    .transition(.opacity)
                    .allowsHitTesting(false)
            } else if let notice = connectionManager.linuxScreenNotice {
                let instructions = notice == Heartbeat.noticeLinuxApproval
                    ? L("Approve screen sharing on your Linux computer.")
                    : L("Screen sharing stopped. Check EternalMonitor on your Linux computer.")
                if connectionManager.picturePaused {
                    // The notice frame itself may still be on its way.
                    capturePill(instructions, symbol: "display", id: "display.linuxScreenNotice")
                        .allowsHitTesting(false)
                } else {
                    // The host sends the instructions as video, including to older iPads.
                    Color.clear
                        .allowsHitTesting(false)
                        .accessibilityElement()
                        .accessibilityLabel(instructions)
                        .accessibilityIdentifier("display.linuxScreenNotice")
                }
            } else if connectionManager.macNeedsScreenRecording {
                // The picture itself says this.
                Color.clear
                    .allowsHitTesting(false)
                    .accessibilityElement()
                    .accessibilityLabel(L("Your Mac can't share its screen yet. On your Mac, open EternalMonitor and click Open System Settings."))
                    .accessibilityIdentifier("display.macNeedsScreenRecording")
            } else if connectionManager.pcNoDisplay {
                noDisplayPill
                    .transition(.opacity)
                    .allowsHitTesting(false)
            } else if let card = connectionManager.pcGraphicsCard {
                graphicsCardPill(card)
                    .transition(.opacity)
                    .allowsHitTesting(false)
            } else if connectionManager.pcRestarting {
                pcRestartingPill
                    .transition(.opacity)
                    .allowsHitTesting(false)
            } else if connectionManager.secondScreenNeedsWindows11 {
                needsWindows11Pill
                    .transition(.opacity)
                    .allowsHitTesting(false)
            } else if connectionManager.pictureRestoring {
                restoringPill
                    .transition(.opacity)
                    .allowsHitTesting(false)
            }

            VStack {
                if !connectionManager.picturePaused && connectionManager.sessionDrawingMode && !connectionManager.sessionHasPen
                    && !connectionManager.macNeedsScreenRecording && connectionManager.linuxScreenNotice == nil {
                    Text(connectionManager.sessionKind == .linux
                        ? L("To draw with Apple Pencil, turn on pen input in EternalMonitor on Linux.")
                        : connectionManager.sessionHostIsMac
                        ? L("Apple Pencil can't draw on this Mac yet. Turn on Accessibility for EternalMonitor on the Mac.")
                        : L("Apple Pencil can't draw on this PC. Update EternalMonitor on the PC; Windows 10 needs version 1809 or later."))
                        .font(.app(14, relativeTo: .footnote))
                        .foregroundStyle(Theme.text)
                        .padding(12)
                        .background(Theme.surfaceRaised, in: RoundedRectangle(cornerRadius: 12))
                        .padding(.horizontal, 16)
                        .accessibilityIdentifier("display.penUnavailable")
                }

                Spacer()
            }
            .padding(.top, StreamControls.belowHandle)
        }
        .statusBarHidden(true)
        .edgeTouchesFirst()
        .animation(.easeInOut(duration: 0.25), value: connectionManager.signalLost)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pictureRestoring)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcLocked)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcNoDisplay)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcGraphicsCard)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcRestarting)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.secondScreenNeedsWindows11)
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.35), value: appeared)
        .onAppear { appeared = true }
        // A Mac can stop taking keys during a session.
        .onChange(of: connectionManager.sessionHasKeyboard) { _, available in
            if !available, connectionManager.state == .connected { controls.keyboard = false }
        }
    }

    /// Keeps a long notice off an iPhone's screen edges.
    private static let pillMargin: CGFloat = DeviceNoun.isPhone ? 16 : 0
    /// Round at the ends with one line. With several, a capsule would leave
    /// the words outside.
    private static let pill = RoundedRectangle(cornerRadius: 22, style: .continuous)

    private var pcLockedText: String {
        connectionManager.sessionHostIsMac ? L("Your Mac is locked. Unlock it to continue.")
            : L("Your PC is locked. Unlock it to continue.")
    }

    /// Over the held picture while the PC is locked or shows a permission
    /// prompt, until it captures again.
    private func capturePill(_ text: String, symbol: String, id: String) -> some View {
        HStack(spacing: 10) {
            Image(systemName: symbol)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Theme.text)
                .accessibilityHidden(true)
            Text(text)
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .frame(minHeight: 44)
        .background(glass(Self.pill))
        .padding(.horizontal, Self.pillMargin)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(text)
        .accessibilityIdentifier(id)
    }

    /// Over the held picture while the PC has no display turned on, until
    /// one comes back.
    private var noDisplayPill: some View {
        HStack(spacing: 10) {
            Image(systemName: "display")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Theme.text)
                .accessibilityHidden(true)
            Text(L("Your PC has no active display. Turn on a screen to continue.", on: connectionManager.sessionKind))
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .frame(minHeight: 44)
        .background(glass(Self.pill))
        .padding(.horizontal, Self.pillMargin)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Your PC has no active display. Turn on a screen to continue.", on: connectionManager.sessionKind))
        .accessibilityIdentifier("display.pcNoDisplay")
    }

    /// Over the mirrored picture for a few seconds, when the PC chose Second
    /// screen but its Windows can't run it.
    private var needsWindows11Pill: some View {
        HStack(spacing: 10) {
            Image(systemName: "rectangle.on.rectangle")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Theme.text)
                .accessibilityHidden(true)
            Text(L("Second screen is made for Windows 11 and works on some Windows 10 PCs. Showing your PC's screen instead."))
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 10)
        .frame(minHeight: 44)
        .background(glass(Self.pill))
        .padding(.horizontal, Self.pillMargin)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Second screen is made for Windows 11 and works on some Windows 10 PCs. Showing your PC's screen instead."))
        .accessibilityIdentifier("display.needsWindows11")
    }

    /// Over the held picture while Windows won't let the PC capture from its
    /// graphics card, until it can again.
    private func graphicsCardPill(_ card: PCGraphicsCard) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "display")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Theme.text)
                .accessibilityHidden(true)
            Text(card.short)
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
                .multilineTextAlignment(.center)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .frame(minHeight: 44)
        .background(glass(Self.pill))
        .padding(.horizontal, 24)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(card.short)
        .accessibilityIdentifier("display.pcGraphicsCard")
    }

    /// Over the held picture while the PC restarts its stream, until the
    /// first new frame.
    private var pcRestartingPill: some View {
        HStack(spacing: 10) {
            ProgressView()
                .tint(Theme.text)
                .accessibilityHidden(true)
            Text(L("Your PC is restarting the stream…", on: connectionManager.sessionKind))
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .frame(minHeight: 44)
        .background(glass(Self.pill))
        .padding(.horizontal, Self.pillMargin)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Your PC is restarting the stream…", on: connectionManager.sessionKind))
        .accessibilityIdentifier("display.pcRestarting")
    }

    /// The PC is still connected but a lost frame left the picture waiting
    /// for a fresh one; usually gone in well under a second.
    private var restoringPill: some View {
        HStack(spacing: 10) {
            ProgressView()
                .tint(Theme.text)
            Text(L("Restoring the picture…"))
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .frame(minHeight: 44)
        .background(glass(Self.pill))
        .padding(.horizontal, Self.pillMargin)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Restoring the picture"))
        .accessibilityIdentifier("display.restoringPicture")
    }

}

private func glass<S: InsettableShape>(_ shape: S) -> some View {
    shape
        .fill(.ultraThinMaterial)
        .environment(\.colorScheme, .dark)
        .overlay(shape.strokeBorder(Color.white.opacity(0.1), lineWidth: 1))
        .shadow(color: .black.opacity(0.35), radius: 18, y: 8)
}

/// Leave the last frame visible and mark it as paused immediately.
private struct PictureWait: View {
    let stop: () -> Void
    @State private var takesTouches = false

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "pause.fill").accessibilityHidden(true)
            Text(L("Reconnecting to your computer"))
                .font(.app(16, .semibold, relativeTo: .callout))
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("display.reconnecting")
            Button(L("Stop"), action: stop)
                .font(.app(16, .semibold, relativeTo: .callout))
                .foregroundStyle(Theme.accent)
                .frame(minWidth: 44, minHeight: 44)
                .fixedSize()
                .keyboardShortcut(.cancelAction)
                .accessibilityIdentifier("display.stop")
                .allowsHitTesting(takesTouches)
        }
        .foregroundStyle(Theme.text)
        .padding(.horizontal, 18)
        .padding(.vertical, 6)
        .background(glass(RoundedRectangle(cornerRadius: 22, style: .continuous)))
        .padding(.horizontal, 16)
        .task {
            // A stroke already on its way to the PC must not tap Stop.
            try? await Task.sleep(for: .milliseconds(500))
            takesTouches = !Task.isCancelled
        }
    }
}

/// Over the held picture while the PC doesn't answer.
private struct ReconnectingCard: View {
    let pc: Computer?
    let useAnother: () -> Void
    /// The card can come up in the middle of drawing. For this long, touches
    /// go past it, so no stroke meant for the picture ends the session.
    private static let ignoresTouches = Duration.seconds(0.5)
    @State private var takesTouches = false
    @Environment(\.dynamicTypeSize) private var textSize
    @Environment(\.verticalSizeClass) private var height

    var body: some View {
        VStack(spacing: 12) {
            // An iPhone on its side has no room for it.
            if height != .compact { PCPicture(kind: pc?.kind, width: 130) }
            VStack(spacing: 6) {
                Text(pc.map { L("Reconnecting to \($0.inText)") } ?? L("Reconnecting to your computer"))
                    .font(.app(21, .semibold, relativeTo: .headline))
                    .foregroundStyle(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("display.reconnecting")
                KindLine(pc: pc)
                Text(L("The picture comes back as soon as it answers."))
                    .font(.app(15.5, relativeTo: .callout))
                    .foregroundStyle(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 4)
            }
            .multilineTextAlignment(.center)
            ProgressView().tint(Theme.accent).padding(.top, 4).accessibilityHidden(true)
            Button(L("Use another computer"), action: useAnother)
                .buttonStyle(ConnectButtonStyle(kind: .quiet))
                .accessibilityIdentifier("display.useAnother")
        }
        .padding(.horizontal, 36)
        .padding(.top, 24)
        .padding(.bottom, 12)
        .frame(maxWidth: textSize.isAccessibilitySize ? 640 : 440)
        .background(glass(RoundedRectangle(cornerRadius: 22, style: .continuous)))
        .padding(.horizontal, 16)
        // Its button stays on an iPhone's screen.
        .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility1 : .accessibility5))
        .allowsHitTesting(takesTouches)
        .task {
            #if DEBUG
            if UIPreview.cardStaysUntouchable { return }
            #endif
            try? await Task.sleep(for: Self.ignoresTouches)
            takesTouches = !Task.isCancelled
        }
    }
}

extension View {
    /// Touches at the bottom edge, where the PC has its taskbar, come before
    /// iPadOS's own swipe from there. Otherwise iPadOS holds them back, and a
    /// tap can lift late. Going to the Home Screen then takes a second swipe.
    /// The bar at the bottom stays for this: with it hidden, the first swipe
    /// goes Home and cuts off a stroke that began there. SwiftUI asks for the
    /// sides by itself, but only as long as nobody names an edge.
    func edgeTouchesFirst() -> some View { defersSystemGestures(on: [.horizontal, .bottom]) }
}

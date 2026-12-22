import SwiftUI

struct DisplayView: View {
    @EnvironmentObject var connectionManager: ConnectionManager
    @EnvironmentObject var settings: AppSettings
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.horizontalSizeClass) private var sizeClass

    @State private var showHUD = true
    @State private var hudDismissTask: Task<Void, Never>?
    @State private var showQualityPopover = false
    @State private var showSettings = false
    @State private var showKeyboard = false
    // The picture fades in once the view is on screen.
    @State private var appeared = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOverEnabled

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            // Full-bleed video, left to right in every language.
            ZStack {
                if connectionManager.sessionWantsInput {
                    // Input relay active: every 1-2 finger gesture belongs to the
                    // PC; a three-finger tap (via the relay layer) drives the HUD.
                    MetalView()
                        .ignoresSafeArea()
                        .opacity(appeared ? 1 : 0)
                    if connectionManager.sessionHasControl {
                        TouchRelayView(keyboardVisible: $showKeyboard, active: !showSettings && !connectionManager.signalLost, onToggleHUD: { toggleHUD() })
                            .ignoresSafeArea()
                    } else {
                        // A Mac that can't be controlled now: a tap shows
                        // the HUD, as it does without control.
                        Color.clear
                            .contentShape(Rectangle())
                            .ignoresSafeArea()
                            .onTapGesture { toggleHUD() }
                    }
                } else {
                    // One gesture, one meaning: tap toggles the HUD.
                    MetalView()
                        .ignoresSafeArea()
                        .opacity(appeared ? 1 : 0)
                        .onTapGesture { toggleHUD() }
                }

                #if DEBUG
                if UIPreview.showsBackdrop {
                    UIPreview.Backdrop()
                        .onTapGesture { toggleHUD() }
                }
                #endif
            }
            .streamSurfaceDirection()

            if connectionManager.signalLost {
                reconnectingCard
                    .transition(.opacity.combined(with: .scale(scale: 0.96)))
                    .allowsHitTesting(false)
            } else if connectionManager.pcLocked {
                pcLockedPill
                    .transition(.opacity)
                    .allowsHitTesting(false)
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
                HStack {
                    Spacer()
                    if connectionManager.sessionDrawingMode {
                        Button { toggleHUD() } label: {
                            Image(systemName: "slider.horizontal.3")
                                .frame(width: 44, height: 44)
                                .foregroundStyle(Theme.text)
                                .background(glass(Circle()))
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(L("Show or hide drawing controls"))
                        .accessibilityIdentifier("display.drawingControls")
                    }
                    // A hiding HUD slides out for a moment. Touches and
                    // VoiceOver go to the stream as soon as it starts.
                    Group {
                        if showHUD && settings.showHUD {
                            hudOverlay
                                .transition(.opacity.combined(with: .move(edge: .top)))
                        }
                    }
                    .allowsHitTesting(showHUD)
                    .accessibilityHidden(!showHUD)
                }
                .padding(.top, 12)
                .padding(.trailing, 16)

                if connectionManager.sessionDrawingMode && !connectionManager.sessionHasPen
                    && !connectionManager.macNeedsScreenRecording {
                    Text(connectionManager.sessionHostIsMac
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

                Group {
                    if showHUD {
                        bottomBar
                            .padding(.horizontal, 16)
                            .padding(.bottom, 12)
                            .transition(.opacity.combined(with: .move(edge: .bottom)))
                    }
                }
                .allowsHitTesting(showHUD)
                .accessibilityHidden(!showHUD)
            }
        }
        .statusBarHidden(true)
        .persistentSystemOverlays(.hidden)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.signalLost)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pictureRestoring)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcLocked)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcNoDisplay)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcGraphicsCard)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.pcRestarting)
        .animation(.easeInOut(duration: 0.25), value: connectionManager.secondScreenNeedsWindows11)
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.35), value: appeared)
        .onAppear {
            appeared = true
            scheduleHUDDismiss()
            #if DEBUG
            if UIPreview.opensQuality { showQualityPopover = true }
            #endif
        }
        .onDisappear { hudDismissTask?.cancel() }
        .onChange(of: showQualityPopover) { _, presented in
            if presented { hudDismissTask?.cancel() }
            else { scheduleHUDDismiss() }
        }
        .onChange(of: settings.keepScreenAwake) { _, keepAwake in
            // Apply mid-session — the whole point of flipping it is the
            // screen dimming (or not) right now.
            UIApplication.shared.isIdleTimerDisabled = keepAwake
        }
        .sheet(isPresented: $showSettings) { SettingsView().appLanguage() }
        .onChange(of: showKeyboard) { _, presented in
            if presented { hudDismissTask?.cancel(); showHUD = true }
            else { scheduleHUDDismiss() }
        }
        .onChange(of: connectionManager.sessionHasKeyboard) { _, available in
            if !available { showKeyboard = false }
        }
        .onChange(of: showSettings) { _, presented in
            if presented { showKeyboard = false; hudDismissTask?.cancel() }
            else { scheduleHUDDismiss() }
        }
        .onChange(of: voiceOverEnabled) { _, _ in scheduleHUDDismiss() }
        #if DEBUG
        // The controls leave accessibility as the HUD starts to hide, before
        // its slide ends.
        .onChange(of: showHUD) { _, shown in if !shown { UITestProbe.shared.keyboardButtonDisappeared() } }
        #endif
        .onChange(of: connectionManager.signalLost) { _, lost in
            if lost { hudDismissTask?.cancel(); showHUD = true }
            else { scheduleHUDDismiss() }
        }
        // A cable taking over (or coming out) and a quick reconnect can
        // reuse this view, so show the pill again with the new link.
        .onChange(of: connectionManager.transportMode) { _, _ in scheduleHUDDismiss() }
        .onChange(of: connectionManager.state) { _, state in
            if state == .connected { scheduleHUDDismiss() }
        }
    }

    private var transportName: String {
        connectionManager.transportMode == "WiFi" ? "Wi-Fi" : connectionManager.transportMode
    }

    private var audioPlaying: Bool {
        connectionManager.audioStats.playing && settings.playPCaudio
    }

    // MARK: - Stats pill

    private var hudOverlay: some View {
        Button { showQualityPopover.toggle() } label: {
            HStack(spacing: 12) {
                stat("\(Int(connectionManager.fps))", unit: "fps")
                separator
                stat(connectionManager.stats.e2eMs.map { String(format: "%.0f", $0) } ?? "–", unit: "ms")
                separator
                Text(transportName)
                    .font(.app(13, .medium, relativeTo: .footnote))
                    .foregroundStyle(Theme.text)
                if connectionManager.sessionHasAudio {
                    Image(systemName: audioPlaying ? "speaker.wave.2.fill" : "speaker.slash.fill")
                        .font(.system(size: 12))
                        .foregroundStyle(audioPlaying ? Theme.text : Theme.textFaint)
                }
                qualityBars
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 38)
            .background(glass(Capsule()))
        }
        .buttonStyle(.plain)
        .popover(isPresented: $showQualityPopover) {
            qualityPopover
                .padding(18)
                .frame(minWidth: 300)
                .background(Theme.surface)
                .presentationCompactAdaptation(.popover)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(hudAccessibilitySummary)
        .accessibilityAddTraits(.isButton)
        .accessibilityHint("Show connection quality details")
        .accessibilityIdentifier("display.hud")
    }

    private var hudAccessibilitySummary: String {
        let latency = connectionManager.stats.e2eMs.map { String(format: "%.0f milliseconds", $0) }
            ?? "unknown latency"
        return "Stream statistics: \(Int(connectionManager.fps)) frames per second, "
            + "\(latency), \(connectionManager.transportMode), \(connectionManager.stats.bars) of 4 signal bars, "
            + (audioPlaying ? "PC audio playing" : "PC audio muted or unavailable")
    }

    private var qualityBars: some View {
        let bars = connectionManager.stats.bars
        let color = Theme.quality(bars: bars)
        return HStack(alignment: .bottom, spacing: 2) {
            ForEach(0..<4, id: \.self) { idx in
                RoundedRectangle(cornerRadius: 1)
                    .fill(idx < bars ? color : Color.white.opacity(0.18))
                    .frame(width: 3, height: CGFloat(5 + idx * 3))
            }
        }
        .frame(height: 14)
        .animation(Motion.fade, value: bars)
        // Bars rise left to right, and a number keeps its unit after it,
        // in every language.
        .environment(\.layoutDirection, .leftToRight)
    }

    private var qualityPopover: some View {
        let q = connectionManager.stats
        return VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Connection quality")
                    .font(.app(17, .semibold, relativeTo: .headline))
                    .foregroundStyle(Theme.text)
                Text("\(transportName) · measured on this iPad")
                    .font(.app(13, relativeTo: .footnote))
                    .foregroundStyle(Theme.textMuted)
            }
            Grid(alignment: .leading, horizontalSpacing: 28, verticalSpacing: 14) {
                GridRow {
                    metric("Loss", String(format: "%.1f", q.lossPercent), "%", color: q.lossPercent < 3 ? Theme.text : Theme.warning)
                    metric("Round trip", q.rttMs.map { String(format: "%.0f", $0) } ?? "–", "ms")
                    metric("Dropped", "\(q.framesDropped)", "")
                }
                GridRow {
                    metric("Repaired", "\(q.fragsRepaired)", "")
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Repaired fragments")
                        .accessibilityValue("\(q.fragsRepaired)")
                        .accessibilityIdentifier("quality.repaired")
                    metric("Jitter", String(format: "%.1f", q.jitterMs), "ms")
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Jitter")
                        .accessibilityValue(String(format: "%.1f milliseconds", q.jitterMs))
                        .accessibilityIdentifier("quality.jitter")
                    metric("Latency", q.e2eMs.map { String(format: "%.0f", $0) } ?? "–", "ms")
                }
            }
        }
    }

    private func metric(_ label: String, _ value: String, _ unit: String, color: Color = Theme.text) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label)
                .font(.app(12, relativeTo: .caption))
                .foregroundStyle(Theme.textMuted)
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(value)
                    .font(.appMono(20, medium: true, relativeTo: .title3))
                    .foregroundStyle(color)
                if !unit.isEmpty {
                    Text(unit)
                        .font(.app(12, relativeTo: .caption))
                        .foregroundStyle(Theme.textMuted)
                }
            }
            .environment(\.layoutDirection, .leftToRight)
        }
    }

    private func stat(_ value: String, unit: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 3) {
            Text(value)
                .font(.appMono(14, medium: true, relativeTo: .footnote))
                .foregroundStyle(Theme.text)
                .monospacedDigit()
                // Digits roll to the new value instead of snapping.
                .contentTransition(.numericText())
                .animation(Motion.fade, value: value)
            Text(unit)
                .font(.app(11, relativeTo: .caption2))
                .foregroundStyle(Theme.textMuted)
        }
        // A one-digit value leaves the pill too narrow for "fps" otherwise.
        .fixedSize()
        .environment(\.layoutDirection, .leftToRight)
    }

    private var separator: some View {
        Rectangle()
            .fill(Color.white.opacity(0.16))
            .frame(width: 1, height: 14)
    }

    // MARK: - Controls

    private var bottomBar: some View {
        HStack(spacing: 8) {
            HStack(spacing: 10) {
                StatusDot(color: connectionManager.signalLost ? Theme.warning : Theme.accent, size: 8, pulses: !connectionManager.signalLost)
                Text(connectionManager.signalLost ? L("Reconnecting") : L("Live"))
                    .font(.app(14, .semibold, relativeTo: .subheadline))
                    .foregroundStyle(Theme.text)
                if sizeClass != .compact {
                    Text(transportName)
                        .font(.app(14, relativeTo: .subheadline))
                        .foregroundStyle(Theme.textMuted)
                }
            }
            .padding(.leading, 14)
            .padding(.trailing, 6)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(
                connectionManager.signalLost ? L("Signal lost, reconnecting") : L("On air")
            )
            .accessibilityIdentifier("display.signal")

            Spacer(minLength: 12)

            if connectionManager.sessionHasKeyboard {
                Button { showKeyboard.toggle() } label: {
                    toolbarLabel(showKeyboard ? L("Hide keyboard") : L("Keyboard"), "keyboard")
                }
                .buttonStyle(PillButtonStyle(
                    foreground: showKeyboard ? Theme.onAccent : Theme.text,
                    fill: showKeyboard ? Theme.accent : Color.white.opacity(0.08)
                ))
                .animation(Motion.fade, value: showKeyboard)
                .accessibilityIdentifier("display.keyboard")
                #if DEBUG
                .onAppear {
                    if showHUD && connectionManager.state == .connected { UITestProbe.shared.keyboardButtonAppeared() }
                }
                .onDisappear { UITestProbe.shared.keyboardButtonDisappeared() }
                #endif
            }

            Button {
                settings.pictureFit = settings.pictureFit == .fit ? .fill : .fit
            } label: {
                Image(systemName: settings.pictureFit == .fit
                    ? "arrow.up.left.and.arrow.down.right" : "arrow.down.right.and.arrow.up.left")
                    .font(.system(size: 15, weight: .medium))
                    .frame(width: 40, height: 40)
            }
            .buttonStyle(PillButtonStyle())
            .accessibilityLabel(settings.pictureFit == .fit ? L("Fill the screen") : L("Show the whole picture"))
            .accessibilityIdentifier("display.pictureFit")

            Button { showSettings = true } label: {
                Image(systemName: "gearshape")
                    .font(.system(size: 15, weight: .medium))
                    .frame(width: 40, height: 40)
            }
            .buttonStyle(PillButtonStyle())
            .accessibilityLabel(L("Stream settings"))
            .accessibilityIdentifier("display.settings")

            Button {
                connectionManager.cancel()
            } label: {
                toolbarLabel(L("Disconnect"), "xmark")
            }
            .buttonStyle(PillButtonStyle(foreground: Theme.danger, fill: Theme.danger.opacity(0.14)))
            .accessibilityLabel(L("Disconnect"))
            .accessibilityIdentifier("display.disconnect")
        }
        .padding(6)
        .frame(maxWidth: 620)
        .background(glass(RoundedRectangle(cornerRadius: 26, style: .continuous)))
    }

    /// Icon and title, or just the icon when the app is narrow (Split View,
    /// Stage Manager). The accessibility label is the title either way.
    @ViewBuilder
    private func toolbarLabel(_ title: String, _ symbol: String) -> some View {
        if sizeClass == .compact {
            Label(title, systemImage: symbol).labelStyle(.iconOnly)
        } else {
            Label(title, systemImage: symbol)
        }
    }

    private var reconnectingCard: some View {
        VStack(spacing: 12) {
            PulseRings(color: Theme.warning, size: 56)
            Text("Reconnecting to your PC")
                .font(.app(18, .semibold, relativeTo: .headline))
                .foregroundStyle(Theme.text)
            Text("The picture comes back as soon as the PC answers. If the PC went to sleep, wake it.")
                .font(.app(14, relativeTo: .callout))
                .foregroundStyle(Theme.textMuted)
                .multilineTextAlignment(.center)
        }
        .padding(.horizontal, 28)
        .padding(.vertical, 24)
        .frame(maxWidth: 360)
        .background(glass(RoundedRectangle(cornerRadius: 22, style: .continuous)))
    }

    private var pcLockedText: String {
        connectionManager.sessionHostIsMac ? L("Your Mac is locked. Unlock it to continue.")
            : L("Your PC is locked. Unlock it to continue.")
    }

    /// Over the held picture while the PC is locked or shows a permission
    /// prompt, until it captures again.
    private var pcLockedPill: some View {
        HStack(spacing: 10) {
            Image(systemName: "lock.fill")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Theme.text)
                .accessibilityHidden(true)
            Text(pcLockedText)
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .frame(minHeight: 44)
        .background(glass(Capsule()))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(pcLockedText)
        .accessibilityIdentifier("display.pcLocked")
    }

    /// Over the held picture while the PC has no display turned on, until
    /// one comes back.
    private var noDisplayPill: some View {
        HStack(spacing: 10) {
            Image(systemName: "display")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Theme.text)
                .accessibilityHidden(true)
            Text(L("Your PC has no active display. Turn on a screen to continue."))
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .frame(minHeight: 44)
        .background(glass(Capsule()))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Your PC has no active display. Turn on a screen to continue."))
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
            Text(L("Second screen needs Windows 11. Showing your PC's screen instead."))
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .frame(minHeight: 44)
        .background(glass(Capsule()))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Second screen needs Windows 11. Showing your PC's screen instead."))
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
        .background(glass(Capsule()))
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
            Text(L("Your PC is restarting the stream…"))
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .frame(minHeight: 44)
        .background(glass(Capsule()))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Your PC is restarting the stream…"))
        .accessibilityIdentifier("display.pcRestarting")
    }

    /// The PC is still connected but a lost frame left the picture waiting
    /// for a fresh one; usually gone in well under a second.
    private var restoringPill: some View {
        HStack(spacing: 10) {
            ProgressView()
                .tint(Theme.text)
            Text("Restoring the picture…")
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
        }
        .padding(.horizontal, 18)
        .frame(minHeight: 44)
        .background(glass(Capsule()))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Restoring the picture")
        .accessibilityIdentifier("display.restoringPicture")
    }

    private func glass<S: InsettableShape>(_ shape: S) -> some View {
        shape
            .fill(.ultraThinMaterial)
            .environment(\.colorScheme, .dark)
            .overlay(shape.strokeBorder(Color.white.opacity(0.1), lineWidth: 1))
            .shadow(color: .black.opacity(0.35), radius: 18, y: 8)
    }

    // MARK: - Auto-hide HUD

    /// Show the HUD (auto-hiding after a few seconds) or hide it now. Both the
    /// plain tap and the three-finger relay tap route here: calling
    /// `scheduleHUDDismiss()` to "toggle" could only ever show it, since that
    /// function unconditionally sets `showHUD = true`.
    private func toggleHUD() {
        if showHUD {
            hudDismissTask?.cancel()
            withAnimation(.easeOut(duration: 0.25)) { showHUD = false }
        } else {
            scheduleHUDDismiss()
        }
    }

    /// UI tests launch with `-hudHideSeconds 10` to tap the HUD while it leaves.
    private var hudHideSeconds: Double {
        #if DEBUG
        let slowed = UserDefaults.standard.double(forKey: "hudHideSeconds")
        if slowed > 0 { return slowed }
        #endif
        return 0.3
    }

    /// VoiceOver reads the HUD at its own pace, so the HUD stays up while
    /// VoiceOver runs; a tap still hides it. UI tests launch with
    /// `-assumeVoiceOver YES`.
    private var voiceOverRunning: Bool {
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "assumeVoiceOver") { return true }
        #endif
        return voiceOverEnabled
    }

    private func scheduleHUDDismiss() {
        hudDismissTask?.cancel()
        withAnimation(Motion.gentle) { showHUD = true }
        guard !showKeyboard && !showSettings && !connectionManager.signalLost && !voiceOverRunning else { return }
        hudDismissTask = Task {
            try? await Task.sleep(for: .seconds(5))
            if !Task.isCancelled {
                withAnimation(.easeOut(duration: hudHideSeconds)) {
                    showHUD = false
                }
            }
        }
    }
}

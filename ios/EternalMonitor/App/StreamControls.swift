import SwiftUI

/// What the handle and the panel share with the picture or the tablet under
/// them. It outlives a change of mode, which can swap the view.
@MainActor
final class StreamControlsModel: ObservableObject {
    @Published private(set) var isOpen = false
    @Published var page = ControlPanel.Page.tiles {
        didSet { if page != oldValue { leavesPage() } }
    }
    @Published var focus: ControlPanel.Action?
    /// The on-screen keyboard, wanted. It waits while the panel is open.
    @Published var keyboard = false
    @Published var settings = false
    /// Get help and Send feedback. They stay open, with what was typed, when
    /// the picture comes back or goes away.
    @Published var help: HelpRequest?
    @Published var feedback: FeedbackRequest?
    /// What is being changed on the buttons.
    @Published var deckEdit: DeckEdit?
    /// What is held of the buttons, in the panel or on their own screen.
    let deckMover = DeckMover()
    /// The PC of this session has buttons. One from before them has none.
    var hasDeck = false
    /// Graphics tablet: a black screen while drawing.
    @Published var dimmed = false
    /// A cropped target is specific to this monitor in this session. Never
    /// carry it over to a different computer or a new monitor mapping.
    @Published var tabletTarget = TabletTarget()
    @Published var tabletSpace = CGSize.zero
    @Published var fineArea = false
    @Published var editingMonitor = false

    func clearMonitorArea() {
        tabletTarget = TabletTarget()
        editingMonitor = false
    }
    /// Someone draws or drags: the handle is out of the way.
    @Published private(set) var handleAway = false
    private var handleTask: Task<Void, Never>?
    /// The short tour, while it is on.
    @Published private(set) var tour: Tour?
    /// It just ended by itself or with Skip, and says so for a moment.
    @Published private(set) var tourEnding: Tour.Ending?
    private var tourTask: Task<Void, Never>?
    /// When the bubble got the words of its next step.
    private var tourWentOn: TimeInterval?

    /// A sheet with its own keys is over the picture.
    var hasSheet: Bool { settings || help != nil || feedback != nil || deckEdit != nil }
    /// Nothing else gets the touches and keys.
    var takesInput: Bool { isOpen || hasSheet }

    func open() {
        guard !isOpen else { return }
        Haptics.play(.open)
        // The tour is about the screen's own controls.
        page = hasDeck && tour == nil && UserDefaults.standard.bool(forKey: Self.deckKey) ? .deck : .tiles
        focus = nil
        withAnimation(Motion.screen) {
            isOpen = true
            // Nothing more to say where the handle is all there is.
            if tour?.step == .handle { if tour?.isLast == true { endTour() } else { tour?.goOn() } }
        }
        UserDefaults.standard.set(true, forKey: Self.foundKey)
    }

    func close() {
        guard isOpen else { return }
        withAnimation(Motion.leave) { isOpen = false }
    }

    func toggle() { isOpen ? close() : open() }

    /// Other controls are there now, and the keyboard is on none of them. The
    /// tabs stay, and so do the names of the Deck's own pages below them.
    func leavesPage(ofDeck: Bool = false) {
        switch focus {
        case .tab: break
        case .deckPage where ofDeck: break
        default: focus = nil
        }
    }

    /// The panel opens where it was closed: on the buttons, or on the screen's
    /// own controls.
    static let deckKey = "controlsShowDeck"

    /// The panel was opened before, so nobody needs to be told where it is.
    static let foundKey = "controlsFound"

    /// A finger, the Pencil or a mouse button is down on the picture. A tap
    /// leaves the handle where it is, and it doesn't come back between two
    /// strokes.
    func touching(_ down: Bool) {
        handleTask?.cancel()
        guard down != handleAway else { return }
        handleTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(down ? 0.15 : 1))
            guard !Task.isCancelled else { return }
            withAnimation(Motion.fade) { self?.handleAway = down }
        }
    }

    // MARK: - The tour

    func startTour(_ tour: Tour) {
        endTour()
        UserDefaults.standard.set(false, forKey: Tour.waitsKey)
        self.tour = tour
        // Whoever has opened the panel knows where it is.
        if isOpen { if tour.isLast { endTour() } else { self.tour?.goOn() } }
    }

    /// `step` is done. The PC gets `seconds` to show what was chosen.
    func tourGoesOn(from step: Tour.Step, after seconds: Double = 0) {
        guard let tour, tour.step == step else { return }
        tourTask?.cancel()
        tourTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(seconds))
            guard let self, !Task.isCancelled, self.tour == tour else { return }
            if !tour.isLast {
                self.tour?.goOn()
                self.tourWentOn = ProcessInfo.processInfo.systemUptime
                return
            }
            // In one go, so the leaving bubble keeps its words.
            withAnimation(Motion.leave) {
                self.isOpen = false
                self.endTour(.done)
            }
        }
    }

    /// Next or Skip in the bubble. The second tap of a double tap is still
    /// meant for the step before.
    func pressTour(_ press: () -> Void) {
        if let tourWentOn, ProcessInfo.processInfo.systemUptime - tourWentOn < 0.5 { return }
        press()
    }

    /// Without an `ending` something came in between, and it only goes away.
    func endTour(_ ending: Tour.Ending? = nil) {
        tourTask?.cancel()
        tour = nil
        tourWentOn = nil
        // Its buttons are gone, and the next key must not press them again.
        if focus == .tourNext || focus == .tourSkip { focus = nil }
        tourEnding = ending
        guard let ending else { return }
        // Skipped before the panel was ever open: no other hint either.
        UserDefaults.standard.set(true, forKey: Self.foundKey)
        tourTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(ending == .done ? 3.6 : 3.2))
            if !Task.isCancelled { self?.tourEnding = nil }
        }
    }

    /// The session is over. Get help and Send feedback stay.
    func reset() {
        endTour()
        handleTask?.cancel()
        isOpen = false
        keyboard = false
        settings = false
        deckEdit = nil
        dimmed = false
        fineArea = false
        clearMonitorArea()
        handleAway = false
    }
}

/// Over the picture and over the graphics tablet: the handle at the top edge,
/// the panel it opens, and what the PC is changing to.
struct StreamControls: View {
    /// From the safe area's top, clear of the handle on every iPad.
    static let belowHandle: CGFloat = 72

    /// A phone is still being asked what it is to be.
    var asksForRole = false

    @EnvironmentObject private var connection: ConnectionManager
    @EnvironmentObject private var settings: AppSettings
    @EnvironmentObject private var model: StreamControlsModel
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var computers = ComputerNames.shared
    @AppStorage(StreamControlsModel.foundKey) private var found = false
    @AppStorage(Tour.waitsKey) private var tourWaits = false
    @AppStorage(ControlsHandle.placeKey) private var handlePlace = 0.5
    @AppStorage(HandleShows.toldKey) private var toldHandleGoes = false
    /// The picture has been there for a moment.
    @State private var settled = false
    @AppStorage("tablet.scale") private var scale = 1.0
    @AppStorage("tablet.horizontal") private var horizontal = 0.5
    @AppStorage("tablet.vertical") private var vertical = 0.5
    @AppStorage("tablet.matchDisplay") private var matchDisplay = true
    @AppStorage("tablet.tool") private var tool = TabletTool.first
    @AppStorage("tablet.moveOnly") private var moveOnly = false
    @AppStorage("tablet.grid") private var grid = TabletGrid.wide
    @AppStorage("tablet.strokes") private var strokes = TabletStrokes.fading
    @State private var frames = PanelFrames()
    @State private var microphoneChoice: MicCapture.Offer?
    /// Where the open panel ends, and how much the words about a change of
    /// mode need below it.
    @State private var panelEnd: CGFloat = 0
    @State private var numbersTop: CGFloat = 0
    @State private var screenWidth: CGFloat = 0
    @State private var wordsHeight: CGFloat = 0
    /// The last session's answer counts until the next one's, so the panel's
    /// tiles stay in place while the PC changes its mode.
    @State private var hasKeyboard = false
    @State private var saidWeakWiFi = false
    /// How much the tour's bubble needs below the panel.
    @State private var bubbleHeight: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @Environment(\.accessibilitySwitchControlEnabled) private var switchControl
    @AccessibilityFocusState private var handleFocused: Bool
    @State private var low = false

    var body: some View {
        layers
            .overlayPreferenceValue(TourPlaces.self) { places in
                TourLayer(places: places, page: model.isOpen ? model.page : nil, panelEnd: panelEnd, focus: model.focus,
                          frames: frames, height: $bubbleHeight, act: act)
            }
            .coordinateSpace(name: PanelFrames.space)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { screenWidth = $0 }
            .onChange(of: tourIsClear) { _, clear in if !clear { model.endTour() } }
            // The PC has a tour of its own, and never at the same time.
            .onChange(of: model.tour != nil) { _, on in
                let now: ScreenControls.Tour = on ? .on : model.tourEnding != nil ? .done : .brokenOff
                connection.choose(.tour, now.rawValue)
            }
    }

    /// Only one message fits below the handle. A missing input device
    /// needs attention even on a slow network.
    private var showsPenWarning: Bool {
        !model.takesInput && model.tour == nil && connection.sessionDrawingMode && !connection.sessionHasPen
            && !connection.sessionTabletMode && !connection.picturePaused && connection.screenIsSettled
            && !connection.pictureRestoring && !connection.pcRestarting
    }

    private var showsWeakWiFi: Bool {
        !model.isOpen && model.tour == nil && connection.wifiIsWeak && connection.screenFailure == nil && !showsPenWarning
    }

    private func words(for note: ConnectionManager.Note) -> String {
        if note == .drawingOn && (!connection.sessionHasPen || !connection.sessionHasKeyboard) {
            return L("Drawing mode is on, so your fingers do nothing on the picture")
        }
        return note.sentence(pc: connection.sessionComputer?.fullInText)
    }

    private var handleShows: HandleShows {
        .now(hides: settings.hidesHandle, told: toldHandleGoes, opened: found,
             settled: settled && !connection.signalLost && model.tour == nil && model.tourEnding == nil && !tourWaits && !showsWeakWiFi,
             assisted: voiceOver || switchControl)
    }

    private func panelWidth(_ room: CGFloat) -> CGFloat { min(low ? 720 : 620, room - 28) }

    /// While the panel comes or grows, where it is going to be isn't outside
    /// it. Only a second tap on the handle's place sends it back.
    private func isOutside(_ at: CGPoint) -> Bool {
        let handle = ControlsHandle.x(handlePlace, 0, screenWidth)
        if at.y < Self.belowHandle, abs(at.x - handle) < ControlsHandle.size.width / 2 { return true }
        return at.y > panelEnd || abs(at.x - screenWidth / 2) > panelWidth(screenWidth) / 2
    }

    private var layers: some View {
        ZStack(alignment: .top) {
            // Words that don't fit yet must not make everything here taller:
            // the panel takes its height from it.
            GeometryReader { _ in
                if let mode = connection.modeOnItsWay {
                    ModeOnItsWay(words: mode.coming(mac: connection.screen.isMac), low: low, top: model.isOpen ? panelEnd : 0, height: $wordsHeight).transition(.opacity)
                }
            }
            .animation(Motion.fade, value: connection.modeOnItsWay)

            if model.isOpen {
                // The next tap closes the panel, and the PC doesn't get it.
                Color.clear
                    .contentShape(Rectangle())
                    .onTapGesture(coordinateSpace: .named(PanelFrames.space)) { if isOutside($0) { model.close() } }
                    .ignoresSafeArea()
                    .accessibilityHidden(true)
                // About the picture, so not while that is covered.
                if settings.showHUD, connection.state == .connected, !connection.sessionTabletMode, connection.modeOnItsWay == nil {
                    let hidden = numbersTop < panelEnd + 8
                    ZStack {
                        // Half of them behind the panel would tell nothing.
                        if hidden { StreamNumbers().hidden() } else { StreamNumbers() }
                    }
                        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(PanelFrames.space)).minY } action: { numbersTop = $0 }
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                        .padding(16)
                        .transition(.opacity)
                }
            } else {
                ControlsHandle(mac: connection.sessionHostIsMac, shows: handleShows, away: model.handleAway, faint: model.dimmed,
                               hint: !found && !model.handleAway && !tourWaits && model.tour == nil && !connection.wifiIsWeak,
                               sizesText: connection.sessionChangesScreen, told: { toldHandleGoes = true }) { model.open() }
                    .animation(Motion.fade, value: handleShows)
                    .accessibilityFocused($handleFocused)
                    .transition(.opacity)
            }

            GeometryReader { geometry in
                if model.isOpen {
                    ControlPanel(facts: facts(in: geometry), deck: connection.deck, microphone: connection.microphone,
                                 microphoneChoice: $microphoneChoice, page: model.page, focus: model.focus,
                                 width: panelWidth(geometry.size.width), low: low, frames: frames, mover: model.deckMover, act: act, slide: slide)
                        .equatable()
                        .environment(\.tourTarget, model.tour?.target(on: model.page))
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { panelEnd = 14 + $0 }
                        // It scrolls sooner to leave room for the words.
                        .frame(maxWidth: .infinity, maxHeight: geometry.size.height - 28 - (connection.modeOnItsWay == nil ? 0 : wordsHeight)
                                   - (model.tour == nil && model.tourEnding == nil ? 0 : bubbleHeight + 14), alignment: .top)
                        .padding(.top, 14)
                        .accessibilityElement(children: .contain)
                        .accessibilityAction(.escape) { model.close() }
                        .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
                }
            }
            if model.isOpen, model.page == .deck {
                // Out of the panel, which ends where its edge is.
                DeckLifted(mover: model.deckMover, lifted: model.deckMover.lifted, model: connection.deck, isKeys: false)
            }
            GeometryReader { tourWatch($0) }.allowsHitTesting(false).accessibilityHidden(true)

            if !model.isOpen, let failure = connection.screenFailure {
                FailureNotice(sentence: failure.sentence(mac: connection.screen.isMac), identifier: "display.screenFailure")
                    .transition(.opacity)
            } else if showsPenWarning {
                FailureNotice(sentence: connection.sessionHostIsMac
                    ? L("Apple Pencil can't draw on this Mac yet. Turn on Accessibility for EternalMonitor on the Mac.")
                    : L("Apple Pencil can't draw on this PC. Update EternalMonitor on the PC; Windows 10 needs version 1809 or later."),
                              identifier: "display.penUnavailable")
                    .transition(reduceMotion ? .identity : .opacity)
            } else if showsWeakWiFi {
                WeakWiFiNotice().transition(reduceMotion ? .identity : .opacity)
            }

            // The open panel has the switch itself.
            if !model.isOpen, let note = connection.note {
                ChangeNotice(note: note, sentence: words(for: note)) { connection.takeBack() }
                    .frame(maxHeight: .infinity, alignment: .bottom)
                    .transition(.opacity)
            }

            if !model.isOpen {
                // The picture's own keys go to the PC and look for this first.
                Button("") { model.open() }
                    .keyboardShortcut(.downArrow, modifiers: [.control, .option, .command])
                    .opacity(0)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
            PanelKeys(active: model.isOpen && !model.hasSheet && microphoneChoice == nil, pressed: key)
                .frame(width: 0, height: 0)
                .accessibilityHidden(true)
        }
        .onGeometryChange(for: Bool.self) { $0.size.isLowScreen } action: { low = $0 }
        .task(id: connection.state == .connected && scenePhase != .background) {
            settled = false
            guard connection.state == .connected, scenePhase != .background else { return }
            try? await Task.sleep(for: .seconds(HandleShows.settles))
            if !Task.isCancelled { settled = true }
        }
        .animation(Motion.fade, value: connection.screenFailure)
        .animation(reduceMotion ? nil : Motion.fade, value: connection.wifiIsWeak)
        .animation(Motion.fade, value: connection.note)
        .sheet(isPresented: $model.settings) { SettingsView().belowMicrophone().appLanguage() }
        .onChange(of: showsWeakWiFi, initial: true) { _, shows in
            // It can come and go for as long as the Wi-Fi is weak.
            guard shows, !saidWeakWiFi else { return }
            saidWeakWiFi = true
            AccessibilityNotification.Announcement(L("Weak Wi-Fi")).post()
        }
        .onChange(of: connection.screenFailure) { _, failure in
            if let failure { AccessibilityNotification.Announcement(failure.sentence(mac: connection.screen.isMac)).post() }
        }
        .onChange(of: connection.note, initial: true) { _, note in
            if let note { AccessibilityNotification.Announcement(words(for: note)).post() }
        }
        .onChange(of: model.takesInput || asksForRole, initial: true) { _, covered in connection.noteCanBeSeen = !covered }
        .onDisappear { connection.noteCanBeSeen = false }
        .onChange(of: model.isOpen) { _, open in if !open { handleFocused = true } }
        .onChange(of: connection.hostInfo == nil ? nil : connection.sessionHasKeyboard, initial: true) { _, has in
            if let has { hasKeyboard = has }
        }
        // The PC's answer counts for the next time as well.
        .onChange(of: connection.screen.fit, initial: true) { _, fit in
            if let fit { settings.pictureFit = fit == .fill ? .fill : .fit }
        }
        .onChange(of: connection.sessionHasDeck, initial: true) { _, has in
            model.hasDeck = has
            // Between two sessions the buttons stay in place.
            if !has, connection.state == .connected, model.page == .deck { model.page = .tiles }
        }
        .onChange(of: settings.keepScreenAwake) { _, keepAwake in
            StaysAwake.forPicture = keepAwake
        }
        #if DEBUG
        .onAppear(perform: openForPreview)
        #endif
    }

    #if DEBUG
    private func openForPreview() {
        if UIPreview.showsTour { tourWaits = true }
        if UIPreview.handleGoes { toldHandleGoes = false }
        guard let page = UIPreview.panel ?? (UIPreview.opensQuality ? .tiles : nil) else { return }
        model.open()
        model.page = page
    }
    #endif

    /// The picture is there, nothing is wrong and nothing is changing, also
    /// not from the PC: the tour can be on.
    private var tourIsClear: Bool {
        connection.state == .connected && connection.screenIsSettled && connection.note == nil && !model.hasSheet && !asksForRole
            && microphoneChoice == nil && scenePhase != .background
    }

    /// Starts the tour once it can be on, and ends it when the device turns
    /// or folds.
    private func tourWatch(_ geometry: GeometryProxy) -> some View {
        Color.clear
            .task(id: TourStart(waits: tourWaits, clear: tourIsClear, size: geometry.fullSize)) {
                guard tourWaits, tourIsClear else { return }
                // The first picture has a moment to itself.
                try? await Task.sleep(for: .seconds(1))
                if !Task.isCancelled { model.startTour(Tour(facts(in: geometry))) }
            }
            .onChange(of: geometry.fullSize) { model.endTour() }
    }

    private struct TourStart: Equatable {
        let waits: Bool, clear: Bool
        let size: CGSize
    }

    private func facts(in geometry: GeometryProxy) -> ControlPanel.Facts {
        ControlPanel.Facts(
            screen: connection.screen,
            pcDecides: connection.state == .connected && !connection.sessionChangesScreen && !connection.sessionHostIsMac,
            isTablet: connection.sessionTabletMode,
            hasDeck: connection.sessionHasDeck,
            pc: connection.sessionComputer,
            link: connection.modeOnItsWay != nil ? .changing
                : connection.state != .connected || connection.signalLost ? .lost
                : connection.transportMode == "USB" ? .cable : .wifi(bars: connection.stats.bars),
            hasSound: connection.sessionHasAudio,
            soundHere: settings.playPCaudio,
            hasKeyboard: hasKeyboard,
            keyboardShown: model.keyboard,
            fills: settings.pictureFit == .fill,
            hasBars: ContentRectMapper(viewSize: geometry.fullSize, videoSize: connection.videoSize).hasBars,
            staysAwake: settings.keepScreenAwake,
            touch: connection.pcFollowsSettings && !connection.sessionTabletMode && !connection.sessionDrawingMode ? settings.controlPC : nil,
            drawingMode: settings.drawingMode || connection.sessionDrawingMode ? settings.drawingMode : nil,
            failure: connection.screenFailure,
            tool: tool, hasPen: connection.sessionHasPen, moveOnly: moveOnly, dimmed: model.dimmed, grid: grid, strokes: strokes,
            canDim: !connection.signalLost && (connection.hostStreamConfig?.width ?? 0) > 0,
            area: TabletLayout(scale: scale, horizontal: horizontal, vertical: vertical, matchDisplay: matchDisplay),
            fineArea: model.fineArea, editingMonitor: model.editingMonitor,
            target: model.tabletTarget, tabletSpace: model.tabletSpace,
            monitorSpace: CGSize(width: Int(connection.hostStreamConfig?.width ?? 0),
                                 height: Int(connection.hostStreamConfig?.height ?? 0)))
    }

    private func act(_ action: ControlPanel.Action) {
        if let moment = action.feel { Haptics.play(moment) }
        switch action {
        case .mode(let mode): connection.choose(.mode, mode.rawValue)
        case .side(let side):
            connection.choose(.side, side.rawValue)
            model.tourGoesOn(from: .side, after: 0.8)
        case .text(let size):
            connection.choose(.text, size.rawValue)
            model.tourGoesOn(from: .text, after: 0.75)
        case .turn:
            let turn: ScreenControls.Turn = connection.screen.turn == .upright ? .sideways : .upright
            connection.choose(.turn, turn.rawValue)
        case .fit:
            connection.showPicture(settings.pictureFit == .fill ? .fit : .fill, settings)
            model.tourGoesOn(from: .picture, after: 0.7)
        case .microphone: microphoneChoice = connection.microphone.offer
        case .sound: settings.playPCaudio.toggle()
        case .soundOnBoth:
            guard let both = connection.screen.soundOnBoth else { return }
            connection.choose(.sound, (both ? ScreenControls.Sound.onlyHere : .onBoth).rawValue)
        case .stayAwake: settings.keepScreenAwake.toggle()
        case .touch: settings.controlPC.toggle()
        case .drawingMode:
            settings.drawingMode.toggle()
            connection.applyDrawingMode()
        case .keyboard:
            model.keyboard.toggle()
            // It needs the room, and the keys go to the PC now.
            if model.keyboard { model.close() }
        case .position:
            // Ahead of the tour: it comes along.
            model.tourGoesOn(from: .text)
            show(.position)
        case .area: show(.area)
        case .done: show(.tiles)
        case .tab(let page):
            UserDefaults.standard.set(page == .deck, forKey: StreamControlsModel.deckKey)
            withAnimation(Motion.fade) { model.page = page }
        case .deck(let button, let part): connection.deck.press(button, part)
        case .deckAdd(let page): model.deckEdit = .add(page)
        case .deckPage(let page): UserDefaults.standard.set(page, forKey: DeckPanel.pageKey)
        case .onlyDeck:
            model.close()
            connection.beOnlyDeck(true)
        case .tool: tool = tool == .pencil ? .finger : .pencil
        case .dim: model.dimmed.toggle()
        case .moveOnly: moveOnly.toggle()
        case .grid: grid = grid.next
        case .strokes: strokes = strokes.next
        case .matchDisplay: matchDisplay.toggle()
        case .fineArea:
            model.fineArea.toggle()
            if !model.fineArea { model.clearMonitorArea() }
        case .editMonitor(let monitor): model.editingMonitor = monitor
        case .resetArea:
            (scale, horizontal, vertical, matchDisplay) = (1, 0.5, 0.5, true)
            model.clearMonitorArea()
        case .slider: break
        case .tourNext: model.pressTour { (model.tour?.step).map { model.tourGoesOn(from: $0) } }
        case .tourSkip: model.pressTour { model.endTour(.skipped) }
        case .settings:
            model.close()
            model.keyboard = false
            model.settings = true
        case .disconnect:
            model.reset()
            connection.cancel()
        }
    }

    private func show(_ page: ControlPanel.Page) {
        let back: ControlPanel.Action = model.page == .area ? .area : .position
        let focused = model.focus != nil
        withAnimation(Motion.fade) { model.page = page }
        guard focused else { return }
        let side = connection.screen.side.flatMap { $0 == .between ? nil : $0 } ?? .right
        model.focus = page == .tiles ? back : page == .position ? .side(side) : .matchDisplay
    }

    private func slide(_ slider: ControlPanel.Slider, _ value: Double) {
        let value = slider.rounded(value, fine: model.fineArea)
        switch slider {
        case .size: scale = value
        case .horizontal: horizontal = value
        case .vertical: vertical = value
        case .targetWidth: model.tabletTarget.width = value
        case .targetHeight: model.tabletTarget.height = value
        case .targetX: model.tabletTarget.horizontal = value
        case .targetY: model.tabletTarget.vertical = value
        }
    }

    private func key(_ key: PanelKey) {
        if key == .close { return model.close() }
        let there = frames.frames(in: places)
        // Only what is still there and switched on is pressed.
        if let focus = model.focus, there[focus] != nil {
            var slider: ControlPanel.Slider?
            if case .slider(let its) = focus, key == .left || key == .right { slider = its }
            if key == .press || slider != nil {
                // Nobody presses what they don't see: first it comes back.
                if frames.hides(focus) { frames.reveal?(focus) } else if let slider { move(slider, by: key == .right ? 0.05 : -0.05) } else { act(focus) }
                return
            }
        }
        model.focus = PanelFocus.after(model.focus, key == .press ? .next : key, in: there,
                                       rightToLeft: language.layoutDirection == .rightToLeft)
    }

    /// What the panel shows now.
    private var places: Set<PanelFrames.Place> {
        var places: Set<PanelFrames.Place> = [.page(model.page)]
        if model.tour != nil { places.insert(.tour) }
        if model.page == .tiles { places.insert(.foot) }
        if model.page == .tiles || model.page == .deck { places.insert(.tabs) }
        if model.page == .deck, let page = DeckPanel.page(of: connection.deck.deck.pages ?? []) { places.insert(.deck(page.id)) }
        return places
    }

    private func move(_ slider: ControlPanel.Slider, by step: Double) {
        let now: Double = switch slider {
        case .size: scale
        case .horizontal: horizontal
        case .vertical: vertical
        case .targetWidth: model.tabletTarget.width
        case .targetHeight: model.tabletTarget.height
        case .targetX: model.tabletTarget.horizontal
        case .targetY: model.tabletTarget.vertical
        }
        slide(slider, now + (model.fineArea ? (step > 0 ? 0.001 : -0.001) : step))
    }
}

private extension GeometryProxy {
    /// With what is outside the safe area, as the picture has it.
    var fullSize: CGSize {
        CGSize(width: size.width + safeAreaInsets.leading + safeAreaInsets.trailing,
               height: size.height + safeAreaInsets.top + safeAreaInsets.bottom)
    }
}

/// A short bar at the top edge. A tap opens the panel; so does pulling it
/// down. It slides along the edge when something under it is needed, and
/// stays there. The very edge above it is left to iPadOS.
private struct ControlsHandle: View {
    /// A Mac has neither text size nor sound here.
    let mac: Bool
    let shows: HandleShows
    /// Someone draws: nothing to see, and nothing to touch by accident.
    let away: Bool
    let faint: Bool
    let hint: Bool
    /// An old PC has no text size to change from here.
    let sizesText: Bool
    let told: () -> Void
    let open: () -> Void

    /// An iPhone is worked with the thumb of the hand that holds it.
    static let size = CGSize(width: 96, height: DeviceNoun.isPhone ? 44 : 30)
    static let placeKey = "controls.handle"
    /// Where it sits, as a part of the edge's width.
    @AppStorage(Self.placeKey) private var place = 0.5
    @GestureState private var pull: CGFloat = 0
    @State private var hintWidth: CGFloat = 312
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { geometry in
            let x = Self.x(place, pull, geometry.size.width)
            let top = Self.top(geometry.safeAreaInsets.top)
            ZStack(alignment: .top) {
                Capsule()
                    .fill(Color.white.opacity(faint ? 0.3 : 0.72))
                    .frame(width: 64, height: 6)
                    .shadow(color: .black.opacity(0.65), radius: 2.5, y: 1)
                    .opacity(shows == .hidden ? 0 : 1)
                    .frame(width: Self.size.width, height: Self.size.height)
                    .contentShape(Rectangle())
                    .contentShape(.hoverEffect, Capsule().inset(by: 4))
                    .hoverEffect(.highlight)
                    .onTapGesture(perform: open)
                    .simultaneousGesture(drag(geometry.size.width))
                    .accessibilityElement()
                    .accessibilityLabel(L("Controls"))
                    .accessibilityHint(mac ? L("Second screen, Mirror and more")
                                       : sizesText ? L("Text size, sound and more") : L("Sound and more"))
                    .accessibilityAddTraits(.isButton)
                    .accessibilityAction(.default, open)
                    .accessibilityIdentifier("display.handle")
                    .anchorPreference(key: TourPlaces.self, value: .bounds) { TourPlaces(handle: $0) }
                    .position(x: x, y: top + Self.size.height / 2)
                    .allowsHitTesting(shows != .hidden)
                if shows != .bar {
                    HandleHold(held: open)
                        .frame(width: HandleHold.size.width, height: HandleHold.size.height)
                        .position(x: x, y: top + HandleHold.size.height / 2)
                }
                if shows == .lastTime {
                    HandleGoes(done: told)
                        .frame(height: 0, alignment: .top)
                        .position(x: min(max(x, 179), max(179, geometry.size.width - 179)), y: top + Self.size.height + 6)
                        .transition(.opacity)
                } else if hint {
                    let half = DeviceNoun.isPhone ? 184 : hintWidth / 2 + 14
                    // Large text wraps, so it hangs from the handle.
                    HandleHint(mac: mac, sizesText: sizesText, open: open)
                        .multilineTextAlignment(.center)
                        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { hintWidth = $0 }
                        .frame(maxWidth: DeviceNoun.isPhone ? 340 : max(0, geometry.size.width - 28))
                        .frame(height: 0, alignment: .top)
                        .position(x: min(max(x, half), max(half, geometry.size.width - half)), y: top + Self.size.height + (DeviceNoun.isPhone ? 2 : 8))
                        .transition(.opacity)
                }
            }
        }
        .environment(\.layoutDirection, .leftToRight)
        .opacity(away ? 0 : 1)
        .offset(y: away && !reduceMotion ? -24 : 0)
        .allowsHitTesting(!away)
        // On a closed iPhone Duo the camera takes one side of the screen.
        .ignoresSafeArea(edges: DeviceNoun.isPhone ? .bottom : [.horizontal, .bottom])
    }

    private func drag(_ width: CGFloat) -> some Gesture {
        // The handle moves along, so not in its own coordinates.
        DragGesture(minimumDistance: 10, coordinateSpace: .global)
            .updating($pull) { value, pull, _ in
                if abs(value.translation.width) > abs(value.translation.height) || pull != 0 { pull = value.translation.width }
            }
            .onEnded { value in
                if value.translation.height > max(16, abs(value.translation.width)) {
                    open()
                } else {
                    place = Self.x(place, value.translation.width, width) / max(1, width)
                }
            }
    }

    /// The top 32 points are iPadOS' own, even where it reports no safe area:
    /// its three dots take the taps, and since iPadOS 26 a drag moves the window.
    /// An iPhone pulls Notification Center down from its top edge.
    static func top(_ safeArea: CGFloat) -> CGFloat { DeviceNoun.isPhone ? max(0, 30 - safeArea) : 5 + max(0, 32 - safeArea) }

    /// Clear of the corners, where iPadOS has its own controls. An iPhone has
    /// none there, and the thumb comes from the side.
    static func x(_ place: Double, _ pull: CGFloat, _ width: CGFloat) -> CGFloat {
        let margin = min(width / 2, DeviceNoun.isPhone ? 64 : 120)
        return min(width - margin, max(margin, width * place + pull))
    }
}

/// Until the panel was opened once.
private struct HandleHint: View {
    let mac: Bool
    let sizesText: Bool
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            Text(mac ? L("Tap here for Second screen, Mirror and more")
                 : sizesText ? L("Tap here for text size, sound and more") : L("Tap here for sound and more"))
                .font(.app(16, .semibold, relativeTo: .callout))
                .foregroundStyle(Theme.onAccent)
                .padding(.horizontal, 17)
                .padding(.vertical, 11)
                .background(RoundedRectangle(cornerRadius: 13, style: .continuous).fill(Theme.accent))
                .background(alignment: .top) {
                    RoundedRectangle(cornerRadius: 3).fill(Theme.accent)
                        .frame(width: 14, height: 14).rotationEffect(.degrees(45)).offset(y: -6)
                }
        }
        .buttonStyle(.plain)
        .fixedSize(horizontal: false, vertical: true)
        // The handle itself says it.
        .accessibilityHidden(true)
    }
}

/// The PC is changing to another mode, because this device asked or someone
/// did at the PC. The connection may close and open under it.
private struct ModeOnItsWay: View {
    let words: String
    let low: Bool
    /// Where the room for the words begins, and what they need of it.
    let top: CGFloat
    @Binding var height: CGFloat

    var body: some View {
        let layout = low ? AnyLayout(HStackLayout(spacing: 18)) : AnyLayout(VStackLayout(spacing: 18))
        layout {
            ProgressView().controlSize(.large).tint(Theme.accent)
            Text(words)
                .font(.app(24, .semibold, relativeTo: .title2))
                .foregroundStyle(Theme.text)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                // An iPhone on its side has little room left for the panel.
                .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility1 : .accessibility5))
        }
        .padding(low ? 14 : 24)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("display.modeOnItsWay")
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(.top, top)
        .background(Theme.canvas.opacity(0.94).contentShape(Rectangle()).ignoresSafeArea())
        .onAppear { AccessibilityNotification.Announcement(words).post() }
        .onChange(of: words) { _, words in AccessibilityNotification.Announcement(words).post() }
    }
}

/// Why the picture lags. It covers little of it and takes no touches.
private struct WeakWiFiNotice: View {
    var body: some View {
        Label(L("Weak Wi-Fi"), systemImage: "wifi.exclamationmark")
            .font(.app(15, .medium, relativeTo: .subheadline))
            .foregroundStyle(Theme.text)
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(Capsule().fill(Theme.surfaceRaised.opacity(0.92)))
            .overlay(Capsule().strokeBorder(Theme.borderStrong, lineWidth: 1))
            .padding(.top, StreamControls.belowHandle)
            .allowsHitTesting(false)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("display.weakWiFi")
    }
}

/// What the computer couldn't do, over the unobstructed picture.
private struct FailureNotice: View {
    let sentence: String
    let identifier: String

    var body: some View {
        Label(sentence, systemImage: "exclamationmark.triangle")
            .font(.app(16, .medium, relativeTo: .callout))
            .foregroundStyle(Theme.text)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 20)
            .padding(.vertical, 10)
            .frame(minHeight: 48)
            .background(RoundedRectangle(cornerRadius: 24, style: .continuous).fill(Theme.surfaceRaised))
            .overlay(RoundedRectangle(cornerRadius: 24, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
            .padding(.horizontal, 24)
            .padding(.top, StreamControls.belowHandle)
            .allowsHitTesting(false)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier(identifier)
    }
}

extension ConnectionManager.Note {
    var canBeTakenBack: Bool { self == .touchOn || self == .drawingOn }

    func sentence(pc: String?) -> String {
        switch self {
        case .touchOn: pc.map { L("Touch now controls \($0)") } ?? L("Touch now controls your computer")
        case .touchOff: L("Touch is off. You can only look")
        case .drawingOn: pc.map { L("Drawing mode is on. Apple Pencil and keyboard control \($0), your fingers don't") }
            ?? L("Drawing mode is on. Apple Pencil and keyboard control your computer, your fingers don't")
        case .drawingOff: L("Drawing mode is off")
        }
    }
}

/// The PC turned touch or Drawing mode on or off. On can be taken back here
/// at once.
private struct ChangeNotice: View {
    let note: ConnectionManager.Note
    let sentence: String
    let turnOff: () -> Void

    var body: some View {
        HStack(spacing: 14) {
            Text(sentence)
                .font(.app(16, .medium, relativeTo: .callout))
                .foregroundStyle(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("display.note")
            if note.canBeTakenBack {
                Button(action: turnOff) {
                    ButtonText { Text(L("Turn off")) }
                        .font(.app(16, .semibold, relativeTo: .callout))
                        .foregroundStyle(Theme.accent)
                        .padding(.horizontal, 14)
                        .frame(minHeight: 44)
                }
                .buttonStyle(PanelButtonStyle(fill: .clear, radius: 14))
                .accessibilityIdentifier("display.note.off")
            }
        }
        .padding(.leading, 20)
        .padding(.trailing, note.canBeTakenBack ? 6 : 20)
        .padding(.vertical, 6)
        .frame(minHeight: 56)
        .background(RoundedRectangle(cornerRadius: 20, style: .continuous).fill(Theme.surfaceRaised))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
        .padding(.horizontal, 24)
        .padding(.bottom, 28)
        .accessibilityElement(children: .contain)
    }
}

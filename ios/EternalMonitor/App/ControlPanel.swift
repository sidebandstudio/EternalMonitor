import SwiftUI

/// What is changed while the PC's picture shows: the mode, the tiles that
/// belong to it, text size, and how the device is connected. It knows nothing
/// of the connection. It shows `facts` and says what was pressed.
struct ControlPanel: View, Equatable {
    enum Page { case tiles, position, area, deck }

    /// Everything that can be pressed, also what the keyboard moves between.
    enum Action: Hashable {
        case mode(ScreenControls.Mode), side(ScreenControls.Side), text(ScreenControls.TextSize)
        case turn, position, sound, soundOnBoth, microphone, keyboard, fit, stayAwake, touch, drawingMode
        case tool, area, dim, moveOnly, grid, strokes, matchDisplay, resetArea
        case fineArea, editMonitor(Bool)
        case slider(Slider)
        case settings, disconnect, done
        case tab(Page), deck(UInt32, Deck.Part), deckAdd(UInt32), deckPage(Int), onlyDeck
        /// On the tour's bubble below the panel.
        case tourNext, tourSkip

        /// A key feels its own press, and a switch or a slider of the system
        /// has one already.
        var feel: Haptics.Moment? {
            switch self {
            case .deck, .deckAdd, .matchDisplay, .fineArea, .slider: nil
            case .tab, .deckPage, .position, .area, .done: .page
            default: .choice
            }
        }
    }

    enum Slider: CaseIterable {
        case size, horizontal, vertical
        case targetWidth, targetHeight, targetX, targetY

        var range: ClosedRange<Double> {
            switch self {
            case .size: 0.2...1
            case .targetWidth, .targetHeight: TabletTarget.minimum...1
            default: 0...1
            }
        }

        func rounded(_ value: Double, fine: Bool) -> Double {
            let steps = fine ? 1000.0 : 100.0
            return min(range.upperBound, max(range.lowerBound, (value * steps).rounded() / steps))
        }
    }

    struct Facts: Equatable {
        enum Link: Equatable { case cable, wifi(bars: Int), changing, lost }

        var screen = ScreenControls()
        /// The PC is too old to change its screen from here.
        var pcDecides = false
        var isTablet = false
        /// The PC has buttons for this device.
        var hasDeck = false
        var pc: Computer?
        var link = Link.wifi(bars: 4)
        /// The computer's sound can come along.
        var hasSound = true
        var soundHere = true
        var hasKeyboard = false
        var keyboardShown = false
        var fills = false
        /// The picture hasn't this device's shape, so some of it or of the
        /// screen is left over.
        var hasBars = false
        var staysAwake = true
        /// Touch controls the PC. None where it can't be switched now.
        var touch: Bool?
        /// Drawing mode, while it is on: it controls the PC too.
        var drawingMode: Bool?
        var failure: ScreenControls.Failure?
        // Graphics tablet.
        var tool = TabletTool.pencil
        var hasPen = false
        var moveOnly = false
        var dimmed = false
        var grid = TabletGrid.wide
        var strokes = TabletStrokes.fading
        /// The pad shows, so there is something to dim.
        var canDim = true
        var area = TabletLayout()
        var fineArea = false
        var editingMonitor = false
        var target = TabletTarget()
        var tabletSpace = CGSize.zero
        var monitorSpace = CGSize.zero
    }

    let facts: Facts
    let deck: DeckModel
    let microphone: MicCapture
    @Binding var microphoneChoice: MicCapture.Offer?
    let page: Page
    /// The control the hardware keyboard is on.
    let focus: Action?
    let width: CGFloat
    /// An iPhone on its side.
    let low: Bool
    let frames: PanelFrames
    let mover: DeckMover
    let act: (Action) -> Void
    let slide: (Slider, Double) -> Void

    static func == (a: Self, b: Self) -> Bool {
        a.facts == b.facts && a.microphone === b.microphone && a.page == b.page && a.focus == b.focus && a.width == b.width && a.low == b.low
    }

    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.dynamicTypeSize) private var textSize

    private var narrow: Bool { width < 520 || textSize.isAccessibilitySize }
    /// Very large text on an upright iPhone: a word needs the whole width.
    private var slim: Bool { DeviceNoun.isPhone && width < 520 && textSize.isAccessibilitySize }
    private var compact: Bool { low && !narrow }
    /// Settings and Disconnect stay in sight below the tiles, however many
    /// there are.
    private var footStays: Bool { compact && page == .tiles }
    private var screen: ScreenControls { facts.screen }
    private var mac: Bool { screen.isMac }
    private var kind: Computer.Kind { mac ? .mac : .windows }
    /// Second screen's own tiles stay in place while it comes.
    private var comes: Bool { screen.isChanging(.mode) }
    /// A Mac's screen can't be turned, and has no text size to set.
    private var turnComes: Bool { comes && !mac }
    /// What the computer never has isn't there to press.
    private var modes: [ScreenControls.Mode] { mac ? [.secondScreen, .mirror] : ScreenControls.Mode.allCases }
    /// A Mac has two tiles, and one more for each thing it can do now.
    private var tilesInARow: Int {
        guard mac, !narrow else { return slim ? 1 : narrow ? 2 : 4 }
        let more = [facts.hasSound, facts.hasKeyboard, screen.mode == .secondScreen && facts.hasBars && !comes]
        return min(4, 2 + more.filter { $0 }.count)
    }

    var body: some View {
        FitOrScroll {
            TourScroll(focus: focus, frames: frames) {
                VStack(spacing: 12) {
                    if facts.hasDeck, page == .tiles || page == .deck { tabs.environment(\.panelPlace, .tabs) }
                    switch page {
                    case .tiles: tiles.environment(\.panelPlace, .page(.tiles))
                    case .position: position.environment(\.panelPlace, .page(.position))
                    case .area: area.environment(\.panelPlace, .page(.area))
                    case .deck:
                        Group {
                            DeckPanel(model: deck, mover: mover, width: width - 36, focus: focus, frames: frames, act: act)
                            foot.padding(.top, 2)
                        }
                        .environment(\.panelPlace, .page(.deck))
                    }
                }
                .padding(footStays ? [.horizontal, .top] : .all, compact ? 13 : 18)
                // The longest words, as "Einstellungen", in one piece.
                .dynamicTypeSize(...(slim ? .accessibility4 : .accessibility5))
                .background(GeometryReader { Color.clear.preference(key: MoreBelow.self, value: $0.frame(in: .named(MoreBelow.panel)).maxY) })
                .overlay { MoreBelow.Cover() }
            }
            .scrollBounceBehavior(.basedOnSize)
            .accessibilityIdentifier("display.panel")
            .coordinateSpace(.named(MoreBelow.panel))
            .overlayPreferenceValue(MoreBelow.self) { MoreBelow.Hint(end: $0) }
            if footStays { foot.padding(.top, 12).padding([.horizontal, .bottom], 13).environment(\.panelPlace, .foot) }
        }
        .frame(width: width)
        .background(shape.fill(Color(hex: 0x111113)))
        .clipShape(shape)
        .overlay(shape.strokeBorder(Color(hex: 0x34343B), lineWidth: 1))
        .compositingGroup()
        .shadow(color: .black.opacity(0.55), radius: 24, y: 14)
        .foregroundStyle(Theme.text)
        .tint(Theme.accent)
        .environment(\.colorScheme, .dark)
    }

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: 26, style: .continuous) }

    private var tabs: some View {
        HStack(spacing: 4) {
            ForEach([Page.tiles, .deck], id: \.self) { tab in
                Button { act(.tab(tab)) } label: {
                    Group {
                        let title = tab == .deck ? L("Deck") : L("Screen")
                        if slim { Text(title) } else { Label(title, systemImage: tab == .deck ? "square.grid.2x2" : "display") }
                    }
                        .font(.app(15, .medium, relativeTo: .subheadline))
                        .lineLimit(1)
                        .minimumScaleFactor(0.6)
                        .foregroundStyle(page == tab ? Theme.text : Theme.textMuted)
                        .frame(maxWidth: .infinity, minHeight: 44)
                }
                .buttonStyle(PanelButtonStyle(fill: page == tab ? Color(hex: 0x303036) : .clear, radius: 11, focused: focus == .tab(tab)))
                .accessibilityAddTraits(page == tab ? .isSelected : [])
                .accessibilityIdentifier(tab == .deck ? "display.tab.deck" : "display.tab.screen")
                .panelItem(.tab(tab), frames)
            }
        }
        .padding(3)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Color(hex: 0x0A0A0B)))
    }

    // MARK: - Tiles

    private var tiles: some View {
        VStack(spacing: 10) {
            if screen.isSupported {
                EqualColumns(count: narrow ? 1 : modes.count, spacing: 10) {
                    ForEach(modes, id: \.self) { mode in
                        ModeCard(mode: mode, mac: mac, selected: screen.mode == mode, wide: compact || narrow && !slim, brief: compact,
                                 focused: focus == .mode(mode)) { act(.mode(mode)) }
                            .panelItem(.mode(mode), frames)
                            .disabled(!screen.offers(mode))
                    }
                }
                if !mac, !screen.offers(.tablet), facts.touch == nil {
                    note(L("Graphics tablet needs input. In Settings on this iPad, turn on \"Touch controls the PC\", then reconnect."), "info.circle")
                }
            }
            EqualColumns(count: tilesInARow, spacing: 10) {
                if facts.isTablet, screen.mode ?? .tablet == .tablet {
                    tabletTiles
                } else {
                    streamTiles
                }
            }
            if screen.mode == .secondScreen, turnComes || screen.can(.text) { textRow }
            if facts.hasSound, facts.soundHere, let both = screen.soundOnBoth {
                switchRow(.soundOnBoth, L("Play on your PC too", on: kind),
                          both ? L("The sound plays on both") : L("If possible, the sound plays only on this iPad"),
                          on: both, id: "display.soundOnBoth")
            }
            MicControl(mic: microphone, choice: $microphoneChoice, focus: focus == .microphone, frames: frames) { act(.microphone) }
            if let touch = facts.touch {
                switchRow(.touch, mac ? L("Touch controls your Mac") : L("Touch controls your PC"), touch ? L("Tap to click, drag to move") : L("Off. You can only look"),
                          on: touch, id: "display.touch")
            }
            if let drawing = facts.drawingMode {
                switchRow(.drawingMode, L("Drawing mode"),
                          L("While it's on, your fingers do nothing on the picture and the PC's sound is off.", on: kind),
                          on: drawing, id: "display.drawingMode")
            }
            if facts.pcDecides {
                // A PC as old as that has no text size.
                note(L("To change the mode, use EternalMonitor on your PC."), "info.circle")
            }
            if let failure = facts.failure {
                note(failure.sentence(mac: mac), "exclamationmark.triangle", Theme.warning)
                    .accessibilityIdentifier("display.screenFailure")
            }
            if !footStays { foot.padding(.top, 2) }
        }
    }

    @ViewBuilder private var streamTiles: some View {
        if facts.hasSound {
            tile(.sound, L("Sound"), facts.soundHere ? L("On this iPad") : L("On your PC", on: kind),
                 facts.soundHere ? "speaker.wave.2" : "speaker.slash", on: facts.soundHere, id: "display.sound")
        }
        if facts.hasKeyboard {
            tile(.keyboard, L("Keyboard"), facts.keyboardShown ? L("Showing") : L("Hidden"), "keyboard",
                 on: facts.keyboardShown, id: "display.keyboard")
        }
        if screen.mode == .secondScreen {
            if turnComes || screen.turn != nil {
                let upright = screen.turn == .upright
                tile(.turn, upright ? L("Sideways") : L("Upright"), upright ? L("Turn it back") : L("Tall screen"),
                     upright ? "rectangle.landscape.rotate" : "rectangle.portrait.rotate", on: upright,
                     changing: screen.isChanging(.turn), enabled: screen.can(.turn) && !comes, id: "display.turn")
            }
            tile(.position, L("Position"), screen.side?.words(mac: mac) ?? " ", "rectangle.on.rectangle",
                 changing: screen.isChanging(.side), enabled: screen.can(.side) && !comes, id: "display.position")
            if facts.hasBars, !comes { pictureTile }
            if mac { stayAwakeTile }
        } else {
            pictureTile
            stayAwakeTile
        }
    }

    private var pictureTile: some View {
        tile(.fit, L("Picture"), facts.fills ? L("Fill the screen") : L("Show everything"),
             facts.fills ? "arrow.up.left.and.arrow.down.right" : "arrow.down.right.and.arrow.up.left",
             on: facts.fills, changing: screen.isChanging(.fit), id: "display.pictureFit")
    }

    private var stayAwakeTile: some View {
        tile(.stayAwake, L("Stay awake"), facts.staysAwake ? L("On") : L("Off"), "sun.max",
             on: facts.staysAwake, id: "display.stayAwake")
    }

    @ViewBuilder private var tabletTiles: some View {
        if DeviceNoun.takesPencil {
            tile(.tool, L("Draw with"), facts.tool == .pencil ? L("Apple Pencil") : L("Finger"),
                 facts.tool == .pencil ? "applepencil" : "hand.point.up.left", lit: true, id: "tablet.tool")
        }
        tile(.area, L("Drawing area"), facts.area == TabletLayout() && facts.target.unitRect.size == CGSize(width: 1, height: 1) ? L("Whole iPad") : L("Changed"), "crop",
             id: "tablet.area")
        tile(.dim, L("Dim screen"), facts.dimmed ? L("On") : L("Off"), "moon", on: facts.dimmed, enabled: facts.canDim, id: "tablet.blank")
        tile(.moveOnly, L("Move without clicking"), facts.moveOnly ? L("On") : L("Off"), "cursorarrow.motionlines",
             on: facts.moveOnly, id: "tablet.moveOnly")
        tile(.grid, L("Grid"), facts.grid.words, "grid", on: facts.grid != .off, id: "tablet.grid")
        tile(.strokes, L("Show strokes"), facts.strokes.words, "scribble.variable", on: facts.strokes != .off, id: "tablet.strokes")
    }

    private func tile(_ action: Action, _ title: String, _ detail: String, _ symbol: String, on: Bool = false, lit: Bool = false,
                      changing: Bool = false, enabled: Bool = true, id: String) -> some View {
        // One long word gets a little smaller before it breaks.
        let word = DeviceNoun.isPhone && !title.contains(" ")
        return Button { act(action) } label: {
            VStack(alignment: .leading, spacing: 7) {
                ZStack(alignment: .leading) {
                    Image(systemName: symbol)
                        .font(.system(size: 18, weight: .regular))
                        .foregroundStyle(on || lit ? Theme.accent : Theme.textMuted)
                        .opacity(changing ? 0 : 1)
                    if changing { ProgressView().controlSize(.small).tint(Theme.accent) }
                }
                .frame(height: 22)
                VStack(alignment: .leading, spacing: 3) {
                    Text(title).font(.app(15, .medium, relativeTo: .subheadline)).foregroundStyle(Theme.text)
                        .lineLimit(word ? 1 : nil)
                        .minimumScaleFactor(word ? 0.8 : 1)
                    Text(changing ? L("Changing…") : detail)
                        .font(.app(13.5, relativeTo: .footnote)).foregroundStyle(Theme.textMuted)
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            .multilineTextAlignment(.leading)
            .padding(.horizontal, 14)
            .padding(.vertical, 13)
            .frame(maxWidth: .infinity, minHeight: 78, maxHeight: .infinity, alignment: .topLeading)
        }
        .buttonStyle(PanelButtonStyle(fill: Theme.surfaceRaised, focused: focus == action))
        .accessibilityLabel(title)
        .accessibilityValue(changing ? L("Changing…") : detail)
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityIdentifier(id)
        .panelItem(action, frames)
        .disabled(!enabled)
    }

    private var textRow: some View {
        let layout = narrow ? AnyLayout(VStackLayout(alignment: .leading, spacing: 10)) : AnyLayout(HStackLayout(spacing: 16))
        // While the second screen comes, its size isn't known yet.
        let changing = screen.isChanging(.text) || (comes && screen.text == nil)
        return layout {
            VStack(alignment: .leading, spacing: 3) {
                Text(L("Text size")).font(.app(15, .medium, relativeTo: .subheadline))
                Text(changing ? L("Changing…") : screen.text?.words ?? L("Set on your PC", on: kind))
                    .font(.app(13.5, relativeTo: .footnote))
                    .foregroundStyle(Theme.textMuted)
            }
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("display.text")
            // The chosen size says the same.
            .accessibilityHidden(screen.text != nil)
            if !narrow { Spacer(minLength: 0) }
            HStack(spacing: 0) {
                // From small to large in every language.
                ForEach(Array(ScreenControls.TextSize.allCases.enumerated()), id: \.element) { at, size in
                    let chosen = screen.text == size
                    Button { act(.text(size)) } label: {
                        Text(verbatim: "A")
                            .font(.system(size: [12, 15, 19][at], weight: .medium))
                            .foregroundStyle(chosen ? Theme.text : Theme.textMuted)
                            .frame(width: 62, height: 44)
                            .background(RoundedRectangle(cornerRadius: 9, style: .continuous)
                                .fill(chosen ? Color(hex: 0x303036) : .clear))
                    }
                    .buttonStyle(PanelButtonStyle(fill: .clear, radius: 9, focused: focus == .text(size)))
                    .accessibilityLabel(L("Text size"))
                    .accessibilityValue(chosen && changing ? L("Changing…") : size.words)
                    .accessibilityAddTraits(chosen ? .isSelected : [])
                    .accessibilityIdentifier("display.text.\(size.rawValue)")
                    .panelItem(.text(size), frames)
                }
            }
            .padding(2)
            .background(RoundedRectangle(cornerRadius: 11, style: .continuous).fill(Color(hex: 0x0A0A0B)))
            .environment(\.layoutDirection, .leftToRight)
            .disabled(!screen.can(.text) || comes)
        }
        .padding(.leading, 16)
        .padding(.trailing, 12)
        .padding(.vertical, 11)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 16, style: .continuous).fill(Theme.surfaceRaised))
    }

    private func switchRow(_ action: Action, _ title: String, _ detail: String, on: Bool, id: String) -> some View {
        Button { act(action) } label: {
            HStack(spacing: 16) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(title).font(.app(15, .medium, relativeTo: .subheadline)).foregroundStyle(Theme.text)
                    Text(detail)
                        .font(.app(13.5, relativeTo: .footnote)).foregroundStyle(Theme.textMuted)
                }
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                // The whole row switches it.
                Toggle("", isOn: .constant(on)).labelsHidden().allowsHitTesting(false)
            }
            .padding(.leading, 16)
            .padding(.trailing, 12)
            .padding(.vertical, 11)
            .frame(maxWidth: .infinity, minHeight: 62)
        }
        .buttonStyle(PanelButtonStyle(fill: Theme.surfaceRaised, focused: focus == action))
        .accessibilityRepresentation {
            Toggle(isOn: .init { on } set: { _ in act(action) }) { Text(title) }
                .accessibilityHint(detail)
                .accessibilityIdentifier(id)
        }
        .panelItem(action, frames)
    }

    private func note(_ text: String, _ symbol: String, _ color: Color = Theme.textMuted) -> some View {
        Label { Text(text).fixedSize(horizontal: false, vertical: true) } icon: { Image(systemName: symbol) }
            .font(.app(14, relativeTo: .footnote))
            .foregroundStyle(color)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 4)
            .padding(.vertical, 2)
    }

    private var foot: some View {
        let layout = narrow ? AnyLayout(VStackLayout(alignment: .leading, spacing: 10)) : AnyLayout(HStackLayout(spacing: 10))
        return layout {
            HStack(spacing: 10) {
                StatusDot(color: facts.link.isGood ? Theme.accent : Theme.warning, size: 8)
                if let kind = facts.pc?.kind { Image(systemName: kind.symbol).accessibilityLabel(kind.words) }
                // A long name gives way to how the link is.
                Text(facts.link.words(pc: facts.pc)).lineLimit(1).truncationMode(.middle)
            }
            .font(.app(14, relativeTo: .subheadline))
            .foregroundStyle(Theme.textMuted)
            .padding(.leading, 4)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("display.signal")
            if !narrow { Spacer(minLength: 0) }
            buttonRow {
                Button { act(.settings) } label: { footLabel(L("Settings"), Theme.textMuted) }
                    .buttonStyle(PanelButtonStyle(fill: .clear, radius: 14, focused: focus == .settings))
                    .accessibilityIdentifier("display.settings")
                    .panelItem(.settings, frames)
                Button { act(.disconnect) } label: { footLabel(L("Disconnect"), Theme.danger) }
                    .buttonStyle(PanelButtonStyle(fill: .clear, border: Theme.danger.opacity(0.35), radius: 14,
                                                  focused: focus == .disconnect))
                    .accessibilityIdentifier("display.disconnect")
                    .panelItem(.disconnect, frames)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func buttonRow(@ViewBuilder _ buttons: () -> some View) -> some View {
        let layout = slim ? AnyLayout(VStackLayout(alignment: .leading, spacing: 10)) : AnyLayout(HStackLayout(spacing: 10))
        return layout(buttons)
    }

    private func footLabel(_ title: String, _ color: Color) -> some View {
        ButtonText { Text(title) }
            .font(.app(16, .medium, relativeTo: .callout))
            .foregroundStyle(color)
            .padding(.horizontal, 17)
            .padding(.vertical, 8)
            .frame(minHeight: 46)
    }

    // MARK: - Position

    private var position: some View {
        VStack(spacing: 6) {
            Text(L("Where is this iPad?"))
                .font(.app(18, .semibold, relativeTo: .headline))
                .accessibilityAddTraits(.isHeader)
            Text(mac ? L("Tap the side of your Mac it sits on.") : L("Tap the side of your PC it sits on."))
                .font(.app(15, relativeTo: .subheadline))
                .foregroundStyle(Theme.textMuted)
            // The desk: left is left in every language.
            Grid(horizontalSpacing: 6, verticalSpacing: 6) {
                GridRow { gap; place(.above, 92, 44); gap }
                GridRow {
                    place(.left, 52, 58)
                    Text(mac ? "Mac" : L("PC"))
                        .font(.app(14, .medium, relativeTo: .footnote))
                        .lineLimit(1)
                        .minimumScaleFactor(0.4)
                        .padding(.horizontal, 6)
                        .frame(width: 92, height: 58)
                        .background(RoundedRectangle(cornerRadius: 9, style: .continuous).fill(Color(hex: 0x3A3B42)))
                        .accessibilityHidden(true)
                    place(.right, 52, 58)
                }
                GridRow { gap; place(.below, 92, 44); gap }
            }
            .environment(\.layoutDirection, .leftToRight)
            .padding(.top, 10)
            Text(screen.isChanging(.side) ? L("Changing…") : screen.side?.words(mac: mac) ?? " ")
                .font(.app(14, relativeTo: .footnote))
                .foregroundStyle(Theme.textMuted)
                .padding(.top, 4)
                .accessibilityIdentifier("display.side")
                // The chosen side says the same. Between monitors none is.
                .accessibilityHidden(screen.side != .between)
            if let failure = facts.failure { note(failure.sentence(mac: mac), "exclamationmark.triangle", Theme.warning) }
            done
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity)
    }

    private var gap: some View { Color.clear.frame(width: 1, height: 1) }

    private func place(_ side: ScreenControls.Side, _ width: CGFloat, _ height: CGFloat) -> some View {
        let shape = RoundedRectangle(cornerRadius: 9, style: .continuous)
        let chosen = screen.side == side
        return Button { act(.side(side)) } label: {
            ZStack {
                if chosen {
                    shape.fill(Theme.accent)
                    if screen.isChanging(.side) { ProgressView().controlSize(.small).tint(Theme.onAccent) }
                } else {
                    shape.strokeBorder(Color(hex: 0x6B6C76), style: StrokeStyle(lineWidth: 1.5, dash: [4, 3]))
                }
            }
            .frame(width: width, height: height)
        }
        .buttonStyle(PanelButtonStyle(fill: .clear, radius: 9, focused: focus == .side(side)))
        .accessibilityLabel(side.words(mac: mac))
        .accessibilityValue(chosen && screen.isChanging(.side) ? L("Changing…") : "")
        .accessibilityAddTraits(chosen ? .isSelected : [])
        .accessibilityIdentifier("display.side.\(side.rawValue)")
        .panelItem(.side(side), frames)
        .disabled(!screen.can(.side))
    }

    private var done: some View {
        Button { act(.done) } label: {
            footLabel(L("Done"), Theme.text)
        }
        .buttonStyle(PanelButtonStyle(fill: Theme.surfaceRaised, border: Theme.borderStrong, radius: 14, focused: focus == .done))
        .accessibilityIdentifier("display.done")
        .panelItem(.done, frames)
        .padding(.top, 6)
    }

    // MARK: - Drawing area

    private var area: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(L("Drawing area"))
                .font(.app(18, .semibold, relativeTo: .headline))
                .accessibilityAddTraits(.isHeader)
            Text(facts.moveOnly ? L("The pointer moves without clicking. Use your keyboard or mouse to click.")
                 : facts.tool == .finger ? L("Touch to click. Drag to draw or move the pointer.")
                 : facts.hasPen ? L("Rest your hand on the iPad. Only Apple Pencil controls the PC.")
                 : DeviceNoun.isPhone ? L("This PC accepts Apple Pencil as a mouse. Tilt is unavailable.")
                 : L("This PC accepts Apple Pencil as a mouse. Pressure and tilt are unavailable."))
                .font(.app(14, relativeTo: .footnote))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            Toggle(L("Match display proportions"), isOn: .init { facts.area.matchDisplay } set: { _ in act(.matchDisplay) })
                .font(.app(15, relativeTo: .subheadline))
                .dynamicTypeSize(...(slim ? .accessibility2 : .accessibility5))
                .panelFocus(focus == .matchDisplay)
                .panelItem(.matchDisplay, frames)
            Toggle(L("Fine adjustments"), isOn: .init { facts.fineArea } set: { _ in act(.fineArea) })
                .font(.app(15, relativeTo: .subheadline))
                .accessibilityIdentifier("tablet.fine")
                .panelFocus(focus == .fineArea)
                .panelItem(.fineArea, frames)
            if facts.fineArea { drawingMap }
            if facts.fineArea && facts.editingMonitor {
                slider(.targetWidth, L("Width"), facts.target.width)
                slider(.targetHeight, L("Height"), facts.target.height)
                slider(.targetX, L("Horizontal position"), facts.target.horizontal)
                    .disabled(facts.target.width >= 1)
                slider(.targetY, L("Vertical position"), facts.target.vertical)
                    .disabled(facts.target.height >= 1)
            } else {
                slider(.size, L("Size"), facts.area.scale)
                slider(.horizontal, L("Horizontal position"), facts.area.horizontal)
                slider(.vertical, L("Vertical position"), facts.area.vertical)
            }
            buttonRow {
                Button { act(.resetArea) } label: { footLabel(L("Reset area"), Theme.textMuted) }
                    .buttonStyle(PanelButtonStyle(fill: .clear, radius: 14, focused: focus == .resetArea))
                    .accessibilityIdentifier("tablet.reset")
                    .panelItem(.resetArea, frames)
                    // In line with the text above it.
                    .padding(.leading, -17)
                if !slim { Spacer(minLength: 0) }
                done
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var drawingMap: some View {
        VStack(alignment: .leading, spacing: 10) {
            let layout = slim ? AnyLayout(VStackLayout()) : AnyLayout(HStackLayout())
            layout {
                areaChoice(false, L("On this iPad"))
                areaChoice(true, L("On the monitor"))
            }
            DrawingAreaMap(area: facts.area, target: facts.target, monitor: facts.editingMonitor,
                           available: facts.tabletSpace, display: facts.monitorSpace) { x, y in
                if let x { slide(facts.editingMonitor ? .targetX : .horizontal, x) }
                if let y { slide(facts.editingMonitor ? .targetY : .vertical, y) }
            }
            Text(facts.editingMonitor
                 ? L("Choose where the pointer can reach on this monitor. This clears when the monitor or session changes.")
                 : L("Make the drawing area smaller, then drag it to where your hand rests."))
                .font(.app(14, relativeTo: .footnote))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func areaChoice(_ monitor: Bool, _ title: String) -> some View {
        let selected = facts.editingMonitor == monitor
        let action = Action.editMonitor(monitor)
        return Button { act(action) } label: {
            Text(title).font(.app(14, .medium, relativeTo: .subheadline))
                .foregroundStyle(selected ? Theme.accent : Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 8)
                .frame(maxWidth: .infinity, minHeight: 44)
        }
        .buttonStyle(PanelButtonStyle(fill: selected ? Theme.accent.opacity(0.1) : Theme.surfaceRaised,
                                      radius: 12, focused: focus == action))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier(monitor ? "tablet.target" : "tablet.surface")
        .panelItem(action, frames)
    }

    private func slider(_ slider: Slider, _ title: String, _ value: Double) -> some View {
        let digits = facts.fineArea ? 1 : 0
        let amount = Text(value, format: .percent.precision(.fractionLength(digits)))
        let binding = Binding<Double>(get: { value }, set: { slide(slider, $0) })
        return VStack(spacing: 4) {
            let layout = slim ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0)) : AnyLayout(HStackLayout())
            layout {
                Text(title).font(.app(15, relativeTo: .subheadline))
                    .fixedSize(horizontal: false, vertical: slim)
                if !slim { Spacer() }
                amount.font(.appMono(14)).foregroundStyle(Theme.textMuted)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityHidden(true)
            // Rounded here: a `step` draws a dot for each on newer iPadOS.
            HStack(spacing: 12) {
                SwiftUI.Slider(value: binding, in: slider.range) { Text(title) }
                    .accessibilityValue(amount)
                    .accessibilityIdentifier("tablet.\(slider)")
                if facts.fineArea {
                    Stepper(value: binding, in: slider.range, step: 0.001) { Text(title) }
                        .labelsHidden()
                        .accessibilityValue(amount)
                        .accessibilityIdentifier("tablet.step.\(slider)")
                }
            }
        }
        .panelFocus(focus == .slider(slider))
        .panelItem(.slider(slider), frames)
    }
}

// MARK: - Words

extension ScreenControls.Side {
    func words(mac: Bool) -> String {
        switch self {
        case .left: mac ? L("Left of Mac") : L("Left of PC")
        case .right: mac ? L("Right of Mac") : L("Right of PC")
        case .above: mac ? L("Above Mac") : L("Above PC")
        case .below: mac ? L("Below Mac") : L("Below PC")
        case .between: L("Between your monitors")
        }
    }
}

extension ScreenControls.TextSize {
    var words: String {
        switch self {
        case .moreRoom: L("More room for windows")
        case .normal: L("Normal")
        case .bigger: L("Bigger and easier to tap")
        }
    }
}

extension TabletGrid {
    var words: String {
        switch self {
        case .off: L("Off")
        case .wide: L("Wide")
        case .fine: L("Fine")
        }
    }
}

extension TabletStrokes {
    var words: String {
        switch self {
        case .off: L("Off")
        case .fading: L("For a few seconds")
        }
    }
}

extension ScreenControls.Mode {
    var title: String {
        switch self {
        case .secondScreen: L("Second screen")
        case .mirror: L("Mirror")
        case .tablet: L("Graphics tablet")
        }
    }

    func detail(mac: Bool) -> String {
        switch self {
        case .secondScreen: L("More room for your windows")
        case .mirror: mac ? L("Same picture as your Mac") : L("Same picture as your PC")
        case .tablet: L("Draw here, watch your PC")
        }
    }

    /// While the PC changes to it.
    func coming(mac: Bool) -> String {
        switch self {
        case .secondScreen: L("Adding your second screen")
        case .mirror: mac ? L("Showing your Mac") : L("Showing your PC")
        case .tablet: L("Getting your tablet ready")
        }
    }
}

extension ScreenControls.Failure {
    func sentence(mac: Bool) -> String {
        switch kind {
        case .mode:
            switch ScreenControls.Mode(rawValue: value) {
            case .secondScreen: mac ? L("Your Mac couldn't add the second screen.") : L("Your PC couldn't add the second screen.")
            case .tablet: L("Your PC couldn't change to Graphics tablet.")
            default: mac ? L("Your Mac couldn't change to Mirror.") : L("Your PC couldn't change to Mirror.")
            }
        case .side: mac ? L("Your Mac couldn't move this screen.") : L("Your PC couldn't move this screen.")
        case .turn: L("Your PC couldn't turn this screen.")
        case .text: mac ? L("Your Mac couldn't change the text size.") : L("Your PC couldn't change the text size.")
        // The tour never fails.
        case .fit, .tour, .sound: mac ? L("Your Mac couldn't change the picture.") : L("Your PC couldn't change the picture.")
        }
    }
}

extension ControlPanel.Facts.Link {
    var isGood: Bool {
        switch self {
        case .cable, .changing: true
        case .wifi(let bars): bars > 1
        case .lost: false
        }
    }

    func words(pc: Computer?) -> String {
        let pc = pc?.fullInText ?? L("Your computer")
        return switch self {
        case .cable: L("\(pc), cable")
        case .wifi(3...): L("\(pc), strong Wi-Fi")
        case .wifi(2): L("\(pc), Wi-Fi")
        case .wifi: L("\(pc), weak Wi-Fi")
        // Between the PC's two modes there is no session.
        case .changing: L("Changing…")
        case .lost: L("Reconnecting to \(pc)")
        }
    }
}

// MARK: - Parts

private struct ModeCard: View {
    let mode: ScreenControls.Mode
    let mac: Bool
    let selected: Bool
    /// One below the other, with the picture at the side.
    let wide: Bool
    /// Its name alone.
    let brief: Bool
    let focused: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            let layout = wide ? AnyLayout(HStackLayout(spacing: brief ? 10 : 14)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 10))
            // A long word gets a little smaller before it breaks.
            let lines = brief ? mode.title.split(separator: " ").count : nil
            layout {
                ModePicture(mode: mode, on: selected)
                VStack(alignment: .leading, spacing: 4) {
                    Text(mode.title)
                        .font(.app(16, .semibold, relativeTo: .headline))
                        .foregroundStyle(Theme.text)
                        .lineLimit(lines)
                        .minimumScaleFactor(brief ? 0.65 : 1)
                    if !brief {
                        Text(mode.detail(mac: mac))
                            .font(.app(14, relativeTo: .subheadline))
                            .foregroundStyle(Theme.textMuted)
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            .multilineTextAlignment(.leading)
            .padding(.horizontal, brief ? 11 : 15)
            .padding(.vertical, brief ? 9 : 13)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: brief ? .leading : .topLeading)
        }
        .buttonStyle(PanelButtonStyle(fill: selected ? Color(hex: 0x1D1F12) : Theme.surface,
                                      border: selected ? Theme.accent : Theme.border, focused: focused))
        .accessibilityLabel(mode.title)
        .accessibilityHint(mode.detail(mac: mac))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("display.mode.\(mode.rawValue)")
    }
}

/// The PC's monitor and the iPad beside it, and what each shows.
private struct ModePicture: View {
    let mode: ScreenControls.Mode
    let on: Bool

    var body: some View {
        Canvas { context, _ in
            let line = GraphicsContext.Shading.color(on ? Theme.accent : Color(hex: 0x74757F))
            let stroke = StrokeStyle(lineWidth: 1.6, lineCap: .round, lineJoin: .round)
            func rounded(_ rect: CGRect, _ radius: CGFloat) -> Path {
                Path(roundedRect: rect, cornerRadius: radius, style: .continuous)
            }
            context.stroke(rounded(CGRect(x: 1, y: 1, width: 33, height: 21), 3), with: line, style: stroke)
            var stand = Path()
            stand.move(to: CGPoint(x: 17.5, y: 22)); stand.addLine(to: CGPoint(x: 17.5, y: 27))
            stand.move(to: CGPoint(x: 11.5, y: 27)); stand.addLine(to: CGPoint(x: 23.5, y: 27))
            context.stroke(stand, with: line, style: stroke)
            context.stroke(rounded(CGRect(x: 39, y: 7, width: 19, height: 15), 3), with: line, style: stroke)
            switch mode {
            case .secondScreen, .mirror:
                context.fill(rounded(CGRect(x: 6, y: 6, width: 13, height: 9), 1.5), with: line)
                var other = context
                if mode == .secondScreen { other.opacity = 0.55 }
                other.fill(rounded(mode == .mirror ? CGRect(x: 43, y: 11, width: 7, height: 5)
                                   : CGRect(x: 43, y: 11, width: 11, height: 7), 1), with: line)
            case .tablet:
                var ink = Path()
                ink.move(to: CGPoint(x: 6.5, y: 14))
                ink.addCurve(to: CGPoint(x: 28.5, y: 9), control1: CGPoint(x: 13, y: 2), control2: CGPoint(x: 18, y: 22))
                context.stroke(ink, with: line, style: stroke)
                var pen = Path()
                pen.move(to: CGPoint(x: 45, y: 18)); pen.addLine(to: CGPoint(x: 52.5, y: 11))
                context.stroke(pen, with: line, style: StrokeStyle(lineWidth: 2.4, lineCap: .round))
            }
        }
        .frame(width: 60, height: 29)
        .environment(\.layoutDirection, .leftToRight)
        .accessibilityHidden(true)
    }
}

struct PanelButtonStyle: ButtonStyle {
    var fill: Color
    var border: Color = .clear
    var radius: CGFloat = 16
    var focused = false
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        configuration.label
            .background(shape.fill(fill))
            .background(shape.fill(Color.white.opacity(configuration.isPressed ? 0.12 : 0)))
            .overlay(shape.strokeBorder(border, lineWidth: 1))
            .overlay(shape.strokeBorder(Theme.text, lineWidth: focused ? 2.5 : 0))
            .contentShape(shape)
            .contentShape(.hoverEffect, shape)
            .hoverEffect(.highlight)
            .opacity(!isEnabled ? 0.45 : configuration.isPressed ? 0.82 : 1)
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .animation(Motion.press, value: configuration.isPressed)
    }
}

/// Scrolls to what the tour points at, and to what the keyboard is on where
/// that is out of sight.
private struct TourScroll<Content: View>: View {
    let focus: ControlPanel.Action?
    let frames: PanelFrames
    @ViewBuilder let content: Content
    @Environment(\.tourTarget) private var target
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                content.onGeometryChange(for: CGRect.self) { $0.frame(in: .named(PanelFrames.space)) } action: { frames.content = $0 }
            }
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .named(PanelFrames.space)) } action: { frames.window = $0 }
            .onChange(of: reduceMotion, initial: true) { _, reduceMotion in
                frames.reveal = { control in
                    withAnimation(reduceMotion ? nil : Motion.screen) { reader.scrollTo(control, anchor: .center) }
                }
            }
            // Laid out by then.
            .task(id: target) { if let target { frames.reveal?(target) } }
            // With rapid Tab presses an earlier animated scroll can carry a
            // later, already visible control out of view. Keep keyboard focus
            // and the viewport in step. The tour can still animate.
            .task(id: focus) {
                if let focus, frames.hides(focus) {
                    withAnimation(nil) { reader.scrollTo(focus, anchor: .center) }
                }
            }
        }
    }
}

/// As tall as its content, or as there is room for, and then the first part
/// scrolls. A second one stays below it.
private struct FitOrScroll: Layout {
    private func below(_ width: CGFloat?, _ subviews: Subviews) -> CGFloat {
        subviews.dropFirst().reduce(0) { $0 + $1.sizeThatFits(.init(width: width, height: nil)).height }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let whole = subviews[0].sizeThatFits(.init(width: proposal.width, height: nil))
        return CGSize(width: whole.width, height: min(whole.height + below(proposal.width, subviews), proposal.height ?? .infinity))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY + max(0, bounds.height - below(bounds.width, subviews))
        subviews[0].place(at: bounds.origin, proposal: .init(width: bounds.width, height: y - bounds.minY))
        for part in subviews.dropFirst() {
            part.place(at: CGPoint(x: bounds.minX, y: y), proposal: .init(width: bounds.width, height: nil))
            y += part.sizeThatFits(.init(width: bounds.width, height: nil)).height
        }
    }
}

/// Where a scrolling panel ends. While that is out of sight, its edge shows
/// that something follows.
struct MoreBelow: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static let panel = "panel"
    /// How much has to follow, and how much of the edge is dark then.
    static let least: CGFloat = 24, dark: CGFloat = 32
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }

    /// Nobody sees a button in the dark, so a tap there does nothing. It's in
    /// what scrolls, so a finger can still scroll from there.
    struct Cover: View {
        var body: some View {
            GeometryReader { content in
                if let seen = content.bounds(of: .scrollView), content.size.height > seen.maxY + least {
                    Color.clear
                        .contentShape(Rectangle())
                        .onTapGesture {}
                        .frame(height: dark)
                        .offset(y: seen.maxY - dark)
                }
            }
            .accessibilityHidden(true)
        }
    }

    struct Hint: View {
        let end: CGFloat

        var body: some View {
            GeometryReader { room in
                let more = end > room.size.height + MoreBelow.least
                Image(systemName: "chevron.compact.down")
                    .font(.system(size: 20, weight: .medium))
                    .foregroundStyle(Theme.textMuted)
                    .padding(.bottom, 6)
                    .frame(maxWidth: .infinity, maxHeight: 2 * MoreBelow.dark, alignment: .bottom)
                    .background(LinearGradient(colors: [Color(hex: 0x111113).opacity(0), Color(hex: 0x111113)], startPoint: .top, endPoint: .center))
                    .frame(maxHeight: .infinity, alignment: .bottom)
                    .opacity(more ? 1 : 0)
                    .animation(Motion.fade, value: more)
            }
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        }
    }
}

/// Equal columns, and every row as tall as its tallest.
struct EqualColumns: Layout {
    let count: Int
    let spacing: CGFloat

    private func rows(_ width: CGFloat, _ subviews: Subviews) -> (column: CGFloat, heights: [CGFloat]) {
        let column = max(0, (width - spacing * CGFloat(count - 1)) / CGFloat(count))
        let heights = stride(from: 0, to: subviews.count, by: count).map { start in
            subviews[start..<min(start + count, subviews.count)]
                .map { $0.sizeThatFits(.init(width: column, height: nil)).height }.max() ?? 0
        }
        return (column, heights)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.replacingUnspecifiedDimensions().width
        let heights = rows(width, subviews).heights
        return CGSize(width: width, height: heights.reduce(0, +) + spacing * CGFloat(max(0, heights.count - 1)))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let (column, heights) = rows(bounds.width, subviews)
        var y = bounds.minY
        for (row, height) in heights.enumerated() {
            for at in row * count..<min((row + 1) * count, subviews.count) {
                let x = bounds.minX + CGFloat(at % count) * (column + spacing)
                subviews[at].place(at: CGPoint(x: x, y: y), proposal: .init(width: column, height: height))
            }
            y += height + spacing
        }
    }
}

extension View {
    /// Tells the hardware keyboard where `action` is on the screen.
    func panelItem(_ action: ControlPanel.Action, _ frames: PanelFrames) -> some View {
        modifier(PanelItem(action: action, frames: frames))
    }

    fileprivate func panelFocus(_ focused: Bool) -> some View {
        padding(6)
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Theme.text, lineWidth: focused ? 2.5 : 0))
            .padding(-6)
    }
}

private struct PanelItem: ViewModifier {
    let action: ControlPanel.Action
    let frames: PanelFrames
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.tourTarget) private var tourTarget
    @Environment(\.panelPlace) private var place
    @State private var id = UUID()

    func body(content: Content) -> some View {
        content
            .overlay {
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .strokeBorder(Theme.accent, lineWidth: 2.5)
                    .padding(-4)
                    .opacity(tourTarget == action ? 1 : 0)
                    .animation(Motion.fade, value: tourTarget == action)
                    .allowsHitTesting(false)
            }
            .anchorPreference(key: TourPlaces.self, value: .bounds) { TourPlaces(control: tourTarget == action ? $0 : nil) }
            .id(action)
            .background(GeometryReader { geometry in
                // The keyboard passes over what can't be pressed.
                let item = PanelFrames.Item(action: action, place: place, frame: geometry.frame(in: .named(PanelFrames.space)), isOn: isEnabled)
                Color.clear
                    .onAppear { frames.note(item, of: id) }
                    .onChange(of: item) { _, now in frames.note(now, of: id) }
            })
            .onDisappear { frames.note(nil, of: id) }
    }
}

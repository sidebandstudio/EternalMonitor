import SwiftUI

/// The buttons as all this device shows. They stay while the connection is
/// gone, and say so, until the computer is back.
struct DeckScreen: View {
    @EnvironmentObject private var connection: ConnectionManager
    @EnvironmentObject private var settings: AppSettings
    @EnvironmentObject private var controls: StreamControlsModel
    @ObservedObject var model: DeckModel
    /// The same as `controls.deckMover`, to see what it does.
    @ObservedObject var mover: DeckMover
    @ObservedObject var camera: CameraModel
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var computers = ComputerNames.shared

    @State private var editing = false
    @State private var shown: UInt32?
    /// Nobody touched it for a while.
    private enum Dimmed {
        case not
        /// Spares the screen. All of it can be read and pressed.
        case little
        /// The buttons do nothing now, as the computer is away.
        case dark
    }
    @State private var dimmed = Dimmed.not
    /// This view, among those that keep the screen on.
    @State private var id = UUID()
    @State private var touched: Date?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var direction

    private var secondsToDim: Double {
        #if DEBUG
        if touched == nil, let seconds = UIPreview.secondsToDim { return seconds }
        #endif
        return isThere ? 600 : 60
    }
    /// The buttons work.
    private var isThere: Bool { model.isConnected && trouble == nil }
    /// One page at a time, also where they fit together.
    @AppStorage("deck.largeKeys") private var largeKeys = false
    @State private var fitsTwo = false
    private static let headerHeight: CGFloat = 52

    private var pages: [Deck.Page] { mover.arranged(model.deck.pages ?? []) }

    /// What the camera's bar takes of the bottom, once no button is held: that
    /// one stays under the finger.
    @State private var barRoom: CGFloat = 0
    /// The header reaches the corner with the system camera indicator.
    @State private var atTheCorner = false
    private var isFilming: Bool { camera.phase.isFilming }

    private func makeRoom() {
        guard mover.held == nil, barRoom != camera.barRoom else { return }
        withAnimation(reduceMotion ? nil : Motion.gentle) { barRoom = camera.barRoom }
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            if let trouble { note(trouble) }
            DeckEditing(model: model, isOn: editing) { editor in
                GeometryReader { room in
                    if model.deck.pages == nil {
                        ProgressView().tint(Theme.accent).frame(maxWidth: .infinity, maxHeight: .infinity)
                            .accessibilityLabel(L("Getting your buttons"))
                    } else {
                        keys(editor, room.size, room.safeAreaInsets)
                    }
                }
            }
            // Undo and what went wrong stand at the lower edge too.
            .padding(.bottom, barRoom)
        }
        .onChange(of: camera.barRoom, initial: true) { makeRoom() }
        .onChange(of: mover.held == nil) { makeRoom() }
        .foregroundStyle(Theme.text)
        .background(Theme.canvas.ignoresSafeArea())
        .overlay {
            DeckLifted(mover: mover, lifted: mover.lifted, model: model, isKeys: true, editor: DeckEditor(isOn: editing, edit: { _ in }, change: { _ in }))
        }
        .overlay {
            // Only there while it is dark. On iOS 17 and 18 VoiceOver finds
            // nothing under it, even where it takes no touches.
            if dimmed != .not {
                Color.black.opacity(dimmed == .dark ? 0.7 : 0.35)
                    .ignoresSafeArea()
                    // The first touch in the dark only wakes it.
                    .onTapGesture(perform: touch)
                    .allowsHitTesting(dimmed == .dark)
                    .accessibilityHidden(true)
                    .transition(.opacity)
            }
        }
        // Not a gesture over everything: on iOS 17 that took every press.
        .onChange(of: model.used) { touch() }
        .onChange(of: shown) { touch() }
        .onChange(of: editing) { touch() }
        .onChange(of: controls.hasSheet) { touch() }
        .onChange(of: isThere) { touch() }
        .animation(reduceMotion ? nil : .easeInOut(duration: dimmed == .not ? 0.15 : dimmed == .dark ? 1.2 : 2.5), value: dimmed)
        .task(id: touched) {
            try? await Task.sleep(for: .seconds(secondsToDim))
            if !Task.isCancelled, !editing, !controls.hasSheet, mover.held == nil, settings.keepScreenAwake { dimmed = isThere ? .little : .dark }
        }
        .statusBarHidden()
        .onAppear {
            model.look(true)
            Haptics.prepare(.key)
        }
        .onDisappear {
            model.look(false)
            StaysAwake.forDeck(id, false)
        }
        // A computer that is gone for long, for the night most likely, lets
        // this device sleep too.
        .task(id: StayingAwake(isOn: settings.keepScreenAwake, isConnected: model.isConnected)) {
            StaysAwake.forDeck(id, settings.keepScreenAwake)
            guard !model.isConnected else { return }
            try? await Task.sleep(for: .seconds(Self.secondsAwakeAlone))
            if !Task.isCancelled { StaysAwake.forDeck(id, false) }
        }
        .sheet(isPresented: $controls.settings) { SettingsView().appLanguage() }
    }

    private struct StayingAwake: Equatable { let isOn: Bool, isConnected: Bool }
    private static let secondsAwakeAlone = 600.0

    private func touch() {
        dimmed = .not
        touched = Date()
    }

    /// Why the buttons can't be used now.
    private var trouble: String? {
        if connection.isSwitchingDeck { return nil }
        if model.isConnected, !connection.signalLost { return model.deck.notReady }
        return connection.problem == .pcAsleep ? L("Asleep. The buttons come back when it wakes up.")
            : L("No connection. Trying again by itself.")
    }

    /// The same while the connection comes back.
    private var computer: Computer? { connection.deckComputer }

    private var header: some View {
        ViewThatFits(in: .horizontal) {
            bar(says: true)
            // The button's word goes before the computer's name does.
            bar(says: false)
        }
        // The dot's light begins where the keys do, and the last symbol ends
        // where they end: its place to touch is wider than it is.
        .padding(.leading, DeckLayout.margin + 5)
        .padding(.trailing, DeckLayout.margin - 12)
        .frame(minHeight: Self.headerHeight)
        .besideWindowButtons(.horizontal)
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        // Leave room for the system's green light, on the right in every language.
        .padding(direction == .rightToLeft ? .leading : .trailing, isFilming && atTheCorner ? Self.lightWidth : 0)
        .animation(reduceMotion ? nil : Motion.gentle, value: isFilming)
        .onGeometryChange(for: Bool.self) { [direction] room in
            let edges = room.safeAreaInsets
            return edges.top < 12 && (direction == .rightToLeft ? edges.leading : edges.trailing) < 12
        } action: { atTheCorner = $0 }
    }
    /// Its middle is about 26 points from both edges.
    private static let lightWidth: CGFloat = 24

    private func bar(says: Bool) -> some View {
        HStack(spacing: 10) {
            StatusDot(color: trouble == nil ? Theme.accent : Theme.warning, size: 8)
            // On a narrow screen the whole name says more than the picture.
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) {
                    Image(systemName: computer?.kind?.symbol ?? "display").foregroundStyle(Theme.textMuted).accessibilityHidden(true)
                    name
                }
                name
            }
            // About six letters of a long name.
            .frame(minWidth: 0, idealWidth: 64, maxWidth: .infinity, alignment: .leading)
            .padding(.trailing, 18)
            if editing {
                Button(L("Done")) { edit(false) }
                    .font(.app(16, .semibold, relativeTo: .callout))
                    .foregroundStyle(Theme.accent)
                    .frame(minWidth: 44, minHeight: 44)
                    .accessibilityIdentifier("deck.done")
            } else {
                backToTheScreen(says: says)
                Button { edit(true) } label: { symbol("pencil") }
                    .disabled(!model.isConnected)
                    .accessibilityLabel(L("Change the buttons"))
                    .accessibilityIdentifier("deck.change")
            }
            Menu {
                if editing {
                    if seen.count == 1, let at = seen.first, pages.indices.contains(at) {
                        gridChoices(pages[at])
                    } else if seen.count > 1 {
                        ForEach(seen, id: \.self) { at in
                            if pages.indices.contains(at), pages[at].supportsGrid {
                                Menu(L("Page \(at + 1)")) { gridChoices(pages[at]) }
                            }
                        }
                    }
                    Button { model.change(.addPage) } label: { Label(L("Add a page"), systemImage: "plus.rectangle.on.rectangle") }
                    if pages.count > 1 { removePage }
                }
                if fitsTwo {
                    Toggle(isOn: $largeKeys.animation(reduceMotion ? nil : Motion.gentle)) { Label(L("Large keys"), systemImage: "square.grid.2x2") }
                }
                Button { controls.settings = true } label: { Label(L("Settings"), systemImage: "gearshape") }
                Button(role: .destructive) { connection.cancel() } label: { Label(L("Disconnect"), systemImage: "xmark") }
            // The picture would lie over the menu for VoiceOver on iOS 17 and 18.
            } label: { symbol("ellipsis").accessibilityHidden(true) }
                .accessibilityLabel(L("More"))
                .accessibilityIdentifier("deck.more")
        }
    }

    private var name: some View {
        Text(computer?.name ?? (model.deck.computer.isEmpty ? L("Your computer") : model.deck.computer))
            .font(.app(17, .semibold, relativeTo: .headline))
            .lineLimit(1)
            .minimumScaleFactor(0.8)
            .accessibilityAddTraits(.isHeader)
    }

    @ViewBuilder private func gridChoices(_ page: Deck.Page) -> some View {
        if page.supportsGrid {
            Toggle(isOn: Binding(get: { page.grid != nil }, set: { on in
                model.change(.grid(page.id, on ? page.suggestedGrid : nil))
            })) { Label(L("Fixed grid"), systemImage: "square.grid.3x3") }
            .accessibilityIdentifier("deck.fixed")
            if let current = page.grid {
                Menu {
                    ForEach(Deck.Grid.sizes.filter { page.resized(to: $0) != nil }, id: \.self) { grid in
                        Button {
                            if grid != current { model.change(.grid(page.id, grid)) }
                        } label: {
                            let size = "\(grid.columns) × \(grid.rows)"
                            if grid == current { Label(size, systemImage: "checkmark") } else { Text(size) }
                        }
                        .accessibilityIdentifier("deck.grid.\(grid.columns)x\(grid.rows)")
                    }
                } label: {
                    Label("\(L("Columns × rows"))  \(current.columns) × \(current.rows)", systemImage: "rectangle.split.3x3")
                }
                .accessibilityIdentifier("deck.grid")
            }
        }
    }

    private func edit(_ on: Bool) {
        Haptics.play(.choice)
        // The keys make room for every place of the page, and take it back.
        withAnimation(reduceMotion ? Motion.fade : Motion.gentle) { editing = on }
    }

    /// The way back, as the panel's button for the full screen is the way
    /// here.
    private func backToTheScreen(says: Bool) -> some View {
        Button {
            Haptics.play(.choice)
            connection.beOnlyDeck(false)
        } label: {
            Group {
                let symbol = "arrow.down.right.and.arrow.up.left"
                if says { Label(L("Screen"), systemImage: symbol) } else { Image(systemName: symbol) }
            }
                .lineLimit(1)
                .opacity(connection.isSwitchingDeck ? 0 : 1)
                .overlay { if connection.isSwitchingDeck { ProgressView().controlSize(.small).tint(Theme.accent) } }
        }
        .buttonStyle(PillButtonStyle(fill: Theme.surfaceRaised))
        // The computer's name gives way, not the way back.
        .fixedSize()
        .disabled(connection.isSwitchingDeck)
        .accessibilityLabel(L("Show the screen here"))
        .accessibilityIdentifier("deck.screen")
    }

    /// Of two pages next to each other, somebody says which.
    @ViewBuilder private var removePage: some View {
        let seen = seen
        if seen.count == 1, let only = seen.first {
            Button(role: .destructive) { model.change(.removePage(pages[only].id)) } label: { Label(L("Remove this page"), systemImage: "trash") }
        } else {
            Menu {
                ForEach(seen, id: \.self) { at in
                    Button(L("Page \(at + 1)"), role: .destructive) { model.change(.removePage(pages[at].id)) }
                }
            } label: { Label(L("Remove this page"), systemImage: "trash") }
        }
    }

    private func symbol(_ name: String) -> some View {
        Image(systemName: name).font(.system(size: 18, weight: .medium)).foregroundStyle(Theme.textMuted)
            .frame(width: 44, height: 44).contentShape(Rectangle())
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.app(15, relativeTo: .subheadline))
            .foregroundStyle(Theme.warning)
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 18)
            .padding(.bottom, 8)
            .accessibilityIdentifier("deck.trouble")
            .onChange(of: text, initial: true) { AccessibilityNotification.Announcement(text).post() }
    }

    // MARK: - Pages

    @State private var together = false

    /// The pages someone sees now, counted from the first.
    private var seen: Range<Int> {
        guard !together else { return pages.indices }
        let at = min(pages.firstIndex { $0.id == shown } ?? 0, max(0, pages.count - 1))
        return at..<min(pages.count, at + 1)
    }

    /// While a button is held the pages stay as they are to each other: both
    /// there, or one at a time.
    private func layout(of pages: [Deck.Page], in room: CGSize, largeKeys: Bool) -> DeckLayout {
        // An iPhone's keys are never lower than what is on them.
        DeckLayout.best(for: pages.map { $0.buttons.map(\.form.width) }, in: room, lowest: DeviceNoun.isPhone ? 96 : 76,
                        changing: editing, largeKeys: largeKeys || mover.held != nil && !together,
                        stays: mover.held != nil && together, grids: pages.map(\.grid))
    }

    private func room(in size: CGSize) -> CGSize {
        CGSize(width: size.width - 2 * DeckLayout.margin, height: size.height - Self.top - DeckLayout.margin)
    }

    private func layouts(of pages: [Deck.Page], in size: CGSize) -> DeckLayout {
        let room = room(in: size), all = layout(of: pages, in: room, largeKeys: largeKeys)
        guard !all.isTogether, pages.count > 1 else { return all }
        return layout(of: pages, in: CGSize(width: room.width, height: room.height - Self.dotsHeight + 10), largeKeys: true)
    }

    /// Where the keys of the pages someone sees are, from left to right.
    private func plans(_ pages: [Deck.Page], in size: CGSize) -> [DeckPlan] {
        let all = layouts(of: pages, in: size)
        func plan(_ at: Int, _ x: CGFloat, _ y: CGFloat) -> DeckPlan {
            let page = all.pages[at]
            return DeckPlan(page: pages[at].id, widths: page.widths, columns: page.columns, cell: page.cell, spacing: page.gutter,
                            origin: CGPoint(x: x, y: y))
        }
        guard all.isTogether else {
            return seen.map { plan($0, (size.width - all.pages[$0].size.width) / 2, mover.top(of: pages[$0].id) ?? Self.top) }
        }
        let sizes = all.pages.map(\.size)
        let wide = all.isBeside ? sizes.map(\.width).reduce(CGFloat(sizes.count - 1) * DeckLayout.gap, +) : sizes.map(\.width).max() ?? 0
        var x = (size.width - wide) / 2, y = Self.top
        return pages.indices.map { at in
            defer { if all.isBeside { x += sizes[at].width + DeckLayout.gap } else { y += sizes[at].height + DeckLayout.gap } }
            return plan(at, x, y)
        }
    }

    private func whereTheyAre(_ size: CGSize) -> DeckMover.Room {
        var room = DeckMover.Room(plans: { plans($0, in: size) }, seen: seen.map { pages[$0].id }, isMirrored: direction == .rightToLeft,
                                  isOff: dimmed == .dark || controls.hasSheet)
        if !together, let at = seen.first {
            room.turn = { forward in
                // The first page has no name until someone turned it.
                if shown == nil, pages.indices.contains(at + (forward ? 1 : -1)) { Haptics.play(.page) }
                go(to: at + (forward ? 1 : -1))
            }
        }
        return room
    }

    /// The first row is as far from the header as from the second.
    private static let top: CGFloat = 6
    private static let dotsHeight: CGFloat = 26

    /// Two pages at once where their keys stay large. Else every page as large
    /// as there is room for, and the next one a swipe away.
    @ViewBuilder private func keys(_ editor: DeckEditor, _ size: CGSize, _ edges: EdgeInsets) -> some View {
        let all = layouts(of: pages, in: size)
        Group {
            if all.isTogether {
                let stack = all.isBeside ? AnyLayout(HStackLayout(alignment: .top, spacing: DeckLayout.gap))
                    : AnyLayout(VStackLayout(alignment: .leading, spacing: DeckLayout.gap))
                stack {
                    ForEach(Array(zip(pages, all.pages)), id: \.0.id) { page, layout in grid(page, editor, layout) }
                }
                .padding(.top, Self.top)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            } else {
                let turns = pages.count > 1
                VStack(spacing: 0) {
                    ScrollView(.horizontal) {
                        // The next page is beyond the strip beside the camera.
                        HStack(spacing: max(edges.leading, edges.trailing)) {
                            ForEach(Array(zip(pages, all.pages)), id: \.0.id) { page, layout in
                                ScrollView {
                                    grid(page, editor, layout)
                                        .padding(.top, Self.top)
                                        .padding(.bottom, turns ? 6 : DeckLayout.margin)
                                        .frame(maxWidth: .infinity)
                                }
                                .scrollBounceBehavior(.basedOnSize)
                                .scrollDisabled(mover.held != nil)
                                .frame(width: size.width)
                            }
                        }
                        .scrollTargetLayout()
                    }
                    .scrollTargetBehavior(.viewAligned(limitBehavior: .always))
                    .scrollPosition(id: $shown)
                    .scrollIndicators(.hidden)
                    .scrollDisabled(!turns || mover.held != nil)
                    if turns { dots }
                }
            }
        }
        .frame(width: size.width, height: size.height)
        .background(DeckField(mover: mover, room: whereTheyAre(size)))
        .onChange(of: all.isTogether, initial: true) { _, all in together = all }
        .onChange(of: layout(of: pages, in: room(in: size), largeKeys: false).isTogether, initial: true) { _, fit in fitsTwo = fit }
        .onChange(of: shown) { before, _ in if before != nil { Haptics.play(.page) } }
    }

    private func grid(_ page: Deck.Page, _ editor: DeckEditor, _ layout: DeckLayout.Page) -> some View {
        DeckGrid(model: model, mover: mover, page: page, columns: layout.columns, cell: layout.cell, spacing: layout.gutter, keys: layout, editor: editor)
            .frame(width: layout.size.width, height: layout.size.height, alignment: .topLeading)
    }

    /// Which pages these are. A tap goes to one.
    private var dots: some View {
        HStack(spacing: 0) {
            ForEach(Array(pages.enumerated()), id: \.element.id) { at, page in
                Button { go(to: at) } label: {
                    Capsule().fill(seen.contains(at) ? Theme.text : Theme.textFaint.opacity(0.7))
                        .frame(width: seen.contains(at) ? 16 : 7, height: 7)
                        .frame(minWidth: 30, minHeight: 26)
                        // As high as a finger needs, into the space around it.
                        .padding(.vertical, 9)
                        .contentShape(Rectangle())
                        .padding(.vertical, -9)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(L("Page \(at + 1)"))
                .accessibilityAddTraits(seen.contains(at) ? .isSelected : [])
                .accessibilityIdentifier("deck.page.\(at + 1)")
            }
        }
        .animation(Motion.fade, value: seen)
        .frame(maxWidth: .infinity)
        .frame(height: Self.dotsHeight)
    }

    private func go(to page: Int) {
        guard pages.indices.contains(page) else { return }
        withAnimation(reduceMotion ? nil : Motion.gentle) { shown = pages[page].id }
    }
}

/// The buttons as a page of the panel over the picture.
struct DeckPanel: View {
    @ObservedObject var model: DeckModel
    @ObservedObject var mover: DeckMover
    let width: CGFloat
    let focus: ControlPanel.Action?
    let frames: PanelFrames
    let act: (ControlPanel.Action) -> Void
    @EnvironmentObject private var controls: StreamControlsModel
    @AppStorage(Self.pageKey) private var shown = 0
    @Environment(\.dynamicTypeSize) private var textSize
    @Environment(\.layoutDirection) private var direction

    static let pageKey = "controls.deckPage"

    /// The page that shows, of these.
    static func page(of pages: [Deck.Page], _ shown: Int = UserDefaults.standard.integer(forKey: pageKey)) -> Deck.Page? {
        pages.isEmpty ? nil : pages[min(max(0, shown), pages.count - 1)]
    }

    var body: some View {
        DeckEditing(model: model) { editor in
            VStack(spacing: 12) {
                if let trouble = model.deck.notReady {
                    Text(trouble).font(.app(14, relativeTo: .footnote)).foregroundStyle(Theme.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let pages = model.deck.pages.map(mover.arranged), !pages.isEmpty {
                    let at = min(max(0, shown), pages.count - 1)
                    let plan = plan(for: pages[at])
                    DeckGrid(model: model, mover: mover, page: pages[at], columns: plan.columns, cell: plan.cell, spacing: plan.spacing, editor: editor, focus: focus, frames: frames)
                        .environment(\.panelPlace, .deck(pages[at].id))
                        .background(alignment: .top) { DeckField(mover: mover, room: whereTheyAre(pages, at)).frame(height: plan.cell.height) }
                    if pages.count > 1 { tabs(pages.count, at) }
                } else {
                    ProgressView().tint(Theme.accent).frame(height: 202)
                        .accessibilityLabel(L("Getting your buttons"))
                }
                Button { act(.onlyDeck) } label: {
                    Label(L("Full screen"), systemImage: "arrow.up.left.and.arrow.down.right")
                        .font(.app(16, .medium, relativeTo: .callout))
                        .foregroundStyle(Theme.text)
                        .frame(maxWidth: .infinity, minHeight: 48)
                }
                .buttonStyle(PanelButtonStyle(fill: Theme.surfaceRaised, border: Theme.borderStrong, radius: 14, focused: focus == .onlyDeck))
                .accessibilityHint(L("Show only the buttons on this iPad"))
                .accessibilityIdentifier("deck.only")
                .panelItem(.onlyDeck, frames)
                .givesWay(toNote: model.showsNote)
                .disabled(model.showsNote)
            }
            .frame(maxWidth: .infinity)
        }
        .onAppear { model.look(true) }
        .onDisappear { model.look(false) }
        .onChange(of: Self.page(of: model.deck.pages ?? [], shown)?.id) { controls.leavesPage(ofDeck: true) }
    }

    private func whereTheyAre(_ pages: [Deck.Page], _ at: Int) -> DeckMover.Room {
        let current = plan(for: pages[at])
        return .init(plans: { pages in
            pages.filter { $0.id == pages[min(at, pages.count - 1)].id }.map {
                DeckPlan(page: $0.id, widths: $0.buttons.map(\.form.width), columns: current.columns, cell: current.cell, spacing: current.spacing)
            }
        }, seen: [pages[at].id], turn: { forward in
            let next = at + (forward ? 1 : -1)
            if pages.indices.contains(next) { act(.deckPage(next)) }
        }, isMirrored: direction == .rightToLeft, isOff: controls.hasSheet)
    }

    private func plan(for page: Deck.Page) -> DeckPlan {
        let columns = page.grid?.columns ?? (width < 484 || textSize.isAccessibilitySize ? Deck.columns : 2 * Deck.columns)
        let gap = page.grid?.gutter(in: width, upTo: 10) ?? 10
        let cell = CGSize(width: max(1, (width - CGFloat(columns - 1) * gap) / CGFloat(columns)), height: textSize.isAccessibilitySize ? 116 : 96)
        return DeckPlan(page: page.id, widths: page.buttons.map(\.form.width), columns: columns, cell: cell, spacing: gap)
    }

    private func tabs(_ count: Int, _ chosen: Int) -> some View {
        HStack(spacing: 4) {
            ForEach(0..<count, id: \.self) { at in
                Button { act(.deckPage(at)) } label: {
                    Text(L("Page \(at + 1)"))
                        .font(.app(14, .medium, relativeTo: .footnote))
                        .foregroundStyle(at == chosen ? Theme.text : Theme.textMuted)
                        .padding(.horizontal, 14)
                        .frame(minHeight: 44)
                }
                .buttonStyle(PanelButtonStyle(fill: at == chosen ? Theme.surfaceRaised : .clear, radius: 12, focused: focus == .deckPage(at)))
                .accessibilityAddTraits(at == chosen ? .isSelected : [])
                .panelItem(.deckPage(at), frames)
            }
        }
    }
}

/// What this device is to be, asked once on an iPhone: a screen is small
/// there, and buttons aren't.
struct RoleChoice: View {
    let pc: String
    let mac: Bool
    let choose: (_ onlyDeck: Bool) -> Void

    var body: some View {
        GeometryReader { room in ScrollView {
            VStack(spacing: 12) {
                Text(L("What should this iPhone be?"))
                    .font(.app(28, .semibold, relativeTo: .title))
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
                Text(L("Connected to \(pc)."))
                    .font(.app(16, relativeTo: .body)).foregroundStyle(Theme.textMuted)
                    .padding(.bottom, 12)
                card(L("Screen"), L("A second screen, or a copy of the first"), "display.2", "role.screen") { choose(false) }
                card(L("Deck"), mac ? L("Buttons for your Mac: sound, programs and more") : L("Buttons for your PC: sound, programs and more"),
                     "square.grid.2x2", "role.deck") { choose(true) }
                Text(L("You can change this at any time."))
                    .font(.app(14, relativeTo: .footnote)).foregroundStyle(Theme.textMuted)
                    .padding(.top, 6)
            }
            .multilineTextAlignment(.center)
            .padding(24)
            .frame(maxWidth: 480)
            .frame(maxWidth: .infinity, minHeight: room.size.height)
        } }
        .scrollBounceBehavior(.basedOnSize)
        .foregroundStyle(Theme.text)
        .background(Theme.canvas.ignoresSafeArea())
        .accessibilityAddTraits(.isModal)
    }

    private func card(_ title: String, _ detail: String, _ symbol: String, _ id: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 18) {
                Image(systemName: symbol).font(.system(size: 30)).foregroundStyle(Theme.accent).frame(width: 56)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    Text(title).font(.app(19, .semibold, relativeTo: .headline))
                        // Larger, a long word doesn't fit across an iPhone.
                        .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility3 : .accessibility5))
                    Text(detail).font(.app(15, relativeTo: .subheadline)).foregroundStyle(Theme.textMuted)
                }
                .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .multilineTextAlignment(.leading)
            .padding(20)
            .frame(minHeight: 100)
        }
        .buttonStyle(PanelButtonStyle(fill: Theme.surface, border: Theme.border, radius: 22))
        .accessibilityIdentifier(id)
    }
}

/// This device was to show buttons, and the computer's version has none.
struct DeckMissing: View {
    let pc: String
    let showScreen: () -> Void
    let disconnect: () -> Void

    var body: some View {
        VStack(spacing: 16) {
            Text(L("No buttons yet")).font(.app(26, .semibold, relativeTo: .title)).accessibilityAddTraits(.isHeader)
            Text(L("Update EternalMonitor on \(pc) to get them."))
                .font(.app(17, relativeTo: .body)).foregroundStyle(Theme.textMuted)
            Button(L("Show the screen here"), action: showScreen)
                .font(.app(17, .semibold, relativeTo: .headline)).foregroundStyle(Theme.accent).frame(minHeight: 48)
            Button(L("Disconnect"), action: disconnect).foregroundStyle(Theme.textMuted).frame(minHeight: 44)
        }
        .multilineTextAlignment(.center)
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Theme.text)
        .background(Theme.canvas.ignoresSafeArea())
    }
}

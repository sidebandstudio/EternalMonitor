import SwiftUI

/// The buttons as all this device shows. They stay while the connection is
/// gone, and say so, until the computer is back.
struct DeckScreen: View {
    @EnvironmentObject private var connection: ConnectionManager
    @EnvironmentObject private var settings: AppSettings
    @EnvironmentObject private var controls: StreamControlsModel
    @ObservedObject var model: DeckModel
    @ObservedObject private var language = LanguageStore.shared
    @ObservedObject private var computers = ComputerNames.shared

    @State private var editing = false
    @State private var shown: UInt32?
    /// Nobody touched it for a while.
    @State private var dimmed = false
    @State private var touched: Date?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var secondsToDim: Double {
        #if DEBUG
        if touched == nil, let seconds = UIPreview.secondsToDim { return seconds }
        #endif
        return 60
    }
    /// A page isn't wider, so that a thumb reaches all of it.
    private static let widest: CGFloat = 640

    private var pages: [Deck.Page] { model.deck.pages ?? [] }

    var body: some View {
        GeometryReader { geometry in
            let low = geometry.size.isLowScreen
            let two = !low && pages.count > 1 && geometry.size.width > 700 && geometry.size.width > geometry.size.height * 0.95
            VStack(spacing: 0) {
                header.frame(maxWidth: two ? .infinity : Self.widest)
                if let trouble { note(trouble) }
                DeckEditing(model: model, isOn: editing) { editor in
                    GeometryReader { room in
                        if model.deck.pages == nil {
                            ProgressView().tint(Theme.accent).frame(maxWidth: .infinity, maxHeight: .infinity)
                                .accessibilityLabel(L("Getting your buttons"))
                        } else if two {
                            sideBySide(editor, room.size)
                        } else {
                            oneByOne(editor, room.size, columns: low ? 2 * Deck.columns : Deck.columns)
                        }
                    }
                }
            }
        }
        .foregroundStyle(Theme.text)
        .background(Theme.canvas.ignoresSafeArea())
        .overlay {
            // Only there while it is dark. On iOS 17 and 18 VoiceOver finds
            // nothing under it, even where it takes no touches.
            if dimmed {
                Color.black.opacity(0.7)
                    .ignoresSafeArea()
                    // The first touch only wakes it.
                    .onTapGesture(perform: touch)
                    .accessibilityHidden(true)
                    .transition(.opacity)
            }
        }
        // Not a gesture over everything: on iOS 17 that took every press.
        .onChange(of: model.used) { touch() }
        .onChange(of: shown) { touch() }
        .onChange(of: editing) { touch() }
        .onChange(of: controls.hasSheet) { touch() }
        .animation(reduceMotion ? nil : .easeInOut(duration: dimmed ? 1.2 : 0.15), value: dimmed)
        .task(id: touched) {
            try? await Task.sleep(for: .seconds(secondsToDim))
            if !Task.isCancelled, !editing, !controls.hasSheet, settings.keepScreenAwake { dimmed = true }
        }
        .statusBarHidden()
        .onAppear { model.look(true) }
        .onDisappear { model.look(false) }
        .sheet(isPresented: $controls.settings) { SettingsView().appLanguage() }
    }

    private func touch() {
        dimmed = false
        touched = Date()
    }

    /// Why the buttons can't be used now.
    private var trouble: String? {
        if model.isConnected, !connection.signalLost { return model.deck.notReady }
        return connection.problem == .pcAsleep ? L("Asleep. The buttons come back when it wakes up.")
            : L("No connection. Trying again by itself.")
    }

    /// The same while the connection comes back.
    private var computer: Computer? { connection.sessionComputer ?? connection.attemptComputer }

    private var header: some View {
        HStack(spacing: 10) {
            StatusDot(color: trouble == nil ? Theme.accent : Theme.warning, size: 8)
            Image(systemName: computer?.kind?.symbol ?? "display").foregroundStyle(Theme.textMuted).accessibilityHidden(true)
            Text(computer?.name ?? (model.deck.computer.isEmpty ? L("Your PC") : model.deck.computer))
                .font(.app(17, .semibold, relativeTo: .headline))
                .lineLimit(1)
                .accessibilityAddTraits(.isHeader)
            Spacer(minLength: 8)
            if editing {
                Button(L("Done")) { withAnimation(Motion.fade) { editing = false } }
                    .font(.app(16, .semibold, relativeTo: .callout))
                    .foregroundStyle(Theme.accent)
                    .frame(minWidth: 44, minHeight: 44)
                    .accessibilityIdentifier("deck.done")
            } else {
                Button { withAnimation(Motion.fade) { editing = true } } label: { symbol("pencil") }
                    .disabled(!model.isConnected)
                    .accessibilityLabel(L("Change the buttons"))
                    .accessibilityIdentifier("deck.change")
            }
            Menu {
                if editing {
                    Button { model.change(.addPage) } label: { Label(L("Add a page"), systemImage: "plus.rectangle.on.rectangle") }
                    if pages.count > 1, let shown = shown ?? pages.first?.id {
                        Button(role: .destructive) { model.change(.removePage(shown)) } label: { Label(L("Remove this page"), systemImage: "trash") }
                    }
                }
                Button { connection.beOnlyDeck(false) } label: { Label(L("Show the screen here"), systemImage: "display") }
                Button { controls.settings = true } label: { Label(L("Settings"), systemImage: "gearshape") }
                Button(role: .destructive) { connection.cancel() } label: { Label(L("Disconnect"), systemImage: "xmark") }
            // The picture would lie over the menu for VoiceOver on iOS 17 and 18.
            } label: { symbol("ellipsis").accessibilityHidden(true) }
                .accessibilityLabel(L("More"))
                .accessibilityIdentifier("deck.more")
        }
        .padding(.horizontal, 18)
        .frame(minHeight: 52)
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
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

    private func oneByOne(_ editor: DeckEditor, _ size: CGSize, columns: Int) -> some View {
        TabView(selection: $shown) {
            ForEach(pages) { page in
                grid(page, editor, CGSize(width: size.width, height: size.height - (pages.count > 1 ? 40 : 0)), columns: columns)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    .tag(Optional(page.id))
            }
        }
        .tabViewStyle(.page(indexDisplayMode: pages.count > 1 ? .always : .never))
    }

    private func sideBySide(_ editor: DeckEditor, _ size: CGSize) -> some View {
        ScrollView(.horizontal) {
            HStack(alignment: .top, spacing: 0) {
                ForEach(pages) { page in grid(page, editor, CGSize(width: size.width / 2, height: size.height), columns: Deck.columns).frame(width: size.width / 2) }
            }
            .scrollTargetLayout()
        }
        .scrollTargetBehavior(.viewAligned)
        .scrollIndicators(.hidden)
    }

    /// Four rows of three, as large as there is room for. On an iPhone on its
    /// side two rows of six, as in the panel.
    private func grid(_ page: Deck.Page, _ editor: DeckEditor, _ size: CGSize, columns: Int) -> some View {
        let spacing: CGFloat = 12, margin: CGFloat = 18
        let rows = Deck.columns * Deck.rows / columns
        let width = (min(size.width, Self.widest) - 2 * margin - CGFloat(columns - 1) * spacing) / CGFloat(columns)
        let height = (size.height - margin - CGFloat(rows - 1) * spacing) / CGFloat(rows)
        // An iPhone's are never lower than what is in them. It scrolls instead.
        let cell = CGSize(width: max(60, width), height: max(DeviceNoun.isPhone ? 96 : 72, min(height, width)))
        return ScrollView {
            DeckGrid(model: model, page: page, columns: columns, cell: cell, spacing: spacing, editor: editor)
                .frame(maxWidth: .infinity)
                .padding(.bottom, margin)
        }
        .scrollBounceBehavior(.basedOnSize)
    }
}

/// The buttons as a page of the panel over the picture.
struct DeckPanel: View {
    @ObservedObject var model: DeckModel
    let width: CGFloat
    let focus: ControlPanel.Action?
    let frames: PanelFrames
    let act: (ControlPanel.Action) -> Void
    @AppStorage(Self.pageKey) private var shown = 0
    @Environment(\.dynamicTypeSize) private var textSize

    static let pageKey = "controls.deckPage"

    var body: some View {
        DeckEditing(model: model) { editor in
            VStack(spacing: 12) {
                if let trouble = model.deck.notReady {
                    Text(trouble).font(.app(14, relativeTo: .footnote)).foregroundStyle(Theme.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let pages = model.deck.pages, !pages.isEmpty {
                    let at = min(max(0, shown), pages.count - 1)
                    DeckGrid(model: model, page: pages[at], columns: columns, cell: cell, editor: editor, focus: focus, frames: frames)
                    if pages.count > 1 { tabs(pages.count, at) }
                } else {
                    ProgressView().tint(Theme.accent).frame(height: 202)
                        .accessibilityLabel(L("Getting your buttons"))
                }
                Button { act(.onlyDeck) } label: {
                    Text(L("Show only the buttons on this iPad"))
                        .font(.app(14, .medium, relativeTo: .footnote))
                        .foregroundStyle(Theme.textMuted)
                        .padding(.horizontal, 14)
                        .frame(minHeight: 44)
                }
                .buttonStyle(PanelButtonStyle(fill: .clear, radius: 12, focused: focus == .onlyDeck))
                .accessibilityIdentifier("deck.only")
                .panelItem(.onlyDeck, frames)
            }
            .frame(maxWidth: .infinity)
        }
        .onAppear { model.look(true) }
        .onDisappear { model.look(false) }
    }

    private var columns: Int { width < 484 || textSize.isAccessibilitySize ? Deck.columns : 2 * Deck.columns }
    private var cell: CGSize {
        CGSize(width: (width - CGFloat(columns - 1) * 10) / CGFloat(columns), height: textSize.isAccessibilitySize ? 116 : 96)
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

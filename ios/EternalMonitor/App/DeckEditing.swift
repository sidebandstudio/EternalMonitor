import SwiftUI

/// Everything that changes the buttons, over whichever view shows them: the
/// list of what can be added, the name, the picture, and undo.
struct DeckEditing<Content: View>: View {
    @ObservedObject var model: DeckModel
    @EnvironmentObject private var controls: StreamControlsModel
    @EnvironmentObject private var connection: ConnectionManager
    var isOn = false
    @ViewBuilder let content: (DeckEditor) -> Content

    @State private var name = ""

    /// Nothing new gets to the computer now. What was typed stays until it
    /// does.
    private var isAway: Bool { !model.isConnected || connection.signalLost }

    var body: some View {
        content(DeckEditor(isOn: isOn, isAway: isAway, edit: { edit in
            if case .name(let button) = edit { name = button.name }
            controls.deckEdit = edit
        }, change: change))
            .overlay(alignment: .bottom) { note }
            .onAppear { controls.deckMover.show(model) }
            .onChange(of: model.changeFailure) { _, failure in if failure != nil { Haptics.play(.failed) } }
            .sheet(isPresented: shows { if case .name = $0 { false } else { true } }) {
                switch controls.deckEdit {
                case .add(let page): DeckAdd(model: model, page: page, isAway: isAway, change: change).appLanguage()
                case .addAt(let page, let slot): DeckAdd(model: model, page: page, slot: slot, isAway: isAway, change: change).appLanguage()
                case .picture(let button): DeckPictures(button: button) { change(.picture(button.id, $0)) }.appLanguage()
                case .name, nil: EmptyView()
                }
            }
            .alert(L("Name"), isPresented: shows { if case .name = $0 { true } else { false } }) {
                TextField(L("Name"), text: $name)
                Button(L("Cancel"), role: .cancel) {}
                if case .name(let button) = controls.deckEdit {
                    // Without one it has its own again.
                    Button(L("Save")) { change(.name(button.id, name.isEmpty ? nil : name)) }.disabled(isAway)
                }
            } message: {
                if isAway { Text(L("No connection. Trying again by itself.")) }
            }
    }

    private func shows(_ kind: @escaping (DeckEdit) -> Bool) -> Binding<Bool> {
        Binding { controls.deckEdit.map(kind) ?? false } set: { if !$0 { controls.deckEdit = nil } }
    }

    private func change(_ change: DeckSaid.Change) { withAnimation(Motion.gentle) { model.change(change) } }

    private var note: some View {
        ZStack {
            if let failure = model.changeFailure {
                pill { Text(failure).foregroundStyle(Theme.warning) }
                    .accessibilityIdentifier("deck.why")
                    .onAppear { AccessibilityNotification.Announcement(failure).post() }
            } else if model.showsUndo {
                Button { change(.undo) } label: {
                    pill { Label(L("Undo"), systemImage: "arrow.uturn.backward").foregroundStyle(Theme.text) }
                }
                .buttonStyle(.plain)
                // Not the key under it.
                .background(DeckSpot(mover: controls.deckMover, kind: .part))
                .accessibilityIdentifier("deck.undo")
            }
        }
        .animation(Motion.fade, value: model.showsUndo)
        .animation(Motion.fade, value: model.changeFailure)
        .padding(.bottom, 8)
    }

    private func pill(@ViewBuilder _ text: () -> some View) -> some View {
        text()
            .font(.app(15, .medium, relativeTo: .callout))
            .padding(.horizontal, 18)
            .frame(minHeight: 44)
            .background(Capsule().fill(Color(hex: 0x26262A)))
            .overlay(Capsule().strokeBorder(Theme.borderStrong, lineWidth: 1))
            .transition(.opacity)
    }
}

extension View {
    /// "Undo", or why something failed, stands where this is. It keeps its
    /// room, and can't be seen or pressed meanwhile.
    func givesWay(toNote showsNote: Bool) -> some View {
        opacity(showsNote ? 0 : 1).allowsHitTesting(!showsNote).animation(Motion.fade, value: showsNote)
    }
}

/// What can go on a button. The computer says what there is.
private struct DeckAdd: View {
    @ObservedObject var model: DeckModel
    let page: UInt32
    var slot: Int?
    let isAway: Bool
    let change: (DeckSaid.Change) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var own: Own?

    private enum Own: Identifiable { case keys, web; var id: Self { self } }

    private var available: Int {
        guard let slot else { return .max }
        guard let page = model.deck.pages?.first(where: { $0.id == page }), let grid = page.grid else { return 0 }
        return grid.room(at: slot, among: page.buttons)
    }

    var body: some View {
        NavigationStack {
            DeckOffers(model: model, title: L("Add a button"), adds: true, room: available, isThere: { model.added.contains($0.id) }, take: put) {
                DeckOwnRow(L("Web page"), "globe", "deck.own.web") { own = .web }
                DeckOwnRow(L("Shortcut of your own"), "keyboard", "deck.own.keys") { own = .keys }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button(L("Done")) { dismiss() }.accessibilityIdentifier("deck.add.done")
                }
            }
            .navigationDestination(item: $own) { own in
                switch own {
                case .keys: OwnKeys(mac: model.isMac, isAway: isAway) { put(.keys(mods: $0, key: $1)) }
                case .web: OwnPage(mac: model.isMac, isAway: isAway) { put(.web($0)) }
                }
            }
        }
        // On each of its pages, above the keyboard.
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if isAway {
                Text(L("No connection. Trying again by itself."))
                    .font(.app(15, .medium)).foregroundStyle(Theme.warning).multilineTextAlignment(.center).padding(12)
                    .frame(maxWidth: .infinity).background(Theme.surface)
                    .accessibilityIdentifier("deck.away")
                    .onAppear { AccessibilityNotification.Announcement(L("No connection. Trying again by itself.")).post() }
            }
        }
        .tint(Theme.accent)
        .onAppear { model.find() }
    }

    /// An exact choice is for one slot only. On an automatic page the
    /// list can stay open for another button.
    private func put(_ new: DeckSaid.New) {
        if let slot {
            change(.addAt(new, page: page, slot: slot))
            dismiss()
        } else {
            change(.add(new, page: page, at: 1_000))
        }
    }
}

/// The computer's list, to look through and choose from. `own` is above it.
struct DeckOffers<Own: View>: View {
    @ObservedObject var model: DeckModel
    let title: String
    /// Each is one more. Otherwise one of them is chosen.
    let adds: Bool
    var room = Int.max
    let isThere: (Deck.Offer) -> Bool
    let take: (DeckSaid.New) -> Void
    @ViewBuilder let own: Own
    @State private var search = ""

    private var groups: [Deck.Group] {
        guard !search.isEmpty else { return model.deck.groups }
        return model.deck.groups.map { group in
            var found = group
            found.offers = group.offers.filter { $0.name.localizedStandardContains(search) }
            return found
        }.filter { !$0.offers.isEmpty }
    }

    var body: some View {
        List {
            if model.isFinding { ProgressView().frame(maxWidth: .infinity).listRowBackground(Color.clear) }
            if search.isEmpty { Section { own.disabled(room == 0) } }
            ForEach(groups) { group in
                Section {
                    ForEach(group.offers) { offer in
                        OfferRow(model: model, offer: offer, adds: adds, isThere: isThere(offer), fits: offer.form.width <= room) {
                            take(.offer(offer.id))
                        }
                    }
                } header: {
                    HStack {
                        Text(group.name)
                        if group.searching { ProgressView().controlSize(.mini) }
                    }
                } footer: {
                    if let note = group.note { Text(note) }
                }
            }
        }
        .scrollContentBackground(.hidden)
        .background(Theme.canvas)
        .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: Text(L("Search")))
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .safeAreaInset(edge: .bottom) {
            if let failure = model.changeFailure {
                Text(failure).font(.app(15, .medium)).foregroundStyle(Theme.warning).padding(12)
                    .frame(maxWidth: .infinity).background(Theme.surface)
            }
        }
    }
}

/// A row above the computer's list.
struct DeckOwnRow: View {
    let title: String
    let symbol: String
    var removes = false
    let id: String
    let action: () -> Void

    init(_ title: String, _ symbol: String, removes: Bool = false, _ id: String, _ action: @escaping () -> Void) {
        (self.title, self.symbol, self.removes, self.id, self.action) = (title, symbol, removes, id, action)
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: 14) {
                Image(systemName: symbol).font(.system(size: 19)).frame(width: 34)
                Text(title).font(.app(16, relativeTo: .body))
                Spacer()
                if !removes {
                    Image(systemName: "chevron.forward").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.textFaint)
                }
            }
            .foregroundStyle(removes ? Theme.danger : Theme.text)
        }
        .listRowBackground(Theme.surface)
        .accessibilityIdentifier(id)
    }
}

private struct OfferRow: View {
    @ObservedObject var model: DeckModel
    let offer: Deck.Offer
    let adds: Bool
    let isThere: Bool
    let fits: Bool
    let take: () -> Void

    private var description: String {
        fits ? offer.does : L("There isn't enough space here. Choose another spot or grid size.")
    }

    var body: some View {
        Button(action: take) {
            HStack(spacing: 14) {
                DeckPicture(model: model, picture: offer.picture, symbol: offer.symbol, size: 19).frame(width: 34)
                VStack(alignment: .leading, spacing: 1) {
                    Text(offer.name).font(.app(16, relativeTo: .body)).foregroundStyle(Theme.text)
                    if !description.isEmpty {
                        Text(description).font(.app(13, relativeTo: .footnote)).foregroundStyle(Theme.textMuted)
                    }
                }
                Spacer()
                if fits && (adds || isThere) {
                    Image(systemName: isThere ? "checkmark" : "plus")
                        .foregroundStyle(isThere ? Theme.accent : Theme.textMuted)
                }
            }
        }
        .listRowBackground(Theme.surface)
        .accessibilityLabel(offer.name)
        .disabled(!fits)
        .accessibilityHint(description)
        .accessibilityValue(adds && isThere ? L("Added") : "")
        .accessibilityAddTraits(!adds && isThere ? .isSelected : [])
        .accessibilityIdentifier("deck.offer.\(offer.id)")
        // Only the pictures someone sees are fetched.
        .onAppear { model.fetch([offer.picture].compactMap { $0 }) }
    }
}

private struct OwnPage: View {
    let mac: Bool
    let isAway: Bool
    let add: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""

    var body: some View {
        Form {
            Section {
                TextField("example.com", text: $address)
                    .keyboardType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityLabel(L("Address"))
                    .accessibilityIdentifier("deck.web.address")
                    .onSubmit(finish)
            } footer: {
                Text(mac ? L("It opens in the browser on your Mac.") : L("It opens in the browser on your PC."))
            }
            .listRowBackground(Theme.surface)
        }
        .scrollContentBackground(.hidden)
        .background(Theme.canvas)
        .navigationTitle(L("Web page"))
        .toolbar { ToolbarItem(placement: .confirmationAction) { Button(L("Add"), action: finish).disabled(address.isEmpty || isAway) } }
    }

    private func finish() {
        guard !address.isEmpty, !isAway else { return }
        add(address)
        dismiss()
    }
}

struct OwnKeys: View {
    let mac: Bool
    let isAway: Bool
    /// Otherwise `add` closes it, with the page before it.
    let closes: Bool
    let add: ([String], String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var mods: Set<String>
    @State private var character = ""
    @State private var named = ""

    /// `alone`: a key can do without the others, as drawing programs have it.
    init(mac: Bool, isAway: Bool, alone: Bool = false, closes: Bool = true, add: @escaping ([String], String) -> Void) {
        self.mac = mac
        self.isAway = isAway
        self.closes = closes
        self.add = add
        // Most shortcuts begin with it.
        mods = alone ? [] : [mac ? "cmd" : "ctrl"]
    }

    /// In the computer's spelling, and as they are written on its keys where
    /// this device's owner lives.
    static func holds(mac: Bool) -> [(id: String, name: String)] {
        mac ? [("ctrl", "Ctrl"), ("alt", "Option"), ("shift", "⇧ Shift"), ("cmd", "⌘ Command")]
            : [("ctrl", L("Ctrl")), ("alt", "Alt"), ("shift", L("Shift"))]
    }
    static func names(mac: Bool) -> [(id: String, name: String)] {
        let named = mac
            ? [("enter", "↩ Return"), ("esc", "Esc"), ("tab", "⇥ Tab"), ("space", L("Space bar")), ("backspace", "Delete"),
               ("delete", "Fn + Delete"), ("home", "Fn + ←"), ("end", "Fn + →"), ("page_up", "Fn + ↑"), ("page_down", "Fn + ↓"),
               ("left", "←"), ("right", "→"), ("up", "↑"), ("down", "↓")]
            : [("enter", L("Enter")), ("esc", L("Esc")), ("tab", "Tab"), ("space", L("Space bar")), ("backspace", L("Backspace")),
               ("delete", L("Del")), ("home", L("Home key")), ("end", L("End key")), ("page_up", L("Page Up")), ("page_down", L("Page Down")),
               ("left", "←"), ("right", "→"), ("up", "↑"), ("down", "↓"), ("print", L("Print Screen"))]
        return named + (1...12).map { ("f\($0)", "F\($0)") }
    }

    private var key: String { named.isEmpty ? character : named }

    var body: some View {
        Form {
            Section {
                ForEach(Self.holds(mac: mac), id: \.id) { id, name in
                    Toggle(isOn: .init { mods.contains(id) } set: { if $0 { mods.insert(id) } else { mods.remove(id) } }) { Text(verbatim: name) }
                        .accessibilityIdentifier("deck.keys.\(id)")
                }
            } header: { Text(L("Hold")) }
            .listRowBackground(Theme.surface)
            Section {
                TextField(L("Letter or number"), text: $character)
                    .textInputAutocapitalization(.characters)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("deck.keys.character")
                    .onChange(of: character) { _, typed in
                        // The last one typed counts.
                        if typed.count > 1 { character = String(typed.suffix(1)) }
                        if !typed.isEmpty { named = "" }
                    }
                Picker(L("Other key"), selection: $named) {
                    Text(L("None")).tag("")
                    ForEach(Self.names(mac: mac), id: \.id) { id, name in Text(verbatim: name).tag(id) }
                }
            } header: { Text(L("Press")) }
            .listRowBackground(Theme.surface)
        }
        .scrollContentBackground(.hidden)
        .background(Theme.canvas)
        .navigationTitle(L("Shortcut of your own"))
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button(L("Add")) {
                    add(Self.holds(mac: mac).map(\.id).filter(mods.contains), key)
                    if closes { dismiss() }
                }
                .disabled(key.isEmpty || isAway)
            }
        }
    }
}

/// Another picture for a button, or its own again.
private struct DeckPictures: View {
    let button: Deck.Button
    let choose: (String?) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 60), spacing: 12)], spacing: 12) {
                    ForEach(DeckSymbol.all, id: \.name) { name, symbol in
                        Button {
                            choose(name)
                            dismiss()
                        } label: {
                            Image(systemName: symbol)
                                .font(.system(size: 24))
                                .foregroundStyle(Theme.text)
                                .frame(maxWidth: .infinity, minHeight: 60)
                        }
                        .buttonStyle(PanelButtonStyle(fill: Theme.surfaceRaised, radius: 14))
                        .accessibilityLabel(DeckSymbol.label(name))
                        .accessibilityAddTraits(button.picture == nil && button.symbol == name ? .isSelected : [])
                    }
                }
                .padding(18)
            }
            .background(Theme.canvas)
            .navigationTitle(L("Picture"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(L("Cancel")) { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L("Use its own")) {
                        choose(nil)
                        dismiss()
                    }
                }
            }
        }
        .tint(Theme.accent)
        .presentationDetents([.medium, .large])
    }
}

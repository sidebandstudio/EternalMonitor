import SwiftUI

/// Settings of the Pencil's own gestures, for an iPad with a Pencil that has
/// them.
struct PencilGestureSettings: View {
    let done: () -> Void
    @EnvironmentObject private var connection: ConnectionManager
    @ObservedObject var deck: DeckModel
    @ObservedObject private var language = LanguageStore.shared
    @AppStorage(PencilGesture.squeeze.key) private var squeeze = PencilGesture.squeeze.atFirst
    @AppStorage(PencilGesture.doubleTap.key) private var doubleTap = PencilGesture.doubleTap.atFirst
    @AppStorage(PencilHold.midStrokeKey) private var holdsMidStroke = false
    @Environment(\.scenePhase) private var phase
    /// iPadOS' own setting for each, read again after a visit to its Settings.
    @State private var system: [PencilGesture: UIPencilPreferredAction] = [:]

    var body: some View {
        SettingsCard {
            if PencilGesture.here.contains(.squeeze) {
                row(.squeeze, L("Squeeze"), $squeeze)
                SettingsLine()
                if case .hold = squeeze {
                    SettingsSwitch(title: L("Squeeze during a stroke"),
                                   detail: L("When off, a squeeze is ignored while the tip is down. When on, it works at once, and the middle button ends the stroke."),
                                   isOn: $holdsMidStroke, id: "settings.squeeze.midStroke")
                    SettingsLine()
                }
            }
            row(.doubleTap, L("Double-tap"), $doubleTap)
            SettingsLine()
            if deck.isConnected, let places = deck.deck.pencil {
                NavigationLink { QuickMenuPage(deck: deck, instructions: menuInstructions, done: done) } label: {
                    SettingsAction(title: L("Quick menu"), detail: places.map(\.name).joined(separator: ", "))
                }
                .buttonStyle(RowButtonStyle())
                .accessibilityIdentifier("settings.quickMenu")
            } else {
                SettingsRow(title: L("Quick menu"), detail: missing) {}
                    .accessibilityIdentifier("settings.quickMenu.missing")
            }
        }
        .onAppear(perform: read)
        .onChange(of: phase) { read() }
    }

    /// Prefer a gesture that can actually open the menu on this iPad.
    private var menuInstructions: String {
        let gestures = PencilGesture.allCases.filter {
            PencilGesture.here.contains($0) && ($0 == .squeeze ? squeeze : doubleTap) == .menu
        }
        if let gesture = gestures.first(where: { system[$0] != .ignore && system[$0]?.runsShortcut != true }) {
            return gesture == .squeeze
                ? L("Squeeze, move to an action and let go. Or squeeze once, then tap one.")
                : L("Double-tap the Pencil, then tap an action.")
        }
        if let gesture = gestures.first { return detail(gesture, .menu) }
        return L("Go back to Apple Pencil and choose Quick menu for a gesture.")
    }

    /// Why the menu can't be changed now.
    private var missing: String {
        connection.pcIsBeforeQuickMenu ? L("EternalMonitor on this PC needs an update", on: connection.sessionKind)
            : L("Connect to your computer to change it")
    }

    private func read() { for gesture in PencilGesture.here { system[gesture] = PencilSystem.says(gesture) } }

    private func row(_ gesture: PencilGesture, _ title: String, _ does: Binding<PencilDoes>) -> some View {
        SettingsMenu(title: title, detail: detail(gesture, does.wrappedValue), selection: does, value: does.wrappedValue.name(isMac: connection.sessionHostIsMac),
                     id: "settings.\(gesture.rawValue)") {
            Label(PencilDoes.menu.name(), systemImage: "circle.grid.cross").tag(PencilDoes.menu)
            ForEach(DrawingAction.allCases, id: \.self) { action in
                Label(action.name, systemImage: DeckSymbol.name(action.rawValue)).tag(PencilDoes.action(action))
            }
            if gesture == .squeeze {
                ForEach(PencilHold.allCases, id: \.self) { hold in
                    Label(hold.name(isMac: connection.sessionHostIsMac), systemImage: hold.symbol).tag(PencilDoes.hold(hold))
                }
            }
            Label(PencilDoes.nothing.name(), systemImage: "circle.slash").tag(PencilDoes.nothing)
        }
    }

    /// What stands in the way, or which Pencil it takes.
    private func detail(_ gesture: PencilGesture, _ does: PencilDoes) -> String {
        if does != .nothing {
            if system[gesture] == .ignore { return L("Off in iPadOS. Change it in the iPad's Settings > Apple Pencil.") }
            if system[gesture]?.runsShortcut == true { return L("iPadOS runs a shortcut for it. Change it in the iPad's Settings > Apple Pencil.") }
            if case .hold(let hold) = does {
                if connection.hostInfo != nil && !connection.sessionOnlyDeck {
                    if !connection.hostSupportsPencilHold {
                        return L("EternalMonitor on this PC needs an update", on: connection.sessionKind)
                    }
                    if !connection.sessionWantsInput { return L("Touch is off. You can only look") }
                }
                return hold == .middle
                    ? L("Pans in many drawing apps for as long as you squeeze, hovering or touching. A tip that touches meanwhile doesn't draw until you lift it.")
                    : L("Held for as long as you squeeze, while the Pencil draws as usual. Doesn't work in Graphics tablet mode.")
            }
            if connection.pcIsBeforeQuickMenu { return L("EternalMonitor on this PC needs an update", on: connection.sessionKind) }
        }
        return PencilGesture.here.contains(.squeeze) ? L("Needs Apple Pencil Pro") : L("Needs Apple Pencil (2nd generation)")
    }
}

private extension UIPencilPreferredAction {
    var runsShortcut: Bool { if #available(iOS 17.5, *) { self == .runSystemShortcut } else { false } }
}

/// iPadOS' own setting. No simulator has one, so `EM_UI_PENCIL_SYSTEM=off` or
/// `shortcut` says what it is there.
private enum PencilSystem {
    static func says(_ gesture: PencilGesture) -> UIPencilPreferredAction {
        #if DEBUG
        switch ProcessInfo.processInfo.environment["EM_UI_PENCIL_SYSTEM"] {
        case "off": return .ignore
        case "shortcut": if #available(iOS 17.5, *) { return .runSystemShortcut }
        case "free": return .switchEraser
        default: break
        }
        #endif
        return gesture.system
    }
}

/// The quick menu as it opens around the tip, to change what is in it: a tap
/// on an action chooses another, and a drag moves it.
struct QuickMenuPage: View {
    @ObservedObject var deck: DeckModel
    let instructions: String
    let done: () -> Void
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var textSize
    @State private var width: CGFloat = 0
    @State private var choosing: Choosing?
    @State private var drag: Drag?
    @GestureState private var dragging = false

    enum Choosing: Hashable { case new, place(UInt32) }

    private struct Drag: Equatable {
        let id: UInt32
        let from: Int
        var to: Int
        var at: CGPoint
    }

    private var places: [Deck.Button] { deck.deck.pencil ?? [] }

    /// In the order they would have now.
    private var shown: [Deck.Button] {
        var shown = places
        if let drag { shown.movePlace(drag.id, to: drag.to) }
        return shown
    }

    private var shape: QuickMenuShape {
        var shape = QuickMenuShape(count: places.count)
        let most = shape.bounds.width > 0 ? width / shape.bounds.width : 1
        shape.scale = min(PencilGestureView.scale(for: UIContentSizeCategory(textSize)), max(0.7, most))
        return shape
    }

    var body: some View {
        SettingsPage(title: L("Quick menu"), done: done) {
            SettingsNote(text: instructions)
            ring
                .frame(maxWidth: .infinity)
                .padding(.vertical, 10)
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
                .opacity(deck.isConnected ? 1 : 0.5)
                .disabled(!deck.isConnected)
            hint
            SettingsCard {
                if places.count < QuickMenuShape.most {
                    Button { choosing = .new } label: { SettingsAction(title: L("Add an action"), symbol: "plus", symbolSize: 16) }
                        .buttonStyle(RowButtonStyle())
                        .accessibilityIdentifier("quickMenu.add")
                    SettingsLine()
                }
                Button { deck.change(.pencil(.reset)) } label: {
                    SettingsAction(title: L("Use the first six again"), symbol: "arrow.counterclockwise", symbolSize: 15)
                }
                .buttonStyle(RowButtonStyle())
                .accessibilityIdentifier("quickMenu.reset")
            }
            .disabled(!deck.isConnected)
        }
        .navigationDestination(item: $choosing) { choosing in QuickMenuChoice(deck: deck, choosing: choosing) { self.choosing = nil } }
        .onChange(of: deck.changeFailure) { _, failure in
            guard let failure else { return }
            Haptics.play(.failed)
            AccessibilityNotification.Announcement(failure).post()
        }
        // A system cancellation resets GestureState without calling onEnded.
        // Only a successful drop may change the computer's menu.
        .onChange(of: dragging) { if !dragging { drag = nil } }
        .onChange(of: deck.isConnected) { drag = nil }
        .onDisappear { drag = nil }
        // Someone else changed it meanwhile.
        .onChange(of: places.map(\.id)) { drag = nil }
    }

    private var hint: some View {
        let failure = deck.isConnected ? deck.changeFailure : L("Connect to your computer to change it")
        return Text(failure ?? L("Tap an action to change it, or drag it to another place."))
            .font(.app(15, relativeTo: .callout))
            .foregroundStyle(failure == nil ? Theme.textMuted : Theme.warning)
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, 18)
            .accessibilityIdentifier("quickMenu.hint")
    }

    private var ring: some View {
        let shape = shape, shown = shown, names = QuickMenuNames.even(shown.map { ($0.name, $0.symbol) })
        return ZStack {
            QuickMenuWayOut().position(x: -shape.bounds.minX, y: -shape.bounds.minY)
            ForEach(Array(shown.enumerated()), id: \.element.id) { at, place in
                let heldAt = drag.flatMap { $0.id == place.id ? $0.at : nil }
                let isHeld = heldAt != nil
                key(.init(place, named: names[at], pictures: deck.pictures), named: place.name, at, shape)
                    .scaleEffect(isHeld && !reduceMotion ? 1.06 : 1)
                    .position(heldAt ?? middle(at, shape))
                    .zIndex(isHeld ? 1 : 0)
                    // The one in hand follows the finger.
                    .animation(isHeld ? nil : Motion.slide, value: at)
                    .animation(isHeld ? nil : Motion.slide, value: isHeld)
            }
        }
        .frame(width: shape.bounds.width, height: shape.bounds.height)
        .coordinateSpace(.named("quickMenu"))
        // As over the picture: the same places in every language.
        .environment(\.layoutDirection, .leftToRight)
        // The keys grow with the text by themselves.
        .dynamicTypeSize(.large)
        .accessibilityElement(children: .contain)
    }

    private func middle(_ at: Int, _ shape: QuickMenuShape) -> CGPoint {
        CGPoint(x: shape.offset(at).x - shape.bounds.minX, y: shape.offset(at).y - shape.bounds.minY)
    }

    private func key(_ place: QuickMenuModel.Place, named name: String, _ at: Int, _ shape: QuickMenuShape) -> some View {
        Button { choosing = .place(place.id) } label: {
            QuickMenuKey(place: place, scale: shape.scale).frame(width: shape.key.width, height: shape.key.height)
        }
        .buttonStyle(KeyStyle(fill: .clear, radius: 18 * shape.scale, moment: .key))
        .highPriorityGesture(DragGesture(minimumDistance: 8, coordinateSpace: .named("quickMenu"))
            .updating($dragging) { _, dragging, _ in dragging = true }
            .onChanged { moved(place.id, at, to: $0.location, shape) }
            .onEnded { _ in drop(place.id) })
        .accessibilityLabel(name)
        .accessibilityHint(L("Tap an action to change it, or drag it to another place."))
        .accessibilityActions {
            if at > 0 { Button(L("Move back")) { move(place.id, at - 1) } }
            if at < places.count - 1 { Button(L("Move on")) { move(place.id, at + 1) } }
            if places.count > QuickMenuShape.fewest { Button(L("Remove")) { deck.change(.pencil(.remove(place.id))) } }
        }
        .accessibilityIdentifier("quickMenu.edit.\(at)")
    }

    private func moved(_ id: UInt32, _ from: Int, to point: CGPoint, _ shape: QuickMenuShape) {
        if drag == nil { Haptics.play(.lift, at: nil) }
        var next = drag ?? Drag(id: id, from: from, to: from, at: point)
        guard next.id == id else { return }
        next.at = point
        let middle = CGPoint(x: -shape.bounds.minX, y: -shape.bounds.minY)
        next.to = shape.place(towards: point, from: middle, held: next.to) ?? next.to
        if let drag, drag.to != next.to { Haptics.play(.choice) }
        drag = next
    }

    private func drop(_ id: UInt32) {
        guard let drag, drag.id == id else { return }
        self.drag = nil
        guard deck.isConnected, drag.to != drag.from else { return }
        Haptics.play(.drop)
        move(drag.id, drag.to)
    }

    private func move(_ id: UInt32, _ to: Int) { withAnimation(Motion.slide) { deck.change(.pencil(.move(id, at: to))) } }
}

/// What a place of the quick menu does. The computer says what there is.
private struct QuickMenuChoice: View {
    @EnvironmentObject private var connection: ConnectionManager
    private var isAway: Bool { !deck.isConnected || connection.signalLost }
    @ObservedObject var deck: DeckModel
    let choosing: QuickMenuPage.Choosing
    /// With the page for a shortcut of one's own, if that is open.
    let close: () -> Void
    @State private var ownKeys = false

    private var places: [Deck.Button] { deck.deck.pencil ?? [] }
    private var place: Deck.Button? {
        guard case .place(let id) = choosing else { return nil }
        return places.first { $0.id == id }
    }

    var body: some View {
        DeckOffers(model: deck, title: place?.name ?? L("Add an action"), adds: false,
                   isThere: { $0.name == place?.name && $0.symbol == place?.symbol }, take: put) {
            DeckOwnRow(L("Shortcut of your own"), "keyboard", "quickMenu.own") { ownKeys = true }
            if let place, places.count > QuickMenuShape.fewest {
                DeckOwnRow(L("Remove"), "trash", removes: true, "quickMenu.remove") {
                    deck.change(.pencil(.remove(place.id)))
                    close()
                }
            }
        }
        .navigationDestination(isPresented: $ownKeys) {
            OwnKeys(mac: deck.isMac, isAway: isAway, alone: true, closes: false) { put(.keys(mods: $0, key: $1)) }
        }
        .disabled(isAway)
        .onAppear { deck.find(forPencil: true) }
    }

    private func put(_ new: DeckSaid.New) {
        switch choosing {
        case .new: deck.change(.pencil(.add(new, at: places.count)))
        case .place(let id): deck.change(.pencil(.set(id, new)))
        }
        close()
    }
}

import SwiftUI

/// One page of buttons. It draws what the computer said and tells what was
/// pressed. Used in the panel over the picture and on a screen of its own.
struct DeckGrid: View {
    @ObservedObject var model: DeckModel
    @ObservedObject var mover: DeckMover
    let page: Deck.Page
    let columns: Int
    let cell: CGSize
    var spacing: CGFloat = 10
    /// On a screen of its own the buttons are keys, laid out like this.
    var keys: DeckLayout.Page?
    /// Where a new button goes, and how to move and name one.
    var editor: DeckEditor?
    /// The hardware keyboard's place in the panel.
    var focus: ControlPanel.Action?
    var frames: PanelFrames?

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var look: DeckTile.Look { .init(cell: cell, isKeys: keys != nil) }
    private var widths: [Int] { keys?.widths ?? page.buttons.map(\.form.width) }

    var body: some View {
        VStack(spacing: spacing) {
            flow
            if keys?.add == .row, let editor {
                add(editor, isFirst: true).frame(height: DeckLayout.addHeight).givesWay(toNote: model.showsNote)
            }
        }
        .background(alignment: .topLeading) {
            if let keys, keys.isGrid, page.grid == nil {
                DeckPlates(taken: DeckFlow.taken(widths, columns: columns), columns: columns, rows: keys.rows, cell: cell, spacing: spacing, radius: look.radius)
                    .transition(.opacity)
            }
        }
        .background(DeckSpot(mover: mover, kind: .grid(page.id)))
        .dynamicTypeSize(...look.largestText)
    }

    private struct Slot: Identifiable {
        let id: String
        let at: Int
        let button: Deck.Button
    }

    /// With reduced motion a button fades where it was and where it goes.
    private var slots: [Slot] {
        page.buttons.enumerated().map { at, button in Slot(id: reduceMotion ? "\(button.id) \(button.slot ?? at)" : "\(button.id)", at: at, button: button) }
    }

    private var flow: some View {
        DeckFlow(columns: columns, cell: cell, spacing: spacing, fixedRows: page.grid?.rows) {
            ForEach(slots) { slot in
                DeckTile(model: model, mover: mover, button: slot.button, editor: editor, page: page, at: slot.at, look: look, focus: focus, frames: frames)
                    // It is lifted, and this is the room for it. The two change
                    // places at once: a fade would show both.
                    .opacity(mover.held?.button == slot.button.id ? 0 : 1)
                    .animation(nil, value: mover.held?.button == slot.button.id)
                    .layoutValue(key: DeckFlow.Width.self, value: slot.at < widths.count ? widths[slot.at] : slot.button.form.width)
                    .layoutValue(key: DeckFlow.Cell.self, value: slot.button.slot)
            }
            if let editor {
                if let grid = page.grid {
                    // In use a hole stays completely blank. In the editor
                    // every free cell can be chosen, including the first
                    // one after a wide control.
                    if editor.isOn {
                        ForEach(grid.empty(page.buttons), id: \.self) { slot in
                            FreePlace(isFirst: true, dashed: true, look: look, focused: false) {
                                editor.edit(.addAt(page.id, slot))
                            }
                            .accessibilityLabel("\(L("Add a button")), \(grid.label(slot))")
                            .accessibilityIdentifier("deck.slot.\(page.id).\(slot)")
                            .disabled(editor.isAway)
                            .layoutValue(key: DeckFlow.Cell.self, value: slot)
                        }
                    }
                } else {
                    ForEach(0..<free, id: \.self) { slot in
                        add(editor, isFirst: slot == 0).layoutValue(key: DeckFlow.Width.self, value: addWidth)
                    }
                }
            }
        }
    }

    private func add(_ editor: DeckEditor, isFirst: Bool) -> some View {
        FreePlace(isFirst: isFirst, dashed: keys?.isGrid != false, look: look, focused: isFirst && focus == .deckAdd(page.id)) {
            editor.edit(.add(page.id))
        }
            .modifier(FirstPlace(action: isFirst ? .deckAdd(page.id) : nil, frames: frames))
            .disabled(editor.isAway)
            .opacity(editor.isAway ? 0.5 : 1)
    }

    private var addWidth: Int { if case .key(let width) = keys?.add { width } else { 1 } }

    /// As many as the page takes, and as there are places left. One is enough
    /// while the buttons aren't being changed.
    private var free: Int {
        let free = DeckFlow.free(after: page.buttons.map(\.form))
        guard let keys else { return free }
        guard keys.isGrid else { return addsAKey ? 1 : 0 }
        return min(free, keys.rows * columns - ((DeckFlow.taken(widths, columns: columns).max() ?? -1) + 1))
    }

    private var addsAKey: Bool { if case .key = keys?.add { true } else { false } }
}

/// The places nothing is on, while the buttons are being changed.
private struct DeckPlates: View {
    let taken: Set<Int>
    let columns: Int
    let rows: Int
    let cell: CGSize
    let spacing: CGFloat
    let radius: CGFloat

    var body: some View {
        Canvas { context, _ in
            for place in 0..<rows * columns where !taken.contains(place) {
                let at = CGPoint(x: CGFloat(place % columns) * (cell.width + spacing), y: CGFloat(place / columns) * (cell.height + spacing))
                context.fill(Path(roundedRect: CGRect(origin: at, size: cell), cornerRadius: radius, style: .continuous), with: .color(FreePlace.plate))
            }
        }
        .frame(width: CGFloat(columns) * (cell.width + spacing), height: CGFloat(rows) * (cell.height + spacing))
        .flipsForRightToLeftLayoutDirection(true)
        .accessibilityHidden(true)
    }
}

/// What is being changed, in a view of its own.
enum DeckEdit: Equatable {
    /// To this page.
    case add(UInt32)
    case addAt(UInt32, Int)
    case name(Deck.Button), picture(Deck.Button)
}

/// What can be done to the buttons themselves.
struct DeckEditor {
    /// Changing is on: a tap opens the button's menu instead of pressing it.
    var isOn: Bool
    /// The computer can't hear of a new button now.
    var isAway = false
    let edit: (DeckEdit) -> Void
    let change: (DeckSaid.Change) -> Void
}

/// Rows of cells, one form after the other. One that doesn't fit beside the
/// last starts the next row, as the computer counts it.
struct DeckFlow: Layout {
    struct Width: LayoutValueKey { static let defaultValue = 1 }
    struct Cell: LayoutValueKey { static let defaultValue: Int? = nil }

    let columns: Int
    let cell: CGSize
    let spacing: CGFloat
    var fixedRows: Int?

    static func places(_ widths: [Int], columns: Int) -> [(row: Int, column: Int)] {
        Deck.sequential(widths, columns: columns)
    }

    /// The cells something is on, counted from the first.
    static func taken(_ widths: [Int], columns: Int) -> Set<Int> {
        Set(zip(places(widths, columns: columns), widths).flatMap { place, width in
            (0..<width).map { place.row * columns + place.column + $0 }
        })
    }

    /// The single cells left after `forms` on a page of a phone.
    static func free(after forms: [Deck.Form]) -> Int { free(after: forms.map(\.width)) }

    static func free(after widths: [Int]) -> Int {
        guard let last = places(widths, columns: Deck.columns).last else { return Deck.columns * Deck.rows }
        return max(0, Deck.columns * Deck.rows - last.row * Deck.columns - last.column - (widths.last ?? 0))
    }

    /// As the computer counts it.
    static func fits(_ forms: [Deck.Form]) -> Bool { (places(forms.map(\.width), columns: Deck.columns).last?.row ?? 0) < Deck.rows }

    private func size(_ columns: Int, _ rows: Int) -> CGSize {
        CGSize(width: CGFloat(columns) * (cell.width + spacing) - spacing, height: CGFloat(rows) * (cell.height + spacing) - spacing)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        if let fixedRows { return size(columns, fixedRows) }
        let rows = (Self.places(subviews.map { $0[Width.self] }, columns: columns).last?.row ?? -1) + 1
        return size(columns, max(1, rows))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let widths = subviews.map { $0[Width.self] }
        let positions = Self.places(widths, columns: columns)
        for (at, view) in subviews.enumerated() {
            let place = view[Cell.self].map { (row: $0 / columns, column: $0 % columns) } ?? positions[at]
            let point = CGPoint(x: bounds.minX + CGFloat(place.column) * (cell.width + spacing),
                                y: bounds.minY + CGFloat(place.row) * (cell.height + spacing))
            subviews[at].place(at: point, proposal: .init(size(widths[at], 1)))
        }
    }
}

/// Where a button can go. The first one adds it.
private struct FreePlace: View {
    let isFirst: Bool
    let dashed: Bool
    let look: DeckTile.Look
    let focused: Bool
    let add: () -> Void

    /// Darker than a key: nothing is on it.
    static let plate = Color(hex: 0x101012)

    var body: some View {
        Group {
            if isFirst {
                Button(action: add) {
                    Image(systemName: "plus")
                        .font(.system(size: 20 * look.scale, weight: .medium))
                        .foregroundStyle(Theme.textMuted)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .overlay(edge(Theme.textFaint))
                }
                .buttonStyle(KeyStyle(fill: dashed ? .clear : Self.plate, radius: look.radius, focused: focused, moment: .choice))
                .accessibilityLabel(L("Add a button"))
                .accessibilityIdentifier("deck.add")
            } else {
                Color.clear.contentShape(Rectangle()).overlay(edge(Theme.border)).accessibilityHidden(true)
            }
        }
    }

    private func edge(_ color: Color) -> some View {
        RoundedRectangle(cornerRadius: look.radius, style: .continuous)
            .strokeBorder(dashed ? color : .clear, style: StrokeStyle(lineWidth: 1, dash: [3, 4]))
    }
}

/// Only the first free place is one the keyboard can go to.
private struct FirstPlace: ViewModifier {
    let action: ControlPanel.Action?
    let frames: PanelFrames?

    func body(content: Content) -> some View {
        if let action { content.deckItem(action, frames) } else { content }
    }
}

// MARK: - A button

struct DeckTile: View {
    /// A tile of the panel, or a key of the screen that is all keys.
    enum Look: Equatable {
        case tile(large: Bool), key(CGSize)

        init(cell: CGSize, isKeys: Bool) { self = isKeys ? .key(cell) : .tile(large: Self.isLarge(cell)) }

        private static func isLarge(_ cell: CGSize) -> Bool { cell.width > 105 && cell.height > 105 }

        /// What is on a key grows with it.
        var scale: CGFloat {
            guard case .key(let size) = self else { return 1 }
            return min(1.9, max(0.8, min(size.width, size.height) / 130))
        }
        var radius: CGFloat {
            guard case .key(let size) = self else { return 18 }
            return min(34, max(16, min(size.width, size.height) * 0.15))
        }
        var large: Bool { self != .tile(large: false) }
        var isKey: Bool { if case .key = self { true } else { false } }
        /// A cell doesn't grow with the text, so the text stops where it is full.
        var largestText: DynamicTypeSize {
            guard case .key(let cell) = self else { return large ? .xxxLarge : .xLarge }
            guard Self.isLarge(cell) else { return .xLarge }
            let least = min(cell.width, cell.height)
            return least < 170 ? .xxxLarge : least < 240 ? .accessibility1 : .accessibility3
        }
    }

    @ObservedObject var model: DeckModel
    let mover: DeckMover
    let button: Deck.Button
    let editor: DeckEditor?
    let page: Deck.Page
    let at: Int
    let look: Look
    let focus: ControlPanel.Action?
    let frames: PanelFrames?
    /// The one that is over the others while it is held. Nothing can touch it.
    var isLifted = false

    /// The computer did it: the edge lights up for a moment.
    @State private var glow = 0.0
    /// It didn't.
    @State private var shakes: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var large: Bool { look.large }
    private var now: Deck.Now { model.deck.now[button.id] ?? .init() }
    private var press: DeckModel.Press? { model.presses[button.id] }
    private var editing: Bool { editor?.isOn == true }

    /// What the button says about itself, the newest first.
    private var says: String? {
        switch press {
        case .failed(let why): why
        case .waiting: L("Waiting")
        case nil: now.says
        }
    }

    private var saysColor: Color {
        if case .failed = press { return Theme.warning }
        switch now.look {
        case .muted, .hot: return Theme.danger
        case .ask, .warn: return Theme.warning
        case .on where button.form != .player: return Theme.accent
        default: return Theme.textMuted
        }
    }

    var body: some View {
        content
            .overlay(alignment: .topTrailing) {
                if editing {
                    Image(systemName: "line.3.horizontal")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Theme.textFaint)
                        .padding(12)
                        .accessibilityHidden(true)
                }
            }
            .opacity(now.look == .gone || !model.isConnected || model.deck.notReady != nil ? 0.5 : 1)
            // Without it iOS 17 finds no button in a tile at half strength.
            .contentShape(Rectangle())
            .background { if let editor, !isLifted { DeckSpot(mover: mover, kind: .button(button.id)) { menu(editor) } } }
            .accessibilityActions {
                if let editor { ForEach(menu(editor).flat) { item in Button(item.spoken ?? item.title, action: item.act) } }
            }
            .animation(Motion.fade, value: press)
            .animation(Motion.fade, value: now)
            .overlay {
                RoundedRectangle(cornerRadius: look.radius, style: .continuous).strokeBorder(Theme.accent, lineWidth: 2)
                    .opacity(glow)
                    .allowsHitTesting(false)
            }
            .modifier(Shake(amount: 5, animatableData: shakes))
            .onChange(of: model.confirmed[button.id]) {
                guard button.form == .button else { return }
                glow = 0.8
                withAnimation(.easeOut(duration: 0.55)) { glow = 0 }
            }
            .onChange(of: press) { before, press in
                guard case .failed = press else { return }
                if case .failed = before { return }
                Haptics.play(.failed)
                if !reduceMotion { withAnimation(.linear(duration: 0.3)) { shakes += 1 } }
            }
            // It wants an answer from someone who may not see it.
            .onChange(of: now.look) { _, look in
                if look == .ask || look == .warn, let says { AccessibilityNotification.Announcement(says).post() }
            }
    }

    @ViewBuilder private var content: some View {
        if editing {
            // The whole tile is one thing to move or change.
            Button { if mover.takesPresses { mover.openMenu(button.id) } } label: { shape(face) }
                .buttonStyle(.plain)
                .accessibilityLabel(button.name)
                .accessibilityIdentifier("deck.edit.\(button.id)")
        } else {
            switch button.form {
            case .button: single
            case .level: level
            case .player: player
            }
        }
    }

    // MARK: Forms

    private var single: some View {
        Button { press() } label: { face }
            .buttonStyle(KeyStyle(fill: fill, edge: edge, radius: look.radius, focused: focus == .deck(button.id, .middle), moment: feel(), isStill: isLifted))
            .accessibilityLabel(button.name)
            .accessibilityValue(says ?? "")
            .accessibilityHint(button.does == button.name ? "" : button.does)
            .accessibilityAddTraits(now.look == .on ? .isSelected : [])
            .accessibilityIdentifier("deck.\(button.id)")
            .deckItem(.deck(button.id, .middle), frames)
    }

    /// Not by the touch that lifted it.
    private func press(_ part: Deck.Part = .middle) { if mover.takesPresses { model.press(button.id, part) } }

    /// What a finger feels when this part goes down. Nothing where the press
    /// isn't sent: then it feels that.
    private func feel(_ part: Deck.Part = .middle) -> Haptics.Moment? {
        model.takesPresses ? now.feel(part) : nil
    }

    private var tint: Color {
        switch now.look {
        case .on: Theme.accent
        case .muted, .hot: Theme.danger
        case .ask, .warn: Theme.warning
        case .plain, .gone: Theme.text
        }
    }

    @ViewBuilder private var face: some View {
        if look.isKey { key.padding(10 * look.scale) } else { plain.padding(large ? 13 : 11) }
    }

    /// The picture in the middle and the name under it, as on a key.
    private var key: some View {
        let scale = look.scale
        return VStack(spacing: 2) {
            Spacer(minLength: 0)
            DeckPicture(model: model, picture: button.picture, symbol: button.symbol, color: tint, size: 48 * scale, symbolSize: 38 * scale)
            Spacer(minLength: 0)
            Text(button.name)
                .font(.app(min(21, 15 * max(scale, 0.95)), .medium, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
                .lineLimit(says == nil ? 2 : 1)
                .minimumScaleFactor(0.7)
            if let says {
                Text(says)
                    .font(.app(min(17, 13 * max(scale, 0.95)), relativeTo: .footnote))
                    .foregroundStyle(saysColor)
                    .lineLimit(press == nil ? 1 : 2)
                    .minimumScaleFactor(0.65)
            }
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .overlay(alignment: .topTrailing) {
            if press == .waiting { ProgressView().controlSize(.small).tint(Theme.textMuted) }
        }
    }

    private var plain: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(alignment: .top) {
                DeckPicture(model: model, picture: button.picture, symbol: button.symbol, color: tint, size: large ? 27 : 22)
                Spacer(minLength: 0)
                if press == .waiting { ProgressView().controlSize(.mini).tint(Theme.textMuted) }
            }
            Spacer(minLength: 0)
            Text(button.name)
                .font(.app(15, .medium, relativeTo: .subheadline))
                .foregroundStyle(Theme.text)
                .lineLimit(large || says == nil ? 2 : 1)
                .minimumScaleFactor(0.7)
            if let says {
                Text(says)
                    .font(.app(13, relativeTo: .footnote))
                    .foregroundStyle(saysColor)
                    .lineLimit(press == nil ? 1 : 2)
                    .minimumScaleFactor(press == nil ? 0.8 : 0.65)
            }
        }
        .multilineTextAlignment(.leading)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    /// A key is lit while something is on. Opaque: there is a plate under it.
    private var fill: Color {
        switch now.look {
        case .hot: look.isKey ? Color(hex: 0x3A1C1E) : Theme.danger.opacity(0.16)
        case .on where look.isKey && button.form == .button: Color(hex: 0x2B2E17)
        case .muted where look.isKey && button.form == .button: Color(hex: 0x261A1B)
        default: Theme.surfaceRaised
        }
    }

    private var edge: Color {
        guard look.isKey else { return .clear }
        guard button.form == .button else { return Theme.border }
        switch now.look {
        case .on: return Theme.accent.opacity(0.55)
        case .hot: return Theme.danger.opacity(0.6)
        case .ask, .warn: return Theme.warning.opacity(0.55)
        case .muted: return Theme.danger.opacity(0.3)
        case .plain, .gone: return Theme.border
        }
    }

    private func shape(_ content: some View) -> some View {
        let shape = RoundedRectangle(cornerRadius: look.radius, style: .continuous)
        return content.background(shape.fill(fill)).overlay(shape.strokeBorder(edge, lineWidth: 1).allowsHitTesting(false))
    }

    /// Has its own use for a finger that stays.
    @ViewBuilder private var spot: some View { if !isLifted { DeckSpot(mover: mover, kind: .part) } }

    private func part(_ part: Deck.Part, _ symbol: String, _ label: String) -> some View {
        Button { press(part) } label: {
            Image(systemName: symbol)
                .font(.system(size: 20 * look.scale, weight: .medium))
                .foregroundStyle(Theme.text)
                .frame(minWidth: 44 * max(1, look.scale), maxHeight: .infinity)
        }
        .buttonStyle(KeyStyle(fill: .clear, radius: look.radius - 4, focused: focus == .deck(button.id, part), moment: feel(part), isStill: isLifted))
        .background(spot)
        .accessibilityLabel(label)
        .accessibilityIdentifier("deck.\(button.id).\(part.rawValue)")
        .deckItem(.deck(button.id, part), frames)
    }

    private var level: some View {
        shape(HStack(spacing: 0) {
            part(.less, "minus", L("Quieter"))
            Button { press() } label: {
                VStack(spacing: 7 * look.scale) {
                    DeckPicture(model: model, picture: button.picture, symbol: now.look == .muted ? "muted" : button.symbol,
                                color: now.look == .muted ? Theme.danger : Theme.textMuted, size: (look.isKey ? 22 : 18) * look.scale)
                    Text(says ?? button.name)
                        .font(.app((look.isKey ? 22 : 17) * look.scale, .semibold, relativeTo: .headline))
                        .foregroundStyle(press == nil && now.look == .plain ? Theme.text : saysColor)
                        .lineLimit(1)
                        .minimumScaleFactor(0.6)
                    GeometryReader { bar in
                        Capsule().fill(Color.white.opacity(0.14))
                        Capsule().fill(now.look == .muted ? Theme.textFaint : Theme.accent)
                            .frame(width: bar.size.width * CGFloat(min(100, max(0, now.level ?? 0))) / 100)
                    }
                    .frame(height: (look.isKey ? 7 : 5) * look.scale)
                    .animation(Motion.press, value: now.level)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .buttonStyle(KeyStyle(fill: .clear, radius: look.radius - 4, focused: focus == .deck(button.id, .middle), moment: feel(), isStill: isLifted))
            .accessibilityLabel(button.name)
            .accessibilityValue(says ?? "")
            .accessibilityHint(L("Turns the sound off or on"))
            .accessibilityAdjustableAction { model.press(button.id, $0 == .increment ? .more : .less) }
            .accessibilityIdentifier("deck.\(button.id)")
            .deckItem(.deck(button.id, .middle), frames)
            part(.more, "plus", L("Louder"))
        }
        .padding(4))
        .environment(\.layoutDirection, .leftToRight)
    }

    /// The title has the width of two buttons, whatever the size, with the
    /// controls underneath.
    private var player: some View {
        shape(GeometryReader { room in
            let cover = min(room.size.height - 20, room.size.width / 3 - 20), scale = look.scale
            // As round as the tile, ten points further in.
            let radius = max(6, look.radius - 10), hasCover = now.picture.map { model.pictures[$0] != nil } ?? false
            HStack(spacing: 12 * scale) {
                DeckPicture(model: model, picture: now.picture ?? button.picture, symbol: button.symbol, color: Theme.textMuted,
                            size: cover - 10, symbolSize: cover * 0.4, radius: hasCover ? radius : nil)
                    .background {
                        if !hasCover { RoundedRectangle(cornerRadius: radius, style: .continuous).fill(Color.white.opacity(0.06)) }
                    }
                VStack(alignment: .leading, spacing: large ? 8 * scale : 0) {
                    VStack(alignment: .leading, spacing: 0) {
                        Text(press == nil ? now.says ?? button.name : says ?? button.name)
                            .font(.app(15 * min(1.6, max(1, scale)), .medium, relativeTo: .subheadline))
                            .foregroundStyle(press == nil ? Theme.text : saysColor)
                        // A low tile has room for the title only.
                        if let more = now.more, press == nil, room.size.height > 90 {
                            Text(more).font(.app(13 * min(1.5, max(1, scale)), relativeTo: .footnote)).foregroundStyle(Theme.textMuted)
                        }
                    }
                    .lineLimit(1)
                    // Together in the middle, where there is room around them.
                    .frame(maxWidth: .infinity, maxHeight: large ? nil : .infinity, alignment: .leading)
                    .accessibilityElement(children: .combine)
                    controls
                }
            }
            .padding(.leading, 10)
            .padding(.vertical, 4)
            .frame(width: room.size.width, height: room.size.height)
        })
    }

    private var controls: some View {
        let play = 44 * max(1, look.scale)
        return HStack(spacing: (large ? 14 : 6) * look.scale) {
            part(.back, "backward.end.fill", L("Previous title"))
            Button { press() } label: {
                Image(systemName: now.look == .on ? "pause.fill" : "play.fill")
                    .font(.system(size: play * 0.37))
                    .foregroundStyle(Theme.onAccent)
                    .frame(width: play - 6, height: play - 6)
                    .background(Circle().fill(Theme.text))
                    .frame(width: play, height: play)
            }
            .buttonStyle(KeyStyle(fill: .clear, radius: play / 2, focused: focus == .deck(button.id, .middle), moment: feel(), isStill: isLifted))
            .background(spot)
            .accessibilityLabel(now.look == .on ? L("Pause") : L("Play"))
            .accessibilityIdentifier("deck.\(button.id)")
            .deckItem(.deck(button.id, .middle), frames)
            part(.next, "forward.end.fill", L("Next title"))
        }
        .frame(height: play)
        // As on every player, whatever the language.
        .environment(\.layoutDirection, .leftToRight)
    }

    // MARK: Changing it

    private func menu(_ editor: DeckEditor) -> DeckMenu {
        func move(_ to: UInt32, _ at: Int) -> () -> Void { { editor.change(.move(button.id, page: to, at: at)) } }
        var items: [DeckMenu.Item] = [
            .init(title: L("Name"), symbol: "character.cursor.ibeam") { editor.edit(.name(button)) },
            .init(title: L("Picture"), symbol: "photo") { editor.edit(.picture(button)) },
        ]
        if let grid = page.grid {
            let title = L("Move to slot")
            let places: [DeckMenu.Item] = (0..<grid.count).compactMap { slot in
                let to = DeckPlace(page: page.id, at: slot)
                guard slot != button.slot, [page].moving(button.id, to: to).place(of: button.id) == to else { return nil }
                let swap = page.buttons.first(where: { $0.slot == slot })
                let label = grid.label(slot) + (swap.map { "  ⇄  \($0.name)" } ?? "")
                return .init(title: label, spoken: "\(title), \(label)") {
                    editor.change([page].moveRequest(button.id, to: to))
                }
            }
            if !places.isEmpty { items.append(.init(title: title, symbol: "square.grid.3x3", items: places)) }
        } else {
            if at > 0 { items.append(.init(title: L("Move back"), symbol: "arrow.backward", act: move(page.id, at - 1))) }
            if at < page.buttons.count - 1 { items.append(.init(title: L("Move on"), symbol: "arrow.forward", act: move(page.id, at + 1))) }
        }
        let others = (model.deck.pages ?? []).enumerated().filter { $1.id != page.id }
        if !others.isEmpty {
            let title = L("Move to page")
            items.append(.init(title: title, symbol: "square.stack", items: others.map { number, other in
                .init(title: L("Page \(number + 1)"), spoken: "\(title), \(L("Page \(number + 1)"))", act: move(other.id, other.buttons.count))
            }))
        }
        items.append(.init(title: L("Remove"), symbol: "trash", removes: true) { editor.change(.remove(button.id)) })
        return DeckMenu(says: button.does, items: items)
    }
}

private extension View {
    /// Tells the panel's keyboard where a part of a button is.
    @ViewBuilder func deckItem(_ action: ControlPanel.Action, _ frames: PanelFrames?) -> some View {
        if let frames { panelItem(action, frames) } else { self }
    }
}

extension Deck.Now {
    /// What a press of `part` does now, as a finger feels it.
    func feel(_ part: Deck.Part) -> Haptics.Moment {
        switch part {
        // The computer goes in steps of five.
        case .less: (level ?? 100) <= 5 ? .end : .step
        case .more: (level ?? 0) >= 95 ? .end : .step
        case .back, .next: .key
        case .middle: look == .on || look == .hot || look == .plain && level != nil ? .keyOff : look == .muted ? .keyOn : .key
        }
    }
}

// MARK: - A key

/// It goes down under the finger at once, and comes back like a spring. With
/// reduced motion only its light changes.
struct KeyStyle: ButtonStyle {
    var fill: Color
    var edge = Color.clear
    var radius: CGFloat
    var focused = false
    /// What a finger feels when it goes down.
    var moment: Haptics.Moment?
    /// Only its picture.
    var isStill = false

    func makeBody(configuration: Configuration) -> some View { Face(style: self, configuration: configuration) }

    private struct Face: View {
        let style: KeyStyle
        let configuration: Configuration
        @State private var isDown = false
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            let shape = RoundedRectangle(cornerRadius: style.radius, style: .continuous)
            let pressed = isDown || configuration.isPressed
            configuration.label
                .background(shape.fill(style.fill))
                .overlay(shape.fill(Color.white.opacity(pressed ? 0.1 : 0)).allowsHitTesting(false))
                .overlay(shape.strokeBorder(style.edge, lineWidth: 1).allowsHitTesting(false))
                .overlay(shape.strokeBorder(Theme.text, lineWidth: style.focused ? 2.5 : 0).allowsHitTesting(false))
                .contentShape(shape)
                .contentShape(.hoverEffect, shape)
                .hoverEffect(.highlight)
                .opacity(isEnabled ? 1 : 0.45)
                .scaleEffect(pressed && !reduceMotion ? 0.93 : 1)
                .animation(pressed ? Motion.keyDown : Motion.keyUp, value: pressed)
                // Outside what gets smaller, so that its edge stays its edge.
                .background {
                    if !style.isStill {
                        KeyTouch { point in
                            isDown = point != nil
                            if let point, isEnabled, let moment = style.moment { Haptics.play(moment, at: point) }
                        }
                    }
                }
        }
    }
}

// MARK: - Pictures

/// The program's own icon once it is here, or a symbol.
struct DeckPicture: View {
    @ObservedObject var model: DeckModel
    let picture: String?
    let symbol: String
    var color = Theme.text
    var size: CGFloat = 22
    var symbolSize: CGFloat?
    /// How round a picture is. A program's icon has corners of its own.
    var radius: CGFloat?

    var body: some View {
        Group {
            if let picture, let image = model.pictures[picture] {
                Image(uiImage: image).resizable().interpolation(.high).scaledToFit()
                    .clipShape(RoundedRectangle(cornerRadius: radius ?? size / 4, style: .continuous))
                    .frame(width: size + 10, height: size + 10)
            } else {
                Image(systemName: DeckSymbol.name(symbol))
                    .font(.system(size: symbolSize ?? size, weight: .regular))
                    .foregroundStyle(color)
                    .frame(minWidth: symbolSize == nil ? nil : size + 10, minHeight: size + 10)
            }
        }
        .accessibilityHidden(true)
    }
}

/// The computer's names for pictures, in this device's symbols.
enum DeckSymbol {
    static let all: [(name: String, symbol: String)] = [
        ("volume", "speaker.wave.2"), ("muted", "speaker.slash"), ("microphone", "mic"), ("music", "music.note"),
        ("play", "playpause"), ("next", "forward.end"), ("back", "backward.end"), ("keys", "keyboard"),
        ("program", "app"), ("folder", "folder"), ("web", "globe"), ("copy", "doc.on.doc"),
        ("paste", "doc.on.clipboard"), ("undo", "arrow.uturn.backward"), ("save", "square.and.arrow.down"),
        ("search", "magnifyingglass"), ("add", "plus.rectangle"), ("close", "xmark"), ("reload", "arrow.clockwise"),
        ("full_screen", "arrow.up.left.and.arrow.down.right"), ("camera", "video"), ("record", "record.circle"),
        ("live", "dot.radiowaves.left.and.right"), ("scene", "rectangle.3.group"), ("chat", "bubble.left"),
        ("mail", "envelope"), ("game", "gamecontroller"), ("star", "star"), ("heart", "heart"), ("lightning", "bolt"),
    ]

    /// What only the Pencil's quick menu has.
    private static let pencil = [
        "redo": "arrow.uturn.forward", "brush": "paintbrush.pointed", "eraser": "eraser",
        "smaller": "smallcircle.filled.circle", "bigger": "largecircle.fill.circle", "right_click": "contextualmenu.and.cursorarrow",
    ]

    /// What it shows, for who can't see it.
    static func label(_ name: String) -> String {
        switch name {
        case "volume": L("Volume")
        case "muted": L("Muted")
        case "microphone": L("Microphone")
        case "music": L("Music")
        case "play": L("Play or pause")
        case "next": L("Next title")
        case "back": L("Previous title")
        case "keys": L("Keyboard")
        case "program": L("Programs")
        case "folder": L("Folders")
        case "web": L("Web page")
        case "copy": L("Copy")
        case "paste": L("Paste")
        case "undo": L("Undo")
        case "save": L("Save")
        case "search": L("Search")
        case "add": L("Add")
        case "close": L("Close")
        case "reload": L("Load again")
        case "full_screen": L("Full screen")
        case "camera": L("Camera")
        case "record": L("Record")
        case "live": L("Go live")
        case "scene": L("Scene")
        case "chat": L("Chat")
        case "mail": L("Mail")
        case "game": L("Game")
        case "star": L("Star")
        case "heart": L("Heart")
        case "lightning": L("Lightning")
        default: name
        }
    }

    /// One from a later version is a plain square.
    static func name(_ name: String) -> String { all.first { $0.name == name }?.symbol ?? pencil[name] ?? "square" }
}

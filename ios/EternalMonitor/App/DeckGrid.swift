import SwiftUI

/// One page of buttons. It draws what the computer said and tells what was
/// pressed. Used in the panel over the picture and on a screen of its own.
struct DeckGrid: View {
    @ObservedObject var model: DeckModel
    let page: Deck.Page
    let columns: Int
    let cell: CGSize
    var spacing: CGFloat = 10
    /// Where a new button goes, and how to move and name one.
    var editor: DeckEditor?
    /// The hardware keyboard's place in the panel.
    var focus: ControlPanel.Action?
    var frames: PanelFrames?

    private var large: Bool { cell.width > 105 && cell.height > 105 }
    /// A cell doesn't grow with the text, so the text stops where it is full.
    private var largestText: DynamicTypeSize { !large ? .xLarge : cell.height < 150 ? .xxxLarge : .accessibility3 }

    var body: some View {
        DeckFlow(columns: columns, cell: cell, spacing: spacing) {
            ForEach(Array(page.buttons.enumerated()), id: \.element.id) { at, button in
                DeckTile(model: model, button: button, editor: editor, page: page, at: at, large: large, focus: focus, frames: frames)
                    .layoutValue(key: DeckFlow.Width.self, value: button.form.width)
            }
            if let editor {
                let free = DeckFlow.free(after: page.buttons.map(\.form))
                ForEach(0..<free, id: \.self) { slot in
                    if slot == 0 {
                        AddTile(focused: focus == .deckAdd(page.id)) { editor.edit(.add(page.id)) }
                            .deckItem(.deckAdd(page.id), frames)
                            .dropDestination(for: String.self) { ids, _ in editor.drop(ids, page.id, page.buttons.count) }
                    } else {
                        RoundedRectangle(cornerRadius: DeckTile.radius, style: .continuous)
                            .strokeBorder(Theme.border, style: StrokeStyle(lineWidth: 1, dash: [3, 4]))
                            .accessibilityHidden(true)
                            .dropDestination(for: String.self) { ids, _ in editor.drop(ids, page.id, page.buttons.count) }
                    }
                }
            }
        }
        .dynamicTypeSize(...largestText)
    }
}

/// What is being changed, in a view of its own.
enum DeckEdit: Equatable {
    /// To this page.
    case add(UInt32)
    case name(Deck.Button), picture(Deck.Button)
}

/// What can be done to the buttons themselves.
struct DeckEditor {
    /// Changing is on: a tap opens the button's menu instead of pressing it.
    var isOn: Bool
    let edit: (DeckEdit) -> Void
    let change: (DeckSaid.Change) -> Void

    @MainActor func drop(_ ids: [String], _ page: UInt32, _ at: Int) -> Bool {
        guard let id = ids.first.flatMap(UInt32.init) else { return false }
        withAnimation(Motion.gentle) { change(.move(id, page: page, at: at)) }
        return true
    }
}

/// Rows of cells, one form after the other. One that doesn't fit beside the
/// last starts the next row, as the computer counts it.
struct DeckFlow: Layout {
    struct Width: LayoutValueKey { static let defaultValue = 1 }

    let columns: Int
    let cell: CGSize
    let spacing: CGFloat

    static func places(_ widths: [Int], columns: Int) -> [(row: Int, column: Int)] {
        var row = 0, column = 0
        return widths.map { width in
            if column + width > columns { (row, column) = (row + 1, 0) }
            defer { column += width }
            return (row, column)
        }
    }

    /// The single cells left after `forms` on a page of a phone.
    static func free(after forms: [Deck.Form]) -> Int {
        let widths = forms.map(\.width)
        guard let last = places(widths, columns: Deck.columns).last else { return Deck.columns * Deck.rows }
        return max(0, Deck.columns * Deck.rows - last.row * Deck.columns - last.column - (widths.last ?? 0))
    }

    private func size(_ columns: Int, _ rows: Int) -> CGSize {
        CGSize(width: CGFloat(columns) * (cell.width + spacing) - spacing, height: CGFloat(rows) * (cell.height + spacing) - spacing)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = (Self.places(subviews.map { $0[Width.self] }, columns: columns).last?.row ?? -1) + 1
        return size(columns, max(1, rows))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let widths = subviews.map { $0[Width.self] }
        for (at, place) in Self.places(widths, columns: columns).enumerated() {
            let point = CGPoint(x: bounds.minX + CGFloat(place.column) * (cell.width + spacing),
                                y: bounds.minY + CGFloat(place.row) * (cell.height + spacing))
            subviews[at].place(at: point, proposal: .init(size(widths[at], 1)))
        }
    }
}

private struct AddTile: View {
    let focused: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "plus")
                .font(.system(size: 20, weight: .medium))
                .foregroundStyle(Theme.textMuted)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .overlay(RoundedRectangle(cornerRadius: DeckTile.radius, style: .continuous)
                    .strokeBorder(Theme.textFaint, style: StrokeStyle(lineWidth: 1, dash: [3, 4])))
        }
        .buttonStyle(PanelButtonStyle(fill: .clear, radius: DeckTile.radius, focused: focused))
        .accessibilityLabel(L("Add a button"))
        .accessibilityIdentifier("deck.add")
    }
}

// MARK: - A button

struct DeckTile: View {
    static let radius: CGFloat = 18

    @ObservedObject var model: DeckModel
    let button: Deck.Button
    let editor: DeckEditor?
    let page: Deck.Page
    let at: Int
    let large: Bool
    let focus: ControlPanel.Action?
    let frames: PanelFrames?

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
            .contextMenu { if let editor { menu(editor) } }
            .modifier(Movable(id: button.id, on: editor != nil) { editor?.drop($0, page.id, at) ?? false })
            .accessibilityActions { if let editor { menu(editor) } }
            .animation(Motion.fade, value: press)
            .animation(Motion.fade, value: now)
            // It wants an answer from someone who may not see it.
            .onChange(of: now.look) { _, look in
                if look == .ask || look == .warn, let says { AccessibilityNotification.Announcement(says).post() }
            }
    }

    @ViewBuilder private var content: some View {
        if editing {
            // The whole tile is one thing to move or change.
            Menu { if let editor { menu(editor) } } label: { shape(plain.padding(large ? 13 : 11)) }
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
        Button { model.press(button.id) } label: { plain.padding(large ? 13 : 11) }
            .buttonStyle(PanelButtonStyle(fill: fill, radius: Self.radius, focused: focus == .deck(button.id, .middle)))
            .accessibilityLabel(button.name)
            .accessibilityValue(says ?? "")
            .accessibilityHint(button.does == button.name ? "" : button.does)
            .accessibilityAddTraits(now.look == .on ? .isSelected : [])
            .accessibilityIdentifier("deck.\(button.id)")
            .deckItem(.deck(button.id, .middle), frames)
    }

    private var plain: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(alignment: .top) {
                DeckPicture(model: model, picture: button.picture, symbol: button.symbol,
                            color: now.look == .on ? Theme.accent : now.look == .muted || now.look == .hot ? Theme.danger : now.look == .ask || now.look == .warn ? Theme.warning : Theme.text,
                            size: large ? 27 : 22)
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

    private var fill: Color { now.look == .hot ? Theme.danger.opacity(0.16) : Theme.surfaceRaised }

    private func shape(_ content: some View) -> some View {
        content.background(RoundedRectangle(cornerRadius: Self.radius, style: .continuous).fill(fill))
    }

    private func part(_ part: Deck.Part, _ symbol: String, _ label: String, size: CGFloat = 20, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: size, weight: .medium))
                .foregroundStyle(Theme.text)
                .frame(minWidth: 44, maxHeight: .infinity)
        }
        .buttonStyle(PanelButtonStyle(fill: .clear, radius: Self.radius - 4, focused: focus == .deck(button.id, part)))
        .accessibilityLabel(label)
        .accessibilityIdentifier("deck.\(button.id).\(part.rawValue)")
        .deckItem(.deck(button.id, part), frames)
    }

    private var level: some View {
        shape(HStack(spacing: 0) {
            part(.less, "minus", L("Quieter")) { model.press(button.id, .less) }
            Button { model.press(button.id) } label: {
                VStack(spacing: 7) {
                    DeckPicture(model: model, picture: button.picture, symbol: now.look == .muted ? "muted" : button.symbol,
                                color: now.look == .muted ? Theme.danger : Theme.textMuted, size: 18)
                    Text(says ?? button.name)
                        .font(.app(17, .semibold, relativeTo: .headline))
                        .foregroundStyle(press == nil && now.look == .plain ? Theme.text : saysColor)
                        .lineLimit(1)
                        .minimumScaleFactor(0.6)
                    GeometryReader { bar in
                        Capsule().fill(Color.white.opacity(0.14))
                        Capsule().fill(now.look == .muted ? Theme.textFaint : Theme.accent)
                            .frame(width: bar.size.width * CGFloat(min(100, max(0, now.level ?? 0))) / 100)
                    }
                    .frame(height: 5)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .buttonStyle(PanelButtonStyle(fill: .clear, radius: Self.radius - 4, focused: focus == .deck(button.id, .middle)))
            .accessibilityLabel(button.name)
            .accessibilityValue(says ?? "")
            .accessibilityHint(L("Turns the sound off or on"))
            .accessibilityAdjustableAction { model.press(button.id, $0 == .increment ? .more : .less) }
            .accessibilityIdentifier("deck.\(button.id)")
            .deckItem(.deck(button.id, .middle), frames)
            part(.more, "plus", L("Louder")) { model.press(button.id, .more) }
        }
        .padding(4))
        .environment(\.layoutDirection, .leftToRight)
    }

    /// The title has the width of two buttons, whatever the size, with the
    /// controls underneath.
    private var player: some View {
        shape(GeometryReader { room in
            let cover = min(room.size.height - 20, room.size.width / 3 - 20)
            HStack(spacing: 12) {
                DeckPicture(model: model, picture: now.picture ?? button.picture, symbol: button.symbol, color: Theme.textMuted,
                            size: cover - 10, symbolSize: cover * 0.4)
                    .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Color.white.opacity(0.06)))
                VStack(alignment: .leading, spacing: large ? 8 : 0) {
                    VStack(alignment: .leading, spacing: 0) {
                        Text(press == nil ? now.says ?? button.name : says ?? button.name)
                            .font(.app(15, .medium, relativeTo: .subheadline))
                            .foregroundStyle(press == nil ? Theme.text : saysColor)
                        // A low tile has room for the title only.
                        if let more = now.more, press == nil, room.size.height > 90 {
                            Text(more).font(.app(13, relativeTo: .footnote)).foregroundStyle(Theme.textMuted)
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
        HStack(spacing: large ? 14 : 6) {
            part(.back, "backward.end.fill", L("Previous title")) { model.press(button.id, .back) }
            Button { model.press(button.id) } label: {
                Image(systemName: now.look == .on ? "pause.fill" : "play.fill")
                    .font(.system(size: 16))
                    .foregroundStyle(Theme.onAccent)
                    .frame(width: 38, height: 38)
                    .background(Circle().fill(Theme.text))
                    .frame(width: 44, height: 44)
            }
            .buttonStyle(PanelButtonStyle(fill: .clear, radius: 22, focused: focus == .deck(button.id, .middle)))
            .accessibilityLabel(now.look == .on ? L("Pause") : L("Play"))
            .accessibilityIdentifier("deck.\(button.id)")
            .deckItem(.deck(button.id, .middle), frames)
            part(.next, "forward.end.fill", L("Next title")) { model.press(button.id, .next) }
        }
        .frame(height: 44)
        // As on every player, whatever the language.
        .environment(\.layoutDirection, .leftToRight)
    }

    // MARK: Changing it

    @ViewBuilder private func menu(_ editor: DeckEditor) -> some View {
        if !button.does.isEmpty { Text(button.does) }
        Button { editor.edit(.name(button)) } label: { Label(L("Name"), systemImage: "character.cursor.ibeam") }
        Button { editor.edit(.picture(button)) } label: { Label(L("Picture"), systemImage: "photo") }
        if at > 0 {
            Button { editor.change(.move(button.id, page: page.id, at: at - 1)) } label: { Label(L("Move back"), systemImage: "arrow.backward") }
        }
        if at < page.buttons.count - 1 {
            Button { editor.change(.move(button.id, page: page.id, at: at + 1)) } label: { Label(L("Move on"), systemImage: "arrow.forward") }
        }
        if let pages = model.deck.pages, pages.count > 1 {
            Menu {
                ForEach(Array(pages.enumerated()), id: \.element.id) { number, other in
                    if other.id != page.id {
                        Button(L("Page \(number + 1)")) { editor.change(.move(button.id, page: other.id, at: other.buttons.count)) }
                    }
                }
            } label: { Label(L("Move to page"), systemImage: "square.stack") }
        }
        Button(role: .destructive) { editor.change(.remove(button.id)) } label: { Label(L("Remove"), systemImage: "trash") }
    }
}

private struct Movable: ViewModifier {
    let id: UInt32
    let on: Bool
    let drop: ([String]) -> Bool

    func body(content: Content) -> some View {
        if on {
            content.draggable(String(id)).dropDestination(for: String.self) { ids, _ in drop(ids) }
        } else {
            content
        }
    }
}

private extension View {
    /// Tells the panel's keyboard where a part of a button is.
    @ViewBuilder func deckItem(_ action: ControlPanel.Action, _ frames: PanelFrames?) -> some View {
        if let frames { panelItem(action, frames) } else { self }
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

    var body: some View {
        Group {
            if let picture, let image = model.pictures[picture] {
                Image(uiImage: image).resizable().interpolation(.high).scaledToFit()
                    .clipShape(RoundedRectangle(cornerRadius: size / 4, style: .continuous))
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
    static func name(_ name: String) -> String { all.first { $0.name == name }?.symbol ?? "square" }
}

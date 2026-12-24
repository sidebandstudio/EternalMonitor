import CoreGraphics

/// How the full-screen deck uses its room: how many columns a page gets, how
/// large its keys are, and whether two pages fit beside or below each other.
/// A page keeps its twelve places and their order, whatever the shape.
struct DeckLayout: Equatable {
    var columns: Int
    var rows: Int
    var cell: CGSize
    /// How many pages show at once, and where the second one is.
    var shown = 1
    var isBeside = false

    static let spacing: CGFloat = 12
    static let margin: CGFloat = 16
    /// Every row of three fits these too.
    private static let choices = [3, 4, 6]
    /// Two pages need keys at least this large, or a little smaller where one
    /// page would leave much of the room empty.
    private static let twoPages: CGFloat = 104, twoPagesInstead: CGFloat = 84

    /// What the keys and the space between them take.
    var size: CGSize {
        CGSize(width: CGFloat(columns) * (cell.width + Self.spacing) - Self.spacing,
               height: CGFloat(rows) * (cell.height + Self.spacing) - Self.spacing)
    }

    /// `pages` are the widths of the buttons on each. `lowest` is how low a
    /// key can be with what is in it; less room than that scrolls.
    static func best(for pages: [[Int]], in room: CGSize, lowest: CGFloat, largeKeys: Bool = false) -> DeckLayout {
        let one = best(pages, in: room, lowest: lowest)
        guard pages.count > 1, !largeKeys else { return one.layout }
        let beside = best(pages, in: CGSize(width: room.width / 2, height: room.height), lowest: lowest)
        let below = best(pages, in: CGSize(width: room.width, height: room.height / 2), lowest: lowest)
        var two = beside.fills >= below.fills ? beside : below
        two.layout.shown = 2
        two.layout.isBeside = beside.fills >= below.fills
        let least = min(two.layout.cell.width, two.layout.cell.height)
        return least >= twoPages && two.fills >= 0.6 || least >= twoPagesInstead && two.fills > one.fills + 0.15 ? two.layout : one.layout
    }

    /// The columns whose keys fill the room best, and how much of it.
    private static func best(_ pages: [[Int]], in room: CGSize, lowest: CGFloat) -> (layout: DeckLayout, fills: CGFloat) {
        let width = max(1, room.width - 2 * margin), height = max(1, room.height - margin)
        return choices.map { columns in
            let rows = max(Deck.columns * Deck.rows / columns, pages.map { rowsNeeded($0, columns: columns) }.max() ?? 0)
            var cell = CGSize(width: (width - CGFloat(columns - 1) * spacing) / CGFloat(columns),
                              height: (height - CGFloat(rows - 1) * spacing) / CGFloat(rows))
            // Keys, not bars: nearly square, wherever the room allows it.
            cell.width = max(48, min(cell.width, max(cell.height, lowest) * 1.3))
            cell.height = max(lowest, min(cell.height, cell.width * 1.45))
            let layout = DeckLayout(columns: columns, rows: rows, cell: cell)
            // What is out of sight fills nothing.
            let seen = min(1, height / layout.size.height)
            return (layout, layout.size.width * min(height, layout.size.height) / (width * height) * seen)
        }.max { $0.fills < $1.fills }!
    }

    /// With a place for one more, if the page isn't full.
    static func rowsNeeded(_ widths: [Int], columns: Int) -> Int {
        let free = DeckFlow.free(after: widths) > 0
        return (DeckFlow.places(free ? widths + [1] : widths, columns: columns).last?.row ?? 0) + 1
    }
}

import CoreGraphics

/// How the full-screen deck uses its room. A page keeps the order of its
/// buttons, and its keys get as large as there is room for: with few of them
/// that is a few large ones, not many places with nothing on them. Every place
/// of the page shows only while the buttons are being changed.
struct DeckLayout: Equatable {
    struct Page: Equatable {
        /// Where one more button is added.
        enum Add: Equatable {
            case none
            /// A key after the last one, this many cells wide.
            case key(Int)
            /// A low row under keys that leave no place beside them.
            case row
        }

        var columns: Int
        var rows: Int
        /// The cells of each button. A wide one takes what its row leaves.
        var widths: [Int]
        var add = Add.none
        /// All of its places show.
        var isGrid = false
        var cell = CGSize.zero
        var gutter = DeckLayout.spacing

        /// What the keys and the space between them take.
        var size: CGSize {
            CGSize(width: CGFloat(columns) * (cell.width + gutter) - gutter,
                   height: CGFloat(rows) * (cell.height + gutter) - gutter + (add == .row ? gutter + addHeight : 0))
        }
    }

    var pages: [Page]
    /// Both pages are there at once, beside or below each other. Otherwise each
    /// page fills the screen, and the next one is a swipe away.
    var isTogether = false
    var isBeside = false

    static let spacing: CGFloat = 12
    static let margin: CGFloat = 16
    /// Between two pages, so that one sees where the first ends.
    static let gap: CGFloat = 36
    static let addHeight: CGFloat = 48
    /// Two pages show together only if their keys stay at least this large, and
    /// never on a small screen.
    private static let together: CGFloat = 112, togetherWhileChanging: CGFloat = 84, smallScreen: CGFloat = 500

    /// `pages` are the widths of the buttons on each. `lowest` is how low a
    /// key can be with what is in it; less room than that scrolls. The keys go
    /// from edge to edge of `room`.
    /// `stays`: two pages that show together still do, however large the keys.
    static func best(for pages: [[Int]], in room: CGSize, lowest: CGFloat, changing: Bool = false, largeKeys: Bool = false,
                     stays: Bool = false, grids: [Deck.Grid?] = []) -> DeckLayout {
        // Never merge a fixed page into a two-page spread when rotating.
        // The same corner should stay under the user's hand.
        if grids.count == pages.count, grids.contains(where: { $0 != nil }) {
            return DeckLayout(pages: pages.indices.map { index in
                guard let grid = grids[index] else {
                    return one(pages[index], in: room, lowest: lowest, changing: changing)
                }
                let gap = grid.gutter(in: room.width, upTo: spacing)
                let cell = CGSize(width: max(1, (room.width + gap) / CGFloat(grid.columns) - gap),
                                  height: max(lowest, (room.height + gap) / CGFloat(grid.rows) - gap))
                return Page(columns: grid.columns, rows: grid.rows, widths: pages[index],
                            isGrid: changing, cell: cell, gutter: gap)
            })
        }
        if pages.count == 2, !largeKeys, min(room.width, room.height) >= smallScreen,
           let all = [below(pages, in: room, changing: changing), beside(pages, in: room, changing: changing)].compactMap({ $0 })
            .max(by: { score($0.pages[0].cell) < score($1.pages[0].cell) }),
           stays || min(all.pages[0].cell.width, all.pages[0].cell.height) >= (changing ? togetherWhileChanging : together) {
            return all
        }
        return DeckLayout(pages: pages.map { one($0, in: room, lowest: lowest, changing: changing) })
    }

    /// One page with the screen to itself.
    private static func one(_ widths: [Int], in room: CGSize, lowest: CGFloat, changing: Bool) -> Page {
        choices([widths], changing: changing).map { columns in
            var page = page(widths, columns: columns, changing: changing)
            let extra = page.add == .row ? spacing + addHeight : 0
            page.cell = CGSize(width: share(room.width, columns), height: share(room.height - extra, page.rows))
            let fits = page.cell.height >= lowest
            page.cell.height = fits ? highest(page.cell) : lowest
            // What is out of sight is worth nothing.
            return (page, score(page.cell) * (fits ? 1 : max(0, room.height) / page.size.height * 0.5))
        }.max { $0.1 < $1.1 }!.0
    }

    private static func below(_ pages: [[Int]], in room: CGSize, changing: Bool) -> DeckLayout? {
        choices(pages, changing: changing).map { columns in
            var all = pages.indices.map { page(pages[$0], columns: columns, changing: changing, adds: $0 == adding(pages)) }
            let extra = all.map { $0.add == .row ? spacing + addHeight : 0 }.reduce(0, +) + CGFloat(all.count - 1) * (gap - spacing)
            var cell = CGSize(width: share(room.width, columns), height: share(room.height - extra, all.map(\.rows).reduce(0, +)))
            cell.height = highest(cell)
            for at in all.indices { all[at].cell = cell }
            return DeckLayout(pages: all, isTogether: true)
        }.max { score($0.pages[0].cell) < score($1.pages[0].cell) }
    }

    /// Each as narrow as it can be in that many rows.
    private static func beside(_ pages: [[Int]], in room: CGSize, changing: Bool) -> DeckLayout? {
        (1...6).compactMap { rows -> DeckLayout? in
            var all: [Page] = []
            for (at, widths) in pages.enumerated() {
                let ways = choices([widths], changing: changing).map {
                    page(widths, columns: $0, changing: changing, adds: at == adding(pages))
                }
                guard let page = ways.first(where: { $0.rows <= rows }) else { return nil }
                all.append(page)
            }
            let extra = all.contains { $0.add == .row } ? spacing + addHeight : 0
            var cell = CGSize(width: share(room.width - CGFloat(all.count - 1) * (gap - spacing), all.map(\.columns).reduce(0, +)),
                              height: share(room.height - extra, all.map(\.rows).max() ?? 1))
            cell.height = highest(cell)
            for at in all.indices { all[at].cell = cell }
            return DeckLayout(pages: all, isTogether: true, isBeside: true)
        }.max { score($0.pages[0].cell) < score($1.pages[0].cell) }
    }

    /// Pages that show together have one place for one more button between
    /// them: on the last page with room for it.
    private static func adding(_ pages: [[Int]]) -> Int? { pages.lastIndex { DeckFlow.free(after: $0) > 0 } }

    private static func choices(_ pages: [[Int]], changing: Bool) -> [Int] {
        // Every row of three fits these too.
        changing ? [3, 4, 6] : Array(max(2, pages.joined().max() ?? 1)...8)
    }

    private static func share(_ length: CGFloat, _ parts: Int) -> CGFloat {
        max(1, (length - CGFloat(parts - 1) * spacing) / CGFloat(parts))
    }

    /// Keys, not columns.
    private static func highest(_ cell: CGSize) -> CGFloat { min(cell.height, cell.width * 1.7, 360) }

    /// How easy a key is to hit. Nobody misses one of three hundred points,
    /// and a bar is no larger than it is low.
    private static func score(_ cell: CGSize) -> CGFloat {
        let width = min(cell.width, cell.height * 1.6, 320), height = min(cell.height, 320)
        return width * height / (1 + 0.05 * abs(log(max(1, cell.width) / max(1, cell.height))))
    }

    static func page(_ widths: [Int], columns: Int, changing: Bool, adds: Bool = true) -> Page {
        let places = DeckFlow.places(widths, columns: columns)
        let last = places.last.map { $0.row } ?? 0
        let isFull = DeckFlow.free(after: widths) == 0
        if changing {
            let next = isFull ? places : DeckFlow.places(widths + [1], columns: columns)
            return Page(columns: columns, rows: max(Deck.columns * Deck.rows / columns, (next.last?.row ?? 0) + 1), widths: widths, isGrid: true)
        }
        var page = Page(columns: columns, rows: last + 1, widths: widths)
        for row in 0...last {
            let these = places.indices.filter { places[$0].row == row }
            let left = columns - these.map { widths[$0] }.reduce(0, +)
            if row == last, !isFull, adds || widths.isEmpty {
                page.add = widths.isEmpty ? .key(1) : left > 0 ? .key(left) : .row
            } else if left > 0, let widest = these.max(by: { widths[$0] < widths[$1] }), widths[widest] > 1 {
                page.widths[widest] += left
            }
        }
        return page
    }
}

extension Deck.Grid {
    /// Give a six-column row as much finger room as a narrow panel allows.
    func gutter(in width: CGFloat, upTo maximum: CGFloat) -> CGFloat {
        guard columns > 1 else { return maximum }
        return max(2, min(maximum, (width - 44 * CGFloat(columns)) / CGFloat(columns - 1)))
    }
}

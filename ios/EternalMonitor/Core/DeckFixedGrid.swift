import Foundation

extension Deck {
    /// The host uses these same positions for an automatic page. Preserve
    /// any space left by wide controls when first turning the grid on.
    static func sequential(_ widths: [Int], columns: Int) -> [(row: Int, column: Int)] {
        var row = 0, column = 0
        return widths.map { width in
            if column + width > columns { (row, column) = (row + 1, 0) }
            defer { column += width }
            return (row, column)
        }
    }

    /// The same cell budget and row rules as host/src/deck/grid.rs.
    /// Slots are zero based and count across each row.
    struct Grid: Equatable, Hashable {
        let columns: Int
        let rows: Int
        var count: Int { columns * rows }

        init?(columns: Int, rows: Int) {
            guard (1...6).contains(columns), (1...6).contains(rows),
                  columns * rows <= Deck.columns * Deck.rows else { return nil }
            self.columns = columns
            self.rows = rows
        }

        static let standard = Grid(columns: Deck.columns, rows: Deck.rows)!
        static let sizes = (1...6).flatMap { columns in
            (1...6).compactMap { rows in Grid(columns: columns, rows: rows) }
        }.sorted { $0.count > $1.count }

        func label(_ slot: Int) -> String {
            L("Row \(slot / columns + 1), column \(slot % columns + 1)")
        }

        func mask(_ slot: Int, width: Int) -> Int? {
            guard (0..<count).contains(slot), (1...columns).contains(width),
                  slot % columns + width <= columns else { return nil }
            return ((1 << width) - 1) << slot
        }

        func occupied(_ buttons: [Button]) -> Int? {
            var bits = 0
            for button in buttons {
                guard let at = button.slot, let used = mask(at, width: button.form.width),
                      bits & used == 0 else { return nil }
                bits |= used
            }
            return bits
        }

        func holds(_ buttons: [Button]) -> Bool { occupied(buttons) != nil }

        func empty(_ buttons: [Button]) -> [Int] {
            guard let used = occupied(buttons) else { return [] }
            return (0..<count).filter { used & (1 << $0) == 0 }
        }

        /// How much of this row is free at the selected slot. The host
        /// checks again in case a different editor got there first.
        func room(at slot: Int, among buttons: [Button]) -> Int {
            guard let used = occupied(buttons), (0..<count).contains(slot) else { return 0 }
            var width = 0
            while let bits = mask(slot, width: width + 1), used & bits == 0 { width += 1 }
            return width
        }

        /// Try the old row and column first. A wide button sometimes needs
        /// an earlier single key moved to the next row to fit on this page.
        func arrange(_ buttons: [Button], from old: Grid?) -> [Button]? {
            guard buttons.count <= count, buttons.allSatisfy({ $0.form.width <= columns }),
                  buttons.reduce(0, { $0 + $1.form.width }) <= count else { return nil }
            let old = old ?? .standard
            let automatic = Deck.sequential(buttons.map { $0.form.width }, columns: Deck.columns)
            let preferred: [Int?] = buttons.indices.map { index in
                let place = automatic[index]
                let slot = buttons[index].slot ?? (place.row * Deck.columns + place.column)
                guard (0..<old.count).contains(slot),
                      slot % old.columns < columns else { return nil }
                let target = slot / old.columns * columns + slot % old.columns
                return mask(target, width: buttons[index].form.width) == nil ? nil : target
            }
            // Fit the pins that survived the resize before filling holes.
            let order = buttons.indices.filter { preferred[$0] != nil } + buttons.indices.filter { preferred[$0] == nil }
            var failed = Set<Int>(), buttons = buttons
            func fit(_ position: Int, used: Int) -> Bool {
                guard position < buttons.count else { return true }
                guard !failed.contains(used) else { return false }
                let index = order[position]
                let width = buttons[index].form.width
                for candidate in -1..<count {
                    let slot = candidate == -1 ? preferred[index] ?? -1 : candidate
                    guard let bits = mask(slot, width: width), bits & used == 0 else { continue }
                    if fit(position + 1, used: used | bits) {
                        buttons[index].slot = slot
                        return true
                    }
                }
                failed.insert(used)
                return false
            }
            guard fit(0, used: 0) else { return nil }
            return buttons.sorted { ($0.slot ?? 0) < ($1.slot ?? 0) }
        }
    }
}

extension Deck.Page {
    /// A dense page may have six volume controls and need a wider or taller
    /// grid when coming back from Automatic.
    var suggestedGrid: Deck.Grid {
        if resized(to: .standard) != nil { return .standard }
        return Deck.Grid.sizes.first { resized(to: $0) != nil } ?? .standard
    }

    func resized(to size: Deck.Grid?) -> Self? {
        guard size != grid else { return self }
        var copy = self
        copy.grid = size
        if let size {
            guard let buttons = size.arrange(buttons, from: grid) else { return nil }
            copy.buttons = buttons
        } else {
            for at in copy.buttons.indices { copy.buttons[at].slot = nil }
        }
        return copy
    }
}

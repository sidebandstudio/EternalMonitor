import Foundation

/// The buttons as the computer says they are. It owns them: this device draws
/// what it is told, and sends which one was pressed.
/// `host/src/deck/messages.rs` has the other side of these messages.
struct Deck: Equatable {
    enum Form: String { case button, level, player
        /// In columns of a phone's three.
        var width: Int { self == .button ? 1 : self == .level ? 2 : 3 }
    }

    enum Part: String { case middle, less, more, back, next }

    enum Look: String { case plain, on, hot, muted, ask, warn, gone }

    struct Button: Identifiable, Equatable {
        let id: UInt32
        var form = Form.button
        var name: String
        var symbol: String
        var picture: String?
        /// What it does, in a sentence.
        var does = ""
        /// Start cell on a fixed grid. Wide buttons use adjacent cells.
        var slot: Int?
    }

    struct Page: Identifiable, Equatable {
        let id: UInt32
        var buttons: [Button]
        var supportsGrid = false
        var grid: Grid?
    }

    struct Now: Equatable {
        var look = Look.plain
        var says: String?
        var more: String?
        var level: Int?
        /// The cover of what plays.
        var picture: String?
        /// What a press would do now, where a wrong one hurts. The press
        /// brings it back, so that the computer knows what was seen.
        var tap: String?
    }

    struct Offer: Identifiable, Equatable {
        let id: String
        var form = Form.button
        var name: String
        var symbol: String
        var picture: String?
        /// What it does, in a sentence.
        var does = ""
    }

    struct Group: Identifiable, Equatable {
        let id: String
        var name: String
        var searching: Bool
        /// What there is to know about them, above all why there are none.
        var note: String?
        var offers: [Offer]
    }

    /// The version of the messages this app speaks.
    static let version = 1
    static let columns = 3, rows = 4

    var computer = ""
    /// Nil until the computer said them for the first time.
    var pages: [Page]?
    /// The Pencil's quick menu, clockwise from the top. Nil for a computer
    /// that has none.
    var pencil: [Button]?
    var now: [UInt32: Now] = [:]
    /// Why the computer takes no presses, in its own words.
    var notReady: String?
    var canUndo = false
    var groups: [Group] = []
}

/// Where the Pencil was, as in its input: `x` and `y` across the picture or
/// the pad, and for a graphics tablet which display that stood for.
struct DeckTip: Equatable {
    var x: UInt16
    var y: UInt16
    var map: UInt16 = 0
}

/// A message from the computer.
enum DeckHeard: Equatable {
    case pages(computer: String, pages: [Deck.Page], canUndo: Bool, pencil: [Deck.Button]? = nil)
    case state([UInt32: Deck.Now])
    case computer(notReady: String?)
    case done(n: UInt32, says: String?, ok: Bool)
    case offers(n: UInt32, groups: [Deck.Group])
    /// The last change stays only until the computer's program ends.
    case unsaved(says: String)
    /// Show nothing but the buttons, or the screen again.
    case show(full: Bool)
    case picture(id: String, data: Data)

    /// Nil for what a later version says.
    init?(_ message: Data) {
        if message.first == 1 {
            let bytes = Data(message)
            guard bytes.count > 2, bytes.count > 2 + Int(bytes[1]) else { return nil }
            let end = 2 + Int(bytes[1])
            self = .picture(id: String(decoding: bytes[2..<end], as: UTF8.self), data: Data(bytes[end...]))
            return
        }
        guard let object = try? JSONSerialization.jsonObject(with: message) as? [String: Any],
              let (name, value) = object.first, let said = value as? [String: Any] else { return nil }
        switch name {
        case "pages":
            guard let pages = said["pages"] as? [[String: Any]] else { return nil }
            self = .pages(computer: said["computer"] as? String ?? "", pages: pages.compactMap(Deck.Page.init),
                          canUndo: said["undo"] as? Bool ?? false,
                          pencil: ((said["pencil"] as? [String: Any])?["places"] as? [[String: Any]])?.compactMap(Deck.Button.init))
        case "state":
            guard let of = said["of"] as? [String: [String: Any]] else { return nil }
            self = .state(Dictionary(uniqueKeysWithValues: of.compactMap { key, now in UInt32(key).map { ($0, Deck.Now(now)) } }))
        case "pc":
            self = .computer(notReady: said["ready"] as? Bool == true ? nil : said["says"] as? String ?? "")
        case "done":
            guard let n = said["n"] as? UInt32 else { return nil }
            self = .done(n: n, says: said["says"] as? String, ok: said["ok"] as? Bool ?? false)
        case "offers":
            guard let n = said["n"] as? UInt32, let groups = said["groups"] as? [[String: Any]] else { return nil }
            self = .offers(n: n, groups: groups.compactMap(Deck.Group.init))
        case "unsaved":
            guard let says = said["says"] as? String else { return nil }
            self = .unsaved(says: says)
        case "show":
            guard let full = said["full"] as? Bool else { return nil }
            self = .show(full: full)
        default:
            return nil
        }
    }
}

private extension Deck.Page {
    init?(_ said: [String: Any]) {
        guard let id = said["id"] as? UInt32, let buttons = said["buttons"] as? [[String: Any]] else { return nil }
        self.init(id: id, buttons: buttons.compactMap(Deck.Button.init))
        // On an older host this field is absent. A new host sends null
        // for automatic pages. Bad geometry must never hide a control.
        supportsGrid = said["grid"] is NSNull
        if let size = said["grid"] as? [String: Any],
           let columns = size["columns"] as? Int, let rows = size["rows"] as? Int,
           let fixed = Deck.Grid(columns: columns, rows: rows),
           self.buttons.count == buttons.count {
            for at in self.buttons.indices { self.buttons[at].slot = buttons[at]["slot"] as? Int }
            if fixed.holds(self.buttons) {
                grid = fixed
                supportsGrid = true
                self.buttons.sort { ($0.slot ?? 0) < ($1.slot ?? 0) }
            } else {
                for at in self.buttons.indices { self.buttons[at].slot = nil }
            }
        }
    }
}

private extension Deck.Button {
    init?(_ said: [String: Any]) {
        guard let id = said["id"] as? UInt32 else { return nil }
        self.init(id: id, form: Deck.Form(said), name: said["name"] as? String ?? "",
                  symbol: said["symbol"] as? String ?? "", picture: said["picture"] as? String,
                  does: said["does"] as? String ?? "")
    }
}

private extension Deck.Offer {
    init?(_ said: [String: Any]) {
        guard let id = said["id"] as? String else { return nil }
        self.init(id: id, form: Deck.Form(said), name: said["name"] as? String ?? "",
                  symbol: said["symbol"] as? String ?? "", picture: said["picture"] as? String,
                  does: said["does"] as? String ?? "")
    }
}

private extension Deck.Group {
    init?(_ said: [String: Any]) {
        guard let id = said["id"] as? String, let offers = said["offers"] as? [[String: Any]] else { return nil }
        self.init(id: id, name: said["name"] as? String ?? "", searching: said["searching"] as? Bool ?? false,
                  note: said["note"] as? String, offers: offers.compactMap(Deck.Offer.init))
    }
}

private extension Deck.Form {
    /// A form from a later version is an ordinary button here.
    init(_ said: [String: Any]) { self = (said["form"] as? String).flatMap(Self.init) ?? .button }
}

private extension Deck.Now {
    init(_ said: [String: Any]) {
        self.init(look: (said["look"] as? String).flatMap(Deck.Look.init) ?? .plain, says: said["says"] as? String,
                  more: said["more"] as? String, level: said["level"] as? Int, picture: said["picture"] as? String,
                  tap: said["tap"] as? String)
    }
}

/// A message to the computer.
enum DeckSaid {
    /// What a new button does: something the computer offered, or keys or a
    /// web page of one's own.
    enum New {
        case offer(String)
        case keys(mods: [String], key: String)
        case web(String)
    }

    enum Change {
        case grid(UInt32, Deck.Grid?)
        case addAt(New, page: UInt32, slot: Int)
        case pin(UInt32, page: UInt32, slot: Int, swap: UInt32?)
        case add(New, page: UInt32, at: Int)
        case move(UInt32, page: UInt32, at: Int)
        case remove(UInt32)
        case name(UInt32, String?)
        case picture(UInt32, String?)
        case addPage, removePage(UInt32), undo
        case pencil(Menu)
    }

    /// A change to the Pencil's quick menu.
    enum Menu {
        case add(New, at: Int)
        /// Something else in this place.
        case set(UInt32, New)
        case move(UInt32, at: Int)
        case remove(UInt32)
        case reset
    }

    /// `full`: the buttons are all this device shows. `pencil`: it has a quick
    /// menu for them.
    case hello(language: String, full: Bool, pencil: Bool = false)
    case look(Bool)
    case press(n: UInt32, button: UInt32, part: Deck.Part, atUs: UInt64, saw: String?, tip: DeckTip? = nil)
    /// One of the drawing actions by its name, without the menu.
    case draw(n: UInt32, what: String, atUs: UInt64, tip: DeckTip?)
    case want([String])
    /// `pencil`: what can be in the quick menu.
    case find(n: UInt32, pencil: Bool = false)
    case change(n: UInt32, Change)

    var data: Data {
        let object: [String: Any] = switch self {
        case .hello(let language, let full, let pencil):
            ["hello": (["v": Deck.version, "lang": language, "full": full, "pencil": pencil ? true : nil] as [String: Any?]).compactMapValues { $0 }]
        case .look(let on): ["look": ["on": on]]
        case .press(let n, let button, let part, let at, let saw, let tip):
            ["press": (["n": n, "button": button, "part": part.rawValue, "at": at, "saw": saw, "tip": tip?.object] as [String: Any?]).compactMapValues { $0 }]
        case .draw(let n, let what, let at, let tip):
            ["draw": (["n": n, "what": what, "at": at, "tip": tip?.object] as [String: Any?]).compactMapValues { $0 }]
        case .want(let pictures): ["want": ["pictures": pictures]]
        case .find(let n, let pencil): ["find": (["n": n, "pencil": pencil ? true : nil] as [String: Any?]).compactMapValues { $0 }]
        case .change(let n, let change): ["change": ["n": n, "do": change.object]]
        }
        // Numbers and text only: it can't fail.
        return (try? JSONSerialization.data(withJSONObject: object, options: .sortedKeys)) ?? Data()
    }
}

private extension DeckTip {
    var object: [String: Any] { ["x": x, "y": y, "map": map] }
}

private extension DeckSaid.New {
    func object(with rest: [String: Any]) -> [String: Any] {
        var all = rest
        switch self {
        case .offer(let id): all["offer"] = id
        case .keys(let mods, let key): all["keys"] = ["mods": mods, "key": key] as [String: Any]
        case .web(let address): all["web"] = address
        }
        return all
    }
}

private extension DeckSaid.Menu {
    var object: Any {
        switch self {
        case .add(let new, let at): return ["add": new.object(with: ["at": at])]
        case .set(let place, let new): return ["set": new.object(with: ["place": place])]
        case .move(let place, let at): return ["move": ["place": place, "at": UInt32(clamping: at)]]
        case .remove(let place): return ["remove": ["place": place]]
        case .reset: return "reset"
        }
    }
}

private extension DeckSaid.Change {
    var object: Any {
        switch self {
        case .pencil(let change): return ["pencil": change.object]
        case .grid(let page, let size):
            let dimensions: Any = size.map { ["columns": $0.columns, "rows": $0.rows] as Any } ?? NSNull()
            return ["grid": ["page": page, "grid": dimensions] as [String: Any]]
        case .addAt(let new, let page, let slot): return ["add_at": new.object(with: ["page": page, "slot": slot])]
        case .pin(let button, let page, let slot, let swap):
            return ["pin": (["button": button, "page": page, "slot": slot, "swap": swap] as [String: Any?]).compactMapValues { $0 }]
        case .add(let new, let page, let at): return ["add": new.object(with: ["page": page, "at": at])]
        case .move(let button, let page, let at): return ["move": ["button": button, "page": page, "at": UInt32(clamping: at)]]
        case .remove(let button): return ["remove": ["button": button]]
        case .name(let button, let name): return ["name": ["button": button, "name": name ?? NSNull()] as [String: Any]]
        case .picture(let button, let picture): return ["picture": ["button": button, "picture": picture ?? NSNull()] as [String: Any]]
        case .addPage: return "add_page"
        case .removePage(let page): return ["remove_page": ["page": page]]
        case .undo: return "undo"
        }
    }
}

extension Array where Element == Deck.Button {
    /// The drag preview and the local result of a drop use the same order.
    /// The last slot is at the end of the remaining places.
    @discardableResult
    mutating func movePlace(_ id: UInt32, to index: Int) -> Bool {
        guard let from = firstIndex(where: { $0.id == id }) else { return false }
        let place = remove(at: from)
        insert(place, at: Swift.min(count, Swift.max(0, index)))
        return true
    }
}

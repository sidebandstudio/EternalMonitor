import SwiftUI

/// The buttons on this device: what the computer said about them, and what is
/// on its way to it. A press goes out once, and nothing presses the button
/// again but a finger. When no answer comes in time, or the connection ends
/// first, nobody knows whether it happened, and the button says no more than
/// that.
@MainActor
final class DeckModel: ObservableObject {
    /// What a button says about its last press, besides what the computer
    /// says about it.
    enum Press: Equatable {
        case waiting
        /// Why it didn't work.
        case failed(String)
    }

    @Published private(set) var deck = Deck()
    @Published private(set) var presses: [UInt32: Press] = [:]
    /// Counts for each button what the computer said it did.
    @Published private(set) var confirmed: [UInt32: Int] = [:]
    @Published private(set) var pictures: [String: UIImage] = [:]
    /// The computer has buttons for this device and is there.
    @Published private(set) var isConnected = false
    /// Why the last change to the buttons didn't work, for a moment.
    @Published private(set) var changeFailure: String?
    /// Undo is offered for a moment after a change made here.
    @Published private(set) var offersUndo = false
    var showsUndo: Bool { offersUndo && deck.canUndo }
    /// "Undo", or why something failed, stands on the lower edge.
    var showsNote: Bool { changeFailure != nil || showsUndo }
    /// The computer's list is asked for and not here yet.
    @Published private(set) var isFinding = false
    /// What was put on a page from the computer's list since it was opened.
    @Published private(set) var added: Set<String> = []
    /// Counts what someone did here: every press and every change.
    @Published private(set) var used = 0

    private var send: ((Data) -> Void)?
    /// Whose buttons these are.
    private var computer: String?
    /// It has a Mac's keys.
    private(set) var isMac = false
    private var isFull = false
    private var hasPencil = false
    /// The computer wants to see nothing but the buttons here, or the screen
    /// again.
    var onShow: ((_ full: Bool) -> Void)?
    /// Who shows the buttons, or needs to know how they are.
    enum Looker { case deck, menu, settings }
    private var lookers: Set<Looker> = []
    private var isSeen: Bool { !lookers.isEmpty }
    /// What the Pencil asked for that has no answer yet.
    private var drawn: Set<UInt32> = []
    /// Why that didn't work.
    var onPencilFailure: ((String) -> Void)?
    private var number: UInt32 = 0
    /// The button of each press that waits for its answer, and of those that
    /// waited too long. Their answer may still come.
    private var sent: [UInt32: UInt32] = [:]
    private var late: [UInt32: UInt32] = [:]
    /// The changes on their way, and what each takes from the list.
    private var changes: [UInt32: String?] = [:]
    /// Those that show here already, and that the computer hasn't saved yet.
    private var ahead: Set<UInt32> = []
    private var asked: Set<String> = []
    /// The pages and the quick menu as the computer said them last, for a
    /// change it refuses.
    private var told: (pages: [Deck.Page]?, pencil: [Deck.Button]?)
    /// Its list is for the quick menu, and the number it was asked for with.
    private var found: (forPencil: Bool, n: UInt32) = (false, 0)
    private var clearing: [UInt32: Task<Void, Never>] = [:]
    private var failureTask: Task<Void, Never>?
    private var undoTask: Task<Void, Never>?
    private let clock: () -> UInt64
    private var secondsToTell = DeckModel.secondsToTell
    /// How long a change can be taken back.
    var secondsToUndo = 6.0

    /// A press that takes longer says so on its button.
    static let secondsToWait = 0.4
    static let secondsToAnswer = 2.5
    static let secondsToTell = 3.0

    init(clock: @escaping () -> UInt64 = ControlChannel.clientNowUs) {
        self.clock = clock
    }

    // MARK: - The connection

    /// The session with a computer that has buttons for this device.
    /// `isFull`: the buttons are all this device shows. `hasPencil`: it has a
    /// quick menu for a Pencil.
    func start(with computer: String, isMac: Bool = false, isFull: Bool = false, hasPencil: Bool = false,
               language: AppLanguage = LanguageStore.shared.current,
               send: @escaping (Data) -> Void) {
        if computer != self.computer { forget() }
        self.computer = computer
        self.isMac = isMac
        self.isFull = isFull
        self.hasPencil = hasPencil
        self.send = send
        isConnected = true
        say(.hello(language: language.rawValue, full: isFull, pencil: hasPencil))
    }

    /// The session is over. The buttons stay as they were, to see and not to
    /// press, until the computer is back.
    func stop() {
        guard isConnected else { return }
        isConnected = false
        send = nil
        isFinding = false
        for button in Set(sent.values) { fail(button, L("No answer")) }
        sent = [:]
        late = [:]
        if !ahead.isEmpty { takeBack(L("No answer")) } else if !changes.isEmpty { tell(L("No answer")) }
        if !drawn.isEmpty { onPencilFailure?(L("No answer")) }
        drawn = []
        changes = [:]
        asked = asked.filter { pictures[$0] != nil }
    }

    /// Another computer has other buttons.
    private func forget() {
        stop()
        deck = Deck()
        presses = [:]
        pictures = [:]
        asked = []
    }

    /// Someone sees the buttons, or no longer: only then does the computer
    /// say what changes.
    func look(_ on: Bool, for looker: Looker = .deck) {
        let before = isSeen
        if on { lookers.insert(looker) } else { lookers.remove(looker) }
        if isSeen != before { say(.look(isSeen)) }
    }

    func changeLanguage(_ language: AppLanguage) {
        if isConnected { say(.hello(language: language.rawValue, full: isFull, pencil: hasPencil)) }
    }

    private func say(_ said: DeckSaid) { send?(said.data) }

    func hear(_ message: Data) {
        switch DeckHeard(message) {
        case .pages(let computer, let pages, let canUndo, let pencil):
            var new = deck
            (new.computer, new.pages, new.canUndo, new.pencil) = (computer, pages, canUndo, pencil)
            let there = Set((pages.flatMap(\.buttons) + (pencil ?? [])).map(\.id))
            new.now = new.now.filter { there.contains($0.key) }
            deck = new
            told = (pages, pencil)
            fetch((pages.flatMap(\.buttons) + (pencil ?? [])).compactMap(\.picture))
            // They are here for when someone opens them.
            if !isSeen { say(.look(false)) }
        case .state(let states):
            deck.now.merge(states) { $1 }
            fetch(states.values.compactMap(\.picture))
        case .computer(let notReady): deck.notReady = notReady
        case .done(let n, let says, let ok): done(n, ok ? nil : says ?? L("That didn't work."))
        case .offers(let n, let groups):
            // Not one that was asked for something else.
            guard n >= found.n else { return }
            deck.groups = groups
            isFinding = false
        case .unsaved(let says): tell(says)
        case .show(let full): onShow?(full)
        case .picture(let id, let data): pictures[id] = UIImage(data: data)
        case nil: break
        }
    }

    // MARK: - Presses

    /// Whether a press can be sent now.
    var takesPresses: Bool { isConnected && deck.notReady == nil }

    func press(_ button: UInt32, _ part: Deck.Part = .middle) {
        used += 1
        guard takesPresses else { return fail(button, L("Not sent")) }
        number &+= 1
        let n = number
        sent[n] = button
        if case .failed = presses[button] { presses[button] = nil }
        say(.press(n: n, button: button, part: part, atUs: clock(), saw: deck.now[button]?.tap))
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.secondsToWait))
            guard let self, self.sent[n] != nil else { return }
            self.presses[button] = .waiting
            try? await Task.sleep(for: .seconds(Self.secondsToAnswer - Self.secondsToWait))
            guard self.sent.removeValue(forKey: n) != nil else { return }
            self.late[n] = button
            self.fail(button, L("No answer"))
        }
    }

    /// What the Pencil can ask for: something in its menu, or a drawing
    /// action by its name.
    enum Drawing: Equatable {
        case place(UInt32)
        case action(String)
    }

    /// Goes out once, like a press. Nothing shows while it waits: the menu is
    /// gone by then, and what it does is there to see.
    func draw(_ drawing: Drawing, tip: DeckTip?) {
        used += 1
        guard isConnected else { onPencilFailure?(L("Not sent")); return }
        number &+= 1
        let n = number
        drawn.insert(n)
        switch drawing {
        case .place(let id): say(.press(n: n, button: id, part: .middle, atUs: clock(), saw: nil, tip: tip))
        case .action(let what): say(.draw(n: n, what: what, atUs: clock(), tip: tip))
        }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.secondsToAnswer))
            guard let self, self.drawn.remove(n) != nil else { return }
            self.onPencilFailure?(L("No answer"))
        }
    }

    private func done(_ n: UInt32, _ failure: String?) {
        if drawn.remove(n) != nil {
            if let failure { onPencilFailure?(failure) }
            return
        }
        if let button = sent.removeValue(forKey: n) ?? late.removeValue(forKey: n) {
            // A newer press of it speaks for itself.
            guard !sent.values.contains(button) else { return }
            if let failure { return fail(button, failure) }
            presses[button] = nil
            confirmed[button, default: 0] += 1
        } else if let offer = changes.removeValue(forKey: n) {
            ahead.remove(n)
            if let failure {
                takeBack(failure)
            } else if let offer {
                added.insert(offer)
            }
        }
    }

    private func fail(_ button: UInt32, _ why: String) {
        presses[button] = .failed(why)
        clearing[button]?.cancel()
        clearing[button] = Task { [weak self, secondsToTell] in
            try? await Task.sleep(for: .seconds(secondsToTell))
            guard !Task.isCancelled else { return }
            self?.presses[button] = nil
        }
    }

    // MARK: - Changes

    /// Someone has a button in hand.
    func touch() { used += 1 }

    /// `showsAtOnce`: moving and removing show under the finger. The computer
    /// says what is so right after.
    func change(_ change: DeckSaid.Change, showsAtOnce: Bool = true) {
        used += 1
        guard isConnected else { return tell(L("Not sent")) }
        number &+= 1
        switch change {
        case .add(.offer(let id), _, _), .addAt(.offer(let id), _, _): changes[number] = .some(id)
        default: changes[number] = .some(nil)
        }
        say(.change(n: number, change))
        if showsAtOnce { show(change, number) }
        // What was added is taken away like any other button.
        undoTask?.cancel()
        switch change {
        case .add, .addAt, .addPage, .undo, .pencil: offersUndo = false
        case .grid, .pin, .move, .remove, .name, .picture, .removePage:
            offersUndo = true
            undoTask = Task { [weak self, secondsToUndo] in
                try? await Task.sleep(for: .seconds(secondsToUndo))
                if !Task.isCancelled { self?.offersUndo = false }
            }
        }
    }

    private func show(_ change: DeckSaid.Change, _ n: UInt32) {
        guard var pages = deck.pages else { return }
        var pencil = deck.pencil
        switch change {
        case .pencil(.move(let id, let at)):
            guard pencil?.movePlace(id, to: at) == true else { return }
        case .pencil(.remove(let id)): pencil?.removeAll { $0.id == id }
        case .remove(let id): for page in pages.indices { pages[page].buttons.removeAll { $0.id == id } }
        case .move(let id, let page, let at):
            // An ordinary cross-page move lets the host pick a free spot.
            guard pages.first(where: { $0.id == page })?.grid == nil else { return }
            pages = pages.moving(id, to: DeckPlace(page: page, at: at))
        case .pin(let id, let page, let slot, let swap):
            guard let target = pages.first(where: { $0.id == page }), target.grid != nil,
                  target.buttons.first(where: { $0.slot == slot && $0.id != id })?.id == swap else { return }
            pages = pages.moving(id, to: DeckPlace(page: page, at: slot))
        case .grid(let id, let grid):
            guard let at = pages.firstIndex(where: { $0.id == id }), pages[at].supportsGrid,
                  let updated = pages[at].resized(to: grid) else { return }
            pages[at] = updated
        default: return
        }
        // Before the pages: a computer that answers at once is done by then.
        guard changes[n] != nil else { return }
        (deck.pages, deck.pencil) = (pages, pencil)
        ahead.insert(n)
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.secondsToAnswer))
            guard let self, self.ahead.contains(n) else { return }
            self.changes[n] = nil
            self.takeBack(L("No answer"))
        }
    }

    /// It must not look saved when it isn't.
    private func takeBack(_ why: String) {
        ahead = []
        withAnimation(Motion.slide) { (deck.pages, deck.pencil) = told }
        // That would take back the change before it.
        undoTask?.cancel()
        offersUndo = false
        tell(why)
    }

    private func tell(_ failure: String) {
        changeFailure = failure
        failureTask?.cancel()
        failureTask = Task { [weak self, secondsToTell] in
            try? await Task.sleep(for: .seconds(secondsToTell))
            guard !Task.isCancelled else { return }
            self?.changeFailure = nil
        }
    }

    /// Asks the computer what can go on a button, or into the quick menu.
    func find(forPencil: Bool = false) {
        added = []
        guard isConnected else { return }
        number &+= 1
        if forPencil != found.forPencil { deck.groups = [] }
        found = (forPencil, number)
        isFinding = deck.groups.isEmpty
        say(.find(n: number, pencil: forPencil))
    }

    /// Asks once for each picture that isn't here.
    func fetch(_ ids: [String]) {
        let missing = Set(ids).subtracting(asked).sorted()
        guard isConnected, !missing.isEmpty else { return }
        asked.formUnion(missing)
        say(.want(missing))
    }

    #if DEBUG
    func previewPages(notReady: String?, connected: Bool, mac: Bool, answers: Bool, keys: String? = nil) {
        isMac = mac
        func button(_ id: UInt32, _ form: Deck.Form, _ name: String, _ symbol: String, _ picture: String? = nil) -> Deck.Button {
            .init(id: id, form: form, name: name, symbol: symbol, picture: picture)
        }
        for (name, symbol, color) in [("browser", "globe", UIColor.systemBlue), ("notes", "note.text", .systemYellow), ("paint", "paintbrush", .systemPink)] {
            let size = CGSize(width: 96, height: 96)
            pictures[name] = UIGraphicsImageRenderer(size: size).image { _ in
                color.setFill()
                UIBezierPath(roundedRect: CGRect(origin: .zero, size: size), cornerRadius: 24).fill()
                UIImage(systemName: symbol)?.withTintColor(.white).draw(in: CGRect(x: 22, y: 22, width: 52, height: 52))
            }
        }
        deck = Deck(computer: mac ? "Studio Mac" : "STUDIO-PC", pages: [
            .init(id: 1, buttons: [button(1, .level, "Volume", "volume"), button(2, .button, "Microphone", "microphone"),
                                   button(3, .player, "Music", "music"), button(4, .button, "Browser", "web", "browser"),
                                   button(5, .button, "Notes", "program", "notes"), button(6, .button, "Paint", "program", "paint")]),
            .init(id: 2, buttons: [button(7, .button, "Go live", "live"), button(8, .button, "Record", "record"),
                                   button(9, .button, "Old program", "program")]),
        ], now: [
            1: .init(says: "60%", level: 60), 2: .init(look: .muted, says: "Muted"),
            3: .init(look: .on, says: "Night coast", more: "The Harbour"),
            7: .init(look: .ask, says: "Tap again to start"), 8: .init(look: .hot, says: "Recording 1:02"), 9: .init(look: .gone, says: "Not on this computer"),
        ], notReady: notReady, canUndo: true, groups: [
            .init(id: "programs", name: "Programs", searching: false, offers: [
                .init(id: "a", name: "Browser", symbol: "web", picture: "browser", does: "Opens Browser"),
                .init(id: "b", name: "Notes", symbol: "program", picture: "notes", does: "Opens Notes")]),
            .init(id: "sound", name: "Sound", searching: false, offers: [
                .init(id: "c", form: .level, name: "Volume", symbol: "volume", does: "Louder, quieter, off and on")]),
            .init(id: "obs", name: "OBS", searching: false,
                  note: "Scenes, recording and going live. Connect it on your computer first.", offers: []),
        ])
        if keys == "one" || keys == "fixed" { deck.pages?.removeLast() }
        deck.pages = deck.pages?.map { page in
            var page = page
            page.supportsGrid = true
            return page
        }
        if keys == "fixed", let first = deck.pages?.first?.resized(to: .standard) {
            deck.pages = [first].moving(6, to: DeckPlace(page: first.id, at: 11))
        }
        if keys == "cover" {
            let size = CGSize(width: 240, height: 240)
            pictures["cover"] = UIGraphicsImageRenderer(size: size).image { context in
                UIColor.systemTeal.setFill()
                context.fill(CGRect(origin: .zero, size: size))
                UIColor.white.setFill()
                UIBezierPath(ovalIn: CGRect(x: 70, y: 70, width: 100, height: 100)).fill()
            }
            deck.now[3]?.picture = "cover"
        }
        if keys == "full" {
            deck.pages = deck.pages?.map { page in
                var page = page
                let there = page.buttons.filter { $0.form == .button }
                let free = Deck.columns * Deck.rows - page.buttons.reduce(0) { $0 + $1.form.width }
                page.buttons += (0..<free).map { n in
                    let same = there[n % there.count]
                    return button(page.id * 20 + UInt32(n), .button, same.name, same.symbol, same.picture)
                }
                return page
            }
        }
        isConnected = connected
        told = (deck.pages, nil)
        // It does whatever it is told.
        send = { [weak self] _ in
            guard let self, answers else { return }
            let n = self.number
            Task { @MainActor in
                self.told = (self.deck.pages, nil)
                self.done(n, nil)
            }
        }
        presses[4] = connected ? .failed(L("No answer")) : nil
        // Keep both press and edit failures visible to a test held up by the menu.
        secondsToTell = !answers || !connected ? 3600 : Self.secondsToTell
        // So does Undo: a test can be held up for a minute after a menu.
        secondsToUndo = 3600
    }
    #endif
}

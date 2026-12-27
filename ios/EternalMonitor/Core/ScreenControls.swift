import Foundation

/// What this device asks the PC to do with the screen, and what the PC says
/// is so. The PC alone knows what is true: a choice counts as on its way
/// until the PC shows it, and is dropped when the PC couldn't do it.
struct ScreenControls: Equatable {
    enum Kind: UInt8, CaseIterable {
        case mode = 1, side, turn, text, fit
        /// How this device's short tour is getting on. The PC only listens.
        case tour
        /// Where the PC's sound plays.
        case sound
        var bit: UInt8 { 1 << rawValue }
        /// The others are only told, or switch at once.
        fileprivate var canFail: Bool { self != .tour && self != .sound }
    }

    enum Mode: UInt8, CaseIterable { case secondScreen = 1, mirror, tablet }
    /// `between` is where the PC says it is, on no side: never a choice.
    enum Side: UInt8 { case left = 1, right, above, below, between }
    enum Turn: UInt8 { case sideways = 1, upright }
    enum TextSize: UInt8, CaseIterable { case moreRoom = 1, normal, bigger }
    enum Fit: UInt8 { case wholePicture = 1, fill }
    enum Tour: UInt8 { case on = 1, done, brokenOff }
    /// The first two say what this device does, and leave the PC its choice.
    /// The others are that choice.
    enum Sound: UInt8 { case notHere = 1, here, onlyHere, onBoth }

    private struct Choice: Equatable {
        var value: UInt8
        /// Its number in this session. Nil until a new session numbers it.
        var number: UInt32?
        /// The PC has read it, in this session or the one before.
        var wasRead = false
        var since: TimeInterval
    }

    /// A choice the PC couldn't make, or didn't in time.
    struct Failure: Equatable {
        let kind: Kind
        let value: UInt8
    }

    /// The PC of a session, as far as it says who it is.
    struct PC: Equatable {
        let name: String
        /// Empty when the PC doesn't send the pairing again.
        let pairing: Data
        var isMac = false

        func isAnother(than pc: PC) -> Bool {
            if !pairing.isEmpty, !pc.pairing.isEmpty { return pairing != pc.pairing }
            return name != pc.name
        }
    }

    /// Whom the choices were made for.
    private var pc: PC?
    var isMac: Bool { pc?.isMac == true }

    /// The last thing the PC said, in this session or the one before. Nil
    /// with a PC that doesn't have these messages.
    private(set) var state: ScreenState?
    private var stateSeq: UInt32?
    private var number: UInt32 = 0
    private var choices: [Kind: Choice] = [:]

    /// Since when the PC says that it is changing the mode.
    private var busySince: TimeInterval?
    /// Between two sessions: how long the PC has to come back in the new mode.
    private var backBy: TimeInterval?
    /// The PC changed its mode, and its picture isn't here yet.
    private var pictureIsDue = false

    /// How long the PC has for a change it doesn't say it is working on.
    static let secondsToChange = 25.0
    /// How long it may say so. Windows can need about 40 seconds for a
    /// second screen.
    static let secondsWhileBusy = 45.0

    /// The PC accepted a session. A change of mode can need a new one, so
    /// what this PC was asked before it still counts.
    mutating func sessionStarted(supported: Bool, with pc: PC) {
        if !supported || self.pc?.isAnother(than: pc) == true { end() }
        stateSeq = nil
        number = 0
        backBy = nil
        self.pc = pc
        for kind in choices.keys { choices[kind]?.number = nil }
    }

    /// The PC ended the session to change its mode.
    mutating func sessionEndedForTheMode(backBy: TimeInterval) {
        self.backBy = backBy
        pictureIsDue = true
    }

    /// The session shows what the PC sends.
    mutating func pictureCame() { pictureIsDue = false }

    /// Nothing more is asked: the session ended for another reason.
    mutating func end() { self = ScreenControls() }

    /// The PC said something in this session.
    var hasHeard: Bool { stateSeq != nil }

    mutating func choose(_ kind: Kind, _ value: UInt8, at now: TimeInterval) {
        guard state != nil else { return }
        // Its choice isn't lost to a word about this device that comes first.
        if kind == .sound, value == Sound.here.rawValue, let chosen = choices[.sound]?.value, chosen > value { return }
        // What is so already needs nothing, unless a choice on its way
        // would change it. The text size can be the nearest of the three only.
        if kind != .text, choices[kind] == nil, self[kind] == value, !isBusy(kind) { return }
        if choices[kind]?.value == value { return }
        number &+= 1
        choices[kind] = Choice(value: value, number: number, since: now)
    }

    /// Every choice the PC hasn't read, to send now. It goes again until the
    /// PC says it has, so a lost message costs a moment.
    mutating func ask() -> ScreenAsk? {
        guard let state, stateSeq != nil else { return nil }
        for kind in choices.keys.sorted(by: { $0.rawValue < $1.rawValue }) where choices[kind]?.number == nil {
            guard choices[kind]?.wasRead == false else { continue }
            number &+= 1
            choices[kind]?.number = number
        }
        let wishes = choices.compactMap { kind, choice -> Wish? in
            guard let number = choice.number, Self.newer(number, than: state.handled) else { return nil }
            return Wish(number: number, kind: kind.rawValue, value: choice.value)
        }
        guard !wishes.isEmpty else { return nil }
        return ScreenAsk(wishes: wishes.sorted { $0.number < $1.number })
    }

    /// The PC said how the screen is. Returns the choices it couldn't make.
    mutating func hear(_ heard: ScreenState, seq: UInt32, at now: TimeInterval) -> [Failure] {
        if let stateSeq, !Self.newer(seq, than: stateSeq) { return [] }
        stateSeq = seq
        state = heard
        return settle(at: now)
    }

    /// The choices that took too long. The rest wait on. A change the PC
    /// never finishes counts no more either.
    mutating func settle(at now: TimeInterval) -> [Failure] {
        if let backBy, now > backBy { end() }
        guard let state else { return [] }
        var failed: [Failure] = []
        for (kind, choice) in choices {
            let read = choice.wasRead || choice.number.map { stateSeq != nil && !Self.newer($0, than: state.handled) } == true
            choices[kind]?.wasRead = read
            if read, !isBusy(kind) {
                if kind.canFail, self[kind] != choice.value { failed.append(Failure(kind: kind, value: choice.value)) }
                choices[kind] = nil
            } else if now - choice.since > (isBusy(kind) ? Self.secondsWhileBusy : Self.secondsToChange) {
                if kind.canFail { failed.append(Failure(kind: kind, value: choice.value)) }
                choices[kind] = nil
            }
        }
        busySince = isBusy(.mode) ? busySince ?? now : nil
        if let busySince, now - busySince > Self.secondsWhileBusy, choices[.mode] == nil {
            self.state?.busy &= ~Kind.mode.bit
        }
        return failed.sorted { $0.kind.rawValue < $1.kind.rawValue }
    }

    /// The PC has these messages.
    var isSupported: Bool { state != nil }

    /// What the PC says is so. Nil when it doesn't know or it doesn't apply.
    subscript(kind: Kind) -> UInt8? {
        guard let state else { return nil }
        let value: UInt8
        switch kind {
        case .mode: value = state.mode
        case .side: value = state.side
        case .turn: value = state.turn
        case .text: value = state.text
        case .fit: value = state.fit
        case .sound: value = state.sound
        case .tour: return nil
        }
        return value == 0 ? nil : value
    }

    private func isBusy(_ kind: Kind) -> Bool { (state?.busy ?? 0) & kind.bit != 0 }

    /// The user chose this here, or the PC is still changing it.
    func isChanging(_ kind: Kind) -> Bool { choices[kind] != nil || isBusy(kind) }

    func can(_ kind: Kind) -> Bool { (state?.can ?? 0) & kind.bit != 0 }
    func offers(_ mode: Mode) -> Bool { (state?.modes ?? 0) & (1 << mode.rawValue) != 0 }

    /// What to show: the choice on its way, or what the PC says.
    var mode: Mode? { shown(.mode).flatMap(Mode.init) }
    var side: Side? { shown(.side).flatMap(Side.init) }
    var turn: Turn? { shown(.turn).flatMap(Turn.init) }
    var text: TextSize? { shown(.text).flatMap(TextSize.init) }
    var fit: Fit? { shown(.fit).flatMap(Fit.init) }

    /// The PC plays its sound too while this device does. Nil when it has no
    /// such choice, or none now.
    var soundOnBoth: Bool? {
        guard can(.sound) else { return nil }
        let chosen = choices[.sound].flatMap { Sound(rawValue: $0.value) }
        switch chosen == .onlyHere || chosen == .onBoth ? chosen : self[.sound].flatMap(Sound.init) {
        case .onlyHere: return false
        case .onBoth: return true
        default: return nil
        }
    }

    private func shown(_ kind: Kind) -> UInt8? { choices[kind]?.value ?? self[kind] }

    /// The mode the PC is changing to, chosen here or on the PC.
    var changingTo: Mode? { isChanging(.mode) ? mode : nil }
    /// The mode the PC is back in, while its picture is still to come.
    var startingIn: Mode? { pictureIsDue && backBy == nil ? mode : nil }
    /// The same as `changingTo`, chosen here.
    var asksFor: Mode? { choices[.mode].flatMap { Mode(rawValue: $0.value) } }

    /// Numbers wrap.
    private static func newer(_ a: UInt32, than b: UInt32) -> Bool { Int32(bitPattern: a &- b) > 0 }
}

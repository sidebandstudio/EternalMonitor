import Foundation

/// When to ask for a GitHub star: twice at most on this device, after some
/// days of use, and only when somebody has just ended a stream here. The app
/// on the computer has the same rules (`host/src/star.rs`) and asks sooner,
/// so nobody is asked on both sides on the same day.
///
/// Only rules, each with the day it is given. `StarQuestion` is the card.
struct StarAsk {
    /// A day counts once a stream on it lasted this long.
    static let longStream: TimeInterval = 5 * 60
    static let firstAfter = 6
    /// "Not now": asked once more after this many further days.
    static let againAfter = 10
    static let times = 2
    /// How long after the end of a stream, in seconds.
    static let wait: TimeInterval = 2

    /// Whether the card, whose upper edge is at `top`, leaves the page free
    /// that ends at `pageEnd`. Nil until both are measured.
    static func fits(top: CGFloat?, pageEnd: CGFloat?) -> Bool? {
        guard let top, let pageEnd else { return nil }
        return top >= pageEnd + 4
    }

    static let keptKey = "starAsk"
    /// Written by the card of earlier versions. Whoever answered that one is
    /// never asked. A tap on the star is still kept under the first.
    static let tappedKey = "starCardTapped"
    static let closedKey = "starCardClosed"

    /// Days are as `day(of:)` says them, 0 for none.
    struct Kept: Codable, Equatable {
        /// Days with a long stream, and the last of them.
        var days = 0, lastDay = 0
        /// How often the question was on screen, and on which day last.
        var asked = 0, askedOn = 0
        /// Not before `days` is this much.
        var notBefore = 0
        /// The day the feedback question was last seen or answered.
        var feedbackOn = 0
    }

    private(set) var kept: Kept
    private(set) var tapped: Bool
    private let closed: Bool
    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        kept = defaults.data(forKey: Self.keptKey).flatMap { try? JSONDecoder().decode(Kept.self, from: $0) } ?? Kept()
        tapped = defaults.bool(forKey: Self.tappedKey)
        closed = defaults.bool(forKey: Self.closedKey)
    }

    /// The day it is here, as 20261224.
    static func day(of date: Date, in zone: TimeZone = .current) -> Int {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = zone
        let parts = calendar.dateComponents([.year, .month, .day], from: date)
        return (parts.year ?? 0) * 10_000 + (parts.month ?? 0) * 100 + (parts.day ?? 0)
    }

    /// A stream ended after `duration` seconds, however it ended.
    mutating func streamed(for duration: TimeInterval, on day: Int) {
        guard duration >= Self.longStream, day != kept.lastDay else { return }
        kept.lastDay = day
        kept.days += 1
        save()
    }

    /// The feedback question is on screen, or was answered.
    mutating func feedbackSeen(on day: Int) {
        guard kept.feedbackOn != day else { return }
        kept.feedbackOn = day
        save()
    }

    /// Whether to ask when a stream ends on this day. The feedback question
    /// goes first.
    func due(on day: Int, feedbackDue: Bool) -> Bool {
        !tapped && !closed && !feedbackDue
            && kept.asked < Self.times
            && kept.days >= max(Self.firstAfter, kept.notBefore)
            && kept.lastDay == day && kept.askedOn != day && kept.feedbackOn != day
    }

    /// The question comes on screen.
    mutating func asked(on day: Int) {
        kept.asked += 1
        kept.askedOn = day
        save()
    }

    /// A question that went by itself is no answer.
    mutating func notNow() {
        kept.notBefore = kept.days + Self.againAfter
        save()
    }

    /// The star was tapped, in the question or anywhere else.
    mutating func tap() {
        tapped = true
        defaults.set(true, forKey: Self.tappedKey)
    }

    private func save() {
        if let data = try? JSONEncoder().encode(kept) { defaults.set(data, forKey: Self.keptKey) }
    }

    #if DEBUG
    /// As after six days of use, for UI tests and pictures.
    mutating func preview(on day: Int) { kept = Kept(days: Self.firstAfter, lastDay: day) }
    #endif
}

/// What keeps the question away, or takes it off the screen again.
struct StarAround: Equatable {
    /// Another screen than the one with the computers.
    var elsewhere = false
    /// Connecting, or something about the connection is to be read.
    var connection = false
    var firstStart = false
    /// An update is known.
    var update = false
    /// What's new, or the line after a small update.
    var news = false
    /// The feedback question, or that the computer's app is old.
    var notice = false
    /// A sheet or a question.
    var open = false

    var isCalm: Bool { self == Self() }
}

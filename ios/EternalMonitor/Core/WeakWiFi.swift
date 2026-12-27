import Foundation

/// Whether to say over the picture that the Wi-Fi is weak: when the pictures
/// have come more than half a second late for two seconds, and the PC's
/// answers come late too. A PC that is slow itself answers in time.
struct WeakWiFi {
    /// Pictures this late are worth a word, and answers this late are the
    /// network's doing.
    static let lateMs = 500.0
    static let answersLateMs = 200.0
    /// As long as this, and a short hold says nothing.
    static let staysLate = 2.0
    /// In time for as long as this, and the words go. They don't come and go
    /// with every picture.
    static let staysInTime = 2.0
    static let inTimeMs = 300.0

    private(set) var shows = false
    private var lateSince: Double?
    private var inTimeSince: Double?

    /// The last picture came `lateMs` after it was captured, and the last
    /// answer after `answerMs`. `now` is in seconds.
    mutating func hears(lateMs: Double, answerMs: Double, now: Double) {
        let late = lateMs > Self.lateMs && (shows || answerMs > Self.answersLateMs)
        lateSince = late ? lateSince ?? now : nil
        inTimeSince = lateMs < Self.inTimeMs ? inTimeSince ?? now : nil
        if let lateSince, now - lateSince >= Self.staysLate { shows = true }
        if let inTimeSince, now - inTimeSince >= Self.staysInTime { shows = false }
    }
}

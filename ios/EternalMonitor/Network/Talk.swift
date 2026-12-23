import Foundation

/// Messages that have to arrive whole and in order, inside a session. The
/// PC's side, and why, is in `proto/src/v2/talk.rs`: this is the same.
struct Talk: Equatable {
    struct Piece: Equatable {
        var number: UInt32
        /// The message ends here.
        var last: Bool
        var data: Data
    }

    /// Data bytes in one piece.
    static let pieceMax = Wire.maxDatagramSize - 16 - 9 - 21
    /// The largest message a side takes. More, and it stops listening.
    static let messageMax = 256 * 1024

    /// The other side's pieces received without a gap.
    var got: UInt32
    var piece: Piece?
}

/// This device's side of the talk in one session. Times are the uptime clock.
struct TalkEnd {
    private struct Waiting {
        let piece: Talk.Piece
        var due: TimeInterval
        var sent = 0
    }

    private static let window: UInt32 = 16
    /// The least time between two pieces, and when one without an answer
    /// goes again, twice as long each time.
    private static let pace = 0.002
    private static let again = 0.25, againMost = 2.0

    private var waiting: [Waiting] = []
    private var nextNumber: UInt32 = 0
    private var got: UInt32 = 0
    /// Pieces after a gap.
    private var early: [UInt32: Talk.Piece] = [:]
    private var message = Data()
    private var owes: TimeInterval?
    private var paced = -TimeInterval.infinity
    private var deaf = false

    /// The PC has everything that was said.
    var isQuiet: Bool { waiting.isEmpty }

    mutating func say(_ message: Data, at now: TimeInterval) {
        var rest = message[...]
        repeat {
            let data = Data(rest.prefix(Talk.pieceMax))
            rest = rest.dropFirst(Talk.pieceMax)
            waiting.append(Waiting(piece: .init(number: nextNumber, last: rest.isEmpty, data: data), due: now))
            nextNumber += 1
        } while !rest.isEmpty
    }

    /// Takes in what the PC sent and returns the messages it completes.
    mutating func hear(_ talk: Talk, at now: TimeInterval) -> [Data] {
        while let first = waiting.first, first.sent > 0, first.piece.number < talk.got { waiting.removeFirst() }
        guard let piece = talk.piece, !deaf else { return [] }
        owes = owes ?? now
        if piece.number >= got, piece.number - got < Self.window { early[piece.number] = piece }
        var messages: [Data] = []
        while let piece = early.removeValue(forKey: got) {
            got += 1
            guard message.count + piece.data.count <= Talk.messageMax else {
                (deaf, owes, early, message) = (true, nil, [:], Data())
                break
            }
            message.append(piece.data)
            if piece.last {
                messages.append(message)
                message = Data()
            }
        }
        return messages
    }

    /// When `next` has something to send.
    var due: TimeInterval? {
        let piece = waiting.prefix(Int(Self.window)).map { max($0.due, paced) }.min()
        return [owes, piece].compactMap { $0 }.min()
    }

    /// The next datagram's body, if one is due.
    mutating func next(at now: TimeInterval) -> Talk? {
        var piece: Talk.Piece?
        if now >= paced, let at = waiting.prefix(Int(Self.window)).firstIndex(where: { now >= $0.due }) {
            waiting[at].due = now + min(Self.againMost, Self.again * pow(2, Double(min(waiting[at].sent, 4))))
            waiting[at].sent += 1
            piece = waiting[at].piece
            paced = now + Self.pace
        } else if owes == nil {
            return nil
        }
        owes = nil
        return Talk(got: got, piece: piece)
    }
}

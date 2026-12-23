import Foundation

/// Cuts pictures into pieces for the PC, and keeps the last ones to send a
/// piece again. Every call comes from one queue.
struct CameraSender {
    /// What a record of the private connection carries at most, with room for
    /// the connection's own bytes. The same size as the PC's own pieces.
    static let pieceSize = 1100
    /// Half a second. An older picture is of no use to the PC.
    private static let kept = 15
    /// The most pieces a spare one stands in for.
    private static let group = 8

    let epoch: UInt32
    private(set) var picture: UInt32 = 0
    private var sent: [UInt32: [Data]] = [:]

    init(epoch: UInt32) { self.epoch = epoch }

    /// The next picture's pieces.
    mutating func pieces(of data: Data, isWhole: Bool, time: UInt64) -> [Data] {
        picture += 1
        let count = (data.count + Self.pieceSize - 1) / Self.pieceSize
        // No encoder makes one that large, and the PC takes no more.
        guard count > 0, count <= 3000 else { return [] }
        var header = CameraPiece(epoch: epoch, picture: picture, piece: 0, pieces: UInt16(count), isWhole: isWhole, time: time)
        let pieces = (0..<count).map { index in
            header.piece = UInt16(index)
            let start = data.startIndex + index * Self.pieceSize
            return header.body(data[start..<min(start + Self.pieceSize, data.endIndex)])
        }
        sent[picture] = pieces
        if picture > Self.kept { sent[picture - UInt32(Self.kept)] = nil }
        return pieces
    }

    /// A spare piece for every eight of a picture, so that the PC can make one
    /// that gets lost. `proto/src/camera/spare.rs` describes them.
    static func spares(of pieces: [Data]) -> [Data] {
        let groups = (pieces.count + group - 1) / group
        return (0..<groups).map { first in
            // Only a picture's last piece is shorter than the others, so a
            // group's first one is its longest. The spare one has its header.
            let payloads = stride(from: first, to: pieces.count, by: groups).map { pieces[$0].dropFirst(CameraPiece.headerSize) }
            var bytes = [UInt8](payloads[0])
            for payload in payloads.dropFirst() {
                for (index, byte) in payload.enumerated() { bytes[index] ^= byte }
            }
            let lengths = payloads.reduce(0) { $0 ^ UInt16($1.count) }
            return pieces[first].prefix(CameraPiece.headerSize) + [UInt8(lengths & 0xFF), UInt8(lengths >> 8)] + bytes
        }
    }

    /// The pieces the PC misses, as far as they are still here.
    func again(_ request: CameraMissing) -> [Data] {
        guard request.epoch == epoch, let pieces = sent[request.picture],
              request.pieces == 0 || pieces.count == request.pieces else { return [] }
        let missing = request.pieces == 0 ? Array(pieces.indices) : request.missing.map(Int.init)
        return missing.map { index in
            var body = pieces[index]
            body[body.startIndex] |= CameraPiece.again
            return body
        }
    }
}

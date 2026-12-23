import Foundation

/// The messages about the camera, as `proto/src/camera/wire.rs` describes
/// them. They exist only inside a private connection, as bodies of its records.
///
/// Nothing the PC can say starts the camera. It says that a program wants it,
/// and the person answers here, each time.
enum CameraMessage {
    static let piece: UInt8 = 0x60
    static let wanted: UInt8 = 0x61
    static let state: UInt8 = 0x62
    static let missing: UInt8 = 0x63
    static let report: UInt8 = 0x64
    static let spare: UInt8 = 0x65
}

/// From the PC: a program wants the camera, or with wish 0 none does.
struct CameraWanted: Equatable {
    /// Each time a program begins to want it has a number of its own.
    var wish: UInt32
    /// The lines of the picture the program takes.
    var height: UInt16
    /// What the program calls itself. Nil when the PC doesn't know.
    var program: String?
    /// Another program that wants to see this camera. Until it is answered
    /// here, no program does.
    var other: Other?

    struct Other: Equatable {
        /// Each question has a number of its own.
        var question: UInt32
        /// The person said no, and it is still there.
        var isRefused = false
        var program: String?
    }

    init(wish: UInt32, height: UInt16, program: String?, other: Other? = nil) {
        (self.wish, self.height, self.program, self.other) = (wish, height, program, other)
    }

    init?(_ body: Data) {
        var reader = CameraReader(body)
        guard let wish = reader.u32(), let height = reader.u16(), let program = reader.name(),
              let question = reader.u32(), let refused = reader.u8(), let other = reader.name() else { return nil }
        self.init(wish: wish, height: height, program: Computer.clean(program),
                  other: question == 0 ? nil : Other(question: question, isRefused: refused == 1, program: Computer.clean(other)))
    }
}

enum CameraSide: UInt8, CaseIterable {
    case front = 0, back = 1

    var other: CameraSide { self == .front ? .back : .front }
}

/// To the PC: what the camera does.
struct CameraState: Equatable {
    enum Doing: UInt8 {
        case off = 0, asking = 1, notNow = 2, on = 3, notAllowed = 4
        /// It was on and gave no picture.
        case noPicture = 5
        /// The person switched it off in Settings, so nobody is asked.
        case switchedOff = 6
    }

    var wish: UInt32
    var doing: Doing
    var side: CameraSide
    /// The pictures that belong to it, while it is on.
    var epoch: UInt32
    /// The last answer about another program.
    var other: Other?

    struct Other: Equatable {
        var question: UInt32
        var maySee: Bool
    }

    var body: Data {
        var body = Data()
        body.appendLE(wish)
        body.append(contentsOf: [doing.rawValue, side.rawValue])
        body.appendLE(epoch)
        body.appendLE(other?.question ?? 0)
        body.append(other?.maySee == true ? 1 : 0)
        return body
    }
}

/// From the PC: these pieces of a picture didn't arrive, or with 0 pieces
/// none did.
struct CameraMissing: Equatable {
    var epoch: UInt32
    var picture: UInt32
    var pieces: UInt16
    var missing: [UInt16]

    init(epoch: UInt32, picture: UInt32, pieces: UInt16, missing: [UInt16]) {
        (self.epoch, self.picture, self.pieces, self.missing) = (epoch, picture, pieces, missing)
    }

    init?(_ body: Data) {
        var reader = CameraReader(body)
        guard let epoch = reader.u32(), let picture = reader.u32(), let pieces = reader.u16() else { return nil }
        var missing: [UInt16] = []
        while let piece = reader.u16() {
            guard piece < pieces, missing.count < 64 else { return nil }
            missing.append(piece)
        }
        guard missing.isEmpty == (pieces == 0) else { return nil }
        self.init(epoch: epoch, picture: picture, pieces: pieces, missing: missing)
    }
}

/// From the PC, twice a second: what arrived.
struct CameraReport: Equatable {
    var epoch: UInt32
    var newest: UInt32
    /// Pieces that came at the first try, and those that didn't.
    var received: UInt32
    var missed: UInt32
    /// Nothing can be shown until a picture that stands alone comes.
    var needsWholePicture: Bool

    init(epoch: UInt32, newest: UInt32 = 0, received: UInt32, missed: UInt32, needsWholePicture: Bool = false) {
        (self.epoch, self.newest, self.received, self.missed) = (epoch, newest, received, missed)
        self.needsWholePicture = needsWholePicture
    }

    init?(_ body: Data) {
        var reader = CameraReader(body)
        guard let epoch = reader.u32(), let newest = reader.u32(), let received = reader.u32(),
              let missed = reader.u32(), let flags = reader.u8() else { return nil }
        self.init(epoch: epoch, newest: newest, received: received, missed: missed, needsWholePicture: flags & 1 != 0)
    }
}

/// To the PC: one piece of an encoded picture.
struct CameraPiece {
    static let headerSize = 21
    static let whole: UInt8 = 1
    static let again: UInt8 = 2

    var epoch: UInt32
    var picture: UInt32
    var piece: UInt16
    var pieces: UInt16
    var isWhole: Bool
    /// Microseconds, on this device's clock.
    var time: UInt64

    func body(_ payload: Data) -> Data {
        var body = Data(capacity: Self.headerSize + payload.count)
        body.append(isWhole ? Self.whole : 0)
        body.appendLE(epoch)
        body.appendLE(picture)
        body.appendLE(piece)
        body.appendLE(pieces)
        body.appendLE(time)
        body.append(payload)
        return body
    }
}

private extension Data {
    mutating func appendLE<T: FixedWidthInteger>(_ value: T) {
        Swift.withUnsafeBytes(of: value.littleEndian) { append(contentsOf: $0) }
    }
}

/// What is left of a body.
private struct CameraReader {
    private var rest: Data

    init(_ body: Data) { rest = body }

    private mutating func next<T: FixedWidthInteger>(_: T.Type) -> T? {
        bytes(MemoryLayout<T>.size)?.reversed().reduce(0) { $0 << 8 | T($1) }
    }

    mutating func bytes(_ count: Int) -> Data? {
        guard rest.count >= count else { return nil }
        defer { rest = rest.dropFirst(count) }
        return rest.prefix(count)
    }

    /// Its length, then so many bytes.
    mutating func name() -> String? {
        u8().flatMap { bytes(Int($0)) }.map { String(decoding: $0, as: UTF8.self) }
    }

    mutating func u8() -> UInt8? { rest.popFirst() }
    mutating func u16() -> UInt16? { next(UInt16.self) }
    mutating func u32() -> UInt32? { next(UInt32.self) }
}

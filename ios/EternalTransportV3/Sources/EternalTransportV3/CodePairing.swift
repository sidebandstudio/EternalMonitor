import CryptoKit
import Foundation

// The iPad's side of pairing with the six digits on the PC's screen, after
// `proto/src/v3/code.rs`. The two sides first agree on a secret from them
// (`CPace`); with it they pair exactly as with a QR code (`PairingClient`):
//
// 1. the iPad asks whether a PC with v3 is there. One without drops it;
// 2. the PC answers with its id and version, and a cookie for the address;
// 3. each sends its share of the exchange;
// 4. pairing message 1 follows, method "code". A PC that can't read it says
//    that the code was wrong.

/// Why no pairing comes of a code.
public enum CodeRefusal: UInt8, Sendable {
    /// It isn't the one the PC shows.
    case wrong = 1
    /// Too many wrong ones: none is taken for a while.
    case paused = 2
    /// The PC can't pair now.
    case closed = 3
    /// The PC doesn't show a code, so none is right or wrong.
    case notShown = 4
}

/// What the caller does next.
public enum CodeOutput {
    case send([UInt8])
    /// Pair with this.
    case agreed(Invitation)
    case refused(CodeRefusal)
    /// Without a code: a PC with v3 is there, with this id, and shows its
    /// code now.
    case found(Id16)
    /// No answer in time. `found`: a PC with v3 is there.
    case unanswered(found: Bool)
}

public struct CodeConfig: Sendable {
    public var retryInterval: Duration = .milliseconds(150)
    /// How long the iPad asks whether a PC with v3 is there.
    public var findWindow: Duration = .milliseconds(1750)
    /// The same without a code: nothing else goes on meanwhile.
    public var askWindow: Duration = .seconds(5)
    public var shareWindow: Duration = .seconds(5)
    /// Without a code: how long a PC that the iPad has a key for may still
    /// answer after another one did. Anyone can answer.
    public var betterWindow: Duration = .milliseconds(300)
    /// With a code: how long the PC's own answer may still come after a
    /// refusal. Anyone can refuse.
    public var refusalWindow: Duration = .seconds(1)

    public init() {}
}

/// One exchange, as a sans-IO state machine like `PairingClient`. It hears
/// the PC's refusal until the pairing after it got its answer.
public final class CodeExchange {
    private enum Step {
        case finding
        case sharing(CPace.Share, sid: [UInt8], hostId: Id16, hostVersion: String)
        case agreed
        case over
    }

    private let config: CodeConfig
    private let code: UInt32?
    private let version: String
    private let random: RandomSource
    private let nonce: [UInt8]
    private var step = Step.finding
    /// What it asks now, and since when.
    private var ask: [UInt8]
    private var started: Duration
    private var lastSent: Duration
    /// Something turned the question down, and since when. The PC itself may
    /// still answer.
    private var refusal: (why: CodeRefusal, at: Duration)?
    /// The first PC that answered, one without a key here, and since when.
    private var found: (hostId: Id16, at: Duration)?

    /// Send `message`, then feed it datagrams and `poll`. Without a code this
    /// only asks for the PC, which then shows its own.
    public init(now: Duration, code: UInt32?, version: String, config: CodeConfig = CodeConfig(), random: RandomSource = SystemRandom()) throws {
        guard V3.isVersion(version) else { throw V3Error.wire(.invalidField("version")) }
        var nonce = [UInt8](repeating: 0, count: 16)
        random.fill(&nonce)
        self.config = config
        self.code = code
        self.version = version
        self.random = random
        self.nonce = nonce
        ask = CodeWire.who(nonce: nonce)
        started = now
        lastSent = now
    }

    public var message: [UInt8] { ask }

    /// `slotId` is the iPad's place on the PC with that id (`KeyRing.slotId`),
    /// nil if the keys can't be read. `hasKey` says whether the iPad has a key
    /// for that PC.
    public func handleDatagram(now: Duration, datagram: [UInt8], hasKey: (Id16) -> Bool = { _ in false }, slotId: (Id16) -> Id16?) -> [CodeOutput] {
        guard let answer = try? CodeWire.Answer.parse(datagram, nonce: nonce) else { return [] }
        switch (answer, step) {
        case (_, .over):
            return []
        case (.refused(let why), _):
            refusal = (why, refusal?.at ?? now)
            return []
        case (.here(let hostId, _, _), .finding) where code == nil:
            guard hasKey(hostId) else {
                found = found ?? (hostId, now)
                return []
            }
            step = .over
            return [.found(hostId)]
        case (.here(let hostId, let cookie, let hostVersion), .finding):
            var secret = [UInt8](repeating: 0, count: 32)
            random.fill(&secret)
            defer { wipe(&secret) }
            // Both sides put in something the other can't choose or foresee.
            let sid = nonce + cookie
            guard let slotId = slotId(hostId), let share = try? CPace.Share(generator: generator(slotId, hostId, sid), secret: secret) else {
                step = .over
                return [.unanswered(found: true)]
            }
            refusal = nil
            step = .sharing(share, sid: sid, hostId: hostId, hostVersion: hostVersion)
            ask = CodeWire.share(nonce: nonce, cookie: cookie, slotId: slotId, version: version, point: share.point)
            started = now
            lastSent = now
            return [.send(ask)]
        case (.share(let nonceR, let point), .sharing(let share, let sid, let hostId, let hostVersion)):
            let ada = V3.lvCat([Array(version.utf8), Array("code".utf8), [V3.protocolVersion]])
            let adb = V3.lvCat([Array(hostVersion.utf8), nonceR.bytes])
            let said = CPace.transcript(ya: share.point, ada: ada, yb: point, adb: adb)
            guard let isk = share.isk(theirs: point, sid: sid, transcript: said) else { return [] }
            refusal = nil
            step = .agreed
            let secret = HKDF<SHA256>.deriveKey(inputKeyMaterial: isk.symmetricKey, salt: Array("EM v3 cpace psk".utf8),
                                                info: Array("pair".utf8), outputByteCount: 32)
            return [.agreed(Invitation(method: .code, hostId: hostId, nonceR: nonceR, secret: SecretBytes(copying: secret),
                                       hostVersion: hostVersion))]
        case (.here, _), (.share, _):
            return []
        }
    }

    /// Runs the retries. Call it every 10-50 ms.
    public func poll(now: Duration) -> [CodeOutput] {
        if case .over = step { return [] }
        if code != nil, let refusal, elapsed(now, since: refusal.at) >= config.refusalWindow {
            step = .over
            return [.refused(refusal.why)]
        }
        if let found, case .finding = step, elapsed(now, since: found.at) >= config.betterWindow {
            step = .over
            return [.found(found.hostId)]
        }
        let window: Duration, isThere: Bool
        switch step {
        case .finding: (window, isThere) = (code == nil ? config.askWindow : config.findWindow, false)
        case .sharing: (window, isThere) = (config.shareWindow, true)
        case .agreed, .over: return []
        }
        if elapsed(now, since: started) >= window, found == nil {
            step = .over
            return [refusal.map { .refused($0.why) } ?? .unanswered(found: isThere)]
        }
        guard elapsed(now, since: lastSent) >= config.retryInterval else { return [] }
        lastSent = now
        return [.send(ask)]
    }

    private func generator(_ slotId: Id16, _ hostId: Id16, _ sid: [UInt8]) -> [UInt8] {
        let digits = String(code ?? 0)
        let prs = Array((String(repeating: "0", count: max(0, 6 - digits.count)) + digits).utf8)
        let ci = V3.lvCat([Array("ipad:".utf8) + slotId.bytes, Array("host:".utf8) + hostId.bytes])
        return CPace.generator(prs: prs, ci: ci, sid: sid)
    }
}

/// The two datagrams of the exchange.
enum CodeWire {
    static let askType: UInt8 = 0x43
    static let answerType: UInt8 = 0x44
    /// The body of `who`: as long as the longest answer to it.
    private static let whoSize = 1 + 16 + 16 + 16 + 1 + 32

    static func who(nonce: [UInt8]) -> [UInt8] {
        plain(askType, [1] + nonce + [UInt8](repeating: 0, count: whoSize - 17))
    }

    static func share(nonce: [UInt8], cookie: [UInt8], slotId: Id16, version: String, point: [UInt8]) -> [UInt8] {
        var body: [UInt8] = [2]
        for part in [nonce, cookie, slotId.bytes, [UInt8(version.utf8.count)], Array(version.utf8), point] {
            body += part
        }
        return plain(askType, body)
    }

    private static func plain(_ type: UInt8, _ body: [UInt8]) -> [UInt8] {
        var out: [UInt8] = []
        appendLE(&out, V2.magic)
        out += [V2.version, type, 0, 0]
        appendLE(&out, UInt16(body.count))
        return out + [UInt8](repeating: 0, count: 8) + body
    }

    enum Answer: Equatable {
        case here(hostId: Id16, cookie: [UInt8], hostVersion: String)
        case share(nonceR: Id16, point: [UInt8])
        case refused(CodeRefusal)

        /// Nil for the answer to another exchange.
        static func parse(_ datagram: [UInt8], nonce: [UInt8]) throws -> Answer? {
            var r = ByteReader(try Wire.controlBody(datagram, packetType: answerType))
            guard datagram[8..<16].allSatisfy({ $0 == 0 }) else { throw WireError.invalidField("header") }
            let kind = try r.u8()
            guard try r.take(16) == nonce else { return nil }
            let answer: Answer
            switch kind {
            case 1:
                let hostId = try r.id16()
                let cookie = try r.take(16)
                let version = String(decoding: try r.take(Int(try r.u8())), as: UTF8.self)
                guard V3.isVersion(version) else { throw WireError.invalidField("version") }
                answer = .here(hostId: hostId, cookie: cookie, hostVersion: version)
            case 2:
                answer = .share(nonceR: try r.id16(), point: try r.take(32))
            case 3:
                guard let why = CodeRefusal(rawValue: try r.u8()) else { throw WireError.invalidField("code_refusal") }
                answer = .refused(why)
            default:
                throw WireError.invalidField("code_answer")
            }
            guard r.remaining == 0 else { throw WireError.lengthMismatch }
            return answer
        }
    }
}

import CryptoKit
import Foundation

// The iPad's side of QR pairing, after `proto/src/v3/pairing.rs`: how it gets
// its first key for a host, or a new one.
//
// The QR code holds a one-time secret. Both sides derive a PSK from it and
// from the context `ctx`, which is also the Noise prologue, and run the same
// NNpsk0 handshake as a reconnect:
//
// 1. message 1: the slot, a nonce and the app's version in the clear, then
//    the device's name and the rights it asks for;
// 2. message 2: a new `dev_id` and key;
// 3. the iPad stores the key, and only then confirms it with a sealed
//    `HMAC(K_new, "confirm" || h)`. If it holds the slot's active key, it
//    proves that too, and the host replaces that record;
// 4. the host stores its record and answers with the slot status.
//
// A host's offer, over its cable or to an iPad it paired with before v3, is
// another way to such a secret, and so is the code on its screen, once typed
// (`CodeExchange`). The rest is the same.

/// Where a pairing's secret comes from.
public enum PairMethod: Sendable {
    case qr, offer, code

    var tag: UInt16 {
        switch self {
        case .qr: return V3.extPairQR
        case .offer: return V3.extPairOffer
        case .code: return V3.extPairCode
        }
    }

    /// Its item in the context.
    var name: [UInt8] {
        switch self {
        case .qr: return Array("qr".utf8)
        case .offer: return Array("offer".utf8)
        case .code: return Array("code".utf8)
        }
    }
}

/// What a pairing starts from.
public struct Invitation: CustomStringConvertible {
    public let method: PairMethod
    public let hostId: Id16
    public let nonceR: Id16
    /// 32 bytes, for one pairing.
    public let secret: SecretBytes
    /// Part of the context, which the iPad needs before its first message.
    public let hostVersion: String
    /// Pairing with it shows that the host is the one the person means: they
    /// saw the code there, or it has the pairing from before v3. An offer
    /// without that is anyone's.
    public private(set) var vouchesForHost = true

    init(method: PairMethod, hostId: Id16, nonceR: Id16, secret: SecretBytes, hostVersion: String) {
        self.method = method
        self.hostId = hostId
        self.nonceR = nonceR
        self.secret = secret
        self.hostVersion = hostVersion
    }

    /// What a QR code holds for v3, beside the address and the v2 token
    /// `PairingCode` reads. Reads `eternaldisplay://<address>?[t=..&]v=3&h=..&n=..&s=..&hv=..`,
    /// with lowercase hex. Nil if it isn't a v3 code. Fields after those are
    /// for later versions, and ignored.
    public init?(qr text: String) {
        guard let mark = text.firstIndex(of: "?") else { return nil }
        var fields = text[text.index(after: mark)...].split(separator: "&", omittingEmptySubsequences: false)[...]
        if fields.first?.hasPrefix("t=") == true {
            fields.removeFirst()
        }
        func field(_ name: String) -> Substring? {
            guard let field = fields.popFirst(), field.hasPrefix(name + "=") else { return nil }
            return field.dropFirst(name.count + 1)
        }
        guard field("v") == "\(V3.protocolVersion)",
              let hostId = field("h").flatMap(Self.unhex).flatMap({ Id16($0) }),
              let nonceR = field("n").flatMap(Self.unhex).flatMap({ Id16($0) }),
              var secret = field("s").flatMap(Self.unhex), secret.count == 32
        else { return nil }
        defer { wipe(&secret) }
        guard let version = field("hv").map(String.init), V3.isVersion(version) else { return nil }
        method = .qr
        self.hostId = hostId
        self.nonceR = nonceR
        self.secret = SecretBytes(copying: secret)
        hostVersion = version
    }

    /// From a host's offer. `token` is the v2 token this iPad has for the
    /// host, if the offer takes one. Nil if the offer isn't valid.
    public init?(offerFrom hostId: Id16, nonceR: Id16, secret: [UInt8], hostVersion: String, token: [UInt8]?) {
        guard secret.count == 32, V3.isVersion(hostVersion) else { return nil }
        method = .offer
        self.hostId = hostId
        self.nonceR = nonceR
        self.secret = token.map {
            SecretBytes(copying: HKDF<SHA256>.deriveKey(inputKeyMaterial: SymmetricKey(data: $0), salt: Array("EM v3 offer".utf8),
                                                        info: secret, outputByteCount: 32))
        } ?? SecretBytes(copying: secret)
        self.hostVersion = hostVersion
        vouchesForHost = token != nil
    }

    public var description: String { "Invitation(hostId: \(hostId), hostVersion: \(hostVersion))" }

    private static func unhex(_ text: Substring) -> [UInt8]? {
        func digit(_ c: UInt8) -> UInt8? {
            switch c {
            case UInt8(ascii: "0")...UInt8(ascii: "9"): return c - UInt8(ascii: "0")
            case UInt8(ascii: "a")...UInt8(ascii: "f"): return c - UInt8(ascii: "a") + 10
            default: return nil
            }
        }
        let digits = Array(text.utf8)
        guard digits.count % 2 == 0 else { return nil }
        var out: [UInt8] = []
        out.reserveCapacity(digits.count / 2)
        for at in stride(from: 0, to: digits.count, by: 2) {
            guard let high = digit(digits[at]), let low = digit(digits[at + 1]) else { return nil }
            out.append(high << 4 | low)
        }
        return out
    }
}

public struct PairingConfig: Sendable {
    public var msg1RetryInterval: Duration = .milliseconds(250)
    /// How long message 1 is sent.
    public var msg1Window: Duration = .seconds(10)
    public var confirmRetryInterval: Duration = .milliseconds(100)
    /// How long the confirm is sent. The host answers once it has stored its
    /// record.
    public var confirmWindow: Duration = .seconds(10)

    public init() {}
}

/// What the caller does next.
public enum PairingOutput {
    case send([UInt8])
    /// Store this key, then call `stored` or `couldNotStore`.
    case store(ClientKey, hostName: String, rights: DeviceRights)
    /// The host has it. Connect with the key.
    case paired(SlotStatus)
    /// The host stored nothing, for this reason. Delete the key.
    case refused(UInt8)
    /// No answer in time. With `stored`, the host may hold the key all the
    /// same: keep it, and connect with it to find out.
    case unanswered(stored: Bool)
}

/// One pairing, as a sans-IO state machine like `Client`.
public final class PairingClient {
    /// `PairRefused` reason: the host holds as many devices as it can.
    public static let refusedTooMany: UInt8 = 1
    /// The same: another key is in use in this iPad's place (`KeyRing.slotId`).
    public static let refusedPlaceTaken: UInt8 = 2

    private struct Session {
        let sealer: Sealer
        let opener: Opener
        let handshakeHash: [UInt8]
        let key: ClientKey
    }

    private enum Step {
        case sending(NoiseInitiator)
        case storing(Session)
        case confirming(Session, replace: ClientKey?)
        case over
    }

    private let config: PairingConfig
    private let method: PairMethod
    private var step: Step
    /// When this step began, and when it last sent.
    private var started: Duration
    private var lastSent: Duration
    /// Message 1 without a cookie.
    private let msg1: [UInt8]
    private let cookieKey: SymmetricKey
    /// The host's newest cookie, once one came.
    private var cookie: [UInt8]?

    /// Starts pairing: send `message1`, then feed it datagrams and `poll`. `slotId` is the iPad's place on this host
    /// (`KeyRing.slotId`).
    public convenience init(now: Duration, invitation: Invitation, slotId: Id16, version: String, deviceName: String, rights: DeviceRights,
                            listenPort: UInt16, config: PairingConfig = PairingConfig(), random: RandomSource = SystemRandom()) throws {
        try self.init(now: now, invitation: invitation, slotId: slotId, version: version, deviceName: deviceName, rights: rights,
                      listenPort: listenPort, config: config, random: random, ephemeral: Curve25519.KeyAgreement.PrivateKey())
    }

    /// With a fixed ephemeral, for golden transcripts only.
    init(now: Duration, invitation: Invitation, slotId: Id16, version: String, deviceName: String, rights: DeviceRights, listenPort: UInt16,
         config: PairingConfig = PairingConfig(), random: RandomSource, ephemeral: Curve25519.KeyAgreement.PrivateKey) throws {
        guard V3.isVersion(version) else { throw V3Error.wire(.invalidField("version")) }
        var nonceI = [UInt8](repeating: 0, count: 16)
        random.fill(&nonceI)
        var clientNonce = [UInt8](repeating: 0, count: 4)
        random.fill(&clientNonce)
        let ctx = Self.context(version: version, invitation: invitation, slotId: slotId, nonceI: nonceI)
        let psk = Self.psk(secret: invitation.secret, context: ctx)
        var hello: [UInt8] = []
        appendName(&hello, deviceName)
        hello.append(rights.rawValue)
        let noise = try NoiseInitiator(psk: psk, prologue: ctx, payload: hello, ephemeral: ephemeral)
        method = invitation.method
        msg1 = Wire.encodePairMsg1(method, clientNonce: le32(clientNonce, 0), listenPort: listenPort, slotId: slotId,
                                   nonceI: nonceI, version: version, noise: noise.message1)
        cookieKey = Cookie.pairingKey(psk: psk)
        self.config = config
        step = .sending(noise)
        started = now
        lastSent = now
    }

    /// Message 1 as it's sent now: every retry is these bytes, with the
    /// host's cookie once one came.
    public var message1: [UInt8] {
        cookie.map { Cookie.attach($0, to: msg1) } ?? msg1
    }

    public func handleDatagram(now: Duration, datagram: [UInt8]) -> [PairingOutput] {
        switch step {
        case .sending(let noise):
            if Cookie.isReply(datagram) {
                return handleCookie(now: now, datagram)
            }
            guard let sealed = try? Wire.parsePairMsg2(method, datagram), var (payload, keys) = try? noise.read(sealed) else { return [] }
            defer { wipe(&payload) }
            // Only the host could write it: whatever it says, this handshake
            // is over.
            guard let accept = try? PairAccept.parse(payload) else {
                step = .over
                return [.unanswered(stored: false)]
            }
            let hash = keys.handshakeHash
            let (sealer, opener) = keys.initiator(sessionId: accept.sessionId)
            step = .storing(Session(sealer: sealer, opener: opener, handshakeHash: hash, key: accept.key))
            return [.store(accept.key, hostName: accept.hostName, rights: accept.rights)]
        case .confirming(let session, _):
            guard let opened = try? session.opener.open(datagram),
                  let message = try? PairMessage.parse(innerType: opened.innerType, body: opened.body)
            else { return [] }
            switch message {
            case .done(let status):
                step = .over
                return [.paired(status)]
            case .refused(let reason):
                step = .over
                return [.refused(reason)]
            case .confirm, .abort:
                return []
            }
        case .storing, .over:
            return []
        }
    }

    /// A cookie for message 1: its retries carry the newest one. Only the
    /// first is worth sending at once, so replies that come again never make
    /// the iPad send more than its own retries do.
    private func handleCookie(now: Duration, _ datagram: [UInt8]) -> [PairingOutput] {
        guard let reply = try? Cookie.Reply.parse(datagram), reply.tag == method.tag,
              let value = Cookie.open(reply, key: cookieKey, msg1: msg1)
        else { return [] }
        let first = cookie == nil
        cookie = value
        guard first else { return [] }
        lastSent = now
        return [.send(message1)]
    }

    /// The key is stored: confirm it. `replace` is the slot's active key, if
    /// the iPad holds one (`KeyRing.believedActive`).
    public func stored(now: Duration, replace: ClientKey?) -> [PairingOutput] {
        guard case .storing(let session) = step else { return [] }
        step = .confirming(session, replace: replace)
        started = now
        lastSent = now
        return Self.sealConfirm(session, replace: replace)
    }

    /// The key couldn't be stored: the host forgets it.
    public func couldNotStore() -> [PairingOutput] {
        guard case .storing(let session) = step else { return [] }
        step = .over
        return Self.seal(.abort, session)
    }

    /// Runs the retries. Call it every 10-50 ms.
    public func poll(now: Duration) -> [PairingOutput] {
        switch step {
        case .sending:
            if elapsed(now, since: started) >= config.msg1Window {
                step = .over
                return [.unanswered(stored: false)]
            }
            guard elapsed(now, since: lastSent) >= config.msg1RetryInterval else { return [] }
            lastSent = now
            return [.send(message1)]
        case .confirming(let session, let replace):
            if elapsed(now, since: started) >= config.confirmWindow {
                step = .over
                return [.unanswered(stored: true)]
            }
            guard elapsed(now, since: lastSent) >= config.confirmRetryInterval else { return [] }
            lastSent = now
            return Self.sealConfirm(session, replace: replace)
        case .storing, .over:
            return []
        }
    }

    private static func sealConfirm(_ session: Session, replace: ClientKey?) -> [PairingOutput] {
        let hash = session.handshakeHash
        return seal(.confirm(mac: mac(session.key.kDev, "confirm", hash),
                             replace: replace.map { ($0.devId, mac($0.kDev, "replace", hash)) }), session)
    }

    private static func seal(_ message: PairMessage, _ session: Session) -> [PairingOutput] {
        (try? session.sealer.seal(innerType: message.innerType, body: message.encodeBody())).map { [.send($0)] } ?? []
    }

    /// `HMAC-SHA-256(key, label || h)`.
    private static func mac(_ key: SecretBytes, _ label: String, _ handshakeHash: [UInt8]) -> [UInt8] {
        Array(HMAC<SHA256>.authenticationCode(for: Array(label.utf8) + handshakeHash, using: key.symmetricKey))
    }

    /// The binding context: the Noise prologue, and the PSK's info.
    static func context(version: String, invitation: Invitation, slotId: Id16, nonceI: [UInt8]) -> [UInt8] {
        V3.lvCat([
            Array("EternalMonitor pairing v1".utf8), [V3.protocolVersion],
            Array(version.utf8), Array(invitation.hostVersion.utf8), invitation.method.name,
            Array("ipad:".utf8) + slotId.bytes, Array("host:".utf8) + invitation.hostId.bytes,
            nonceI, invitation.nonceR.bytes,
        ])
    }

    static func psk(secret: SecretBytes, context: [UInt8]) -> SecretBytes {
        let key = HKDF<SHA256>.deriveKey(inputKeyMaterial: secret.symmetricKey, salt: Array("EM v3 qr psk".utf8),
                                         info: Array(SHA256.hash(data: context)), outputByteCount: 32)
        return SecretBytes(copying: key)
    }
}

/// The payload of pairing message 2: the new key.
struct PairAccept {
    let sessionId: UInt32
    let key: ClientKey
    let hostName: String
    let rights: DeviceRights

    static func parse(_ bytes: [UInt8]) throws -> PairAccept {
        var r = ByteReader(bytes)
        let sessionId = try r.u32()
        guard sessionId != 0 else { throw WireError.invalidField("session_id") }
        let devId = try r.id16()
        var kNew = try r.take(32)
        defer { wipe(&kNew) }
        let key = ClientKey(devId: devId, kDev: SecretBytes(copying: kNew))!
        return PairAccept(sessionId: sessionId, key: key, hostName: try r.name(), rights: DeviceRights(rawValue: try r.u8()))
    }
}

/// The sealed messages of a pairing.
enum PairMessage {
    case confirm(mac: [UInt8], replace: (devId: Id16, mac: [UInt8])?)
    case done(SlotStatus)
    case refused(UInt8)
    case abort

    static let innerConfirm: UInt8 = 0x54
    static let innerDone: UInt8 = 0x55
    static let innerRefused: UInt8 = 0x56
    static let innerAbort: UInt8 = 0x57

    var innerType: UInt8 {
        switch self {
        case .confirm: return Self.innerConfirm
        case .done: return Self.innerDone
        case .refused: return Self.innerRefused
        case .abort: return Self.innerAbort
        }
    }

    func encodeBody() -> [UInt8] {
        switch self {
        case .confirm(let mac, nil): return mac + [0]
        case .confirm(let mac, let replace?): return mac + [1] + replace.devId.bytes + replace.mac
        case .done(let status):
            var out: [UInt8] = []
            status.encode(into: &out)
            return out
        case .refused(let reason): return [reason]
        case .abort: return []
        }
    }

    /// Nil for any other inner type.
    static func parse(innerType: UInt8, body: [UInt8]) throws -> PairMessage? {
        var r = ByteReader(body)
        switch innerType {
        case innerConfirm:
            let mac = try r.take(32)
            switch try r.u8() {
            case 0: return .confirm(mac: mac, replace: nil)
            case 1: return .confirm(mac: mac, replace: (try r.id16(), try r.take(32)))
            default: throw WireError.invalidField("replace_flag")
            }
        case innerDone: return .done(try SlotStatus.read(&r))
        case innerRefused: return .refused(try r.u8())
        case innerAbort: return .abort
        default: return nil
        }
    }
}

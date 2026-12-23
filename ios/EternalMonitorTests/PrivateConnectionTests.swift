import CryptoKit
import XCTest
@testable import EternalMonitor
@testable import EternalTransportV3

private typealias Sealed = EternalTransportV3.Wire
private typealias App = EternalMonitor.Wire

/// The sealed connection between the app's control channel and the link,
/// with a PC that answers in memory.
final class PrivateConnectionTests: XCTestCase {
    private let queue = DispatchQueue(label: "private-connection-test")
    private let keys = InMemoryKeyStore()
    private let host = id16(0xB0)
    private var toPC: [[UInt8]] = []
    private var toApp: [Data] = []
    private var pairedWith: String?
    private var connection: PrivateConnection!

    private func open(scan: Invitation? = nil) {
        open(to: host, scan: scan)
    }

    private func open(to hostId: Id16?, scan: Invitation? = nil, isUSB: Bool = false, knowsV3: Bool = false,
                      decision: PrivateConnection.Decision = .none) {
        connection?.stop()
        connection = PrivateConnection(hostId: hostId, scan: scan, isUSB: isUSB, knowsV3: knowsV3, decision: decision, keys: keys, queue: queue,
                                       send: { [unowned self] in toPC.append([UInt8]($0)) },
                                       deliver: { [unowned self] in toApp.append($0) })
        connection.onPaired = { [unowned self] in pairedWith = $0 }
    }

    override func tearDown() {
        connection?.stop()
        queue.sync {}
        connection = nil
    }

    /// This iPad has these keys, and the PC said that it takes them: the
    /// first is in use, the others are newer.
    private func hold(_ held: ClientKey...) throws {
        var ring = KeyRing.fresh(hostId: host)
        for key in held { XCTAssertEqual(ring.add(key), .added) }
        ring.apply(SlotStatus(held: held.enumerated().map { ($1.devId, $0 == 0 ? .active : .pending) }))
        try keys.save(ring)
    }

    private func hears() -> PrivateConnection.Stop? { queue.sync { connection.stopReason } }

    /// Waits until the connection leaves the rest to the person.
    private func stops() throws -> PrivateConnection.Stop {
        let end = Date() + 20
        while hears() == nil, Date() < end { Thread.sleep(forTimeInterval: 0.01) }
        return try XCTUnwrap(hears(), "nothing in time")
    }

    private func hello(nonce: UInt32 = 7, code: UInt32 = 0, token: Data = Data(count: 16), protoMax: UInt8 = 2) -> Data {
        App.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(Hello2(
            protoMax: protoMax, clientNonce: nonce, listenPort: 50_000, decoderCaps: 1, featureCaps: 4, screenPxW: 2420, screenPxH: 1668,
            screenPtW: 1210, screenPtH: 834, refreshHz: 120, deviceName: "Test iPad", deviceId: 9,
            authToken: token, pairingCode: code)))
    }

    /// Takes what went out since the last time.
    private func sent() -> [[UInt8]] {
        queue.sync {
            defer { toPC = [] }
            return toPC
        }
    }

    private func heard() throws -> [ControlMessage] {
        try queue.sync {
            defer { toApp = [] }
            return try toApp.map { try XCTUnwrap(App.parseControl($0)).message }
        }
    }

    private func accept(_ id: UInt32) -> Accept {
        var accept = Accept()
        accept.sessionId = id
        accept.heartbeatIntervalMs = 1000
        accept.reportIntervalMs = 500
        accept.livenessTimeoutMs = 3000
        accept.streamConfig.width = 2420
        accept.streamConfig.fps = 60
        accept.hostCaps = 3
        accept.hostName = "PC"
        return accept
    }

    /// The PC takes `msg1`, or the one that went out last, as session `id`.
    private func take(_ key: ClientKey, id: UInt32, msg1: [UInt8]? = nil) throws
        -> (hello: HelloPayload, sealer: Sealer, opener: Opener) {
        let msg1 = try XCTUnwrap(msg1 ?? sent().last)
        let pc = try TestResponder(msg1: msg1, kDev: key.kDev, hostId: host)
        let (msg2, session) = pc.writeMsg2(.accept(accept(id)))
        let (sealer, opener) = try XCTUnwrap(session).responder(sessionId: id)
        queue.sync { connection.receive(Data(msg2)) }
        let confirm = try opener.open(XCTUnwrap(sent().last))
        XCTAssertEqual(try SessionMessage.parse(innerType: confirm.innerType, body: confirm.body), .confirm)
        return (pc.payload, sealer, opener)
    }

    private func give(_ message: SessionMessage, _ sealer: Sealer) throws {
        let record = try sealer.seal(innerType: message.innerType, body: message.encodeBody())
        queue.sync { connection.receive(Data(record)) }
    }

    private func give(_ message: ControlMessage, _ sealer: Sealer) throws {
        let clear = [UInt8](App.encodeControl(sessionId: 1, msgSeq: 1, message: message))
        let record = try sealer.seal(innerType: clear[3], body: Array(clear[ControlHeader.size...]))
        queue.sync { connection.receive(Data(record)) }
    }

    func testTheAppHearsAnAcceptedHello() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open()
        queue.sync { connection.sendFromApp(hello()) }
        let msg1 = try XCTUnwrap(sent().first)
        XCTAssertNotEqual(Data(msg1), hello(), "the app's own hello never leaves")
        let pc = try take(key, id: 41, msg1: msg1)
        XCTAssertEqual(pc.hello.deviceName, "Test iPad")
        XCTAssertEqual(pc.hello.listenPort, 50_000)
        XCTAssertEqual(pc.hello.screenPxW, 2420)
        XCTAssertEqual(pc.hello.featureCaps, 4)
        XCTAssertEqual(try heard(), [], "nothing until the PC confirms")
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), pc.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .ok)
        XCTAssertEqual(ack.clientNonce, 7)
        XCTAssertEqual(ack.sessionId, 41)
        XCTAssertEqual(ack.hostName, "PC")
        XCTAssertEqual(ack.hostCaps, 3)
        XCTAssertEqual(ack.livenessTimeoutMs, 3000)
        XCTAssertEqual(ack.streamConfig.width, 2420)
        XCTAssertEqual(ack.authToken, Data(count: 16))
        XCTAssertTrue(queue.sync { connection.hasSession })
        let stored = try XCTUnwrap(keys.load(hostId: host))
        XCTAssertEqual(stored.believedActive?.devId, key.devId)
        XCTAssertGreaterThan(stored.lastTimestamp, 0)

        // Out: sealed, whole. In: the datagram as it was.
        let ping = ControlMessage.ping(WirePing(t1Us: 5))
        queue.sync { connection.sendFromApp(App.encodeControl(sessionId: 41, msgSeq: 9, message: ping)) }
        let record = try pc.opener.open(XCTUnwrap(sent().last))
        let clear = App.encodeControl(sessionId: 41, msgSeq: UInt32(record.counter), message: ping)
        XCTAssertEqual(Sealed.v2Datagram(record, sessionId: 41), [UInt8](clear))
        try give(.pong(WirePong(t1Us: 5, t2Us: 6, t3Us: 7)), pc.sealer)
        XCTAssertEqual(try heard(), [.pong(WirePong(t1Us: 5, t2Us: 6, t3Us: 7))])
        // Anyone else's words mean nothing.
        queue.sync { connection.receive(App.encodeControl(sessionId: 41, msgSeq: 1, message: .bye(.hostShuttingDown))) }
        XCTAssertEqual(try heard(), [])
        try give(.bye(ByeReason.hostShuttingDown.rawValue), pc.sealer)
        XCTAssertEqual(try heard(), [.bye(.hostShuttingDown)])
    }

    func testAScannedCodePairsAndThenConnects() throws {
        let scan = try XCTUnwrap(Invitation(qr: "eternaldisplay://192.0.2.10:9876?v=3&h=\(host)&n=\(id16(3))&s=\(id16(4))\(id16(5))&hv=0.4.0"))
        let key = clientKey(1, 2)
        open(scan: scan)
        queue.sync { connection.sendFromApp(hello()) }
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: scan, key: key, hostName: "PC", sessionId: 5)
        XCTAssertEqual(pc.rights, [.screen, .controls])
        queue.sync { connection.receive(Data(pc.msg2)) }
        XCTAssertEqual(pairedWith, "PC")
        XCTAssertTrue(try XCTUnwrap(keys.load(hostId: host)).holds(key.devId), "stored before the PC hears of it")
        let confirm = try pc.opener.open(XCTUnwrap(sent().last))
        XCTAssertEqual(confirm.innerType, PairMessage.innerConfirm)
        // The app asks again meanwhile, which starts nothing.
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertTrue(sent().allSatisfy { $0[3] == V3.sealedType }, "only the confirm, again")
        let done = try pc.done(SlotStatus(held: [(key.devId, .pending)]))
        queue.sync { connection.receive(Data(done)) }
        let session = try take(key, id: 42)
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.sessionId, 42)
    }

    private func offer(withToken: Bool, nonce: UInt32 = 7) -> Data {
        App.encodeControl(sessionId: 0, msgSeq: 1, message: .offer(WireOffer(
            withToken: withToken, clientNonce: nonce, hostId: Data(host.bytes), nonce: Data(id16(3).bytes), secret: Data(repeating: 6, count: 32),
            hostVersion: "0.4.0")))
    }

    private func invitation(token: Data? = nil) throws -> Invitation {
        try XCTUnwrap(Invitation(offerFrom: host, nonceR: id16(3), secret: [UInt8](repeating: 6, count: 32), hostVersion: "0.4.0",
                                 token: token.map { [UInt8]($0) }))
    }

    /// The PC pairs with what went out last and starts a session.
    private func pairAndConnect(_ invitation: Invitation, _ key: ClientKey) throws {
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation, key: key, hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        XCTAssertEqual(try pc.opener.open(XCTUnwrap(sent().last)).innerType, PairMessage.innerConfirm)
        let done = try pc.done(SlotStatus(held: [(key.devId, .pending)]))
        queue.sync { connection.receive(Data(done)) }
        let session = try take(key, id: 42)
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .ok)
        XCTAssertEqual(ack.sessionId, 42)
        XCTAssertTrue(queue.sync { connection.hasSession })
        XCTAssertEqual(queue.sync { connection.hostId }, host)
    }

    func testAnOfferOverTheCablePairs() throws {
        open(to: nil, isUSB: true)
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent(), [[UInt8](hello(protoMax: 3))])
        queue.sync { connection.receive(offer(withToken: false)) }
        XCTAssertEqual(try heard(), [], "the app hears nothing of it")
        // The cable doesn't say which PC it is: the person does.
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation(), key: clientKey(1, 2), hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        XCTAssertEqual(try pc.opener.open(XCTUnwrap(sent().last)).innerType, PairMessage.innerAbort)
        XCTAssertEqual(hears(), .newPC(host, "PC"))
        XCTAssertNil(try keys.load(hostId: host))
        XCTAssertNil(pairedWith)
        _ = try heard()

        open(to: nil, isUSB: true, decision: .pair(host))
        queue.sync { connection.sendFromApp(hello()) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: false)) }
        try pairAndConnect(invitation(), clientKey(1, 2))
    }

    func testTheAnswerToOneQuestionIsNoneToAnother() throws {
        open(to: nil, isUSB: true, decision: .pair(id16(0xB1)))
        queue.sync { connection.sendFromApp(hello()) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: false)) }
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation(), key: clientKey(1, 2), hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        XCTAssertEqual(hears(), .newPC(host, "PC"))
    }

    func testAPairedIPadTakesAnOfferWithItsToken() throws {
        let token = Data(1...16)
        open(to: nil)
        queue.sync { connection.sendFromApp(hello(token: token)) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: false)) }
        XCTAssertEqual(sent(), [])
        queue.sync { connection.receive(offer(withToken: true)) }
        try pairAndConnect(invitation(token: token), clientKey(1, 2))
    }

    func testAnOfferFromAPCWithAKeyConnectsWithIt() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open(to: nil, isUSB: true)
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(offer(withToken: false)) }
        let session = try take(key, id: 41)
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.sessionId, 41)
    }

    /// Once this iPad was paired with a PC, no offer pairs it again unless the
    /// person says so, over Wi-Fi or the cable.
    func testAnOfferNeverTakesThePlaceOfAKey() throws {
        for isUSB in [true, false] {
            let old = clientKey(1, 2), token = Data(1...16)
            try hold(old)
            open(to: nil, isUSB: isUSB)
            queue.sync { connection.sendFromApp(hello(token: isUSB ? Data(count: 16) : token)) }
            queue.sync { connection.receive(offer(withToken: !isUSB)) }
            let session = try take(old, id: 41)
            try give(.refused(SlotStatus(tombstones: [old.devId])), session.sealer)
            XCTAssertEqual(hears(), .notRecognized(host))
            XCTAssertEqual(sent(), [], "nothing more goes out")
            guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
            XCTAssertEqual(ack.status, .error)
            queue.sync { connection.sendFromApp(hello()) }
            XCTAssertEqual(sent(), [])
        }
        open(to: nil, isUSB: true, decision: .pair(host))
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(offer(withToken: false)) }
        try pairAndConnect(invitation(), clientKey(3, 4))
    }

    /// A PC that names one this iPad has a key for and doesn't have the key:
    /// the key stays, and nothing else is tried.
    func testAnOfferWithoutTheKeyChangesNothing() throws {
        let real = clientKey(1, 2)
        try hold(real)
        open(to: nil, isUSB: true)
        queue.sync { connection.sendFromApp(hello()) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: false)) }
        let msg1 = try XCTUnwrap(sent().last)
        XCTAssertThrowsError(try TestPairing(msg1: msg1, invitation: invitation(), key: clientKey(3, 4), hostName: "PC", sessionId: 5))
        XCTAssertNoThrow(try TestResponder(msg1: msg1, kDev: real.kDev, hostId: host))
        XCTAssertTrue(try XCTUnwrap(keys.load(hostId: host)).holds(real.devId))
    }

    func testAPCWithoutOffersAnswersAsBefore() throws {
        open(to: nil)
        queue.sync { connection.sendFromApp(hello()) }
        _ = sent()
        let answer = App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
            status: .ok, acceptedVersion: 2, clientNonce: 7, sessionId: 9, heartbeatIntervalMs: 1000, reportIntervalMs: 500,
            livenessTimeoutMs: 3000, streamConfig: StreamConfig(), hostName: "PC")))
        queue.sync { connection.receive(answer) }
        XCTAssertEqual(queue.sync { toApp }, [answer])
        let ping = App.encodeControl(sessionId: 9, msgSeq: 2, message: .ping(WirePing(t1Us: 5)))
        queue.sync { connection.sendFromApp(ping) }
        XCTAssertEqual(sent(), [[UInt8](ping)])
        queue.sync { connection.receive(offer(withToken: false)) }
        XCTAssertEqual(sent(), [], "too late for an offer")
        XCTAssertFalse(queue.sync { connection.hasSession })
    }

    /// Once a PC has offered a sealed connection, this iPad doesn't go back to
    /// the old way by itself.
    func testAnOfferThatComesToNothingIsNoReasonToSpeakTheOldWay() throws {
        let token = Data(1...16)
        open(to: nil)
        queue.sync { connection.sendFromApp(hello(token: token)) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: true)) }
        XCTAssertEqual(try stops(), .unanswered(mayBeOlder: false), "the PC went quiet")
        queue.sync { connection.sendFromApp(hello(token: token)) }
        queue.sync { connection.sendFromApp(hello(nonce: 8, token: token)) }
        XCTAssertTrue(sent().allSatisfy { EternalTransportV3.Wire.classify($0) == .handshake1 })
    }

    /// An answer that doesn't carry its question's number is none.
    func testAnswersToOtherQuestionsCountForNothing() throws {
        let token = Data(1...16)
        open(to: nil)
        var showed = false
        connection.onKnowsV3 = { showed = true }
        queue.sync { connection.sendFromApp(hello(token: token)) }
        _ = sent()
        for nonce: UInt32 in [0, 8] {
            queue.sync {
                connection.receive(turnedDown(accepted: 3, nonce: nonce))
                connection.receive(offer(withToken: true, nonce: nonce))
                connection.receive(FakeUDPHost.ack(nonce: nonce, hostName: "PC", authToken: Data(count: 16)))
            }
        }
        XCTAssertEqual(try heard(), [])
        XCTAssertEqual(sent(), [])
        XCTAssertFalse(queue.sync { connection.needsPairing || showed })
        queue.sync { connection.receive(offer(withToken: true)) }
        try pairAndConnect(invitation(token: token), clientKey(1, 2))
    }

    /// The PC from code_golden's other side: it doesn't have the key.
    private func gone(_ question: [UInt8]) -> Data {
        answer(1, nonce: question[17..<33], host.bytes + id16(0xC0).bytes + [5] + Array("0.4.0".utf8))
    }

    /// A PC that doesn't have the key says so during the attempt: the next key
    /// has its turn at once, and with none left the person decides.
    func testAnAttemptHearsThatItsKeyIsGone() throws {
        let old = clientKey(1, 2), new = clientKey(3, 4)
        try hold(old, new)
        open()
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent().map { $0[3] }, [App.PacketType.hello2.rawValue], "no question while the first one is on its way")
        for key in [new, old] {
            XCTAssertNil(hears())
            queue.sync { connection.sendFromApp(hello()) }
            let question = try XCTUnwrap(sent().last { $0[3] == CodeWire.askType })
            XCTAssertEqual(Array(question[33..<49]), key.devId.bytes)
            var another = question
            another[17] ^= 1
            queue.sync { connection.receive(gone(another)) }
            XCTAssertNil(hears(), "the answer to another question")
            queue.sync { connection.receive(gone(question)) }
        }
        XCTAssertEqual(hears(), .notRecognized(host))
        _ = sent()
        Thread.sleep(forTimeInterval: 0.6)
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent(), [], "nothing more until the person decides")
        XCTAssertEqual(try XCTUnwrap(keys.load(hostId: host)).keys.count, 2, "the keys stay")
    }

    /// A pairing the PC refuses takes no other key with it.
    func testARefusedPairingLeavesTheOtherKeys() throws {
        let old = clientKey(1, 2)
        try hold(old)
        open(to: nil, isUSB: true, decision: .pair(host))
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(offer(withToken: false)) }
        let first = try take(old, id: 41)
        try give(.refused(SlotStatus(held: [(old.devId, .active)])), first.sealer)
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation(), key: clientKey(3, 4), hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        XCTAssertEqual(try XCTUnwrap(keys.load(hostId: host)).keys.count, 2)
        let refused = PairMessage.refused(1)
        queue.sync { connection.receive(Data(try! pc.sealer.seal(innerType: refused.innerType, body: refused.encodeBody()))) }
        XCTAssertEqual(try stops(), .notRecognized(host))
        XCTAssertEqual(try XCTUnwrap(keys.load(hostId: host)).keys.map(\.key.devId), [old.devId])
    }

    func testAnOfferWhoseKeyCannotBeKeptStopsIt() throws {
        keys.failure = .keychain(-1)
        open(to: nil, isUSB: true, decision: .pair(host))
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(offer(withToken: false)) }
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation(), key: clientKey(1, 2), hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        let out = sent()
        XCTAssertEqual(try pc.opener.open(XCTUnwrap(out.first)).innerType, PairMessage.innerAbort, "its key can't be kept")
        XCTAssertEqual(out.count, 1, "and nothing else goes out")
        XCTAssertEqual(hears(), .unreadable)
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent(), [])
    }

    // MARK: - The typed code

    /// `code_golden.txt` has the PC's answers to this iPad's nonce only, so
    /// the PC here takes the exchange as `CodeExchange` does, from the other
    /// side.
    private func answer(_ type: UInt8, nonce: ArraySlice<UInt8>, _ rest: [UInt8]) -> Data {
        let body = [type] + nonce + rest
        return Data([0x45, 0x4D, 2, CodeWire.answerType, 0, 0, UInt8(body.count), 0] + [UInt8](repeating: 0, count: 8) + body)
    }

    /// Types `code` and gives back what the PC, which shows 004711, has then.
    private func type(_ code: UInt32, nonce: UInt32 = 8) throws -> (msg1: [UInt8], invitation: Invitation, nonce: ArraySlice<UInt8>) {
        queue.sync { connection.sendFromApp(hello(nonce: nonce, code: code)) }
        let who = try XCTUnwrap(sent().last)
        XCTAssertEqual(who[3], CodeWire.askType)
        let asked = who[17..<33], sid = Array(asked) + id16(0xC0).bytes
        queue.sync { connection.receive(answer(1, nonce: asked, host.bytes + id16(0xC0).bytes + [5] + Array("0.4.0".utf8))) }
        let share = try XCTUnwrap(sent().last)
        XCTAssertEqual(Array(share[33..<49]), id16(0xC0).bytes, "the cookie")
        let slot = Array(share[49..<65]), theirs = Array(share.suffix(32))
        let version = Array(share[66..<(share.count - 32)])
        let ci = V3.lvCat([Array("ipad:".utf8) + slot, Array("host:".utf8) + host.bytes])
        let generator = CPace.generator(prs: Array("004711".utf8), ci: ci, sid: sid)
        let ours = try CPace.Share(generator: generator, secret: [UInt8](repeating: 0x5A, count: 32))
        let nonceR = id16(3)
        let said = CPace.transcript(ya: theirs, ada: V3.lvCat([version, Array("code".utf8), [3]]),
                                    yb: ours.point, adb: V3.lvCat([Array("0.4.0".utf8), nonceR.bytes]))
        let isk = try XCTUnwrap(ours.isk(theirs: theirs, sid: sid, transcript: said))
        let secret = HKDF<SHA256>.deriveKey(inputKeyMaterial: SymmetricKey(data: bytes(isk)), salt: Array("EM v3 cpace psk".utf8),
                                            info: Array("pair".utf8), outputByteCount: 32)
        queue.sync { connection.receive(answer(2, nonce: asked, nonceR.bytes + ours.point)) }
        let msg1 = try XCTUnwrap(sent().last)
        return (msg1, Invitation(method: .code, hostId: host, nonceR: nonceR, secret: SecretBytes(copying: secret), hostVersion: "0.4.0"), asked)
    }

    /// The code itself never leaves, and one HELLO2 is one try.
    func testTheTypedCodePairs() throws {
        let key = clientKey(1, 2)
        open(to: nil)
        let (msg1, invitation, _) = try type(4711)
        queue.sync { connection.sendFromApp(hello(nonce: 8, code: 4711)) }
        XCTAssertTrue(sent().allSatisfy { $0 == msg1 }, "the app asks again, which starts nothing")
        let pc = try TestPairing(msg1: msg1, invitation: invitation, key: key, hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        let done = try pc.done(SlotStatus(held: [(key.devId, .pending)]))
        queue.sync { connection.receive(Data(done)) }
        // It isn't streaming yet: the same HELLO2 again starts a session.
        let first = try take(key, id: 41)
        try give(.declined(Declined(status: HelloStatus.failed.rawValue, reason: "")), first.sealer)
        queue.sync { connection.sendFromApp(hello(nonce: 8, code: 4711)) }
        let session = try take(key, id: 42)
        _ = try heard()
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .ok)
        XCTAssertEqual(ack.clientNonce, 8)
        XCTAssertEqual(queue.sync { connection.hostId }, host)
        XCTAssertFalse(queue.sync { connection.isOffered })
    }

    func testAWrongCodeCanBeTypedAgain() throws {
        open(to: nil)
        let (msg1, invitation, sid) = try type(4712)
        XCTAssertThrowsError(try TestPairing(msg1: msg1, invitation: invitation, key: clientKey(1, 2), hostName: "PC", sessionId: 5))
        queue.sync { connection.receive(answer(3, nonce: sid, [1])) }
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .unauthorized)
        XCTAssertEqual(ack.clientNonce, 8)
        let again = try type(4711, nonce: 9)
        XCTAssertNoThrow(try TestPairing(msg1: again.msg1, invitation: again.invitation, key: clientKey(1, 2), hostName: "PC", sessionId: 5))
        queue.sync { connection.receive(answer(3, nonce: again.nonce, [2])) }
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .rateLimited)
    }

    /// A typed code goes unsealed only once the person decided so.
    func testAnOlderPCGetsTheCodeOnceThePersonSaysSo() throws {
        open(to: nil)
        let typed = hello(nonce: 8, code: 4711)
        queue.sync { connection.sendFromApp(typed) }
        XCTAssertEqual(try stops(), .unanswered(mayBeOlder: true))
        queue.sync { connection.sendFromApp(typed) }
        XCTAssertTrue(sent().allSatisfy { $0[3] == CodeWire.askType })
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .error)

        open(to: nil, decision: .openly)
        queue.sync { connection.sendFromApp(typed) }
        XCTAssertEqual(sent(), [[UInt8](typed)])
        // It has v3 after all: back to that.
        queue.sync { connection.receive(turnedDown(accepted: 3, nonce: 8)) }
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .unauthorized)
        queue.sync { connection.sendFromApp(hello(nonce: 9, code: 4712)) }
        XCTAssertEqual(sent().map { $0[3] }, [CodeWire.askType])
    }

    /// A PC that shows in any way that it has v3 gets no code unsealed, and
    /// the person isn't asked.
    func testAPCThatHasV3NeverGetsTheCodeUnsealed() throws {
        let typed = hello(nonce: 8, code: 4711)
        let ways: [(String, () throws -> Void)] = [
            ("the iPad has its key", { [self] in try hold(clientKey(1, 2)); open(to: host, decision: .openly) }),
            ("something else said so", { [self] in open(to: nil, knowsV3: true, decision: .openly) }),
            ("the PC answers the code, then goes quiet", { [self] in open(to: nil) }),
            ("the PC's own answer says so", { [self] in
                open(to: nil)
                queue.sync { connection.sendFromApp(hello()) }
                queue.sync { connection.receive(App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
                    status: .unauthorized, acceptedVersion: 2, clientNonce: 7, sessionId: 0, heartbeatIntervalMs: 0, reportIntervalMs: 0,
                    livenessTimeoutMs: 0, streamConfig: StreamConfig(), hostName: "PC", hostCaps: HelloAck.hostCapV3)))) }
                _ = sent()
            }),
        ]
        for (way, open) in ways {
            try open()
            queue.sync { connection.sendFromApp(typed) }
            let who = try XCTUnwrap(sent().last, way)
            XCTAssertEqual(who[3], CodeWire.askType, way)
            if way.hasSuffix("quiet") {
                queue.sync { connection.receive(answer(1, nonce: who[17..<33], host.bytes + id16(0xC0).bytes + [5] + Array("0.4.0".utf8))) }
            }
            XCTAssertEqual(try stops(), .unanswered(mayBeOlder: false), way)
            queue.sync { connection.sendFromApp(typed) }
            XCTAssertTrue(sent().allSatisfy { $0[3] == CodeWire.askType }, way)
        }
    }

    private func turnedDown(accepted: UInt8, nonce: UInt32) -> Data {
        App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
            status: .versionUnsupported, acceptedVersion: accepted, clientNonce: nonce, sessionId: 0, heartbeatIntervalMs: 0,
            reportIntervalMs: 0, livenessTimeoutMs: 0, streamConfig: StreamConfig(), hostName: "PC")))
    }

    func testAPCThatTakesOnlySealedConnectionsAsksForItsCode() throws {
        open(to: nil)
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(turnedDown(accepted: 3, nonce: 7)) }
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .unauthorized)
    }

    func testAPCFromBeforeV3SaysSoToAnIPadWithItsKey() throws {
        try hold(clientKey(1, 2))
        open()
        queue.sync { connection.sendFromApp(hello()) }
        let nonce = try XCTUnwrap(sent().last)[18..<22].reversed().reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        queue.sync { connection.receive(turnedDown(accepted: 2, nonce: nonce &+ 1)) }
        XCTAssertEqual(try heard(), [], "an answer to someone else")
        queue.sync { connection.receive(turnedDown(accepted: 2, nonce: nonce)) }
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .versionUnsupported)
        XCTAssertEqual(ack.clientNonce, 7)
    }

    func testAPCThatIsNotStreamingIsAskedAgain() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open()
        queue.sync { connection.sendFromApp(hello()) }
        let pc = try take(key, id: 41)
        try give(.declined(Declined(status: HelloStatus.failed.rawValue, reason: "display_changing")), pc.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .failed)
        XCTAssertEqual(ack.reason, "display_changing")
        XCTAssertEqual(ack.clientNonce, 7)
        queue.sync { connection.sendFromApp(hello()) }
        let later = try take(key, id: 43)
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), later.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .ok)
        XCTAssertEqual(ack.sessionId, 43)
    }

    func testAnIPadThePCRemovedAsksForTheCode() throws {
        let old = clientKey(1, 2), new = clientKey(3, 4)
        try hold(old, new)
        open()
        queue.sync { connection.sendFromApp(hello()) }
        // The newest first. The PC knows neither any more.
        let first = try take(new, id: 41)
        try give(.refused(SlotStatus(tombstones: [new.devId])), first.sealer)
        XCTAssertEqual(try heard(), [], "there is another key to try")
        let second = try take(old, id: 42)
        try give(.refused(SlotStatus(tombstones: [new.devId, old.devId])), second.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .error)
        XCTAssertEqual(hears(), .notRecognized(host))
        XCTAssertEqual(try XCTUnwrap(keys.load(hostId: host)).keys.count, 0)
        _ = sent()

        // The person pairs it again: the PC shows its code first.
        open(to: host, decision: .pair(nil))
        queue.sync { connection.sendFromApp(hello()) }
        let who = try XCTUnwrap(sent().last)
        XCTAssertEqual(who[3], CodeWire.askType)
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent(), [], "it asks once")
        queue.sync { connection.receive(answer(1, nonce: who[17..<33], host.bytes + id16(0xC0).bytes + [5] + Array("0.4.0".utf8))) }
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .unauthorized)
        XCTAssertNil(hears())
        XCTAssertEqual(sent(), [])
        let (msg1, invitation, _) = try type(4711)
        XCTAssertNoThrow(try TestPairing(msg1: msg1, invitation: invitation, key: clientKey(5, 6), hostName: "PC", sessionId: 5))
    }

    /// Keys that can't be read aren't the same as none.
    func testKeysThatCannotBeReadStopIt() throws {
        keys.setStoredBytes([1, 2, 3], hostId: host)
        open()
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(hears(), .unreadable)
        open(to: nil, isUSB: true)
        queue.sync { connection.sendFromApp(hello()) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: false)) }
        XCTAssertEqual(hears(), .unreadable)
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent(), [])
        // Damaged ones make place for a new pairing with the code.
        open(to: host, decision: .pair(nil))
        let (msg1, invitation, _) = try type(4711)
        XCTAssertNoThrow(try TestPairing(msg1: msg1, invitation: invitation, key: clientKey(5, 6), hostName: "PC", sessionId: 5))
    }

    /// Whatever else an attempt goes by, a sealed pairing for the address
    /// comes first. Only a scanned code names another PC.
    func testASealedPairingComesFirst() throws {
        let sealed = PairingStore.reference(host), other = PairingStore.reference(id16(0xB1)), older = Data(1...16), none = Data(count: 16)
        XCTAssertEqual(PrivateConnection.pairing(saved: sealed, asked: none, scan: nil), sealed)
        XCTAssertEqual(PrivateConnection.pairing(saved: sealed, asked: older, scan: nil), sealed)
        XCTAssertEqual(PrivateConnection.pairing(saved: sealed, asked: nil, scan: nil), sealed)
        XCTAssertEqual(PrivateConnection.pairing(saved: sealed, asked: other, scan: nil), other)
        XCTAssertEqual(try PrivateConnection.pairing(saved: other, asked: sealed, scan: invitation()), sealed)
        XCTAssertEqual(PrivateConnection.pairing(saved: older, asked: none, scan: nil), none)
        XCTAssertEqual(PrivateConnection.pairing(saved: older, asked: nil, scan: nil), older)
        XCTAssertNil(PrivateConnection.pairing(saved: nil, asked: nil, scan: nil))
    }

    /// A PC that lost the session, with a new one before the app gives up:
    /// the app's session goes on.
    func testANewSessionGoesOnUnderTheOldOnesName() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open()
        queue.sync { connection.sendFromApp(hello()) }
        var renewals = 0
        connection.onRenewed = { renewals += 1 }
        let first = try take(key, id: 41)
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), first.sealer)
        XCTAssertEqual(renewals, 0)
        try give(.pong(WirePong(t1Us: 1, t2Us: 1, t3Us: 1)), first.sealer)
        let before = try XCTUnwrap(toApp.last.flatMap(App.parseControl)).header
        _ = try heard()
        // Quiet for as long as the PC said, the iPad starts over by itself.
        let deadline = Date().addingTimeInterval(30)
        _ = sent()
        while queue.sync(execute: { toPC.isEmpty }), Date() < deadline { Thread.sleep(forTimeInterval: 0.02) }
        let second = try queue.sync { try TestResponder(msg1: XCTUnwrap(toPC.last), kDev: key.kDev, hostId: host) }
        let (msg2, session) = second.writeMsg2(.accept(accept(77)))
        let (sealer, _) = try XCTUnwrap(session).responder(sessionId: 77)
        queue.sync { connection.receive(Data(msg2)) }
        try give(.pong(WirePong(t1Us: 2, t2Us: 2, t3Us: 2)), sealer)
        let datagram = try XCTUnwrap(queue.sync { toApp.last })
        let (after, message) = try XCTUnwrap(App.parseControl(datagram))
        XCTAssertEqual(message, .pong(WirePong(t1Us: 2, t2Us: 2, t3Us: 2)))
        XCTAssertEqual(after.sessionId, 41)
        XCTAssertGreaterThan(after.msgSeq, before.msgSeq)
        XCTAssertEqual(renewals, 1)
    }

    /// The PC's new session hears nothing that was left over from the old one,
    /// and its first words about the buttons count from the start again.
    func testTheTalkAboutTheButtonsStartsOver() throws {
        var out: [ControlMessage] = [], heard: [Data] = []
        let channel = ControlChannel(queue: queue) { App.parseControl($0).map { out.append($0.message) } }
        defer { channel.stop() }
        channel.onDeck = { heard.append($0) }
        channel.startHandshake(listenPort: 50_000, identity: ControlChannel.ClientIdentity(
            deviceName: "Test iPad", screenPxW: 640, screenPxH: 360, screenPtW: 640, screenPtH: 360, refreshHz: 60))
        let end = Date() + 20
        while queue.sync(execute: { out.isEmpty }), Date() < end { Thread.sleep(forTimeInterval: 0.01) }
        guard case .hello2(let hello)? = queue.sync(execute: { out.first }) else { return XCTFail("no hello") }
        queue.sync {
            channel.handleControl(App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
                status: .ok, acceptedVersion: 2, clientNonce: hello.clientNonce, sessionId: 41, heartbeatIntervalMs: 1000,
                reportIntervalMs: 500, livenessTimeoutMs: 3000, streamConfig: StreamConfig(), hostName: "PC",
                hostCaps: HelloAck.hostCapDeck))))
        }
        var number: UInt32 = 1
        /// The PC says its first words, and what the iPad has said since.
        func pcSays(_ words: String) -> [Talk.Piece] {
            queue.sync {
                number += 1
                channel.handleControl(App.encodeControl(sessionId: 41, msgSeq: number, message: .talk(
                    Talk(got: 0, piece: Talk.Piece(number: 0, last: true, data: Data(words.utf8))))))
            }
            return queue.sync {
                defer { out = [] }
                return out.compactMap { if case .talk(let talk) = $0 { talk.piece } else { nil } }
            }
        }
        channel.sendDeck(Data("old".utf8))
        XCTAssertEqual(pcSays("one").map(\.data), [Data("old".utf8)])
        queue.sync {
            channel.startTalkOver()
            out = []
        }
        channel.sendDeck(Data("new".utf8))
        let said = pcSays("two")
        XCTAssertEqual(said.map(\.data), [Data("new".utf8)])
        XCTAssertEqual(said.map(\.number), [0])
        XCTAssertEqual(queue.sync { heard }, [Data("one".utf8), Data("two".utf8)])
    }

    func testAKeyThatCannotBeStoredIsNeverUsed() throws {
        let scan = try XCTUnwrap(Invitation(qr: "eternaldisplay://192.0.2.10:9876?v=3&h=\(host)&n=\(id16(3))&s=\(id16(4))\(id16(5))&hv=0.4.0"))
        open(scan: scan)
        queue.sync { connection.sendFromApp(hello()) }
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: scan, key: clientKey(1, 2), hostName: "PC", sessionId: 5)
        keys.failure = .keychain(-1)
        queue.sync { connection.receive(Data(pc.msg2)) }
        XCTAssertNil(pairedWith)
        XCTAssertEqual(try pc.opener.open(XCTUnwrap(sent().last)).innerType, PairMessage.innerAbort)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .error)
    }

    func testACodeForAnIPadThatSealsNamesThePC() throws {
        let text = "eternaldisplay://192.0.2.10:9876?t=0102030405060708090a0b0c0d0e0f10&v=3&h=\(host)&n=\(id16(3))&s=\(id16(4))\(id16(5))&hv=0.4.0"
        let off = try PairingCode.parse(text, privately: false).get()
        XCTAssertEqual(off.token, Data(1...16))
        XCTAssertNil(off.scan)
        let on = try PairingCode.parse(text, privately: true).get()
        XCTAssertEqual(on.token, PairingStore.reference(host))
        XCTAssertEqual(on.scan?.hostId, host)
        XCTAssertEqual(on.token.flatMap(PairingStore.privateHost), host)
        XCTAssertTrue(PairingStore.valid(PairingStore.reference(host)))
        XCTAssertNil(PairingStore.privateHost(Data(1...16)))
        XCTAssertNil(PairingStore.privateHost(Data(1...17)))
    }
}

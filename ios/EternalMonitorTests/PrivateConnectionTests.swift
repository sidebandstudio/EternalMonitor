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
    private var linkHasRoom = true
    private var toApp: [Data] = []
    private var pairedWith: String?
    private var connection: PrivateConnection!

    private func open(scan: Invitation? = nil) {
        open(to: host, scan: scan)
    }

    private func open(to hostId: Id16?, scan: Invitation? = nil, isUSB: Bool = false, pc: KnownPCs.PC = .init(), known: KnownPCs = .init(),
                      decision: PrivateConnection.Decision = .none) {
        connection?.stop()
        queue.sync { (toPC, toApp) = ([], []) }
        connection = PrivateConnection(hostId: hostId, scan: scan, isUSB: isUSB, pc: pc, known: known, decision: decision, keys: keys, queue: queue,
                                       send: { [unowned self] in toPC.append([UInt8]($0)) },
                                       deliver: { [unowned self] in toApp.append($0) },
                                       hasRoom: { [unowned self] in linkHasRoom })
        connection.onPaired = { [unowned self] in pairedWith = $0 }
    }

    /// `KnownPCs` notes that it looked at this iPad.
    private var allowed: Any?

    override func setUp() {
        allowed = UserDefaults.standard.object(forKey: "allowedPCs")
    }

    override func tearDown() {
        UserDefaults.standard.set(allowed, forKey: "allowedPCs")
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

    /// The question who the PC is, once it went out, and what went before it.
    private func who() throws -> [UInt8] {
        try XCTUnwrap(sent().last { $0[3] == CodeWire.askType }, "it doesn't ask")
    }

    private func here(_ who: [UInt8], as host: Id16? = nil) -> Data {
        answer(1, nonce: who[17..<33], (host ?? self.host).bytes + id16(0xC0).bytes + [5] + Array("0.4.0".utf8))
    }

    /// The HELLO2 in the clear. The one that a sealed connection begins with
    /// says no name.
    private func unsealed(_ datagram: [UInt8]) -> Hello2? {
        guard case .hello2(let hello)? = App.parseControl(Data(datagram))?.message, !hello.deviceName.isEmpty else { return nil }
        return hello
    }

    /// Waits for the HELLO2 to a PC that didn't answer the sealed question.
    private func hello2() throws -> Hello2 {
        let end = Date() + 20
        while Date() < end {
            if let hello = sent().lazy.compactMap(self.unsealed).first { return hello }
            Thread.sleep(forTimeInterval: 0.01)
        }
        return try XCTUnwrap(nil, "no HELLO2")
    }

    /// What the app hears next.
    private func status() throws -> HelloStatus? {
        let end = Date() + 20
        while queue.sync(execute: { toApp.isEmpty }), Date() < end { Thread.sleep(forTimeInterval: 0.01) }
        guard case .helloAck(let ack)? = try heard().first else { return nil }
        return ack.status
    }

    private func hears() -> PrivateConnection.Stop? { queue.sync { connection.stopReason } }

    /// Waits until the connection leaves the rest to the person.
    private func stops() throws -> PrivateConnection.Stop {
        let end = Date() + 20
        while hears() == nil, Date() < end { Thread.sleep(forTimeInterval: 0.01) }
        return try XCTUnwrap(hears(), "nothing in time")
    }

    private func hello(nonce: UInt32 = 7, code: UInt32 = 0, token: Data = Data(count: 16), protoMax: UInt8 = 2, features: UInt16 = 4) -> Data {
        App.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(Hello2(
            protoMax: protoMax, clientNonce: nonce, listenPort: 50_000, decoderCaps: 1, featureCaps: features, screenPxW: 2420, screenPxH: 1668,
            screenPtW: 1210, screenPtH: 834, refreshHz: 120, deviceName: "Test iPad", deviceId: 9,
            authToken: token, pairingCode: code)))
    }

    /// A PC from before sealed connections that this iPad has the key of.
    private let token = Data(1...16)
    private var older: KnownPCs.PC { KnownPCs.PC(names: ["PC"], key: token) }
    private func openOlder(_ known: KnownPCs? = nil) { open(to: nil, pc: older, known: known ?? KnownPCs(oldKeys: [token: ["PC"]])) }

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

    private func accept(_ id: UInt32, rights: DeviceRights = [], name: String = "PC") -> Accept {
        var accept = Accept()
        accept.rights = rights
        accept.sessionId = id
        accept.heartbeatIntervalMs = 1000
        accept.reportIntervalMs = 500
        accept.livenessTimeoutMs = 3000
        accept.streamConfig.width = 2420
        accept.streamConfig.fps = 60
        accept.hostCaps = 3
        accept.hostName = name
        return accept
    }

    /// The PC takes `msg1`, or the one that went out last, as session `id`.
    private func take(_ key: ClientKey, id: UInt32, msg1: [UInt8]? = nil, rights: DeviceRights = [],
                      name: String = "PC", more: UInt32 = 0) throws
        -> (hello: HelloPayload, sealer: Sealer, opener: Opener) {
        let msg1 = try XCTUnwrap(msg1 ?? sent().last)
        let pc = try TestResponder(msg1: msg1, kDev: key.kDev, hostId: host)
        var answer = accept(id, rights: rights, name: name)
        answer.more = more
        let (msg2, session) = pc.writeMsg2(.accept(answer))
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

    func testTheLinuxFlagSurvivesPrivateAcceptanceAndLiveInputChanges() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open()
        let features = Hello2.featureWantsInput | Hello2.featureDeviceSettings | Hello2.featureLiveHostCaps
        queue.sync { connection.sendFromApp(hello(features: features)) }
        let pc = try take(key, id: 41, rights: [.screen, .controls], more: HelloAck.moreLinux)
        XCTAssertEqual(pc.hello.featureCaps, features)
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), pc.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.more, 4)
        for more in [HelloAck.moreLinux | HelloAck.moreTouch | HelloAck.morePencilHold,
                     HelloAck.moreLinux | HelloAck.morePencilHold, HelloAck.moreLinux] {
            let pulse = Heartbeat(hostTimeUs: 1, streamConfig: ack.streamConfig, framesSent: 1,
                                  hostCaps: HelloAck.hostCapPen, more: more)
            try give(ControlMessage.heartbeat(pulse), pc.sealer)
            XCTAssertEqual(try heard(), [.heartbeat(pulse)])
        }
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
        // So does the word that the session goes on over the cable: the PC lets go of a drag.
        queue.sync { connection.sendFromApp(App.encodeControl(sessionId: 41, msgSeq: 10, message: .bye(.superseded))) }
        let last = try pc.opener.open(XCTUnwrap(sent().last))
        XCTAssertEqual(try SessionMessage.parse(innerType: last.innerType, body: last.body), .bye(ByeReason.superseded.rawValue))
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
        XCTAssertEqual(pc.rights, [.screen, .controls, .camera])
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
        XCTAssertNil(queue.sync { connection.provenOldKey }, "an offer without a token shows none")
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
        openOlder()
        queue.sync { connection.sendFromApp(hello(token: token)) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: false)) }
        XCTAssertEqual(sent(), [])
        queue.sync { connection.receive(offer(withToken: true)) }
        XCTAssertNil(queue.sync { connection.provenOldKey }, "an offer alone shows nothing")
        try pairAndConnect(invitation(token: token), clientKey(1, 2))
        // Pairing with the offer showed the PC has the token.
        XCTAssertEqual(queue.sync { connection.provenOldKey }, token)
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
        XCTAssertTrue(queue.sync { connection.isOffered })
        XCTAssertNil(queue.sync { connection.provenOldKey }, "its key, not an older one, made the session")
    }

    /// Once this iPad was paired with a PC, no offer pairs it again unless the
    /// person says so, over Wi-Fi or the cable.
    func testAnOfferNeverTakesThePlaceOfAKey() throws {
        for isUSB in [true, false] {
            let old = clientKey(1, 2)
            try hold(old)
            if isUSB { open(to: nil, isUSB: true) } else { openOlder() }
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
        openOlder()
        queue.sync { connection.sendFromApp(hello(token: token)) }
        XCTAssertEqual(sent(), [[UInt8](hello(token: token, protoMax: 3))])
        let answer = App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
            status: .ok, acceptedVersion: 2, clientNonce: 7, sessionId: 9, heartbeatIntervalMs: 1000, reportIntervalMs: 500,
            livenessTimeoutMs: 3000, streamConfig: StreamConfig(), hostName: "PC")))
        queue.sync { connection.receive(answer) }
        XCTAssertEqual(queue.sync { toApp }, [answer])
        let ping = App.encodeControl(sessionId: 9, msgSeq: 2, message: .ping(WirePing(t1Us: 5)))
        queue.sync { connection.sendFromApp(ping) }
        XCTAssertEqual(sent(), [[UInt8](ping)])
        queue.sync { connection.receive(offer(withToken: true)) }
        XCTAssertEqual(sent(), [], "too late for an offer")
        XCTAssertFalse(queue.sync { connection.hasSession })
        // The person said yes to it as it is.
        open(to: nil, pc: older, known: KnownPCs(oldKeys: [token: ["PC"]]), decision: .openly("PC"))
        queue.sync { connection.sendFromApp(hello(token: token)) }
        XCTAssertEqual(sent(), [[UInt8](hello(token: token))])
        queue.sync { connection.receive(offer(withToken: true)) }
        XCTAssertEqual(sent(), [])
    }

    /// Once a PC has offered a sealed connection, this iPad doesn't go back to
    /// the old way by itself.
    func testAnOfferThatComesToNothingIsNoReasonToSpeakTheOldWay() throws {
        openOlder()
        queue.sync { connection.sendFromApp(hello(token: token)) }
        _ = sent()
        queue.sync { connection.receive(offer(withToken: true)) }
        XCTAssertEqual(try stops(), .unanswered, "the PC went quiet")
        queue.sync { connection.sendFromApp(hello(token: token)) }
        queue.sync { connection.sendFromApp(hello(nonce: 8, token: token)) }
        XCTAssertTrue(sent().allSatisfy { EternalTransportV3.Wire.classify($0) == .handshake1 })
    }

    /// An answer that doesn't carry its question's number is none.
    func testAnswersToOtherQuestionsCountForNothing() throws {
        openOlder()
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
        XCTAssertFalse(queue.sync { connection.needsPairing })
        queue.sync { connection.receive(offer(withToken: true)) }
        try pairAndConnect(invitation(token: token), clientKey(1, 2))
    }

    /// The answer to an IDENTIFY about `key`, with a proof that is none if
    /// the PC doesn't have it. Anyone could send that one.
    private func answers(_ question: [UInt8], with key: ClientKey?) throws -> Data {
        guard case .identify(let ask)? = App.parseControl(Data(question))?.message else { throw KeyStoreError.corrupt }
        let addresses = [Data([192, 0, 2, 10])]
        let message = Array("identify".utf8) + WireIdentity.message(nonce: ask.nonce, port: 9876, addresses: addresses)
        let proof = key.map { Data(HMAC<SHA256>.authenticationCode(for: message, using: $0.kDev.symmetricKey)) } ?? Data(count: 32)
        return App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
            nonce: ask.nonce, port: 9876, addresses: addresses, proof: proof)))
    }

    /// The next question about `key`.
    private func question(about key: ClientKey) throws -> [UInt8] {
        let end = Date() + 20
        while Date() < end {
            for datagram in sent() where datagram[3] == App.PacketType.identify.rawValue {
                if case .identify(let ask)? = App.parseControl(Data(datagram))?.message, ask.devId == Data(key.devId.bytes) { return datagram }
            }
            Thread.sleep(forTimeInterval: 0.01)
        }
        return try XCTUnwrap(nil, "it doesn't ask")
    }

    /// A PC without the key can't show it, and nothing better comes: the next
    /// key has its turn, and with none left the person decides.
    func testAnAttemptHearsThatItsKeyIsGone() throws {
        let old = clientKey(1, 2), new = clientKey(3, 4)
        try hold(old, new)
        open()
        let began = Date()
        queue.sync { connection.sendFromApp(hello()) }
        for key in [new, old] {
            let question = try question(about: key)
            var another = question
            another[17] ^= 1
            try queue.sync { connection.receive(try answers(another, with: nil)) }
            XCTAssertNil(hears(), "the answer to another question")
            try queue.sync { connection.receive(try answers(question, with: nil)) }
            Thread.sleep(forTimeInterval: 0.3)
            XCTAssertNil(hears(), "the PC itself may still answer")
        }
        XCTAssertEqual(try stops(), .notRecognized(host))
        XCTAssertLessThan(Date().timeIntervalSince(began), 3)
        _ = sent()
        Thread.sleep(forTimeInterval: 0.6)
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent(), [], "nothing more until the person decides")
        XCTAssertEqual(try XCTUnwrap(keys.load(hostId: host)).keys.count, 2, "the keys stay")
    }

    /// Somebody else's words come first; then the PC shows the key.
    func testOnlyThePCsOwnAnswerEndsTheWaitForIt() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open()
        queue.sync { connection.sendFromApp(hello()) }
        let first = try XCTUnwrap(sent().first)
        let nonce = first[18..<22].reversed().reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        let question = try question(about: key)
        try queue.sync {
            connection.receive(turnedDown(accepted: 2, nonce: nonce))
            connection.receive(try answers(question, with: nil))
            connection.receive(try answers(question, with: key))
        }
        Thread.sleep(forTimeInterval: 1)
        XCTAssertNil(hears())
        // The next attempt starts, and the same words come again.
        var next: [UInt8]?
        let end = Date() + 20
        while next == nil, Date() < end {
            for datagram in sent() {
                if datagram[3] == App.PacketType.identify.rawValue {
                    try queue.sync { connection.receive(try answers(datagram, with: nil)) }
                } else if datagram[3] == first[3], datagram != first {
                    next = datagram
                }
            }
            Thread.sleep(forTimeInterval: 0.01)
        }
        for _ in 0..<20 {
            for datagram in sent() where datagram[3] == App.PacketType.identify.rawValue {
                try queue.sync { connection.receive(try answers(datagram, with: nil)) }
            }
            Thread.sleep(forTimeInterval: 0.05)
        }
        XCTAssertNil(hears(), "the PC showed that it has the key")
        let session = try take(key, id: 41, msg1: try XCTUnwrap(next))
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .ok)
    }

    // MARK: - Private PCs, met without a key for the address

    private var asPrivate: KnownPCs { KnownPCs(pairings: ([host: ["PC"]], [token: ["PC"]], ["PC"]), recents: []) }

    /// It is asked who it is, and no HELLO2 leaves, whatever comes unsealed.
    func testAPrivatePCIsAskedForItsCodeAtAnotherAddress() throws {
        for pc in [KnownPCs.PC(names: ["PC"]), KnownPCs.PC(names: ["PC (2)"], key: token), KnownPCs.PC(names: ["DESKTOP-1", "pc"])] {
            open(to: nil, pc: pc, known: asPrivate)
            queue.sync { connection.sendFromApp(hello(token: pc.key ?? Data(count: 16))) }
            let who = try who()
            queue.sync {
                connection.receive(offer(withToken: false))
                connection.receive(offer(withToken: true))
                connection.receive(FakeUDPHost.ack(nonce: 7, hostName: "PC"))
                connection.receive(turnedDown(accepted: 2, nonce: 7))
            }
            Thread.sleep(forTimeInterval: 1)
            XCTAssertEqual(try heard(), [], "nor does it wait any shorter")
            XCTAssertTrue(sent().allSatisfy { $0[3] == CodeWire.askType })
            queue.sync { connection.receive(here(who)) }
            XCTAssertEqual(try status(), .unauthorized)
            XCTAssertTrue(queue.sync { connection.needsPairing && !connection.codeIsOpen })
            XCTAssertNil(hears())
        }
    }

    /// Silent, it isn't answering. That is all that comes of it.
    func testASilentPrivatePCIsntAnswering() throws {
        open(to: nil, pc: KnownPCs.PC(names: ["PC"], key: token), known: asPrivate)
        queue.sync { connection.sendFromApp(hello(token: token)) }
        XCTAssertEqual(try stops(), .unanswered)
        XCTAssertTrue(connection.isPrivate)
        XCTAssertEqual(try status(), .error)
        XCTAssertFalse(sent().contains { $0[3] == App.PacketType.hello2.rawValue })
    }

    /// A private PC that can't pair now is not asked the older way instead,
    /// neither before its code is typed nor after.
    func testAPrivatePCThatPairsNobodyNowStaysPrivate() throws {
        open(to: nil, pc: KnownPCs.PC(names: ["PC"], key: token), known: asPrivate)
        queue.sync { connection.sendFromApp(hello(token: token)) }
        let first = try who()
        queue.sync { connection.receive(answer(3, nonce: first[17..<33], [3])) }
        XCTAssertEqual(try status(), .error)
        XCTAssertTrue(sent().allSatisfy { $0[3] == CodeWire.askType })
        let typed = try type(4711, nonce: 9)
        queue.sync { connection.receive(answer(3, nonce: typed.nonce, [3])) }
        XCTAssertEqual(try status(), .error)
        XCTAssertEqual(sent().compactMap(unsealed), [])
        XCTAssertTrue(connection.isPrivate)
    }

    /// The PC that answers is one this iPad has a key for: no code.
    func testAKnownPCWithAKeyGoesOnWithIt() throws {
        let key = clientKey(1, 2)
        try hold(key)
        // Also where this iPad has never been, and before it knows the name.
        // And whatever the person said about it when it wasn't known yet.
        let ways: [(KnownPCs, PrivateConnection.Decision)] = [(asPrivate, .none), (KnownPCs(), .none), (asPrivate, .openly("PC"))]
        for (known, decision) in ways {
            open(to: nil, pc: KnownPCs.PC(names: ["PC"]), known: known, decision: decision)
            queue.sync { connection.sendFromApp(hello()) }
            let who = try who()
            queue.sync { connection.receive(here(who)) }
            let session = try take(key, id: 41)
            try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
            XCTAssertEqual(try status(), .ok)
            XCTAssertTrue(queue.sync { connection.hadKey })
            XCTAssertFalse(queue.sync { connection.isOffered })
        }
    }

    /// What opens an unsealed session under the name of a private PC is let
    /// go, and asked for a sealed one.
    func testNoneOpensAnUnsealedSessionUnderAPrivatePCsName() throws {
        openOlder(KnownPCs(privateNames: ["Studio"], oldKeys: [token: ["PC"]]))
        queue.sync { connection.sendFromApp(hello(token: token)) }
        _ = sent()
        queue.sync { connection.receive(FakeUDPHost.ack(nonce: 7, hostName: "studio", authToken: token)) }
        XCTAssertEqual(try heard(), [])
        let out = sent()
        XCTAssertEqual(App.parseControl(Data(try XCTUnwrap(out.first)))?.message, .bye(.userDisconnect))
        XCTAssertTrue(out.contains { $0[3] == CodeWire.askType })
        XCTAssertEqual(try stops(), .unanswered)
        _ = try heard()
        // Any other older PC: as before.
        openOlder(KnownPCs(privateNames: ["Another"], oldKeys: [token: ["Studio"]]))
        queue.sync { connection.sendFromApp(hello(token: token)) }
        queue.sync { connection.receive(FakeUDPHost.ack(nonce: 7, hostName: "Studio", authToken: Data(count: 16))) }
        XCTAssertEqual(try status(), .ok)
    }

    /// An older key speaks only for the PC it was saved for: any other name
    /// needs the person, by either way, and a private PC's name never gets a
    /// session.
    func testAnOlderKeySpeaksForNoOtherPC() throws {
        let known = KnownPCs(privateNames: ["Studio"], oldKeys: [token: ["PC"]])
        for isUSB in [false, true] {
            for (name, comes) in [("Another PC", PrivateConnection.Stop.newPC(nil, "Another PC")), ("STUDIO\u{2060}", .unanswered)] {
                for shown in isUSB ? [token] : [token, Data(count: 16)] {
                    open(to: nil, isUSB: isUSB, pc: isUSB ? .init() : older, known: known)
                    queue.sync { connection.sendFromApp(hello(token: token)) }
                    queue.sync { connection.receive(FakeUDPHost.ack(nonce: 7, hostName: name, authToken: shown)) }
                    XCTAssertEqual(try stops(), comes)
                    XCTAssertEqual(queue.sync { connection.turnedDown }, name, "for the screen")
                    XCTAssertEqual(try status(), .error)
                }
            }
        }
    }

    // MARK: - What anyone could say

    /// Somebody says first that they are here. A PC this iPad has a key for
    /// still has its turn.
    func testWhoAnswersFirstDoesntDecide() throws {
        let key = clientKey(1, 2)
        try hold(key)
        for known in [asPrivate, KnownPCs()] {
            open(to: nil, pc: KnownPCs.PC(names: ["PC"]), known: known)
            queue.sync { connection.sendFromApp(hello()) }
            let who = try who()
            queue.sync {
                connection.receive(here(who, as: id16(0xB7)))
                connection.receive(here(who))
            }
            let session = try take(key, id: 41)
            try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
            XCTAssertEqual(try status(), .ok)
            XCTAssertTrue(connection.isPrivate)
        }
    }

    /// Something names a PC this iPad has a key for, and doesn't show the key.
    /// That makes an unknown PC no private one: a second later it is met as an
    /// older one. A private one stays private, whoever is named.
    func testTheNameOfAKnownPCProvesNothing() throws {
        try hold(clientKey(1, 2))
        for says in [false, true] {
            open(to: nil)
            queue.sync { connection.sendFromApp(hello()) }
            let who = try who(), began = Date()
            queue.sync { connection.receive(here(who)) }
            if says {
                // It says that it doesn't have the key, too.
                let question = try question(about: clientKey(1, 2))
                queue.sync { connection.receive((try? answers(question, with: nil)) ?? Data()) }
            }
            XCTAssertEqual(try hello2().pairingCode, 0)
            XCTAssertLessThan(Date().timeIntervalSince(began), 2, "on a busy Mac")
            XCTAssertNil(hears())
            XCTAssertFalse(connection.isPrivate || connection.hadKey)
            XCTAssertNil(connection.hostId)
            queue.sync { connection.receive(unsealed(.unauthorized)) }
            XCTAssertEqual(try status(), .unauthorized)
            XCTAssertTrue(queue.sync { connection.codeIsOpen })
        }
        // The key does, and then it is private.
        open(to: nil)
        queue.sync { connection.sendFromApp(hello()) }
        let asked = try who()
        queue.sync { connection.receive(here(asked)) }
        let question = try question(about: clientKey(1, 2)), proof = try answers(question, with: clientKey(1, 2))
        queue.sync { connection.receive(proof) }
        XCTAssertTrue(queue.sync { connection.isPrivate })
        open(to: nil, pc: KnownPCs.PC(names: ["PC"]), known: asPrivate)
        queue.sync { connection.sendFromApp(hello()) }
        let who = try who()
        queue.sync { connection.receive(here(who)) }
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertEqual(sent().compactMap(unsealed), [])
        XCTAssertTrue(connection.isPrivate)
    }

    // MARK: - A PC this iPad doesn't know, over Wi-Fi

    private func unsealed(_ status: HelloStatus, nonce: UInt32 = 7, caps: UInt16 = 0) -> Data {
        App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
            status: status, acceptedVersion: 2, clientNonce: nonce, sessionId: status == .ok ? 9 : 0, heartbeatIntervalMs: 1000,
            reportIntervalMs: 500, livenessTimeoutMs: 3000, streamConfig: StreamConfig(), hostName: "PC", hostCaps: caps)))
    }

    /// The sealed question comes first and costs a PC with an older version
    /// this long, once. The person decides about the rest.
    func testAnUnknownPCIsAskedSealedFirstAndForLessThanASecond() throws {
        open(to: nil)
        let began = Date()
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertTrue(sent().allSatisfy { $0[3] == CodeWire.askType })
        // Nothing unsealed makes it shorter, or longer.
        queue.sync {
            connection.receive(unsealed(.unauthorized))
            connection.receive(turnedDown(accepted: 2, nonce: 7))
        }
        let next = try hello2()
        let took = Date().timeIntervalSince(began)
        XCTAssertGreaterThan(took, 0.7)
        XCTAssertLessThan(took, 1.5, "on a busy Mac")
        XCTAssertEqual([next.pairingCode, UInt32(next.protoMax)], [0, 2])
        XCTAssertEqual(next.authToken, Data(count: 16))

        // It asks for no code: one question.
        queue.sync { connection.receive(unsealed(.ok)) }
        XCTAssertEqual(hears(), .newPC(nil, "PC"))
        XCTAssertEqual(sent().compactMap { App.parseControl(Data($0))?.message }, [.bye(.userDisconnect)])
        XCTAssertEqual(try status(), .error)
        open(to: nil, decision: .openly("PC"))
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(try hello2().pairingCode, 0)
        queue.sync { connection.receive(unsealed(.ok)) }
        XCTAssertEqual(try status(), .ok)
        // The answer was for that PC only.
        open(to: nil, decision: .openly("Another"))
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(unsealed(.ok)) }
        XCTAssertEqual(hears(), .newPC(nil, "PC"))
        // An allowed one isn't asked about, nor waited for.
        open(to: nil, pc: KnownPCs.PC(names: ["PC"]), known: KnownPCs(allowedNames: ["PC"]))
        _ = try (sent(), heard())
        queue.sync { connection.sendFromApp(hello()) }
        XCTAssertEqual(sent().map { $0[3] }, [App.PacketType.hello2.rawValue])
        queue.sync { connection.receive(unsealed(.ok)) }
        XCTAssertEqual(try status(), .ok)
    }

    /// It asks for its code: the screen says that the code isn't sealed, and
    /// typing it there is the step.
    func testTheCodeOfAnOlderPCGoesOutOnceTheScreenSaysHow() throws {
        open(to: nil)
        queue.sync { connection.sendFromApp(hello()) }
        _ = try hello2()
        XCTAssertFalse(queue.sync { connection.codeIsOpen })
        queue.sync { connection.receive(unsealed(.unauthorized)) }
        XCTAssertEqual(try status(), .unauthorized)
        XCTAssertTrue(queue.sync { connection.codeIsOpen })
        XCTAssertFalse(queue.sync { connection.needsPairing })
        queue.sync { connection.sendFromApp(hello(nonce: 8, code: 4711)) }
        XCTAssertEqual(sent(), [[UInt8](hello(nonce: 8, code: 4711))])
        // A wrong one can be typed again.
        queue.sync { connection.receive(unsealed(.unauthorized, nonce: 8)) }
        XCTAssertEqual(try status(), .unauthorized)
        queue.sync { connection.sendFromApp(hello(nonce: 9, code: 4712)) }
        XCTAssertEqual(sent(), [[UInt8](hello(nonce: 9, code: 4712))])
        queue.sync { connection.receive(unsealed(.ok, nonce: 9)) }
        XCTAssertEqual(try status(), .ok)
    }

    /// A new PC that couldn't hear the first question gets it again as soon as
    /// it says that it has v3. Without an answer the code screen says how it is.
    func testAPCThatHasV3IsAskedSealedOnceMore() throws {
        for answers in [true, false] {
            open(to: nil)
            queue.sync { connection.sendFromApp(hello()) }
            _ = try hello2()
            queue.sync { connection.receive(unsealed(.unauthorized, caps: HelloAck.hostCapV3)) }
            XCTAssertEqual(try heard(), [])
            let who = try who()
            if answers {
                queue.sync { connection.receive(here(who)) }
                XCTAssertEqual(try status(), .unauthorized)
                XCTAssertFalse(queue.sync { connection.codeIsOpen })
                queue.sync { connection.sendFromApp(hello(nonce: 8, code: 4711)) }
                XCTAssertTrue(sent().allSatisfy { $0[3] == CodeWire.askType })
                // Quiet now, it is met as an older one at once.
                XCTAssertEqual(try hello2().clientNonce, 8)
            } else {
                XCTAssertEqual(try status(), .unauthorized)
                XCTAssertTrue(queue.sync { connection.codeIsOpen })
            }
        }
    }

    /// Scanning the code of an older PC is the person's step.
    func testAScannedCodeOfAnOlderPCNeedsNothingElse() throws {
        open(to: nil, pc: KnownPCs.PC(key: token, isScanned: true))
        queue.sync { connection.sendFromApp(hello(token: token)) }
        XCTAssertEqual(try hello2().authToken, token)
        queue.sync { connection.receive(FakeUDPHost.ack(nonce: 7, hostName: "PC", authToken: Data(17...32))) }
        XCTAssertEqual(try status(), .ok)
    }

    // MARK: - An older PC on the cable

    /// The iPad compares the key the PC shows, and never says one. Any PC it
    /// doesn't know needs a yes, whether or not the iPad has a private one.
    func testAnOlderPCOnTheCable() throws {
        let stranger = FakeUDPHost.ack(nonce: 7, hostName: "Any PC", authToken: Data(17...32))
        for known in [KnownPCs(), KnownPCs(oldKeys: [token: ["PC"]]), KnownPCs(privateNames: ["PC"], oldKeys: [token: ["PC"]])] {
            open(to: nil, isUSB: true, known: known)
            queue.sync { connection.sendFromApp(hello(code: 4711)) }
            queue.sync { connection.receive(stranger) }
            XCTAssertEqual(hears(), .newPC(nil, "Any PC"))
            XCTAssertEqual(queue.sync { connection.turnedDown }, "Any PC")
            let out = sent()
            XCTAssertFalse(out.contains { Data($0).range(of: token) != nil }, "the key")
            XCTAssertEqual(out.compactMap(unsealed).map(\.pairingCode), [0], "nor a code: the cable has no screen for it")
            XCTAssertEqual(App.parseControl(Data(try XCTUnwrap(out.last)))?.message, .bye(.userDisconnect))
            XCTAssertEqual(try status(), .error)
        }
        let openly = PrivateConnection.Decision.openly
        let ways: [(KnownPCs, PrivateConnection.Decision, Data)] = [
            (KnownPCs(oldKeys: [token: ["PC"]]), .none, FakeUDPHost.ack(nonce: 7, hostName: "PC", authToken: token)),
            (KnownPCs(), openly("Any PC"), stranger),
            (KnownPCs(allowedNames: ["PC"]), .none, FakeUDPHost.ack(nonce: 7, hostName: "PC", authToken: Data(count: 16))),
        ]
        for (known, decision, answer) in ways {
            open(to: nil, isUSB: true, known: known, decision: decision)
            queue.sync { connection.sendFromApp(hello()) }
            queue.sync { connection.receive(answer) }
            XCTAssertEqual(queue.sync { toApp }, [answer])
            _ = try heard()
        }
        open(to: nil, isUSB: true, decision: openly("PC"))
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(stranger) }
        XCTAssertEqual(hears(), .newPC(nil, "Any PC"), "yes was for another one")
        // A private PC's name, with a key this iPad doesn't have.
        open(to: nil, isUSB: true, known: KnownPCs(privateNames: ["any pc"]), decision: openly("Any PC"))
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(stranger) }
        XCTAssertEqual(hears(), .unanswered)
        // One that takes only sealed connections and offers none.
        open(to: nil, isUSB: true)
        queue.sync { connection.sendFromApp(hello()) }
        queue.sync { connection.receive(turnedDown(accepted: 3, nonce: 7)) }
        XCTAssertEqual(try status(), .error)
    }

    /// A 0.4 PC proves over the cable that it has this iPad's key. It pairs
    /// with that, and nobody is asked. The key itself never goes out.
    func testAPCOnTheCableProvesTheKeyAndPairsWithIt() throws {
        let other = Data(17...32), known = KnownPCs(oldKeys: [other: ["Laptop"], token: ["PC"]])
        open(to: nil, isUSB: true, known: known)
        queue.sync { connection.sendFromApp(hello()) }
        let out = sent()
        guard case .identify(let ask)? = App.parseControl(Data(try XCTUnwrap(out.first)))?.message else { return XCTFail("no question") }
        XCTAssertEqual(out.last, [UInt8](hello(protoMax: 3)), "and the first HELLO2 says nothing of a key")
        func proof(_ key: Data, _ addresses: [Data] = [], port: UInt16 = 0) -> Data {
            App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                nonce: ask.nonce, port: port, addresses: addresses, proof: MovedPC.proof(token: key, nonce: ask.nonce, port: port, addresses: addresses))))
        }
        queue.sync {
            connection.receive(proof(Data(count: 16)))
            connection.receive(proof(token, [Data([192, 0, 2, 10])], port: 9876))
            connection.receive(proof(token, [Data([192, 0, 2, 10])]))
        }
        XCTAssertEqual(sent(), [], "somebody's proof, or one from Wi-Fi")
        queue.sync { connection.receive(proof(token)) }
        let word = ProofQuestion.cableWord(token, clientNonce: 7)
        XCTAssertEqual(sent(), [[UInt8](hello(token: word, protoMax: 3))])
        // An offer that isn't bound to the key is none now.
        queue.sync { connection.receive(offer(withToken: false)) }
        XCTAssertEqual(sent(), [])
        queue.sync { connection.receive(offer(withToken: true)) }
        try pairAndConnect(invitation(token: token), clientKey(1, 2))
        XCTAssertFalse(queue.sync { toPC }.contains { Data($0).range(of: token) != nil || Data($0).range(of: other) != nil })
    }

    /// An older key pairs no PC under the name of another private one: over the
    /// cable the person says whether they know it, over Wi-Fi it needs a code.
    func testAnOlderKeyPairsNoPCUnderAPrivatePCsName() throws {
        let known = KnownPCs(privateNames: ["PC"], oldKeys: [token: ["Laptop"]])
        for isUSB in [false, true] {
            open(to: nil, isUSB: isUSB, pc: isUSB ? .init() : KnownPCs.PC(names: ["Laptop"], key: token), known: known)
            _ = sent()
            queue.sync { connection.sendFromApp(hello(token: token)) }
            if isUSB { try proveOverCable() }
            _ = sent()
            queue.sync { connection.receive(offer(withToken: true)) }
            let pairing = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation(token: token), key: clientKey(1, 2), hostName: "PC", sessionId: 5)
            queue.sync { connection.receive(Data(pairing.msg2)) }
            XCTAssertEqual(try stops(), isUSB ? .newPC(host, "PC") : .notRecognized(host))
            XCTAssertNil(try keys.load(hostId: host))
            XCTAssertNil(pairedWith)
        }
    }

    /// An older key pairs the PC it was saved for. One with any other name
    /// shows its code, and on the cable the person says yes to it.
    func testAnOlderKeyPairsOnlyThePCItWasSavedFor() throws {
        let known = KnownPCs(oldKeys: [token: ["Laptop"], Data(17...32): ["Living room"]])
        func offered(to name: String, isUSB: Bool, isScanned: Bool = false, _ decision: PrivateConnection.Decision = .none) throws {
            try keys.deleteAll()
            pairedWith = nil
            var pc = isUSB ? KnownPCs.PC() : KnownPCs.PC(names: ["Laptop"], key: token)
            pc.isScanned = isScanned
            open(to: nil, isUSB: isUSB, pc: pc, known: known, decision: decision)
            queue.sync { connection.sendFromApp(hello(token: token)) }
            if isUSB { try proveOverCable() }
            _ = sent()
            queue.sync { connection.receive(offer(withToken: true)) }
            let pairing = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation(token: token), key: clientKey(1, 2), hostName: name, sessionId: 5)
            queue.sync { connection.receive(Data(pairing.msg2)) }
        }
        for isUSB in [false, true] {
            for name in ["Living room", "A new name", ""] {
                try offered(to: name, isUSB: isUSB)
                XCTAssertEqual(try stops(), isUSB ? .newPC(host, name) : .notRecognized(host), name)
                XCTAssertNil(try keys.load(hostId: host), name)
                XCTAssertNil(pairedWith, name)
            }
            try offered(to: "laptop", isUSB: isUSB)
            XCTAssertEqual(pairedWith, "laptop")
        }
        try offered(to: "A new name", isUSB: true, .pair(host))
        XCTAssertEqual(pairedWith, "A new name", "the person said yes to it")
        try offered(to: "A new name", isUSB: false, isScanned: true)
        XCTAssertEqual(pairedWith, "A new name", "its code was scanned just now")
    }

    /// A PC this iPad has a key for gives its session a name. Another PC's name
    /// opens none until the person paired the two.
    func testASessionHasNoOtherPCsName() throws {
        let known = KnownPCs(pairings: ([host: ["PC"], id16(0xB1): ["Studio"]], [token: ["Laptop"]], ["PC", "Studio", "Laptop"]), recents: [])
        let key = clientKey(1, 2)
        for (isUSB, name) in [false, true].flatMap({ usb in ["Studio", "studio (2)", "Laptop", "PC", "A new name"].map { (usb, $0) } }) {
            for decision in [PrivateConnection.Decision.none] + (isUSB ? [.pair(host)] : []) {
                try hold(key)
                open(to: isUSB ? nil : host, isUSB: isUSB, known: known, decision: decision)
                queue.sync { connection.sendFromApp(hello()) }
                if isUSB { queue.sync { connection.receive(offer(withToken: false)) } }
                let session = try take(key, id: 41, name: name)
                try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
                let opens = ["PC", "A new name"].contains(name) || decision != .none
                XCTAssertEqual(queue.sync { connection.hasSession }, opens, name)
                XCTAssertEqual(try status(), opens ? .ok : .error, name)
                guard !opens else { continue }
                XCTAssertEqual(hears(), isUSB ? .newPC(host, name) : .notRecognized(host), name)
                XCTAssertEqual(try session.opener.open(XCTUnwrap(sent().last)).innerType, App.PacketType.bye.rawValue, "the PC hears that it's over")
                XCTAssertTrue(try XCTUnwrap(keys.load(hostId: host)).holds(key.devId), "its key stays")
            }
        }
        // The one that has the older PC's key is that PC.
        try hold(key)
        open(to: nil, pc: KnownPCs.PC(names: ["Laptop"], key: token), known: known)
        queue.sync { connection.sendFromApp(hello(token: token)) }
        queue.sync { connection.receive(offer(withToken: true)) }
        var session = try take(key, id: 41, name: "Laptop")
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        XCTAssertEqual(try status(), .ok)
        // The person scanned this one's code, whatever it is called.
        try keys.deleteAll()
        let scan = try XCTUnwrap(Invitation(qr: "eternaldisplay://192.0.2.10:9876?v=3&h=\(host)&n=\(id16(3))&s=\(id16(4))\(id16(5))&hv=0.4.0"))
        open(to: host, scan: scan, known: known)
        queue.sync { connection.sendFromApp(hello()) }
        let pc = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: scan, key: key, hostName: "Studio", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        let done = try pc.done(SlotStatus(held: [(key.devId, .pending)]))
        queue.sync { connection.receive(Data(done)) }
        session = try take(key, id: 42, name: "Studio")
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        XCTAssertEqual(try status(), .ok)
    }

    /// The PC on the cable proves that it has `token`.
    private func proveOverCable() throws {
        guard case .identify(let ask)? = App.parseControl(Data(try XCTUnwrap(sent().first)))?.message else { return XCTFail("no question") }
        queue.sync {
            connection.receive(App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                nonce: ask.nonce, port: 0, addresses: [], proof: MovedPC.proof(token: token, nonce: ask.nonce, port: 0, addresses: [])))))
        }
    }

    // MARK: - A locked PC on the cable

    private var isLocked: Data {
        App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
            status: .failed, acceptedVersion: 2, clientNonce: 7, sessionId: 0, heartbeatIntervalMs: 1000, reportIntervalMs: 500,
            livenessTimeoutMs: 3000, streamConfig: StreamConfig(), hostName: "PC", reason: "locked")))
    }

    /// It takes only iPads it knows. This one is asked for its key.
    func testALockedPCOnTheCableGoesOnWithTheKeyForIt() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open(to: nil, isUSB: true, known: KnownPCs(privateNames: ["PC"]))
        queue.sync { connection.sendFromApp(hello()) }
        _ = sent()
        queue.sync { connection.receive(isLocked) }
        let who = try who()
        XCTAssertEqual(try heard(), [], "the app hears nothing of it")
        queue.sync { connection.receive(here(who)) }
        let session = try take(key, id: 41)
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
        XCTAssertEqual(try status(), .ok)
        XCTAssertTrue(queue.sync { connection.hasSession && connection.isPrivate })
    }

    /// Without a key, or an answer, it is locked, and that's what the app
    /// hears. Once it is unlocked, its offer counts as before.
    func testALockedPCThatDoesntKnowThisIPadIsLocked() throws {
        for answers in [true, false] {
            open(to: nil, isUSB: true)
            queue.sync { connection.sendFromApp(hello()) }
            _ = sent()
            queue.sync { connection.receive(isLocked) }
            let who = try who()
            if answers { queue.sync { connection.receive(here(who)) } }
            let end = Date() + 20
            while queue.sync(execute: { toApp.isEmpty }), Date() < end { Thread.sleep(forTimeInterval: 0.01) }
            XCTAssertEqual(try heard(), [App.parseControl(isLocked)?.message].compactMap { $0 })
            XCTAssertFalse(queue.sync { connection.needsPairing || connection.isPrivate })
            _ = sent()
            queue.sync { connection.sendFromApp(hello()) }
            XCTAssertEqual(sent(), [[UInt8](hello(protoMax: 3))])
            queue.sync { connection.receive(isLocked) }
            XCTAssertEqual(try heard().count, 1, "it isn't asked again")
            queue.sync { connection.receive(offer(withToken: false)) }
            XCTAssertNoThrow(try TestPairing(msg1: XCTUnwrap(sent().last), invitation: invitation(), key: clientKey(1, 2), hostName: "PC", sessionId: 5))
        }
    }

    /// The PC says that it is locked before it hears that this iPad has its
    /// older key. The answer after that is the one that counts.
    func testALockedPCHearsOfTheOlderKeyFirst() throws {
        open(to: nil, isUSB: true, known: KnownPCs(oldKeys: [token: ["PC"]]))
        queue.sync { connection.sendFromApp(hello()) }
        try proveOverCable()
        XCTAssertEqual(sent(), [[UInt8](hello(token: ProofQuestion.cableWord(token, clientNonce: 7), protoMax: 3))])
        queue.sync { connection.receive(isLocked) }
        XCTAssertEqual(try heard(), [])
        XCTAssertEqual(sent(), [])
        queue.sync { connection.receive(offer(withToken: true)) }
        try pairAndConnect(invitation(token: token), clientKey(1, 2))
    }

    // MARK: -

    /// Something between the two hands the proof on without having the key:
    /// it can't use the offer that comes of it.
    func testAProofThatWasHandedOnPairsNobody() throws {
        open(to: nil, isUSB: true, known: KnownPCs(oldKeys: [token: ["PC"]]))
        queue.sync { connection.sendFromApp(hello()) }
        guard case .identify(let ask)? = App.parseControl(Data(try XCTUnwrap(sent().first)))?.message else { return XCTFail("no question") }
        queue.sync {
            connection.receive(App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                nonce: ask.nonce, port: 0, addresses: [], proof: MovedPC.proof(token: token, nonce: ask.nonce, port: 0, addresses: [])))))
            connection.receive(offer(withToken: true))
        }
        let msg1 = try XCTUnwrap(sent().last)
        XCTAssertThrowsError(try TestPairing(msg1: msg1, invitation: invitation(), key: clientKey(1, 2), hostName: "PC", sessionId: 5))
        XCTAssertNoThrow(try TestPairing(msg1: msg1, invitation: invitation(token: token), key: clientKey(1, 2), hostName: "PC", sessionId: 5))
    }

    // MARK: - What a PC says about a pairing

    /// Another key is in this iPad's place: it takes another, and nobody has
    /// to know. Once.
    func testAPlaceThatIsTakenIsLeft() throws {
        let scan = try XCTUnwrap(Invitation(qr: "eternaldisplay://192.0.2.10:9876?v=3&h=\(host)&n=\(id16(3))&s=\(id16(4))\(id16(5))&hv=0.4.0"))
        open(scan: scan)
        queue.sync { connection.sendFromApp(hello()) }
        let first = try TestPairing(msg1: XCTUnwrap(sent().last), invitation: scan, key: clientKey(1, 2), hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(first.msg2)) }
        _ = sent()
        let taken = try first.refused(PairingClient.refusedPlaceTaken)
        queue.sync { connection.receive(Data(taken)) }
        XCTAssertEqual(try heard(), [])
        let msg1 = try XCTUnwrap(sent().last)
        let second = try TestPairing(msg1: msg1, invitation: scan, key: clientKey(3, 4), hostName: "PC", sessionId: 6)
        XCTAssertNotEqual(second.slotId, first.slotId)
        XCTAssertEqual(try XCTUnwrap(keys.load(hostId: host)).slotId, second.slotId)
        queue.sync { connection.receive(Data(second.msg2)) }
        _ = sent()
        let again = try second.refused(PairingClient.refusedPlaceTaken)
        queue.sync { connection.receive(Data(again)) }
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .error)
        XCTAssertEqual(try XCTUnwrap(keys.load(hostId: host)).keys.count, 0)
    }

    /// The PC paired and then doesn't take the key: both sides say so.
    func testAPairingWithoutASessionSaysSo() throws {
        let key = clientKey(1, 2)
        open(to: nil)
        let (msg1, invitation, _) = try type(4711)
        let pc = try TestPairing(msg1: msg1, invitation: invitation, key: key, hostName: "PC", sessionId: 5)
        queue.sync { connection.receive(Data(pc.msg2)) }
        let done = try pc.done(SlotStatus(held: [(key.devId, .pending)]))
        queue.sync { connection.receive(Data(done)) }
        let session = try take(key, id: 42)
        try give(.refused(SlotStatus(tombstones: [key.devId])), session.sealer)
        XCTAssertEqual(try stops(), .notPaired)
    }

    /// A PC without a code on its screen says nothing about the typed one.
    func testAPCThatShowsNoCodeSaysSo() throws {
        open(to: nil)
        let (_, _, nonce) = try type(4711)
        queue.sync { connection.receive(answer(3, nonce: nonce, [4])) }
        XCTAssertEqual(try status(), .unauthorized)
        XCTAssertTrue(queue.sync { connection.showsNoCode })
        let again = try type(4712, nonce: 9)
        XCTAssertFalse(queue.sync { connection.showsNoCode })
        queue.sync { connection.receive(answer(3, nonce: again.nonce, [1])) }
        XCTAssertEqual(try status(), .unauthorized)
        XCTAssertFalse(queue.sync { connection.showsNoCode })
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
    /// With a `refusal`, one comes before each of its answers.
    private func type(_ code: UInt32, nonce: UInt32 = 8, refusal: UInt8? = nil) throws -> (msg1: [UInt8], invitation: Invitation, nonce: ArraySlice<UInt8>) {
        queue.sync { connection.sendFromApp(hello(nonce: nonce, code: code)) }
        let asked = try who()[17..<33], sid = Array(asked) + id16(0xC0).bytes
        let refuse = { [self] in if let refusal { connection.receive(answer(3, nonce: asked, [refusal])) } }
        queue.sync { refuse() }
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
        queue.sync { refuse() }
        queue.sync { connection.receive(answer(2, nonce: asked, nonceR.bytes + ours.point)) }
        let msg1 = try XCTUnwrap(sent().last)
        return (msg1, Invitation(method: .code, hostId: host, nonceR: nonceR, secret: SecretBytes(copying: secret), hostVersion: "0.4.0"), asked)
    }

    /// A PC that isn't known and goes quiet, or can't pair now, is met as an
    /// older one soon. The code stays here.
    func testACodeThatComesToNothingIsNoReasonToWait() throws {
        open(to: nil)
        queue.sync { connection.sendFromApp(hello(nonce: 8, code: 4711)) }
        let who = try who(), began = Date()
        queue.sync { connection.receive(here(who)) }
        XCTAssertEqual(try hello2().pairingCode, 0)
        XCTAssertLessThan(Date().timeIntervalSince(began), 3, "on a busy Mac")
        open(to: nil)
        _ = try type(4711)
        XCTAssertEqual(try hello2().pairingCode, 0, "no answer to the pairing")
        open(to: nil)
        let typed = try type(4711)
        queue.sync { connection.receive(answer(3, nonce: typed.nonce, [3])) }
        XCTAssertEqual(try hello2().pairingCode, 0)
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
        let began = Date()
        queue.sync { connection.receive(answer(3, nonce: sid, [1])) }
        while queue.sync(execute: { toApp.isEmpty }), Date() < began + 20 { Thread.sleep(forTimeInterval: 0.01) }
        XCTAssertLessThan(Date().timeIntervalSince(began), 1.5, "nobody waits long for that")
        guard case .helloAck(let ack)? = try heard().first else { return XCTFail("no answer") }
        XCTAssertEqual(ack.status, .unauthorized)
        XCTAssertEqual(ack.clientNonce, 8)
        let again = try type(4711, nonce: 9)
        XCTAssertNoThrow(try TestPairing(msg1: again.msg1, invitation: again.invitation, key: clientKey(1, 2), hostName: "PC", sessionId: 5))
        queue.sync { connection.receive(answer(3, nonce: again.nonce, [2])) }
        XCTAssertEqual(try status(), .rateLimited)
    }

    /// The PC's own answer counts, whatever says no before it.
    func testAPCPairsWhateverSaysNoBefore() throws {
        let key = clientKey(1, 2)
        for known in [KnownPCs(), asPrivate] {
            for why in [CodeRefusal.wrong, .closed].map(\.rawValue) {
                open(to: nil, pc: KnownPCs.PC(names: ["PC"]), known: known, decision: .pair(host))
                let (msg1, invitation, nonce) = try type(4711, refusal: why)
                queue.sync { connection.receive(answer(3, nonce: nonce, [why])) }
                let pc = try TestPairing(msg1: msg1, invitation: invitation, key: key, hostName: "PC", sessionId: 5)
                queue.sync { connection.receive(Data(pc.msg2)) }
                Thread.sleep(forTimeInterval: 1.1)
                XCTAssertEqual(try heard(), [])
                let done = try pc.done(SlotStatus(held: [(key.devId, .pending)]))
                _ = sent()
                queue.sync { connection.receive(Data(done)) }
                let session = try take(key, id: 41)
                try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), session.sealer)
                XCTAssertEqual(try status(), .ok)
                queue.sync { connection.stop() }
                try keys.delete(hostId: host)
            }
        }
    }

    /// A code typed on a screen that doesn't say so never goes out unsealed,
    /// whoever goes quiet then. A private PC isn't answering; an unknown one
    /// is met as an older one, whose screen says so.
    func testACodeTypedForASealedPairingStaysSealed() throws {
        let typed = hello(nonce: 8, code: 4711)
        let ways: [(String, isPrivate: Bool, () throws -> Void)] = [
            ("a private PC", true, { [self] in open(to: nil, pc: KnownPCs.PC(names: ["PC"]), known: asPrivate) }),
            ("the PC said who it is", false, { [self] in
                open(to: nil)
                queue.sync { connection.sendFromApp(hello()) }
                let who = try who()
                queue.sync { connection.receive(here(who)) }
                XCTAssertEqual(try status(), .unauthorized)
            }),
            ("the code comes first", false, { [self] in open(to: nil) }),
            ("the iPad has its key", true, { [self] in try hold(clientKey(1, 2)); open(to: host, decision: .pair(nil)) }),
        ]
        for (way, isPrivate, open) in ways {
            try open()
            queue.sync { connection.sendFromApp(typed) }
            _ = try who()
            queue.sync {
                connection.receive(unsealed(.unauthorized, nonce: 8))
                connection.receive(turnedDown(accepted: 2, nonce: 8))
            }
            guard !isPrivate else {
                XCTAssertEqual(try stops(), .unanswered, way)
                queue.sync { connection.sendFromApp(typed) }
                XCTAssertTrue(sent().allSatisfy { $0[3] == CodeWire.askType }, way)
                XCTAssertFalse(queue.sync { connection.codeIsOpen }, way)
                _ = try heard()
                continue
            }
            XCTAssertEqual(try hello2().pairingCode, 0, way)
            XCTAssertEqual(try heard(), [], way)
            // It may be asked sealed once more before the screen says how it is.
            queue.sync { connection.receive(unsealed(.unauthorized, nonce: 8)) }
            XCTAssertEqual(try status(), .unauthorized, way)
            XCTAssertTrue(queue.sync { connection.codeIsOpen && !connection.needsPairing }, way)
            queue.sync { connection.sendFromApp(typed) }
            XCTAssertEqual(try hello2().pairingCode, 0, "the app asks again: \(way)")
            // The PC never had the code, so a yes to it isn't one to the code.
            queue.sync { connection.receive(unsealed(.ok, nonce: 8)) }
            XCTAssertEqual(hears(), .newPC(nil, "PC"), way)
            queue.sync { connection.sendFromApp(hello(nonce: 9, code: 4711)) }
            XCTAssertEqual(try hello2().pairingCode, 4711, "typed where it says so: \(way)")
        }
    }

    private func turnedDown(accepted: UInt8, nonce: UInt32) -> Data {
        App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
            status: .versionUnsupported, acceptedVersion: accepted, clientNonce: nonce, sessionId: 0, heartbeatIntervalMs: 0,
            reportIntervalMs: 0, livenessTimeoutMs: 0, streamConfig: StreamConfig(), hostName: "PC")))
    }

    /// It takes this iPad's older key no more: it says who it is, and shows
    /// its code. If it doesn't, it is met as before.
    func testAPCThatTakesOnlySealedConnectionsAsksForItsCode() throws {
        for answers in [true, false] {
            openOlder()
            queue.sync { connection.sendFromApp(hello(token: token)) }
            queue.sync { connection.receive(turnedDown(accepted: 3, nonce: 7)) }
            XCTAssertEqual(try heard(), [])
            let who = try who()
            if answers {
                queue.sync { connection.receive(here(who)) }
                XCTAssertEqual(try status(), .unauthorized)
                XCTAssertTrue(queue.sync { connection.needsPairing && !connection.codeIsOpen })
            } else {
                // Those were anyone's words. An older PC's own answer counts,
                // whenever it comes.
                let next = try hello2()
                XCTAssertEqual(next.clientNonce, 7)
                XCTAssertEqual(next.authToken, token)
                // It is asked once more, and then as before.
                queue.sync { connection.receive(turnedDown(accepted: 3, nonce: 7)) }
                XCTAssertEqual(try hello2().authToken, token)
                queue.sync { connection.receive(turnedDown(accepted: 3, nonce: 7)) }
                XCTAssertEqual(try heard(), [])
                XCTAssertFalse(connection.isPrivate)
                queue.sync { connection.receive(unsealed(.ok)) }
                XCTAssertEqual(try status(), .ok)
            }
        }
    }

    /// The word of a PC from before v3 proves nothing: this iPad has a key.
    func testAnOlderPCsAnswerIsNoneToAKey() throws {
        try hold(clientKey(1, 2))
        open()
        queue.sync { connection.sendFromApp(hello()) }
        let nonce = try XCTUnwrap(sent().last)[18..<22].reversed().reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        queue.sync { connection.receive(turnedDown(accepted: 2, nonce: nonce)) }
        Thread.sleep(forTimeInterval: 1)
        XCTAssertNil(hears())
        XCTAssertEqual(try heard(), [])
        XCTAssertEqual(sent().compactMap(unsealed), [])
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
        let who = try who()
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

    func testWakeFactsBelongToThePairedComputer() throws {
        let key = clientKey(1, 2)
        try hold(key)
        let payload: [UInt8] = [3, 24, 192, 168, 1, 10, 2, 17, 34, 51, 68, 85]
        for features: UInt16 in [4, 4 | Hello2.featureWake] {
            open()
            var cards: [WakeCard] = []
            connection.onWake = { [host] id, card in
                XCTAssertEqual(id, host)
                cards.append(card)
            }
            queue.sync { connection.sendFromApp(hello(features: features)) }
            let pc = try take(key, id: 41)
            XCTAssertEqual(pc.hello.featureCaps, features)
            try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), pc.sealer)
            _ = try (sent(), heard())
            var disabled = payload
            disabled[0] = 0
            let clear = Array(repeating: UInt8(0), count: 12)
            for body in [payload, payload, [3], payload, disabled, disabled, clear, clear, payload] {
                let record = try pc.sealer.seal(innerType: 0x28, body: body)
                queue.sync { connection.receive(Data(record)) }
            }
            let changed = [Data(payload), Data(disabled), Data(clear), Data(payload)]
            XCTAssertEqual(queue.sync { cards.map(\.bytes) }, features == 4 ? [] : changed)
            XCTAssertEqual(try heard(), [])
        }
    }

    /// Sealed, both ways, and only with a PC that gave this iPad the right.
    func testAPrivateSessionCarriesTheCamera() throws {
        let key = clientKey(1, 2)
        try hold(key)
        for (rights, carries) in [([.screen, .controls, .camera], true), ([.screen, .controls], false)] as [(DeviceRights, Bool)] {
            open()
            var said: [[UInt8]] = []
            connection.onCamera = { said.append([$0] + $1) }
            queue.sync { connection.sendFromApp(hello()) }
            XCTAssertNil(queue.sync { connection.cameraWay })
            let pc = try take(key, id: 41, rights: rights)
            try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), pc.sealer)
            _ = try (sent(), heard())
            for kind: UInt8 in 0x5F...0x65 {
                let record = try pc.sealer.seal(innerType: kind, body: [1, 2])
                queue.sync { connection.receive(Data(record)) }
            }
            XCTAssertEqual(queue.sync { said }, carries ? (0x60...0x65).map { [$0, 1, 2] } : [])
            XCTAssertEqual(try heard(), [], "it is nothing else")

            let way = queue.sync { connection.cameraWay }
            XCTAssertEqual(way != nil, carries)
            way?(CameraMessage.state, Data([7, 8]))
            let out = sent()
            XCTAssertEqual(out.count, carries ? 1 : 0)
            for record in try out.map(pc.opener.open) {
                XCTAssertEqual(record.innerType, CameraMessage.state)
                XCTAssertEqual(record.body, [7, 8])
            }
            // While the link is full, only the pictures stay out.
            queue.sync { linkHasRoom = false }
            for kind in [CameraMessage.piece, CameraMessage.spare, CameraMessage.state] { way?(kind, Data([7])) }
            XCTAssertEqual(try sent().map { try pc.opener.open($0).innerType }, carries ? [CameraMessage.state] : [])
            queue.sync { linkHasRoom = true }
            way?(CameraMessage.piece, Data([7]))
            XCTAssertEqual(sent().count, carries ? 1 : 0)
            connection.stop()
            way?(CameraMessage.state, Data([9]))
            XCTAssertEqual(sent().count, 0)
        }
    }

    func testMicrophoneNeedsPrivateRightsAndAnActiveReceiver() throws {
        let key = clientKey(1, 2)
        try hold(key)
        for rights in [[.screen, .camera], [.screen], [.camera]] as [DeviceRights] {
            open()
            var offers = [Data]()
            connection.onCamera = { kind, body in
                XCTAssertEqual(kind, DisplayMic.capability)
                offers.append(body)
            }
            queue.sync { connection.sendFromApp(hello()) }
            let pc = try take(key, id: 41, rights: rights)
            try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), pc.sealer)
            _ = try (sent(), heard())
            let write = queue.sync { connection.cameraWay }
            let pcm = DisplayMic.payload(Data(repeating: 0, count: 882), sequence: 7)
            func offer(_ bytes: [UInt8]) throws {
                let record = try pc.sealer.seal(innerType: DisplayMic.capability, body: bytes)
                queue.sync { connection.receive(Data(record)) }
            }
            try offer([2, 1])
            write?(DisplayMic.pcm, pcm)
            XCTAssertTrue(sent().isEmpty)
            try offer([2, 1, 0, 0, 0, 0])
            write?(DisplayMic.pcm, pcm)
            let out = try sent().map(pc.opener.open)
            let carries = rights == [.screen, .camera]
            if carries {
                XCTAssertEqual(out.map { $0.innerType }, [DisplayMic.pcm])
                XCTAssertEqual(out.first?.body, Array(pcm))
            } else { XCTAssertTrue(out.isEmpty) }
            try offer([2, 0, 0, 0, 0, 0])
            write?(DisplayMic.pcm, pcm)
            write?(DisplayMic.ended, Data([1]))
            XCTAssertEqual(try sent().map { try pc.opener.open($0).innerType }, rights.contains(.camera) ? [DisplayMic.ended] : [])
            XCTAssertEqual(offers, carries ? [Data([2, 1, 0, 0, 0, 0]), Data([2, 0, 0, 0, 0, 0])] : [])
            XCTAssertTrue(try heard().isEmpty)
        }
    }

    func testOnlyWifiRepeatsTheOriginalMicrophoneStop() throws {
        let key = clientKey(1, 2)
        try hold(key)
        for wired in [false, true] {
            open(to: host, isUSB: wired)
            queue.sync { connection.sendFromApp(hello()) }
            let pc = try take(key, id: 41, rights: [.screen, .camera])
            try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), pc.sealer)
            let offer = try pc.sealer.seal(innerType: DisplayMic.capability, body: [2, 1, 0, 0, 0, 0])
            queue.sync { connection.receive(Data(offer)) }
            _ = sent()
            let write = try XCTUnwrap(queue.sync { connection.cameraWay })
            write(DisplayMic.ended, Data([1]))
            let stop = try XCTUnwrap(sent().first)
            // Start sharing again before the first retry. Even if the PC
            // missed Stop entirely, its counter precedes these samples.
            write(DisplayMic.pcm, DisplayMic.payload(Data(repeating: 7, count: 882), sequence: 8))
            let waitForCopies = expectation(description: "Wi-Fi retry window elapsed")
            queue.asyncAfter(deadline: .now() + .milliseconds(150)) { waitForCopies.fulfill() }
            wait(for: [waitForCopies], timeout: 3)
            let packets = sent()
            XCTAssertEqual(packets.filter { $0 == stop }.count, wired ? 0 : 2)
            let first = try pc.opener.open(stop)
            XCTAssertEqual(first.innerType, DisplayMic.ended)
            let newer = try packets.filter { $0 != stop }.map(pc.opener.open)
            XCTAssertEqual(newer.map(\.innerType), [DisplayMic.pcm])
            XCTAssertGreaterThan(try XCTUnwrap(newer.first?.counter), first.counter)
        }
    }

    /// The PC withdraws its offer, and an earlier one comes after that.
    func testALateOfferDoesNotMakeTheMicrophoneAvailableAgain() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open()
        var offers = [Data]()
        connection.onCamera = { offers.append($1) }
        queue.sync { connection.sendFromApp(hello()) }
        let pc = try take(key, id: 41, rights: [.screen, .camera])
        let early = try pc.sealer.seal(innerType: DisplayMic.capability, body: [2, 1, 0, 0, 0, 0])
        let late = try pc.sealer.seal(innerType: DisplayMic.capability, body: [2, 0, 0, 0, 0, 0])
        queue.sync {
            connection.receive(Data(late))
            connection.receive(Data(early))
        }
        XCTAssertEqual(offers, [Data([2, 0, 0, 0, 0, 0])])
        _ = sent()
        let write = queue.sync { connection.cameraWay }
        write?(DisplayMic.pcm, DisplayMic.payload(Data(repeating: 0, count: 882), sequence: 0))
        XCTAssertTrue(sent().isEmpty)
    }

    func testTheMicrophoneIsAnnouncedUntilThePCOffersToTakeIt() throws {
        let key = clientKey(1, 2)
        try hold(key)
        for rights in [[.screen, .camera], [.screen], [.camera]] as [DeviceRights] {
            open()
            queue.sync { connection.sendFromApp(hello()) }
            let pc = try take(key, id: 41, rights: rights)
            queue.sync { connection.announcesMicrophone = true }
            try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), pc.sealer)
            func announcements(for seconds: TimeInterval) throws -> Int {
                Thread.sleep(forTimeInterval: seconds)
                return try sent().map(pc.opener.open).filter { $0.innerType == DisplayMic.capable && $0.body == [2] }.count
            }
            guard rights == [.screen, .camera] else {
                XCTAssertEqual(try announcements(for: 0.5), 0)
                continue
            }
            XCTAssertGreaterThanOrEqual(try announcements(for: 1.6), 1)
            let offer = try pc.sealer.seal(innerType: DisplayMic.capability, body: [2, 0, 0, 0, 0, 0])
            queue.sync { connection.receive(Data(offer)) }
            _ = sent()
            XCTAssertEqual(try announcements(for: 1.3), 0)
        }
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
        let first = try take(key, id: 41, rights: [.screen, .camera])
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), first.sealer)
        let camera = try XCTUnwrap(queue.sync { connection.cameraWay })
        XCTAssertEqual(renewals, 0)
        try give(.pong(WirePong(t1Us: 1, t2Us: 1, t3Us: 1)), first.sealer)
        let before = try XCTUnwrap(toApp.last.flatMap(App.parseControl)).header
        _ = try heard()
        // Quiet for as long as the PC said, the iPad starts over by itself.
        let deadline = Date().addingTimeInterval(30)
        _ = sent()
        while queue.sync(execute: { toPC.isEmpty }), Date() < deadline { Thread.sleep(forTimeInterval: 0.02) }
        let second = try queue.sync { try TestResponder(msg1: XCTUnwrap(toPC.last), kDev: key.kDev, hostId: host) }
        let (msg2, session) = second.writeMsg2(.accept(accept(77, rights: [.screen, .camera])))
        let (sealer, opener) = try XCTUnwrap(session).responder(sessionId: 77)
        queue.sync { connection.receive(Data(msg2)) }
        try give(.pong(WirePong(t1Us: 2, t2Us: 2, t3Us: 2)), sealer)
        let datagram = try XCTUnwrap(queue.sync { toApp.last })
        let (after, message) = try XCTUnwrap(App.parseControl(datagram))
        XCTAssertEqual(message, .pong(WirePong(t1Us: 2, t2Us: 2, t3Us: 2)))
        XCTAssertEqual(after.sessionId, 41)
        XCTAssertGreaterThan(after.msgSeq, before.msgSeq)
        XCTAssertEqual(renewals, 1)
        // So does a running camera.
        _ = sent()
        camera(CameraMessage.state, Data([7]))
        XCTAssertEqual(try sent().map { try opener.open($0).body }, [[7]])
    }

    /// The same app connection can be renewed under a narrower set of rights.
    /// Neither the tap nor a queued packet can rely on the previous grant.
    func testLosingMicrophoneRightsOnRenewalWithdrawsTheOfferImmediately() throws {
        let key = clientKey(1, 2)
        try hold(key)
        open()
        var offers = [Data]()
        connection.onCamera = { kind, body in if kind == DisplayMic.capability { offers.append(body) } }
        queue.sync { connection.sendFromApp(hello()) }
        let first = try take(key, id: 41, rights: [.screen, .camera])
        try give(.confirmAck(SlotStatus(held: [(key.devId, .active)])), first.sealer)
        let send = try XCTUnwrap(queue.sync { connection.cameraWay })
        let offer = try first.sealer.seal(innerType: DisplayMic.capability, body: [2, 1, 0, 0, 0, 0])
        queue.sync { connection.receive(Data(offer)) }
        XCTAssertEqual(offers, [Data([2, 1, 0, 0, 0, 0])])
        _ = sent()
        let deadline = Date().addingTimeInterval(30)
        while queue.sync(execute: { toPC.isEmpty }), Date() < deadline { Thread.sleep(forTimeInterval: 0.02) }
        let second = try queue.sync { try TestResponder(msg1: XCTUnwrap(toPC.last), kDev: key.kDev, hostId: host) }
        let (msg2, session) = second.writeMsg2(.accept(accept(77, rights: [.screen])))
        let (sealer, opener) = try XCTUnwrap(session).responder(sessionId: 77)
        queue.sync { connection.receive(Data(msg2)) }
        try give(.pong(WirePong(t1Us: 2, t2Us: 2, t3Us: 2)), sealer)
        XCTAssertEqual(offers, [Data([2, 1, 0, 0, 0, 0]), Data([2, 0, 0, 0, 0, 0])])
        _ = sent()
        send(DisplayMic.pcm, DisplayMic.payload(Data(repeating: 42, count: 882), sequence: 1))
        XCTAssertFalse(try sent().map(opener.open).contains { $0.innerType == DisplayMic.pcm })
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
        XCTAssertEqual(hears(), .unreadable, "and the person is told what is in the way")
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

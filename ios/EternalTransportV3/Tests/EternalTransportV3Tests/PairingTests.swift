import CryptoKit
import XCTest
@testable import EternalTransportV3

/// QR pairing: the Rust side's vectors (`pairing_golden.txt`), then the
/// client's steps and retries.
final class PairingTests: XCTestCase {
    let t0: Duration = .seconds(50)

    private func text(_ bytes: [UInt8]) -> String { String(decoding: bytes, as: UTF8.self) }

    private func client(_ v: Vectors) throws -> PairingClient {
        try PairingClient(
            now: t0, invitation: XCTUnwrap(Invitation(qr: text(v["qr.with_token"]))), slotId: v.id("input.slot_id"),
            version: text(v["input.ipad_version"]), deviceName: "Test iPad", rights: [.screen, .controls],
            listenPort: le16(v["input.listen_port"], 0), random: SeededRandom(le64(v["input.random_seed"], 0)),
            ephemeral: ephemeral(v["input.init_ephemeral"]))
    }

    private func sent(_ outputs: [PairingOutput]) -> [[UInt8]] {
        outputs.compactMap { if case .send(let datagram) = $0 { return datagram } else { return nil } }
    }

    func testTranscript() throws {
        let v = try Vectors("pairing_golden.txt")
        for name in ["qr.with_token", "qr.without_token", "qr.later_fields"] {
            let qr = try XCTUnwrap(Invitation(qr: text(v[name])), name)
            XCTAssertEqual(qr.hostId, v.id("input.host_id"))
            XCTAssertEqual(qr.nonceR, v.id("input.nonce_r"))
            XCTAssertEqual(bytes(qr.secret), v["input.secret"])
            XCTAssertEqual(qr.hostVersion, "0.4.0")
            XCTAssertFalse("\(qr)".contains(hex(v["input.secret"])))
        }
        for name in v.names(withPrefix: "reject_qr.") {
            XCTAssertNil(Invitation(qr: text(v[name])), name)
        }
        XCTAssertNil(Invitation(qr: "eternaldisplay://192.168.1.5:47700"))

        let qr = try XCTUnwrap(Invitation(qr: text(v["qr.with_token"])))
        var nonceI = [UInt8](repeating: 0, count: 16)
        SeededRandom(le64(v["input.random_seed"], 0)).fill(&nonceI)
        let ctx = PairingClient.context(version: text(v["input.ipad_version"]), invitation: qr, slotId: v.id("input.slot_id"), nonceI: nonceI)
        XCTAssertEqual(hex(ctx), hex(v["ctx"]))
        let psk = PairingClient.psk(secret: qr.secret, context: ctx)
        XCTAssertEqual(hex(bytes(psk)), hex(v["psk"]))
        XCTAssertEqual(Cookie.pairingKey(psk: psk), SymmetricKey(data: v["cookie_key"]))
        XCTAssertEqual(v["input.hello_payload"], [9] + Array("Test iPad".utf8) + [3])

        let offered = try XCTUnwrap(Invitation(offerFrom: qr.hostId, nonceR: qr.nonceR, secret: v["input.secret"], hostVersion: "0.4.0",
                                               token: v["offer.token"]))
        XCTAssertEqual(hex(bytes(offered.secret)), hex(v["offer.secret"]))
        XCTAssertEqual(hex(PairingClient.context(version: text(v["input.ipad_version"]), invitation: offered, slotId: v.id("input.slot_id"),
                                                 nonceI: nonceI)), hex(v["offer.ctx"]))
        XCTAssertEqual(try bytes(XCTUnwrap(Invitation(offerFrom: qr.hostId, nonceR: qr.nonceR, secret: v["input.secret"],
                                                      hostVersion: "0.4.0", token: nil)).secret), v["input.secret"])

        // Message 1, then again with the cookie.
        let ipad = try client(v)
        XCTAssertEqual(hex(ipad.message1), hex(v["msg1"]))
        XCTAssertEqual(sent(ipad.handleDatagram(now: t0, datagram: v["cookie_reply"])).map(hex), [hex(v["msg1_with_cookie"])])

        // Message 2: the key to store.
        let stored = ipad.handleDatagram(now: t0, datagram: v["msg2"])
        guard case .store(let key, let hostName, let rights)? = stored.first, stored.count == 1 else { return XCTFail("\(stored)") }
        var accept = v["input.accept_payload"][4...]
        XCTAssertEqual(key.devId.bytes, Array(accept.prefix(16)))
        accept = accept.dropFirst(16)
        XCTAssertEqual(bytes(key.kDev), Array(accept.prefix(32)))
        XCTAssertEqual(hostName, "Test PC")
        XCTAssertEqual(rights, [.screen, .controls])

        // The confirm; and, from a second run, the other records.
        XCTAssertEqual(sent(ipad.stored(now: t0, replace: nil)).map(hex), [hex(v["record.confirm"])])
        let old = try XCTUnwrap(ClientKey(devId: v.id("input.old_dev_id"), kDev: v.secret("input.old_k_dev")))
        let again = try client(v)
        _ = again.handleDatagram(now: t0, datagram: v["msg2"])
        _ = again.stored(now: t0, replace: old) // counter 0
        XCTAssertEqual(sent(again.poll(now: t0 + ms(100))).map(hex), [hex(v["record.confirm_replace"])])
        let aborted = try client(v)
        _ = aborted.handleDatagram(now: t0, datagram: v["msg2"])
        let abort = try XCTUnwrap(sent(aborted.couldNotStore()).first)
        XCTAssertEqual(abort.count, v["record.abort"].count)

        // The two answers.
        let done = ipad.handleDatagram(now: t0, datagram: v["record.done"])
        guard case .paired(let status)? = done.first else { return XCTFail("\(done)") }
        XCTAssertEqual(status.held.map(\.devId), [key.devId, old.devId])
        XCTAssertEqual(status.state(of: key.devId), .pending)
        XCTAssertEqual(status.state(of: old.devId), .active)
        XCTAssertEqual(status.tombstones.count, 1)
        let refused = again.handleDatagram(now: t0, datagram: v["record.refused"])
        guard case .refused(PairingClient.refusedTooMany)? = refused.first else { return XCTFail("\(refused)") }

        // The keys both sides have, and the abort under its own counter.
        let noise = try NoiseInitiator(psk: psk, prologue: ctx, payload: v["input.hello_payload"], ephemeral: ephemeral(v["input.init_ephemeral"]))
        let keys = try noise.read(try Wire.parsePairMsg2(.qr, v["msg2"])).keys
        XCTAssertEqual(hex(keys.handshakeHash), hex(v["handshake_hash"]))
        let (sealer, _) = keys.initiator(sessionId: le32(v["input.accept_payload"], 0))
        sealer.skip(to: 2)
        XCTAssertEqual(hex(try sealer.seal(innerType: PairMessage.innerAbort, body: [])), hex(v["record.abort"]))

        XCTAssertTrue(old.proves(v["identity.proof"], of: v["identity.message"]))
        XCTAssertFalse(old.proves(v["identity.proof"], of: v["identity.message"] + [0]))
        XCTAssertFalse(key.proves(v["identity.proof"], of: v["identity.message"]))
        XCTAssertEqual(v.unused, [])
    }

    /// The session cookie's vectors, from a script of their own.
    func testCookieVectors() throws {
        let v = try Vectors("cookie_vectors.txt")
        let s = try Vectors("session_golden.txt")
        let key = try XCTUnwrap(ClientKey(devId: s.id("input.dev_id"), kDev: s.secret("input.k_dev")))
        XCTAssertEqual(Cookie.sessionKey(key), SymmetricKey(data: v["key.session"]))
        XCTAssertEqual(Cookie.pairingKey(psk: v.secret("input.pair_psk")), SymmetricKey(data: v["key.pairing"]))
        XCTAssertEqual(Array(SHA256.hash(data: s["msg1"])), v["msg1.digest"])
        for (name, tag, secret) in [("reply.session", V3.extSession, "key.session"), ("reply.pairing", V3.extPairQR, "key.pairing")] {
            let reply = try Cookie.Reply.parse(v[name])
            XCTAssertEqual(reply.tag, tag)
            XCTAssertEqual(Cookie.open(reply, key: SymmetricKey(data: v[secret]), msg1: s["msg1"]), v["cookie.v4"])
        }
        XCTAssertEqual(hex(Cookie.attach(v["cookie.v4"], to: s["msg1"])), hex(v["msg1.with_cookie"]))
        XCTAssertEqual(Array(v["msg1.with_cookie"].suffix(16)), v["msg1.mac2"])
        // The rest is how the host makes a cookie; the iPad never does.
        XCTAssertEqual(v.unused, ["cookie.pair_v4", "cookie.v6", "input.address_v4", "input.address_v6",
                                  "input.nonce_pair", "input.nonce_r", "input.nonce_session", "input.secret"])
    }

    func testMessage1IsRetriedThenThePairingEnds() throws {
        let v = try Vectors("pairing_golden.txt")
        let ipad = try client(v)
        var retries = 0
        for step in stride(from: 10, to: 10_000, by: 10) {
            for datagram in sent(ipad.poll(now: t0 + ms(step))) {
                XCTAssertEqual(datagram, v["msg1"])
                XCTAssertEqual(step % 250, 0)
                retries += 1
            }
        }
        XCTAssertEqual(retries, 39)
        guard case .unanswered(stored: false)? = ipad.poll(now: t0 + .seconds(10)).first else { return XCTFail("still trying") }
        XCTAssertTrue(ipad.poll(now: t0 + .seconds(11)).isEmpty)
        XCTAssertTrue(ipad.handleDatagram(now: t0 + .seconds(11), datagram: v["msg2"]).isEmpty, "too late")
    }

    func testAnotherCookieWaitsForTheNextRetry() throws {
        let v = try Vectors("pairing_golden.txt")
        let ipad = try client(v)
        XCTAssertEqual(sent(ipad.handleDatagram(now: t0 + ms(50), datagram: v["cookie_reply"])).count, 1)
        let newer = [UInt8](repeating: 0x99, count: 16)
        let reply = cookieReply(tag: V3.extPairQR, newer, key: SymmetricKey(data: v["cookie_key"]), msg1: v["msg1"])
        XCTAssertTrue(ipad.handleDatagram(now: t0 + ms(60), datagram: reply).isEmpty)
        XCTAssertTrue(ipad.poll(now: t0 + ms(299)).isEmpty)
        XCTAssertEqual(sent(ipad.poll(now: t0 + ms(300))), [Cookie.attach(newer, to: v["msg1"])])
    }

    func testTheConfirmWaitsForTheKeyToBeStoredAndIsRetried() throws {
        let v = try Vectors("pairing_golden.txt")
        let ipad = try client(v)
        _ = ipad.handleDatagram(now: t0, datagram: v["msg2"])
        XCTAssertTrue(ipad.poll(now: t0 + .seconds(20)).isEmpty, "nothing goes out before the key is stored")
        XCTAssertTrue(ipad.handleDatagram(now: t0, datagram: v["msg2"]).isEmpty)
        let from = t0 + .seconds(20)
        var records = sent(ipad.stored(now: from, replace: nil))
        for step in stride(from: 10, to: 10_000, by: 10) {
            records += sent(ipad.poll(now: from + ms(step)))
        }
        XCTAssertEqual(records.count, 100)
        XCTAssertEqual(try records.map { try RecordHeader.parse($0).counter }, Array(0..<100), "a new record each time")
        guard case .unanswered(stored: true)? = ipad.poll(now: from + .seconds(10)).first else { return XCTFail("still trying") }
    }

    func testDamagedAnswersChangeNothing() throws {
        let v = try Vectors("pairing_golden.txt")
        let ipad = try client(v)
        for at in v["msg2"].indices {
            var bad = v["msg2"]
            bad[at] ^= 1
            XCTAssertTrue(ipad.handleDatagram(now: t0, datagram: bad).isEmpty, "byte \(at)")
        }
        XCTAssertEqual(ipad.handleDatagram(now: t0, datagram: v["msg2"]).count, 1)
        _ = ipad.stored(now: t0, replace: nil)
        for at in v["record.done"].indices {
            var bad = v["record.done"]
            bad[at] ^= 1
            XCTAssertTrue(ipad.handleDatagram(now: t0, datagram: bad).isEmpty, "byte \(at)")
        }
        XCTAssertEqual(ipad.handleDatagram(now: t0, datagram: v["record.done"]).count, 1)
    }

    func testAVersionTheHostWouldNotReadStartsNoPairing() throws {
        let v = try Vectors("pairing_golden.txt")
        let qr = try XCTUnwrap(Invitation(qr: text(v["qr.with_token"])))
        for version in ["", "0.4 beta", String(repeating: "1", count: 33)] {
            XCTAssertThrowsError(try PairingClient(now: t0, invitation: qr, slotId: id16(1), version: version, deviceName: "",
                                                   rights: .screen, listenPort: 1))
        }
    }
}

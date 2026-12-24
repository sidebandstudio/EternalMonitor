import CryptoKit
import XCTest
@testable import EternalTransportV3

/// Pairing with a typed code: the CPace draft's vectors, the Rust side's
/// (`code_golden.txt`), then the exchange's steps and retries.
final class CodePairingTests: XCTestCase {
    private let t0: Duration = .seconds(50)
    private let sid = "7e4b4791d6a8ef019b936c79fb7f2c57"

    private func text(_ bytes: [UInt8]) -> String { String(decoding: bytes, as: UTF8.self) }

    private func isk(_ share: CPace.Share, _ point: [UInt8], _ sid: [UInt8], _ said: [UInt8]) throws -> String {
        hex(bytes(try XCTUnwrap(share.isk(theirs: point, sid: sid, transcript: said))))
    }

    /// Appendix B.1.1 to B.1.5.
    func testTheDraftsExchange() throws {
        let sid = try unhex(sid)
        let g = CPace.generator(prs: Array("Password".utf8), ci: Array("\u{0b}A_initiator\u{0b}B_responder".utf8), sid: sid)
        XCTAssertEqual(hex(g), "d04bf6d41f6a289632a2e929fa29bebd51092512a7829fdde7d314b62f05a73f")
        let a = try CPace.Share(generator: g, secret: unhex("21b4f4bd9e64ed355c3eb676a28ebedaf6d8f17bdc365995b319097153044080"))
        XCTAssertEqual(hex(a.point), "1d13c89278cdadd826f6d8d7f887701430f8380ddc17611cdd6dc989ce0c9f32")
        let b = try CPace.Share(generator: g, secret: unhex("848b0779ff415f0af4ea14df9dd1d3c29ac41d836c7808896c4eba19c51ac40a"))
        XCTAssertEqual(hex(b.point), "248cccf6d5cdc3646f0ad593f9e6cef4e69d4945f8372e623512ecea32185623")
        let said = CPace.transcript(ya: a.point, ada: Array("ADa".utf8), yb: b.point, adb: Array("ADb".utf8))
        let key = "6e19b875f7a561d6b3ca3dbb9ef42ac55de3e717881018204b8922b4d5e53bb2aa82c300bea7b65d2b671da71922ddf6472301b79bc270adfa8bf413285f2263"
        XCTAssertEqual(try isk(a, b.point, sid, said), key)
        XCTAssertEqual(try isk(b, a.point, sid, said), key)
    }

    /// Appendix B.1.10: points of low order, and the same with bit 255 set.
    func testTheDraftsLowOrderPoints() throws {
        let scalar = try unhex("af46e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449aff")
        let g = CPace.generator(prs: [1], ci: [], sid: [])
        let share = try CPace.Share(generator: g, secret: scalar)
        for point in [
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0100000000000000000000000000000000000000000000000000000000000000",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
            "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
            "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        ] {
            XCTAssertNil(share.isk(theirs: try unhex(point), sid: [], transcript: []), point)
            XCTAssertThrowsError(try CPace.Share(generator: unhex(point), secret: scalar), point)
        }
        for (point, result) in [
            ("daffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", "d8e2c776bbacd510d09fd9278b7edcd25fc5ae9adfba3b6e040e8d3b71b21806"),
            ("dbffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", "c85c655ebe8be44ba9c0ffde69f2fe10194458d137f09bbff725ce58803cdb38"),
            ("d9ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", "db64dafa9b8fdd136914e61461935fe92aa372cb056314e1231bc4ec12417456"),
            ("cdeb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b880", "e062dcd5376d58297be2618c7498f55baa07d7e03184e8aada20bca28888bf7a"),
            ("4c9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f11d7", "993c6ad11c4c29da9a56f7691fd0ff8d732e49de6250b6c2e80003ff4629a175"),
        ] {
            XCTAssertEqual(hex(try CPace.Share(generator: unhex(point), secret: scalar).point), result)
        }
    }

    func testTheFieldReducesAndInverts() {
        func small(_ n: UInt8) -> [UInt8] { [n] + [UInt8](repeating: 0, count: 31) }
        for n in UInt8(0)..<19 {
            XCTAssertEqual(FieldElement(FieldElement.power(0xED + n, 0x7F)).bytes, small(n))
        }
        let one = FieldElement.one
        let minusOne = -one
        XCTAssertEqual(minusOne.bytes, FieldElement.power(0xEC, 0x7F))
        XCTAssertEqual((minusOne * minusOne).bytes, small(1))
        XCTAssertEqual((minusOne + one).bytes, small(0))
        XCTAssertEqual(minusOne.toThe(FieldElement.isSquare).bytes, small(1))
        XCTAssertEqual((one + one).toThe(FieldElement.isSquare).bytes, minusOne.bytes)
        var x = FieldElement(FieldElement.power(0x5A, 0x31))
        for _ in 0..<50 {
            XCTAssertEqual((x * x.toThe(FieldElement.invert)).bytes, small(1))
            x = x * x + minusOne
        }
    }

    private func exchange(_ v: Vectors) throws -> CodeExchange {
        try CodeExchange(now: t0, code: le32(v["input.code"], 0), version: text(v["input.ipad_version"]),
                         random: SeededRandom(le64(v["input.random_seed"], 0)))
    }

    /// Feeds one of the PC's answers.
    private func hear(_ exchange: CodeExchange, _ v: Vectors, _ name: String) -> [CodeOutput] {
        exchange.handleDatagram(now: t0, datagram: v[name]) {
            XCTAssertEqual($0, v.id("input.host_id"))
            return v.id("input.slot_id")
        }
    }

    func testTranscript() throws {
        let v = try Vectors("code_golden.txt")
        let ipad = try exchange(v)
        XCTAssertEqual(hex(ipad.message), hex(v["ask.who"]))
        XCTAssertTrue(hear(ipad, v, "answer.share").isEmpty, "not its turn")
        guard case .send(let ask)? = hear(ipad, v, "answer.here").first else { return XCTFail("the PC is there") }
        XCTAssertEqual(hex(ask), hex(v["ask.share"]))
        XCTAssertTrue(hear(ipad, v, "answer.here").isEmpty)
        guard case .agreed(let invitation)? = hear(ipad, v, "answer.share").first else { return XCTFail("a share came back") }
        XCTAssertEqual(invitation.hostId, v.id("input.host_id"))
        XCTAssertEqual(invitation.nonceR, v.id("nonce_r"))
        XCTAssertEqual(hex(bytes(invitation.secret)), hex(v["secret"]))
        let ctx = PairingClient.context(version: text(v["input.ipad_version"]), invitation: invitation, slotId: v.id("input.slot_id"),
                                        nonceI: v["input.nonce_i"])
        XCTAssertEqual(hex(ctx), hex(v["ctx"]))
        XCTAssertEqual(hex(bytes(PairingClient.psk(secret: invitation.secret, context: ctx))), hex(v["psk"]))
        XCTAssertTrue(ipad.poll(now: t0 + .seconds(60)).isEmpty, "the pairing's turn")
        XCTAssertTrue(hear(ipad, v, "answer.wrong").isEmpty)
        XCTAssertTrue(ipad.poll(now: t0 + .milliseconds(990)).isEmpty, "the PC may still pair")
        guard case .refused(.wrong)? = ipad.poll(now: t0 + .seconds(1)).first else { return XCTFail("the code was wrong") }
        XCTAssertTrue(ipad.poll(now: t0 + .seconds(3)).isEmpty, "once")
    }

    /// The PC's own answer counts, whatever came before it.
    func testAnAnswerCountsMoreThanARefusal() throws {
        let v = try Vectors("code_golden.txt")
        let ipad = try exchange(v)
        XCTAssertTrue(hear(ipad, v, "answer.closed").isEmpty)
        guard case .send? = hear(ipad, v, "answer.here").first else { return XCTFail("the PC is there") }
        XCTAssertFalse(ipad.poll(now: t0 + .seconds(2)).contains { if case .refused = $0 { true } else { false } })
        XCTAssertTrue(hear(ipad, v, "answer.wrong").isEmpty)
        guard case .agreed? = hear(ipad, v, "answer.share").first else { return XCTFail("a share came back") }
        XCTAssertTrue(ipad.poll(now: t0 + .seconds(60)).isEmpty)
    }

    func testRefusalsAndAnswersToAnotherAsk() throws {
        let v = try Vectors("code_golden.txt")
        for (name, why) in [("answer.paused", CodeRefusal.paused), ("answer.closed", .closed), ("answer.not_shown", .notShown)] {
            let ipad = try exchange(v)
            XCTAssertTrue(hear(ipad, v, name).isEmpty)
            guard case .refused(let heard)? = ipad.poll(now: t0 + .seconds(1)).first else { return XCTFail(name) }
            XCTAssertEqual(heard, why)
            let other = try CodeExchange(now: t0, code: 1, version: "0.4.0")
            XCTAssertTrue(hear(other, v, name).isEmpty)
            XCTAssertTrue(hear(try exchange(v), v, "ask.who").isEmpty)
            for length in 0..<v[name].count {
                XCTAssertTrue(try exchange(v).handleDatagram(now: t0, datagram: Array(v[name].prefix(length)), slotId: { $0 }).isEmpty)
            }
        }
    }

    func testItAsksUntilTheWindowEnds() throws {
        let v = try Vectors("code_golden.txt")
        let ipad = try exchange(v)
        XCTAssertTrue(ipad.poll(now: t0 + .milliseconds(100)).isEmpty)
        guard case .send(let again)? = ipad.poll(now: t0 + .milliseconds(150)).first else { return XCTFail("it asks again") }
        XCTAssertEqual(again, ipad.message)
        guard case .unanswered(found: false)? = ipad.poll(now: t0 + .milliseconds(1750)).first else { return XCTFail("nobody is there") }
        XCTAssertTrue(hear(ipad, v, "answer.here").isEmpty, "over")

        let found = try exchange(v)
        XCTAssertEqual(hear(found, v, "answer.here").count, 1)
        guard case .unanswered(found: true)? = found.poll(now: t0 + .seconds(5)).first else { return XCTFail("it went quiet") }
        let locked = try exchange(v)
        guard case .unanswered(found: true)? = locked.handleDatagram(now: t0, datagram: v["answer.here"], slotId: { _ in nil }).first
        else { return XCTFail("no keys, no share") }
    }

    /// Without a code it only finds the PC, which shows its own then.
    func testWithoutACodeItOnlyAsks() throws {
        let v = try Vectors("code_golden.txt")
        let asks = { [self] in
            try CodeExchange(now: t0, code: nil, version: text(v["input.ipad_version"]), random: SeededRandom(le64(v["input.random_seed"], 0)))
        }
        let ipad = try asks()
        XCTAssertEqual(hex(ipad.message), hex(v["ask.who"]))
        guard case .send? = try asks().poll(now: t0 + .seconds(4)).first else { return XCTFail("it still asks") }
        // One that the iPad has a key for is found at once. Any other isn't
        // the last word: that one may still answer.
        XCTAssertTrue(hear(ipad, v, "answer.here").isEmpty)
        guard case .send? = ipad.poll(now: t0 + .milliseconds(250)).first else { return XCTFail("it still asks") }
        let known = ipad.handleDatagram(now: t0 + .milliseconds(250), datagram: v["answer.here"], hasKey: { $0 == v.id("input.host_id") }, slotId: { $0 })
        guard case .found(v.id("input.host_id"))? = known.first else { return XCTFail("the PC is there") }
        XCTAssertTrue(hear(ipad, v, "answer.share").isEmpty, "over")
        // A no counts only if the PC itself stays quiet: anyone could have said it.
        let refused = try asks()
        XCTAssertTrue(hear(refused, v, "answer.closed").isEmpty)
        guard case .refused(.closed)? = refused.poll(now: t0 + .seconds(5)).first else { return XCTFail("nobody can pair") }
        let found = try asks()
        XCTAssertTrue(hear(found, v, "answer.closed").isEmpty)
        XCTAssertTrue(hear(found, v, "answer.here").isEmpty)
        guard case .found(v.id("input.host_id"))? = found.poll(now: t0 + .milliseconds(300)).first else { return XCTFail("the PC is there") }
        guard case .unanswered(found: false)? = try asks().poll(now: t0 + .seconds(5)).first else { return XCTFail("nobody is there") }
    }
}

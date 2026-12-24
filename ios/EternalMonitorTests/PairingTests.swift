import SwiftUI
import XCTest
@testable import EternalMonitor

private final class MemoryPairingStorage: PairingStorage {
    var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

final class PairingTests: XCTestCase {
    @MainActor func testStoreUsesHostNameAndAddressAndPromotesQRIdentity() async throws {
        let backend = MemoryPairingStorage()
        let store = PairingStore(storage: backend)
        let address = PairingStore.address(host: "PC.local", port: 9876)
        let token = Data(1...16)
        XCTAssertEqual(address, "pc.local:9876")
        try store.save(token: token, hostName: "", address: address)
        XCTAssertEqual(backend.values["|pc.local:9876"], token)
        XCTAssertTrue(store.isPaired(host: "PC.local", port: 9876))
        try store.save(token: token, hostName: "My PC", address: address)
        XCTAssertNil(backend.values["|pc.local:9876"])
        XCTAssertEqual(backend.values["My PC|pc.local:9876"], token)
        XCTAssertEqual(try store.token(address: address), token)
        XCTAssertFalse(store.isPaired(host: "PC.local", port: 9877))
        XCTAssertEqual(PairingStore.address(host: "fe80::1", port: 9876), "[fe80::1]:9876")
    }

    @MainActor func testRevocationIsPerAddressAndForgetAllRemovesEveryHost() async throws {
        let backend = MemoryPairingStorage()
        let store = PairingStore(storage: backend)
        try store.save(token: Data(1...16), hostName: "PC", address: "192.0.2.1:9876")
        try store.save(token: Data(17...32), hostName: "PC", address: "192.0.2.2:9876")
        try store.remove(address: "192.0.2.1:9876")
        XCTAssertNil(try store.token(address: "192.0.2.1:9876"))
        XCTAssertEqual(try store.token(address: "192.0.2.2:9876"), Data(17...32))
        XCTAssertTrue(store.hasPairings)
        try store.forgetAll()
        XCTAssertTrue(backend.values.isEmpty)
        XCTAssertFalse(store.hasPairings)
    }

    @MainActor func testMissingMalformedAndZeroTokensAreNotPairings() async throws {
        let backend = MemoryPairingStorage()
        let store = PairingStore(storage: backend)
        for invalid in [Data(), Data(repeating: 0, count: 16), Data(repeating: 1, count: 15)] {
            try store.save(token: invalid, hostName: "PC", address: "pc:9876")
            XCTAssertTrue(backend.values.isEmpty)
            backend.values["PC|pc:9876"] = invalid
            XCTAssertNil(try store.token(address: "pc:9876"))
            backend.values.removeAll()
        }
        XCTAssertNil(try store.token(address: "missing:9876"))
    }

    @MainActor func testAWrongCodeClearsAndCanBeTypedAgainAtOnce() async {
        let model = PairingModel()
        // The PC asking for a code isn't a refusal.
        model.reject(.unauthorized)
        XCTAssertNil(model.error)
        XCTAssertEqual(model.refusals, 0)
        model.enter("12345")
        XCTAssertNil(model.submit(), "five digits")
        XCTAssertFalse(model.submitting)
        model.enter("001234")
        XCTAssertEqual(model.submit(), 1234, "a leading zero")
        XCTAssertTrue(model.submitting)
        XCTAssertNil(model.submit(), "one at a time")
        // Nothing changes the code while the PC checks it.
        model.enter("9")
        model.delete()
        XCTAssertEqual(model.code, "001234")

        model.reject(.unauthorized)
        XCTAssertNotNil(model.error)
        XCTAssertFalse(model.submitting)
        XCTAssertEqual(model.refusals, 1, "one shake")
        XCTAssertEqual(model.code, "")
        XCTAssertEqual(model.refused, "001234")

        // The next digit starts over and takes the message away.
        model.enter("5")
        XCTAssertEqual(model.code, "5")
        XCTAssertNil(model.error)
        model.enter("67890")
        XCTAssertEqual(model.submit(), 567890)
        model.timedOut()
        XCTAssertFalse(model.submitting)
        XCTAssertNotNil(model.error)
        XCTAssertEqual(model.code, "")
        XCTAssertEqual(model.refusals, 1, "a PC that didn't answer didn't refuse the code")
    }

    /// The screen says now that the code goes as it is. The one typed before
    /// wasn't looked at, so it isn't called wrong, and it isn't sent.
    @MainActor func testACodeIsTypedAgainOnceItsScreenSaysHowItGoes() async {
        let model = PairingModel()
        model.enter("123456")
        XCTAssertEqual(model.submit(), 123456)
        model.goes(open: true)
        model.reject(.unauthorized)
        XCTAssertTrue(model.isOpen)
        XCTAssertNil(model.error)
        XCTAssertEqual(model.refusals, 0)
        XCTAssertEqual(model.code, "")
        XCTAssertNil(model.submit())
        model.enter("123456")
        XCTAssertEqual(model.submit(), 123456)
        model.goes(open: true)
        model.reject(.unauthorized)
        XCTAssertEqual(model.refusals, 1, "this one was")
    }

    @MainActor func testOnlyDigitsCountAndAPastedCodeReplacesWhatWasThere() async {
        let model = PairingModel()
        model.enter("abc")
        XCTAssertEqual(model.code, "")
        model.enter("12")
        model.enter("65 43 21")
        XCTAssertEqual(model.code, "654321")
        model.enter("1234567")
        XCTAssertEqual(model.code, "123456")
        model.delete()
        XCTAssertEqual(model.code, "12345")
        model.enter("٦")
        XCTAssertEqual(model.submit(), 123456, "digits of another script")
    }

    @MainActor func testTooManyTriesWaitsAFullMinute() async {
        let model = PairingModel()
        let now = Date(timeIntervalSince1970: 1000)
        model.reject(.rateLimited, now: now)
        model.enter("123456")
        XCTAssertEqual(model.remaining(at: now), 60)
        XCTAssertEqual(model.remaining(at: now.addingTimeInterval(59.1)), 1)
        XCTAssertNil(model.submit(now: now.addingTimeInterval(59.9)))
        XCTAssertEqual(model.submit(now: now.addingTimeInterval(60)), 123456)
    }

    func testQRTokenAndLegacyLinks() throws {
        let target = try PairingCode.parse("eternaldisplay://[fe80::1]:9876?t=0102030405060708090a0b0c0d0e0f10").get()
        XCTAssertEqual(target.host, "fe80::1")
        XCTAssertEqual(target.token, Data(1...16))
        XCTAssertNil(try PairingCode.parse("eternaldisplay://pc:9876").get().token)
        for query in ["t=bad", "t=", "t=00000000000000000000000000000000", "t=0102030405060708090a0b0c0d0e0f10&t=0102030405060708090a0b0c0d0e0f10"] {
            guard case .failure(.invalidToken) = PairingCode.parse("eternaldisplay://pc:9876?\(query)") else {
                return XCTFail("Accepted invalid token query")
            }
        }
    }
}

final class PairingControlTests: XCTestCase {
    func testTokenHandshakeCodeRetryAndStaleAckIsolation() async throws {
        let queue = DispatchQueue(label: "pairing-control-test")
        let (stream, continuation) = AsyncStream<Data>.makeStream()
        let channel = ControlChannel(queue: queue) { continuation.yield($0) }
        defer { channel.stop(); continuation.finish() }
        let identity = ControlChannel.ClientIdentity(deviceName: "Test iPad", screenPxW: 640, screenPxH: 360,
            screenPtW: 640, screenPtH: 360, refreshHz: 60, authToken: Data(1...16))
        channel.startHandshake(listenPort: 50000, identity: identity)
        var messages = stream.makeAsyncIterator()
        let firstData = await messages.next()
        guard case .hello2(let first) = try XCTUnwrap(Wire.parseControl(XCTUnwrap(firstData))).message else {
            return XCTFail("missing token handshake")
        }
        XCTAssertEqual(first.authToken, Data(1...16))
        func ack(_ nonce: UInt32, _ status: HelloStatus) -> Data {
            Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
                status: status, acceptedVersion: 2, clientNonce: nonce, sessionId: status == .ok ? 41 : 0,
                heartbeatIntervalMs: 1000, reportIntervalMs: 500, livenessTimeoutMs: 3000,
                streamConfig: StreamConfig(), hostName: "Test PC", authToken: Data(17...32), hostCaps: 0)))
        }
        queue.sync { channel.handleControl(ack(first.clientNonce, .unauthorized)) }
        channel.retryPairing(code: 123456)
        var submitted: Hello2?
        while let data = await messages.next() {
            if case .hello2(let hello) = Wire.parseControl(data)?.message, hello.pairingCode == 123456 {
                submitted = hello; break
            }
        }
        let second = try XCTUnwrap(submitted)
        XCTAssertNotEqual(second.clientNonce, first.clientNonce)
        XCTAssertEqual(second.authToken, Data(repeating: 0, count: 16))
        queue.sync { channel.handleControl(ack(first.clientNonce, .ok)) }
        XCTAssertEqual(channel.currentSessionId, 0)
        queue.sync { channel.handleControl(ack(second.clientNonce, .ok)) }
        XCTAssertEqual(channel.currentSessionId, 41)
    }
}

/// The sixth digit pairs by itself. These drive the real screen.
@MainActor
final class PairingScreenTests: XCTestCase {
    private let model = PairingModel()
    private var window: UIWindow!
    private var calls = 0
    private var sent: [UInt32] = []

    override func setUp() async throws {
        window = UIWindow(frame: CGRect(x: 0, y: 0, width: 1024, height: 768))
        // Submits as ConnectionManager.submitPairing does.
        window.rootViewController = UIHostingController(rootView: PairingScreen(model: model, pc: Computer(name: "Studio"), submit: { [unowned self] in
            calls += 1
            if let code = model.submit() { sent.append(code) }
        }, cancel: {}))
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
    }

    override func tearDown() async throws {
        window.isHidden = true
        window = nil
    }

    private func type(_ code: String) {
        model.enter(code)
        spin(0.3)
    }

    private func spin(_ seconds: TimeInterval) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
    }

    func testTheSixthDigitPairsOnceAndARefusedCodeCanBeRetyped() {
        type("12345")
        XCTAssertEqual(calls, 0)
        type("6")
        XCTAssertEqual(sent, [123456])
        XCTAssertTrue(model.submitting)
        type("7")
        XCTAssertEqual(calls, 1)
        // Typed again while the refused digits still shake.
        model.reject(.unauthorized)
        type("654321")
        XCTAssertEqual(sent, [123456, 654321])
        // The same code goes again too: it was typed again.
        model.reject(.unauthorized)
        spin(0.1)
        type("654321")
        XCTAssertEqual(calls, 3)
        // Not during the "Try again in N s" wait.
        model.reject(.rateLimited)
        type("654320")
        XCTAssertEqual(calls, 3)
    }

    /// A code finished during the "Try again in N s" wait goes when it ends.
    func testACodeTypedDuringTheWaitPairsWhenItEnds() {
        type("123456")
        // As if the PC had refused 58.5 s ago, so the wait ends shortly.
        model.reject(.rateLimited, now: Date().addingTimeInterval(-58.5))
        type("654321")
        XCTAssertEqual(calls, 1)
        spin(1.5)
        XCTAssertEqual(sent, [123456, 654321])
        spin(1)
        XCTAssertEqual(calls, 2)
    }

    /// Digits typed on a hardware keyboard reach the screen without a field
    /// to tap first.
    func testAHardwareKeyboardTypesTheCode() throws {
        func responder(in view: UIView) -> UIView? {
            view.isFirstResponder ? view : view.subviews.lazy.compactMap { responder(in: $0) }.first
        }
        // The keyboard comes once the screen has faded in.
        for _ in 0..<50 where responder(in: window) == nil { spin(0.1) }
        let keys = try XCTUnwrap(responder(in: window) as? UIView & UIKeyInput)
        keys.insertText("1")
        keys.insertText("2")
        keys.deleteBackward()
        XCTAssertEqual(model.code, "1")
    }
}

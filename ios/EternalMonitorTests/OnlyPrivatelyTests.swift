import CryptoKit
import Darwin
import XCTest
@testable import EternalMonitor
@testable import EternalTransportV3

private typealias App = EternalMonitor.Wire

private final class MemoryPairings: PairingStorage {
    var values: [String: Data] = [:]
    var isBroken = false
    func records() throws -> [PairingRecord] {
        if isBroken { throw CocoaError(.fileReadUnknown) }
        return values.map { PairingRecord(account: $0.key, token: $0.value) }
    }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

/// Answers for a PC's address without the PC's keys.
private final class OtherPC: @unchecked Sendable {
    let fd = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP)
    private(set) var port: UInt16 = 0
    private let lock = NSLock()
    private var heard: [Data] = []
    private var isOpen = true
    var answer: (Data) -> [Data] = { _ in [] }
    private var last: (sockaddr_storage, socklen_t)?

    init() {
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        var size = socklen_t(MemoryLayout<sockaddr_in>.size)
        let bindSize = size
        port = withUnsafeMutablePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                _ = Darwin.bind(fd, $0, bindSize)
                _ = getsockname(fd, $0, &size)
            }
            return UInt16(bigEndian: pointer.pointee.sin_port)
        }
        var timeout = timeval(tv_sec: 0, tv_usec: 100_000)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
    }

    func start() {
        Thread.detachNewThread { [self] in
            while lock.withLock({ isOpen }) {
                var buffer = [UInt8](repeating: 0, count: 2048)
                var from = sockaddr_storage()
                var length = socklen_t(MemoryLayout<sockaddr_storage>.size)
                let count = withUnsafeMutablePointer(to: &from) { pointer in
                    pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { recvfrom(fd, &buffer, 2048, 0, $0, &length) }
                }
                guard count > 0 else { continue }
                let data = Data(buffer.prefix(count))
                lock.withLock { heard.append(data) }
                if Self.kind(data) != App.PacketType.identify.rawValue, !Self.asksForKey(data) { last = (from, length) }
                for reply in answer(data) { send(reply, to: (from, length)) }
            }
            Darwin.close(fd)
        }
    }

    func stop() { lock.withLock { isOpen = false } }
    /// The question beside an IDENTIFY.
    static func asksForKey(_ data: Data) -> Bool { kind(data) == CodeWire.askType && data.count > 16 && data[data.startIndex + 16] == 3 }
    static func kind(_ data: Data) -> UInt8 { data.count > 3 ? data[data.startIndex + 3] : 0 }
    var all: [Data] { lock.withLock { heard } }
    func say(_ data: Data) { if let last { send(data, to: last) } }

    private func send(_ data: Data, to client: (sockaddr_storage, socklen_t)) {
        var (to, length) = client
        _ = data.withUnsafeBytes { bytes in
            withUnsafePointer(to: &to) { pointer in
                pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { sendto(fd, bytes.baseAddress, bytes.count, 0, $0, length) }
            }
        }
    }
}

/// An iPad that has, or had, a sealed pairing with its PC speaks to it that way
/// only, unless the person decides otherwise on a screen that says so. Here
/// the whole app meets a PC that can't show its key, or itself can't read
/// what it saved.
@MainActor
final class OnlyPrivatelyTests: XCTestCase {
    private let host = id16(0xB0)
    private let real = clientKey(1, 2)
    private let theirs = clientKey(3, 4)
    private let keys = InMemoryKeyStore()
    private let storage = MemoryPairings()

    override func setUp() async throws {
        let store = RecentConnectionStore.shared
        let saved = store.connections
        let defaults = ["recentConnections", "lastHost", "lastPort", "allowUSB", "autoReconnect", "autoResumeOnForeground", "returnToLastPC",
                        "returnByCable", "provenPCs", "privatePCs", "privateConnection", "playPCaudio"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(false, forKey: "playPCaudio")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        UserDefaults.standard.set(true, forKey: "autoResumeOnForeground")
        UserDefaults.standard.set(false, forKey: "returnByCable")
        UserDefaults.standard.set(true, forKey: "returnToLastPC")
        UserDefaults.standard.set(true, forKey: "privateConnection")
        ProvenPCs.forgetAll()
        PrivatePCs.forgetAll()
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    /// An app that was paired with "Test PC", which had `pc`'s address.
    private func app(for pc: OtherPC, paired: Bool = true) throws -> ConnectionManager {
        let pairings = PairingStore(storage: storage)
        if paired {
            var ring = KeyRing.fresh(hostId: host)
            XCTAssertEqual(ring.add(real), .added)
            _ = ring.apply(SlotStatus(held: [(real.devId, .active)]))
            try keys.save(ring)
            let address = PairingStore.address(host: "127.0.0.1", port: pc.port)
            try pairings.save(token: PairingStore.reference(host), hostName: "Test PC", address: address)
            ProvenPCs.remember(address, pairing: PairingStore.reference(host))
        }
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "127.0.0.1", port: pc.port, lastUsed: .now, isUSB: false, name: "Test PC", found: false),
        ]
        UserDefaults.standard.set("127.0.0.1", forKey: "lastHost")
        UserDefaults.standard.set(Int(pc.port), forKey: "lastPort")
        var timing = ConnectionManager.Timing(connectTimeoutSeconds: 8, reconnectGraceSeconds: 0.1, reconnectBackoffSeconds: { _ in 0.05 },
                                              pcReturnDebounceSeconds: 0.1, pcReturnProbeSeconds: 0.5)
        timing.reconnectAskSeconds = 0.2
        let manager = ConnectionManager(timing: timing, pairingStore: pairings, privateKeys: keys)
        let route = MovedPC.Route(interface: "en0", direct: true, address: "127.0.0.1", netmask: "255.0.0.0")
        manager.localRoute = { _, _ in route }
        manager.logPath = { _, _ in MovedPC.Path(kind: "wifi", route: route) }
        manager.homeAddress = { _ in true }
        manager.findPCs = { _ in [] }
        manager.makePCBrowser = { FakePCBrowser() }
        return manager
    }

    private func until(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(25)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), what)
    }

    /// Says it can't show the pairing.
    nonisolated private static func cannotShow(_ data: Data, port: UInt16) -> Data? {
        guard case .identify(let ask)? = App.parseControl(data)?.message else { return nil }
        return App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
            nonce: ask.nonce, port: port, addresses: [Data([127, 0, 0, 1])], proof: Data(repeating: 0, count: 32))))
    }

    /// The iPad's HELLO2 if it is one of v2; the first message of v3 starts
    /// with one that says nothing.
    nonisolated private static func hello(_ data: Data) -> Hello2? {
        guard case .hello2(let hello)? = App.parseControl(data)?.message, !hello.deviceName.isEmpty else { return nil }
        return hello
    }

    private func hellos(_ pc: OtherPC) -> [Hello2] { pc.all.compactMap(Self.hello) }

    /// A PC that answers like one without v3, with `status`.
    private func olderPC(_ status: HelloStatus) -> OtherPC {
        let pc = OtherPC(), port = pc.port
        pc.answer = { data in
            if let answer = Self.cannotShow(data, port: port) { return [answer] }
            guard let hello = Self.hello(data) else { return [] }
            let accepted = status == .unauthorized && hello.pairingCode == 123_456 ? .ok : status
            return [FakeUDPHost.ack(nonce: hello.clientNonce, status: accepted, hostName: "Test PC", authToken: Data(count: 16))]
        }
        pc.start()
        return pc
    }

    /// Opening the app, and after a drop: the person is told, and nothing else
    /// goes out.
    func testAPCThatCannotShowItsKeyIsLeftToThePerson() async throws {
        let pc = olderPC(.ok); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        manager.returnToLastPC()
        try await until("the question") { manager.problem == .notRecognized }
        XCTAssertEqual(ConnectFacts(manager).screen, .trouble)
        XCTAssertEqual(manager.state, .disconnected)
        try await Task.sleep(nanoseconds: 1_500_000_000)
        XCTAssertEqual(hellos(pc), [])
        XCTAssertNil(manager.hostInfo)
        XCTAssertNil(manager.pairingPrompt)

        // Pair again asks for the code over v3, and only that.
        manager.pairAgain()
        try await until("it asks") { pc.all.contains { OtherPC.kind($0) == CodeWire.askType && !OtherPC.asksForKey($0) } }
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(hellos(pc), [])
        XCTAssertTrue(try XCTUnwrap(keys.load(hostId: host)).holds(real.devId))
    }

    /// The PC is there and says that it doesn't have this iPad's key: the
    /// person is told at once.
    func testAnIPadThatWasRemovedHearsSoAtOnce() async throws {
        for taps in [false, true] { try await hearsThatItWasRemoved(taps: taps) }
    }

    private func hearsThatItWasRemoved(taps: Bool) async throws {
        let pc = OtherPC(), host = host
        pc.answer = { data in
            guard OtherPC.asksForKey(data) else { return [] }
            var body: [UInt8] = [1]
            for part in [[UInt8](data[17..<33]), host.bytes, id16(0xC0).bytes, [5], Array("0.4.0".utf8)] { body += part }
            return [Data([0x45, 0x4D, 2, CodeWire.answerType, 0, 0, UInt8(body.count), 0] + [UInt8](repeating: 0, count: 8) + body)]
        }
        pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        let began = Date()
        if taps { manager.connect(host: "127.0.0.1", port: pc.port) } else { manager.returnToLastPC() }
        try await until("the question") { manager.problem == .notRecognized }
        XCTAssertLessThan(Date().timeIntervalSince(began), 1)
        XCTAssertEqual(hellos(pc), [])
    }

    /// A PC that moved to a sealed connection has it at every address this
    /// iPad knows; another PC keeps its own.
    func testAPCMovesOverAtEveryAddress() throws {
        let pairings = PairingStore(storage: storage)
        let old = Data(1...16), other = Data(17...32), new = PairingStore.reference(host)
        try pairings.save(token: old, hostName: "Test PC", address: "10.0.0.5:9876")
        try pairings.save(token: old, hostName: "Its old name", address: "10.0.0.6:9876")
        try pairings.save(token: other, hostName: "Test PC", address: "10.0.0.7:9876")
        try pairings.save(token: other, hostName: "Test PC 2", address: "10.0.0.8:9876")
        try pairings.save(token: PairingStore.reference(id16(0xB1)), hostName: "Test PC", address: "10.0.0.9:9876")
        try pairings.moveOver("Test PC", from: nil, to: new)
        XCTAssertEqual(try pairings.token(address: "10.0.0.5:9876"), new, "by its name")
        XCTAssertEqual(try pairings.token(address: "10.0.0.7:9876"), new)
        XCTAssertEqual(try pairings.token(address: "10.0.0.6:9876"), old)
        XCTAssertEqual(try pairings.token(address: "10.0.0.8:9876"), other)
        XCTAssertEqual(try pairings.token(address: "10.0.0.9:9876"), PairingStore.reference(id16(0xB1)), "it has shown its own keys")
        try pairings.moveOver("Test PC", from: old, to: new)
        XCTAssertEqual(try pairings.token(address: "10.0.0.6:9876"), new, "with the token it gave back")
    }

    /// An offer that names the paired PC, from one without its key.
    func testNoOfferTakesThePlaceOfAKey() async throws {
        let pc = OtherPC(), port = pc.port, host = host, theirs = theirs
        pc.answer = { data in
            if let answer = Self.cannotShow(data, port: port) { return [answer] }
            let offer = App.encodeControl(sessionId: 0, msgSeq: 1, message: .offer(WireOffer(
                withToken: false, clientNonce: Self.hello(data)?.clientNonce ?? 0, hostId: Data(host.bytes), nonce: Data(id16(9).bytes), secret: Data(repeating: 6, count: 32), hostVersion: "0.4.0")))
            if Self.hello(data) != nil { return [offer] }
            let invitation = Invitation(offerFrom: host, nonceR: id16(9), secret: [UInt8](repeating: 6, count: 32), hostVersion: "0.4.0", token: nil)!
            let pairing = try? TestPairing(msg1: [UInt8](data), invitation: invitation, key: theirs, hostName: "Test PC", sessionId: 5)
            return [offer] + (pairing.map { [Data($0.msg2)] } ?? [])
        }
        pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        manager.returnToLastPC()
        try await until("the question") { manager.problem == .notRecognized }
        // Also when the person taps the PC themselves.
        manager.connect(host: "127.0.0.1", port: port)
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        let ring = try XCTUnwrap(keys.load(hostId: host))
        XCTAssertEqual(ring.keys.map(\.key.devId), [real.devId])
        XCTAssertEqual(hellos(pc), [])
    }

    /// The picture was up and the PC went quiet; what answers after that has
    /// no key.
    func testAfterADropOnlyThePCItselfGoesOn() async throws {
        let pc = OtherPC(), port = pc.port, host = host, real = real
        let lock = NSLock()
        var gone = false
        var session: (Sealer, Opener)?
        pc.answer = { data in
            if lock.withLock({ gone }) {
                if let answer = Self.cannotShow(data, port: port) { return [answer] }
                guard let hello = Self.hello(data) else { return [] }
                return [FakeUDPHost.ack(nonce: hello.clientNonce, hostName: "Test PC", authToken: Data(count: 16))]
            }
            let bytes = [UInt8](data)
            if bytes[3] == V3.sealedType {
                guard let session, let record = try? session.1.open(bytes),
                      case .confirm? = try? SessionMessage.parse(innerType: record.innerType, body: record.body) else { return [] }
                let ack = SessionMessage.confirmAck(SlotStatus(held: [(real.devId, .active)]))
                return [Data(try! session.0.seal(innerType: ack.innerType, body: ack.encodeBody()))]
            }
            guard let made = try? TestResponder(msg1: bytes, kDev: real.kDev, hostId: host) else { return [] }
            var accept = Accept()
            accept.sessionId = 41
            accept.heartbeatIntervalMs = 1000
            accept.reportIntervalMs = 500
            accept.livenessTimeoutMs = 3000
            accept.streamConfig.width = 64
            accept.streamConfig.height = 64
            accept.streamConfig.fps = 60
            accept.hostCaps = 3
            accept.hostName = "Test PC"
            let (msg2, keys) = made.writeMsg2(.accept(accept))
            session = keys!.responder(sessionId: 41)
            return [Data(msg2)]
        }
        pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: port)
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertNil(manager.notPrivate)
        XCTAssertTrue(PrivatePCs.contains(address: "elsewhere", name: "Test PC", version: nil))
        for datagram in FakeUDPHost.datagrams(of: try FakeUDPHost.keyframe(), seq: 1, isKeyframe: true) {
            let bytes = [UInt8](datagram)
            pc.say(Data(try XCTUnwrap(session).0.seal(innerType: V2.mediaType, body: [bytes[4]] + Array(bytes[12...]))))
        }
        try await until("the picture") { manager.state == .connected }
        lock.withLock { gone = true }
        try await until("the question") { manager.problem == .notRecognized }
        XCTAssertEqual(manager.reconnectAttempt, 0)
        try await Task.sleep(nanoseconds: 1_000_000_000)
        XCTAssertEqual(hellos(pc), [])
    }

    /// Nobody answers: that isn't an answer, and nothing goes out for it.
    func testSilenceIsNoReasonToSpeakTheOldWay() async throws {
        let pc = OtherPC(); pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        manager.returnToLastPC()
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(hellos(pc), [])
        XCTAssertFalse(pc.all.isEmpty)
    }

    /// Keys or pairings that can't be read aren't the same as none.
    func testWhatCannotBeReadStopsIt() async throws {
        let pc = olderPC(.ok); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        keys.setStoredBytes([1, 2, 3], hostId: host)
        manager.returnToLastPC()
        try await until("it says so") { manager.problem == .pairingsUnreadable }
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("a tap changes nothing") { manager.problem == .pairingsUnreadable }
        storage.isBroken = true
        manager.returnToLastPC()
        try await until("nor does the app's start") { manager.problem == .pairingsUnreadable }
        manager.connect(host: "127.0.0.1", port: pc.port)
        XCTAssertEqual(manager.problem, .pairingsUnreadable)
        XCTAssertEqual(manager.state, .disconnected)
        try await Task.sleep(nanoseconds: 500_000_000)
        XCTAssertEqual(pc.all, [], "not a word to the PC")
    }

    private func type(_ code: String, in manager: ConnectionManager) async throws {
        try await until("the code screen") { ConnectFacts(manager).screen == .pairing }
        manager.pairingPrompt?.enter(code)
        manager.submitPairing()
    }

    /// A PC without v3 that this iPad never met: the code goes out as before
    /// once the person said so, and one tap is enough.
    func testAnOlderPCNeedsOneTap() async throws {
        let pc = olderPC(.unauthorized); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await type("123456", in: manager)
        try await until("the question") { manager.problem == .mayBeOlder }
        XCTAssertEqual(Set(hellos(pc).map(\.pairingCode)), [0])
        manager.connectWithoutEncryption()
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertTrue(hellos(pc).contains { $0.pairingCode == 123_456 })
        XCTAssertEqual(manager.notPrivate, .olderPC)
    }

    /// The paired PC under another address, or a PC that announced v3: no code
    /// goes out unsealed, and that isn't offered.
    func testAKnownPCAtAnotherAddressGetsNoCodeUnsealed() async throws {
        let pc = OtherPC(), other = olderPC(.unauthorized); defer { other.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        PrivatePCs.remember("Test PC")
        manager.connect(host: "127.0.0.1", port: other.port, name: "Test PC")
        try await type("123456", in: manager)
        try await until("no answer") { manager.pairingPrompt?.error != nil }
        manager.connectWithoutEncryption()
        XCTAssertEqual(ConnectFacts(manager).screen, .pairing)
        manager.cancel()

        PrivatePCs.forgetAll()
        PCVersions.record("0.4.0", name: MovedPC.serviceName(pcName: "New PC"), address: nil)
        manager.connect(host: "127.0.0.1", port: other.port, name: "New PC")
        try await type("123456", in: manager)
        try await until("no answer") { manager.pairingPrompt?.error != nil }
        XCTAssertEqual(Set(hellos(other).map(\.pairingCode)), [0])
    }

    /// Only forgetting the paired PCs lets a PC go back to a version without v3.
    func testAPCThatWentBackNeedsForget() async throws {
        let pc = OtherPC()
        pc.answer = { data in
            guard case .hello2(let hello)? = App.parseControl(data)?.message else { return [] }
            let bytes = [UInt8](data)
            // It reads the nonce of the first message of v3, and its version.
            if hello.deviceName.isEmpty || bytes[ControlHeader.size] > 2 {
                return [App.encodeControl(sessionId: 0, msgSeq: 1, message: .helloAck(HelloAck(
                    status: .versionUnsupported, acceptedVersion: 2, clientNonce: hello.clientNonce, sessionId: 0, heartbeatIntervalMs: 0,
                    reportIntervalMs: 0, livenessTimeoutMs: 0, streamConfig: StreamConfig(), hostName: "Test PC"))) ]
            }
            return [FakeUDPHost.ack(nonce: hello.clientNonce, hostName: "Test PC", authToken: Data(count: 16))]
        }
        pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("it says so") { manager.problem == .pcWentBack }
        XCTAssertEqual(hellos(pc), [])
        XCTAssertTrue(manager.forgetPairedHosts())
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("the session") { manager.hostInfo != nil }
    }
}

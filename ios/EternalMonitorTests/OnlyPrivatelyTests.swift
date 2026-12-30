import CryptoKit
import Darwin
import Network
import os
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
private class OtherPC: @unchecked Sendable {
    let fd = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP)
    private(set) var port: UInt16 = 0
    fileprivate let lock = NSLock()
    private var heard: [Data] = []
    private var isOpen = true
    var answer: (Data) -> [Data] = { _ in [] }
    /// To whoever spoke last, over Wi-Fi or the cable.
    private var reply: ((Data) -> Void)?
    /// This end of its newest cable.
    private var line: Int32 = -1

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
                if Self.kind(data) != App.PacketType.identify.rawValue {
                    lock.withLock { reply = { [self, from, length] in send($0, to: (from, length)) } }
                }
                for reply in answer(data) { send(reply, to: (from, length)) }
            }
            Darwin.close(fd)
        }
    }

    func stop() { lock.withLock { isOpen = false } }
    static func kind(_ data: Data) -> UInt8 { data.count > 3 ? data[data.startIndex + 3] : 0 }
    var all: [Data] { lock.withLock { heard } }
    func say(_ data: Data) { lock.withLock { reply }?(data) }

    /// Its cable comes out.
    func unplug() { _ = shutdown(lock.withLock { line }, SHUT_WR) }

    /// The same PC on a cable: a link past its first bytes, as the app takes it.
    @MainActor
    func plugIn() async throws -> FramedLink {
        let server = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP)
        defer { Darwin.close(server) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        var size = socklen_t(MemoryLayout<sockaddr_in>.size)
        let bindSize = size
        let port = withUnsafeMutablePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                XCTAssertEqual(Darwin.bind(server, $0, bindSize), 0)
                XCTAssertEqual(getsockname(server, $0, &size), 0)
            }
            return UInt16(bigEndian: pointer.pointee.sin_port)
        }
        XCTAssertEqual(listen(server, 1), 0)
        var timeout = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(server, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        let link = FramedLink(connection: NWConnection(host: "127.0.0.1", port: NWEndpoint.Port(rawValue: port)!, using: .tcp))
        let isReady = OSAllocatedUnfairLock(initialState: false)
        link.onPreambleReady = { isReady.withLock { $0 = true } }
        link.validatePreamble()
        let cable = accept(server, nil, nil)
        XCTAssertGreaterThanOrEqual(cable, 0)
        var on: Int32 = 1
        setsockopt(cable, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        let write = { (data: Data) in _ = data.withUnsafeBytes { Darwin.send(cable, $0.baseAddress, $0.count, 0) } }
        write(EMLinkFramer.preamble)
        let say = { (data: Data) in
            guard let framed = try? EMLinkFramer.encode(data) else { return XCTFail("too long for the cable: \(data.count)") }
            write(framed)
        }
        lock.withLock { (reply, line) = (say, cable) }
        Thread.detachNewThread { [self] in
            var framer = EMLinkFramer(expectsPreamble: false)
            var buffer = [UInt8](repeating: 0, count: 65_536)
            while true {
                let count = recv(cable, &buffer, buffer.count, 0)
                guard count > 0, let datagrams = try? framer.append(Data(buffer.prefix(count))) else { break }
                for data in datagrams {
                    lock.withLock { heard.append(data) }
                    answer(data).forEach(say)
                }
            }
            Darwin.close(cable)
        }
        let end = Date() + 5
        while !isReady.withLock({ $0 }), Date() < end { try await Task.sleep(nanoseconds: 5_000_000) }
        XCTAssertTrue(isReady.withLock { $0 })
        return link
    }

    private func send(_ data: Data, to client: (sockaddr_storage, socklen_t)) {
        var (to, length) = client
        _ = data.withUnsafeBytes { bytes in
            withUnsafePointer(to: &to) { pointer in
                pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { sendto(fd, bytes.baseAddress, bytes.count, 0, $0, length) }
            }
        }
    }
}

/// The PC itself: it says who it is, shows its key and takes a session.
private final class SealedPC: OtherPC, @unchecked Sendable {
    private var session: (Sealer, Opener)?
    /// What the iPad said since, each with its type.
    private var said: [(kind: UInt8, body: [UInt8])] = []

    /// It says nothing by itself, not even that it is still there: after
    /// `silence` the app opens a new session with it.
    init(host: Id16, key: ClientKey, name: String = "Test PC", rights: DeviceRights = [], silence: UInt16 = 3000) {
        super.init()
        let port = port
        answer = { [unowned self] data in
            let bytes = [UInt8](data)
            switch bytes[3] {
            case App.PacketType.identify.rawValue:
                guard case .identify(let ask)? = App.parseControl(data)?.message, ask.devId == Data(key.devId.bytes) else { return [] }
                let addresses = [Data([127, 0, 0, 1])]
                let message = Array("identify".utf8) + WireIdentity.message(nonce: ask.nonce, port: port, addresses: addresses)
                let proof = Data(HMAC<SHA256>.authenticationCode(for: message, using: key.kDev.symmetricKey))
                return [App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                    nonce: ask.nonce, port: port, addresses: addresses, proof: proof)))]
            case CodeWire.askType:
                var body: [UInt8] = [1]
                for part in [Array(bytes[17..<33]), host.bytes, id16(0xC0).bytes, [5], Array("0.4.0".utf8)] { body += part }
                return [Data([0x45, 0x4D, 2, CodeWire.answerType, 0, 0, UInt8(body.count), 0] + [UInt8](repeating: 0, count: 8) + body)]
            case V3.sealedType:
                guard let session, let record = try? session.1.open(bytes) else { return [] }
                lock.withLock { said.append((record.innerType, record.body)) }
                guard case .confirm? = try? SessionMessage.parse(innerType: record.innerType, body: record.body) else { return [] }
                let ack = SessionMessage.confirmAck(SlotStatus(held: [(key.devId, .active)]))
                return [Data(try! session.0.seal(innerType: ack.innerType, body: ack.encodeBody()))]
            default:
                guard let made = try? TestResponder(msg1: bytes, kDev: key.kDev, hostId: host) else {
                    // Over the cable it is locked, until the iPad has shown its key.
                    guard case .hello2(let hello)? = App.parseControl(data)?.message else { return [] }
                    return [FakeUDPHost.ack(nonce: hello.clientNonce, status: .failed, hostName: name, reason: "locked")]
                }
                var accept = Accept()
                accept.rights = rights
                accept.sessionId = 41
                accept.heartbeatIntervalMs = 1000
                accept.reportIntervalMs = 500
                accept.livenessTimeoutMs = silence
                accept.streamConfig.width = 64
                accept.streamConfig.height = 64
                accept.streamConfig.fps = 60
                accept.hostCaps = 3
                accept.hostName = name
                let (msg2, keys) = made.writeMsg2(.accept(accept))
                session = keys!.responder(sessionId: 41)
                return [Data(msg2)]
            }
        }
    }

    func sealer() throws -> Sealer { try XCTUnwrap(session).0 }
    func heard(_ kind: UInt8) -> [[UInt8]] { lock.withLock { said.filter { $0.kind == kind }.map(\.body) } }

    func showPicture() throws {
        for datagram in FakeUDPHost.datagrams(of: try FakeUDPHost.keyframe(), seq: 1, isKeyframe: true, size: 1200) {
            let bytes = [UInt8](datagram)
            say(Data(try sealer().seal(innerType: V2.mediaType, body: [bytes[4]] + Array(bytes[12...]))))
        }
    }
}

/// A PC with this version that has `token` from before: it offers a sealed
/// connection for it and pairs under the name `pairs`. Its sessions say the
/// name `says`, and in them it is called `computer`.
private final class UpdatedPC: OtherPC, @unchecked Sendable {
    private var pairing: TestPairing?
    private var session: (Sealer, Opener)?

    init(host: Id16, key: ClientKey, token: Data, pairs: String, says: String? = nil, computer: String? = nil, acceptSession: Bool = true) {
        super.init()
        let port = port
        let invitation = Invitation(offerFrom: host, nonceR: id16(9), secret: [UInt8](repeating: 6, count: 32), hostVersion: "0.4.0", token: [UInt8](token))!
        answer = { [unowned self] data in
            let bytes = [UInt8](data)
            if case .hello2(let hello)? = App.parseControl(data)?.message, !hello.deviceName.isEmpty {
                guard hello.authToken == token else { return [] }
                return [App.encodeControl(sessionId: 0, msgSeq: 1, message: .offer(WireOffer(
                    withToken: true, clientNonce: hello.clientNonce, hostId: Data(host.bytes), nonce: Data(id16(9).bytes),
                    secret: Data(repeating: 6, count: 32), hostVersion: "0.4.0")))]
            }
            switch bytes[3] {
            case App.PacketType.identify.rawValue:
                guard case .identify(let ask)? = App.parseControl(data)?.message else { return [] }
                let addresses = [Data([127, 0, 0, 1])]
                return [App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                    nonce: ask.nonce, port: port, addresses: addresses,
                    proof: MovedPC.proof(token: token, nonce: ask.nonce, port: port, addresses: addresses))))]
            case CodeWire.askType:
                var body: [UInt8] = [1]
                for part in [Array(bytes[17..<33]), host.bytes, id16(0xC0).bytes, [5], Array("0.4.0".utf8)] { body += part }
                return [Data([0x45, 0x4D, 2, CodeWire.answerType, 0, 0, UInt8(body.count), 0] + [UInt8](repeating: 0, count: 8) + body)]
            case V3.sealedType:
                if let session, let record = try? session.1.open(bytes) {
                    guard case .confirm? = try? SessionMessage.parse(innerType: record.innerType, body: record.body) else { return [] }
                    let ack = SessionMessage.confirmAck(SlotStatus(held: [(key.devId, .active)]))
                    var out = [Data(try! session.0.seal(innerType: ack.innerType, body: ack.encodeBody()))]
                    if let computer {
                        let clear = [UInt8](App.encodeControl(sessionId: 1, msgSeq: 1, message: .computer(WireComputer(kind: WireComputer.windows, name: computer))))
                        out.append(Data(try! session.0.seal(innerType: clear[3], body: Array(clear[ControlHeader.size...]))))
                    }
                    return out
                }
                guard let pairing, let record = try? pairing.opener.open(bytes), record.innerType == PairMessage.innerConfirm else { return [] }
                return [Data(try! pairing.done(SlotStatus(held: [(key.devId, .pending)])))]
            default:
                if let made = try? TestResponder(msg1: bytes, kDev: key.kDev, hostId: host) {
                    guard acceptSession else { return [] }
                    var accept = Accept()
                    accept.sessionId = 41
                    accept.heartbeatIntervalMs = 1000
                    accept.reportIntervalMs = 500
                    accept.livenessTimeoutMs = 3000
                    accept.streamConfig.width = 64
                    accept.streamConfig.height = 64
                    accept.streamConfig.fps = 60
                    accept.hostCaps = 3
                    accept.hostName = says ?? pairs
                    let (msg2, keys) = made.writeMsg2(.accept(accept))
                    session = keys!.responder(sessionId: 41)
                    return [Data(msg2)]
                }
                pairing = try? TestPairing(msg1: bytes, invitation: invitation, key: key, hostName: pairs, sessionId: 5)
                return pairing.map { [Data($0.msg2)] } ?? []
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
                        "returnByCable", "provenPCs", "privatePCNames", "allowedPCs", "privateConnection", "playPCaudio"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(false, forKey: "playPCaudio")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        UserDefaults.standard.set(true, forKey: "autoResumeOnForeground")
        UserDefaults.standard.set(false, forKey: "returnByCable")
        UserDefaults.standard.set(true, forKey: "returnToLastPC")
        UserDefaults.standard.set(true, forKey: "privateConnection")
        ProvenPCs.forgetAll()
        KnownPCs.forgetAll()
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    /// An app that was paired with "Test PC", which had `pc`'s address.
    private func app(for pc: OtherPC, paired: Bool = true, camera: CameraModel? = nil) throws -> ConnectionManager {
        let pairings = PairingStore(storage: storage)
        if paired {
            var ring = KeyRing.fresh(hostId: host)
            XCTAssertEqual(ring.add(real), .added)
            _ = ring.apply(SlotStatus(held: [(real.devId, .active)]))
            try keys.save(ring)
            let address = PairingStore.address(host: "127.0.0.1", port: pc.port)
            try pairings.save(token: PairingStore.reference(host), hostName: "Test PC", address: address)
            try pairings.save(token: PairingStore.reference(host), hostName: "Test PC", address: "USB", replaces: false)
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
        let manager = ConnectionManager(timing: timing, pairingStore: pairings, privateKeys: keys, camera: camera)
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
    private func olderPC(_ status: HelloStatus, name: String = "Test PC") -> OtherPC {
        let pc = OtherPC(), port = pc.port
        pc.answer = { data in
            if let answer = Self.cannotShow(data, port: port) { return [answer] }
            guard let hello = Self.hello(data) else { return [] }
            let accepted = status == .unauthorized && hello.pairingCode == 123_456 ? .ok : status
            return [FakeUDPHost.ack(nonce: hello.clientNonce, status: accepted, hostName: name, authToken: Data(count: 16))]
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
        try await until("it asks") { pc.all.contains { OtherPC.kind($0) == CodeWire.askType } }
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(hellos(pc), [])
        XCTAssertTrue(try XCTUnwrap(keys.load(hostId: host)).holds(real.devId))
    }

    /// The PC is there without this iPad's key: the person is told at once.
    func testAnIPadThatWasRemovedHearsSoAtOnce() async throws {
        for taps in [false, true] { try await hearsThatItWasRemoved(taps: taps) }
    }

    private func hearsThatItWasRemoved(taps: Bool) async throws {
        let pc = OtherPC(), port = pc.port
        pc.answer = { data in Self.cannotShow(data, port: port).map { [$0] } ?? [] }
        pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        let began = Date()
        if taps { manager.connect(host: "127.0.0.1", port: pc.port) } else { manager.returnToLastPC() }
        try await until("the question") { manager.problem == .notRecognized }
        XCTAssertLessThan(Date().timeIntervalSince(began), 1.5)
        XCTAssertEqual(hellos(pc), [])
    }

    /// Somebody else is quicker than the PC: that changes nothing.
    func testAForgedAnswerBeforeThePCsOwnChangesNothing() async throws {
        for taps in [false, true] {
            let pc = SealedPC(host: host, key: real), port = pc.port
            let itself = pc.answer
            pc.answer = { data in (Self.cannotShow(data, port: port).map { [$0] } ?? []) + itself(data) }
            pc.start(); defer { pc.stop() }
            let manager = try app(for: pc); defer { manager.cancel() }
            if taps { manager.connect(host: "127.0.0.1", port: port) } else { manager.returnToLastPC() }
            try await until("the session") { manager.hostInfo != nil }
            XCTAssertNil(manager.problem)
            XCTAssertNil(manager.notPrivate)
        }
    }

    /// A PC that is private now, and showed the older key it was paired with,
    /// is so at every address that key was saved with for its name. Another
    /// key of that name may be another PC's: it stays, and so does a key saved
    /// for another name.
    func testAPCMovesOverAtEveryAddressItsKeyWasSavedWith() throws {
        let pairings = PairingStore(storage: storage)
        let old = Data(1...16), other = Data(17...32), new = PairingStore.reference(host)
        try pairings.save(token: old, hostName: "Test PC", address: "10.0.0.5:9876")
        try pairings.save(token: old, hostName: "Laptop", address: "10.0.0.6:9876")
        try pairings.save(token: other, hostName: "Test PC", address: "10.0.0.7:9876")
        try pairings.save(token: old, hostName: "TEST PC (2)", address: "10.0.0.8:9876")
        try pairings.save(token: PairingStore.reference(id16(0xB1)), hostName: "Test PC", address: "10.0.0.9:9876")
        try pairings.moveOver(name: "Test PC", from: old, to: new)
        XCTAssertEqual(try pairings.token(address: "10.0.0.5:9876"), new)
        XCTAssertEqual(try pairings.token(address: "10.0.0.6:9876"), old)
        XCTAssertEqual(try pairings.token(address: "10.0.0.7:9876"), other, "nothing showed whose key that is")
        XCTAssertEqual(try pairings.token(address: "10.0.0.8:9876"), new)
        XCTAssertEqual(try pairings.token(address: "10.0.0.9:9876"), PairingStore.reference(id16(0xB1)))
        XCTAssertEqual(try pairings.known().privatePCs, [host: ["Test PC", "TEST PC (2)"], id16(0xB1): ["Test PC"]])
        XCTAssertEqual(try pairings.known().oldKeys, [old: ["Laptop"], other: ["Test PC"]])
        XCTAssertEqual(Set(try pairings.privateHosts(names: ["TEST PC (2)"])), [host, id16(0xB1)])
        // The name is private: the key that stays opens nothing unsealed under it.
        let known = KnownPCs(pairings: try pairings.known(), recents: [])
        XCTAssertEqual(known.opening(by: "Test PC", shown: other, to: .init(names: ["Test PC"], key: other), isUSB: false), .never)
        XCTAssertEqual(known.kind(of: .init(names: ["Test PC"], key: other)), .isPrivate)
        try pairings.forget([host])
        XCTAssertEqual(Set(storage.values.keys), ["Laptop|10.0.0.6:9876", "Test PC|10.0.0.7:9876", "Test PC|10.0.0.9:9876"])
    }

    /// A private PC that showed no older key, as one paired by its code or
    /// met with its keys: the older keys of its name may be its own or
    /// another PC's, and none is taken. Its name is private all the same.
    func testWithoutAShownKeyNothingOfItsNameMovesOver() throws {
        let pairings = PairingStore(storage: storage)
        let one = Data(1...16), two = Data(17...32), new = PairingStore.reference(host)
        try pairings.save(token: one, hostName: "Test PC", address: "10.0.0.5:9876")
        try pairings.save(token: two, hostName: "Test PC", address: "10.0.0.7:9876")
        try pairings.save(token: new, hostName: "Test PC", address: "10.0.0.9:9876")
        let before = storage.values
        let revision = pairings.revision
        try pairings.moveOver(name: "Test PC", from: nil, to: new)
        // Nor does a key that isn't an older one, or isn't any.
        try pairings.moveOver(name: "Test PC", from: new, to: new)
        try pairings.moveOver(name: "Test PC", from: Data(count: 16), to: new)
        XCTAssertEqual(storage.values, before)
        XCTAssertEqual(pairings.revision, revision + 3)
        let known = KnownPCs(pairings: try pairings.known(), recents: [])
        for key in [one, two] {
            XCTAssertEqual(known.opening(by: "Test PC", shown: key, to: .init(names: ["Test PC"], key: key), isUSB: false), .never)
        }
    }

    /// A PC this app doesn't know, whose cable was out and is in again: it
    /// asks for the iPad whenever that says it waits. `isSilent`: it says
    /// nothing at all for now.
    private func newPCOnTheCable(isSilent: @escaping () -> Bool = { false }) -> OtherPC {
        let pc = OtherPC()
        pc.answer = { data in
            if isSilent() { return [] }
            switch App.parseControl(data)?.message {
            case .hello2(let hello)?: return [FakeUDPHost.ack(nonce: hello.clientNonce, hostName: "Den", authToken: Data(count: 16))]
            case .call(.quiet)?: return [App.encodeControl(sessionId: 0, msgSeq: 1, message: .call(.connect))]
            default: return []
            }
        }
        return pc
    }

    /// The question about a new PC on the cable stays until the person says
    /// yes, whatever the PC asks for meanwhile. One tap is enough.
    func testTheQuestionOverTheCableStaysAndOneTapAnswersIt() async throws {
        // The tap takes the line that is held. No listener at the app's real port.
        let previousPort = ProcessInfo.processInfo.environment["EM_USB_PORT"]
        defer { if let previousPort { setenv("EM_USB_PORT", previousPort, 1) } else { unsetenv("EM_USB_PORT") } }
        setenv("EM_USB_PORT", "0", 1)
        UserDefaults.standard.set(true, forKey: "allowUSB")
        let pc = newPCOnTheCable(); pc.start(); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        manager.acceptUSBLink(try await pc.plugIn())
        try await until("the question") { manager.problem == .newPC("Den") && manager.state == .disconnected }
        let asked = hellos(pc).count
        manager.acceptUSBLink(try await pc.plugIn())
        try await Task.sleep(nanoseconds: 1_000_000_000)
        XCTAssertEqual(manager.problem, .newPC("Den"))
        XCTAssertTrue(manager.cableIsIn)
        XCTAssertEqual(hellos(pc).count, asked, "it tried again by itself")
        manager.pairAgain()
        try await until("the session") { manager.hostInfo != nil }
    }

    /// The cable comes out and in again under the question, and the tap falls
    /// into the try that starts: it counts for that PC.
    func testATapOnTheQuestionCountsWhileTheCableTriesAgain() async throws {
        let isSilent = OSAllocatedUnfairLock(initialState: false)
        let pc = newPCOnTheCable { isSilent.withLock { $0 } }; pc.start(); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        manager.acceptUSBLink(try await pc.plugIn())
        try await until("the question") { manager.problem == .newPC("Den") && manager.state == .disconnected }
        manager.acceptUSBLink(try await pc.plugIn())
        pc.unplug()
        try await until("the cable is out") { !manager.cableIsIn }
        XCTAssertEqual(manager.problem, .newPC("Den"))
        isSilent.withLock { $0 = true }
        manager.acceptUSBLink(try await pc.plugIn())
        XCTAssertEqual(manager.state, .connecting, "the cable was out: one more try")
        manager.pairAgain()
        XCTAssertEqual(manager.state, .disconnected)
        isSilent.withLock { $0 = false }
        manager.acceptUSBLink(try await pc.plugIn())
        try await until("the session") { manager.hostInfo != nil }
    }

    /// PCs take turns on the cable, each with its own key.
    func testEachPCOnTheCableKeepsItsKey() throws {
        let pairings = PairingStore(storage: storage), usb = "USB:9877"
        try pairings.save(token: Data(1...16), hostName: "Test PC", address: usb, replaces: false)
        try pairings.save(token: Data(17...32), hostName: "Laptop", address: usb, replaces: false)
        XCTAssertEqual(storage.values, ["Test PC|\(usb)": Data(1...16), "Laptop|\(usb)": Data(17...32)])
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
        try await until("the question again") { manager.state == .disconnected && manager.problem == .notRecognized }
        let ring = try XCTUnwrap(keys.load(hostId: host))
        XCTAssertEqual(ring.keys.map(\.key.devId), [real.devId])
        XCTAssertEqual(hellos(pc), [])
    }

    /// Through the whole app and back, and nobody's while it is switched off
    /// for everybody.
    func testASessionCarriesTheCameraOnceItIsOffered() async throws {
        offerTheCamera()
        for isOffered in [false, true] {
            CameraModel.isOffered = isOffered
            let pc = SealedPC(host: host, key: real, rights: [.screen, .controls, .camera])
            pc.start(); defer { pc.stop() }
            let manager = try app(for: pc); defer { manager.cancel() }
            manager.connect(host: "127.0.0.1", port: pc.port)
            try await until("the session") { manager.hostInfo != nil }
            pc.say(Data(try pc.sealer().seal(innerType: CameraMessage.wanted, body: Self.wanted)))
            // It comes after that.
            try pc.showPicture()
            try await until("the picture") { manager.state == .connected }
            XCTAssertEqual(manager.camera.phase, isOffered ? .asking : .idle)
            if isOffered {
                XCTAssertEqual(manager.camera.pc, "Test PC")
                try await until("the answer") { !pc.heard(CameraMessage.state).isEmpty }
            } else {
                XCTAssertEqual(pc.heard(CameraMessage.state), [])
            }
        }
    }

    /// Every datagram the iPad sends while its camera runs, over Wi-Fi and over
    /// the cable: all of them are sealed, and no picture can be read in one.
    func testARunningCameraIsOnlyHeardSealed() async throws {
        offerTheCamera()
        for overCable in [false, true] {
            let pc = SealedPC(host: host, key: real, rights: [.screen, .controls, .camera], silence: 60_000)
            pc.start(); defer { pc.stop() }
            let camera = filming()
            let manager = try app(for: pc, camera: camera); defer { manager.cancel() }
            try await connect(manager, to: pc, overCable: overCable)
            try pc.showPicture()
            try await until("the picture") { manager.state == .connected }
            let before = pc.all.count
            pc.say(Data(try pc.sealer().seal(innerType: CameraMessage.wanted, body: Self.wanted)))
            try await until("the question") { camera.phase == .asking }
            camera.start(.front)
            try await until("the camera's pictures") { pc.heard(CameraMessage.piece).count > 30 }
            camera.stop()
            try await until("the end") { pc.heard(CameraMessage.state).last?[4] == CameraState.Doing.off.rawValue }

            let all = pc.all
            XCTAssertEqual(all.filter(Self.isAboutTheCamera), [])
            XCTAssertEqual(all.dropFirst(before).filter { OtherPC.kind($0) != V3.sealedType }, [])
            for piece in pc.heard(CameraMessage.piece) {
                let start = Data(piece.prefix(CameraPiece.headerSize))
                XCTAssertFalse(all.contains { $0.range(of: start) != nil }, "it can be read")
            }
        }
    }

    /// A PC without a private connection hears nothing about the camera,
    /// whatever it says and whatever the person taps.
    func testAnUnsealedSessionHearsNothingAboutTheCamera() async throws {
        offerTheCamera()
        for isOn in [true, false] {
            for overCable in [false, true] {
                UserDefaults.standard.set(isOn, forKey: "privateConnection")
                KnownPCs.connectedWithoutKey("Test PC")
                let pc = olderPC(.ok); defer { pc.stop() }
                let camera = filming()
                let manager = try app(for: pc, paired: false, camera: camera); defer { manager.cancel() }
                try await connect(manager, to: pc, overCable: overCable)
                try await listens(to: pc, manager, camera)
            }
        }
    }

    /// The camera runs, and the person goes on to a PC without a private
    /// connection: the camera is off, and that PC hears nothing about it.
    func testTheCameraEndsBeforeAnUnsealedSession() async throws {
        offerTheCamera()
        for overCable in [false, true] {
            let pc = SealedPC(host: host, key: real, rights: [.screen, .controls, .camera])
            pc.start(); defer { pc.stop() }
            let camera = filming()
            let manager = try app(for: pc, camera: camera); defer { manager.cancel() }
            try await connect(manager, to: pc, overCable: false)
            pc.say(Data(try pc.sealer().seal(innerType: CameraMessage.wanted, body: Self.wanted)))
            try await until("the question") { camera.phase == .asking }
            camera.start(.front)
            try await until("the camera's pictures") { !pc.heard(CameraMessage.piece).isEmpty }

            KnownPCs.connectedWithoutKey("Older PC")
            let older = olderPC(.ok, name: "Older PC"); defer { older.stop() }
            manager.disconnect()
            try await connect(manager, to: older, overCable: overCable)
            try await listens(to: older, manager, camera)
            XCTAssertEqual(pc.all.filter(Self.isAboutTheCamera), [])
        }
    }

    private static let wanted: [UInt8] = [1, 0, 0, 0, 0xD0, 2, 0, 0, 0, 0, 0, 0, 0]

    private func offerTheCamera() {
        let before = CameraModel.isOffered
        addTeardownBlock { @MainActor in
            CameraModel.isOffered = before
            StaysAwake.forCamera = false
        }
        CameraModel.isOffered = true
    }

    /// A camera with pictures made here, which iPadOS allows.
    private func filming() -> CameraModel {
        CameraModel(access: .init(status: { .authorized }, request: { true }), silence: .seconds(60), settling: .zero) { TestCamera() }
    }

    private func connect(_ manager: ConnectionManager, to pc: OtherPC, overCable: Bool) async throws {
        if overCable {
            manager.connect(target: .usb(try await pc.plugIn()))
        } else {
            manager.connect(host: "127.0.0.1", port: pc.port)
        }
        try await until("the session") { manager.hostInfo != nil }
    }

    nonisolated private static func isAboutTheCamera(_ data: Data) -> Bool {
        EternalTransportV3.V3.cameraInnerTypes.contains(OtherPC.kind(data))
    }

    /// This PC has an unsealed session. It asks for the camera, and so does
    /// the person.
    private func listens(to pc: OtherPC, _ manager: ConnectionManager, _ camera: CameraModel) async throws {
        let header: [UInt8] = [0x45, 0x4D, 2, CameraMessage.wanted, 0, 0, UInt8(Self.wanted.count), 0, 41, 0, 0, 0, 9, 0, 0, 0]
        for _ in 0..<5 {
            pc.say(Data(header + Self.wanted))
            camera.heard(CameraMessage.wanted, Data(Self.wanted))
            camera.ask()
            camera.start(.front)
            XCTAssertEqual(camera.phase, .idle)
            try await Task.sleep(nanoseconds: 200_000_000)
        }
        XCTAssertFalse(hellos(pc).isEmpty)
        XCTAssertTrue(pc.all.contains { OtherPC.kind($0) == App.PacketType.receiverReport.rawValue }, "the session is there")
        XCTAssertEqual(pc.all.filter(Self.isAboutTheCamera), [])
    }

    /// The picture was up and the PC went quiet; what answers after that has
    /// no key.
    func testAfterADropOnlyThePCItselfGoesOn() async throws {
        let pc = SealedPC(host: host, key: real), port = pc.port
        let lock = NSLock()
        var gone = false
        let itself = pc.answer
        pc.answer = { data in
            guard lock.withLock({ gone }) else { return itself(data) }
            if let answer = Self.cannotShow(data, port: port) { return [answer] }
            guard let hello = Self.hello(data) else { return [] }
            return [FakeUDPHost.ack(nonce: hello.clientNonce, hostName: "Test PC", authToken: Data(count: 16))]
        }
        pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: port)
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertNil(manager.notPrivate)
        XCTAssertEqual(KnownPCs.privatePCs(called: ["Test PC"]), [host], "by the name it gave inside")
        try pc.showPicture()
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
        let browser = FakePCBrowser()
        browser.current = [DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: pc.port)]
        manager.makePCBrowser = { browser }
        manager.returnToLastPC()
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(hellos(pc), [])
        XCTAssertFalse(pc.all.isEmpty)
        // It is back, without this iPad's key: the screen says so.
        let port = pc.port
        pc.answer = { Self.cannotShow($0, port: port).map { [$0] } ?? [] }
        try await until("the question") { manager.problem == .notRecognized }
        XCTAssertEqual(hellos(pc), [])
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

    /// Over Wi-Fi, to a PC with an older version that this iPad never met: it
    /// is asked sealed first. Its code screen says that it isn't private, and
    /// typing the code there is all it takes.
    func testAnOlderPCsCodeIsTheOnlyStep() async throws {
        let pc = olderPC(.unauthorized); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("the code screen") { manager.pairingPrompt != nil }
        XCTAssertEqual(OtherPC.kind(try XCTUnwrap(pc.all.first)), CodeWire.askType)
        XCTAssertEqual(manager.pairingPrompt?.isOpen, true)
        XCTAssertEqual(Set(hellos(pc).map(\.pairingCode)), [0])
        try await type("123456", in: manager)
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertTrue(hellos(pc).contains { $0.pairingCode == 123_456 })
        XCTAssertEqual(manager.notPrivate, .olderPC)
        XCTAssertTrue(KnownPCs.privatePCs(called: ["Test PC"]).isEmpty)
    }

    /// A PC that asks for no code: one question, then never again.
    func testAPCWithoutACodeIsAskedAboutOnce() async throws {
        let pc = olderPC(.ok); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        RecentConnectionStore.shared.connections = []
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("the question") { manager.problem == .notPrivate("Test PC") }
        XCTAssertNil(manager.hostInfo)
        // Trying again is no yes.
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("the question again") { manager.state == .disconnected && manager.problem == .notPrivate("Test PC") }
        manager.pairAgain()
        try await until("the session") { manager.hostInfo != nil }
        manager.cancel()
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
        let asked = pc.all.filter { OtherPC.kind($0) == CodeWire.askType }.count
        try await until("no question") { manager.hostInfo != nil }
        XCTAssertEqual(pc.all.filter { OtherPC.kind($0) == CodeWire.askType }.count, asked, "nor any wait")
    }

    /// People who only update the iPad: what 0.3.9 left behind is all there
    /// is, and the PC still has it. Nothing is asked, by either way to it.
    func testAnIPadThatWasUpdatedGoesOnWithItsPCs() async throws {
        for (token, taps) in [(Data(17...32), true), (Data(17...32), false), (Data(count: 16), true), (Data(count: 16), false)] {
            let pc = OtherPC()
            pc.answer = { data in
                guard let hello = Self.hello(data) else { return [] }
                return [FakeUDPHost.ack(nonce: hello.clientNonce, status: hello.authToken == token ? .ok : .unauthorized, hostName: "Test PC",
                                        authToken: Data(count: 16))]
            }
            pc.start(); defer { pc.stop() }
            let hasKey = PairingStore.valid(token)
            storage.values = hasKey ? ["Test PC|127.0.0.1:\(pc.port)": token] : [:]
            // A normal update brings a key for at least one PC.
            storage.values["Another PC|10.0.0.9:9876"] = Data(33...48)
            UserDefaults.standard.removeObject(forKey: "allowedPCs")
            if hasKey { KnownPCs.connectedWithoutKey("Test PC") }
            // The last one's Cancel switched it off.
            UserDefaults.standard.set(true, forKey: "returnToLastPC")
            let manager = try app(for: pc, paired: false); defer { manager.cancel() }
            if taps { manager.connect(host: "127.0.0.1", port: pc.port) } else { manager.returnToLastPC() }
            try await until("the session, key: \(hasKey)") { manager.hostInfo != nil }
            XCTAssertNil(manager.problem)
            XCTAssertNil(manager.pairingPrompt)
            XCTAssertFalse(pc.all.contains { OtherPC.kind($0) == CodeWire.askType }, "nor is there a wait")
            XCTAssertEqual(storage.values.count, hasKey ? 2 : 1)
            XCTAssertNotNil(UserDefaults.standard.dictionary(forKey: "allowedPCs")?["Test PC"], "it showed no key, so the yes stays")
        }
    }

    /// The paired PC under another address: whatever answers there gets no
    /// HELLO2 and no code, and nothing it says opens a session.
    func testAKnownPCAtAnotherAddressIsAskedFirst() async throws {
        let pc = OtherPC(), other = olderPC(.ok); defer { other.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: other.port, name: "Test PC")
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(manager.attemptPrivatePCs, [host])
        XCTAssertEqual(hellos(other), [])
        XCTAssertTrue(other.all.contains { OtherPC.kind($0) == CodeWire.askType })
        XCTAssertNil(manager.hostInfo)
        // By its address alone, where only the list has it by that name.
        manager.cancel()
        let another = try app(for: pc); defer { another.cancel() }
        let scanner = NetworkScanner()
        scanner.hosts = [DiscoveredHost(name: "EternalMonitor (DESKTOP-1)", address: "127.0.0.1", port: other.port, givenName: "Test PC")]
        another.discoveryForHelp = scanner
        another.connect(host: "127.0.0.1", port: other.port)
        try await until("no answer again") { another.problem == .noReply(usb: false) }
        XCTAssertEqual(another.attemptPrivatePCs, [host])
        XCTAssertEqual(hellos(other), [])
    }

    /// Another PC at the private one's address is that other PC, and changes
    /// nothing about the private one.
    func testAnotherPCAtItsAddressIsAnotherPC() async throws {
        let pc = olderPC(.unauthorized, name: "Another PC"); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        let saved = storage.values
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Another PC")
        try await until("its code") { manager.pairingPrompt != nil }
        XCTAssertEqual(storage.values, saved)
        XCTAssertTrue(try XCTUnwrap(keys.load(hostId: host)).holds(real.devId))
    }

    /// What was typed doesn't wait for the person to come back.
    func testTheTypedCodeGoesWithTheApp() async throws {
        let pc = olderPC(.unauthorized); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("the code screen") { manager.pairingPrompt != nil }
        let prompt = try XCTUnwrap(manager.pairingPrompt)
        prompt.enter("12345")
        manager.handleAppBackgrounded()
        XCTAssertEqual(prompt.code, "")
        manager.handleAppForegrounded()
        XCTAssertEqual(manager.pairingPrompt?.code ?? "", "")
        XCTAssertEqual(Set(hellos(pc).map(\.pairingCode)), [0])
    }

    /// The same after a restored backup, which brings the names and no keys.
    func testARestoredBackupStillKnowsWhichPCsArePrivate() async throws {
        let pc = olderPC(.ok); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        KnownPCs.connectedPrivately(host, names: ["Test PC"])
        manager.returnToLastPC()
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(hellos(pc), [])
    }

    /// The PC this iPad is paired with has another address: it shows its key
    /// there and nobody types anything. An older key saved for its name stays,
    /// as nothing showed whose it is, and opens nothing under that name.
    func testThePairedPCGoesOnAtAnotherAddress() async throws {
        let before = OtherPC(), pc = SealedPC(host: host, key: real)
        pc.start(); defer { pc.stop() }
        let manager = try app(for: before); defer { manager.cancel() }
        storage.values["Test PC|10.0.0.7:9876"] = Data(1...16)
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertNil(manager.problem)
        XCTAssertNil(manager.pairingPrompt)
        XCTAssertEqual(hellos(pc), [])
        XCTAssertEqual(storage.values["Test PC|127.0.0.1:\(pc.port)"], PairingStore.reference(host))
        XCTAssertEqual(storage.values["Test PC|10.0.0.7:9876"], Data(1...16), "it may be another PC's")
        let known = KnownPCs(pairings: try PairingStore(storage: storage).known(), recents: [])
        XCTAssertEqual(known.opening(by: "Test PC", shown: Data(1...16), to: .init(names: ["Test PC"], key: Data(1...16)), isUSB: false),
                       .never, "no older key speaks for it any more")
    }

    /// A PC pairs with the offer made with its older key, which shows that it
    /// has that key: wherever the key was saved for its name, it is private
    /// now. Another older key of that name may be another PC's, and stays.
    func testOnlyTheOlderKeyAPCShowedMovesOver() async throws {
        let laptop = Data(33...48), another = Data(65...80), id = id16(0xEA)
        let elsewhere = OtherPC(), pc = UpdatedPC(host: id, key: theirs, token: laptop, pairs: "Laptop")
        pc.start(); defer { pc.stop() }
        let manager = try app(for: elsewhere); defer { manager.cancel() }
        storage.values["Laptop|127.0.0.1:\(pc.port)"] = laptop
        storage.values["Laptop|10.0.0.5:9876"] = laptop
        storage.values["Laptop|10.0.0.6:9876"] = another
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Laptop")
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertNil(manager.problem)
        XCTAssertEqual(storage.values["Laptop|127.0.0.1:\(pc.port)"], PairingStore.reference(id))
        XCTAssertEqual(storage.values["Laptop|10.0.0.5:9876"], PairingStore.reference(id), "the key it showed, at another address")
        XCTAssertEqual(storage.values["Laptop|10.0.0.6:9876"], another, "another key of its name")
    }

    func testAStoredUpgradeKeepsOnlyProvenAliasesEvenIfTheFirstSessionDrops() async throws {
        let laptop = Data(33...48), other = Data(65...80), id = id16(0xEB)
        let pc = UpdatedPC(host: id, key: theirs, token: laptop, pairs: "Laptop", acceptSession: false)
        pc.start(); defer { pc.stop() }
        let elsewhere = OtherPC()
        let manager = try app(for: elsewhere); defer { manager.cancel() }
        storage.values["Laptop|127.0.0.1:\(pc.port)"] = laptop
        storage.values["Laptop|10.0.0.5:9876"] = laptop
        storage.values["Laptop|10.0.0.6:9876"] = other
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Laptop")
        try await until("the verified aliases are private") { self.storage.values["Laptop|10.0.0.5:9876"] == PairingStore.reference(id) }
        manager.disconnect()
        XCTAssertNil(manager.hostInfo)
        XCTAssertEqual(storage.values["Laptop|127.0.0.1:\(pc.port)"], PairingStore.reference(id))
        XCTAssertEqual(storage.values["Laptop|10.0.0.6:9876"], other)
    }

    /// The PC was set up again, or has an older version now. It isn't
    /// answering, whatever it says; the person forgets it there, once, and
    /// pairs it as a new one. No other PC is forgotten with it.
    func testAPCThatWasPutBackIsForgottenAloneAndPairedAgain() async throws {
        let pc = olderPC(.unauthorized); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        let another = PairingStore.reference(id16(0xB1)), old = Data(1...16)
        storage.values["Another|10.0.0.9:9876"] = another
        storage.values["Laptop|10.0.0.7:9876"] = old
        KnownPCs.connectedPrivately(host, names: ["Test PC"])
        KnownPCs.connectedPrivately(id16(0xB1), names: ["Another"])
        // At its own address it is told at once that the key is gone.
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
        try await until("the key") { manager.problem == .notRecognized }
        manager.pairAgain()
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(manager.attemptPrivatePCs, [host])
        XCTAssertEqual(hellos(pc), [])

        // Also while it asks the PC again.
        manager.retry()
        XCTAssertEqual(manager.state, .connecting)
        manager.forgetThisPC()
        try await Task.sleep(nanoseconds: 200_000_000)
        let sent = pc.all.count
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertNil(manager.problem)
        try await Task.sleep(nanoseconds: 1_000_000_000)
        XCTAssertEqual(pc.all.count, sent, "it never connects")
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertNil(try keys.load(hostId: host))
        XCTAssertEqual(storage.values, ["Another|10.0.0.9:9876": another, "Laptop|10.0.0.7:9876": old])
        XCTAssertTrue(KnownPCs.privatePCs(called: ["Test PC"]).isEmpty)
        XCTAssertEqual(KnownPCs.privatePCs(called: ["Another"]), [id16(0xB1)])
        XCTAssertTrue(RecentConnectionStore.shared.connections.isEmpty)

        manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
        try await type("123456", in: manager)
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertEqual(manager.notPrivate, .olderPC)
    }

    /// The same PC, reached by its address or its older QR code: this iPad
    /// knows which one it is by its answer, says so, and forgets that one.
    func testAPCThatWasPutBackIsForgottenByTheNameItGives() async throws {
        for scans in [false, true] {
            let pc = olderPC(.unauthorized), elsewhere = OtherPC(); defer { pc.stop() }
            storage.values = [:]
            let manager = try app(for: elsewhere); defer { manager.cancel() }
            RecentConnectionStore.shared.connections = []
            KnownPCs.connectedPrivately(host, names: ["Test PC"])
            if scans {
                manager.connect(host: "127.0.0.1", port: pc.port, token: Data(17...32))
            } else {
                manager.connect(host: "127.0.0.1", port: pc.port)
            }
            try await until("no answer") { manager.problem == .noReply(usb: false) }
            XCTAssertEqual(manager.attemptPCName, "Test PC", "the screen says which")
            XCTAssertEqual(manager.attemptPrivatePCs, [host])
            XCTAssertTrue(manager.attemptPCKnown)
            manager.forgetThisPC()
            XCTAssertNil(manager.problem)
            XCTAssertNil(try keys.load(hostId: host))
            XCTAssertTrue(KnownPCs.privatePCs(called: ["Test PC"]).isEmpty)
            XCTAssertFalse(storage.values.values.contains(PairingStore.reference(host)))
            manager.connect(host: "127.0.0.1", port: pc.port)
            try await type("123456", in: manager)
            try await until("the session") { manager.hostInfo != nil }
        }
    }

    /// Someone with an older key, at the address of the PC it is for, by the
    /// name of the private one: no session, whether it shows the key or not.
    func testAnOlderKeyOpensNothingUnderAPrivatePCsName() async throws {
        let old = Data(1...16)
        for (shown, taps) in [(old, true), (Data(count: 16), true), (old, false)] {
            let pc = OtherPC()
            pc.answer = { data in
                guard let hello = Self.hello(data) else { return [] }
                return [FakeUDPHost.ack(nonce: hello.clientNonce, hostName: "Test PC", authToken: shown)]
            }
            pc.start(); defer { pc.stop() }
            let elsewhere = OtherPC()
            let manager = try app(for: elsewhere); defer { manager.cancel() }
            storage.values["Laptop|127.0.0.1:\(pc.port)"] = old
            RecentConnectionStore.shared.connections = [
                RecentConnection(host: "127.0.0.1", port: pc.port, lastUsed: .now, isUSB: false, name: "Laptop", found: false)]
            if taps {
                manager.connect(host: "127.0.0.1", port: pc.port, name: "Laptop")
            } else {
                manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
            }
            try await until("no answer") { manager.problem == .noReply(usb: false) }
            XCTAssertNil(manager.hostInfo)
            XCTAssertEqual(manager.attemptPCName, "Test PC")
            if !taps { XCTAssertEqual(hellos(pc), []) }
            XCTAssertEqual(storage.values["Laptop|127.0.0.1:\(pc.port)"], old)
        }
    }

    // MARK: - Whose name it is

    /// A PC that has the older key of "Laptop" is Laptop, and no other PC:
    /// neither when it pairs nor in its session, nor at another address later.
    func testAPCWithAnOlderKeyIsOnlyThePCOfThatKey() async throws {
        let laptop = Data(33...48), living = Data(49...64)
        for (n, (pairs, says)) in [("Laptop", "Laptop"), ("Living room", "Living room"), ("Test PC", "Test PC"), ("New name", "New name"),
                                   ("Laptop", "Test PC"), ("Laptop", "Living room")].enumerated() {
            let id = id16(0xE0 + UInt8(n)), isLaptop = pairs == "Laptop" && says == "Laptop"
            KnownPCs.forgetAll()
            storage.values = [:]
            let elsewhere = OtherPC(), pc = UpdatedPC(host: id, key: theirs, token: laptop, pairs: pairs, says: says)
            pc.start(); defer { pc.stop() }
            let manager = try app(for: elsewhere); defer { manager.cancel() }
            KnownPCs.connectedPrivately(host, names: ["Test PC"])
            storage.values["Laptop|127.0.0.1:\(pc.port)"] = laptop
            storage.values["Living room|10.0.0.9:9876"] = living
            manager.connect(host: "127.0.0.1", port: pc.port, name: "Laptop")
            if isLaptop {
                try await until("the session") { manager.hostInfo != nil }
                XCTAssertNil(manager.problem)
            } else {
                try await until("the code: \(pairs), \(says)") { manager.problem == .notRecognized }
                XCTAssertNil(manager.hostInfo)
            }
            XCTAssertEqual(KnownPCs.names(of: id), pairs == "Laptop" ? ["Laptop"] : [], "the name it was paired by")
            XCTAssertEqual(try keys.load(hostId: id) != nil, pairs == "Laptop")
            XCTAssertEqual(KnownPCs.privatePCs(called: ["Test PC"]), [host])
            XCTAssertEqual(storage.values["Living room|10.0.0.9:9876"], living)
            manager.cancel()
            guard isLaptop else { continue }
            for name in ["Test PC", "Living room", "Laptop"] {
                let later = UpdatedPC(host: id, key: theirs, token: laptop, pairs: name)
                later.start(); defer { later.stop() }
                manager.connect(host: "127.0.0.1", port: later.port, name: name)
                try await until("an end for \(name)") { manager.hostInfo != nil || manager.problem == .notRecognized }
                XCTAssertEqual(manager.hostInfo?.hostName, name == "Laptop" ? name : nil)
                manager.cancel()
            }
        }
    }

    /// What a computer is called in a session is shown and kept, unless another
    /// PC has that name: not at all if it is an older one's, and only beside
    /// its network name if it is a private one's.
    func testWhatAComputerIsCalledIsNoOtherPCsName() async throws {
        addTeardownBlock { @MainActor in ComputerNames.shared.forgetAll() }
        let old = Data(33...48)
        for (n, called) in ["Test PC", "Living room", "Main PC"].enumerated() {
            let id = id16(0xE0 + UInt8(n)), pc = UpdatedPC(host: id, key: theirs, token: old, pairs: "Laptop", computer: called)
            KnownPCs.forgetAll()
            // Or the PC before, of the same network name, answers for this one until it speaks.
            ComputerNames.shared.forgetAll()
            storage.values = [:]
            pc.start(); defer { pc.stop() }
            let manager = try app(for: OtherPC()); defer { manager.cancel() }
            KnownPCs.connectedPrivately(host, names: ["Test PC"])
            storage.values["Laptop|127.0.0.1:\(pc.port)"] = old
            storage.values["Living room|10.0.0.9:9876"] = Data(49...64)
            manager.connect(host: "127.0.0.1", port: pc.port, name: "Laptop")
            try await until("its name") { manager.sessionComputer?.kind == .windows }
            XCTAssertEqual(manager.sessionComputer?.name, called == "Living room" ? "Laptop" : called)
            XCTAssertEqual(manager.sessionComputer?.network, called == "Test PC" ? "Laptop" : nil, called)
            XCTAssertEqual(KnownPCs.names(of: id), called == "Main PC" ? ["Laptop", "Main PC"] : ["Laptop"])
            XCTAssertEqual(KnownPCs.privatePCs(called: ["Test PC"]), [host])
        }
        // The same from a PC that isn't private.
        ComputerNames.shared.forgetAll()
        KnownPCs.forgetAll()
        storage.values = [:]
        let pc = olderPC(.ok, name: "Laptop"); defer { pc.stop() }
        let manager = try app(for: OtherPC()); defer { manager.cancel() }
        KnownPCs.connectedPrivately(host, names: ["Test PC"])
        KnownPCs.connectedWithoutKey("Laptop")
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Laptop")
        try await until("the session") { manager.hostInfo != nil }
        pc.say(App.encodeControl(sessionId: 41, msgSeq: 5, message: .computer(WireComputer(kind: WireComputer.windows, name: "Test PC"))))
        try await until("its name") { manager.sessionComputer?.name == "Test PC" }
        XCTAssertEqual(manager.sessionComputer?.network, "Laptop")
        XCTAssertEqual(manager.notPrivate, .olderPC)
        XCTAssertEqual(KnownPCs.privatePCs(called: ["Laptop"]), [])
    }

    /// A PC that takes `token` and doesn't send it back, as 0.3.8 and 0.3.9.
    private func olderPC(name: String, token: Data) -> OtherPC {
        let pc = OtherPC(), port = pc.port
        pc.answer = { data in
            if case .identify(let ask)? = App.parseControl(data)?.message {
                let addresses = [Data([127, 0, 0, 1])]
                return [App.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                    nonce: ask.nonce, port: port, addresses: addresses,
                    proof: MovedPC.proof(token: token, nonce: ask.nonce, port: port, addresses: addresses))))]
            }
            guard let hello = Self.hello(data) else { return [] }
            return [FakeUDPHost.ack(nonce: hello.clientNonce, status: hello.authToken == token ? .ok : .unauthorized, hostName: name,
                                    authToken: Data(count: 16))]
        }
        pc.start()
        return pc
    }

    /// The PC has a new Windows name, or its code was scanned and it never
    /// connected: one question, and from then on its key goes by that name.
    func testAPCWithANewNameIsAskedAboutOnce() async throws {
        let token = Data(17...32)
        for (saved, hasPicture) in [("Test PC", false), ("Test PC", true), ("", false)] {
            let pc = olderPC(name: "New name", token: token); defer { pc.stop() }
            KnownPCs.forgetAll()
            storage.values = ["\(saved)|127.0.0.1:\(pc.port)": token]
            let manager = try app(for: pc, paired: false); defer { manager.cancel() }
            if saved.isEmpty { RecentConnectionStore.shared.connections = [] }
            var asked = 0
            for _ in 1...3 {
                manager.connect(host: "127.0.0.1", port: pc.port, name: RecentConnectionStore.shared.connections.first?.name)
                try await until("a session or the question") { manager.hostInfo != nil || manager.problem != nil }
                if manager.problem == .notPrivate("New name") {
                    asked += 1
                    manager.pairAgain()
                    try await until("the session") { manager.hostInfo != nil }
                }
                if hasPicture {
                    for datagram in FakeUDPHost.datagrams(of: try FakeUDPHost.keyframe(), seq: 1, isKeyframe: true) { pc.say(datagram) }
                    try await until("the picture") { manager.state == .connected }
                }
                manager.cancel()
            }
            XCTAssertEqual(asked, 1, "\(saved), \(hasPicture)")
            XCTAssertEqual(storage.values, ["New name|127.0.0.1:\(pc.port)": token])
        }
    }

    /// The same PC has this version now. Its key was saved for another name,
    /// so it shows its code once.
    func testAnUpdatedPCWithANewNameShowsItsCode() async throws {
        let token = Data(17...32), pc = UpdatedPC(host: host, key: real, token: token, pairs: "New name")
        pc.start(); defer { pc.stop() }
        storage.values = ["Test PC|127.0.0.1:\(pc.port)": token]
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
        try await until("the end") { manager.problem == .notRecognized }
        XCTAssertNil(manager.hostInfo)
        XCTAssertNil(try keys.load(hostId: host))
        manager.pairAgain()
        try await until("its code") { manager.pairingPrompt != nil }
        XCTAssertEqual(storage.values, ["Test PC|127.0.0.1:\(pc.port)": token])
    }

    /// The yes for the cable was for a PC that shows no key there. Over Wi-Fi
    /// it takes one that this iPad still has, and shows none either.
    func testTheYesForTheCableStaysAfterWiFi() async throws {
        let token = Data(17...32), pc = olderPC(name: "Test PC", token: token); defer { pc.stop() }
        storage.values = ["Test PC|127.0.0.1:\(pc.port)": token]
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        func onCable() throws -> KnownPCs.Opening {
            KnownPCs(pairings: try PairingStore(storage: storage).known(), recents: []).opening(by: "Test PC", shown: nil, to: .init(), isUSB: true)
        }
        XCTAssertEqual(try onCable(), .needsYes)
        KnownPCs.connectedWithoutKey("Test PC")
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Test PC")
        try await until("the session") { manager.hostInfo != nil }
        XCTAssertEqual(try onCable(), .goesOn)
    }

    // MARK: - A PC whose code was scanned in 0.3.8 or 0.3.9

    /// They saved its key without a name, and it never got one: only the list
    /// of PCs has it. Nothing is asked, whether the iPad alone is updated or
    /// the PC too, also at another address since.
    func testAPCWhoseCodeWasScannedBeforeGoesOn() async throws {
        let token = Data(17...32)
        for (n, (isUpdated, hasMoved)) in [(false, false), (true, false), (false, true), (true, true)].enumerated() {
            let id = id16(0xD0 + UInt8(n)), what = "updated \(isUpdated), moved \(hasMoved)"
            let pc = isUpdated ? UpdatedPC(host: id, key: real, token: token, pairs: "Test PC") : olderPC(name: "Test PC", token: token)
            if isUpdated { pc.start() }
            defer { pc.stop() }
            let before = hasMoved ? OtherPC() : pc
            KnownPCs.forgetAll()
            UserDefaults.standard.removeObject(forKey: "allowedPCs")
            storage.values = ["|127.0.0.1:\(before.port)": token]
            let manager = try app(for: before, paired: false); defer { manager.cancel() }
            if hasMoved {
                RecentConnectionStore.shared.connections = [
                    RecentConnection(host: "127.0.0.1", port: before.port, lastUsed: .now, isUSB: false, name: "Test PC", found: true)]
                let port = pc.port
                manager.findPCs = { _ in [DiscoveredHost(name: "EternalMonitor (Test PC)", address: "127.0.0.1", port: port)] }
            }
            for round in 1...3 {
                let port = round == 1 ? before.port : pc.port
                manager.connect(host: "127.0.0.1", port: port)
                try await until("session \(round), \(what)") { manager.hostInfo != nil || manager.problem != nil }
                XCTAssertNil(manager.problem, what)
                XCTAssertNil(manager.pairingPrompt, what)
                XCTAssertEqual(manager.notPrivate, isUpdated ? nil : .olderPC, what)
                if hasMoved, !isUpdated {
                    for datagram in FakeUDPHost.datagrams(of: try FakeUDPHost.keyframe(), seq: 1, isKeyframe: true) { pc.say(datagram) }
                    try await until("the picture") { manager.state == .connected }
                }
                manager.cancel()
            }
            XCTAssertEqual(storage.values["Test PC|127.0.0.1:\(pc.port)"], isUpdated ? PairingStore.reference(id) : token, what)
            XCTAssertNil(storage.values["|127.0.0.1:\(before.port)"], what)
            XCTAssertNil(UserDefaults.standard.dictionary(forKey: "allowedPCs")?["Test PC"], "\(what): it has a key")
        }
    }

    /// The list gives a key its name when this version starts for the first
    /// time, and never again.
    func testTheListNamesAKeyOnlyOnce() async throws {
        let token = Data(17...32), pc = olderPC(name: "Test PC", token: token); defer { pc.stop() }
        storage.values = ["|127.0.0.1:\(pc.port)": token]
        XCTAssertTrue(KnownPCs.hasTakenOver)
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        manager.connect(host: "127.0.0.1", port: pc.port)
        try await until("the question") { manager.problem == .notPrivate("Test PC") }
        XCTAssertEqual(storage.values, ["|127.0.0.1:\(pc.port)": token])
    }

    /// A key gets the name of the entry at its own address, if no other PC has
    /// that name.
    func testWhichNameAScannedKeyGets() throws {
        let key = Data(17...32), other = Data(33...48)
        func entry(_ host: String, _ name: String?, port: UInt16 = 9876, isUSB: Bool = false) -> RecentConnection {
            RecentConnection(host: host, port: port, lastUsed: .now, isUSB: isUSB, name: name)
        }
        func named(_ saved: [String: Data], _ recents: [RecentConnection]) throws -> [String: Data] {
            storage.values = saved
            try PairingStore(storage: storage).nameScannedKeys(from: recents)
            return storage.values
        }
        let scanned = ["|10.0.0.5:9876": key]
        XCTAssertEqual(try named(scanned, [entry("10.0.0.5", "Desk")]), ["Desk|10.0.0.5:9876": key])
        XCTAssertEqual(try named(["|[fe80::1]:9876": key], [entry("FE80::1", "Desk")]), ["Desk|[fe80::1]:9876": key])
        for recents in [[], [entry("10.0.0.5", nil)], [entry("10.0.0.5", "\u{200B} ")], [entry("10.0.0.5", "Desk", port: 9877)],
                        [entry("10.0.0.50", "Desk")], [entry("10.0.0.5", "Desk", isUSB: true)]] {
            XCTAssertEqual(try named(scanned, recents), scanned)
        }
        // One that has a name keeps it, whatever is listed there now.
        let hasName = ["Desk|10.0.0.5:9876": key]
        XCTAssertEqual(try named(hasName, [entry("10.0.0.5", "Laptop")]), hasName)
        // Another PC has the name: one with a key of its own, or a private one.
        for taken in [["desk|10.0.0.9:9876": other], ["Desk|10.0.0.9:9876": PairingStore.reference(host)]] {
            let saved = scanned.merging(taken) { first, _ in first }
            XCTAssertEqual(try named(saved, [entry("10.0.0.5", "Desk")]), saved)
        }
        KnownPCs.connectedPrivately(host, names: ["Desk"])
        XCTAssertEqual(try named(scanned, [entry("10.0.0.5", "Desk")]), scanned)
        KnownPCs.forgetAll()
        // The same PC at two addresses, and two PCs with one name.
        let both = [entry("10.0.0.5", "Desk"), entry("10.0.0.6", "Desk")]
        XCTAssertEqual(try named(["|10.0.0.5:9876": key, "|10.0.0.6:9876": key], both), ["Desk|10.0.0.5:9876": key, "Desk|10.0.0.6:9876": key])
        let two = ["|10.0.0.5:9876": key, "|10.0.0.6:9876": other]
        XCTAssertEqual(try named(two, both), two)
        // Two PCs had one address, one after the other: the second one's code
        // was typed or scanned there, which left no key of the first.
        XCTAssertEqual(try named(["|10.0.0.5:9876": other], [entry("10.0.0.5", "Laptop")]), ["Laptop|10.0.0.5:9876": other])
    }

    /// This version writes the name down as soon as the PC answered the scan.
    func testAScannedKeyIsSavedWithItsName() async throws {
        let token = Data(17...32), pc = olderPC(name: "Test PC", token: token); defer { pc.stop() }
        let manager = try app(for: pc, paired: false); defer { manager.cancel() }
        RecentConnectionStore.shared.connections = []
        for scans in [true, false] {
            manager.connect(host: "127.0.0.1", port: pc.port, token: scans ? token : nil)
            try await until("the session") { manager.hostInfo != nil || manager.problem != nil }
            XCTAssertNil(manager.problem)
            XCTAssertEqual(storage.values, ["Test PC|127.0.0.1:\(pc.port)": token])
            manager.cancel()
        }
    }

    /// Only the screen that offers it forgets a PC.
    func testNothingElseForgetsAPC() async throws {
        let pc = OtherPC(); pc.start(); defer { pc.stop() }
        let manager = try app(for: pc); defer { manager.cancel() }
        let saved = storage.values
        manager.forgetThisPC()
        manager.connect(host: "127.0.0.1", port: pc.port, name: "Another PC")
        try await until("no answer") { manager.problem == .noReply(usb: false) }
        XCTAssertEqual(manager.attemptPrivatePCs, [])
        manager.forgetThisPC()
        XCTAssertEqual(storage.values, saved)
        XCTAssertTrue(try XCTUnwrap(keys.load(hostId: host)).holds(real.devId))
        XCTAssertEqual(manager.problem, .noReply(usb: false), "it doesn't look as if it had")
    }
}

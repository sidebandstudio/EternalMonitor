import CryptoKit
import os
import XCTest
@testable import EternalTransportV3
@testable import EternalMonitor

@MainActor
final class WakeTests: XCTestCase {
    private let payload = Data([3, 24, 192, 168, 1, 10, 2, 17, 34, 51, 68, 85])
    private let route = MovedPC.Route(interface: "en0", direct: true, address: "192.168.1.7", netmask: "255.255.255.0")

    func testMagicPacketAndLocalRoute() throws {
        let card = try XCTUnwrap(WakeCard(payload))
        XCTAssertEqual(card.host, "192.168.1.10")
        XCTAssertTrue(card.reachable(over: route))
        XCTAssertEqual(card.magicPacket, Data(repeating: 255, count: 6) + Data(Array(repeating: [2, 17, 34, 51, 68, 85], count: 16).joined()))
        XCTAssertNil(WakeCard(payload.dropFirst()))
        XCTAssertNil(WakeCard(payload + Data([0])))
        for (index, byte) in [(0, 1), (0, 2), (1, 0), (1, 31), (1, 33), (2, 224), (5, 0), (5, 255), (6, 3)] {
            var invalid = payload
            invalid[index] = UInt8(byte)
            XCTAssertNotEqual(WakeCard(invalid)?.canWake, true)
        }
        var other = route
        other.direct = false
        XCTAssertFalse(card.reachable(over: other))
        other = route
        other.address = card.host
        XCTAssertFalse(card.reachable(over: other))
        other.address = "192.168.2.7"
        other.netmask = "255.255.0.0"
        XCTAssertFalse(card.reachable(over: other))
    }

    func testWakeConnectsWhenThePairedPCAnswersWithoutBonjour() async throws {
        try await checkWake(savedHost: "127.0.0.1", signed: [127, 0, 0, 1])
    }

    func testWakeChecksTheAdapterThenDialsTheSavedName() async throws {
        try await checkWake(savedHost: "studio.local", signed: [192, 168, 1, 10])
    }

    /// The PC listens on all networks but signs only its home address.
    func testWakeChecksTheLocalAdapterWithoutReplacingTheSavedRoute() async throws {
        for address in ["100.64.1.4", "10.7.0.12", "192.168.23.5"] {
            try await checkWake(savedHost: address, signed: [192, 168, 1, 10], replies: 9)
        }
    }

    func testWakeKeepsAnExplicitVPNRoute() async throws {
        try await checkWake(savedHost: "100.64.1.4", signed: [100, 64, 1, 4])
    }

    private func checkWake(savedHost: String, signed: [UInt8], replies: Int = 1) async throws {
        let keys = InMemoryKeyStore()
        let hostID = id16(21)
        let key = clientKey(11, 12)
        var ring = KeyRing.fresh(hostId: hostID)
        XCTAssertEqual(ring.add(key), .added)
        ring.apply(SlotStatus(held: [(key.devId, .active)]))
        try keys.save(ring)
        let token = PairingStore.reference(hostID)
        let saved = UserDefaults.standard.object(forKey: WakeCards.key)
        defer { UserDefaults.standard.set(saved, forKey: WakeCards.key) }
        let host = FakeUDPHost()
        let pairings = PairingStore(storage: MemoryPairingStorage())
        let routes = OSAllocatedUnfairLock(initialState: [String]())
        let manager = ConnectionManager(udpReceiver: { LoopbackRoute($0, routes) }, pairingStore: pairings, privateKeys: keys)
        defer { manager.cancel() }
        manager.makePCBrowser = { FakePCBrowser() }
        manager.connect(target: .udp(host: savedHost, port: host.port))
        manager.cancel()
        let address = PairingStore.address(host: savedHost, port: host.port)
        try pairings.save(token: token, hostName: "Studio", address: address)
        WakeCards.save(WakeCard(payload), for: token)
        manager.localRoute = { [route] _, _ in route }
        manager.sendWake = { _, _ in true }
        manager.timing.wakeLimitSeconds = 4.0
        manager.problem = .noReply(usb: false)
        for _ in 0..<100 where manager.wakeState == nil { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(manager.wakeState, .ready)
        routes.withLock { $0.removeAll() }
        manager.wake()
        let answered = await Task.detached {
            for _ in 0..<replies {
                let sent = host.answerIdentify(token: Data(), addresses: [Data(signed)]) { body in
                    Data(HMAC<SHA256>.authenticationCode(for: Data("identify".utf8) + body, using: key.kDev.symmetricKey))
                }
                if !sent { return false }
            }
            return true
        }.value
        XCTAssertTrue(answered)
        for _ in 0..<100 where manager.state != .connecting { try await Task.sleep(for: .milliseconds(10)) }
        let adapter = try XCTUnwrap(WakeCard(payload)).host
        let expected = replies > 1 ? [savedHost, adapter] : [savedHost == "studio.local" ? adapter : savedHost]
        XCTAssertEqual(routes.withLock { $0 }, expected + [savedHost])
        XCTAssertEqual(manager.state, .connecting)
        XCTAssertEqual(manager.debugState.host, savedHost)
        XCTAssertEqual(manager.debugState.port, host.port)
        XCTAssertNil(manager.wakeState)
        XCTAssertNil(manager.problem)
        XCTAssertTrue(manager.forgetPairedHosts())
        XCTAssertNil(WakeCards.card(for: token))
    }

    func testWakeWaitsOnceAndChecksTheNetworkAgain() async throws {
        let saved = UserDefaults.standard.object(forKey: WakeCards.key)
        defer { UserDefaults.standard.set(saved, forKey: WakeCards.key) }
        let pairings = PairingStore(storage: MemoryPairingStorage())
        let token = Data([3] + Array(1...16))
        let host = FakeUDPHost()
        let manager = ConnectionManager(pairingStore: pairings)
        defer { manager.cancel() }
        manager.makePCBrowser = { FakePCBrowser() }
        manager.connect(target: .udp(host: "127.0.0.1", port: host.port))
        manager.cancel()
        try pairings.save(token: token, hostName: "Studio", address: PairingStore.address(host: "127.0.0.1", port: host.port))
        WakeCards.save(WakeCard(payload), for: token)
        XCTAssertEqual(WakeCards.card(for: token)?.bytes, payload)
        XCTAssertNil(WakeCards.card(for: Data(1...16)))
        XCTAssertEqual(manager.timing.wakeLimitSeconds, 60)
        manager.timing.wakeLimitSeconds = 0.25
        var packets = 0
        manager.sendWake = { card, _ in
            XCTAssertEqual(card.magicPacket.count, 102)
            packets += 1
            return true
        }
        for result in [ConnectionManager.WakeState.failed, .timedOut, .waiting] {
            manager.localRoute = { [route] _, _ in route }
            manager.problem = .pcAsleep
            for _ in 0..<100 where manager.wakeState == nil { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(manager.wakeState, .ready)
            if result == .failed { manager.localRoute = { _, _ in nil } }
            manager.wake()
            manager.wake()
            XCTAssertEqual(manager.wakeState, .waiting)
            try await Task.sleep(for: .milliseconds(result == .waiting ? 50 : 350))
            XCTAssertEqual(manager.wakeState, result)
            manager.cancel()
            XCTAssertNil(manager.wakeState)
        }
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertNil(manager.wakeState)
        XCTAssertEqual(packets, 2)
        WakeCards.save(WakeCard(Data(count: 12)), for: token)
        XCTAssertNil(WakeCards.card(for: token))
    }
}

private final class MemoryPairingStorage: PairingStorage {
    var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

private final class LoopbackRoute: MediaLink {
    let underlying: UDPReceiver
    var datagrams: MediaDatagrams { underlying.datagrams }
    var controlQueue: DispatchQueue { underlying.controlQueue }
    var onConnectionEstablished: (() -> Void)?
    var onError: ((LinkError) -> Void)?
    var onListenerReady: ((UInt16) -> Void)?
    var onClosed: (() -> Void)?
    let routes: OSAllocatedUnfairLock<[String]>
    init(_ port: UInt16, _ routes: OSAllocatedUnfairLock<[String]>) {
        underlying = UDPReceiver(port: port)
        self.routes = routes
    }
    func start(host: String) -> Bool {
        routes.withLock { $0.append(host) }
        underlying.onError = onError
        underlying.onConnectionEstablished = onConnectionEstablished
        underlying.onListenerReady = onListenerReady
        return underlying.start(host: "127.0.0.1")
    }
    func send(_ data: Data) { underlying.send(data) }
    func stop() { underlying.stop() }
}

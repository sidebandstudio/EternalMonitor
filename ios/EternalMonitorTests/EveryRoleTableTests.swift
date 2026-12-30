import os
import XCTest
@testable import EternalMonitor

/// The app's side of `proto/testdata/every_role.json`: every role of this
/// device meets a made-up PC in every mode, which answers nothing but what the
/// table says. That the real program answers just that is in
/// host/src/transport/v3/tests/every_role.rs, and the two meet in
/// scripts/e2e_every_role.sh.
@MainActor
final class EveryRoleTableTests: XCTestCase {
    private struct Table: Decodable {
        struct Device: Decodable { let name: String, settings: [[String: Bool]], asks: [String] }
        struct Row: Decodable {
            let computer: String, device: String, connected: Bool, picture: Bool, buttons: Bool, hears: [String], says: String?
        }
        let computers: [String: String], devices: [Device], rows: [Row]
    }

    private static let features: [String: UInt16] = [
        "FEATURE_WANTS_INPUT": Hello2.featureWantsInput, "FEATURE_TABLET": Hello2.featureTablet,
        "FEATURE_ONLY_DECK": Hello2.featureOnlyDeck,
    ]
    private static let hostCaps: [String: UInt16] = [
        "HOSTCAP_DECK": HelloAck.hostCapDeck, "HOSTCAP_TABLET": HelloAck.hostCapTablet,
        "HOSTCAP_CONTIGUOUS_FRAME_SEQ": HelloAck.hostCapContiguousFrameSeq,
    ]
    /// What makes the roles in the app.
    private static let keys = ["controlPC", "drawingMode", "onlyDeck"]
    private var table: Table!

    override func setUp() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "every_role", withExtension: "json", subdirectory: "testdata"))
        table = try JSONDecoder().decode(Table.self, from: Data(contentsOf: url))
        let store = RecentConnectionStore.shared, saved = store.connections
        let defaults = (Self.keys + ["allowUSB", "autoReconnect", "recentConnections", "lastHost", "lastPort"])
            .map { ($0, UserDefaults.standard.object(forKey: $0)) }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in defaults { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    private func bits(_ names: [String], _ known: [String: UInt16]) throws -> UInt16 {
        try names.reduce(0) { try $0 | XCTUnwrap(known[$1], $1) }
    }

    /// A new mode doesn't compile here until it has a name, and a name needs
    /// its rows. Each way the three settings can stand is one device's.
    func testTheTableHasEveryModeAndEveryRole() {
        let modes = ScreenControls.Mode.allCases.map { mode in
            switch mode {
            case .mirror: "mirror"
            case .secondScreen: "second"
            case .tablet: "tablet"
            }
        }
        XCTAssertEqual(Set(modes), Set(table.computers.keys))
        let settings = table.devices.flatMap(\.settings)
        XCTAssertEqual(settings.count, 1 << Self.keys.count)
        XCTAssertEqual(Set(settings).count, settings.count)
        for one in settings { XCTAssertEqual(Set(one.keys), Set(Self.keys)) }
        for computer in table.computers.keys {
            for device in table.devices {
                XCTAssertEqual(table.rows.filter { $0.computer == computer && $0.device == device.name }.count, 1, "\(computer) \(device.name)")
            }
        }
    }

    func testTheCableAsksForTheSame() throws {
        let roles = Self.features.values.reduce(0, |)
        for device in table.devices {
            for settings in device.settings {
                let asks = ConnectionManager.featureCaps(wantsInput: settings["controlPC"]! || settings["drawingMode"]!, wantsAudio: true,
                                                         isUSB: true, onlyDeck: settings["onlyDeck"]!)
                XCTAssertEqual(asks & roles, try bits(device.asks, Self.features), device.name)
            }
        }
    }

    func testEveryRoleTakesTheAnswerOfEveryMode() async throws {
        let roles = Self.features.values.reduce(0, |)
        for row in table.rows {
            let device = try XCTUnwrap(table.devices.first { $0.name == row.device })
            let caps = try bits(row.hears, Self.hostCaps)
            for settings in device.settings {
                let of = "\(row.device) \(settings), \(row.computer)"
                for (key, on) in settings { UserDefaults.standard.set(on, forKey: key) }
                let host = FakeUDPHost()
                let manager = ConnectionManager(pairingStore: PairingStore(storage: NoPairings()))
                manager.findPCs = { _ in [] }
                defer { manager.cancel() }
                manager.connect(host: "127.0.0.1", port: host.port)
                let status: HelloStatus = row.connected ? .ok : .tabletNeedsInput
                let asked = await Task.detached {
                    host.acceptSession(status: status, hostCaps: caps, authToken: Data(repeating: 0, count: 16))
                }.value
                XCTAssertTrue(asked, of)
                let hello = try XCTUnwrap(host.lastHello)
                XCTAssertEqual(hello.featureCaps & roles, try bits(device.asks, Self.features), of)
                guard row.connected else {
                    try await until("turned down: \(of)") { manager.connectionError != nil }
                    XCTAssertEqual(manager.problem, .tabletNeedsInput, of)
                    XCTAssertEqual(manager.connectionError, row.says, of)
                    XCTAssertFalse(UserDefaults.standard.bool(forKey: "controlPC"), of)
                    XCTAssertEqual(manager.state, .disconnected, of)
                    continue
                }
                if row.picture {
                    try await until("the answer: \(of)") { manager.hostInfo != nil }
                    let frame = try FakeUDPHost.keyframe(), done = OSAllocatedUnfairLock(initialState: false)
                    let picture = Task.detached { host.sendKeyframe(frame) { done.withLock { $0 } } }
                    defer { done.withLock { $0 = true } }
                    try await until("the picture: \(of)") { manager.state == .connected }
                    done.withLock { $0 = true }
                    await picture.value
                }
                try await until("connected: \(of)") { manager.state == .connected }
                XCTAssertNil(manager.connectionError, of)
                XCTAssertEqual(manager.sessionHasDeck, row.buttons, of)
                XCTAssertEqual(manager.sessionOnlyDeck, settings["onlyDeck"], of)
                XCTAssertEqual(manager.sessionTabletMode, row.hears.contains("HOSTCAP_TABLET"), of)
            }
        }
    }

    private func until(_ description: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(15)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }
}

private final class NoPairings: PairingStorage {
    func records() throws -> [PairingRecord] { [] }
    func save(account: String, token: Data) throws {}
    func remove(account: String?) throws {}
}

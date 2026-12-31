import SwiftUI
import XCTest
@testable import EternalMonitor

/// An iPad with 0.3.6 or 0.3.9 on it, where every setting was changed, gets
/// this version. Both wrote the same values. What 0.3.9 keeps for the
/// graphics tablet is in ControlPanelTests.
@MainActor
final class UpgradeTests: XCTestCase {
    private static let stored: [String: Any] = [
        "targetFPS": 30, "playPCaudio": false, "showHUD": false, "keepScreenAwake": false, "pictureFit": "fill",
        "allowUSB": false, "autoReconnect": false, "autoResumeOnForeground": false, "controlPC": false,
        "commandAsControl": false, "drawingMode": true, "appLanguage": "de", "checkForUpdates": false,
        "automaticallyShareDiagnostics": false, "lastHost": "127.0.0.1", "lastPort": 9955,
    ]

    override func setUp() async throws {
        // This version adds two, which aren't there yet.
        for key in Array(Self.stored.keys) + ["returnToLastPC", "returnByCable"] {
            let before = UserDefaults.standard.object(forKey: key)
            UserDefaults.standard.set(Self.stored[key], forKey: key)
            addTeardownBlock { UserDefaults.standard.set(before, forKey: key) }
        }
        let recents = RecentConnectionStore.shared, before = recents.connections
        addTeardownBlock { @MainActor in recents.connections = before }
    }

    private func until(_ description: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(20)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    private func stream(_ host: FakeUDPHost) async throws -> ConnectionManager {
        let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 5, reconnectGraceSeconds: 0.1, reconnectBackoffSeconds: { _ in 0.05 }))
        manager.findPCs = { _ in [] }
        manager.connect(host: "127.0.0.1", port: host.port)
        let accepted = await Task.detached {
            host.acceptSession(hostCaps: HelloAck.hostCapScreenControls | HelloAck.hostCapKeyboard, authToken: Data(repeating: 0, count: 16))
        }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
        try await until("handshake") { manager.hostInfo != nil }
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming") { manager.state == .connected }
        return manager
    }

    func testEveryChoiceIsKept() throws {
        let settings = AppSettings()
        XCTAssertEqual(settings.targetFPS, 30)
        XCTAssertEqual(settings.pictureFit, .fill)
        for (name, value) in ["sound": settings.playPCaudio, "numbers": settings.showHUD, "screen on": settings.keepScreenAwake,
                              "cable": settings.allowUSB, "connect": settings.autoReconnect, "resume": settings.autoResumeOnForeground,
                              "touch": settings.controlPC, "command key": settings.commandAsControl] {
            XCTAssertFalse(value, name)
        }
        XCTAssertTrue(settings.drawingMode)
        XCTAssertEqual(settings.lastHost, "127.0.0.1")
        XCTAssertEqual(settings.lastPort, 9955)
        XCTAssertEqual(LanguageStore().current, .de)
        XCTAssertFalse(UpdateChecker().automatic)
        XCTAssertFalse(DiagnosticsUpload(directory: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString),
                                         configuration: nil, automaticallyFlush: false).enabled)
        XCTAssertFalse(FirstRun.isFreshInstall(saved: Self.stored, hasPairings: false))
        XCTAssertTrue(FirstRun.hasReachedComputer(saved: Self.stored, hasPairings: false))
    }

    /// The PCs listed before, as those versions saved them. 0.3.4 and older
    /// had no names.
    func testTheListOfPCsIsKept() throws {
        let saved = #"[{"host":"192.168.1.20","port":9955,"lastUsed":788000000.5,"isUSB":false,"name":"Desk PC","found":true},"#
            + #"{"host":"192.168.1.30","port":9876,"lastUsed":770000000,"isUSB":false},"#
            + #"{"host":"Desk PC","port":9877,"lastUsed":760000000,"isUSB":true}]"#
        let list = try JSONDecoder().decode([RecentConnection].self, from: Data(saved.utf8))
        XCTAssertEqual(list.map(\.host), ["192.168.1.20", "192.168.1.30", "Desk PC"])
        XCTAssertEqual(list.map(\.port), [9955, 9876, 9877])
        XCTAssertEqual(list.map(\.name), ["Desk PC", nil, nil])
        XCTAssertEqual(list.map(\.isUSB), [false, false, true])
    }

    /// With the PC: what it hears, and what happens when the session ends.
    func testEveryChoiceStillDoesWhatItDid() async throws {
        UserDefaults.standard.set(false, forKey: "drawingMode")
        UIApplication.shared.isIdleTimerDisabled = true
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        let hello = try XCTUnwrap(host.lastHello)
        XCTAssertEqual(hello.preferredFPS, 30)
        XCTAssertEqual(hello.featureCaps & Hello2.featureWantsInput, 0, "touch is off")
        XCTAssertEqual(hello.featureCaps & Hello2.featureWantsAudio, 0, "the sound stays on the PC")
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled, "the screen may turn off")
        host.sendScreen(ScreenState(handled: 0, can: 0x3E, busy: 0, modes: 0x0E, mode: 2, side: 2, turn: 1, text: 2, fit: 0), seq: 10)
        let wishes = await Task.detached { host.wishes() }.value
        XCTAssertEqual(wishes, [Wish(number: 1, kind: 5, value: 2)], "the PC hears of the filled screen")

        manager.handleAppBackgrounded()
        manager.handleAppForegrounded()
        XCTAssertEqual(manager.state, .disconnected, "it doesn't resume")
        manager.returnToLastPC()
        XCTAssertEqual(manager.state, .disconnected, "nor connect when the app opens")
    }

    /// The first start of this version. 0.3 kept the PC and its pairing, and
    /// nothing about going back to it.
    func testTheFirstStartGoesBackToThePairedPC() async throws {
        let host = FakeUDPHost(), token = Data(repeating: 7, count: 16), defaults = UserDefaults.standard
        defaults.set(Int(host.port), forKey: "lastPort")
        func opened(paired: Bool = true) throws -> ConnectionManager {
            defaults.removeObject(forKey: "returnToLastPC")
            let pairings = PairingStore(storage: Pairings())
            if paired { try pairings.save(token: token, hostName: "Desk PC", address: PairingStore.address(host: "127.0.0.1", port: host.port)) }
            let manager = ConnectionManager(timing: .init(connectTimeoutSeconds: 5), pairingStore: pairings)
            manager.findPCs = { _ in [] }
            manager.returnToLastPC()
            return manager
        }
        XCTAssertEqual(try opened().state, .disconnected, "Connect by itself is off")

        defaults.set(true, forKey: "autoReconnect")
        defaults.set(true, forKey: "autoResumeOnForeground")
        XCTAssertEqual(try opened(paired: false).state, .disconnected, "nothing says which PC it was")
        let manager = try opened()
        defer { manager.cancel() }
        XCTAssertEqual(ConnectFacts(manager).screen, .returning)
        let accepted = await Task.detached { host.acceptSession(authToken: token) }.value
        XCTAssertTrue(accepted, "the iPad never asked its PC")
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming without a tap") { manager.state == .connected }

        // Somebody ended it since: that is remembered as before.
        manager.cancel()
        XCTAssertEqual(defaults.object(forKey: "returnToLastPC") as? Bool, false)
        manager.returnToLastPC()
        XCTAssertEqual(manager.state, .disconnected)
    }

    func testALostPCIsLeftAlone() async throws {
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        host.sendBye(.hostShuttingDown)
        try await until("ended") { manager.state == .disconnected }
        let attempts = await Task.detached { host.helloAttempts(within: 1.5) }.value
        XCTAssertEqual(attempts, 0)
    }

    /// Drawing needs input, and has no sound.
    func testDrawingModeStillDraws() async throws {
        UserDefaults.standard.set(true, forKey: "playPCaudio")
        let host = FakeUDPHost()
        let manager = try await stream(host)
        defer { manager.cancel() }
        XCTAssertTrue(manager.sessionDrawingMode)
        let features = try XCTUnwrap(host.lastHello).featureCaps
        XCTAssertNotEqual(features & Hello2.featureWantsInput, 0)
        XCTAssertEqual(features & Hello2.featureWantsAudio, 0)
    }
}

private final class Pairings: PairingStorage {
    private var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

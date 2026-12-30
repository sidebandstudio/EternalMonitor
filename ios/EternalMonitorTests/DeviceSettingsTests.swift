import XCTest
@testable import EternalMonitor

/// This device's settings, shown and changed on the PC.
@MainActor
final class DeviceSettingsTests: XCTestCase {
    private typealias Kind = DeviceSettings.Kind
    nonisolated private static let caps = HelloAck.hostCapDeviceSettings | HelloAck.hostCapKeyboard

    override func setUp() async throws {
        let store = RecentConnectionStore.shared
        let saved = store.connections
        let keys = ["recentConnections", "lastHost", "lastPort", "allowUSB", "autoReconnect", "returnToLastPC", "controlPC",
                    "keepScreenAwake", "tablet.tool", "tablet.scale", "targetFPS", "showHUD", "commandAsControl", "drawingMode", "onlyDeck",
                    DeviceSettings.fingersAreTouchKey,
                    DeviceName.key, ConnectionManager.settingsOnPCKey, DeviceSettings.untoldKey]
        let before = keys.map { ($0, UserDefaults.standard.object(forKey: $0)) }
        for key in keys { UserDefaults.standard.removeObject(forKey: key) }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        UserDefaults.standard.set(false, forKey: "onlyDeck")
        UserDefaults.standard.set(false, forKey: "drawingMode")
        addTeardownBlock { @MainActor in
            store.connections = saved
            for (key, value) in before { UserDefaults.standard.set(value, forKey: key) }
        }
    }

    // MARK: - The settings themselves

    private static func wish(_ number: UInt32, _ kind: Kind, _ value: UInt8, revision: UInt32 = 0) -> DeviceWish {
        DeviceWish(number: number, revision: revision, kind: kind.rawValue, value: Data([value]))
    }

    private func take(_ settings: inout DeviceSettings, _ wishes: DeviceWish..., fixed: Set<Kind> = []) -> [Kind] {
        settings.take(DeviceAsk(wishes: wishes), fixed: fixed).map(\.kind)
    }

    func testAWishCountsOnce() {
        var settings = DeviceSettings([.touch: Data([0])])
        XCTAssertEqual(take(&settings, Self.wish(1, .touch, 1)), [.touch])
        XCTAssertEqual(settings.values[.touch], Data([1]))
        XCTAssertEqual(take(&settings, Self.wish(1, .touch, 1), Self.wish(2, .screenOn, 0)), [.screenOn])
        XCTAssertEqual(settings.handled, 2)
    }

    func testWhatWasChangedHereSinceWins() {
        var settings = DeviceSettings([.touch: Data([1]), .screenOn: Data([1])])
        let seen = settings.revision
        XCTAssertTrue(settings.update([.touch: Data([0]), .screenOn: Data([1])]))
        XCTAssertFalse(settings.update([.touch: Data([0]), .screenOn: Data([1])]))
        XCTAssertEqual(take(&settings, Self.wish(1, .touch, 1, revision: seen), Self.wish(2, .screenOn, 0, revision: seen)), [.screenOn])
        XCTAssertEqual(settings.values[.touch], Data([0]))
        XCTAssertEqual(settings.handled, 2, "it was read all the same")
        // Chosen after the PC saw the change.
        XCTAssertEqual(take(&settings, Self.wish(3, .touch, 1, revision: settings.revision)), [.touch])
    }

    func testOnlyWhatMakesSenseIsTaken() {
        var settings = DeviceSettings()
        let wrong: [(Kind, UInt8)] = [(.touch, 2), (.drawWith, 0), (.drawingArea, 19), (.drawingArea, 101), (.frameRate, 59), (.commandKey, 3)]
        for (at, (kind, value)) in wrong.enumerated() {
            XCTAssertEqual(take(&settings, Self.wish(UInt32(at + 1), kind, value)), [], "\(kind) \(value)")
        }
        // A setting from a later version.
        XCTAssertEqual(settings.take(DeviceAsk(wishes: [DeviceWish(number: 7, revision: 0, kind: 200, value: Data([1]))]), fixed: []).count, 0)
        XCTAssertEqual(settings.handled, 7)
        XCTAssertEqual(take(&settings, Self.wish(8, .touch, 1), fixed: [.touch]), [])
        XCTAssertEqual(take(&settings, Self.wish(9, .frameRate, 120), Self.wish(10, .drawingArea, 40)), [.frameRate, .drawingArea])
    }

    func testWithoutAPencilThePCHasNoToolToChoose() {
        let all = Set(DeviceSettings.current(takesPencil: true).keys)
        XCTAssertEqual(all, Set(Kind.allCases))
        XCTAssertEqual(all.subtracting(DeviceSettings.current(takesPencil: false).keys), [.drawWith, .drawingMode])
    }

    /// A mouse until the PC says otherwise.
    func testFingersWorkAsTheMouseUntilThePCSaysOtherwise() {
        XCTAssertEqual(DeviceSettings.current()[.fingers], Data([1]))
        XCTAssertFalse(AppSettings().fingersAreTouch)
        var settings = DeviceSettings(DeviceSettings.current())
        XCTAssertEqual(take(&settings, Self.wish(1, .fingers, 3), Self.wish(2, .fingers, 0)), [])
        XCTAssertEqual(take(&settings, Self.wish(3, .fingers, 2)), [.fingers])
        let open = AppSettings()
        DeviceSettings.set(.fingers, Data([2]))
        open.reload()
        XCTAssertTrue(open.fingersAreTouch)
        XCTAssertEqual(DeviceSettings.current()[.fingers], Data([2]))
        DeviceSettings.set(.fingers, Data([1]))
        open.reload()
        XCTAssertFalse(open.fingersAreTouch)
    }

    /// By the rule for every name (`ComputerTests`).
    func testANameIsOneCleanLineThatFits() {
        XCTAssertEqual(DeviceName.clean("  Sam's\u{0007}iPad\n"), "Sam's iPad")
        XCTAssertEqual(DeviceName.clean("\u{200B} \u{200D}\u{202E}"), "", "nobody could see it")
        let long = DeviceName.clean(String(repeating: "🖥", count: 40))
        XCTAssertLessThanOrEqual(long.utf8.count, Hello2.maxNameLength)
        XCTAssertTrue(long.hasSuffix("…"))
    }

    // MARK: - In a session

    private func until(_ description: String, seconds: Double = 15, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    private func stream(_ host: FakeUDPHost, caps: UInt16 = caps, paired: Bool = true, picture: Bool = true,
                        beforeItAnswers: (ConnectionManager, AppSettings) -> Void = { _, _ in }) async throws -> (ConnectionManager, AppSettings) {
        var timing = ConnectionManager.Timing(connectTimeoutSeconds: 5)
        timing.noteOnSeconds = 1
        timing.noteOffSeconds = 1
        let store = PairingStore(storage: MemoryPairingStorage())
        if paired {
            try store.save(token: Data(17...32), hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: host.port))
        }
        let manager = ConnectionManager(timing: timing, pairingStore: store)
        let settings = AppSettings()
        manager.settings = settings
        manager.isInFront = { true }
        manager.noteCanBeSeen = true
        manager.findPCs = { _ in [] }
        manager.connect(host: "127.0.0.1", port: host.port)
        beforeItAnswers(manager, settings)
        let accepted = await Task.detached { host.acceptSession(hostCaps: caps) }.value
        XCTAssertTrue(accepted)
        try await until("handshake") { manager.hostInfo != nil }
        if picture {
            host.sendKeyframe(try FakeUDPHost.keyframe())
            try await until("streaming") { manager.state == .connected }
        }
        return (manager, settings)
    }

    /// The device ends its session and starts another, with a picture.
    private func comeBack(_ manager: ConnectionManager, _ host: FakeUDPHost, drawing: Bool) async throws {
        let again = await Task.detached { host.acceptSession(hostCaps: Self.caps) }.value
        XCTAssertTrue(again)
        try await until("the new session") { manager.sessionDrawingMode == drawing && manager.hostInfo != nil }
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming again") { manager.state == .connected }
    }

    private static func drawingMode(_ on: UInt8) -> [DeviceWish] { [wish(1, .drawingMode, on)] }

    private func said(_ host: FakeUDPHost, where condition: @escaping @Sendable (DeviceState) -> Bool = { _ in true }) async throws -> DeviceState {
        let state = await Task.detached { host.deviceState(where: condition) }.value
        return try XCTUnwrap(state)
    }

    nonisolated private static func value(_ kind: DeviceSettings.Kind, _ state: DeviceState) -> UInt8? {
        state.settings.first { $0.kind == kind.rawValue }?.value.first
    }

    func testWiFiAsksForMediaOnTheReturnPathEvenWithAnEphemeralLocalPort() async throws {
        let host = FakeUDPHost()
        let (manager, _) = try await stream(host)
        defer { manager.cancel() }
        XCTAssertGreaterThan(try XCTUnwrap(manager.debugState.listenerReadyPort), 0)
        XCTAssertEqual(try XCTUnwrap(host.lastHello).listenPort, 0)
    }

    func testThePCTurnsTouchOnAndTheDeviceTakesItBack() async throws {
        UserDefaults.standard.set(false, forKey: "controlPC")
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host)
        defer { manager.cancel() }
        XCTAssertNotEqual((host.lastHello?.featureCaps ?? 0) & Hello2.featureDeviceSettings, 0)
        XCTAssertFalse(manager.sessionWantsInput)
        let first = try await said(host)
        XCTAssertEqual(first.flags, DeviceState.allows)
        XCTAssertEqual(Self.value(.touch, first), 0)
        host.sendDeviceAsk([DeviceWish(number: 1, revision: first.revision, kind: Kind.touch.rawValue, value: Data([1]))], seq: 10)
        let on = try await said(host) { $0.handled == 1 }
        XCTAssertEqual(on.flags, DeviceState.allows | DeviceState.sendsInput)
        XCTAssertEqual(Self.value(.touch, on), 1)
        XCTAssertTrue(settings.controlPC)
        XCTAssertTrue(manager.sessionWantsInput)
        XCTAssertEqual(manager.note, .touchOn)
        manager.takeBack()
        XCTAssertFalse(settings.controlPC)
        XCTAssertEqual(manager.note, .touchOff)
        let off = try await said(host) { $0.flags & DeviceState.sendsInput == 0 }
        XCTAssertEqual(Self.value(.touch, off), 0)
        // The PC's wish from before it knew comes too late.
        host.sendDeviceAsk([DeviceWish(number: 2, revision: on.revision, kind: Kind.touch.rawValue, value: Data([1]))], seq: 11)
        _ = try await said(host) { $0.handled == 2 }
        XCTAssertFalse(settings.controlPC)
        XCTAssertFalse(manager.sessionWantsInput)
        try await until("the note goes") { manager.note == nil }
    }

    /// Settings or the panel can be over it.
    func testTheNoteWaitsUntilItCanBeRead() async throws {
        UserDefaults.standard.set(false, forKey: "controlPC")
        let host = FakeUDPHost()
        let (manager, _) = try await stream(host)
        defer { manager.cancel() }
        manager.noteCanBeSeen = false
        host.sendDeviceAsk([Self.wish(1, .touch, 1)], seq: 10)
        try await until("the note") { manager.note == .touchOn }
        // Longer than it shows.
        try await Task.sleep(for: .seconds(1.5))
        XCTAssertEqual(manager.note, .touchOn)
        manager.noteCanBeSeen = true
        XCTAssertEqual(manager.note, .touchOn)
        try await until("the note goes") { manager.note == nil }
    }

    func testAChangeHereReachesThePCAtOnce() async throws {
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host)
        defer { manager.cancel() }
        manager.maximumFPS = { _ in 120 }
        _ = try await said(host)
        settings.targetFPS = 60
        let state = try await said(host) { Self.value(.frameRate, $0) == 60 }
        XCTAssertEqual(state.preferredFPS, 60)
        XCTAssertEqual(manager.sessionFrameRate, 60)
    }

    func testThePCNamesTheDevice() async throws {
        let host = FakeUDPHost()
        let (manager, _) = try await stream(host)
        defer { manager.cancel() }
        _ = try await said(host)
        host.sendDeviceAsk([DeviceWish(number: 1, revision: 0, kind: Kind.name.rawValue, value: Data("Studio iPad".utf8))], seq: 10)
        let named = try await said(host) { $0.handled == 1 }
        XCTAssertEqual(named.settings.first { $0.kind == Kind.name.rawValue }?.value, Data("Studio iPad".utf8))
        XCTAssertEqual(DeviceName.current(), "Studio iPad")
        XCTAssertNil(manager.note)
        // No name is the one it had at first.
        host.sendDeviceAsk([DeviceWish(number: 2, revision: 0, kind: Kind.name.rawValue, value: Data())], seq: 11)
        let unnamed = try await said(host) { $0.handled == 2 }
        XCTAssertEqual(unnamed.settings.first { $0.kind == Kind.name.rawValue }?.value, Data(UIDevice.current.name.utf8))
    }

    /// Someone chooses here in the moment before an older wish is read.
    func testAChoiceMadeHereAnInstantBeforeWins() async throws {
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host)
        defer { manager.cancel() }
        let first = try await said(host)
        host.sendDeviceAsk([Self.wish(1, .frameRate, 30, revision: first.revision)], seq: 10)
        // It arrives while this thread is busy, and is read after the choice.
        Thread.sleep(forTimeInterval: 0.5)
        settings.targetFPS = 120
        let answer = try await said(host) { $0.handled == 1 }
        XCTAssertEqual(settings.targetFPS, 120)
        XCTAssertEqual(Self.value(.frameRate, answer), 120)
    }

    /// Nobody typed a code for this PC: it may stream, and no more.
    func testAPCThatIsNotPairedChangesNothing() async throws {
        UserDefaults.standard.set(false, forKey: "controlPC")
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host, paired: false)
        defer { manager.cancel() }
        let state = try await said(host)
        XCTAssertEqual(state.flags, 0)
        XCTAssertEqual(state.settings, [])
        XCTAssertFalse(manager.pcHasSettings)
        host.sendDeviceAsk([DeviceWish(number: 1, revision: 0, kind: Kind.touch.rawValue, value: Data([1]))], seq: 10)
        // Its next word is still about nothing it asked for.
        settings.keepScreenAwake.toggle()
        let next = try await said(host) { $0.revision != state.revision }
        XCTAssertEqual(next.handled, 0)
        XCTAssertFalse(settings.controlPC)
        XCTAssertNil(manager.note)
    }

    func testNobodyLooksAtTheAppSoNothingChanges() async throws {
        UserDefaults.standard.set(false, forKey: "controlPC")
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host)
        defer { manager.cancel() }
        manager.isInFront = { false }
        let ask = [DeviceWish(number: 1, revision: 0, kind: Kind.touch.rawValue, value: Data([1]))]
        host.sendDeviceAsk(ask, seq: 10)
        settings.showHUD.toggle()
        let state = try await said(host) { $0.revision > 0 }
        XCTAssertEqual(state.handled, 0)
        XCTAssertFalse(settings.controlPC)
        // The PC repeats it, and by now someone is back.
        manager.isInFront = { true }
        host.sendDeviceAsk(ask, seq: 11)
        _ = try await said(host) { $0.handled == 1 }
        XCTAssertTrue(settings.controlPC)
    }

    /// Everything as before: touch counts from the next session on.
    func testAnOlderPCKeepsTheSettingsHere() async throws {
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host, caps: HelloAck.hostCapKeyboard)
        defer { manager.cancel() }
        XCTAssertFalse(manager.pcHasSettings)
        settings.controlPC = false
        let heard = await Task.detached { host.deviceState(within: 1) }.value
        XCTAssertNil(heard)
        XCTAssertTrue(manager.sessionWantsInput)
        manager.cancel()
        XCTAssertFalse(manager.pcHasSettings, "and so it stays until another PC has them")
    }

    /// It lets the device control the PC while touch is off, so it is said
    /// and taken back the same way.
    func testThePCTurnsDrawingModeOnAndTheDeviceTakesItBack() async throws {
        try XCTSkipUnless(DeviceNoun.takesPencil, "Drawing mode is for the Pencil")
        UserDefaults.standard.set(false, forKey: "controlPC")
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host)
        defer { manager.cancel() }
        _ = try await said(host)
        host.sendDeviceAsk(Self.drawingMode(1), seq: 10)
        let answer = try await said(host) { $0.handled == 1 }
        XCTAssertEqual(Self.value(.drawingMode, answer), 1)
        try await comeBack(manager, host, drawing: true)
        XCTAssertTrue(settings.drawingMode)
        XCTAssertTrue(manager.sessionWantsInput)
        XCTAssertEqual(manager.note, .drawingOn)
        XCTAssertFalse(settings.allowUSB, "how it connects is chosen here")
        XCTAssertFalse(UserDefaults.standard.bool(forKey: "allowUSB"))

        manager.takeBack()
        XCTAssertFalse(settings.drawingMode)
        try await comeBack(manager, host, drawing: false)
        XCTAssertFalse(manager.sessionWantsInput)
        XCTAssertEqual(manager.note, .drawingOff)
        XCTAssertFalse(settings.controlPC)
    }

    /// Settings have a switch for it as well.
    func testDrawingModeTurnedOffHereCountsAtOnce() async throws {
        try XCTSkipUnless(DeviceNoun.takesPencil, "Drawing mode is for the Pencil")
        UserDefaults.standard.set(true, forKey: "drawingMode")
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host)
        defer { manager.cancel() }
        XCTAssertTrue(manager.sessionDrawingMode)
        XCTAssertNil(manager.note, "it was chosen here")
        settings.drawingMode = false
        manager.applyDrawingMode()
        try await comeBack(manager, host, drawing: false)
        XCTAssertNil(manager.note)
    }

    func testDrawingModeAskedForBeforeThePictureCountsWithIt() async throws {
        try XCTSkipUnless(DeviceNoun.takesPencil, "Drawing mode is for the Pencil")
        let host = FakeUDPHost()
        let (manager, _) = try await stream(host, picture: false)
        defer { manager.cancel() }
        _ = try await said(host)
        host.sendDeviceAsk(Self.drawingMode(1), seq: 10)
        _ = try await said(host) { $0.handled == 1 }
        XCTAssertFalse(manager.sessionDrawingMode)
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await comeBack(manager, host, drawing: true)
        XCTAssertEqual(manager.note, .drawingOn)
    }

    func testDrawingModeTurnedOffWhileItConnectsCounts() async throws {
        try XCTSkipUnless(DeviceNoun.takesPencil, "Drawing mode is for the Pencil")
        UserDefaults.standard.set(true, forKey: "drawingMode")
        let host = FakeUDPHost()
        let (manager, _) = try await stream(host, picture: false) { manager, settings in
            XCTAssertEqual(manager.state, .connecting)
            XCTAssertTrue(manager.sessionDrawingMode)
            settings.drawingMode = false
            manager.applyDrawingMode()
        }
        defer { manager.cancel() }
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await comeBack(manager, host, drawing: false)
        XCTAssertNil(manager.note, "it was chosen here")
    }

    // MARK: - The owner is told of what the PC turned on

    /// A change of the PC's mode ends the session.
    func testTouchIsSaidAgainWhenItsNoteWasCutShort() async throws {
        UserDefaults.standard.set(false, forKey: "controlPC")
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        let host = FakeUDPHost()
        let (manager, _) = try await stream(host)
        defer { manager.cancel() }
        manager.noteCanBeSeen = false
        host.sendDeviceAsk([Self.wish(1, .touch, 1)], seq: 10)
        try await until("the note") { manager.note == .touchOn }
        for told in [false, true] {
            host.sendBye(.error)
            try await until("the session ends") { manager.state != .connected }
            XCTAssertNil(manager.note)
            try await comeBack(manager, host, drawing: false)
            XCTAssertEqual(manager.note, told ? nil : .touchOn)
            manager.noteCanBeSeen = true
            try await until("the note goes") { manager.note == nil }
        }
        XCTAssertTrue(manager.sessionWantsInput)
    }

    /// Fingers do nothing in Drawing mode, so touch is said after it.
    func testTouchAndDrawingModeAreBothSaid() async throws {
        try XCTSkipUnless(DeviceNoun.takesPencil, "Drawing mode is for the Pencil")
        UserDefaults.standard.set(false, forKey: "controlPC")
        let host = FakeUDPHost()
        let (manager, settings) = try await stream(host)
        defer { manager.cancel() }
        _ = try await said(host)
        host.sendDeviceAsk([Self.wish(1, .touch, 1), Self.wish(2, .drawingMode, 1)], seq: 10)
        try await comeBack(manager, host, drawing: true)
        XCTAssertEqual(manager.note, .drawingOn)
        manager.takeBack()
        try await comeBack(manager, host, drawing: false)
        XCTAssertEqual(manager.note, .drawingOff)
        try await until("touch is said too") { manager.note == .touchOn }
        XCTAssertTrue(manager.sessionWantsInput)
        manager.takeBack()
        XCTAssertFalse(settings.controlPC)
        XCTAssertEqual(manager.note, .touchOff)
        try await until("fingers do nothing any more") { !manager.sessionWantsInput }
        try await until("the note goes") { manager.note == nil }
    }

    /// The app was closed in between.
    func testTouchTurnedOnByThePCIsSaidWhenTheAppIsBack() async throws {
        for chosenHere in [false, true] {
            UserDefaults.standard.set(false, forKey: "controlPC")
            let host = FakeUDPHost()
            let (manager, settings) = try await stream(host)
            manager.noteCanBeSeen = false
            host.sendDeviceAsk([Self.wish(1, .touch, 1)], seq: 10)
            try await until("the note") { manager.note == .touchOn }
            manager.cancel()
            if chosenHere {
                settings.controlPC = false
                settings.controlPC = true
            }
            let next = FakeUDPHost()
            let (later, _) = try await stream(next)
            XCTAssertEqual(later.note, chosenHere ? nil : .touchOn)
            later.cancel()
        }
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

import Darwin
import Network
import SwiftUI
import XCTest
@testable import EternalMonitor

/// A real TCP-backed FramedLink, as the USB tunnel delivers it, failing or
/// closing while a connection is being set up. FramedLink reports a failure
/// with onError and then onClosed; only an ordinary close is a removed cable.
@MainActor
final class USBLinkFailureTests: XCTestCase {
    private var previousAuto: Any?
    private var previousHost: Any?
    private var previousPort: Any?
    private var previousReturn: [String: Any?] = [:]
    private var previousPCs: [RecentConnection] = []
    /// Every socket a test opened, closed at teardown.
    private var sockets: [Int32] = []
    /// The far end of the newest cable.
    private var peer: Int32 = -1

    override func setUp() async throws {
        previousAuto = UserDefaults.standard.object(forKey: "autoReconnect")
        previousHost = UserDefaults.standard.object(forKey: "lastHost")
        previousPort = UserDefaults.standard.object(forKey: "lastPort")
        for key in ["returnToLastPC", "returnByCable", "cablePCAnswers"] { previousReturn[key] = UserDefaults.standard.object(forKey: key) }
        previousPCs = RecentConnectionStore.shared.connections
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        UserDefaults.standard.set(false, forKey: "cablePCAnswers")
    }

    override func tearDown() async throws {
        UserDefaults.standard.set(previousAuto, forKey: "autoReconnect")
        UserDefaults.standard.set(previousHost, forKey: "lastHost")
        UserDefaults.standard.set(previousPort, forKey: "lastPort")
        for (key, value) in previousReturn { UserDefaults.standard.set(value, forKey: key) }
        RecentConnectionStore.shared.connections = previousPCs
        sockets.forEach { Darwin.close($0) }
    }

    /// A ConnectionManager connecting over a FramedLink whose far end is
    /// `peer`, past the preamble.
    private func connectOverCable(timing: ConnectionManager.Timing = .init()) async throws -> (ConnectionManager, FramedLink) {
        let link = try await openCable()
        let manager = ConnectionManager(timing: timing)
        manager.connect(target: .usb(link))
        XCTAssertEqual(manager.state, .connecting)
        return (manager, link)
    }

    /// A FramedLink past the preamble, as the USB listener accepts it, whose
    /// far end becomes `peer`.
    private func openCable() async throws -> FramedLink {
        let server = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP)
        sockets.append(server)
        XCTAssertGreaterThanOrEqual(server, 0)
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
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
        var timeout = timeval(tv_sec: 3, tv_usec: 0)
        XCTAssertEqual(setsockopt(server, SOL_SOCKET, SO_RCVTIMEO, &timeout,
            socklen_t(MemoryLayout<timeval>.size)), 0)
        let connection = NWConnection(host: "127.0.0.1", port: NWEndpoint.Port(rawValue: port)!, using: .tcp)
        let link = FramedLink(connection: connection)
        let ready = expectation(description: "Valid USB preamble")
        link.onPreambleReady = { ready.fulfill() }
        link.validatePreamble()
        peer = accept(server, nil, nil)
        XCTAssertGreaterThanOrEqual(peer, 0)
        sockets.append(peer)
        _ = EMLinkFramer.preamble.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }
        await fulfillment(of: [ready], timeout: 3)
        return link
    }

    private func waitUntilDisconnected(_ manager: ConnectionManager) async throws {
        for _ in 0..<200 where manager.state != .disconnected {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        // Let any callback still queued behind the failure run.
        try await Task.sleep(nanoseconds: 200_000_000)
        XCTAssertEqual(manager.state, .disconnected)
    }

    func testCableFailureDuringSetupKeepsCableAdviceAfterTheLinkCloses() async throws {
        let (manager, link) = try await connectOverCable()
        defer { link.stop(); manager.cancel() }
        // A framing failure: FramedLink.fail sends onError, then onClosed.
        let invalid = Data([0, 0])
        _ = invalid.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }
        try await waitUntilDisconnected(manager)
        XCTAssertEqual(manager.problem, .usbFailed,
            "A failed USB link must keep the cable repair advice and Try again")
        XCTAssertEqual(manager.usbStatus, "USB: waiting for a cable")
    }

    func testOrdinaryCloseDuringSetupSaysTheCableWasDisconnected() async throws {
        let (manager, link) = try await connectOverCable()
        defer { link.stop(); manager.cancel() }
        // The far end closes cleanly: onClosed alone, as when the cable comes out.
        // A FIN, not close(): closing with the iPad's unread HELLO queued
        // would send a reset, which the link rightly reports as a failure.
        XCTAssertEqual(shutdown(peer, SHUT_WR), 0)
        try await waitUntilDisconnected(manager)
        XCTAssertEqual(manager.problem, .lost(.cableUnplugged))
        XCTAssertEqual(manager.usbStatus, "USB: waiting for a cable")
    }

    // MARK: Automatic reconnecting on: a cable that fails or closes during
    // setup falls back to the saved Wi-Fi PC, once.

    /// Saves `host` as the last Wi-Fi PC, in use until now, and turns
    /// automatic reconnecting on.
    private func enableWiFiFallback(to host: FakeUDPHost) {
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        enableWiFiFallback(host: "127.0.0.1", port: host.port)
    }

    private func enableWiFiFallback(host: String, port: UInt16) {
        UserDefaults.standard.set(host, forKey: "lastHost")
        UserDefaults.standard.set(Int(port), forKey: "lastPort")
        UserDefaults.standard.set(true, forKey: "returnToLastPC")
        UserDefaults.standard.set(false, forKey: "returnByCable")
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: host, port: port, lastUsed: .now, isUSB: false, name: "Test PC", found: false)]
    }

    private func assertFallsBackOnce(_ manager: ConnectionManager, to wifi: FakeUDPHost) async throws {
        try await waitUntilDisconnected(manager)
        // Falling back, not giving up: the banner says what is happening.
        XCTAssertEqual(manager.problem, .reconnecting(attempt: 1, of: 6))
        XCTAssertEqual(manager.diagnostics.filter { $0.message.hasPrefix("Connection lost") }.count, 1,
            "the reconnect decision must run exactly once")
        // The first retry waits one second; allow four.
        let attempts = await Task.detached { wifi.helloAttempts(within: 4) }.value
        XCTAssertEqual(attempts, 1, "exactly one Wi-Fi fallback attempt")
    }

    func testCableFailureDuringSetupFallsBackToWiFiOnce() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable()
        defer { link.stop(); manager.cancel() }
        let invalid = Data([0, 0])
        _ = invalid.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }
        try await assertFallsBackOnce(manager, to: wifi)
    }

    func testCleanCloseDuringSetupFallsBackToWiFiOnce() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable()
        defer { link.stop(); manager.cancel() }
        XCTAssertEqual(shutdown(peer, SHUT_WR), 0)
        try await assertFallsBackOnce(manager, to: wifi)
    }

    /// Reconnect timing short enough to run a whole cycle in seconds.
    private let fast = ConnectionManager.Timing(connectTimeoutSeconds: 0.4, reconnectGraceSeconds: 0.1,
        reconnectBackoffSeconds: { _ in 0.05 })

    /// Waits for the reconnect cycle to start and then to run out.
    private func waitForFallbackToGiveUp(_ manager: ConnectionManager) async throws {
        var started = false
        for _ in 0..<1000 {
            if manager.reconnectAttempt > 0 { started = true }
            if started && manager.reconnectAttempt == 0 { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("the Wi-Fi fallback never finished")
    }

    /// Every Wi-Fi fallback attempt times out: the user ends on the cable
    /// advice and Try again, not "Couldn't reconnect". Try again then goes
    /// back to the cable the advice is about, not to Wi-Fi.
    func testCableFailureAdviceSurvivesAnExhaustedWiFiFallback() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        // Try again must not open the app's real USB listener port.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let wifi = FakeUDPHost()  // never answers
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable(timing: fast)
        defer { link.stop(); manager.cancel() }
        let attempts = Task.detached { wifi.helloAttempts(within: 6) }
        let invalid = Data([0, 0])
        _ = invalid.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }
        try await waitForFallbackToGiveUp(manager)
        let attempted = await attempts.value
        XCTAssertEqual(attempted, 6, "all six Wi-Fi attempts ran")
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertEqual(manager.reconnectAttempt, 0)
        XCTAssertEqual(manager.problem, .usbFailed)
        manager.retry()
        XCTAssertEqual(manager.state, .disconnected, "Try again waits for the cable instead of connecting over Wi-Fi")
        XCTAssertNil(manager.problem)
        XCTAssertEqual(manager.usbStatus, "USB: off", "Try again went back to the cable listener")
        let retried = await Task.detached { wifi.helloAttempts(within: 1) }.value
        XCTAssertEqual(retried, 0, "no Wi-Fi attempt under the cable advice")
    }

    /// A later, more specific failure (the saved address doesn't resolve)
    /// replaces the cable advice when the fallback gives up.
    func testALaterSpecificFailureReplacesTheCableAdvice() async throws {
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        enableWiFiFallback(host: "eternalmonitor-test.invalid", port: 9876)
        let (manager, link) = try await connectOverCable(timing: fast)
        defer { link.stop(); manager.cancel() }
        // Every Wi-Fi attempt's lookup fails at once. A real lookup of an
        // .invalid name raced each attempt's 0.4 s timeout: on CI its answer
        // came too late, the attempts ended as plain timeouts, and the
        // cable advice rightly stayed.
        manager.makeUDPLink = { _ in UnresolvableLink() }
        let invalid = Data([0, 0])
        _ = invalid.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }
        try await waitForFallbackToGiveUp(manager)
        XCTAssertEqual(manager.reconnectAttempt, 0)
        XCTAssertEqual(manager.problem, .badAddress("eternalmonitor-test.invalid"))
    }

    // MARK: Who owns the reconnect cycle. A connection the user or a cable
    // starts replaces the automatic cycle, and a replaced cycle writes nothing.

    /// Waits between attempts long enough to tap Try again on a timed-out one.
    private let slowCycle = ConnectionManager.Timing(connectTimeoutSeconds: 0.4, reconnectGraceSeconds: 0.6,
        reconnectBackoffSeconds: { _ in 0.3 })

    private func until(_ description: String, seconds: Double = 10, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition(), Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), description)
    }

    private func injectFramingFailure() {
        let invalid = Data([0, 0])
        XCTAssertEqual(invalid.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }, 2)
    }

    /// A cable failure starts the fallback to `wifi`, which never answers.
    /// Returns once its first attempt has timed out and offers Try again.
    private func failCableIntoFallback(to wifi: FakeUDPHost, timing: ConnectionManager.Timing) async throws
        -> (ConnectionManager, FramedLink) {
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable(timing: timing)
        injectFramingFailure()
        try await until("the first Wi-Fi attempt times out") {
            manager.transportMode == "WiFi" && manager.state == .disconnected && manager.problem == .noReply(usb: false)
        }
        XCTAssertEqual(manager.reconnectAttempt, 1)
        return (manager, link)
    }

    func testTryAgainDuringTheFallbackEndsIt() async throws {
        let wifi = FakeUDPHost()
        let attempts = Task.detached { wifi.helloAttempts(within: 5) }
        let (manager, link) = try await failCableIntoFallback(to: wifi, timing: slowCycle)
        defer { link.stop(); manager.cancel() }
        // The screen says that the cable isn't working, so that is what Try
        // again is for.
        XCTAssertEqual(ConnectFacts(manager).obstacle, .problem(.usbFailed))
        manager.retry()
        XCTAssertNil(manager.problem)
        XCTAssertNil(manager.lostPC)
        XCTAssertEqual(manager.reconnectAttempt, 0, "Try again ends the automatic cycle")
        try await Task.sleep(for: .seconds(2))
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertNil(manager.problem, "the old cycle must not bring its problem back")
        let attempted = await attempts.value
        XCTAssertEqual(attempted, 1, "the fallback's first attempt, nothing after")
    }

    func testConnectingToAnotherPCDuringTheFallbackEndsIt() async throws {
        let wifi = FakeUDPHost()
        let other = FakeUDPHost()  // never answers either
        let attempts = Task.detached { wifi.helloAttempts(within: 5) }
        let (manager, link) = try await failCableIntoFallback(to: wifi, timing: slowCycle)
        defer { link.stop(); manager.cancel() }
        manager.connect(host: "127.0.0.1", port: other.port)
        XCTAssertEqual(manager.state, .connecting)
        XCTAssertNil(manager.problem)
        XCTAssertEqual(manager.reconnectAttempt, 0, "another PC ends the automatic cycle")
        try await until("the other PC times out") { manager.state == .disconnected }
        try await Task.sleep(for: .seconds(2))
        XCTAssertEqual(manager.problem, .noReply(usb: false))
        XCTAssertEqual(manager.reconnectAttempt, 0)
        let attempted = await attempts.value
        XCTAssertEqual(attempted, 1, "the fallback stops after its first attempt")
    }

    /// The PC the user picks answers only after the replaced cycle would have
    /// finished waiting for its own attempt. That cycle must not write its
    /// progress over the session that then streams.
    func testAReplacedCycleLeavesASuccessfulConnectionAlone() async throws {
        let wifi = FakeUDPHost()
        let other = FakeUDPHost()
        let timing = ConnectionManager.Timing(connectTimeoutSeconds: 1.5, reconnectGraceSeconds: 0.5,
            reconnectBackoffSeconds: { _ in 0.05 })
        let (manager, link) = try await failCableIntoFallback(to: wifi, timing: timing)
        defer { link.stop(); manager.cancel() }
        // The user's attempt has to stream after the PC's late answer, so it
        // gets a timeout a loaded machine can't run out.
        manager.timing.connectTimeoutSeconds = 60
        manager.connect(host: "127.0.0.1", port: other.port)
        // The replaced cycle would wake about 0.5 s from now.
        let accepted = await Task.detached { Thread.sleep(forTimeInterval: 1); return other.acceptSession() }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2 to the other PC")
        try await until("handshake") { manager.hostInfo != nil }
        other.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming") { manager.state == .connected }
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(manager.state, .connected)
        XCTAssertNil(manager.problem, "a replaced cycle must not show its progress over a working session")
        XCTAssertEqual(manager.reconnectAttempt, 0)
    }

    /// Backgrounding during the fallback ends it where running out would;
    /// foregrounding resumes with one attempt the old cycle can't touch.
    func testBackgroundingDuringTheFallbackEndsItAndForegroundingResumes() async throws {
        let defaults = UserDefaults.standard
        let previous = ["allowUSB", "autoResumeOnForeground"].map { ($0, defaults.object(forKey: $0)) }
        defer { previous.forEach { defaults.set($0.1, forKey: $0.0) } }
        // Foregrounding must not open the app's real USB listener port.
        defaults.set(false, forKey: "allowUSB")
        defaults.set(true, forKey: "autoResumeOnForeground")
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable(timing: fast)
        defer { link.stop(); manager.cancel() }
        injectFramingFailure()
        try await until("a Wi-Fi attempt is under way") { manager.transportMode == "WiFi" && manager.state == .connecting }
        manager.handleAppBackgrounded()
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertEqual(manager.reconnectAttempt, 0, "backgrounding ends the automatic cycle")
        XCTAssertEqual(manager.problem, .usbFailed, "the user comes back to the cable advice")
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(manager.state, .disconnected, "no reconnecting in the background")
        XCTAssertEqual(manager.problem, .usbFailed)
        manager.handleAppForegrounded()
        XCTAssertEqual(manager.state, .connecting, "foregrounding resumes")
        XCTAssertNil(manager.problem)
        try await until("the resumed attempt times out") { manager.state == .disconnected }
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(manager.problem, .noReply(usb: false))
        XCTAssertEqual(manager.reconnectAttempt, 0)
    }

    /// Plugged in while the PC streams over Wi-Fi, the cable takes over and
    /// says so for a moment. A cable that was picked by hand doesn't.
    func testTheCableTakesOverFromWiFiAndSaysSo() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        var timing = answering
        timing.cableNoticeSeconds = 0.5
        let manager = ConnectionManager(timing: timing)
        manager.connect(host: "127.0.0.1", port: wifi.port)
        let accepted = await Task.detached { wifi.acceptSession() }.value
        XCTAssertTrue(accepted)
        try await until("handshake") { manager.hostInfo != nil }
        wifi.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming over Wi-Fi") { manager.state == .connected }
        XCTAssertFalse(manager.nowUsingCable)
        let cable = try await plugIn(manager)
        defer { cable.stop(); manager.cancel() }
        XCTAssertEqual(manager.transportMode, "USB")
        await answer()
        try await until("the cable's session") { manager.hostInfo != nil }
        XCTAssertFalse(manager.nowUsingCable, "before its picture")
        try sendKeyframeOverCable()
        try await until("the notice") { manager.nowUsingCable }
        XCTAssertEqual(manager.state, .connected)
        try await until("the notice goes") { !manager.nowUsingCable }
    }

    /// A cable plugged in again ends the fallback, whether it is waiting
    /// between attempts or has a Wi-Fi attempt under way.
    func testReplugDuringTheFallbackEndsIt() async throws {
        let wifi = FakeUDPHost()
        for underWay in [false, true] {
            enableWiFiFallback(to: wifi)
            let (manager, link) = try await connectOverCable(timing: slowCycle)
            defer { link.stop(); manager.cancel() }
            injectFramingFailure()
            try await until("the fallback started") { manager.reconnectAttempt == 1 }
            if underWay {
                try await until("a Wi-Fi attempt is under way") {
                    manager.transportMode == "WiFi" && manager.state == .connecting
                }
            }
            let cable = try await openCable()
            defer { cable.stop() }
            manager.acceptUSBLink(cable)
            XCTAssertEqual(manager.transportMode, "USB", "under way: \(underWay)")
            XCTAssertEqual(manager.state, .connecting, "under way: \(underWay)")
            XCTAssertEqual(manager.reconnectAttempt, 0, "the cable ends the automatic cycle")
            try await until("the cable attempt times out") { manager.state == .disconnected }
            try await Task.sleep(for: .seconds(1.5))
            XCTAssertEqual(manager.transportMode, "USB", "no Wi-Fi attempt after the cable came back")
            XCTAssertEqual(manager.problem, .noReply(usb: true), "under way: \(underWay)")
            XCTAssertEqual(manager.reconnectAttempt, 0)
        }
    }

    // MARK: A PC that answers over the cable but sends no picture, then
    // connects the cable again by itself a second later.

    /// Answers the iPad's HELLO2 on the cable's far end `fd` as the PC
    /// `name` with pairing token `token`, then sends nothing more. False
    /// after five quiet seconds.
    nonisolated private static func acceptSession(on fd: Int32, name: String = "Test PC", token: Data = Data(17...32),
                                                  hostCaps: UInt16 = 0) -> Bool {
        hears(on: fd) { message in
            guard case .hello2(let hello) = message else { return nil }
            return FakeUDPHost.ack(nonce: hello.clientNonce, hostName: name, authToken: token, hostCaps: hostCaps)
        }
    }

    /// Reads the cable's far end `fd` until `answer` has one for a message,
    /// and sends that. False after five quiet seconds.
    nonisolated private static func hears(on fd: Int32, answer: (ControlMessage) -> Data?) -> Bool {
        var timeout = timeval(tv_sec: 0, tv_usec: 300_000)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var framer = EMLinkFramer(expectsPreamble: false)
        var buffer = [UInt8](repeating: 0, count: 4096)
        let deadline = Date().addingTimeInterval(5)
        while Date() < deadline {
            let count = recv(fd, &buffer, buffer.count, 0)
            guard count > 0, let datagrams = try? framer.append(Data(buffer.prefix(count))) else { continue }
            for datagram in datagrams {
                guard let message = Wire.parseControl(datagram)?.message, let reply = answer(message),
                      let framed = try? EMLinkFramer.encode(reply) else { continue }
                return framed.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) } == framed.count
            }
        }
        return false
    }

    /// The loop that blinked the PC's screen: every timeout closed the cable,
    /// the PC connected it again, and the iPad took it. At the limit the
    /// iPad stops taking the cable until Try again.
    func testRepeatedNoPictureOverTheCablePausesItUntilTryAgain() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        // Try again must not open the app's real USB listener port.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        var cables: [FramedLink] = []
        defer { cables.forEach { $0.stop() } }
        let (manager, first) = try await connectOverCable(timing: fast)
        defer { manager.cancel() }
        cables.append(first)
        for attempt in 1...NoPictureStreak.limit {
            if attempt > 1 {
                let cable = try await openCable()
                cables.append(cable)
                manager.acceptUSBLink(cable)
                XCTAssertEqual(manager.state, .connecting, "attempt \(attempt) takes the cable")
            }
            let fd = peer
            let accepted = await Task.detached { Self.acceptSession(on: fd) }.value
            XCTAssertTrue(accepted, "attempt \(attempt) never sent HELLO2")
            try await until("attempt \(attempt) times out") { manager.state == .disconnected }
            XCTAssertEqual(manager.problem, .noPicture, "attempt \(attempt)")
        }
        XCTAssertEqual(manager.usbStatus, "USB: disconnected", "the cable is paused")
        let refused = try await openCable()
        cables.append(refused)
        manager.acceptUSBLink(refused)
        XCTAssertEqual(manager.state, .disconnected, "the PC's next cable connection is not taken")
        XCTAssertEqual(manager.problem, .noPicture)

        manager.retry()
        XCTAssertNil(manager.problem)
        let again = try await openCable()
        cables.append(again)
        manager.acceptUSBLink(again)
        XCTAssertEqual(manager.state, .connecting, "Try again takes the cable again")
    }

    /// The full screen of buttons is there while the cable is gone, and stays
    /// until the PC has answered on it again. Its way back works in between.
    func testTheButtonsStayWhileTheCableComesBack() async throws {
        let previous = ["allowUSB", "onlyDeck"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        let previousPort = ProcessInfo.processInfo.environment["EM_USB_PORT"]
        defer {
            for (key, value) in previous { UserDefaults.standard.set(value, forKey: key) }
            if let previousPort { setenv("EM_USB_PORT", previousPort, 1) } else { unsetenv("EM_USB_PORT") }
        }
        setenv("EM_USB_PORT", "0", 1)
        UserDefaults.standard.set(true, forKey: "allowUSB")
        for goesBack in [false, true] {
            UserDefaults.standard.set(true, forKey: "onlyDeck")
            let (manager, first) = try await connectOverCable()
            defer { first.stop(); manager.cancel() }
            manager.refreshUSBAvailability()
            await answer(hostCaps: HelloAck.hostCapDeck)
            try await until("the buttons") { manager.state == .connected && manager.showsOnlyDeck }
            manager.deck.previewPages(notReady: nil, connected: true, mac: false, answers: false)

            shutdown(peer, SHUT_RDWR)
            try await until("the cable is gone") { manager.state == .disconnected }
            XCTAssertTrue(manager.showsOnlyDeck, "the buttons wait")
            let cable = try await plugIn(manager)
            defer { cable.stop() }
            XCTAssertEqual(manager.state, .connecting)
            XCTAssertTrue(manager.showsOnlyDeck, "the PC hasn't answered yet")
            XCTAssertEqual(manager.deckComputer?.name, "STUDIO-PC", "whose buttons they are")
            if goesBack {
                manager.beOnlyDeck(false)
                XCTAssertFalse(manager.showsOnlyDeck)
            }
            await answer(hostCaps: HelloAck.hostCapDeck)
            if goesBack {
                // This call had asked for the buttons alone, so there is another.
                try await until("another call") { manager.state == .disconnected }
                let last = try await plugIn(manager)
                defer { last.stop() }
                XCTAssertFalse(manager.showsOnlyDeck)
                await answer(hostCaps: HelloAck.hostCapDeck)
                try sendKeyframeOverCable()
                try await until("the picture") { manager.state == .connected }
                XCTAssertFalse(manager.showsOnlyDeck)
            } else {
                try await until("the buttons are back") { manager.state == .connected }
                XCTAssertTrue(manager.showsOnlyDeck)
            }
        }
    }

    /// The PC connects the cable again, as it does a second after each
    /// close, and offers it to the iPad.
    private func plugIn(_ manager: ConnectionManager) async throws -> FramedLink {
        let cable = try await openCable()
        manager.acceptUSBLink(cable)
        return cable
    }

    /// A whole picture on the newest cable.
    private func sendKeyframeOverCable() throws {
        let frame = try FakeUDPHost.keyframe()
        for datagram in FakeUDPHost.datagrams(of: frame, seq: 1, isKeyframe: true) {
            let framed = try EMLinkFramer.encode(datagram)
            XCTAssertEqual(framed.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }, framed.count)
        }
    }

    /// The PC `name` with pairing token `token` answers on the newest cable
    /// and sends no picture.
    private func answer(as name: String = "Test PC", token: Data = Data(17...32), hostCaps: UInt16 = 0) async {
        let fd = peer
        let accepted = await Task.detached { Self.acceptSession(on: fd, name: name, token: token, hostCaps: hostCaps) }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2")
    }

    /// A PC on 0.3.1 restarts its stream when its second screen starts, and
    /// that closed the cable a few seconds after it answered, before the
    /// iPad's timeout; a second later it connected the cable again. Each of
    /// those counts as a no-picture attempt, whether the cable closes or
    /// fails, so the loop stops at the limit. A cable that ends before the
    /// PC answers doesn't count.
    func testAPCThatAnswersAndThenEndsTheCableStopsAtTheLimit() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        // Try again must not open the app's real USB listener port.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let pairings = PairingStore(storage: MemoryPairingStorage())
        try pairings.save(token: Data(17...32), hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
        // The cable comes back during the fallback's first wait, long before
        // the connect timeout.
        let timing = ConnectionManager.Timing(connectTimeoutSeconds: 5, reconnectGraceSeconds: 0.1,
            reconnectBackoffSeconds: { _ in 1 })
        for fails in [false, true] {
            let manager = ConnectionManager(timing: timing, pairingStore: pairings)
            var cables: [FramedLink] = []
            defer { cables.forEach { $0.stop() }; manager.cancel() }
            let ending = fails ? "fails" : "closes"
            for attempt in 1...NoPictureStreak.limit {
                cables.append(try await plugIn(manager))
                XCTAssertEqual(manager.state, .connecting, "unanswered cable \(attempt) is taken, \(ending)")
                if fails { injectFramingFailure() } else { XCTAssertEqual(shutdown(peer, SHUT_WR), 0) }
                try await until("unanswered cable \(attempt) ends") { manager.state == .disconnected }
            }
            for attempt in 1...NoPictureStreak.limit {
                cables.append(try await plugIn(manager))
                XCTAssertEqual(manager.state, .connecting, "attempt \(attempt) takes the cable, \(ending)")
                await answer()
                try await until("attempt \(attempt) is accepted") { manager.hostInfo != nil }
                if fails { injectFramingFailure() } else { XCTAssertEqual(shutdown(peer, SHUT_WR), 0) }
                try await until("attempt \(attempt) ends") { manager.state == .disconnected }
                if attempt < NoPictureStreak.limit {
                    try await until("one attempt without a picture falls back as before, \(ending)") {
                        manager.reconnectAttempt == 1
                    }
                }
            }
            XCTAssertEqual(manager.problem, .noPicture, ending)
            XCTAssertEqual(manager.reconnectAttempt, 0, "no fallback after the limit, \(ending)")
            XCTAssertEqual(manager.usbStatus, "USB: disconnected", "the cable is paused, \(ending)")
            XCTAssertNotNil(manager.diagnostics.first { $0.message.hasPrefix("Stopped reconnecting after 2 no-picture") })
            cables.append(try await plugIn(manager))
            XCTAssertEqual(manager.state, .disconnected, "the PC's next cable connection is not taken, \(ending)")
            XCTAssertEqual(manager.problem, .noPicture)
        }
    }

    /// The cable ends each time while the PC says that its graphics card is
    /// in the way: that isn't an attempt without a picture, so the PC's next
    /// call is always taken.
    func testACableThatEndsWhileTheGraphicsCardIsInTheWayIsTakenAgain() async throws {
        for fails in [false, true] {
            let manager = ConnectionManager(timing: fast)
            var cables: [FramedLink] = []
            defer { cables.forEach { $0.stop() }; manager.cancel() }
            for attempt in 1...NoPictureStreak.limit + 1 {
                cables.append(try await plugIn(manager))
                XCTAssertEqual(manager.state, .connecting, "attempt \(attempt) takes the cable, fails \(fails)")
                await answer()
                let heartbeat = try EMLinkFramer.encode(Wire.encodeControl(sessionId: 41, msgSeq: 3, message: .heartbeat(
                    Heartbeat(hostTimeUs: 0, streamConfig: .init(), notice: Heartbeat.noticeUnsupportedGPU, framesSent: nil))))
                _ = heartbeat.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }
                try await until("attempt \(attempt) waits") { manager.problem == .pcGraphicsCard(.screen) }
                if fails { injectFramingFailure() } else { XCTAssertEqual(shutdown(peer, SHUT_WR), 0) }
                try await until("attempt \(attempt) ends") { manager.state == .disconnected }
                XCTAssertNotEqual(manager.problem, .noPicture)
            }
        }
    }

    /// Leaving the app and coming back keeps the cable stopped: only Try
    /// again takes it again.
    func testTheCableStopOutlastsLeavingTheApp() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        // Foregrounding must not open the app's real USB listener port.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let (manager, first) = try await connectOverCable(timing: fast)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        for attempt in 1...NoPictureStreak.limit {
            if attempt > 1 { cables.append(try await plugIn(manager)) }
            await answer()
            try await until("attempt \(attempt) times out") { manager.state == .disconnected }
        }
        XCTAssertEqual(manager.usbStatus, "USB: disconnected", "the cable is paused")
        manager.handleAppBackgrounded()
        manager.handleAppForegrounded()
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected, "the cable stays stopped after the app comes back")
        XCTAssertEqual(manager.problem, .noPicture)

        manager.retry()
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "Try again takes the cable again")
    }

    /// Two PCs on the cable, each without a picture once, don't add up: the
    /// count belongs to the PC that answered, by its pairing token, even
    /// when both PCs have the same name. A cable on which nothing answers
    /// gets its own advice, since the cable doesn't say which PC is at its
    /// other end, and doesn't end the count.
    func testPCsOnTheCableCountSeparately() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let desk = Data(17...32), studio = Data(33...48)
        let (manager, first) = try await connectOverCable(timing: fast)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        await answer(token: desk)
        try await until("the first PC times out") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .noPicture)

        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "another PC with the same name takes the cable")
        await answer(token: studio)
        try await until("the second PC times out") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .noPicture)
        XCTAssertNil(manager.diagnostics.first { $0.message.hasPrefix("Stopped reconnecting") },
            "one timeout at each of two PCs stops nothing")

        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "the cable is still taken")
        try await until("nothing answers on the cable") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .noReply(usb: true), "a silent cable keeps its own advice")

        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting)
        await answer(token: studio)
        try await until("the second PC times out again") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .noPicture)
        XCTAssertEqual(manager.usbStatus, "USB: disconnected", "its second timeout stops the cable")
    }

    /// The PC answered over Wi-Fi without a picture, then over the cable.
    /// Silent at its Wi-Fi address afterwards, it didn't reply there,
    /// whatever it said before.
    func testAPCThatAnsweredOverTheCableCanBeSilentOverWiFi() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let wifi = FakeUDPHost()
        let manager = ConnectionManager(timing: fast)
        var cables: [FramedLink] = []
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        manager.connect(host: "127.0.0.1", port: wifi.port)
        let accepted = await Task.detached { wifi.acceptSession() }.value
        XCTAssertTrue(accepted, "the iPad never sent HELLO2 over Wi-Fi")
        try await until("the Wi-Fi attempt times out") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .noPicture)

        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "the same PC's cable is taken")
        await answer()
        try await until("the cable attempt times out") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .noPicture)

        manager.connect(host: "127.0.0.1", port: wifi.port)  // nothing answers now
        try await until("the silent Wi-Fi attempt times out") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .noReply(usb: false))
    }

    // MARK: Answers from the PC during the fallback. Busy and a restart pass;
    // the cycle keeps retrying.

    /// Long enough to answer the handshake and stream within one attempt on
    /// a loaded machine, and short enough that the cycle soon moves on from
    /// an attempt the PC ended: it waits out each attempt's window.
    private let answering = ConnectionManager.Timing(connectTimeoutSeconds: 5, reconnectGraceSeconds: 0.1,
        reconnectBackoffSeconds: { _ in 0.05 })

    private func finishConnecting(_ manager: ConnectionManager, to host: FakeUDPHost) async throws {
        let accepted = await Task.detached { host.acceptSession() }.value
        XCTAssertTrue(accepted, "the cycle never tried the PC again")
        try await until("handshake") { manager.hostInfo != nil }
        host.sendKeyframe(try FakeUDPHost.keyframe())
        try await until("streaming") { manager.state == .connected }
        XCTAssertNil(manager.problem)
        XCTAssertEqual(manager.reconnectAttempt, 0)
    }

    // MARK: - Disconnect over the cable, and the way back

    /// The cable comes out. Closing the other direction too would make the
    /// system answer whatever the app sends next with a reset.
    private func unplug() {
        XCTAssertEqual(shutdown(peer, SHUT_WR), 0)
    }

    /// Streaming over the cable, with automatic reconnecting on.
    private func streamOverCable(timing: ConnectionManager.Timing, hostCaps: UInt16 = 0, token: Data = Data(17...32),
                                 pairings: PairingStore = .shared,
                                 wifi: @escaping (UInt16) -> any MediaLink = { UDPReceiver(port: $0) })
        async throws -> (ConnectionManager, FramedLink) {
        UserDefaults.standard.set(true, forKey: "autoReconnect")
        let manager = ConnectionManager(timing: timing, udpReceiver: wifi, pairingStore: pairings)
        let cable = try await plugIn(manager)
        await answer(token: token, hostCaps: hostCaps)
        try await until("the cable's session") { manager.hostInfo != nil }
        try sendKeyframeOverCable()
        try await until("streaming over the cable") { manager.state == .connected }
        return (manager, cable)
    }

    /// The PC dials again a second after Disconnect: that isn't answered.
    /// It shows that a cable is in, and one tap uses it.
    func testAfterDisconnectOneTapUsesTheCableThatIsIn() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(true, forKey: "allowUSB")
        let (manager, first) = try await streamOverCable(timing: answering)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        manager.cancel()
        XCTAssertFalse(manager.cableIsIn)
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected, "Disconnect holds")
        XCTAssertTrue(manager.cableIsIn)
        manager.useCable()
        XCTAssertEqual(manager.state, .connecting)
        XCTAssertEqual(manager.transportMode, "USB")
        XCTAssertFalse(manager.cableIsIn)
        await answer()
        try await until("the session") { manager.hostInfo != nil }
    }

    /// Out and in again: the PC's next dial comes later than it would by
    /// itself.
    func testTheCableOutAndInAgainConnectsAfterDisconnect() async throws {
        var timing = answering
        timing.cableOutSeconds = 0.5
        timing.cableAnswerSeconds = 0.3
        let (manager, first) = try await streamOverCable(timing: timing)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        manager.cancel()
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected, "the PC's own dial")
        XCTAssertTrue(manager.cableIsIn)
        // The cable comes out.
        unplug()
        try await until("the cable is out") { !manager.cableIsIn }
        try await Task.sleep(for: .seconds(0.7))
        cables.append(try await plugIn(manager))
        try await until("the cable is back") { manager.state == .connecting }
    }

    /// The iPad locks between Disconnect and the cable. A PC whose cable
    /// stayed in calls soon after the iPad is back: that call still waits.
    func testTheCableConnectsAfterDisconnectAndALock() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(true, forKey: "allowUSB")
        // Foregrounding must not open the app's real USB listener port.
        let previousPort = ProcessInfo.processInfo.environment["EM_USB_PORT"]
        defer { if let previousPort { setenv("EM_USB_PORT", previousPort, 1) } else { unsetenv("EM_USB_PORT") } }
        setenv("EM_USB_PORT", "0", 1)
        var timing = answering
        timing.cableOutSeconds = 0.5
        timing.cableOutAtOpeningSeconds = 1.5
        timing.cableAnswerSeconds = 0.3
        for out in ["before the lock", "while it is locked"] {
            let (manager, first) = try await streamOverCable(timing: timing)
            var cables = [first]
            defer { cables.forEach { $0.stop() }; manager.cancel() }
            manager.cancel()
            if out == "before the lock" { try await Task.sleep(for: .seconds(0.7)) }
            manager.handleAppBackgrounded()
            manager.handleAppForegrounded()
            if out == "while it is locked" {
                cables.append(try await plugIn(manager))
                XCTAssertEqual(manager.state, .disconnected, "the cable may have stayed in")
                XCTAssertTrue(manager.cableIsIn)
                manager.handleAppBackgrounded()
                XCTAssertFalse(manager.cableIsIn)
                manager.handleAppForegrounded()
                try await Task.sleep(for: .seconds(1.7))
            }
            cables.append(try await plugIn(manager))
            try await until("the cable went out \(out)") { manager.state == .connecting }
        }
    }

    /// Stop on the PC, then Start: the PC calls over the cable by itself, or
    /// once someone clicks Connect again. Either is answered at once.
    func testAPCThatEndedTheSessionOverTheCableIsAnsweredWhenItCalls() async throws {
        let (manager, first) = try await streamOverCable(timing: answering)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        try sayGoodbye(.userDisconnect)
        try await until("ended on the PC") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .pcEndedSession)
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting)
        await answer()
        try await until("the session") { manager.hostInfo != nil }
        try sendKeyframeOverCable()
        try await until("streaming") { manager.state == .connected }
        // Another device has the PC now: its calls are only held.
        try sayGoodbye(.superseded)
        try await until("another device took over") { manager.state == .disconnected }
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected)
        XCTAssertTrue(manager.cableIsIn)
    }

    /// Stop on the PC, with its Wi-Fi address saved: the cable closing after
    /// the goodbye neither replaces what the PC said nor starts Wi-Fi.
    func testAStopOverTheCableIsNotTakenForAFailedCable() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await streamOverCable(timing: answering)
        defer { link.stop(); manager.cancel() }
        try sayGoodbye(.userDisconnect)
        unplug()
        try await waitUntilDisconnected(manager)
        XCTAssertEqual(manager.problem, .pcEndedSession)
        XCTAssertEqual(manager.transportMode, "USB", "the card says how to carry on over the cable")
        let attempts = await Task.detached { wifi.helloAttempts(within: 1.5) }.value
        XCTAssertEqual(attempts, 0)
        XCTAssertEqual(manager.problem, .pcEndedSession)
    }

    private func sayGoodbye(_ reason: ByeReason) throws { try say(.bye(reason), session: 41) }

    private func say(_ message: ControlMessage, session: UInt32 = 0) throws {
        let framed = try EMLinkFramer.encode(Wire.encodeControl(sessionId: session, msgSeq: 9, message: message))
        _ = framed.withUnsafeBytes { Darwin.send(peer, $0.baseAddress, $0.count, 0) }
    }

    // MARK: - A PC that lets this iPad decide

    /// The PC hears that this iPad is disconnected, and answers with `wish`.
    private func hearsQuiet(answer wish: CallWish) async {
        let fd = peer
        let heard = await Task.detached {
            Self.hears(on: fd) { $0 == .call(.quiet) ? Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .call(wish)) : nil }
        }.value
        XCTAssertTrue(heard, "the iPad never said that it is disconnected")
    }

    /// Disconnected here, it stays so however long the PC was away. A tap
    /// brings the picture back over the line that is held.
    func testAPCThatAnswersLeavesADisconnectedIPadAlone() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(true, forKey: "allowUSB")
        var timing = answering
        timing.cableOutSeconds = 0.3
        timing.cableAnswerSeconds = 0.3
        let (manager, first) = try await streamOverCable(timing: timing, hostCaps: HelloAck.hostCapScreenControls)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        manager.cancel()
        for away in [0.0, 0.8] {
            // As when EternalMonitor on the PC opens again.
            unplug()
            try await until("no line") { !manager.cableIsIn }
            try await Task.sleep(for: .seconds(away))
            cables.append(try await plugIn(manager))
            // The first question can come before the PC is ready to answer.
            try await Task.sleep(for: .seconds(0.7))
            await hearsQuiet(answer: .waiting)
            try await Task.sleep(for: .seconds(0.7))
            XCTAssertEqual(manager.state, .disconnected, "away for \(away) s")
            XCTAssertTrue(manager.cableIsIn)
        }
        manager.useCable()
        XCTAssertEqual(manager.state, .connecting)
        await answer(hostCaps: HelloAck.hostCapScreenControls)
        try await until("the session") { manager.hostInfo != nil }
    }

    /// Someone clicks Connect for this iPad on the PC, on a new line or on
    /// the one that is held.
    func testAskedForOnThePCItConnects() async throws {
        for onNewLine in [true, false] {
            let (manager, first) = try await streamOverCable(timing: answering, hostCaps: HelloAck.hostCapScreenControls)
            var cables = [first]
            defer { cables.forEach { $0.stop() }; manager.cancel() }
            try sayGoodbye(.hostDisconnected)
            try await until("disconnected on the PC") { manager.state == .disconnected }
            XCTAssertEqual(manager.problem, .pcEndedSession)
            cables.append(try await plugIn(manager))
            if onNewLine {
                await hearsQuiet(answer: .connect)
            } else {
                await hearsQuiet(answer: .waiting)
                try await Task.sleep(for: .seconds(0.3))
                XCTAssertEqual(manager.state, .disconnected)
                try say(.call(.connect))
            }
            try await until("asked for, new line: \(onNewLine)") { manager.state == .connecting }
            await answer(hostCaps: HelloAck.hostCapScreenControls)
            try await until("the session") { manager.hostInfo != nil }
        }
    }

    /// An older PC on the same cable never answers, and gets the old rule
    /// back.
    func testAnOlderPCAfterANewerOneIsNoticed() async throws {
        var timing = answering
        timing.cableOutSeconds = 0.3
        timing.cableAnswerSeconds = 0.05
        let (manager, first) = try await streamOverCable(timing: timing, hostCaps: HelloAck.hostCapScreenControls)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        manager.cancel()
        try await Task.sleep(for: .seconds(0.5))
        cables.append(try await plugIn(manager))
        try await until("answered as the cable that is back") { manager.state == .connecting }
    }

    /// A change of mode over the cable: the PC ends the session and calls
    /// again. That is the change, not a cable that came out or took over.
    func testAChangeOfModeOverTheCableWaitsForThePCsCall() async throws {
        let caps = HelloAck.hostCapScreenControls | HelloAck.hostCapKeyboard
        let (manager, first) = try await streamOverCable(timing: answering, hostCaps: caps)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        func screen(_ mode: UInt8, handled: UInt32, busy: UInt8) -> ControlMessage {
            .screenState(ScreenState(handled: handled, can: 2, busy: busy, modes: 0x0E, mode: mode))
        }
        try say(screen(2, handled: 0, busy: 0), session: 41)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, ScreenControls.Mode.tablet.rawValue)
        try sayGoodbye(.error)
        unplug()
        try await until("the session ended") { manager.state == .disconnected }
        XCTAssertEqual(manager.modeOnItsWay, .tablet)
        XCTAssertNil(manager.problem)
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(manager.modeOnItsWay, .tablet)
        cables.append(try await plugIn(manager))
        await answer(hostCaps: caps | HelloAck.hostCapTablet)
        try await until("connected") { manager.state == .connected }
        // It reads the choice again, now that there is a new session.
        try say(screen(3, handled: 2, busy: 0), session: 41)
        try await until("tablet") { manager.modeOnItsWay == nil }
        XCTAssertFalse(manager.nowUsingCable)
        XCTAssertNil(manager.problem)
        XCTAssertNil(manager.screenFailure)
    }

    /// The PC doesn't call again: this app says so instead of waiting on.
    func testAChangeOfModeThePCNeverComesBackFromEnds() async throws {
        var timing = answering
        timing.cableModeSeconds = 0.5
        let (manager, first) = try await streamOverCable(timing: timing, hostCaps: HelloAck.hostCapScreenControls)
        defer { first.stop(); manager.cancel() }
        UserDefaults.standard.set(false, forKey: "autoReconnect")
        try say(.screenState(ScreenState(can: 2, modes: 0x0E, mode: 2)), session: 41)
        try await until("the PC's screen") { manager.screen.isSupported }
        manager.choose(.mode, ScreenControls.Mode.tablet.rawValue)
        try sayGoodbye(.error)
        try await until("it says so") { manager.problem == .lost(.pcStoppedResponding) }
    }

    /// The cable comes out in the middle of a change: that shows, at once.
    func testACableThatComesOutDuringAChangeIsNotCovered() async throws {
        for reconnects in [false, true] {
            let (manager, link) = try await streamOverCable(timing: fast, hostCaps: HelloAck.hostCapScreenControls)
            defer { link.stop(); manager.cancel() }
            UserDefaults.standard.set(reconnects, forKey: "autoReconnect")
            try say(.screenState(ScreenState(can: 2, modes: 0x0E, mode: 2)), session: 41)
            try await until("the PC's screen") { manager.screen.isSupported }
            manager.choose(.mode, ScreenControls.Mode.secondScreen.rawValue)
            XCTAssertEqual(manager.modeOnItsWay, .secondScreen)
            unplug()
            try await until("the cable came out") { manager.state == .disconnected }
            XCTAssertNil(manager.modeOnItsWay, "reconnecting \(reconnects)")
            XCTAssertTrue(manager.problem != nil || manager.lostPC != nil, "reconnecting \(reconnects)")
        }
    }

    /// The cable came out of a session of another PC than the last one on
    /// Wi-Fi: that one isn't dialled. The app waits for the cable.
    func testAPCOnTheCableIsNeverReplacedByAnotherOne() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        RecentConnectionStore.shared.connections = [
            RecentConnection(host: "127.0.0.1", port: wifi.port, lastUsed: .now, isUSB: false, name: "Attic PC", found: false)]
        let (manager, link) = try await streamOverCable(timing: fast)
        defer { link.stop(); manager.cancel() }
        unplug()
        try await until("the cable came out") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .lost(.cableUnplugged))
        XCTAssertEqual(ConnectFacts(manager).screen, .trouble)
        let attempts = await Task.detached { wifi.helloAttempts(within: 1.5) }.value
        XCTAssertEqual(attempts, 0)
        // Nor before the PC on the cable says which one it is, once the
        // cable was used last.
        let next = try await plugIn(manager)
        defer { next.stop() }
        XCTAssertEqual(manager.state, .connecting)
        injectFramingFailure()
        try await until("the cable failed") { manager.state == .disconnected }
        let more = await Task.detached { wifi.helloAttempts(within: 1.5) }.value
        XCTAssertEqual(more, 0)
    }

    /// The last PC on Wi-Fi was on the cable before, too. Its pairing says
    /// nothing about the PC that is on the cable now, also when that one
    /// doesn't ask for a pairing and sends none.
    func testThePairingOfAnEarlierPCOnTheCableIsNotTheOneThatIsIn() async throws {
        let attic = Data(33...48), none = Data(count: 16)
        // What the PC on the cable sends, and the name of the one on Wi-Fi.
        for (sent, last, falls) in [(none, "Attic PC", false), (Data(17...32), "Attic PC", false),
                                    (none, "Test PC", true), (attic, "Attic PC", true)] {
            let what = "sent \(sent.first ?? 0), last \(last)"
            let wifi = FakeUDPHost()
            enableWiFiFallback(to: wifi)
            RecentConnectionStore.shared.connections = [
                RecentConnection(host: "127.0.0.1", port: wifi.port, lastUsed: .now, isUSB: false, name: last, found: false)]
            let pairings = PairingStore(storage: MemoryPairingStorage())
            try pairings.save(token: attic, hostName: last, address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
            try pairings.save(token: attic, hostName: last, address: "USB")
            let (manager, link) = try await streamOverCable(timing: fast, token: sent, pairings: pairings)
            defer { link.stop(); manager.cancel() }
            unplug()
            try await until("the cable came out") { manager.state == .disconnected }
            if !falls { XCTAssertEqual(manager.problem, .lost(.cableUnplugged), what) }
            let attempts = await Task.detached { wifi.helloAttempts(within: falls ? 3 : 1) }.value
            XCTAssertEqual(attempts > 0, falls, what)
        }
    }

    /// The PC found by its name alone is asked as before 0.4.1. A picture that
    /// is still held goes away once another PC answers there.
    func testAPCKnownByNameIsStillAskedOverWiFi() async throws {
        for token in [Data(17...32), Data(count: 16)] {
            let wifi = FakeUDPHost()
            enableWiFiFallback(to: wifi)
            let pairings = PairingStore(storage: MemoryPairingStorage())
            let (manager, cable) = try await streamOverCable(timing: answering, token: token, pairings: pairings)
            defer { manager.cancel(); cable.stop() }
            unplug()
            try await until("cable ended") { manager.state != .connected }
            XCTAssertEqual(manager.holdsPicture, PairingStore.valid(token))
            let accepted = await Task.detached { wifi.acceptSession(authToken: Data(33...48)) }.value
            XCTAssertTrue(accepted)
            try await until("the PC answered") { manager.hostInfo != nil }
            XCTAssertFalse(manager.holdsPicture)
        }
    }

    func testPairedWiFiReturnWaitsForVideoAndRejectsAnotherPairing() async throws {
        for same in [true, false] {
            let wifi = FakeUDPHost()
            enableWiFiFallback(to: wifi)
            let pairings = PairingStore(storage: MemoryPairingStorage())
            let token = Data(17...32)
            try pairings.save(token: token, hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
            let (manager, link) = try await streamOverCable(timing: answering, token: token, pairings: pairings)
            defer { link.stop(); manager.cancel() }
            unplug()
            let accepted = await Task.detached { wifi.acceptSession(authToken: same ? token : Data(33...48)) }.value
            XCTAssertTrue(accepted)
            try await until("the PC answered") { manager.hostInfo != nil || !manager.holdsPicture }
            if same {
                XCTAssertTrue(manager.holdsPicture)
                wifi.sendKeyframe(try FakeUDPHost.keyframe())
                try await until("picture on Wi-Fi") { manager.state == .connected }
            } else {
                XCTAssertNil(manager.hostInfo)
                XCTAssertEqual(manager.state, .disconnected)
                XCTAssertEqual(try pairings.token(address: PairingStore.address(host: "127.0.0.1", port: wifi.port)), token)
            }
            XCTAssertFalse(manager.holdsPicture)
        }
    }

    func testCableTakeoverEndsTheSearchForAMovedPC() async throws {
        let old = FakeUDPHost(), new = FakeUDPHost()
        let cable = try await openCable()
        let pairings = PairingStore(storage: MemoryPairingStorage())
        try pairings.save(token: Data(17...32), hostName: "Studio", address: PairingStore.address(host: "127.0.0.1", port: old.port))
        let manager = ConnectionManager(pairingStore: pairings)
        defer { manager.cancel() }
        manager.homeAddress = { _ in true }
        manager.localRoute = { _, _ in .init(interface: "en0", direct: true, address: "127.0.0.7", netmask: "255.0.0.0") }
        manager.findPCs = { name in [DiscoveredHost(name: name, address: "127.0.0.1", port: new.port)] }
        manager.connect(host: "127.0.0.1", port: old.port, found: true, name: "Studio")
        let initial = await Task.detached { new.received(within: 2.6) }.value
        XCTAssertTrue(initial.contains(.identify))
        manager.acceptUSBLink(cable)
        let after = await Task.detached { new.received(within: 0.8) }.value
        XCTAssertTrue(after.isEmpty)
        XCTAssertEqual(manager.transportMode, "USB")
    }

    func testCableLossFindsThePairedComputerBeyondTheLastAddress() async throws {
        let other = FakeUDPHost(), wifi = FakeUDPHost()
        let pairings = PairingStore(storage: MemoryPairingStorage())
        let token = Data(17...32)
        enableWiFiFallback(to: other)
        RecentConnectionStore.shared.connections.append(
            RecentConnection(host: "127.0.0.1", port: wifi.port, lastUsed: .now, isUSB: false, name: "Studio", found: false))
        try pairings.save(token: token, hostName: "Studio", address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
        let (manager, link) = try await streamOverCable(timing: fast, token: token, pairings: pairings)
        manager.homeAddress = { $0 == "127.0.0.1" }
        defer { link.stop(); manager.cancel() }
        unplug()
        let attempts = await Task.detached { wifi.helloAttempts(within: 3) }.value
        XCTAssertGreaterThan(attempts, 0)
        let wrong = await Task.detached { other.helloAttempts(within: 0.2) }.value
        XCTAssertEqual(wrong, 0)
    }

    func testCableAloneKeepsThePictureUntilTheFirstFrameAndStopsOnRequest() async throws {
        UserDefaults.standard.removeObject(forKey: "lastHost")
        RecentConnectionStore.shared.connections = []
        let pairings = PairingStore(storage: MemoryPairingStorage())
        let (manager, first) = try await streamOverCable(timing: answering, pairings: pairings)
        defer { first.stop(); manager.cancel() }
        unplug()
        try await until("cable gone") { manager.state == .disconnected }
        XCTAssertTrue(manager.holdsPicture)
        XCTAssertFalse(StaysAwake.forPicture)
        let second = try await plugIn(manager)
        defer { second.stop() }
        await answer(hostCaps: HelloAck.hostCapDeck | HelloAck.hostCapScreenControls)
        try await until("same PC answered") { manager.hostInfo != nil }
        XCTAssertTrue(manager.holdsPicture)
        XCTAssertFalse(manager.deck.isConnected)
        manager.choose(.mode, ScreenControls.Mode.secondScreen.rawValue)
        XCTAssertNil(manager.modeOnItsWay)
        try sendKeyframeOverCable()
        try await until("first new frame") { manager.state == .connected }
        XCTAssertFalse(manager.holdsPicture)
        XCTAssertTrue(manager.deck.isConnected)
        unplug()
        try await until("cable out again") { manager.state == .disconnected }
        XCTAssertTrue(manager.holdsPicture)
        manager.cancel()
        XCTAssertFalse(manager.holdsPicture)
        let late = try await plugIn(manager)
        defer { late.stop() }
        XCTAssertTrue(manager.cableIsIn)
        XCTAssertEqual(manager.state, .disconnected)
    }

    func testFailedCableCanRecoverUntilLockedOrReconnectIsTurnedOff() async throws {
        for locked in [true, false] {
            let wifi = FakeUDPHost()
            enableWiFiFallback(to: wifi)
            let pairings = PairingStore(storage: MemoryPairingStorage())
            try pairings.save(token: Data(17...32), hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
            let (manager, first) = try await streamOverCable(timing: answering, pairings: pairings)
            defer { first.stop(); manager.cancel() }
            injectFramingFailure()
            try await until("retry started") { manager.reconnectAttempt > 0 }
            XCTAssertTrue(manager.holdsPicture)
            let next = try await plugIn(manager)
            defer { next.stop() }
            await answer()
            try await until("answer") { manager.hostInfo != nil }
            XCTAssertTrue(manager.holdsPicture)
            if locked {
                try say(.heartbeat(Heartbeat(hostTimeUs: 0, streamConfig: .init(), notice: Heartbeat.noticePCLocked, framesSent: nil)), session: 41)
                try await until("locked") { manager.pcLocked }
            } else {
                UserDefaults.standard.set(false, forKey: "autoReconnect")
                manager.automaticReconnectChanged()
                XCTAssertEqual(manager.state, .disconnected)
            }
            XCTAssertFalse(manager.holdsPicture)
        }
    }

    func testAHeldPictureLosesItsTouchRelay() async throws {
        let defaults = UserDefaults.standard
        let saved = ["controlPC", "onlyDeck", "playPCaudio", "drawingMode"].map { ($0, defaults.object(forKey: $0)) }
        defer { for (key, value) in saved { defaults.set(value, forKey: key) } }
        for (key, _) in saved { defaults.set(key == "controlPC", forKey: key) }
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let token = Data(17...32)
        let pairings = PairingStore(storage: MemoryPairingStorage())
        try pairings.save(token: token, hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
        var timing = answering
        timing.reconnectBackoffSeconds = { _ in 0.05 }
        timing.connectTimeoutSeconds = 8
        let caps = HelloAck.hostCapKeyboard | HelloAck.hostCapPen | HelloAck.hostCapDeck
        let (manager, link) = try await streamOverCable(timing: timing, hostCaps: caps, token: token, pairings: pairings)
        defer { manager.cancel(); link.stop() }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let root = ContentView().environmentObject(manager).environmentObject(AppSettings())
        window.rootViewController = UIHostingController(rootView: root)
        window.isHidden = false
        defer { window.isHidden = true; window.rootViewController = nil }
        func hasRelay() -> Bool {
            var tree = [window as UIView]
            while let view = tree.popLast() {
                if view is RelayTouchUIView { return true }
                tree += view.subviews
            }
            return false
        }
        try await until("relay before loss") { hasRelay() }
        unplug()
        try await until("hold over Wi-Fi") { manager.holdsPicture && manager.state == .connecting && manager.transportMode != "USB" }
        try await until("touch relay removed") { !hasRelay() }
        XCTAssertTrue(manager.holdsPicture)
        XCTAssertFalse(manager.sessionHasControl)
    }

    func testTheLastPictureWaitsForItsPCAndStopAlwaysReleasesIt() async throws {
        for step in ["stop", "stop on USB", "first frame", "different PC", "background", "timeout"] {
            let wifi = FakeUDPHost()
            enableWiFiFallback(to: wifi)
            let token = Data(17...32)
            let pairings = PairingStore(storage: MemoryPairingStorage())
            try pairings.save(token: token, hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
            var timing = answering
            timing.reconnectBackoffSeconds = { _ in 0.05 }
            timing.connectTimeoutSeconds = 8
            let (manager, link) = try await streamOverCable(timing: timing, token: token, pairings: pairings)
            defer { link.stop(); manager.cancel() }
            unplug()
            try await until("the Wi-Fi attempt") { manager.state == .connecting && manager.transportMode != "USB" }
            XCTAssertTrue(manager.holdsPicture, step)
            XCTAssertFalse(manager.sessionHasControl)
            switch step {
            case "stop": manager.cancel()
            case "background": manager.handleAppBackgrounded()
            case "timeout":
                try await Task.sleep(for: .seconds(5.2))
            default:
                let back = try await plugIn(manager)
                defer { back.stop() }
                XCTAssertTrue(manager.holdsPicture)
                if step == "stop on USB" {
                    manager.cancel()
                } else {
                    await answer(token: step == "different PC" ? Data(33...48) : token)
                    try await until("the PC answered") { manager.hostInfo != nil }
                    if step == "first frame" {
                        XCTAssertTrue(manager.holdsPicture)
                        try sendKeyframeOverCable()
                        try await until("the picture") { manager.state == .connected }
                    }
                }
            }
            XCTAssertFalse(manager.holdsPicture, step)
        }
    }

    /// The same PC is looked for over Wi-Fi. With Wi-Fi off too, what the
    /// user can do something about stays: the cable.
    func testTheCableCameOutStaysWithWiFiOff() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let pairings = PairingStore(storage: MemoryPairingStorage())
        try pairings.save(token: Data(17...32), hostName: "Test PC", address: PairingStore.address(host: "127.0.0.1", port: wifi.port))
        let (manager, link) = try await streamOverCable(timing: fast, pairings: pairings, wifi: { _ in OfflineLink() })
        defer { link.stop(); manager.cancel() }
        unplug()
        try await until("looking on Wi-Fi") { manager.lostPC?.onNetwork == false }
        XCTAssertEqual(ConnectFacts(manager).obstacle, .problem(.lost(.cableUnplugged)))
        try await waitForFallbackToGiveUp(manager)
        XCTAssertEqual(ConnectFacts(manager).obstacle, .problem(.lost(.cableUnplugged)))
    }

    // MARK: - A PC that turns the cable down

    /// Answers the iPad's HELLO2 on the cable's far end `fd` with `status`,
    /// reporting protocol `version`. False after five quiet seconds.
    nonisolated private static func refuseSession(on fd: Int32, status: HelloStatus, version: UInt8 = 2, reason: String = "") -> Bool {
        var timeout = timeval(tv_sec: 0, tv_usec: 300_000)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var framer = EMLinkFramer(expectsPreamble: false)
        var buffer = [UInt8](repeating: 0, count: 4096)
        let deadline = Date().addingTimeInterval(5)
        while Date() < deadline {
            let count = recv(fd, &buffer, buffer.count, 0)
            guard count > 0, let datagrams = try? framer.append(Data(buffer.prefix(count))) else { continue }
            for datagram in datagrams {
                guard case .hello2(let hello) = Wire.parseControl(datagram)?.message,
                      let framed = try? EMLinkFramer.encode(FakeUDPHost.ack(nonce: hello.clientNonce, status: status,
                                                                           acceptedVersion: version, reason: reason)) else { continue }
                return framed.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) } == framed.count
            }
        }
        return false
    }

    /// The newest cable's PC turns the iPad down with `status`.
    private func refuse(_ status: HelloStatus, version: UInt8 = 2, reason: String = "") async {
        let fd = peer
        let refused = await Task.detached { Self.refuseSession(on: fd, status: status, version: version, reason: reason) }.value
        XCTAssertTrue(refused, "the iPad never sent HELLO2")
    }

    /// The summary lines recorded so far.
    private func summaries(_ manager: ConnectionManager) -> [String] {
        manager.diagnostics.map(\.message).filter { $0.hasPrefix("session_summary ") }
    }

    /// Offers the PC's dial every 100 ms until the iPad takes one.
    private func dialUntilTaken(_ manager: ConnectionManager, cables: inout [FramedLink]) async throws {
        let deadline = Date().addingTimeInterval(30)
        while Date() < deadline {
            cables.append(try await plugIn(manager))
            if manager.state == .connecting { return }
            try await Task.sleep(nanoseconds: 100_000_000)
        }
        XCTFail("no dial was taken in 30 s")
    }

    /// The wait after each Busy in a row: 5 s for a PC whose app only quit or
    /// updated, then 30 s, doubling, at most 5 minutes.
    func testTheBusyWaitIsShortOnceThenDoublesUpToFiveMinutes() {
        XCTAssertEqual((1...8).map(CableHold.busySeconds), [5, 30, 60, 120, 240, 300, 300, 300])
        XCTAssertEqual(CableHold.busySeconds(0), 5)
        XCTAssertEqual(CableHold.busySeconds(.max), 300)
        let at = Date(timeIntervalSince1970: 1_800_000_000)
        let hold = CableHold(reason: .busy, until: at.addingTimeInterval(30))
        XCTAssertTrue(hold.holds(at: at.addingTimeInterval(29.9)))
        XCTAssertFalse(hold.holds(at: at.addingTimeInterval(30)))
        XCTAssertTrue(CableHold(reason: .version, until: nil).holds(at: .distantFuture))
    }

    /// A PC streaming to another device turns the cable down as Busy, then
    /// dials it again a second later. The iPad shows why and doesn't take
    /// the cable again until the wait ends, a longer wait after each Busy in
    /// a row, back to the first after a session the PC accepted. Each
    /// attempt's summary names the refusal. The waits run on a sleeper the
    /// test ends, so the timing of this machine doesn't matter.
    func testABusyPCOnTheCableIsAnsweredOnlyAfterAGrowingWait() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        // The end of a wait must not open the app's real USB listener port.
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let sleeper = ManualSleeper()
        var timing = answering
        timing.cableHoldSleep = { await sleeper.sleep($0) }
        let (manager, first) = try await connectOverCable(timing: timing)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }

        await refuse(.busy)
        try await until("the refusal shows") { manager.state == .disconnected && manager.problem == .pcBusy }
        XCTAssertEqual(manager.usbStatus, "USB: disconnected")
        XCTAssertTrue(summaries(manager).last?.contains(" stage=hello_sent outcome=error failure=pc_busy fallback=none end=error ") == true,
                      summaries(manager).joined(separator: "\n"))
        try await until("the first wait starts") { sleeper.requested == [5] }
        // The PC dials again and again within the wait: none is taken.
        for _ in 1...5 {
            cables.append(try await plugIn(manager))
            XCTAssertEqual(manager.state, .disconnected, "the cable isn't taken during the wait")
        }
        XCTAssertEqual(manager.problem, .pcBusy, "the reason stays up")
        XCTAssertEqual(summaries(manager).count, 1, "one attempt")

        // Once the wait is over the next dial is taken; the next Busy in a
        // row waits longer.
        sleeper.advance()
        try await dialUntilTaken(manager, cables: &cables)
        await refuse(.busy)
        try await until("the second refusal") { manager.state == .disconnected }
        try await until("the second wait starts") { sleeper.requested == [5, 30] }
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected, "the cable isn't taken during the second wait")
        sleeper.advance()
        try await dialUntilTaken(manager, cables: &cables)

        // The PC accepts a session, then ends it by closing the cable. Its
        // next dial is taken as usual, and the next Busy waits the first
        // wait again.
        await answer()
        try await until("the session") { manager.hostInfo != nil }
        unplug()
        try await until("the closed cable ends it") { manager.state == .disconnected }
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "the next dial is taken")
        await refuse(.busy)
        try await until("the third refusal") { manager.state == .disconnected }
        try await until("the third wait starts") { sleeper.requested.count == 3 }
        XCTAssertEqual(sleeper.requested, [5, 30, 5])
    }

    /// A PC whose app quits doesn't answer, and the cable closes with it. The
    /// app opens again and dials: the iPad takes that at once.
    func testAPCThatQuitsWithoutAnAnswerIsTakenBackAtOnce() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let sleeper = ManualSleeper()
        var timing = answering
        timing.cableHoldSleep = { await sleeper.sleep($0) }
        let (manager, first) = try await connectOverCable(timing: timing)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        shutdown(peer, SHUT_RDWR)
        try await until("the closed cable ends it") { manager.state == .disconnected }
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "the next dial is taken")
        XCTAssertEqual(sleeper.requested, [], "no wait")
        await answer()
        try await until("the session") { manager.hostInfo != nil }
    }

    /// The cable comes in while there is a picture over Wi-Fi, and the PC on
    /// it doesn't take this iPad, or is one that the user would be asked about.
    /// Nobody is, and the picture goes on over Wi-Fi.
    func testACableThatIsTurnedDownLeavesThePictureOnWiFi() async throws {
        let saved = ["allowUSB", "privateConnection", "allowedPCs"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        defer { saved.forEach { UserDefaults.standard.set($0.1, forKey: $0.0) } }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        UserDefaults.standard.set(true, forKey: "privateConnection")
        let ways: [(String, () async -> Void)] = [
            ("locked", { await self.refuse(.failed, reason: "locked") }),
            ("busy", { await self.refuse(.busy) }),
            ("another PC", { await self.answer(as: "Another PC") }),
            ("silent", {}),
        ]
        for (what, turnsDown) in ways {
            KnownPCs.connectedWithoutKey("Test PC")
            let wifi = FakeUDPHost()
            var timing = answering
            timing.connectTimeoutSeconds = what == "silent" ? 1.5 : 8
            let manager = ConnectionManager(timing: timing)
            manager.connect(host: "127.0.0.1", port: wifi.port)
            try await finishConnecting(manager, to: wifi)
            var cables = [try await plugIn(manager)]
            defer { cables.forEach { $0.stop() }; manager.cancel() }
            XCTAssertEqual(manager.transportMode, "USB")
            let began = Date()
            await turnsDown()
            try await until("back to Wi-Fi: \(what)") { manager.transportMode == "WiFi" }
            XCTAssertLessThan(Date().timeIntervalSince(began), 6, "it doesn't wait for the time limit: \(what)")
            try await finishConnecting(manager, to: wifi)
            // The PC calls again over the cable, and nothing changes.
            cables.append(try await plugIn(manager))
            XCTAssertEqual(manager.state, .connected, what)
        }
    }

    /// Try again during the wait takes the PC's next dial at once.
    func testTryAgainEndsTheBusyWait() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let (manager, first) = try await connectOverCable(timing: answering)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        await refuse(.busy)
        try await until("the refusal shows") { manager.problem == .pcBusy }
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected)
        manager.retry()
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "Try again takes the cable at once")
    }

    func testTurningOnInputReleasesTheCableHold() async throws {
        let defaults = UserDefaults.standard
        let saved = ["controlPC", "allowUSB", "onlyDeck", "drawingMode"].map { ($0, defaults.object(forKey: $0)) }
        defer { for (key, value) in saved { defaults.set(value, forKey: key) } }
        for (key, _) in saved { defaults.set(false, forKey: key) }
        let (manager, first) = try await connectOverCable(timing: answering)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        await refuse(.tabletNeedsInput)
        try await until("refused") { manager.problem == .tabletNeedsInput }
        manager.enableTabletInput(AppSettings())
        cables.append(try await plugIn(manager))
        await answer(hostCaps: HelloAck.hostCapTablet)
        try await until("tablet") { manager.state == .connected }
        XCTAssertTrue(manager.sessionWantsInput && manager.sessionTabletMode)
    }

    /// A PC set to Graphics tablet turns this iPad down while touch control is
    /// off. The PC may go back to streaming, so the cable is answered again
    /// after a wait, without a tap on the iPad.
    func testATabletRefusalOnTheCableIsTriedAgain() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let sleeper = ManualSleeper()
        var timing = answering
        timing.cableHoldSleep = { await sleeper.sleep($0) }
        let (manager, first) = try await connectOverCable(timing: timing)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        await refuse(.tabletNeedsInput)
        try await until("the refusal shows") {
            manager.state == .disconnected && manager.problem == .tabletNeedsInput && manager.connectionError != nil
        }
        try await until("the wait starts") { sleeper.requested == [CableHold.tabletSeconds] }
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected, "the cable isn't taken during the wait")
        sleeper.advance()
        try await dialUntilTaken(manager, cables: &cables)
        await answer()
        try await until("the session") { manager.hostInfo != nil }
    }

    /// A PC too old for this app, or one so old it doesn't answer HELLO2,
    /// can't connect until someone updates it: the iPad shows that, and
    /// takes the cable again only after Try again or Connect USB, not when
    /// it comes back to the foreground. Each names an old PC in its summary.
    func testAnOldPCOnTheCableWaitsForTheUser() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        let (manager, first) = try await connectOverCable(timing: answering)
        var cables = [first]
        defer { cables.forEach { $0.stop() }; manager.cancel() }
        await refuse(.versionUnsupported, version: 1)
        try await until("the refusal shows") { manager.state == .disconnected && manager.versionMismatch == .pcOlder }
        XCTAssertEqual(manager.connectionError, VersionMismatch.pcOlder.message)
        XCTAssertEqual(manager.usbStatus, "USB: disconnected", "Use the cable is offered")
        XCTAssertTrue(summaries(manager).last?.contains(" stage=hello_sent outcome=error failure=old_pc fallback=none end=error ") == true,
                      summaries(manager).joined(separator: "\n"))
        try await Task.sleep(nanoseconds: 1_000_000_000)
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected, "no wait ends it")
        manager.handleAppBackgrounded()
        manager.handleAppForegrounded()
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .disconnected, "coming back to the app doesn't end it")

        manager.resumeUSBConnections()
        cables.append(try await plugIn(manager))
        XCTAssertEqual(manager.state, .connecting, "Connect USB takes the cable again")
        // The PC was updated: it connects as any other.
        await answer()
        try await until("the session") { manager.hostInfo != nil }
    }

    /// A PC whose cable was out asks for the iPad until it is connected. One
    /// that has just turned it down isn't asked again on the same line. A
    /// click on Connect there counts, and so does the cable out and in again,
    /// also into a PC that asks for nothing.
    func testAPCThatTurnedTheCableDownIsTriedAgainOnlyWhenSomebodyActs() async throws {
        let previousUSB = UserDefaults.standard.object(forKey: "allowUSB")
        defer { UserDefaults.standard.set(previousUSB, forKey: "allowUSB") }
        UserDefaults.standard.set(false, forKey: "allowUSB")
        var timing = answering
        timing.cableHoldSleep = { _ in try? await Task.sleep(for: .seconds(600)) }
        for status in [HelloStatus.busy, .versionUnsupported, .tabletNeedsInput] {
            for clicks in [true, false] {
                let (manager, first) = try await connectOverCable(timing: timing)
                var cables = [first]
                defer { cables.forEach { $0.stop() }; manager.cancel() }
                await refuse(status, version: status == .versionUnsupported ? 1 : 2)
                try await until("the refusal shows") { manager.state == .disconnected }
                cables.append(try await plugIn(manager))
                if clicks {
                    await hearsQuiet(answer: .connect)
                } else {
                    // A slow PC: it was asked twice, and answers both.
                    try await Task.sleep(for: .seconds(1.5))
                    try say(.call(.connect))
                    try say(.call(.connect))
                }
                try await Task.sleep(for: .seconds(0.5))
                XCTAssertEqual(manager.state, .disconnected, "\(status): it tried again by itself")
                XCTAssertTrue(manager.cableIsIn)
                if clicks {
                    try say(.call(.connect))
                } else {
                    unplug()
                    try await until("the cable is out") { !manager.cableIsIn }
                    cables.append(try await plugIn(manager))
                }
                try await until("\(status), Connect clicked: \(clicks)") { manager.state == .connecting }
            }
        }
    }

    /// The PC still holds this iPad's cable session and answers the Wi-Fi
    /// fallback with Busy, then frees up.
    func testBusyDuringTheFallbackRetriesUntilThePCIsFree() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable(timing: answering)
        defer { link.stop(); manager.cancel() }
        injectFramingFailure()
        let refused = await Task.detached { wifi.acceptSession(status: .busy) }.value
        XCTAssertTrue(refused)
        try await until("the refusal shows") { manager.state == .disconnected && manager.problem == .pcBusy }
        XCTAssertEqual(manager.reconnectAttempt, 1, "Busy keeps the automatic cycle")
        try await finishConnecting(manager, to: wifi)
    }

    /// A PC that stays busy: the user ends on its reason and Try again.
    func testBusyThroughoutTheFallbackEndsOnTheRefusal() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable(timing: fast)
        defer { link.stop(); manager.cancel() }
        let refusals = Task.detached { (0..<6).filter { _ in wifi.acceptSession(status: .busy) }.count }
        injectFramingFailure()
        try await waitForFallbackToGiveUp(manager)
        let refused = await refusals.value
        XCTAssertEqual(refused, 6, "every attempt ran")
        XCTAssertEqual(manager.problem, .pcBusy)
    }

    /// The PC says it is shutting down during the fallback (Stop and update
    /// on the PC) and comes back on the new version.
    func testAPCRestartingDuringTheFallbackIsRetried() async throws {
        let wifi = FakeUDPHost()
        enableWiFiFallback(to: wifi)
        let (manager, link) = try await connectOverCable(timing: answering)
        defer { link.stop(); manager.cancel() }
        injectFramingFailure()
        let accepted = await Task.detached { wifi.acceptSession() }.value
        XCTAssertTrue(accepted)
        try await until("handshake") { manager.hostInfo != nil }
        wifi.sendBye(.hostShuttingDown)
        try await until("the goodbye ends that attempt") { manager.state == .disconnected }
        XCTAssertEqual(manager.problem, .pcUpdating(.reconnecting))
        XCTAssertEqual(manager.reconnectAttempt, 1, "a restarting PC keeps the automatic cycle")
        try await finishConnecting(manager, to: wifi)
    }
}

private final class MemoryPairingStorage: PairingStorage {
    private var values: [String: Data] = [:]
    func records() throws -> [PairingRecord] { values.map { PairingRecord(account: $0.key, token: $0.value) } }
    func save(account: String, token: Data) throws { values[account] = token }
    func remove(account: String?) throws {
        if let account { values.removeValue(forKey: account) } else { values.removeAll() }
    }
}

/// A Wi-Fi link whose lookup fails at once, as a host name that doesn't
/// resolve does, without asking DNS.
private final class UnresolvableLink: MediaLink {
    let datagrams = MediaDatagrams()
    let controlQueue = DispatchQueue(label: "test.unresolvable")
    var onConnectionEstablished: (() -> Void)?
    var onError: ((LinkError) -> Void)?
    var onListenerReady: ((UInt16) -> Void)?
    var onClosed: (() -> Void)?

    @discardableResult func start(host: String) -> Bool {
        controlQueue.async { [weak self] in
            self?.onError?(LinkError(.resolve, "Cannot resolve \(host)"))
        }
        return true
    }

    func send(_ data: Data) {}
    func stop() {}
}

/// Ends each wait when the test says so, and remembers how long each was.
@MainActor
private final class ManualSleeper {
    private(set) var requested: [Double] = []
    private var waiting: [CheckedContinuation<Void, Never>] = []

    func sleep(_ seconds: Double) async {
        requested.append(seconds)
        await withCheckedContinuation { waiting.append($0) }
    }

    /// Ends every wait that has started.
    func advance() {
        let ended = waiting
        waiting = []
        ended.forEach { $0.resume() }
    }
}

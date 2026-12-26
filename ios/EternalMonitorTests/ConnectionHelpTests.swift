import XCTest
@testable import EternalMonitor

final class ConnectionHelpTests: XCTestCase {
    func testAddressAndPortPastedTogether() {
        for field in ["9876", "9888", ""] {
            XCTAssertEqual(ManualAddress(" 192.168.1.20:9888\n", port: field), .ready(host: "192.168.1.20", port: 9888))
        }
        XCTAssertEqual(ManualAddress("studio.local:9876", port: "8765"), .choose(host: "studio.local", pasted: 9876, current: 8765))
        XCTAssertEqual(ManualAddress("studio.local", port: " 2000 "), .ready(host: "studio.local", port: 2000))
        XCTAssertEqual(ManualAddress("[fe80::1]:9999", port: "9876"), .ready(host: "fe80::1", port: 9999))
        XCTAssertEqual(ManualAddress("::1:9876", port: "2345"), .ready(host: "::1:9876", port: 2345))
        XCTAssertEqual(ManualAddress("[::1]", port: "9876"), .ready(host: "::1", port: 9876))
        XCTAssertEqual(ManualAddress("studio.local: 9888", port: "9876"), .ready(host: "studio.local", port: 9888))
        XCTAssertEqual(ManualAddress("studio.local:", port: "9888"), .ready(host: "studio.local", port: 9888))
    }

    func testOnlyAPasteIsSplitBeforeConnect() {
        XCTAssertTrue(AddressEntry.isPaste("127.0.0.1:9878", over: ""))
        XCTAssertTrue(AddressEntry.isPaste("127.0.0.1:9878", over: "192.168.1.2"))
        // Two quick characters can arrive in one change. The port still follows the colon.
        XCTAssertFalse(AddressEntry.isPaste("127.0.0.1:", over: "127.0.0"))
        XCTAssertFalse(AddressEntry.isPaste("127.0.0.1:98", over: "127.0.0.1"))
        XCTAssertFalse(AddressEntry.isPaste("1", over: ""))
    }

    /// Each new page starts with the computer used last, also when the
    /// settings in memory were read before it was saved.
    func testTheAddressStartsWithTheComputerUsedLast() {
        let defaults = UserDefaults.standard, saved = ["lastHost", "lastPort"].map { ($0, defaults.object(forKey: $0)) }
        defer { for (key, value) in saved { defaults.set(value, forKey: key) } }
        for (host, port, shown) in [("192.168.1.20", 9911, "9911"), ("studio.local", 9922, "9922"), ("192.168.1.21", 0, "9876"), ("192.168.1.22", 99_999, "65535")] {
            defaults.set(host, forKey: "lastHost")
            defaults.set(port, forKey: "lastPort")
            XCTAssertEqual(AddressEntry.last, AddressEntry(host: host, port: shown))
        }
        defaults.set("", forKey: "lastHost")
        XCTAssertEqual(AddressEntry.last, AddressEntry())
        defaults.removeObject(forKey: "lastHost")
        defaults.removeObject(forKey: "lastPort")
        XCTAssertEqual(AddressEntry.last, AddressEntry())
    }

    func testPairingCodeWithSpacesStillGetsTheSpecificExplanation() {
        for input in ["390 756", "390756", " 390\u{202f}756 "] {
            guard case let .ready(host, _) = ManualAddress(input, port: "9876") else {
                return XCTFail("Expected the pairing code classifier")
            }
            XCTAssertEqual(ConnectionProblem.typedAddress(host), .pairingCodeAsAddress)
        }
    }

    func testBadInputsCannotBeDialed() {
        for bad in ["0", "-1", "+100", "65536", "12a", "98 76"] {
            // Changing the Port field can't fix the first one.
            XCTAssertEqual(ManualAddress("studio:\(bad)", port: "9876"), .invalidPastedPort)
            XCTAssertEqual(ManualAddress("studio", port: bad), .invalidPort)
        }
        XCTAssertEqual(ManualAddress("studio", port: ""), .invalidPort)
        XCTAssertEqual(ManualAddress("studio:", port: ""), .invalidPort)
        for bad in ["[::1", "[]", ":123", "[::1]x", "host:9876:9876", "192.168.1.12:9876:9876", "http://studio", "a b"] {
            XCTAssertEqual(ManualAddress(bad, port: "9876"), .invalidAddress, bad)
        }
        XCTAssertEqual(ManualAddress(" \n", port: "9876"), .empty)
    }

    func testNoGuessWithoutReliableEvidence() {
        let host = "192.168.1.20"
        let local = MovedPC.Route(interface: "en0", direct: true, address: "192.168.1.7", netmask: "255.255.255.0")
        let path = MovedPC.Path(kind: "wifi", route: local)
        var watch = PCReturn(name: nil, host: host, port: 9876)
        let other = "10.0.0.1"
        XCTAssertNil(ConnectionHelp.timeout(watch: watch, host: other, port: 9876, path: path))
        _ = watch.heard([])
        XCTAssertEqual(ConnectionHelp.timeout(watch: watch, host: host, port: 9876, path: path), .unlisted)
        XCTAssertEqual(ConnectionHelp.timeout(watch: watch, host: other, port: 9876, path: path), .otherNetwork)
        // Mobile data can't reach a home network. Over a VPN it may.
        let mobile = MovedPC.Path(kind: "cellular", route: local)
        XCTAssertEqual(ConnectionHelp.timeout(watch: watch, host: other, port: 9876, path: mobile), .mobileData)
        XCTAssertNil(ConnectionHelp.timeout(watch: watch, host: "100.101.102.103", port: 9876, path: mobile))
        XCTAssertNil(ConnectionHelp.timeout(watch: watch, host: other, port: 9876, path: nil))
        watch.couldNotSearch()
        XCTAssertNil(ConnectionHelp.timeout(watch: watch, host: other, port: 9876, path: path))
    }

    func testVirtualRangesAreOnlyAHintOutsideTheLocalNetwork() {
        let route = MovedPC.Route(interface: "en0", direct: true, address: "10.0.2.30", netmask: "255.255.255.0")
        let path = MovedPC.Path(kind: "wifi", route: route)
        var watch = PCReturn(name: nil, host: "192.168.56.8", port: 9876)
        _ = watch.heard([])
        for address in ["100.64.0.1", "100.127.0.1", "192.168.56.8"] {
            XCTAssertEqual(ConnectionHelp.timeout(watch: watch, host: address, port: 9876, path: path), .virtualAddress)
        }
        XCTAssertEqual(ConnectionHelp.timeout(watch: watch, host: "10.0.2.2", port: 9876, path: path), .unlisted)
        XCTAssertNil(ConnectionHelp.timeout(watch: watch, host: "100.128.0.1", port: 9876, path: path))
    }

    @MainActor func testOnlyTheTypedAddressCanContinueOnItsOwn() {
        let tried = ConnectionDebugState(host: "192.168.1.20", port: 9876)
        let same = DiscoveredHost(name: "Studio", address: tried.host, port: tried.port)
        let other = DiscoveredHost(name: "Office", address: "192.168.1.21", port: tried.port)
        XCTAssertTrue(ConnectView.justAppeared(tried, before: [other], now: [same, other]))
        XCTAssertFalse(ConnectView.justAppeared(tried, before: [], now: [other]))
        XCTAssertFalse(ConnectView.justAppeared(tried, before: [same], now: [same, other]))
        XCTAssertFalse(ConnectView.justAppeared(tried, before: [], now: [same, same]))
    }

    func testAPCThatLeftTheListIsNotCalledVisible() {
        let host = "192.168.1.20"
        let local = MovedPC.Route(interface: "en0", direct: true, address: "192.168.1.7", netmask: "255.255.255.0")
        let path = MovedPC.Path(kind: "wifi", route: local)
        var watch = PCReturn(name: nil, host: host, port: 9876)
        _ = watch.heard([DiscoveredHost(name: "EternalMonitor (Test PC)", address: host, port: 9876)])
        XCTAssertEqual(ConnectionHelp.timeout(watch: watch, host: host, port: 9876, path: path), .visible)
        _ = watch.heard([])
        XCTAssertNil(ConnectionHelp.timeout(watch: watch, host: host, port: 9876, path: path))
    }

    func testFeedbackIncludesOnlyTheStructuredSummaryForProblems() {
        var context = Feedback.Context(appVersion: "0.3.7", build: "8", systemVersion: "27", model: "iPad",
                                       pcVersion: "0.3.7", connection: nil)
        context.help = .visible
        context.attempts = 3
        context.attemptedTransport = "Wi-Fi"
        let kind = Feedback.Kind.problem("Your PC is on, but it isn't answering")
        XCTAssertTrue(Feedback.subject(kind, context).contains("pc_visible"))
        let message = Feedback.body(kind, context)
        XCTAssertTrue(message.contains(ConnectionHelp.visible.evidence))
        XCTAssertTrue(message.contains("Attempts: 3"))
        XCTAssertTrue(message.contains("Last attempt: Wi-Fi"))
        XCTAssertFalse(Feedback.body(.general, context).contains("Attempts:"))
        XCTAssertFalse(Feedback.subject(.general, context).contains("pc_visible"))
    }
}

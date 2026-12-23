import XCTest
@testable import EternalMonitor

/// What a computer is called and what it is: learned from it, remembered,
/// and never what it is found by.
@MainActor
final class ComputerTests: XCTestCase {
    private let suite = "ComputerTests"
    private var defaults: UserDefaults!

    override func setUp() async throws {
        defaults = UserDefaults(suiteName: suite)
        defaults.removePersistentDomain(forName: suite)
    }

    override func tearDown() async throws { defaults.removePersistentDomain(forName: suite) }

    private func txt(_ entries: [String: String]) -> Data {
        NetService.data(fromTXTRecord: entries.mapValues { Data($0.utf8) })
    }

    func testANameIsOneShortLineOfPlainText() {
        XCTAssertEqual(Computer.clean("  Main\n\tPC  "), "Main PC")
        XCTAssertEqual(Computer.clean("Main \u{202E}PC\u{2069}"), "Main PC", "nothing turns the text around it")
        XCTAssertEqual(Computer.clean("كمبيوتر سامي"), "كمبيوتر سامي")
        XCTAssertEqual(Computer.clean("👩‍🚀 PC"), "👩‍🚀 PC", "an emoji of several stays whole")
        let longest = String(repeating: "a", count: Computer.maxCharacters)
        XCTAssertEqual(Computer.clean(longest), longest)
        XCTAssertEqual(Computer.clean(longest + "a"), longest.dropLast() + "…")
        for empty in [nil, "", " \n", "\u{200F}\u{2066}"] { XCTAssertNil(Computer.clean(empty)) }
        // Something that looks like a command or markup is a name like any other.
        XCTAssertEqual(Computer.clean("<b>%@ $(x)"), "<b>%@ $(x)")
    }

    func testAComputerIsRememberedByItsNetworkName() {
        let names = ComputerNames(defaults: defaults)
        XCTAssertEqual(names.computer("DESKTOP-7Q2"), Computer(name: "DESKTOP-7Q2", kind: nil), "nothing is guessed")
        names.heard("DESKTOP-7Q2", name: "Main PC", kind: .windows)
        names.heard("MacBook-Pro", name: "Sam's MacBook Pro", kind: .mac)
        let later = ComputerNames(defaults: defaults)
        XCTAssertEqual(later.computer("DESKTOP-7Q2"), Computer(name: "Main PC", kind: .windows))
        XCTAssertEqual(later.computer("MacBook-Pro").kind, .mac)
        later.heard("DESKTOP-7Q2", name: "Brother's PC", kind: .windows)
        XCTAssertEqual(later.computer("DESKTOP-7Q2").name, "Brother's PC")
        // It went back to a version without names.
        later.heard("DESKTOP-7Q2", name: nil, kind: .windows)
        XCTAssertEqual(later.computer("DESKTOP-7Q2").name, "DESKTOP-7Q2")
        later.forgetAll()
        XCTAssertNil(ComputerNames(defaults: defaults).computer("MacBook-Pro").kind)
    }

    func testOnlySoManyAreRemembered() {
        let names = ComputerNames(defaults: defaults)
        for index in 0..<100 { names.heard("PC-\(index)", name: "Name \(index)", kind: .windows) }
        XCTAssertEqual(names.computer("PC-99").name, "Name 99")
        XCTAssertEqual(names.computer("PC-0").name, "PC-0")
        XCTAssertEqual(names.computer("PC-\(100 - ComputerNames.kept)").name, "Name \(100 - ComputerNames.kept)")
    }

    func testAnAnnouncementSaysWhatItIsAndWhatItIsCalled() {
        func host(_ entries: [String: String]) -> DiscoveredHost {
            .resolved(name: "EternalMonitor (DESKTOP-7Q2)", port: 9876, addresses: [], txt: txt(entries))
        }
        let named = host(["version": "0.4.0", "proto": "2", "platform": "windows", "name": "Main PC 🖥️"])
        XCTAssertEqual(named.givenName, "Main PC 🖥️")
        XCTAssertEqual(named.kind, .windows)
        XCTAssertEqual(named.version, "0.4.0")
        XCTAssertEqual(named.pcName, "DESKTOP-7Q2", "it is found by the same name as before")
        XCTAssertEqual(host(["platform": "macos"]).kind, .mac)
        XCTAssertNil(host(["platform": "linux"]).kind)
        XCTAssertNil(host([:]).kind)
        XCTAssertNil(host(["platform": "windows"]).givenName)
    }

    func testTheSearchRemembersWhatItHears() {
        let names = ComputerNames(defaults: defaults)
        let scanner = NetworkScanner(computers: names)
        scanner.merge(DiscoveredHost(name: "EternalMonitor (DESKTOP-7Q2)", address: "192.0.2.20", port: 9876, givenName: "Main PC", kind: .windows))
        XCTAssertEqual(names.computer("DESKTOP-7Q2"), Computer(name: "Main PC", kind: .windows))
        // A record that says nothing changes nothing.
        scanner.merge(DiscoveredHost(name: "EternalMonitor (DESKTOP-7Q2)", address: "192.0.2.21", port: 9876))
        XCTAssertEqual(names.computer("DESKTOP-7Q2").name, "Main PC")
    }

    func testTwoWithOneNameAreToldApart() {
        let now = Date()
        func pc(_ network: String, _ name: String, _ kind: Computer.Kind?, _ lastUsed: Date? = nil) -> HomePC {
            HomePC(id: network, name: network, computer: Computer(name: name, kind: kind), port: 9876, lastUsed: lastUsed)
        }
        func kinds(_ pcs: [HomePC]) -> [String?] { pcs.map { $0.kindToTell(from: pcs, now: now) } }
        XCTAssertEqual(kinds([pc("A", "Sam's PC", .windows, now), pc("B", "Main PC", .windows)]), [nil, nil])
        XCTAssertEqual(kinds([pc("A", "Sam's PC", .windows, now), pc("B", "Sam's PC", .windows)]),
                       ["Windows PC, used today", "Windows PC, new here"])
        XCTAssertEqual(kinds([pc("A", "Sam's PC", .windows, now - 3 * 86_400), pc("B", "Sam's PC", .windows)]),
                       ["Windows PC, used before", "Windows PC, new here"])
        XCTAssertEqual(kinds([pc("A", "Sam's PC", .windows), pc("B", "Sam's PC", .windows)]), ["Windows PC, A", "Windows PC, B"])
        XCTAssertEqual(kinds([pc("A", "Sam's", .windows), pc("B", "Sam's", .mac)]), [nil, nil], "the kind tells them apart")
    }

    /// In a sentence written the other way, a name keeps its own order.
    func testANameKeepsItsOrderInASentence() {
        let before = LanguageStore.shared.choice
        defer { LanguageStore.shared.choice = before }
        LanguageStore.shared.choice = .en
        XCTAssertEqual(Computer(name: "Main PC").inText, "Main PC")
        XCTAssertEqual(Computer(name: "كمبيوتر (2)").inText, "\u{2068}كمبيوتر (2)\u{2069}")
        LanguageStore.shared.choice = .ar
        XCTAssertEqual(Computer(name: "Main PC").inText, "\u{2068}Main PC\u{2069}")
    }

    /// The name can tell who its owner is, so our statistics don't get it.
    func testANameStaysOutOfUploads() {
        ComputerNames(defaults: defaults).heard("DESKTOP-7Q2", name: "Zebulon's PC", kind: .windows)
        XCTAssertFalse(SupportDiagnostics.redactForUpload("Nothing came from Zebulon's PC today", category: "ctrl").contains("Zebulon"))
    }
}

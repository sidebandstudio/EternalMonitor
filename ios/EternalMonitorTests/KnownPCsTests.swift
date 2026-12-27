import CryptoKit
import XCTest
@testable import EternalMonitor
@testable import EternalTransportV3

/// The rule in `KnownPCs`, read from top to bottom: who is known and how, when
/// a connection may go unsealed, for how long, and what is kept.
final class KnownPCsTests: XCTestCase {
    private typealias PC = KnownPCs.PC
    private let key = Data(1...16), otherKey = Data(17...32), host = id16(0xB0)

    override func setUp() {
        let saved = ["privatePCNames", "allowedPCs", "privateConnection"].map { ($0, UserDefaults.standard.object(forKey: $0)) }
        saved.forEach { UserDefaults.standard.removeObject(forKey: $0.0) }
        UserDefaults.standard.set(true, forKey: "privateConnection")
        addTeardownBlock { saved.forEach { UserDefaults.standard.set($0.1, forKey: $0.0) } }
    }

    /// As the app sees it, `now` or later.
    private func known(privatePCs: [Id16: Set<String>] = [:], oldKeys: [Data: Set<String>] = [:], names: Set<String> = [], recents: [RecentConnection] = [],
                       now: Date = .now) -> KnownPCs {
        KnownPCs(pairings: (privatePCs: privatePCs, oldKeys: oldKeys, names: names), recents: recents, now: now)
    }

    // MARK: - Who it is

    func testAPCIsKnownByItsKeyAndItsNamesNeverByItsAddress() {
        let known = KnownPCs(privateNames: ["STUDIO-PC", "Main PC"], allowedNames: ["OLD-PC"], oldKeys: [key: ["OLD-PC"]])
        XCTAssertEqual(known.kind(of: PC(names: ["studio-pc"])), .isPrivate)
        XCTAssertEqual(known.kind(of: PC(names: ["DESKTOP-1", "Main PC"])), .isPrivate, "by the name it is shown with")
        XCTAssertEqual(known.kind(of: PC(names: ["DESKTOP-1"], key: PairingStore.reference(host))), .isPrivate)
        XCTAssertEqual(known.kind(of: PC(names: ["DESKTOP-1"], key: key)), .older)
        XCTAssertEqual(known.kind(of: PC(names: ["STUDIO-PC"], key: key)), .isPrivate, "a private PC's name comes first")
        XCTAssertEqual(known.kind(of: PC(names: ["OLD-PC"])), .allowed)
        for unknown in [PC(names: ["DESKTOP-1"]), PC()] {
            XCTAssertEqual(known.kind(of: unknown), .unknown)
        }
    }

    /// Two names are the same if they look it, or Bonjour numbered one.
    func testNamesAreComparedAsTheyLook() {
        for name in ["STUDIO-PC", "studio-pc", "Studio-PC (2)", "  STUDIO-PC ", "STUDIO\u{200E}-PC", "ＳＴＵＤＩＯ-PC",
                     "STUDIO\u{200B}-PC", "\u{2060}STUDIO-PC", "STUDIO-PC\u{FE0F}", "STU\u{00AD}DIO-PC\u{E0061} (2)", "STUDIO-PC (2) ", "STUDIO-PC (2) \u{200B}"] {
            XCTAssertTrue(KnownPCs(privateNames: ["STUDIO-PC"]).isPrivate([name]), name)
        }
        for name in ["STUDIO-PC2", "STUDIO", "", "\u{200E}", "STUDIO-PC (x)"] {
            XCTAssertFalse(KnownPCs(privateNames: ["STUDIO-PC", "", "\u{200E}"]).isPrivate([name]), name)
        }
    }

    // MARK: - When it may go unsealed

    /// Every kind of PC that opens a session unsealed: what it is called, the
    /// key it shows, how the iPad got there, and what comes of it.
    func testWhenASessionMayGoUnsealed() {
        // The laptop's key is one that this iPad has as well.
        let known = KnownPCs(privateNames: ["STUDIO-PC"], allowedNames: ["OPEN-PC"], oldKeys: [key: ["OLD-PC", "Its first name"], otherKey: ["LAPTOP"]])
        let older = PC(names: ["OLD-PC"], key: key), unknown = PC(names: ["NEW-PC"]), anyKey = Data(33...48)
        typealias Way = (name: String, shown: Data?, to: PC, isUSB: Bool, yes: Bool)
        let ways: [(String, Way, KnownPCs.Opening)] = [
            ("an older PC takes this iPad's key", ("OLD-PC", nil, older, false, false), .goesOn),
            ("or shows it", ("OLD-PC", key, older, false, false), .goesOn),
            ("by any name it was saved with", ("its first name", key, older, false, false), .goesOn),
            ("another key than the iPad's", ("OLD-PC", anyKey, older, false, false), .needsYes),
            ("another PC's key", ("OLD-PC", otherKey, older, false, false), .needsYes),
            ("its key by another name", ("NEW-PC", key, older, false, false), .needsYes),
            ("another name takes its key", ("NEW-PC", nil, older, false, false), .needsYes),
            ("once the person said yes to that", ("NEW-PC", nil, older, false, true), .goesOn),
            ("an unknown PC", ("NEW-PC", nil, unknown, false, false), .needsYes),
            ("an unknown PC that gives a key", ("NEW-PC", anyKey, unknown, false, false), .needsYes),
            ("or one that this iPad has", ("NEW-PC", key, unknown, false, false), .needsYes),
            ("once the person said yes", ("NEW-PC", nil, unknown, false, true), .goesOn),
            ("once the person typed its code", ("NEW-PC", anyKey, unknown, false, true), .goesOn),
            ("an allowed PC", ("OPEN-PC", nil, unknown, false, false), .goesOn),
            ("a private PC's name", ("STUDIO-PC", nil, unknown, false, false), .never),
            ("whatever the person said", ("STUDIO-PC", nil, unknown, false, true), .never),
            ("whatever it was asked for", ("studio-pc (2)", nil, older, false, false), .never),
            ("whatever it shows", ("STUDIO-PC", key, older, false, false), .never),
            ("the cable: it shows a key this iPad has", ("OLD-PC", key, PC(), true, false), .goesOn),
            ("the cable: that key by another name", ("NEW-PC", key, PC(), true, false), .needsYes),
            ("the cable: another key", ("OLD-PC", anyKey, PC(), true, false), .needsYes),
            ("the cable: no key", ("OLD-PC", nil, PC(), true, false), .needsYes),
            ("the cable: no key, whichever it's taken for", ("OLD-PC", nil, older, true, false), .needsYes),
            ("the cable: an allowed PC", ("OPEN-PC", nil, PC(), true, false), .goesOn),
            ("the cable: a private PC's name", ("STUDIO-PC", anyKey, PC(), true, true), .never),
            ("the cable: a private PC's name, whatever it shows", ("STUDIO-PC", key, PC(), true, true), .never),
        ]
        for (what, way, comes) in ways {
            XCTAssertEqual(known.opening(by: way.name, shown: way.shown, to: way.to, isUSB: way.isUSB, yes: way.yes), comes, what)
        }
        // One that the private PC has kept says no more.
        let both = KnownPCs(privateNames: ["STUDIO-PC"], oldKeys: [key: ["STUDIO-PC"]])
        for isUSB in [false, true] {
            XCTAssertEqual(both.opening(by: "STUDIO-PC", shown: key, to: PC(key: key), isUSB: isUSB, yes: true), .never)
        }
    }

    func testAKeyIsOneOfItsOwnOnlyWhole() {
        let known = KnownPCs(oldKeys: [key: ["PC"], otherKey: ["PC", "Laptop"]])
        XCTAssertTrue(known.isOldKey(key, of: "pc"))
        XCTAssertTrue(known.isOldKey(otherKey, of: "PC"))
        XCTAssertTrue(known.isOldKey(otherKey, of: "Laptop"))
        XCTAssertFalse(known.isOldKey(key, of: "Laptop"))
        for name in ["", "\u{200B}"] { XCTAssertFalse(KnownPCs(oldKeys: [key: [name]]).isOldKey(key, of: name)) }
        for wrong in [key.prefix(15), key + [0], Data(), Data(count: 16)] { XCTAssertFalse(known.isOldKey(Data(wrong), of: "PC")) }
        for place in 0..<16 {
            for bits: UInt8 in 1...255 {
                var near = key
                near[place] ^= bits
                XCTAssertFalse(known.isOldKey(near, of: "PC"), "\(place) \(bits)")
            }
        }
        XCTAssertFalse(KnownPCs().isOldKey(Data(), of: "PC"))
    }

    /// The first connection to a PC with an older version waits this long,
    /// once. A PC that is there is asked a few times by then.
    func testTheWaitForAnUnknownPCIsShort() {
        XCTAssertLessThan(KnownPCs.questionWait, .seconds(1))
        XCTAssertGreaterThanOrEqual(KnownPCs.questionWait, CodeConfig().retryInterval * 4)
    }

    // MARK: - What is kept, and for how long

    func testAnAllowedPCIsKnownUntil30DaysAfterItsLastConnection() {
        let start = Date(timeIntervalSince1970: 1_800_000_000), day: TimeInterval = 86_400
        func isAllowed(_ after: TimeInterval) -> Bool { known(now: start + after).kind(of: PC(names: ["OPEN-PC"])) == .allowed }
        KnownPCs.connectedWithoutKey("OPEN-PC", now: start)
        XCTAssertTrue(isAllowed(0) && isAllowed(29 * day))
        XCTAssertFalse(isAllowed(30 * day))
        KnownPCs.connectedWithoutKey("OPEN-PC", now: start + 29 * day)
        XCTAssertTrue(isAllowed(58 * day))
        XCTAssertFalse(isAllowed(-2 * day), "nor for longer with a clock that went back")
        // It has a key now, or a private connection.
        for ends in [{ KnownPCs.noLongerAllowed("open-pc (2)") }, { KnownPCs.connectedPrivately(self.host, names: ["DESKTOP-1", "Open-PC"]) }] {
            KnownPCs.connectedWithoutKey("OPEN-PC", now: start)
            ends()
            XCTAssertEqual(known(now: start).allowedNames, [])
        }
    }

    /// Any number of names is no way to fill the iPad.
    func testOnlySoManyAreKept() {
        let start = Date.now
        for n in 0..<100 { KnownPCs.connectedWithoutKey("PC-\(n)", now: start + Double(n)) }
        KnownPCs.connectedWithoutKey("", now: start + 200)
        let kept = known(now: start + 100)
        XCTAssertEqual(kept.allowedNames.count, 32)
        XCTAssertTrue(kept.allowedNames.contains("pc-99"))
        for n in 0..<100 { KnownPCs.connectedPrivately(host, names: ["Its name \(n)"]) }
        XCTAssertEqual(known().privateNames.count, 8)
        XCTAssertTrue(known().isPrivate(["Its name 99"]))
    }

    func testAPrivatePCIsKnownByTheNamesItGaveUntilItIsForgotten() {
        let other = id16(0xB1)
        KnownPCs.connectedPrivately(host, names: ["STUDIO-PC"])
        KnownPCs.connectedPrivately(host, names: ["STUDIO-PC", "Main PC"])
        KnownPCs.connectedPrivately(other, names: ["LAPTOP"])
        XCTAssertTrue(known(now: .distantFuture).isPrivate(["Main PC"]), "however long ago")
        XCTAssertEqual(KnownPCs.privatePCs(called: ["main pc"]), [host])
        XCTAssertEqual(KnownPCs.privatePCs(called: ["NEW-PC"]), [])
        XCTAssertEqual(KnownPCs.names(of: host), ["STUDIO-PC", "Main PC"])
        XCTAssertEqual(KnownPCs.names(of: id16(0xB2)), [])
        KnownPCs.forget([host], names: ["STUDIO-PC"])
        XCTAssertFalse(known().isPrivate(["STUDIO-PC", "Main PC"]))
        XCTAssertTrue(known().isPrivate(["LAPTOP"]))
        KnownPCs.forgetAll()
        XCTAssertFalse(known().isPrivate(["LAPTOP"]))
    }

    /// A name belongs to the PC that has it. An older one's goes with its key.
    func testWhoseNameItIs() {
        let another = id16(0xB1)
        KnownPCs.connectedPrivately(host, names: ["STUDIO-PC", "Main PC"])
        let known = known(privatePCs: [another: ["DESK-PC"]], oldKeys: [key: ["OLD-PC", "STUDIO-PC"]])
        for name in ["STUDIO-PC", "main pc", "Studio-PC (2)"] {
            XCTAssertFalse(known.isAnothers(name, than: host), name)
            for hasKey in [false, true] { XCTAssertTrue(known.isAnothers(name, than: another, hasKey: hasKey), name) }
        }
        XCTAssertFalse(known.isAnothers("DESK-PC", than: another), "as it was paired")
        XCTAssertTrue(known.isAnothers("DESK-PC", than: host))
        XCTAssertTrue(known.isAnothers("old-pc", than: host))
        XCTAssertFalse(known.isAnothers("OLD-PC", than: host, hasKey: true))
        for name in ["NEW-PC", ""] { XCTAssertFalse(known.isAnothers(name, than: host), name) }
        // Once two have one name by the person's choice, it is both PCs'.
        KnownPCs.connectedPrivately(another, names: ["Main PC"])
        for id in [host, another] { XCTAssertFalse(self.known().isAnothers("Main PC", than: id)) }
    }

    // MARK: - People who only update the iPad

    /// What 0.3.9 saved, as it wrote it: three PCs whose picture it showed,
    /// the last one from before it saved names.
    private let savedBy039 = Data("""
        [{"host":"192.0.2.20","port":9876,"lastUsed":820000000.5,"isUSB":false,"name":"STUDIO-PC","found":true},
         {"host":"192.0.2.21","port":9876,"lastUsed":810000000,"isUSB":false,"name":"OPEN-PC","found":false},
         {"host":"CABLE-PC","port":9877,"lastUsed":800000000,"isUSB":true},
         {"host":"192.0.2.22","port":9876,"lastUsed":700000000,"isUSB":false}]
        """.utf8)

    /// One with a key goes on with it. One that asks for no code goes on
    /// without a question, by the name it gave then.
    func testThePCsOf039AreTakenOverOnce() throws {
        let recents = try JSONDecoder().decode([RecentConnection].self, from: savedBy039)
        XCTAssertEqual(recents.count, 4)
        let updated = known(oldKeys: [key: ["STUDIO-PC"]], names: ["STUDIO-PC"], recents: recents)
        XCTAssertEqual(updated.kind(of: PC(names: ["STUDIO-PC"], key: key)), .older)
        XCTAssertEqual(updated.allowedNames, ["open-pc", "cable-pc"], "not the one with a key, nor an address")
        XCTAssertEqual(updated.opening(by: "OPEN-PC", shown: nil, to: PC(names: ["OPEN-PC"]), isUSB: false), .goesOn)
        XCTAssertEqual(updated.opening(by: "CABLE-PC", shown: nil, to: PC(), isUSB: true), .goesOn)
        // What is saved later is no PC of 0.3.9.
        let later = recents + [RecentConnection(host: "192.0.2.30", port: 9876, lastUsed: .now, isUSB: false, name: "LATER-PC")]
        XCTAssertEqual(known(oldKeys: [key: ["STUDIO-PC"]], names: ["STUDIO-PC"], recents: later).allowedNames, ["open-pc", "cable-pc"])
    }

    /// An iPad without a single key may have lost them, as after a backup came
    /// back: it asks about each PC once, and that is how it stays.
    func testWithoutAnyKeyNoneIsTakenOver() throws {
        let recents = try JSONDecoder().decode([RecentConnection].self, from: savedBy039)
        XCTAssertEqual(known(recents: recents).allowedNames, [])
        let opening = known(recents: recents).opening(by: "OPEN-PC", shown: nil, to: PC(names: ["OPEN-PC"]), isUSB: false)
        XCTAssertEqual(opening, .needsYes)
        XCTAssertEqual(known(oldKeys: [key: ["NEW-PC"]], names: ["NEW-PC"], recents: recents).allowedNames, [], "nor later")
        KnownPCs.connectedWithoutKey("OPEN-PC")
        XCTAssertEqual(known(recents: recents).allowedNames, ["open-pc"], "but once the person said yes")
    }

    /// What the person forgot doesn't come back, also if private connections
    /// were off then.
    func testForgettingAllEndsTheTakeOver() throws {
        let recents = try JSONDecoder().decode([RecentConnection].self, from: savedBy039)
        for isOn in [true, false] {
            UserDefaults.standard.removeObject(forKey: "allowedPCs")
            UserDefaults.standard.set(isOn, forKey: "privateConnection")
            KnownPCs.forgetAll()
            UserDefaults.standard.set(true, forKey: "privateConnection")
            XCTAssertEqual(known(oldKeys: [key: ["STUDIO-PC"]], names: ["STUDIO-PC"], recents: recents).allowedNames, [], "\(isOn)")
        }
    }

    // MARK: - An older key over the cable

    /// A known answer, the same as on the PC (`pairing.rs`).
    func testTheWordForAKeyIsTheSharedKnownAnswer() {
        func hex(_ data: some Sequence<UInt8>) -> String { data.map { String(format: "%02x", $0) }.joined() }
        XCTAssertEqual(hex(ProofQuestion.cableWord(key, clientNonce: 0x0102_0304)), "e3011644f6af5e115755013a345c3432")
        XCTAssertNotEqual(ProofQuestion.cableWord(key, clientNonce: 1), ProofQuestion.cableWord(key, clientNonce: 2))
    }

    /// One question over the cable for every key: it says how many there are
    /// to nobody, and only an answer that names no place counts.
    func testTheQuestionOverTheCable() throws {
        let all = ProofQuestion.overCable([key, otherKey]), questions = all.map(\.asks)
        XCTAssertEqual(all.map(\.key), [key, otherKey])
        XCTAssertEqual(questions[0].datagram, questions[1].datagram)
        guard case .identify(let ask)? = EternalMonitor.Wire.parseControl(questions[0].datagram)?.message else { return XCTFail("no question") }
        func answer(_ token: Data, port: UInt16 = 0, addresses: [Data] = []) -> Data {
            EternalMonitor.Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .identity(WireIdentity(
                nonce: ask.nonce, port: port, addresses: addresses,
                proof: MovedPC.proof(token: token, nonce: ask.nonce, port: port, addresses: addresses))))
        }
        XCTAssertEqual(questions.map { $0.isProof(answer(otherKey), address: nil, port: 0) }, [false, true])
        XCTAssertEqual(questions.map { $0.isProof(answer(Data(count: 16)), address: nil, port: 0) }, [false, false])
        let wifi = answer(key, port: 9876, addresses: [Data([192, 0, 2, 20])])
        XCTAssertFalse(questions[0].isProof(wifi, address: nil, port: 0), "an answer from Wi-Fi")
        XCTAssertTrue(questions[0].isProof(wifi, address: Data([192, 0, 2, 20]), port: 9876))
        XCTAssertFalse(questions[0].isProof(wifi, address: Data([192, 0, 2, 21]), port: 9876))
    }
}

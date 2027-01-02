import EternalTransportV3
import Security
import SwiftUI
import XCTest
@testable import EternalMonitor

/// What earlier versions left on an iPad, read by this one. `Fixtures/saved`
/// holds the settings and the Keychain items as each version's own code wrote
/// them: `default` after its first start, `changed` with every choice changed
/// and some PCs paired. `means` is how that version read them itself. The
/// names, keys and addresses are made up.
@MainActor
final class SavedByEarlierVersionsTests: XCTestCase {
    private struct Saved {
        let version: String
        let defaults: [String: Any]
        let keychain: [[String: Any]]
        let means: [String: Any]
        var isBeta: Bool { version.hasPrefix("0.4") }
    }

    /// As they are in the files, whatever this version calls them.
    private static let services = ["com.eternal.monitor.pairing", "com.eternal.monitor.transport-v3"]
    /// When the files were written, by the clock given to what wrote them.
    private let now = Date(timeIntervalSince1970: 1_766_500_000)
    private var domain: String { Bundle.main.bundleIdentifier! }

    override func setUp() async throws {
        let before = UserDefaults.standard.persistentDomain(forName: domain) ?? [:], keys = try items()
        addTeardownBlock { @MainActor in
            UserDefaults.standard.setPersistentDomain(before, forName: self.domain)
            try self.setItems(keys)
        }
    }

    private func items() throws -> [[String: Any]] {
        try Self.services.flatMap { service -> [[String: Any]] in
            var result: CFTypeRef?
            let query: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
                kSecMatchLimit as String: kSecMatchLimitAll, kSecReturnAttributes as String: true, kSecReturnData as String: true,
            ]
            let status = SecItemCopyMatching(query as CFDictionary, &result)
            guard status == errSecSuccess || status == errSecItemNotFound else { throw KeychainPairingStorage.Failure(status: status) }
            return try (result as? [[String: Any]] ?? []).map { item in
                ["service": service, "account": try XCTUnwrap(item[kSecAttrAccount as String]),
                 "accessible": try XCTUnwrap(item[kSecAttrAccessible as String]), "data": try XCTUnwrap(item[kSecValueData as String])]
            }
        }
    }

    private func setItems(_ items: [[String: Any]]) throws {
        for service in Self.services {
            SecItemDelete([kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service] as CFDictionary)
        }
        for item in items {
            let new: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: item["service"]!, kSecAttrAccount as String: item["account"]!,
                kSecAttrAccessible as String: item["accessible"]!, kSecValueData as String: item["data"]!,
            ]
            XCTAssertEqual(SecItemAdd(new as CFDictionary, nil), errSecSuccess)
        }
    }

    /// Puts what each version left on this iPad, and looks at it.
    private func forEach(_ name: String, _ look: (Saved) throws -> Void) throws {
        let folder = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "saved", withExtension: nil, subdirectory: "Fixtures"))
        let versions = try FileManager.default.contentsOfDirectory(atPath: folder.path).sorted()
        XCTAssertEqual(versions, ["0.3.6", "0.3.9", "0.4.0-build-1476"])
        for version in versions {
            let data = try Data(contentsOf: folder.appendingPathComponent("\(version)/\(name).plist"))
            let all = try XCTUnwrap(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
            let saved = Saved(version: version, defaults: try XCTUnwrap(all["defaults"] as? [String: Any]),
                              keychain: try XCTUnwrap(all["keychain"] as? [[String: Any]]), means: try XCTUnwrap(all["means"] as? [String: Any]))
            UserDefaults.standard.setPersistentDomain(saved.defaults, forName: domain)
            try setItems(saved.keychain)
            try XCTContext.runActivity(named: version) { _ in try look(saved) }
        }
    }

    private func meaning(of settings: AppSettings) -> [String: Any] {
        ["playPCaudio": settings.playPCaudio, "allowUSB": settings.allowUSB, "showHUD": settings.showHUD, "keepScreenAwake": settings.keepScreenAwake,
         "autoResumeOnForeground": settings.autoResumeOnForeground, "controlPC": settings.controlPC, "drawingMode": settings.drawingMode,
         "commandAsControl": settings.commandAsControl, "autoReconnect": settings.autoReconnect, "targetFPS": settings.targetFPS,
         "pictureFit": settings.pictureFit.rawValue, "lastHost": settings.lastHost, "lastPort": Int(settings.lastPort)]
    }

    private func recents(_ defaults: [String: Any]) throws -> [RecentConnection] {
        try JSONDecoder().decode([RecentConnection].self, from: try XCTUnwrap(defaults["recentConnections"] as? Data))
    }

    /// Nobody touched a setting: each one still does what it did.
    func testWhatNobodyChangedStaysAsItWas() throws {
        try forEach("default") { saved in
            XCTAssertTrue(FirstRun.hasOpenedBefore(saved.defaults), saved.version)
            var means = saved.means
            // Up to 60 from 0.3, now as fast as the PC and the screen go.
            if !saved.isBeta { means["targetFPS"] = FrameRate.automatic }
            XCTAssertEqual(meaning(of: AppSettings()) as NSDictionary, means as NSDictionary, saved.version)
            XCTAssertTrue(UpdateChecker(source: .disabled).automatic)
            XCTAssertEqual(DiagnosticsUpload(directory: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString),
                                             configuration: nil, automaticallyFlush: false).installationID,
                           saved.defaults["diagnosticsInstallationID"] as? String)
        }
    }

    /// Every choice means the same, and still does after this version saved
    /// all of them again.
    func testEveryChoiceMeansTheSame() throws {
        try forEach("changed") { saved in
            let settings = AppSettings()
            XCTAssertEqual(meaning(of: settings) as NSDictionary, saved.means as NSDictionary, saved.version)
            settings.playPCaudio = settings.playPCaudio
            settings.allowUSB = settings.allowUSB
            settings.showHUD = settings.showHUD
            settings.keepScreenAwake = settings.keepScreenAwake
            settings.autoResumeOnForeground = settings.autoResumeOnForeground
            settings.controlPC = settings.controlPC
            settings.drawingMode = settings.drawingMode
            settings.commandAsControl = settings.commandAsControl
            settings.autoReconnect = settings.autoReconnect
            settings.targetFPS = settings.targetFPS
            settings.pictureFit = settings.pictureFit
            settings.lastHost = settings.lastHost
            settings.lastPort = settings.lastPort
            let language = LanguageStore()
            XCTAssertEqual(language.current, .de)
            language.choice = language.choice

            let after = UserDefaults.standard.persistentDomain(forName: domain) ?? [:]
            // On screen when it ended: the app reads that once at launch.
            for (key, value) in saved.defaults where key != ForegroundMarker.key && key != DeviceSettings.untoldKey {
                XCTAssertEqual(after[key] as? NSObject, value as? NSObject, "\(saved.version): \(key)")
            }
            XCTAssertEqual(meaning(of: AppSettings()) as NSDictionary, saved.means as NSDictionary, saved.version)
        }
    }

    /// The device keeps its number, so a PC knows it again.
    func testTheAppIsNotNewHereAndTheDeviceKeepsItsNumber() throws {
        try forEach("changed") { saved in
            XCTAssertTrue(FirstRun.hasOpenedBefore(saved.defaults), saved.version)
            XCTAssertFalse(FirstRun.isFreshInstall(saved: FirstRun.saved, hasPairings: false), saved.version)
            XCTAssertTrue(FirstRun.hasReachedComputer(saved: FirstRun.saved, hasPairings: false), saved.version)
            XCTAssertEqual(String(DeviceIdentity.load()), saved.defaults["deviceId"] as? String, saved.version)
            let upload = DiagnosticsUpload(directory: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString),
                                           configuration: nil, automaticallyFlush: false)
            XCTAssertFalse(upload.enabled, saved.version)
            XCTAssertEqual(upload.installationID, saved.defaults["diagnosticsInstallationID"] as? String, saved.version)
        }
    }

    /// Nothing that was answered is asked again.
    func testNothingIsAskedAgain() throws {
        try forEach("changed") { saved in
            XCTAssertTrue(FeedbackAsk().done, saved.version)
            XCTAssertTrue(StarAsk().tapped, saved.version)
            let updates = UpdateChecker(source: .disabled, installed: InstalledApp(version: "0.4.1", build: 2000), distribution: .testFlight)
            XCTAssertFalse(updates.automatic, saved.version)
            XCTAssertEqual(updates.available?.version, "0.9.0", saved.version)
            XCTAssertEqual(updates.dismissed?.build, 9000, saved.version)
            let old = OldPCPrompt(now: { self.now }, log: { _ in })
            XCTAssertEqual(old.memory.pcs.values.filter { $0.current == true }.count, 1, saved.version)
            let shown = try XCTUnwrap(old.memory.pcs.first { $0.value.shownAt != nil }, saved.version)
            XCTAssertFalse(old.due(shown.key), saved.version)
        }
    }

    /// The PCs in the list, their keys, and how this iPad connects to each.
    func testEveryPCIsStillPairedAndInTheList() throws {
        try forEach("changed") { saved in
            let list = try recents(saved.defaults)
            let names = ["SAMPLE-DESK", "SAMPLE-LAPTOP", nil, "SAMPLE-SCANNED", "SAMPLE-OPEN"]
            XCTAssertEqual(list.suffix(5).map(\.name), names, saved.version)
            XCTAssertEqual(try JSONSerialization.jsonObject(with: JSONEncoder().encode(list)) as? NSArray,
                           try JSONSerialization.jsonObject(with: saved.defaults["recentConnections"] as! Data) as? NSArray, saved.version)

            let pairings = PairingStore(storage: KeychainPairingStorage())
            let desk = Data(1...16), laptop = Data(17...32), scanned = Data(33...48)
            if !KnownPCs.hasTakenOver { try pairings.nameScannedKeys(from: list) }
            let known = KnownPCs(pairings: try pairings.known(), recents: list, now: now)
            var older = [("SAMPLE-DESK", "192.168.1.20:9955", desk), ("SAMPLE-LAPTOP", "192.168.1.30:9876", laptop), ("SAMPLE-LAPTOP", "USB", laptop)]
            // A key from a scanned code had no name before 0.4.
            if !saved.isBeta { older.append(("SAMPLE-SCANNED", "192.168.1.40:9876", scanned)) }
            for (name, address, key) in older {
                XCTAssertEqual(try pairings.token(address: address), key, "\(saved.version): \(address)")
                XCTAssertEqual(pairings.pcName(address: address), name, saved.version)
                let pc = KnownPCs.PC(names: [name], key: key)
                XCTAssertEqual(known.kind(of: pc), .older, "\(saved.version): \(name)")
                XCTAssertEqual(known.opening(by: name, shown: nil, to: pc, isUSB: false), .goesOn, "\(saved.version): \(name)")
                XCTAssertEqual(known.opening(by: name, shown: key, to: KnownPCs.PC(), isUSB: true), .goesOn, "\(saved.version): \(name)")
            }
            XCTAssertEqual(known.kind(of: KnownPCs.PC(names: ["SAMPLE-OPEN"])), .allowed, "\(saved.version): it never asked for a code")
            XCTAssertEqual(try items().count, saved.keychain.count, saved.version)
        }
    }

    /// Where the video came through before.
    func testAnotherAddressAndASmallerSizeAreRemembered() throws {
        try forEach("changed") { saved in
            let desk = Data(1...16), from = NoVideoPaths.Address(host: "192.168.1.20", port: 9955)
            XCTAssertEqual(NoVideoPaths.better(than: from.host, port: from.port, pairing: desk), .init(host: "192.168.1.21", port: 9955), saved.version)
            let network = NoVideoSizes.network(MovedPC.Route(interface: "en0", direct: true, address: "192.168.1.9", netmask: "255.255.255.0"))
            XCTAssertEqual(NoVideoSizes.size(for: .init(address: from, pairing: desk, network: network), now: now), 1100, saved.version)
        }
    }

    /// 0.3.9 brought the graphics tablet.
    func testTheGraphicsTabletIsKept() throws {
        try forEach("changed") { saved in
            guard saved.version != "0.3.6" else { return }
            XCTAssertEqual(AppStorage(wrappedValue: 1.0, "tablet.scale").wrappedValue, 0.5, saved.version)
            XCTAssertEqual(AppStorage(wrappedValue: 0.5, "tablet.horizontal").wrappedValue, 0.25, saved.version)
            XCTAssertEqual(AppStorage(wrappedValue: 0.5, "tablet.vertical").wrappedValue, 0.75, saved.version)
            XCTAssertFalse(AppStorage(wrappedValue: true, "tablet.matchDisplay").wrappedValue, saved.version)
            XCTAssertEqual(AppStorage(wrappedValue: TabletTool.first, "tablet.tool").wrappedValue, .finger, saved.version)
            XCTAssertTrue(AppStorage(wrappedValue: false, "tablet.moveOnly").wrappedValue, saved.version)
        }
    }

    /// The first 0.4 Beta: a private pairing with its keys, and its own settings.
    func testWhatTheBetaAddedIsKept() throws {
        try forEach("changed") { saved in
            guard saved.isBeta else { return }
            let id = try XCTUnwrap(Id16([UInt8](repeating: 0x5A, count: 16))), pairings = PairingStore(storage: KeychainPairingStorage())
            let token = try XCTUnwrap(pairings.token(address: "192.168.1.60:9876"))
            XCTAssertEqual(PairingStore.privateHost(token), id)
            let ring = try XCTUnwrap(KeychainKeyStore().load(hostId: id))
            XCTAssertEqual(ring.slotId, Id16([UInt8](repeating: 0x5C, count: 16)))
            XCTAssertEqual(ring.lastTimestamp, 1_766_500_000_000_000)
            XCTAssertEqual(ring.keys.map(\.key.devId), [Id16([UInt8](repeating: 0x11, count: 16))])
            XCTAssertTrue(ring.keys.allSatisfy { $0.key.kDev.constantTimeEquals(SecretBytes(copying: [UInt8](repeating: 0x51, count: 32))) })
            let known = KnownPCs(pairings: try pairings.known(), recents: try recents(saved.defaults), now: now)
            XCTAssertEqual(known.kind(of: KnownPCs.PC(names: ["SAMPLE-PRIVATE"], key: token)), .isPrivate)
            XCTAssertEqual(KnownPCs.names(of: id), ["SAMPLE-PRIVATE", "Sample desk"])
            XCTAssertTrue(ProvenPCs.contains("192.168.1.60:9876", pairing: token))
            let computer = ComputerNames(defaults: .standard).computer("SAMPLE-PRIVATE")
            XCTAssertEqual(computer.name, "Sample desk")
            XCTAssertEqual(computer.kind, .windows)

            XCTAssertTrue(AppSettings().fingersAreTouch)
            XCTAssertEqual(DeviceName.current(), "Sample tablet")
            XCTAssertEqual(StarAsk().kept.days, 1)
            for key in ["returnToLastPC", "returnByCable", ConnectionManager.onlyDeckKey, ConnectionManager.settingsOnPCKey,
                        "cablePCAnswers", "deck.largeKeys", StreamControlsModel.deckKey, StreamControlsModel.foundKey] {
                XCTAssertTrue(UserDefaults.standard.bool(forKey: key), key)
            }
            for key in ["cameraForCalls", Haptics.key] { XCTAssertFalse(UserDefaults.standard.flag(forKey: key), key) }
            XCTAssertEqual(UserDefaults.standard.integer(forKey: DeckPanel.pageKey), 2)
            XCTAssertEqual(UserDefaults.standard.double(forKey: "controls.handle"), 0.25)
            XCTAssertEqual(UserDefaults.standard.string(forKey: WhatsNew.seenKey), "0.4.0")
        }
    }
}

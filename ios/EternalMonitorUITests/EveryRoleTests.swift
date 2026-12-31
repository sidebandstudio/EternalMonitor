import XCTest

/// The real app and the real PC program in every combination of what this
/// device is and what the PC is, by `proto/testdata/every_role.json`.
/// `scripts/e2e_every_role.sh` starts the program, with a made-up display
/// driver and with the clicks of its window coming from a file, and says where
/// both files are. Each line that begins with ROLE is one meeting.
final class EveryRoleTests: UITestCase {
    private struct Table: Decodable {
        struct Device: Decodable { let name: String, settings: [[String: Bool]] }
        struct Help: Decodable { let turn_on: String, label: String, becomes: String }
        struct Row: Decodable {
            let computer: String, device: String, connected: Bool, picture: Bool, buttons: Bool, extra_monitor: Bool
            let says: String?, helps: Help?
        }
        let computers: [String: String], devices: [Device], rows: [Row]
    }

    /// What the PC program says of itself, see host/src/gui/test_window.rs.
    private struct PC: Decodable, Equatable {
        let clicked: Int, mode: String, running: Bool, who: String, session: UInt32?, buttons: Bool, pictures: Int
        let extra_monitor: Bool, monitor_switches: Int, link: String?, drawing: Bool?, transport: String?

        var inShort: String {
            "mode=\(mode) running=\(running) who=\(who) transport=\(transport ?? "none") session=\(session ?? 0) buttons=\(buttons) pictures=\(pictures) extra_monitor=\(extra_monitor) switches=\(monitor_switches)"
        }
    }

    private struct Trouble: Error { let words: String }

    private let app = XCUIApplication()
    private var table: Table!
    private var folder: URL!
    private var way = ""
    private var address = ""
    private var usbPort = "0"

    override func setUpWithError() throws {
        let environment = ProcessInfo.processInfo.environment
        guard let folder = environment["EM_ROLE_DIR"], let table = environment["EM_ROLE_TABLE"],
              let way = environment["EM_ROLE_WAY"], let address = environment["EM_ROLE_HOST"] else {
            throw XCTSkip("scripts/e2e_every_role.sh runs it")
        }
        (self.folder, self.way, self.address) = (URL(fileURLWithPath: folder), way, address)
        if way == "cable" { usbPort = try XCTUnwrap(environment["EM_ROLE_USB_PORT"]) }
        self.table = try JSONDecoder().decode(Table.self, from: Data(contentsOf: URL(fileURLWithPath: table)))
        continueAfterFailure = true
    }

    // MARK: - Connecting afresh

    func testConnectingInEveryCombination() throws {
        try pairOnce()
        var wrong: [String] = []
        for computer in ["mirror", "second", "tablet"] {
            // Before anything with a picture had the second screen turned on.
            for name in ["deck", "screen", "look", "drawing"] {
                let row = try row(name, computer), before = Date()
                let settings = try XCTUnwrap(table.devices.first { $0.name == name }?.settings.first)
                do {
                    stopIfRunning(app)
                    let last = try pc().session
                    if try pc().mode != computer { try click("tray", computer) }
                    launch(settings)
                    try check(row, notSession: last)
                    if row.connected, name != "deck" { try findTheButtons() }
                    say("fresh", row, before, nil)
                } catch let trouble as Trouble {
                    wrong.append("\(name) with \(computer): \(trouble.words)")
                    say("fresh", row, before, trouble.words)
                }
            }
        }
        XCTAssertEqual(table.rows.count, 12, "A new combination: connect in it here too")
        XCTAssertEqual(wrong, [], "\(way)")
    }

    // MARK: - Changing while connected

    private enum Side: String { case device, computer, both }

    /// One walk through all of them, back to where it began. Each combination
    /// is entered once by what the user does on the device and once by what
    /// they do on the PC.
    func testChangingIntoEveryCombination() throws {
        try pairOnce()
        stopIfRunning(app)
        if try pc().mode != "mirror" { try click("tray", "mirror") }
        launch([:])
        try comeToTheStart()

        let tray = { mode in { try self.click("tray", mode) } }, home = { mode in { try self.click("home", mode) } }
        let page = { name in { try self.click("device", name) } }
        let steps: [(Side, String, String, () throws -> Void)] = [
            (.device, "look", "mirror", { try self.flip("display.touch", on: false) }),
            (.computer, "look", "second", tray("second")),
            (.device, "screen", "second", { try self.flip("display.touch", on: true) }),
            (.device, "look", "second", { try self.flip("display.touch", on: false) }),
            (.device, "deck", "second", onlyButtons),
            (.computer, "deck", "tablet", tray("tablet")),
            // Touch is still off.
            (.device, "look", "tablet", showTheScreen),
            // What the sentence asks for has to help.
            (.device, "screen", "tablet", doWhatItSays),
            (.device, "drawing", "tablet", page("drawing on")),
            (.device, "deck", "tablet", onlyButtons),
            (.computer, "deck", "mirror", tray("mirror")),
            (.device, "drawing", "mirror", showTheScreen),
            (.computer, "drawing", "second", tray("second")),
            (.computer, "drawing", "tablet", tray("tablet")),
            (.computer, "drawing", "mirror", tray("mirror")),
            (.device, "screen", "mirror", { try self.flip("display.drawingMode", on: false) }),
            (.computer, "screen", "second", tray("second")),
            (.device, "drawing", "second", page("drawing on")),
            (.device, "screen", "second", { try self.flip("display.drawingMode", on: false) }),
            (.computer, "screen", "tablet", tray("tablet")),
            (.computer, "screen", "mirror", tray("mirror")),
            (.device, "look", "mirror", { try self.flip("display.touch", on: false) }),
            (.device, "deck", "mirror", onlyButtons),
            (.computer, "deck", "second", tray("second")),
            (.device, "look", "second", showTheScreen),
            (.computer, "look", "tablet", tray("tablet")),
            (.computer, "look", "mirror", returnToMirror),
            (.device, "screen", "mirror", { try self.flip("display.touch", on: true) }),
            // The cards of the PC's home page: Deck, and a mode that brings
            // the screen back at the same time.
            (.computer, "deck", "mirror", home("deck")),
            (.both, "screen", "second", home("second")),
            (.computer, "deck", "second", home("deck")),
            (.both, "screen", "tablet", home("tablet")),
            (.computer, "deck", "tablet", home("deck")),
            (.both, "screen", "mirror", home("mirror")),
        ]
        for one in table.rows {
            for side in [Side.device, .computer] {
                XCTAssertTrue(steps.contains { $0.0 == side && $0.1 == one.device && $0.2 == one.computer },
                              "Nothing here changes to \(one.device) with \(one.computer) from the \(side)")
            }
        }
        for (side, device, computer, change) in steps {
            let row = try row(device, computer), before = Date()
            do {
                let previous = try pc()
                try change()
                try check(row)
                // Drawing mode renegotiates the session. Removing the output
                // even for that handshake moves the user's windows off it.
                if previous.extra_monitor && row.extra_monitor {
                    let after = try pc()
                    if after.monitor_switches != previous.monitor_switches {
                        throw Trouble(words: "the second screen disappeared during the change")
                    }
                }
                say("by the \(side)", row, before, nil)
            } catch let trouble as Trouble {
                say("by the \(side)", row, before, trouble.words)
                return XCTFail("\(way): changed to \(device) with \(computer) by the \(side): \(trouble.words)")
            }
        }
    }

    /// While the picture is showing neither side has the buttons open.
    /// The choice and the updated menu must still arrive from the computer.
    func testEditingThePencilMenuWhileStreaming() throws {
        let model = try XCTUnwrap(ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"])
        try XCTSkipIf(PencilGesture.fitting(model: model).isEmpty, "This device has no Pencil gestures.")
        continueAfterFailure = false
        try pairOnce()
        stopIfRunning(app)
        if try pc().mode != "mirror" { try click("tray", "mirror") }
        launch([:])
        try comeToTheStart()
        app.openControls()
        app.tapControl("display.settings", until: app.buttons["settings.done"])
        for id in ["settings.pencil", "settings.quickMenu"] {
            let button = app.buttons[id]
            XCTAssertTrue(app.swipeUp(toReveal: button))
            button.tap()
        }
        let first = app.buttons["quickMenu.edit.0"]
        func expect(_ title: String, line: UInt = #line) {
            let set = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@", title), object: first)
            guard XCTWaiter().wait(for: [set], timeout: 10) == .completed else {
                let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
                shot.name = "menu-expected-\(title)"
                add(shot)
                let actual = first.exists ? first.label : "no first action"
                return XCTFail("Expected \(title), saw \(actual)", line: line)
            }
        }
        expect("Brush")
        first.tap()
        XCTAssertTrue(app.buttons["quickMenu.own"].waitForExistence(timeout: 8))
        let click = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'deck.offer.' AND label == 'Right-click'")).firstMatch
        XCTAssertTrue(app.swipeUp(toReveal: click))
        click.tap()
        expect("Right-click")
        app.buttons["quickMenu.reset"].tap()
        expect("Brush")
        XCTAssertEqual(try pc().who, "watching")
    }

    // MARK: - What must be true

    private func check(_ row: Table.Row, notSession last: UInt32? = nil) throws {
        let detail = app.staticTexts["connect.detail"], back = app.buttons["deck.screen"]
        let screen = app.controlsHandle, panel = app.controlPanel
        let wanted = !row.connected ? "nobody" : row.device == "deck" ? "buttons" : "watching"
        func wrong(_ pc: PC) -> String? {
            if pc.mode != row.computer { return "the PC is \(pc.mode)" }
            if pc.who != wanted { return "the PC has \(pc.who), not \(wanted)" }
            if row.connected, pc.transport != way { return "expected \(way), got \(pc.transport ?? "no link")" }
            if row.connected, pc.session == last { return "still the session from before" }
            if pc.buttons != row.buttons { return "the PC \(pc.buttons ? "has" : "hasn't") buttons for it" }
            if pc.extra_monitor != row.extra_monitor { return "the extra monitor is \(pc.extra_monitor ? "on" : "off")" }
            if !row.connected { return detail.exists ? detail.label == row.says ? nil : "it says: \(detail.label)" : "it says nothing" }
            if row.device == "deck" { return back.exists ? nil : "the device doesn't show the buttons alone" }
            if row.device == "drawing", pc.drawing != true {
                return pc.drawing == nil ? "no Drawing mode reported (use an iPad or iPhone Duo)" : "Drawing mode is off"
            }
            if row.device != "drawing", pc.drawing == true { return "Drawing mode is still on" }
            return screen.exists || panel.exists ? nil : "the device doesn't show the screen"
        }
        // The second screen goes 10 s after the last device with a picture,
        // and not within 10 s of its last change.
        let deadline = Date().addingTimeInterval(50)
        var now = try pc(), why = wrong(now)
        let before = now.pictures
        // The last pictures of the mode before may still be counted.
        var changed = Date(), pictures = now.pictures
        while why != nil || (row.picture ? now.pictures == before : Date().timeIntervalSince(changed) < 2) {
            guard Date() < deadline else {
                throw Trouble(words: "\(why ?? (row.picture ? "no picture" : "still pictures")); \(now.inShort)\(detail.exists ? "; the device says: \(detail.label)" : "")")
            }
            Thread.sleep(forTimeInterval: 0.25)
            now = try pc()
            why = wrong(now)
            if now.pictures != pictures { (changed, pictures) = (Date(), now.pictures) }
        }
        let first = now
        let end = Date().addingTimeInterval(5)
        var half: PC?
        repeat {
            Thread.sleep(forTimeInterval: 0.5)
            now = try pc()
            if let why = wrong(now) { throw Trouble(words: "it didn't last: \(why); \(now.inShort)") }
            if now.session != first.session { throw Trouble(words: "it connected again by itself; \(now.inShort)") }
            if half == nil, end.timeIntervalSinceNow < 2.5 { half = now }
        } while Date() < end
        // To the end, not only at first.
        let since = row.picture ? half ?? first : first
        if row.picture != (now.pictures > since.pictures) {
            throw Trouble(words: "\(now.pictures - since.pictures) pictures in the last seconds; \(now.inShort)")
        }
        if now.monitor_switches != first.monitor_switches { throw Trouble(words: "the extra monitor went off and on; \(now.inShort)") }
    }

    private func findTheButtons() throws {
        guard app.triedControl("display.tab.deck", until: app.buttons["deck.only"]) else {
            throw Trouble(words: "no buttons in the panel over the picture")
        }
    }

    private func row(_ device: String, _ computer: String) throws -> Table.Row {
        try XCTUnwrap(table.rows.first { $0.device == device && $0.computer == computer }, "\(device) with \(computer)")
    }

    private func say(_ how: String, _ row: Table.Row, _ since: Date, _ trouble: String?) {
        let seconds = Int(Date().timeIntervalSince(since).rounded())
        print("ROLE \(trouble == nil ? "ok  " : "FAIL") \(way) \(row.device) with \(row.computer), \(how), \(seconds) s\(trouble.map { ": \($0)" } ?? "")")
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = "\(way)-\(row.device)-\(row.computer)-\(how.replacingOccurrences(of: " ", with: "-"))\(trouble == nil ? "" : "-FAIL")"
        shot.lifetime = .keepAlways
        add(shot)
    }

    // MARK: - On the device

    private func launch(_ settings: [String: Bool], link: String? = nil) {
        // A pairing link is the one Wi-Fi launch of a cable test on a
        // desktop that cannot confirm the screen is unlocked.
        let cable = way == "cable" && link == nil
        app.launchArguments = ["-didSeeOnboarding", "YES", "-allowUSB", cable ? "YES" : "NO", "-privateConnection", "YES",
                               "-autoReconnect", "YES", "-playPCaudio", "NO", "-pictureFit", "fit", "-controlsFound", "YES",
                               "-tourWaits", "NO"] + settings.flatMap { ["-\($0.key)", $0.value ? "YES" : "NO"] }
        app.launchEnvironment["EM_E2E_LOG"] = "1"
        app.launchEnvironment["EM_AUTOCONNECT"] = cable ? "" : link ?? address
        app.launchEnvironment["EM_USB_PORT"] = cable ? usbPort : "0"
        launchCleanly(app)
    }

    /// With the code the PC's window would show. Over the cable the device
    /// asks the person instead.
    private func pairOnce() throws {
        let pairing = ProcessInfo.processInfo.environment["EM_ROLE_PAIR_OVER_WIFI"] == "1" ? "wifi" : way
        let paired = folder.appendingPathComponent("paired-\(pairing)")
        guard !FileManager.default.fileExists(atPath: paired.path) else { return }
        if pairing == "cable" {
            launch([:])
            try tap("connect.pair")
        } else {
            let deadline = Date().addingTimeInterval(30)
            while try pc().link == nil, Date() < deadline { Thread.sleep(forTimeInterval: 0.2) }
            let link = try XCTUnwrap(pc().link, "The PC shows no code")
            // The simulator reaches its own Mac there.
            launch([:], link: link.replacingOccurrences(of: #"//[^/?]+"#, with: "//\(address)", options: .regularExpression))
        }
        let end = Date().addingTimeInterval(60)
        repeat {
            let state = try pc()
            if state.who == "watching", state.transport == pairing {
                try Data().write(to: paired)
                return
            }
            Thread.sleep(forTimeInterval: 0.2)
        } while Date() < end
        throw Trouble(words: "it didn't pair over \(pairing); \(try pc().inShort)")
    }

    /// A screen with touch on, whatever an earlier try left behind.
    private func comeToTheStart() throws {
        // Immediately after the cable pairing relaunch, XCTest can run the
        // whole predicate wait without querying either element. Read the
        // controls directly, as we do for every subsequent transition.
        let deadline = ProcessInfo.processInfo.systemUptime + 40
        let screen = app.buttons["role.screen"]
        let controls = app.controlsHandle, back = app.buttons["deck.screen"]
        while !screen.exists && !controls.exists && !back.exists {
            guard ProcessInfo.processInfo.systemUptime < deadline else {
                throw Trouble(words: "it didn't connect; \(try pc().inShort)")
            }
            Thread.sleep(forTimeInterval: 0.25)
        }
        // On a new iPhone the one-time choice covers the picture, but
        // XCTest can already find the controls behind it.
        if screen.exists {
            screen.tap()
            guard screen.waitForNonExistence(timeout: 5) else {
                throw Trouble(words: "choosing Screen did not dismiss the first connection question")
            }
        }
        if back.exists { try showTheScreen() }
        try click("device", "drawing off")
        try click("device", "touch on")
        try check(row("screen", "mirror"))
    }

    private func flip(_ id: String, on: Bool) throws {
        app.openControls()
        let tab = app.buttons["display.tab.screen"]
        if tab.exists { tab.tap() }
        let row = app.switches[id]
        guard row.waitForExistence(timeout: 10), app.swipeUp(toReveal: row) else { throw Trouble(words: "there is no \(id) to turn \(on ? "on" : "off")") }
        guard row.value as? String == (on ? "0" : "1") else { throw Trouble(words: "\(id) is \(row.value ?? "gone") already") }
        row.tap()
        // It goes with the panel when the session starts anew.
        let done = NSPredicate { _, _ in !row.exists || row.value as? String == (on ? "1" : "0") }
        guard XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: done, object: nil)], timeout: 10) == .completed else {
            throw Trouble(words: "\(id) stayed as it was")
        }
        if app.controlPanel.exists { app.closeControls() }
    }

    private func onlyButtons() throws {
        try findTheButtons()
        let button = app.buttons["deck.only"]
        guard app.swipeUp(toReveal: button), app.touch(button) else { throw Trouble(words: "no way to the buttons alone") }
    }

    private func showTheScreen() throws { try tap("deck.screen") }

    private func tap(_ id: String) throws {
        let button = app.buttons[id]
        let ready = NSPredicate { _, _ in button.exists && button.isEnabled && button.isHittable }
        guard XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: ready, object: nil)], timeout: 20) == .completed else {
            throw Trouble(words: "there is no \(id) to tap")
        }
        button.tap()
    }

    /// The primary choice grants touch access and reconnects directly.
    /// A later step switches the PC to Mirror and retries with touch off.
    private func doWhatItSays() throws {
        let refused = try row("look", "tablet"), help = try XCTUnwrap(refused.helps)
        let enable = app.buttons[help.turn_on]
        guard enable.exists, enable.label == help.label else {
            throw Trouble(words: "No button to grant touch access: \(help.label)")
        }
        XCTAssertTrue(app.buttons["connect.retry"].exists)
        XCTAssertEqual(help.becomes, "screen")
        try tap(help.turn_on)
    }

    /// With touch off, the cable tries again 30 seconds after the refusal.
    /// Let it do so. A tap that XCTest delays until the app is idle could
    /// otherwise land on the resumed picture. Wi-Fi needs an explicit retry.
    private func returnToMirror() throws {
        let retry = app.buttons["connect.retry"]
        XCTAssertTrue(retry.exists && retry.isEnabled)
        try click("tray", "mirror")
        if way != "cable" { try tap("connect.retry") }
        // The next flip checks that touch is still off.
    }

    // MARK: - On the PC

    private func pc() throws -> PC {
        let file = folder.appendingPathComponent("now.json")
        let deadline = Date().addingTimeInterval(20)
        while true {
            // A program that stopped says nothing new.
            let written = (try? FileManager.default.attributesOfItem(atPath: file.path))?[.modificationDate] as? Date
            if let written, Date().timeIntervalSince(written) < 10 { return try JSONDecoder().decode(PC.self, from: Data(contentsOf: file)) }
            guard Date() < deadline else { throw Trouble(words: "the PC program says nothing any more") }
            Thread.sleep(forTimeInterval: 0.2)
        }
    }

    private func click(_ at: String, _ choose: String) throws {
        let number = try pc().clicked + 1
        let click = try JSONSerialization.data(withJSONObject: ["number": number, "at": at, "choose": choose])
        try click.write(to: folder.appendingPathComponent("click.json"), options: .atomic)
        let deadline = Date().addingTimeInterval(10)
        while try pc().clicked < number {
            guard Date() < deadline else { throw Trouble(words: "the PC program didn't take the click") }
            Thread.sleep(forTimeInterval: 0.1)
        }
    }
}

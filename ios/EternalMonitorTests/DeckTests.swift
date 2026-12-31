import Combine
import XCTest
@testable import EternalMonitor

final class TalkTests: XCTestCase {
    /// Lets both sides talk until neither has anything to say.
    private func converse(_ a: inout TalkEnd, _ b: inout TalkEnd, lost: (Int) -> Bool) -> (a: [Data], b: [Data]) {
        var heard: (a: [Data], b: [Data]) = ([], [])
        var now = 0.0, sent = 0
        while let due = [a.due, b.due].compactMap({ $0 }).min(), now < 60 {
            now = max(now, due)
            while let talk = a.next(at: now) {
                sent += 1
                if !lost(sent) { heard.b += b.hear(talk, at: now) }
            }
            while let talk = b.next(at: now) {
                sent += 1
                if !lost(sent) { heard.a += a.hear(talk, at: now) }
            }
        }
        XCTAssertLessThan(now, 60, "it never ends")
        return heard
    }

    func testMessagesArriveWholeOnceAndInOrderWhateverGetsLost() {
        let said = [3, 0, 40_000, Talk.pieceMax].map { Data((0..<$0).map { UInt8($0 * 31 % 251) }) }
        for percent in [0, 5, 30, 60] {
            var a = TalkEnd(), b = TalkEnd()
            said.forEach { a.say($0, at: 0) }
            b.say(Data("both ways".utf8), at: 0)
            // Scattered, but the same in every run.
            let heard = converse(&a, &b) { Int(UInt32(truncatingIfNeeded: $0) &* 2_654_435_761 >> 16) % 100 < percent }
            XCTAssertEqual(heard.b, said, "\(percent)% lost")
            XCTAssertEqual(heard.a, [Data("both ways".utf8)])
            XCTAssertTrue(a.isQuiet && b.isQuiet)
        }
    }

    func testAMessagePastTheLimitEndsTheListening() {
        var end = TalkEnd()
        for number in 0..<400 as Range<UInt32> {
            let piece = Talk.Piece(number: number, last: number == 399, data: Data(count: Talk.pieceMax))
            XCTAssertEqual(end.hear(Talk(got: 0, piece: piece), at: 0), [])
        }
    }
}

@MainActor
final class DeckTests: XCTestCase {
    private var said: [String] = []

    private func model() -> DeckModel {
        let model = DeckModel(clock: { 99 })
        model.look(true)
        model.start(with: "PC", language: .de) { [unowned self] in self.said.append(String(decoding: $0, as: UTF8.self)) }
        model.hear(Data(#"""
        {"pages":{"v":1,"computer":"STUDIO-PC","undo":false,"pages":[{"id":1,"buttons":[
          {"id":2,"form":"level","name":"Volume","symbol":"volume"},
          {"id":3,"form":"button","name":"Firefox","does":"Opens Firefox","symbol":"program","picture":"ab12"},
          {"id":4,"form":"hologram","name":"Later","symbol":"unheard of"}]}]}}
        """#.utf8))
        return model
    }

    /// As `NAMED` and `Mod` in `host/src/deck/keys.rs` have them: without
    /// Command on a PC, and without Print Screen on a Mac.
    func testTheKeysAreTheComputers() {
        XCTAssertEqual(OwnKeys.holds(mac: false).map(\.id), ["ctrl", "alt", "shift"])
        XCTAssertEqual(OwnKeys.holds(mac: true).map(\.id), ["ctrl", "alt", "shift", "cmd"])
        let (pc, mac) = (OwnKeys.names(mac: false).map(\.id), OwnKeys.names(mac: true).map(\.id))
        XCTAssertEqual(pc.filter { !mac.contains($0) }, ["print"])
        XCTAssertTrue(mac.allSatisfy(pc.contains))
        let model = model()
        XCTAssertFalse(model.isMac)
        model.start(with: "Studio Mac", isMac: true, language: .en) { _ in }
        XCTAssertTrue(model.isMac)
    }

    /// The same lines as in `host/src/deck/messages.rs`.
    func testThePCIsUnderstoodAndUnderstands() {
        let model = model()
        XCTAssertEqual(said, [#"{"hello":{"full":false,"lang":"de","v":1}}"#, #"{"want":{"pictures":["ab12"]}}"#])
        XCTAssertEqual(model.deck.pages?[0].buttons.map(\.form), [.level, .button, .button])
        XCTAssertEqual(model.deck.computer, "STUDIO-PC")
        XCTAssertEqual(model.deck.pages?[0].buttons[1].does, "Opens Firefox")
        model.hear(Data(#"{"offers":{"n":1,"groups":[{"id":"obs","name":"OBS","searching":false,"note":"Closed.","offers":[]}]}}"#.utf8))
        XCTAssertEqual(model.deck.groups, [.init(id: "obs", name: "OBS", searching: false, note: "Closed.", offers: [])])
        model.hear(Data(#"{"state":{"of":{"2":{"look":"muted","says":"Muted","level":40}}}}"#.utf8))
        XCTAssertEqual(model.deck.now[2], Deck.Now(look: .muted, says: "Muted", level: 40))
        XCTAssertNil(DeckHeard(Data(#"{"dance":{"n":1}}"#.utf8)))
        XCTAssertNil(DeckHeard(Data([1, 200, 3])))
        XCTAssertEqual(DeckHeard(Data([1, 2, 97, 98, 9, 9])), .picture(id: "ab", data: Data([9, 9])))

        said = []
        model.press(2, .more)
        model.change(.add(.offer("ab12"), page: 1, at: 3))
        model.change(.name(4, nil))
        model.change(.addPage)
        model.change(.undo)
        XCTAssertEqual(said, [
            #"{"press":{"at":99,"button":2,"n":1,"part":"more"}}"#,
            #"{"change":{"do":{"add":{"at":3,"offer":"ab12","page":1}},"n":2}}"#,
            #"{"change":{"do":{"name":{"button":4,"name":null}},"n":3}}"#,
            #"{"change":{"do":"add_page","n":4}}"#,
            #"{"change":{"do":"undo","n":5}}"#,
        ])
    }

    /// The same lines as in `the_pencils_menu_is_understood` of
    /// `host/src/deck/messages.rs`.
    func testThePencilsMenuIsUnderstoodAndUnderstands() {
        let model = DeckModel(clock: { 99 })
        model.start(with: "PC", hasPencil: true, language: .de) { [unowned self] in said.append(String(decoding: $0, as: UTF8.self)) }
        model.hear(Data(#"""
        {"pages":{"v":1,"computer":"PC","undo":false,"pages":[],"pencil":{"places":[
          {"id":7,"form":"button","name":"Pinsel","does":"","symbol":"brush"}]}}}
        """#.utf8))
        XCTAssertEqual(model.deck.pencil, [.init(id: 7, name: "Pinsel", symbol: "brush")])
        model.draw(.place(3), tip: DeckTip(x: 7, y: 65535, map: 2))
        model.draw(.action("undo"), tip: DeckTip(x: 7, y: 9))
        model.change(.pencil(.set(12, .keys(mods: [], key: "B"))))
        model.change(.pencil(.add(.offer("ab12"), at: 6)))
        model.change(.pencil(.move(12, at: 0)))
        model.change(.pencil(.remove(12)))
        model.change(.pencil(.reset))
        XCTAssertEqual(said, [
            #"{"hello":{"full":false,"lang":"de","pencil":true,"v":1}}"#,
            #"{"look":{"on":false}}"#,
            #"{"press":{"at":99,"button":3,"n":1,"part":"middle","tip":{"map":2,"x":7,"y":65535}}}"#,
            #"{"draw":{"at":99,"n":2,"tip":{"map":0,"x":7,"y":9},"what":"undo"}}"#,
            #"{"change":{"do":{"pencil":{"set":{"keys":{"key":"B","mods":[]},"place":12}}},"n":3}}"#,
            #"{"change":{"do":{"pencil":{"add":{"at":6,"offer":"ab12"}}},"n":4}}"#,
            #"{"change":{"do":{"pencil":{"move":{"at":0,"place":12}}},"n":5}}"#,
            #"{"change":{"do":{"pencil":{"remove":{"place":12}}},"n":6}}"#,
            #"{"change":{"do":{"pencil":"reset"},"n":7}}"#,
        ])
        XCTAssertFalse(model.offersUndo)
    }

    /// A computer of an earlier version says nothing about it.
    /// Its own list, and a move that shows at once and comes back when the
    /// computer won't.
    func testThePencilEditorKeepsTheMenuCurrentWhenThePanelCloses() {
        let deck = model()
        said = []
        deck.look(true, for: .settings)
        deck.look(false, for: .deck)
        deck.look(true, for: .menu)
        deck.look(false, for: .menu)
        XCTAssertTrue(said.isEmpty)
        deck.look(false, for: .settings)
        deck.look(true, for: .settings)
        deck.look(false, for: .settings)
        XCTAssertEqual(said, [false, true, false].map { String(decoding: DeckSaid.look($0).data, as: UTF8.self) })
    }

    func testAQuickMenuActionCanMoveAllTheWayToEitherEnd() {
        let places = (1...6).map { Deck.Button(id: UInt32($0), name: "\($0)", symbol: "brush") }
        var shown = places
        XCTAssertTrue(shown.movePlace(1, to: 5))
        XCTAssertEqual(shown.map(\.id), [2, 3, 4, 5, 6, 1])
        XCTAssertTrue(shown.movePlace(1, to: 0))
        XCTAssertEqual(shown, places)
        XCTAssertTrue(shown.movePlace(3, to: 7))
        XCTAssertEqual(shown.map(\.id), [1, 2, 4, 5, 6, 3])
        XCTAssertFalse(shown.movePlace(99, to: 0))
        XCTAssertEqual(shown.map(\.id), [1, 2, 4, 5, 6, 3])
    }

    func testThePencilsMenuIsChangedHere() {
        let model = model()
        model.hear(Data(#"{"pages":{"computer":"PC","pages":[],"undo":false,"pencil":{"places":[{"id":7,"name":"A"},{"id":8,"name":"B"},{"id":9,"name":"C"}]}}}"#.utf8))
        said = []
        model.find()
        model.find(forPencil: true)
        XCTAssertEqual(said, [#"{"find":{"n":1}}"#, #"{"find":{"n":2,"pencil":true}}"#])
        model.hear(Data(#"{"offers":{"n":1,"groups":[{"id":"web","name":"Web","offers":[]}]}}"#.utf8))
        XCTAssertEqual(model.deck.groups, [], "That was for a page")
        model.hear(Data(#"{"offers":{"n":2,"groups":[{"id":"drawing","name":"Drawing tools","offers":[]}]}}"#.utf8))
        XCTAssertEqual(model.deck.groups.map(\.id), ["drawing"])
        model.change(.pencil(.move(7, at: 2)))
        XCTAssertEqual(model.deck.pencil?.map(\.id), [8, 9, 7])
        model.change(.pencil(.remove(9)))
        XCTAssertEqual(model.deck.pencil?.map(\.id), [8, 7])
        XCTAssertFalse(model.offersUndo, "Undo is for the pages")
        model.hear(Data(#"{"done":{"n":4,"ok":false,"says":"The menu keeps at least four."}}"#.utf8))
        XCTAssertEqual(model.deck.pencil?.map(\.id), [7, 8, 9])
        XCTAssertEqual(model.changeFailure, "The menu keeps at least four.")
    }

    func testAnOlderComputerHasNoPencilsMenu() { XCTAssertNil(model().deck.pencil) }

    func testWhatThePencilAskedForFailsInTheComputersWordsOrOurs() async {
        let model = DeckModel(clock: { 99 })
        var failures: [String] = []
        model.onPencilFailure = { failures.append($0) }
        model.draw(.place(3), tip: nil)
        XCTAssertEqual(failures, [L("Not sent")])
        model.start(with: "PC", hasPencil: true, language: .en) { _ in }
        model.draw(.place(3), tip: nil)
        model.hear(Data(#"{"done":{"n":1,"ok":true}}"#.utf8))
        model.draw(.place(3), tip: nil)
        model.hear(Data(#"{"done":{"n":2,"ok":false,"says":"Locked."}}"#.utf8))
        model.draw(.place(3), tip: nil)
        model.stop()
        XCTAssertEqual(failures, [L("Not sent"), "Locked.", L("No answer")])
        // Nothing of it is asked for again with the next connection.
        model.start(with: "PC", hasPencil: true, language: .en) { XCTAssertFalse(String(decoding: $0, as: UTF8.self).contains("press")) }
        model.draw(.action("undo"), tip: nil)
        try? await Task.sleep(for: .seconds(DeckModel.secondsToAnswer + 0.5))
        XCTAssertEqual(failures.count, 4)
    }

    /// The computer can make the buttons all this device shows, and bring the
    /// screen back.
    func testTheComputerFillsTheScreenWithButtons() {
        let model = model()
        var shown: [Bool] = []
        model.onShow = { shown.append($0) }
        model.hear(Data(#"{"show":{"full":true}}"#.utf8))
        model.hear(Data(#"{"show":{"full":false}}"#.utf8))
        model.hear(Data(#"{"show":{"sideways":true}}"#.utf8))
        XCTAssertEqual(shown, [true, false])
        said = []
        model.start(with: "PC", isFull: true, language: .de) { [unowned self] in self.said.append(String(decoding: $0, as: UTF8.self)) }
        model.changeLanguage(.en)
        XCTAssertEqual(said, [#"{"hello":{"full":true,"lang":"de","v":1}}"#, #"{"hello":{"full":true,"lang":"en","v":1}}"#])
    }

    /// Once it is on its way nobody here knows whether it happened.
    func testAPressIsSentOnceAndNeverCalledUnsentWhenItWasSent() async throws {
        let model = model()
        said = []
        model.press(3)
        model.stop()
        XCTAssertEqual(model.presses[3], .failed(L("No answer")))
        XCTAssertFalse(model.takesPresses)
        model.press(3)
        XCTAssertEqual(model.presses[3], .failed(L("Not sent")), "this one never left")
        // The computer is back: nothing is pressed again.
        model.start(with: "PC", language: .de) { [unowned self] in self.said.append(String(decoding: $0, as: UTF8.self)) }
        XCTAssertEqual(said.filter { $0.contains("press") }.count, 1)
        XCTAssertNotNil(model.deck.pages, "the buttons stayed")
    }

    func testAnAnswerEndsTheWaitAndARefusalIsShown() async throws {
        let model = model()
        model.press(3)
        try await Task.sleep(for: .seconds(DeckModel.secondsToWait + 0.2))
        XCTAssertEqual(model.presses[3], .waiting)
        model.hear(Data(#"{"done":{"n":1,"ok":true}}"#.utf8))
        XCTAssertNil(model.presses[3])
        model.press(3)
        model.hear(Data(#"{"done":{"n":2,"ok":false,"says":"The folder isn't there."}}"#.utf8))
        XCTAssertEqual(model.presses[3], .failed("The folder isn't there."))
    }

    /// A slow program answers after the button gave up.
    func testALateAnswerStillCounts() async throws {
        let model = model()
        model.change(.addPage)
        model.press(3)
        try await Task.sleep(for: .seconds(DeckModel.secondsToAnswer + 0.3))
        XCTAssertEqual(model.presses[3], .failed(L("No answer")))
        model.hear(Data(#"{"done":{"n":2,"ok":true}}"#.utf8))
        XCTAssertNil(model.presses[3])
        // It is the answer to the press, not to the change before it.
        model.press(3)
        try await Task.sleep(for: .seconds(DeckModel.secondsToAnswer + 0.3))
        model.hear(Data(#"{"done":{"n":3,"ok":false,"says":"OBS is closed"}}"#.utf8))
        XCTAssertEqual(model.presses[3], .failed("OBS is closed"))
        XCTAssertNil(model.changeFailure)
    }

    func testUndoIsOfferedForAWhile() async {
        let model = model()
        model.secondsToUndo = 0.3
        model.change(.remove(3))
        XCTAssertTrue(model.offersUndo)
        let gone = expectation(description: "Undo went by itself")
        let watch = model.$offersUndo.filter { !$0 }.sink { _ in gone.fulfill() }
        await fulfillment(of: [gone], timeout: 10)
        watch.cancel()
        // What was added is taken away like any other button.
        model.change(.move(4, page: 1, at: 0))
        XCTAssertTrue(model.offersUndo)
        model.change(.add(.offer("a"), page: 1, at: 9))
        XCTAssertFalse(model.offersUndo)
    }

    /// The PC does nothing when the button no longer says what was seen.
    func testAPressSaysWhatTheButtonSaid() {
        let model = model()
        model.hear(Data(#"{"state":{"of":{"3":{"look":"ask","says":"Tap again to end","tap":"end"}}}}"#.utf8))
        XCTAssertEqual(model.deck.now[3]?.look, .ask)
        said = []
        model.press(3)
        XCTAssertEqual(said, [#"{"press":{"at":99,"button":3,"n":1,"part":"middle","saw":"end"}}"#])
        model.hear(Data(#"{"state":{"of":{"3":{"look":"warn","says":"Reconnecting","tap":"ask_to_end"}}}}"#.utf8))
        XCTAssertEqual(model.deck.now[3]?.look, .warn)
    }

    func testAddedIsSaidOnlyOnceThePCDidIt() {
        let model = model()
        model.find()
        model.change(.add(.offer("a"), page: 1, at: 9))
        model.change(.add(.offer("b"), page: 1, at: 9))
        XCTAssertEqual(model.added, [])
        model.hear(Data(#"{"done":{"n":2,"ok":true}}"#.utf8))
        model.hear(Data(#"{"done":{"n":3,"ok":false,"says":"This page is full."}}"#.utf8))
        XCTAssertEqual(model.added, ["a"])
        XCTAssertEqual(model.changeFailure, "This page is full.")
        model.find()
        XCTAssertEqual(model.added, [])
    }

    func testAChangeThatStaysOnlyForNowIsTold() {
        let model = model()
        model.change(.addPage)
        model.hear(Data(#"{"done":{"n":1,"ok":true}}"#.utf8))
        model.hear(Data(#"{"unsaved":{"says":"This change couldn't be saved."}}"#.utf8))
        XCTAssertEqual(model.changeFailure, "This change couldn't be saved.")
    }

    #if DEBUG
    func testOnlyTheSilentPreviewKeepsTheEditFailureForALateLook() async {
        let silent = DeckModel()
        silent.previewPages(notReady: nil, connected: true, mac: false, answers: false)
        let connected = model()
        let failure = Data(#"{"unsaved":{"says":"No answer"}}"#.utf8)
        for deck in [silent, connected] {
            deck.hear(failure)
            XCTAssertEqual(deck.changeFailure, "No answer")
        }
        let gone = expectation(description: "The normal edit message disappears")
        let watch = connected.$changeFailure.filter { $0 == nil }.sink { _ in gone.fulfill() }
        await fulfillment(of: [gone], timeout: 10)
        watch.cancel()
        XCTAssertNil(connected.changeFailure)
        XCTAssertEqual(silent.changeFailure, "No answer")
    }
    #endif

    func testEveryPictureHasANameToBeRead() {
        let names = DeckSymbol.all.map { DeckSymbol.label($0.name) }
        XCTAssertEqual(Set(names).count, DeckSymbol.all.count)
        for (symbol, name) in zip(DeckSymbol.all, names) { XCTAssertNotEqual(symbol.name, name) }
    }

    func testNothingIsPressedWhileThePCIsLocked() {
        let model = model()
        model.hear(Data(#"{"pc":{"ready":false,"says":"Locked."}}"#.utf8))
        XCTAssertEqual(model.deck.notReady, "Locked.")
        said = []
        model.press(3)
        XCTAssertEqual(said, [])
        model.hear(Data(#"{"pc":{"ready":true}}"#.utf8))
        XCTAssertTrue(model.takesPresses)
    }

    func testAMovedButtonStaysWhereItWasPut() {
        let model = model()
        model.change(.move(4, page: 1, at: 0))
        XCTAssertEqual(model.deck.pages?[0].buttons.map(\.id), [4, 2, 3])
        model.change(.remove(2))
        XCTAssertEqual(model.deck.pages?[0].buttons.map(\.id), [4, 3])
        // The PC wouldn't.
        model.hear(Data(#"{"done":{"n":2,"ok":false,"says":"It isn't there any more."}}"#.utf8))
        XCTAssertEqual(model.deck.pages?[0].buttons.map(\.id), [2, 3, 4])
        XCTAssertEqual(model.changeFailure, "It isn't there any more.")
        // Undo would take back something else.
        XCTAssertFalse(model.offersUndo)
    }

    /// None of these shows here before the computer did it, so what doesn't
    /// get there has to be said.
    private static let unseen: [DeckSaid.Change] = [.add(.web("example.com"), page: 1, at: 9), .add(.offer("a"), page: 1, at: 9), .name(4, "Mine"),
                                                    .picture(4, "web"), .addPage, .removePage(1), .undo]

    func testAChangeWhileTheComputerIsAwayIsNotSentAndSaysSo() {
        for change in Self.unseen + [.move(4, page: 1, at: 0), .remove(4)] {
            let model = model()
            model.stop()
            XCTAssertNil(model.changeFailure, "\(change)")
            said = []
            model.change(change)
            XCTAssertEqual(model.changeFailure, L("Not sent"), "\(change)")
            XCTAssertEqual(model.deck.pages?[0].buttons.map(\.id), [2, 3, 4], "\(change)")
            XCTAssertFalse(model.offersUndo, "\(change)")
            // Back again, only what somebody does then is sent, and once.
            model.start(with: "PC", language: .de) { [unowned self] in self.said.append(String(decoding: $0, as: UTF8.self)) }
            XCTAssertFalse(said.contains { $0.contains("change") }, "\(said)")
            model.change(change)
            XCTAssertEqual(said.filter { $0.contains("change") }.count, 1, "\(change)")
        }
    }

    func testAChangeOnItsWayWhenTheComputerLeavesSaysNoAnswer() {
        for change in Self.unseen {
            let model = model()
            model.change(change)
            XCTAssertNil(model.changeFailure, "\(change)")
            model.stop()
            XCTAssertEqual(model.changeFailure, L("No answer"), "\(change)")
            said = []
            model.start(with: "PC", language: .de) { [unowned self] in self.said.append(String(decoding: $0, as: UTF8.self)) }
            XCTAssertFalse(said.contains { $0.contains("change") }, "\(said)")
        }
        // Done before that, there is nothing to say.
        let model = model()
        model.change(.addPage)
        model.hear(Data(#"{"done":{"n":1,"ok":true}}"#.utf8))
        model.stop()
        XCTAssertNil(model.changeFailure)
    }

    /// A button that was moved doesn't look saved when nobody saved it.
    func testAMoveNobodyAnsweredIsTakenBack() async throws {
        for leaves in [true, false] {
            let model = model()
            model.change(.move(4, page: 1, at: 0))
            XCTAssertEqual(model.deck.pages?[0].buttons.map(\.id), [4, 2, 3])
            if leaves { model.stop() } else { try await Task.sleep(for: .seconds(DeckModel.secondsToAnswer + 0.5)) }
            XCTAssertEqual(model.deck.pages?[0].buttons.map(\.id), [2, 3, 4], "\(leaves)")
            XCTAssertEqual(model.changeFailure, L("No answer"), "\(leaves)")
        }
        // With an answer it stays.
        let model = model()
        model.change(.move(4, page: 1, at: 0))
        model.hear(Data(#"{"done":{"n":1,"ok":true}}"#.utf8))
        model.stop()
        XCTAssertEqual(model.deck.pages?[0].buttons.map(\.id), [4, 2, 3])
        XCTAssertNil(model.changeFailure)
    }
}

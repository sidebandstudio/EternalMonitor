import XCTest
@testable import EternalMonitor

/// What the connect screens say when something is in the way.
final class TroubleTests: XCTestCase {
    static let problems: [ConnectionProblem] = [
        .noReply(usb: false), .noReply(usb: true), .noReplyAtNewAddress("192.0.2.31"), .noPicture, .receiverNotReady,
        .badAddress("studio"), .pairingCodeAsAddress, .routerAddress, .noNetwork, .wifiOff, .localNetworkBlocked,
        .otherNetwork, .couldNotConnect, .usbFailed, .lost(.pcStoppedResponding), .lost(.cableUnplugged),
        .lost(.usbTurnedOff), .reconnecting(attempt: 2, of: 6), .reconnectFailed, .pcEndedSession,
        .pcEndedSessionOnError, .pcAsleep, .pcPoweringOff, .pcBusy, .pcUpdating(.reconnecting), .pcUpdating(.manual),
        .pcUpdating(.notBack), .pcNotStreaming(.stopped), .pcNotStreaming(.restarting), .pcNotStreaming(.failed("")),
        .pcNotStreaming(.failed("encoder")), .pcGraphicsCard(.screen), .pcGraphicsCard(.secondScreen),
        .pcNotStreaming(.failed("locked")), .notRecognized, .notPaired, .mayBeOlder, .pcWentBack, .pairingsUnreadable,
    ]

    func testEveryProblemSaysWhatHappenedAndWhatToDoInPlainWords() {
        for problem in Self.problems {
            for known in [true, false] {
                for comesBack in [true, false] {
                    let trouble = Trouble(problem, pc: Computer(name: "Studio"), known: known, comesBack: comesBack)
                    XCTAssertFalse(trouble.title.english.isEmpty, "\(problem)")
                    XCTAssertFalse(trouble.detail.english.isEmpty, "\(problem)")
                    // A PC that isn't streaming is only shown while it is asked.
                    let asked = if case .pcNotStreaming = problem { true } else { false }
                    if !comesBack && !asked {
                        XCTAssertFalse(trouble.detail.english.contains("We'll connect"), "\(problem) promises what it can't keep")
                        XCTAssertNil(trouble.waiting, "\(problem)")
                    }
                    for jargon in ["HELLO", "datagram", "heartbeat", "host", "UDP", "VideoToolbox", "NWError", "POSIX", "session", "DNS"] {
                        XCTAssertFalse("\(trouble.title.english) \(trouble.detail.english)".contains(jargon), "\(problem): \(jargon)")
                    }
                }
            }
        }
    }

    /// What is about one PC says which, on screen. A report keeps its name out.
    func testWhatIsAboutAPCSaysItsName() {
        let studio = Computer(name: "Studio", kind: .windows)
        let aboutAPC: [ConnectionProblem] = [
            .noReply(usb: false), .noReplyAtNewAddress("192.0.2.31"), .noPicture, .lost(.pcStoppedResponding), .reconnectFailed,
            .pcEndedSession, .pcAsleep, .pcPoweringOff, .pcBusy, .pcUpdating(.manual), .pcUpdating(.notBack),
            .pcNotStreaming(.stopped), .pcNotStreaming(.restarting), .pcNotStreaming(.failed("")), .pcGraphicsCard(.screen),
            .pcNotStreaming(.failed("locked")), .notRecognized, .pcWentBack,
        ]
        for problem in Self.problems {
            let trouble = Trouble(problem, pc: studio)
            XCTAssertFalse(trouble.title.english.contains("Studio"), "\(problem)")
            XCTAssertEqual(trouble.shownTitle.contains("Studio"), trouble.pc != nil, "\(problem)")
            if aboutAPC.contains(problem) { XCTAssertEqual(trouble.pc, studio, "\(problem)") }
            XCTAssertNil(Trouble(problem).pc, "\(problem)")
        }
        XCTAssertEqual(Trouble(.noReply(usb: false), pc: studio).shownTitle, "Studio isn't answering")
        XCTAssertEqual(Trouble(.pcEndedSession, pc: studio).shownTitle, "It was stopped on Studio")
        XCTAssertEqual(Trouble(VersionMismatch.pcOlder, pc: studio).pc, studio)
        XCTAssertNil(Trouble(VersionMismatch.iPadOlder, pc: studio).pc, "this one is about the iPad")
        XCTAssertNil(Trouble(.lost(.cableUnplugged), pc: studio).pc, "and this one about the cable")
        // The one on the cable isn't the PC this iPad was looking for.
        let new = Trouble(.newPC("Den\u{202E}"), pc: studio)
        XCTAssertEqual(new.shownTitle, "Pair with Den?")
        XCTAssertFalse(new.title.english.contains("Den"))
        XCTAssertEqual(Trouble(.newPC("")).shownTitle, "Pair with this PC?")
    }

    /// Try again could only answer the cable, which the person turned off.
    func testACableThatIsTurnedOffIsTurnedOnAgainAndNotTriedAgain() {
        XCTAssertEqual(Trouble(.lost(.usbTurnedOff)).action, .useCable)
        XCTAssertFalse(Trouble(.lost(.usbTurnedOff)).offersCable, "once is enough")
        XCTAssertEqual(Trouble(.lost(.cableUnplugged)).action, .retry, "this one is only out")
    }

    /// Only an iPad that is still watching for the PC says it will connect
    /// by itself, and then nobody has to tap Try again.
    func testOnlyAWatchingIPadSaysItIsWaiting() {
        let watched: [ConnectionProblem] = [.noReply(usb: false), .reconnectFailed, .pcAsleep, .pcPoweringOff, .noReplyAtNewAddress("192.0.2.31")]
        for problem in watched {
            let waiting = Trouble(problem, pc: Computer(name: "Studio"), comesBack: true)
            XCTAssertTrue(waiting.waiting?.english.contains("Studio") == true, "\(problem)")
            XCTAssertNil(waiting.action, "\(problem)")
            let unasked = Trouble(problem, pc: Computer(name: "Studio"), comesBack: true, tryAgain: true)
            XCTAssertNotNil(unasked.waiting, "\(problem)")
            XCTAssertEqual(unasked.action, .retry, "\(problem) is asked by nobody else")
            let stopped = Trouble(problem, pc: Computer(name: "Studio"), comesBack: false)
            XCTAssertNil(stopped.waiting, "\(problem)")
            XCTAssertEqual(stopped.action, .retry, "\(problem)")
        }
        for card in [PCGraphicsCard.screen, .secondScreen] {
            let waiting = Trouble(.pcGraphicsCard(card), pc: Computer(name: "Studio"), comesBack: true)
            XCTAssertNotNil(waiting.waiting, "\(card)")
            XCTAssertNil(waiting.action, "\(card)")
        }
        // Its sentence names Try again, so that stays.
        let late = Trouble(.pcUpdating(.notBack), pc: Computer(name: "Studio"), comesBack: true)
        XCTAssertNotNil(late.waiting)
        XCTAssertEqual(late.action, .retry)
        XCTAssertNotNil(Trouble(.pcAsleep, comesBack: true).waiting, "a PC without a name is waited for too")
    }

    /// Each problem's button does the thing its sentence asks for.
    func testTheButtonIsTheInstruction() {
        for problem: ConnectionProblem in [.localNetworkBlocked, .wifiOff, .noNetwork, .otherNetwork] {
            XCTAssertEqual(Trouble(problem).action, .openSettings, "\(problem)")
        }
        for problem: ConnectionProblem in [.badAddress("studio"), .pairingCodeAsAddress, .routerAddress] {
            XCTAssertEqual(Trouble(problem).action, .editAddress, "\(problem)")
        }
        for problem: ConnectionProblem in [.noPicture, .couldNotConnect, .usbFailed, .pcBusy, .pcEndedSession, .pcEndedSessionOnError] {
            XCTAssertEqual(Trouble(problem).action, .retry, "\(problem)")
        }
        XCTAssertEqual(Trouble(.iPadOlder).action, .updateThisApp)
        XCTAssertEqual(Trouble(VersionMismatch.pcOlder).action, .retry)
    }

    /// Trying again comes first; what gives the private connection up is never
    /// the big button, and says what it means.
    func testGivingUpThePrivateConnectionIsNeverTheFirstButton() {
        let gives: [Trouble.Action] = [.connectOpenly, .forgetPC, .forgetAll]
        for problem in Self.problems {
            let trouble = Trouble(problem)
            XCTAssertFalse(trouble.action.map(gives.contains) ?? false, "\(problem)")
            if let otherwise = trouble.otherwise { XCTAssertEqual(trouble.action, .retry, "\(problem): \(otherwise)") }
        }
        for (problem, otherwise) in [(ConnectionProblem.mayBeOlder, Trouble.Action.connectOpenly), (.pcWentBack, .forgetPC)] {
            XCTAssertEqual(Trouble(problem).otherwise, otherwise)
            XCTAssertTrue(Trouble(problem).detail.english.contains("Others on your network could look on")
                || Trouble(problem).detail.english.contains("others on your network could look on"), "\(problem)")
        }
        XCTAssertEqual(Trouble(.pairingsUnreadable).otherwise, .forgetAll)
        XCTAssertEqual(Trouble(.notPaired).action, .pairAgain)
    }

    /// What this iPad found out about a silent PC changes the advice.
    func testWhatWasFoundOutPicksTheAdvice() {
        let silent = ConnectionProblem.noReply(usb: false)
        XCTAssertEqual(Trouble(silent, help: .otherNetwork).action, .openSettings)
        XCTAssertNotEqual(Trouble(silent, help: .visible).title, Trouble(silent).title)
        // An address typed for the first time is more likely wrong than asleep.
        XCTAssertEqual(Trouble(silent, known: false).action, .editAddress)
        XCTAssertNotEqual(Trouble(silent, known: false).title, Trouble(silent).title)
    }

    /// Only a PC that said so is asleep.
    func testOnlyAPCThatSaidSoIsAsleep() {
        for problem in Self.problems where problem != .pcAsleep {
            let trouble = Trouble(problem)
            XCTAssertFalse(trouble.title.english.contains("sleep"), "\(problem)")
        }
        XCTAssertNotEqual(Trouble(.pcAsleep).title, Trouble(.lost(.pcStoppedResponding)).title)
    }

    func testMobileDataIsNotWiFi() {
        XCTAssertEqual(Trouble(.noReply(usb: false), help: .mobileData).title, Trouble(.wifiOff).title)
        XCTAssertEqual(Trouble(.noReply(usb: false), help: .mobileData).action, .openSettings)
    }

    /// The same advice a second time wouldn't help.
    func testNoPictureAgainGivesOtherAdvice() {
        XCTAssertEqual(Trouble(.noPicture).title, Trouble(.noPicture, again: true).title)
        XCTAssertNotEqual(Trouble(.noPicture).detail, Trouble(.noPicture, again: true).detail)
    }

    /// The PC leaves the cable alone after Disconnect, so Try again on this
    /// iPad alone doesn't bring it back.
    func testDisconnectOnThePCOverTheCableSaysHowToCarryOn() {
        XCTAssertNotEqual(Trouble(.pcEndedSession, cable: true).detail, Trouble(.pcEndedSession).detail)
    }

    func testAnErrorOnThePCIsNotCalledAStop() {
        XCTAssertNotEqual(Trouble(.pcEndedSessionOnError).title, Trouble(.pcEndedSession).title)
        XCTAssertFalse(Trouble(.pcEndedSessionOnError).title.english.contains("stopped"))
    }

    /// A PC that gave up says why, when this iPad knows the reason.
    func testAPCThatGaveUpSaysWhy() {
        let unknown = Trouble(.pcNotStreaming(.failed("something_new"))).detail.english
        XCTAssertFalse(unknown.contains("something_new"), unknown)
        XCTAssertNotEqual(Trouble(.pcNotStreaming(.failed("encoder"))).detail.english, unknown)
    }

    func testAReportGetsEnglishWhateverTheAppShows() {
        defer { LanguageStore.shared.choice = nil }
        let english = Trouble(.pcAsleep).title.english
        LanguageStore.shared.choice = .de
        XCTAssertEqual(Trouble(.pcAsleep).title.english, english)
    }
}

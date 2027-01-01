import XCTest
@testable import EternalMonitor

/// What the connect screens say when something is in the way.
final class TroubleTests: XCTestCase {
    static let problems: [ConnectionProblem] = [
        .noReply(usb: false), .noReply(usb: true), .noReplyAtNewAddress("192.0.2.31"), .noPicture, .receiverNotReady,
        .badAddress("studio"), .pairingCodeAsAddress, .routerAddress, .noNetwork, .wifiOff, .localNetworkBlocked,
        .otherNetwork, .tabletNeedsInput, .couldNotConnect, .usbFailed, .lost(.pcStoppedResponding), .lost(.cableUnplugged),
        .lost(.usbTurnedOff), .reconnecting(attempt: 2, of: 6), .reconnectFailed, .pcEndedSession,
        .pcEndedSessionOnError, .pcAsleep, .pcPoweringOff, .pcBusy, .pcUpdating(.reconnecting), .pcUpdating(.manual),
        .pcUpdating(.notBack), .pcNotStreaming(.stopped), .pcNotStreaming(.restarting), .pcNotStreaming(.failed("")),
        .pcNotStreaming(.failed("encoder")), .pcGraphicsCard(.screen), .pcGraphicsCard(.secondScreen),
        .pcNotStreaming(.failed("locked")), .notRecognized, .notPaired, .notPrivate("Den"), .newPC("Den"), .pairingsUnreadable,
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
            .pcNotStreaming(.failed("locked")), .notRecognized,
        ]
        // These two bring the name of the PC that answered.
        for problem in Self.problems where ![.newPC("Den"), .notPrivate("Den")].contains(problem) {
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
        XCTAssertEqual(Trouble(.newPC("")).shownTitle, "Pair with this computer?")
        XCTAssertEqual(Trouble(.notPrivate("Den"), pc: studio).shownTitle, "Connect to Den?")
        XCTAssertEqual(Trouble(.notPrivate("")).shownTitle, "Connect to this computer?")
    }

    /// A Mac is a Mac, and a computer that doesn't say what it is no PC.
    func testTheWordForTheComputerIsRight() {
        let mac = Computer(name: "Studio", kind: .mac), unknown = Computer(name: "Studio")
        XCTAssertEqual(Trouble(.couldNotConnect, pc: mac).detail.text, "Open EternalMonitor on your Mac, then try again.")
        XCTAssertEqual(Trouble(.couldNotConnect, pc: unknown).detail.text, "Open EternalMonitor on your computer, then try again.")
        XCTAssertEqual(Trouble(.couldNotConnect, pc: Computer(name: "Studio", kind: .windows)).detail.text,
                       "Open EternalMonitor on your PC, then try again.")
        XCTAssertEqual(Trouble(.badAddress("studio"), pc: mac).detail.text, "Check studio against the address on your Mac.")
        XCTAssertEqual(Trouble(.newPC("Den"), pc: mac).detail.text,
                       DeviceNoun.worded("This iPad doesn't know the computer on the cable. Pair only with a computer you trust."), "it is another one")
        let word = try! NSRegularExpression(pattern: #"\bPCs?\b"#)
        let saysPC = { (text: String) in word.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) != nil }
        for problem in Self.problems {
            // Only Windows has these.
            if case .pcGraphicsCard = problem { continue }
            for pc in [mac, unknown, nil] {
                for comesBack in [true, false] {
                    let trouble = Trouble(problem, pc: pc, comesBack: comesBack, isPrivate: true)
                    for phrase in [trouble.detail, trouble.hint, trouble.waiting].compactMap({ $0 }) {
                        XCTAssertFalse(saysPC(phrase.text), "\(problem): \(phrase.text)")
                    }
                    XCTAssertFalse(saysPC(trouble.shownTitle), "\(problem): \(trouble.shownTitle)")
                }
            }
        }
        for mismatch in [VersionMismatch.pcOlder, .pcLegacy] {
            XCTAssertFalse(saysPC(Trouble(mismatch, pc: mac).detail.text))
        }
    }

    /// Try again could only answer the cable, which the person turned off.
    func testACableThatIsTurnedOffIsTurnedOnAgainAndNotTriedAgain() {
        XCTAssertEqual(Trouble(.lost(.usbTurnedOff)).action, .useCable)
        XCTAssertFalse(Trouble(.lost(.usbTurnedOff)).offersCable, "once is enough")
        XCTAssertEqual(Trouble(.lost(.cableUnplugged)).action, .retry, "this one is only out")
        for problem: ConnectionProblem in [.lost(.cableUnplugged), .usbFailed, .noReply(usb: true)] {
            XCTAssertEqual(Trouble(problem).otherwise, .useWiFi, "\(problem): another cable is no other way")
            XCTAssertFalse(Trouble(problem).offersCable, "\(problem)")
        }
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
    func testListedAndMissingComputersKeepThePrivatePairingOption() {
        for help in [ConnectionHelp.unlisted, .visible] {
            let card = Trouble(.noReply(usb: false), help: help, isPrivate: true)
            XCTAssertEqual(card.action, .retry)
            XCTAssertEqual(card.otherwise, .forgetPC)
            XCTAssertNotNil(card.nextStep)
        }
    }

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

    /// Trying again comes first; what gives a private connection up is never
    /// the big button.
    func testGivingUpThePrivateConnectionIsNeverTheFirstButton() {
        let gives: [Trouble.Action] = [.forgetPC, .forgetAll]
        for problem in Self.problems {
            for isPrivate in [false, true] {
                let trouble = Trouble(problem, isPrivate: isPrivate)
                XCTAssertFalse(trouble.action.map(gives.contains) ?? false, "\(problem)")
                if problem == .tabletNeedsInput {
                    XCTAssertEqual(trouble.action, .enableInput)
                    XCTAssertEqual(trouble.otherwise, .retry)
                } else if let otherwise = trouble.otherwise {
                    XCTAssertEqual(trouble.action, .retry, "\(problem): \(otherwise)")
                }
            }
        }
        XCTAssertEqual(Trouble(.pairingsUnreadable).otherwise, .forgetAll)
        XCTAssertEqual(Trouble(.notPaired).action, .pairAgain)
    }

    /// A private PC that was set up again, or has an older version now, or
    /// another one of its name: this screen alone says how to go on.
    func testASilentPrivatePCLeavesAWayOn() throws {
        for problem in [ConnectionProblem.noReply(usb: false), .noReply(usb: true), .reconnectFailed] {
            let itself = Trouble(problem, pc: Computer(name: "Studio"), isPrivate: true)
            XCTAssertEqual(itself.action, .retry)
            XCTAssertEqual(itself.otherwise, .forgetPC)
            for way in ["older version", "forget this PC", "rename one of them"] {
                XCTAssertTrue(try XCTUnwrap(itself.hint).english.contains(way), "\(problem)")
            }
            XCTAssertTrue(itself.shownTitle.contains("Studio"), "the one it forgets")
            let waiting = Trouble(problem, comesBack: true, isPrivate: true)
            XCTAssertEqual(waiting.action, .retry, "also while this iPad asks the PC by itself")
            XCTAssertEqual(itself.title, Trouble(.noReply(usb: false), pc: Computer(name: "Studio")).title)
            XCTAssertNil(Trouble(problem).hint)
            XCTAssertNotEqual(Trouble(problem).otherwise, .forgetPC)
        }
        XCTAssertNil(Trouble(.reconnecting(attempt: 1, of: 6), isPrivate: true).otherwise, "it still tries")
        XCTAssertNil(Trouble(.pcAsleep, isPrivate: true).otherwise, "that PC did answer")
    }

    /// The one question about a PC that asks for no code.
    func testAConnectionThatIsntPrivateSaysSoAndWhatHelps() {
        let trouble = Trouble(.notPrivate("Den\u{202E}"), pc: Computer(name: "Studio"))
        XCTAssertEqual(trouble.shownTitle, "Connect to Den?")
        XCTAssertEqual(trouble.action, .connect)
        XCTAssertTrue(trouble.detail.english.contains("isn't private"))
        XCTAssertTrue(trouble.detail.english.contains("Update EternalMonitor on the PC"))
    }

    /// What this iPad found out about a silent PC changes the advice.
    func testWhatWasFoundOutPicksTheAdvice() {
        let silent = ConnectionProblem.noReply(usb: false)
        XCTAssertEqual(Trouble(silent, help: .otherNetwork).action, .openSettings)
        XCTAssertEqual(Trouble(silent, help: .visible).title.english, "Your computer is listed but didn't answer")
        XCTAssertTrue(Trouble(silent, help: .visible).detail.english.hasPrefix("On Windows"))
        // An address typed for the first time is more likely wrong than asleep.
        XCTAssertEqual(Trouble(silent, known: false).action, .editAddress)
        XCTAssertNotEqual(Trouble(silent, known: false).title, Trouble(silent).title)
    }

    /// Only Windows has the firewall notice with Fix it.
    func testAMacIsNotAskedToFixItsFirewall() {
        let mac = Computer(name: "Studio", kind: .mac)
        for (problem, help) in [(ConnectionProblem.noReply(usb: false), ConnectionHelp.visible), (.noReplyAtNewAddress("192.0.2.31"), nil)] {
            let silent = Trouble(problem, help: help, pc: mac)
            XCTAssertEqual(silent.shownTitle, "Studio is listed but didn't answer")
            XCTAssertEqual(silent.detail.text, "Open EternalMonitor on your Mac, then try again.")
            XCTAssertEqual(silent.action, .retry)
            // Nothing there to tap while this iPad asks by itself.
            let waiting = Trouble(problem, help: help, pc: mac, comesBack: true)
            XCTAssertEqual(waiting.detail.text, "EternalMonitor should be open there")
            XCTAssertNil(waiting.action)
            let unasked = Trouble(problem, help: help, pc: mac, comesBack: true, tryAgain: true)
            XCTAssertEqual(unasked.detail.text, silent.detail.text)
            for pc in [Computer(name: "Studio", kind: .windows), Computer(name: "Studio")] {
                XCTAssertTrue(Trouble(problem, help: help, pc: pc).detail.text.contains("Fix it"), "\(pc)")
            }
        }
    }

    /// Only a PC that said so is asleep.
    func testOnlyAPCThatSaidSoIsAsleep() {
        for problem in Self.problems where problem != .pcAsleep {
            let trouble = Trouble(problem)
            XCTAssertFalse(trouble.title.english.contains("sleep"), "\(problem)")
        }
        XCTAssertNotEqual(Trouble(.pcAsleep).title, Trouble(.lost(.pcStoppedResponding)).title)
    }

    func testTheDownloadIsOnlyOfferedBeforeAnyComputerAnswered() {
        let silent = ConnectionProblem.noReply(usb: false)
        XCTAssertTrue(Trouble(silent, help: .unlisted, known: false, firstTry: true).download)
        XCTAssertFalse(Trouble(silent, help: .unlisted, known: false).download)
        for fact in [ConnectionHelp.visible, .mobileData, .otherNetwork, .virtualAddress] {
            XCTAssertFalse(Trouble(silent, help: fact, known: false, firstTry: true).download)
        }
        XCTAssertNotNil(Trouble(silent, help: .unlisted).nextStep)
        XCTAssertNil(Trouble(silent, help: .visible, pc: Computer(name: "Studio", kind: .mac)).nextStep)
    }

    func testMobileDataIsNotWiFi() {
        XCTAssertEqual(Trouble(.noReply(usb: false), help: .mobileData).title.english, "You're using mobile data")
        XCTAssertEqual(Trouble(.noReply(usb: false), help: .mobileData).action, .openSettings)
    }

    /// The same advice a second time wouldn't help.
    func testNoPictureAgainGivesOtherAdvice() {
        XCTAssertEqual(Trouble(.noPicture).title, Trouble(.noPicture, again: true).title)
        XCTAssertNotEqual(Trouble(.noPicture).detail, Trouble(.noPicture, again: true).detail)
        // Nothing on the computer changes its mode while no device is connected.
        for (pc, word) in [(Computer(name: "Studio", kind: .windows), "PC"), (Computer(name: "Studio", kind: .mac), "Mac"),
                           (Computer(name: "Studio"), "computer")] {
            let first = Trouble(.noPicture, pc: pc), second = Trouble(.noPicture, pc: pc, again: true)
            XCTAssertEqual(first.detail.text, "Open EternalMonitor on your \(word), then try again.")
            XCTAssertEqual(second.detail.text, "Close EternalMonitor on your \(word) and open it again. Then try again.")
            XCTAssertEqual([first.action, second.action], [.retry, .retry])
        }
    }

    /// Video that got lost on the network isn't the computer's to fix.
    func testAPictureLostOnTheWaySuggestsAnotherWay() {
        for again in [false, true] {
            let lost = Trouble(.noPicture, help: .videoLost, pc: Computer(name: "Studio", kind: .windows), again: again)
            XCTAssertEqual(lost.shownTitle, "Studio answered, but no picture came")
            XCTAssertTrue(lost.detail.english.contains("Use a cable"), lost.detail.english)
            XCTAssertFalse(lost.detail.english.contains("EternalMonitor"), lost.detail.english)
            XCTAssertEqual(lost.action, .retry)
            XCTAssertTrue(lost.offersCable)
        }
    }

    func testACompletePictureThatCouldNotPlayOffersARestartOnBothDevices() {
        for again in [false, true] {
            let card = Trouble(.noPicture, help: .videoNotDecoded, pc: Computer(name: "Studio", kind: .windows), again: again)
            XCTAssertEqual(card.shownTitle, "Studio answered, but no picture came")
            XCTAssertEqual(card.detail.english, "Video arrived but couldn’t play. Restart EternalMonitor on both devices, then try again.")
            XCTAssertEqual(card.action, .retry)
        }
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

    func testFailedWakeNamesTheComputerEvenWithoutASavedName() {
        for status in [ConnectionManager.WakeState.timedOut, .failed] {
            let card = Trouble(.pcAsleep, wake: status)
            XCTAssertTrue(card.detail.english.contains("computer"))
            XCTAssertEqual(card.action, .retry)
        }
    }

    func testWakeKeepsPrivatePairingRecoveryAvailable() {
        let pc = Computer(name: "Studio", kind: .windows)
        for help in [ConnectionHelp.visible, .unlisted] {
            let card = Trouble(.noReply(usb: false), help: help, pc: pc, wake: .ready, isPrivate: true)
            XCTAssertEqual(card.action, help == .visible ? .retry : .wake)
            XCTAssertEqual(card.otherwise, help == .visible ? .forgetPC : .retry)
        }
        let asleep = Trouble(.pcAsleep, wake: .ready, isPrivate: true)
        XCTAssertEqual(asleep.action, .wake)
        XCTAssertEqual(asleep.otherwise, .retry)
        for problem in [ConnectionProblem.pcAsleep, .noReply(usb: false), .reconnectFailed] {
            XCTAssertNil(Trouble(problem, wake: .waiting, isPrivate: true).otherwise)
            for status in [ConnectionManager.WakeState.timedOut, .failed] {
                let card = Trouble(problem, pc: pc, wake: status, isPrivate: true)
                XCTAssertEqual(card.action, .retry)
                XCTAssertEqual(card.otherwise, .forgetPC)
                XCTAssertNil(Trouble(problem, wake: status).otherwise)
            }
        }
    }
}

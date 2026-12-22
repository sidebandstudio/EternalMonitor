import XCTest
@testable import EternalMonitor

/// What the connect screens say when something is in the way.
final class TroubleTests: XCTestCase {
    private let problems: [ConnectionProblem] = [
        .noReply(usb: false), .noReply(usb: true), .noReplyAtNewAddress("192.0.2.31"), .noPicture, .receiverNotReady,
        .badAddress("studio"), .pairingCodeAsAddress, .routerAddress, .noNetwork, .wifiOff, .localNetworkBlocked,
        .otherNetwork, .couldNotConnect, .usbFailed, .lost(.pcStoppedResponding), .lost(.cableUnplugged),
        .lost(.usbTurnedOff), .reconnecting(attempt: 2, of: 6), .reconnectFailed, .pcEndedSession,
        .pcEndedSessionOnError, .pcAsleep, .pcPoweringOff, .pcBusy, .pcUpdating(.reconnecting), .pcUpdating(.manual),
        .pcUpdating(.notBack), .pcNotStreaming(.stopped), .pcNotStreaming(.restarting), .pcNotStreaming(.failed("")),
        .pcNotStreaming(.failed("encoder")), .pcGraphicsCard(.screen), .pcGraphicsCard(.secondScreen),
    ]

    func testEveryProblemSaysWhatHappenedAndWhatToDoInPlainWords() {
        for problem in problems {
            for known in [true, false] {
                for comesBack in [true, false] {
                    let trouble = Trouble(problem, pc: "Studio", known: known, comesBack: comesBack)
                    XCTAssertFalse(trouble.title.english.isEmpty, "\(problem)")
                    XCTAssertFalse(trouble.detail.english.isEmpty, "\(problem)")
                    for jargon in ["HELLO", "datagram", "heartbeat", "host", "UDP", "VideoToolbox", "NWError", "POSIX", "session", "DNS"] {
                        XCTAssertFalse("\(trouble.title.english) \(trouble.detail.english)".contains(jargon), "\(problem): \(jargon)")
                    }
                }
            }
        }
    }

    /// Only an iPad that is still watching for the PC says it will connect
    /// by itself, and then nobody has to tap Try again.
    func testOnlyAWatchingIPadSaysItIsWaiting() {
        let watched: [ConnectionProblem] = [.noReply(usb: false), .reconnectFailed, .pcAsleep, .pcPoweringOff, .noReplyAtNewAddress("192.0.2.31")]
        for problem in watched {
            let waiting = Trouble(problem, pc: "Studio", comesBack: true)
            XCTAssertTrue(waiting.waiting?.english.contains("Studio") == true, "\(problem)")
            XCTAssertNil(waiting.action, "\(problem)")
            let stopped = Trouble(problem, pc: "Studio", comesBack: false)
            XCTAssertNil(stopped.waiting, "\(problem)")
            XCTAssertEqual(stopped.action, .retry, "\(problem)")
        }
        XCTAssertNotNil(Trouble(.pcAsleep, comesBack: true).waiting, "a PC without a name is waited for too")
        for problem in problems where watched.contains(problem) || problem == .pcUpdating(.manual) {
            let text = Trouble(problem, comesBack: false).detail.english
            XCTAssertFalse(text.contains("We'll connect"), "\(problem): \(text)")
        }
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

    /// What this iPad found out about a silent PC changes the advice.
    func testWhatWasFoundOutPicksTheAdvice() {
        let silent = ConnectionProblem.noReply(usb: false)
        XCTAssertEqual(Trouble(silent, help: .otherNetwork).action, .openSettings)
        XCTAssertNotEqual(Trouble(silent, help: .visible).title, Trouble(silent).title)
        // An address typed for the first time is more likely wrong than asleep.
        XCTAssertEqual(Trouble(silent, known: false).action, .editAddress)
        XCTAssertNotEqual(Trouble(silent, known: false).title, Trouble(silent).title)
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

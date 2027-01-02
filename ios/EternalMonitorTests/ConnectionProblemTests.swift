import Network
import XCTest
@testable import EternalMonitor

final class ConnectionProblemTests: XCTestCase {
    func testTimeoutsMapToHowFarTheAttemptGot() {
        XCTAssertEqual(ConnectionProblem.timeout(listenerReady: false, helloAttempts: 0, handshakeDone: false, datagramsReceived: 0, isUSB: false), .receiverNotReady)
        XCTAssertEqual(ConnectionProblem.timeout(listenerReady: true, helloAttempts: 0, handshakeDone: false, datagramsReceived: 0, isUSB: false), .receiverNotReady)
        XCTAssertEqual(ConnectionProblem.timeout(listenerReady: true, helloAttempts: 6, handshakeDone: false, datagramsReceived: 0, isUSB: false), .noReply(usb: false))
        XCTAssertEqual(ConnectionProblem.timeout(listenerReady: true, helloAttempts: 6, handshakeDone: false, datagramsReceived: 0, isUSB: true), .noReply(usb: true))
        XCTAssertEqual(ConnectionProblem.timeout(listenerReady: true, helloAttempts: 2, handshakeDone: false, datagramsReceived: 40, isUSB: false), .noPicture)
        // The PC accepted the session but sent no video: its capture or encoder
        // failed. That is not a network problem, whatever arrived.
        XCTAssertEqual(ConnectionProblem.timeout(listenerReady: true, helloAttempts: 1, handshakeDone: true, datagramsReceived: 0, isUSB: true), .noPicture)
    }

    func testNotStreamingAnswersFromThePC() {
        typealias Wait = ConnectionProblem.StreamWait
        XCTAssertEqual(Wait(.stopped, reason: ""), .stopped)
        XCTAssertEqual(Wait(.restarting, reason: "ignored"), .restarting)
        XCTAssertEqual(Wait(.failed, reason: "encoder"), .failed("encoder"))
        for status: HelloStatus in [.ok, .busy, .versionUnsupported, .error, .unauthorized, .rateLimited] {
            XCTAssertNil(Wait(status, reason: ""), "\(status)")
        }
        // Every token the PC sends has words here.
        for token in ["capture", "encoder", "transport", "secure_desktop", "display_changing", "no_display",
                      "unsupported_gpu", "too_many_capture_apps", "session_disconnected", "driver_not_responding"] {
            XCTAssertNotNil(Wait.failedReason(token), token)
        }
    }

    /// Pairing tokens two PCs give when pairing is on, and the token a PC
    /// gives with pairing off.
    private let desk = Data(17...32), studio = Data(33...48), unpaired = Data(count: 16)

    func testNoPictureAttemptsCountPerPCUpToTheLimit() {
        var streak = NoPictureStreak()
        XCTAssertEqual(NoPictureStreak.limit, 2)
        // Nothing answered: nothing to count.
        streak.endedWithoutPicture()
        XCTAssertEqual(streak.timeouts, 0)
        streak.answered(by: "Desk PC", pairingToken: desk, at: "192.168.1.20:9876")
        streak.endedWithoutPicture()
        XCTAssertFalse(streak.stopsReconnecting, "one attempt without a picture gets another")
        streak.answered(by: "Desk PC", pairingToken: desk, at: "192.168.1.20:9876")
        streak.endedWithoutPicture()
        XCTAssertTrue(streak.stopsReconnecting)
        // Try again starts a new count.
        streak.restartCount()
        XCTAssertFalse(streak.stopsReconnecting)
        streak.endedWithoutPicture()
        XCTAssertFalse(streak.stopsReconnecting)
    }

    /// The count belongs to the PC by its pairing token, not to its name,
    /// the address or the cable: two PCs with one name count separately,
    /// and one PC renamed, at a new address or on the cable counts on.
    func testNoPictureAttemptsCountByThePCThatAnswered() {
        var streak = NoPictureStreak()
        streak.answered(by: "PC", pairingToken: desk, at: nil)
        streak.endedWithoutPicture()
        streak.answered(by: "PC", pairingToken: studio, at: nil)
        XCTAssertEqual(streak.timeouts, 0, "another PC with the same name starts a new count")
        streak.endedWithoutPicture()
        XCTAssertFalse(streak.stopsReconnecting)
        streak.answered(by: "Studio PC", pairingToken: studio, at: "192.168.1.40:9876")
        streak.endedWithoutPicture()
        XCTAssertTrue(streak.stopsReconnecting, "the same PC, renamed and over Wi-Fi, counts on")
        // With pairing off a PC counts by its name, or its address without one.
        var named = NoPictureStreak()
        named.answered(by: "Desk PC", pairingToken: unpaired, at: nil)
        named.endedWithoutPicture()
        named.answered(by: "Desk PC", pairingToken: unpaired, at: "192.168.1.20:9876")
        XCTAssertEqual(named.timeouts, 1)
        named.answered(by: "Studio PC", pairingToken: unpaired, at: "192.168.1.20:9876")
        XCTAssertEqual(named.timeouts, 0)
        var unnamed = NoPictureStreak()
        unnamed.answered(by: "", pairingToken: unpaired, at: "192.168.1.20:9876")
        unnamed.endedWithoutPicture()
        unnamed.answered(by: "", pairingToken: unpaired, at: "192.168.1.30:9876")
        XCTAssertEqual(unnamed.timeouts, 0)
    }

    func testAPCThatIsSilentAfterNoPictureDidNotReply() {
        var streak = NoPictureStreak()
        let address = "192.168.1.1:9876"
        // Nothing answered yet: the usual messages.
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noReply(usb: false))
        XCTAssertEqual(streak.shown(.routerAddress, at: address), .routerAddress)
        streak.answered(by: "Desk PC", pairingToken: desk, at: address)
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noReply(usb: false),
            "a PC that answered but hasn't failed yet")
        streak.endedWithoutPicture()
        // Silent now: it didn't reply, and what answered is no router.
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noReply(usb: false))
        XCTAssertEqual(streak.shown(.routerAddress, at: address), .noReply(usb: false))
        XCTAssertEqual(streak.shown(.noPicture, at: address), .noPicture)
        // Try again keeps it: the PC still answered before.
        streak.restartCount()
        XCTAssertEqual(streak.shown(.routerAddress, at: address), .noReply(usb: false))
        // Something the user must fix still shows as itself.
        XCTAssertEqual(streak.shown(.receiverNotReady, at: address), .receiverNotReady)
        // Another address never answered.
        XCTAssertEqual(streak.shown(.routerAddress, at: "10.0.0.1:9876"), .routerAddress)
        // The cable doesn't say which PC is on it, so a silent one keeps its own advice.
        XCTAssertEqual(streak.shown(.noReply(usb: true), at: nil), .noReply(usb: true))
        streak.answered(by: "Desk PC", pairingToken: desk, at: nil)
        streak.endedWithoutPicture()
        XCTAssertEqual(streak.shown(.noReply(usb: true), at: nil), .noReply(usb: true))
        // The same PC answering over the cable keeps where it answered over Wi-Fi.
        XCTAssertEqual(streak.address, address)
        XCTAssertEqual(streak.shown(.routerAddress, at: address), .noReply(usb: false))
        // Another PC answering ends the series.
        streak.answered(by: "Desk PC", pairingToken: studio, at: address)
        XCTAssertEqual(streak.shown(.routerAddress, at: address), .routerAddress)
    }

    func testAPairingCodeTypedAsTheAddressIsCaughtBeforeConnecting() {
        for typed in ["390756", "390 756", " 390756 "] {
            XCTAssertEqual(ConnectionProblem.typedAddress(typed), .pairingCodeAsAddress, typed)
        }
        for address in ["192.168.1.20", "studio-pc", "39075", "3907561", "10.0.0.1", "fe80::1", "12345a"] {
            XCTAssertNil(ConnectionProblem.typedAddress(address), address)
        }
    }

    func testNoReplyFromAHomeRoutersAddressSaysItIsTheRouter() {
        let noReply = { (host: String, usb: Bool) in
            ConnectionProblem.timeout(listenerReady: true, helloAttempts: 6, handshakeDone: false,
                                      datagramsReceived: 0, isUSB: usb, host: host)
        }
        for router in ["192.168.1.1", "192.168.0.1", "10.0.0.1", "172.16.4.1", "172.31.255.1"] {
            XCTAssertEqual(noReply(router, false), .routerAddress, router)
        }
        // Other private addresses, public and documentation addresses, and
        // names keep the general advice. So does the cable.
        for other in ["192.168.1.20", "192.168.1.10", "172.32.0.1", "8.8.8.1", "192.0.2.1", "100.64.0.1", "studio-pc", "390756"] {
            XCTAssertEqual(noReply(other, false), .noReply(usb: false), other)
        }
        XCTAssertEqual(noReply("USB", true), .noReply(usb: true))
        // A router address that answered is a PC after all.
        XCTAssertEqual(ConnectionProblem.timeout(listenerReady: true, helloAttempts: 2, handshakeDone: true,
                                                 datagramsReceived: 0, isUSB: false, host: "192.168.1.1"), .noPicture)
    }

    func testTheSupportLogSaysAnAcceptedSessionSentNoPicture() {
        let debug = ConnectionDebugState(host: "192.168.1.20", port: 9876, listenerReadyPort: 9877, helloAttempts: 1)
        let accepted = debug.timeoutSummary(handshakeDone: true)
        XCTAssertFalse(accepted.contains("no datagrams came back"), accepted)
        XCTAssertTrue(accepted.contains("Session accepted") && accepted.contains("no video"), accepted)
        XCTAssertTrue(debug.timeoutSummary(handshakeDone: false).contains("no datagrams came back"))
    }

    func testADeltaAloneDoesNotProveThatTheDecoderFailed() {
        let debug = ConnectionDebugState(listenerReadyPort: 9877, helloAttempts: 1, datagramsReceived: 10,
                                         assembledFrames: 2, decodePackets: 2)
        var frames = FrameAssembler.Counters(keyframesIncomplete: 1)
        XCTAssertTrue(debug.timeoutSummary(handshakeDone: true, frames: frames).contains("no complete keyframe"))
        XCTAssertEqual(ConnectionHelp.missingPicture(frames, isUSB: true, sentVideo: true, assembledFrames: 2), .noPicture)
        XCTAssertEqual(ConnectionHelp.missingPicture(.init(), isUSB: false, sentVideo: true, assembledFrames: 2), .noPicture)
        frames.keyframesComplete = 1
        XCTAssertTrue(debug.timeoutSummary(handshakeDone: true, frames: frames).contains("VideoToolbox"))
        XCTAssertEqual(ConnectionHelp.missingPicture(frames, isUSB: true, sentVideo: true, assembledFrames: 2), .videoNotDecoded)
    }

    func testLinkFailuresBecomePlainProblemsForTheirTransport() {
        let wifi = { (error: LinkError) in ConnectionProblem.linkFailure(error, isUSB: false, host: "studio-pc") }
        // DNS: a name that doesn't resolve, through either socket backend.
        let noSuchRecord = LinkError(.pathUnavailable,
            "UDP path not ready: The operation couldn’t be completed. (Network.NWError error -65554 - NoSuchRecord)",
            underlying: NWError.dns(-65554))
        XCTAssertEqual(wifi(noSuchRecord), .badAddress("studio-pc"))
        XCTAssertEqual(wifi(LinkError(.resolve, "Cannot resolve studio-pc: nodename nor servname provided")), .badAddress("studio-pc"))
        // Permission: Local Network access off, reported either way.
        XCTAssertEqual(wifi(LinkError(.localNetworkDenied, "UDP path not ready: denied", underlying: NWError.posix(.EPERM))), .localNetworkBlocked)
        XCTAssertEqual(wifi(LinkError(.connectionFailed, "UDP connection failed: PolicyDenied", underlying: NWError.dns(-65570))), .localNetworkBlocked)
        // Offline.
        XCTAssertEqual(wifi(LinkError(.pathUnavailable, "UDP path not ready: Network is down", underlying: NWError.posix(.ENETDOWN))), .noNetwork)
        // Unknown failures get general advice.
        let unknown = LinkError(.connectionFailed, "UDP socket failed: Address already in use", underlying: POSIXError(.EADDRINUSE))
        XCTAssertEqual(wifi(unknown), .couldNotConnect)
        // USB: a cable failure is never a Wi-Fi or DNS problem.
        let usbReset = LinkError(.receive, "USB receive failed: The operation couldn’t be completed. (Network.NWError error 54 - Connection reset by peer)",
            underlying: NWError.posix(.ECONNRESET))
        for error in [usbReset, noSuchRecord, LinkError(.timeout, "USB handshake timed out.")] {
            let problem = ConnectionProblem.linkFailure(error, isUSB: true, host: "USB")
            XCTAssertEqual(problem, .usbFailed, error.message)
        }
    }

    /// No route to the PC, or to its network, while this iPad's own network
    /// works: a PC that is asleep or on another network. Not an offline iPad.
    func testAnUnreachablePCIsNotAnOfflineIPad() {
        let wifi = { (error: LinkError) in ConnectionProblem.linkFailure(error, isUSB: false, host: "studio-pc") }
        for code: POSIXErrorCode in [.EHOSTUNREACH, .ENETUNREACH] {
            XCTAssertEqual(wifi(LinkError(.connectionFailed, "UDP connection failed",
                underlying: NWError.posix(code))), .couldNotConnect, "\(code)")
            XCTAssertEqual(wifi(LinkError(.receive, "UDP receive error",
                underlying: POSIXError(code))), .couldNotConnect, "\(code)")
        }
    }

    /// A connection waiting for its path. Only a path iPadOS calls
    /// unsatisfied with no usable network is "Wi-Fi is off". No route to
    /// the PC or its network, on a path that is up or not yet known, keeps
    /// the advice it had before.
    func testOnlyAnUnsatisfiedPathIsWiFiOff() {
        let wifi = { (error: LinkError) in ConnectionProblem.linkFailure(error, isUSB: false, host: "studio-pc") }
        let off = UDPReceiver.waitingError(.posix(.ENETDOWN), status: .unsatisfied, reason: .notAvailable)
        XCTAssertEqual(off.kind, .pathUnavailable)
        XCTAssertTrue(off.pathUnsatisfied)
        XCTAssertEqual(wifi(off), .wifiOff)
        for code: POSIXErrorCode in [.EHOSTUNREACH, .ENETUNREACH] {
            for status: NWPath.Status? in [.satisfied, .requiresConnection, nil] {
                let waiting = UDPReceiver.waitingError(.posix(code), status: status, reason: .notAvailable)
                XCTAssertFalse(waiting.pathUnsatisfied, "\(code) \(String(describing: status))")
                XCTAssertNotEqual(wifi(waiting), .wifiOff, "\(code) \(String(describing: status))")
                XCTAssertEqual(wifi(waiting), .noNetwork, "unchanged: \(code) \(String(describing: status))")
            }
        }
        // Unsatisfied for a reason other than no network: not Wi-Fi off.
        XCTAssertFalse(UDPReceiver.waitingError(.posix(.ENETDOWN), status: .unsatisfied, reason: .wifiDenied).pathUnsatisfied)
        let denied = UDPReceiver.waitingError(.posix(.EPERM), status: .unsatisfied, reason: .localNetworkDenied)
        XCTAssertEqual(denied.kind, .localNetworkDenied)
        XCTAssertFalse(denied.pathUnsatisfied)
        XCTAssertEqual(wifi(denied), .localNetworkBlocked)
        // Over the cable it is always the cable.
        XCTAssertEqual(ConnectionProblem.linkFailure(off, isUSB: true, host: "USB"), .usbFailed)
    }

    func testGivingUpOnReconnectingKeepsASpecificLastFailure() {
        // A classified failure in the last attempt is more useful than
        // "Couldn't reconnect"; a PC that just never answered is not.
        for specific: ConnectionProblem in [.localNetworkBlocked, .noNetwork, .wifiOff, .badAddress("pc"), .usbFailed, .noPicture,
                                             .pcBusy, .pcEndedSession, .pcEndedSessionOnError] {
            XCTAssertEqual(ConnectionProblem.afterReconnecting(lastAttempt: specific), specific)
        }
        for generic: ConnectionProblem? in [nil, .noReply(usb: false), .reconnecting(attempt: 6, of: 6), .couldNotConnect] {
            XCTAssertEqual(ConnectionProblem.afterReconnecting(lastAttempt: generic), .reconnectFailed)
        }
    }

    /// Each goodbye the PC can send leaves its own problem. An error (the PC
    /// stopped hearing this iPad, as after a Wi-Fi stall) must not be taken
    /// for someone stopping the stream.
    func testEachGoodbyeFromThePCMapsToItsProblem() {
        let reasons = (0...UInt8.max).compactMap(ByeReason.init(rawValue:))
        XCTAssertEqual(reasons.count, 8, "a new goodbye reason needs its problem here")
        let expected: [ByeReason: ConnectionProblem] = [
            .userDisconnect: .pcEndedSession, .hostDisconnected: .pcEndedSession, .superseded: .pcEndedSession, .appBackground: .pcEndedSession,
            .error: .pcEndedSessionOnError, .hostShuttingDown: .pcUpdating(.reconnecting),
            .hostSleeping: .pcAsleep, .hostPoweringOff: .pcPoweringOff,
        ]
        for reason in reasons {
            XCTAssertEqual(ConnectionProblem.pcGoodbye(reason), expected[reason], "\(reason)")
        }
        for problem: ConnectionProblem in [.pcEndedSessionOnError, .pcAsleep, .pcPoweringOff] {
            XCTAssertEqual(problem.withoutReconnecting, problem)
            XCTAssertEqual(problem.afterTheCycle, problem)
        }
    }

    func testAnUpdateStaysTheReasonWhileThePCRestarts() {
        // Busy during the handoff and silence while Setup runs are the update.
        for attempt: ConnectionProblem in [.pcBusy, .noReply(usb: false), .pcEndedSession, .pcEndedSessionOnError] {
            XCTAssertEqual(ConnectionProblem.kept(.pcUpdating(.reconnecting), after: attempt), .pcUpdating(.reconnecting), "\(attempt)")
        }
        // Something the user must fix replaces it.
        XCTAssertEqual(ConnectionProblem.kept(.pcUpdating(.reconnecting), after: .localNetworkBlocked), .localNetworkBlocked)
        // Unchanged rules otherwise.
        XCTAssertEqual(ConnectionProblem.kept(nil, after: .pcBusy), .pcBusy)
        XCTAssertEqual(ConnectionProblem.kept(.usbFailed, after: .noReply(usb: false)), .usbFailed)
        XCTAssertEqual(ConnectionProblem.afterReconnecting(lastAttempt: .pcUpdating(.reconnecting)), .pcUpdating(.reconnecting))
    }

    func testAnUpdateSaysWhetherThisIPadStillReconnects() {
        // Auto-reconnect off: nothing reconnects by itself.
        XCTAssertEqual(ConnectionProblem.pcUpdating(.reconnecting).withoutReconnecting, .pcUpdating(.manual))
        // Every attempt ran out.
        XCTAssertEqual(ConnectionProblem.pcUpdating(.reconnecting).afterTheCycle, .pcUpdating(.notBack))
        // Other problems pass through both unchanged.
        XCTAssertEqual(ConnectionProblem.pcBusy.withoutReconnecting, .pcBusy)
        XCTAssertEqual(ConnectionProblem.reconnectFailed.afterTheCycle, .reconnectFailed)
        XCTAssertEqual(ConnectionProblem.lost(.pcStoppedResponding).withoutReconnecting, .lost(.pcStoppedResponding))
    }

    func testUSBStatusIsPlain() {
        XCTAssertTrue(USBStatusText.describe("USB: connected to Studio PC").contains("Studio PC"))
        for status in ["USB: off", "USB: waiting for a cable", "USB: disconnected", "USB: connecting", "USB: unavailable", "USB: connected to PC"] {
            XCTAssertFalse(USBStatusText.describe(status).hasPrefix("USB:"), status)
        }
    }

    /// The PC's last session said it can't reach Apple's USB service: the
    /// waiting status says why the cable won't connect. Other states don't
    /// change, and a cable session (which reaches it) clears the flag.
    func testUSBStatusSaysWhenThePCLacksAppleDevices() {
        XCTAssertNotEqual(USBStatusText.describe("USB: waiting for a cable", appleDevicesUnreachable: true),
                          USBStatusText.describe("USB: waiting for a cable"))
        for status in ["USB: off", "USB: disconnected", "USB: connecting", "USB: unavailable", "USB: connected to PC"] {
            XCTAssertEqual(USBStatusText.describe(status, appleDevicesUnreachable: true), USBStatusText.describe(status), status)
        }
    }

    /// A HELLO no one answered is a warning (a PC off, asleep or elsewhere)
    /// unless that PC answered at this address earlier in this launch.
    func testAnUnansweredHelloIsAnErrorOnlyWhereAPCAnsweredBefore() {
        let unanswered = ConnectionDebugState(host: "192.168.1.20", port: 9876, listenerReadyPort: 9877, helloAttempts: 4)
        XCTAssertEqual(unanswered.timeoutLevel(handshakeDone: false, answeredHereBefore: false), .warning)
        XCTAssertEqual(unanswered.timeoutLevel(handshakeDone: false, answeredHereBefore: true), .error)
        // Every other timeout stays an error.
        XCTAssertEqual(unanswered.timeoutLevel(handshakeDone: true, answeredHereBefore: false), .error)
        XCTAssertEqual(ConnectionDebugState(listenerReadyPort: nil).timeoutLevel(handshakeDone: false, answeredHereBefore: false), .error)
        var answered = unanswered
        answered.datagramsReceived = 3
        XCTAssertEqual(answered.timeoutLevel(handshakeDone: false, answeredHereBefore: false), .error)
    }
}

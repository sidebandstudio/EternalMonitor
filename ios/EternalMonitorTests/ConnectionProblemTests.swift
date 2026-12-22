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

    /// The PC's not-streaming answers, in plain words. None offers Try
    /// again: the iPad is already asking again by itself.
    func testNotStreamingAnswersSayWhatToDo() {
        typealias Wait = ConnectionProblem.StreamWait
        XCTAssertEqual(Wait(.stopped, reason: ""), .stopped)
        XCTAssertEqual(Wait(.restarting, reason: "ignored"), .restarting)
        XCTAssertEqual(Wait(.failed, reason: "encoder"), .failed("encoder"))
        for status: HelloStatus in [.ok, .busy, .versionUnsupported, .error, .unauthorized, .rateLimited] {
            XCTAssertNil(Wait(status, reason: ""), "\(status)")
        }
        XCTAssertEqual(ConnectionProblem.pcNotStreaming(.restarting).detail, "This \(DeviceNoun.current) connects as soon as it's back.")
        XCTAssertEqual(ConnectionProblem.pcNotStreaming(.failed("encoder")).detail,
            "Encoding the video kept failing. Click Start streaming in EternalMonitor on the PC to try again. "
                + "This \(DeviceNoun.current) connects as soon as it starts.")
        // Every token the PC sends has words here.
        for token in ["capture", "encoder", "transport", "secure_desktop", "display_changing", "no_display",
                      "unsupported_gpu", "too_many_capture_apps", "session_disconnected", "driver_not_responding"] {
            XCTAssertNotNil(Wait.failedReason(token), token)
        }
        for wait: Wait in [.stopped, .restarting, .failed("encoder")] {
            XCTAssertEqual(ConnectionProblem.pcNotStreaming(wait).actions, [])
        }
        // Only a PC that ran into errors offers Report this problem.
        XCTAssertFalse(ConnectionProblem.pcNotStreaming(.stopped).canReport)
        XCTAssertFalse(ConnectionProblem.pcNotStreaming(.restarting).canReport)
        XCTAssertTrue(ConnectionProblem.pcNotStreaming(.failed("")).canReport)
    }

    /// PCs on 0.3.1 and 0.3.2 answer but send no picture in Second screen
    /// mode. Keep both names for the workaround. A timeout alone doesn't
    /// establish which mode the PC was using.
    func testNoPictureSaysToMirrorTheScreen() {
        let detail = ConnectionProblem.noPicture.detail
        XCTAssertTrue(detail.hasPrefix("Open Stream in EternalMonitor on your PC."), detail)
        XCTAssertTrue(detail.contains("If you're using Second screen"), detail)
        XCTAssertTrue(detail.contains("already mirroring, click Restart on the Stream page"), detail)
        XCTAssertTrue(detail.contains("choose Mirror my screen") && detail.contains("Main display (mirror)"), detail)
        XCTAssertTrue(detail.contains("try again"), detail)
        XCTAssertEqual(ConnectionProblem.noPicture.actions, [.retry])
        XCTAssertTrue(ConnectionProblem.noPicture.canReport)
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

    func testAPCThatAnsweredInTheSeriesKeepsTheNoPictureMessage() {
        var streak = NoPictureStreak()
        let address = "192.168.1.1:9876"
        // Nothing answered yet: the usual messages.
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noReply(usb: false))
        XCTAssertEqual(streak.shown(.routerAddress, at: address), .routerAddress)
        streak.answered(by: "Desk PC", pairingToken: desk, at: address)
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noReply(usb: false),
            "a PC that answered but hasn't failed yet")
        streak.endedWithoutPicture()
        // Silent while EternalMonitor restarts on the PC that answered.
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noPicture)
        XCTAssertEqual(streak.shown(.routerAddress, at: address), .noPicture)
        // Try again keeps it: the PC still answered before.
        streak.restartCount()
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noPicture)
        // Something the user must fix still shows as itself.
        XCTAssertEqual(streak.shown(.receiverNotReady, at: address), .receiverNotReady)
        // Another address never answered.
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: "192.168.1.30:9876"), .noReply(usb: false))
        // The cable doesn't say which PC is on it, so a silent one keeps its own advice.
        XCTAssertEqual(streak.shown(.noReply(usb: true), at: nil), .noReply(usb: true))
        streak.answered(by: "Desk PC", pairingToken: desk, at: nil)
        streak.endedWithoutPicture()
        XCTAssertEqual(streak.shown(.noReply(usb: true), at: nil), .noReply(usb: true))
        // The same PC answering over the cable keeps where it answered over Wi-Fi.
        XCTAssertEqual(streak.address, address)
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noPicture)
        // Another PC answering ends the series.
        streak.answered(by: "Desk PC", pairingToken: studio, at: address)
        XCTAssertEqual(streak.shown(.noReply(usb: false), at: address), .noReply(usb: false))
    }

    func testAPairingCodeTypedAsTheAddressIsCaughtBeforeConnecting() {
        for typed in ["390756", "390 756", " 390756 "] {
            XCTAssertEqual(ConnectionProblem.typedAddress(typed), .pairingCodeAsAddress, typed)
        }
        for address in ["192.168.1.20", "studio-pc", "39075", "3907561", "10.0.0.1", "fe80::1", "12345a"] {
            XCTAssertNil(ConnectionProblem.typedAddress(address), address)
        }
        XCTAssertEqual(ConnectionProblem.pairingCodeAsAddress.actions, [])
        XCTAssertTrue(ConnectionProblem.pairingCodeAsAddress.detail.contains("192.168.1.20"))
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
        XCTAssertEqual(ConnectionProblem.routerAddress.actions, [.retry])
    }

    func testTheSupportLogSaysAnAcceptedSessionSentNoPicture() {
        let debug = ConnectionDebugState(host: "192.168.1.20", port: 9876, listenerReadyPort: 9877, helloAttempts: 1)
        let accepted = debug.timeoutSummary(handshakeDone: true)
        XCTAssertFalse(accepted.contains("no datagrams came back"), accepted)
        XCTAssertTrue(accepted.contains("Session accepted") && accepted.contains("no video"), accepted)
        XCTAssertTrue(debug.timeoutSummary(handshakeDone: false).contains("no datagrams came back"))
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
        XCTAssertEqual(ConnectionProblem.noNetwork.title, "This \(DeviceNoun.current) isn't connected to a network")
        XCTAssertEqual(ConnectionProblem.wifiOff.title, "Wi-Fi is off")
        XCTAssertTrue(ConnectionProblem.wifiOff.detail.contains("Turn on Wi-Fi"), ConnectionProblem.wifiOff.detail)
        // Unknown failures get general advice, never the raw error.
        let unknown = LinkError(.connectionFailed, "UDP socket failed: Address already in use", underlying: POSIXError(.EADDRINUSE))
        XCTAssertEqual(wifi(unknown), .couldNotConnect)
        XCTAssertFalse(ConnectionProblem.couldNotConnect.detail.contains("Address already in use"))
        // USB: a cable failure is never a Wi-Fi or DNS problem.
        let usbReset = LinkError(.receive, "USB receive failed: The operation couldn’t be completed. (Network.NWError error 54 - Connection reset by peer)",
            underlying: NWError.posix(.ECONNRESET))
        for error in [usbReset, noSuchRecord, LinkError(.timeout, "USB handshake timed out.")] {
            let problem = ConnectionProblem.linkFailure(error, isUSB: true, host: "USB")
            XCTAssertEqual(problem, .usbFailed, error.message)
        }
        let usb = ConnectionProblem.usbFailed
        XCTAssertTrue(usb.detail.contains("cable") && usb.detail.contains("Apple Devices"), usb.detail)
        XCTAssertFalse(usb.detail.contains("Wi-Fi"), usb.detail)
        XCTAssertEqual(usb.actions, [.retry])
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

    func testEveryProblemSaysWhatToDoWithoutTransportJargon() {
        let all: [ConnectionProblem] = [
            .noReply(usb: false), .noReply(usb: true), .noReplyAtNewAddress("192.0.2.31"), .noPicture, .receiverNotReady,
            .badAddress("pc"), .noNetwork, .wifiOff, .localNetworkBlocked, .couldNotConnect, .usbFailed, .lost(.pcStoppedResponding), .lost(.cableUnplugged),
            .lost(.usbTurnedOff), .reconnecting(attempt: 2, of: 6), .reconnectFailed, .pcEndedSession,
            .pcEndedSessionOnError, .pcAsleep, .pcPoweringOff, .pcBusy, .pairingCodeAsAddress, .routerAddress,
            .pcUpdating(.reconnecting), .pcUpdating(.manual), .pcUpdating(.notBack),
        ]
        for problem in all {
            XCTAssertFalse(problem.title.isEmpty)
            XCTAssertFalse(problem.detail.isEmpty)
            for jargon in ["HELLO", "datagram", "heartbeat", "host", "UDP", "VideoToolbox", "FramePacket", "NWError", "POSIX", "NoSuchRecord"] {
                XCTAssertFalse(problem.title.contains(jargon) || problem.detail.contains(jargon), "\(problem): \(jargon)")
            }
        }
        XCTAssertEqual(ConnectionProblem.noReply(usb: false).actions, [.retry])
        XCTAssertEqual(ConnectionProblem.localNetworkBlocked.actions, [.openSettings, .retry])
        XCTAssertEqual(ConnectionProblem.lost(.cableUnplugged).actions, [])
        XCTAssertTrue(ConnectionProblem.noReply(usb: false).detail.contains("Firewall"))
        XCTAssertTrue(ConnectionProblem.noReply(usb: true).detail.contains("Apple Devices"))
    }

    /// Each goodbye the PC can send leaves its own card. An error (the PC
    /// stopped hearing this iPad, as after a Wi-Fi stall) must not say that
    /// someone stopped the stream; the other reasons keep saying so.
    func testEachGoodbyeFromThePCMapsToItsProblemAndText() {
        let reasons = (0...UInt8.max).compactMap(ByeReason.init(rawValue:))
        XCTAssertEqual(reasons.count, 7, "a new goodbye reason needs its card here")
        let userAction = "Someone clicked Stop on the PC, changed a setting that restarts the stream, or closed EternalMonitor. "
            + "Try again when the PC says Ready for your iPad."
        let expected: [ByeReason: (ConnectionProblem, String)] = [
            .userDisconnect: (.pcEndedSession, userAction),
            .superseded: (.pcEndedSession, userAction),
            .appBackground: (.pcEndedSession, userAction),
            .error: (.pcEndedSessionOnError,
                     "The connection to your PC dropped, or the PC ran into a problem. Tap Try again to reconnect."),
            .hostShuttingDown: (.pcUpdating(.reconnecting),
                                "This \(DeviceNoun.current) reconnects when it's back. If it doesn't, check that EternalMonitor opened again on the PC, then try again."),
            .hostSleeping: (.pcAsleep, "Wake the PC, then tap Try again."),
            .hostPoweringOff: (.pcPoweringOff, "Tap Try again once the PC is on, someone has signed in, and EternalMonitor is open."),
        ]
        for reason in reasons {
            let problem = ConnectionProblem.pcGoodbye(reason)
            XCTAssertEqual(problem, expected[reason]?.0, "\(reason)")
            XCTAssertEqual(problem.detail, expected[reason]?.1, "\(reason)")
        }
        let error = ConnectionProblem.pcEndedSessionOnError
        // A PC that restarts by itself also says error: the title must be
        // true for a restart as well as a fault, and never blame the PC's user.
        XCTAssertEqual(error.title, "The connection to your PC ended")
        XCTAssertEqual(ConnectionProblem.pcEndedSession.title, "Your PC ended the session")
        XCTAssertFalse(error.detail.contains("Stop") || error.detail.contains("setting"), error.detail)
        XCTAssertEqual(error.actions, [.retry])
        XCTAssertTrue(error.canReport)
        XCTAssertEqual(error.withoutReconnecting, error)
        XCTAssertEqual(error.afterTheCycle, error)
        // The PC going down is something that happened, not a fault to report.
        for down: ConnectionProblem in [.pcAsleep, .pcPoweringOff] {
            XCTAssertEqual(down.actions, [.retry], "\(down)")
            XCTAssertFalse(down.canReport, "\(down)")
            XCTAssertEqual(down.withoutReconnecting, down)
            XCTAssertEqual(down.afterTheCycle, down)
        }
        XCTAssertEqual(ConnectionProblem.pcAsleep.title, "Your PC went to sleep")
        XCTAssertEqual(ConnectionProblem.pcPoweringOff.title, "Your PC is shutting down or signing out")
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
        XCTAssertEqual(ConnectionProblem.pcUpdating(.reconnecting).actions, [.retry])
    }

    func testTheUpdateMessagePromisesOnlyWhatWillHappen() {
        let reconnecting = ConnectionProblem.pcUpdating(.reconnecting)
        XCTAssertTrue(reconnecting.detail.contains("reconnects when it's back"), reconnecting.detail)
        // Auto-reconnect off: nothing reconnects by itself.
        let manual = reconnecting.withoutReconnecting
        XCTAssertEqual(manual, .pcUpdating(.manual))
        XCTAssertFalse(manual.detail.contains("reconnects"), manual.detail)
        XCTAssertTrue(manual.detail.contains("Try again") && manual.detail.contains("opened again"), manual.detail)
        XCTAssertEqual(manual.actions, [.retry])
        // Every attempt ran out.
        let notBack = reconnecting.afterTheCycle
        XCTAssertEqual(notBack, .pcUpdating(.notBack))
        XCTAssertFalse(notBack.detail.contains("reconnects"), notBack.detail)
        XCTAssertTrue(notBack.title.contains("hasn't come back"), notBack.title)
        XCTAssertEqual(notBack.actions, [.retry])
        // Other problems pass through both unchanged.
        XCTAssertEqual(ConnectionProblem.pcBusy.withoutReconnecting, .pcBusy)
        XCTAssertEqual(ConnectionProblem.reconnectFailed.afterTheCycle, .reconnectFailed)
        XCTAssertEqual(ConnectionProblem.lost(.pcStoppedResponding).withoutReconnecting, .lost(.pcStoppedResponding))
    }

    func testUSBCardTextIsPlain() {
        XCTAssertEqual(USBStatusText.describe("USB: off"), "Off. Turn on to connect with a cable.")
        XCTAssertEqual(USBStatusText.describe("USB: connected to Studio PC"), "Connected to Studio PC over the cable.")
        XCTAssertTrue(USBStatusText.describe("USB: waiting for a cable").contains("Apple Devices"))
        XCTAssertTrue(USBStatusText.describe("USB: disconnected").contains("Connect USB"))
        for status in ["USB: off", "USB: waiting for a cable", "USB: disconnected", "USB: connecting", "USB: unavailable", "USB: connected to PC"] {
            XCTAssertFalse(USBStatusText.describe(status).hasPrefix("USB:"), status)
        }
    }

    /// The PC's last session said it can't reach Apple's USB service: the
    /// waiting card says why the cable won't connect. Other states don't
    /// change, and a cable session (which reaches it) clears the flag.
    func testUSBCardSaysWhenThePCLacksAppleDevices() {
        let waiting = USBStatusText.describe("USB: waiting for a cable", appleDevicesUnreachable: true)
        XCTAssertEqual(waiting, "Last time this \(DeviceNoun.current) connected, your PC couldn't reach Apple Devices. If the cable doesn't connect, "
            + "open Apple Devices on the PC, or install it from the Microsoft Store. Wi-Fi still works.")
        XCTAssertNotEqual(waiting, USBStatusText.describe("USB: waiting for a cable"))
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

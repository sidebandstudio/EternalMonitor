import Foundation
import os

/// The client side of the protocol-v2 control plane, sharing the media socket.
/// Owns the HELLO2 handshake (retry until acked), periodic receiver reports
/// (which double as the client's liveness signal), keyframe requests, and BYE.
///
/// Threading: all state lives on `queue`; inbound datagrams are handed over
/// via `handleControl`, callbacks fire on `queue` — the ConnectionManager hops
/// to the MainActor itself.
final class ControlChannel {
    struct SessionInfo {
        let sessionId: UInt32
        let hostName: String
        let heartbeatIntervalMs: UInt16
        let reportIntervalMs: UInt16
        let livenessTimeoutMs: UInt16
        let streamConfig: StreamConfig
        /// Followed through the session with `Heartbeat.hostCaps`.
        var hostCaps: UInt16
        var more: UInt32 = 0
        var authToken: Data
    }

    var onSessionEstablished: ((SessionInfo) -> Void)?
    var onRejected: ((HelloStatus) -> Void)?
    /// The PC answered that it isn't streaming, with its reason token. The
    /// same HELLO2 keeps going out slowly and connects once the PC streams.
    var onPCNotStreaming: ((HelloStatus, String) -> Void)?
    /// The last refusal's version mismatch, if any. Read inside `onRejected`.
    private(set) var lastMismatch: VersionMismatch?
    /// The name of the PC that turned this iPad down, if it gave one.
    private(set) var refusedBy = ""
    /// HELLO2 went unanswered for the whole retry budget.
    var onHandshakeTimeout: (() -> Void)?
    var onHelloAttempt: ((Int, Int) -> Void)?
    var onHeartbeat: ((Heartbeat) -> Void)?
    /// Out-of-band stream-parameter change (bitrate, codec, resolution).
    var onStreamConfig: ((StreamConfig) -> Void)?
    var onBye: ((ByeReason) -> Void)?
    /// How the screen is, from a PC with `HelloAck.hostCapScreenControls`,
    /// and the message's number.
    var onScreenState: ((ScreenState, UInt32) -> Void)?
    /// The PC wants some of this device's settings changed.
    var onDeviceAsk: ((DeviceAsk) -> Void)?
    /// A message about the buttons, from a PC with `HelloAck.hostCapDeck`.
    var onDeck: ((Data) -> Void)?
    /// What the computer is called, when the session starts and with every
    /// heartbeat.
    var onComputer: ((WireComputer) -> Void)?
    var onDiagnostic: ((String) -> Void)?
    /// Snapshot provider for periodic receiver reports.
    var reportProvider: (() -> ReceiverReport)?
    /// Takes the PC's pointer when the PC sends it apart from the video.
    var pointer: PointerOverlay?

    private let queue: DispatchQueue
    private let send: (Data) -> Void

    private var sessionId: UInt32 = 0
    private var hostCaps: UInt16 = 0
    /// As `HelloAck.more`, followed like `hostCaps`.
    private var more: UInt32 = 0
    private var msgSeq: UInt32 = 0
    private var clientNonce: UInt32 = 0
    /// The latest HELLO2's nonce, kept after its answer.
    private var lastHelloNonce: UInt32 = 0
    private var helloBytes = Data()
    private var helloTemplate: Hello2?
    private(set) var retriedWithCode = false
    private var helloAttempts = 0
    /// The PC said it isn't streaming: keep asking, without a retry budget.
    private var waitingForStream = false
    private var helloTimer: DispatchSourceTimer?
    private var reportTimer: DispatchSourceTimer?
    private var pingTimer: DispatchSourceTimer?
    private var burstPingsRemaining = 0
    private var estimator = ClockEstimator()
    private var talk = TalkEnd()
    private var talkTimer: DispatchWorkItem?

    /// Client clock (µs) of the last host heartbeat; 0 = none yet. Read by the
    /// ConnectionManager's watchdog.
    let lastHeartbeatAtUs = OSAllocatedUnfairLock<UInt64>(initialState: 0)
    /// Latest clock-sync results for latency math and the HUD.
    let clockSnapshot = OSAllocatedUnfairLock<ClockSnapshot>(initialState: ClockSnapshot())

    struct ClockSnapshot {
        var offsetUs: Int64?
        var rttUs: UInt64?
        /// The last round trip alone, however long it was.
        var lastRttUs: UInt64?
        /// When the oldest question without an answer went out.
        var askedUs: UInt64?

        /// How long the host's answers take now.
        func answersAfterMs(nowUs: UInt64) -> Double {
            let waiting = askedUs.map { nowUs > $0 ? nowUs - $0 : 0 } ?? 0
            return Double(max(lastRttUs ?? 0, waiting)) / 1000
        }
    }

    /// Monotonic client clock in microseconds (same domain as CACurrentMediaTime).
    static func clientNowUs() -> UInt64 {
        clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1000
    }

    private static let maxHelloAttempts = 8
    private static let helloRetryMs = 250
    /// How often to ask a PC that answered it isn't streaming. A restart
    /// takes a second or so; Start takes someone at the PC.
    static let restartingRetryMs = 1000
    static let stoppedRetryMs = 2000
    private static let pingIntervalMs = 2000
    private static let pingBurstCount = 5
    private static let pingBurstSpacingMs = 200
    /// The host grants one keyframe per 500 ms, besides one for each loss
    /// after a recovery (`sendKeyframeRequest`), and ignores the rest. A WiFi
    /// stall can damage many frames at once; ask once for all of them.
    static let keyframeRequestSpacingUs: UInt64 = 500_000

    private let nowUs: () -> UInt64
    private var lastKeyframeRequestUs: UInt64?
    private var resumedStall: UUID?
    /// A keyframe was assembled since the last keyframe request went out.
    private var keyframeSinceRequest = false
    // A whole keyframe proves the path can carry video. Decoding and the
    // main actor may both be behind the receive queue during a cold start.
    private let receivedKeyframe = OSAllocatedUnfairLock(initialState: false)
    var hasAssembledKeyframe: Bool { receivedKeyframe.withLock { $0 } }

    init(queue: DispatchQueue, nowUs: @escaping () -> UInt64 = ControlChannel.clientNowUs,
         send: @escaping (Data) -> Void) {
        self.queue = queue
        self.nowUs = nowUs
        self.send = send
    }

    var currentSessionId: UInt32 {
        queue.sync { sessionId }
    }

    /// The latest HELLO2's nonce, for the attempt's summary, after whatever
    /// is already queued (a pairing retry mints a new one); 0 before one.
    var helloNonce: UInt32 {
        queue.sync { lastHelloNonce }
    }

    // MARK: - Handshake

    struct ClientIdentity {
        var deviceName: String
        var screenPxW: UInt16
        var screenPxH: UInt16
        var screenPtW: UInt16
        var screenPtH: UInt16
        var refreshHz: UInt8
        var decoderCaps: UInt16 = Hello2.capDecodeH264
        var featureCaps: UInt16 = 0
        var deviceId: UInt64 = 0
        var preferredFPS: UInt8 = 0
        var authToken = Data(repeating: 0, count: 16)
        var pairingCode: UInt32 = 0
    }

    /// Begin the HELLO2 retry loop. Zero requests media on the same return
    /// path as the handshake. A separate listener can supply its own port.
    func startHandshake(listenPort: UInt16, identity: ClientIdentity) {
        queue.async { [self] in
            sessionId = 0
            (hostCaps, more) = (0, 0)
            msgSeq = 0
            helloAttempts = 0
            waitingForStream = false
            clientNonce = UInt32.random(in: 1...UInt32.max)
            lastHelloNonce = clientNonce
            let hello = Hello2(
                clientNonce: clientNonce,
                listenPort: listenPort,
                decoderCaps: identity.decoderCaps,
                featureCaps: identity.featureCaps,
                screenPxW: identity.screenPxW,
                screenPxH: identity.screenPxH,
                screenPtW: identity.screenPtW,
                screenPtH: identity.screenPtH,
                refreshHz: identity.refreshHz,
                deviceName: identity.deviceName,
                deviceId: identity.deviceId,
                preferredFPS: identity.preferredFPS,
                authToken: identity.authToken,
                pairingCode: identity.pairingCode
            )
            helloTemplate = hello
            helloBytes = Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(hello))

            startHelloTimer()
        }
    }

    /// Retry on the same socket with a fresh nonce. A rejected attempt's
    /// delayed ACK cannot dismiss or accept the next code submission.
    func retryPairing(code: UInt32) {
        queue.async { [self] in
            guard sessionId == 0, var hello = helloTemplate else { return }
            clientNonce = UInt32.random(in: 1...UInt32.max)
            lastHelloNonce = clientNonce
            hello.clientNonce = clientNonce
            hello.authToken = Data(repeating: 0, count: 16)
            hello.pairingCode = code
            retriedWithCode = true
            helloTemplate = hello
            helloAttempts = 0
            waitingForStream = false
            helloBytes = Wire.encodeControl(sessionId: 0, msgSeq: 1, message: .hello2(hello))
            startHelloTimer()
        }
    }

    private func startHelloTimer(everyMs: Int = ControlChannel.helloRetryMs, firstAfterMs: Int = 0) {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + .milliseconds(firstAfterMs), repeating: .milliseconds(everyMs))
        timer.setEventHandler { [weak self] in self?.helloTick() }
        helloTimer?.cancel()
        helloTimer = timer
        timer.resume()
    }

    private func helloTick() {
        guard sessionId == 0 else {
            helloTimer?.cancel()
            helloTimer = nil
            return
        }
        if waitingForStream {
            send(helloBytes)
            return
        }
        helloAttempts += 1
        if helloAttempts > Self.maxHelloAttempts {
            helloTimer?.cancel()
            helloTimer = nil
            onDiagnostic?("HELLO2 unanswered after \(Self.maxHelloAttempts) attempts")
            onHandshakeTimeout?()
            return
        }
        onHelloAttempt?(helloAttempts, Self.maxHelloAttempts)
        send(helloBytes)
    }

    // MARK: - Inbound

    /// Called on `queue` with a datagram already classified as control.
    func handleControl(_ datagram: Data) {
        guard let (header, message) = Wire.parseControl(datagram) else {
            onDiagnostic?("Dropped malformed control datagram (\(datagram.count) bytes)")
            return
        }

        switch message {
        case .helloAck(let ack):
            handleAck(ack)
        case .heartbeat(let heartbeat):
            guard header.sessionId == sessionId, sessionId != 0 else { return }
            lastHeartbeatAtUs.withLock { $0 = Self.clientNowUs() }
            if let caps = heartbeat.hostCaps { (hostCaps, more) = (caps, heartbeat.more) }
            onHeartbeat?(heartbeat)
        case .bye(let reason):
            guard header.sessionId == sessionId, sessionId != 0 else { return }
            onBye?(reason)
        case .pong(let pong):
            guard header.sessionId == sessionId, sessionId != 0 else { return }
            let t4 = Self.clientNowUs()
            estimator.addExchange(t1: pong.t1Us, t2: pong.t2Us, t3: pong.t3Us, t4: t4)
            clockSnapshot.withLock {
                let open = $0.askedUs.flatMap { $0 > pong.t1Us ? $0 : nil }
                $0 = ClockSnapshot(offsetUs: estimator.offsetUs, rttUs: estimator.rttUs,
                                   lastRttUs: t4 > pong.t1Us ? t4 - pong.t1Us : 0, askedUs: open)
            }
        case .streamConfig(let config):
            // The host sends this the moment the stream changes (an ABR step,
            // a codec switch) so the UI doesn't wait up to a heartbeat to
            // catch up. Dropping it made the host's immediate notify dead
            // traffic.
            guard header.sessionId == sessionId, sessionId != 0 else { return }
            onStreamConfig?(config)
        case .pointerShape(let chunk):
            guard header.sessionId == sessionId, sessionId != 0,
                  hostCaps & HelloAck.hostCapPointer != 0 else { return }
            pointer?.handle(chunk)
        case .pointerState(let state):
            guard header.sessionId == sessionId, sessionId != 0,
                  hostCaps & HelloAck.hostCapPointer != 0 else { return }
            pointer?.handle(state, msgSeq: header.msgSeq)
        case .screenState(let state):
            guard header.sessionId == sessionId, sessionId != 0,
                  hostCaps & HelloAck.hostCapScreenControls != 0 else { return }
            onScreenState?(state, header.msgSeq)
        case .deviceAsk(let ask):
            guard header.sessionId == sessionId, sessionId != 0,
                  hostCaps & HelloAck.hostCapDeviceSettings != 0 else { return }
            onDeviceAsk?(ask)
        case .talk(let heard):
            guard header.sessionId == sessionId, sessionId != 0,
                  hostCaps & HelloAck.hostCapDeck != 0 else { return }
            let messages = talk.hear(heard, at: Self.uptime)
            sendTalk()
            for message in messages { onDeck?(message) }
        case .computer(let computer):
            guard header.sessionId == sessionId, sessionId != 0 else { return }
            onComputer?(computer)
        default:
            break
        }
    }

    private func handleAck(_ ack: HelloAck) {
        guard clientNonce != 0, ack.clientNonce == clientNonce else {
            onDiagnostic?("Ignored HELLO_ACK for a stale nonce")
            return
        }
        helloTimer?.cancel()
        helloTimer = nil

        if ack.status.pcNotStreaming {
            // The nonce outlives the wait, so a late or reordered copy can
            // come after the OK. The session is up: it means nothing now.
            guard sessionId == 0 else {
                onDiagnostic?("Ignored a late HELLO_ACK (\(ack.status)) for a session already established")
                return
            }
            // Same nonce: the PC answers this HELLO2 with a session once it streams.
            if !waitingForStream { onDiagnostic?("PC answered that it isn't streaming (\(ack.status))") }
            waitingForStream = true
            let everyMs = ack.status == .restarting ? Self.restartingRetryMs : Self.stoppedRetryMs
            startHelloTimer(everyMs: everyMs, firstAfterMs: everyMs)
            onPCNotStreaming?(ack.status, ack.reason)
            return
        }
        waitingForStream = false

        guard ack.status == .ok else {
            clientNonce = 0
            lastMismatch = helloTemplate.flatMap {
                VersionMismatch.classify(hostProtocol: ack.acceptedVersion, iPadMin: $0.protoMin, iPadMax: $0.protoMax)
            }
            refusedBy = ack.hostName
            onRejected?(ack.status)
            return
        }
        guard sessionId == 0 else { return } // duplicate ack retransmit
        if ack.hostCaps & HelloAck.hostCapTablet != 0 {
            let offered = helloTemplate?.featureCaps ?? 0
            // The PC still advertises its tablet mode when we ask for just the buttons.
            let onlyDeck = offered & Hello2.featureOnlyDeck != 0 && ack.hostCaps & HelloAck.hostCapDeck != 0
            let tablet = offered & Hello2.featureTablet != 0 && offered & Hello2.featureWantsInput != 0
            guard onlyDeck || tablet else {
                clientNonce = 0
                onRejected?(.tabletNeedsInput)
                return
            }
            pointer = nil
        }

        sessionId = ack.sessionId
        (hostCaps, more) = (ack.hostCaps, ack.more)
        talk = TalkEnd()
        pointer?.reset()
        SupportDiagnostics.notePCName(ack.hostName)
        onDiagnostic?("Session \(ack.sessionId) established with \(ack.hostName)")
        lastHeartbeatAtUs.withLock { $0 = Self.clientNowUs() }
        startReportTimer(intervalMs: max(ack.reportIntervalMs, 100))
        startPinging()
        onSessionEstablished?(SessionInfo(
            sessionId: ack.sessionId,
            hostName: ack.hostName,
            heartbeatIntervalMs: ack.heartbeatIntervalMs,
            reportIntervalMs: ack.reportIntervalMs,
            livenessTimeoutMs: ack.livenessTimeoutMs,
            streamConfig: ack.streamConfig,
            hostCaps: ack.hostCaps,
            more: ack.more,
            authToken: ack.authToken
        ))
    }

    // MARK: - Outbound

    func sendNack(_ nack: Nack) {
        queue.async { [self] in
            guard sessionId != 0, hostCaps & HelloAck.hostCapNack != 0, nack.isValid else { return }
            sendMessage(.nack(nack))
        }
    }

    func sendScreenAsk(_ ask: ScreenAsk) {
        queue.async { [self] in
            guard sessionId != 0, hostCaps & HelloAck.hostCapScreenControls != 0 else { return }
            sendMessage(.screenAsk(ask))
        }
    }

    func sendDeviceState(_ state: DeviceState) {
        queue.async { [self] in
            guard sessionId != 0, hostCaps & HelloAck.hostCapDeviceSettings != 0 else { return }
            sendMessage(.deviceState(state))
        }
    }

    /// Says something about the buttons. It arrives once, or never if the
    /// session ends first.
    func sendDeck(_ message: Data) {
        queue.async { [self] in
            guard sessionId != 0, hostCaps & HelloAck.hostCapDeck != 0 else { return }
            talk.say(message, at: Self.uptime)
            sendTalk()
        }
    }

    /// The PC goes on with a new session, where nothing was said yet. On the
    /// channel's queue.
    func startTalkOver() {
        talkTimer?.cancel()
        talkTimer = nil
        talk = TalkEnd()
    }

    private static var uptime: TimeInterval { Double(clientNowUs()) / 1_000_000 }

    /// Sends what is due, and comes back for the rest.
    private func sendTalk() {
        guard sessionId != 0 else { return }
        while let next = talk.next(at: Self.uptime) { sendMessage(.talk(next)) }
        talkTimer?.cancel()
        talkTimer = talk.due.map { due in
            let timer = DispatchWorkItem { [weak self] in self?.sendTalk() }
            queue.asyncAfter(deadline: .now() + max(0, due - Self.uptime), execute: timer)
            return timer
        }
    }

    private func startReportTimer(intervalMs: UInt16) {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(
            deadline: .now() + .milliseconds(Int(intervalMs)),
            repeating: .milliseconds(Int(intervalMs))
        )
        timer.setEventHandler { [weak self] in
            guard let self, self.sessionId != 0 else { return }
            let report = self.reportProvider?() ?? ReceiverReport()
            self.sendMessage(.receiverReport(report))
        }
        reportTimer?.cancel()
        reportTimer = timer
        timer.resume()
    }

    /// A keyframe arrived whole: the next frame lost is a new loss.
    func noteKeyframeAssembled() {
        receivedKeyframe.withLock { $0 = true }
        queue.async { [self] in keyframeSinceRequest = true }
    }

    /// `maxMediaDgram` asks the PC for media datagrams no larger, for the
    /// rest of the session; only a PC with `HelloAck.hostCapMediaSize` gets it.
    func sendKeyframeRequest(streamEpoch: UInt32, lastCompleteSeq: UInt32, reason: KeyframeReason,
                             maxMediaDgram: UInt16 = 0, afterStall: UUID? = nil) {
        queue.async { [self] in
            guard sessionId != 0 else { return }
            if let afterStall, afterStall == resumedStall { return }
            let now = nowUs()
            // Startup comes at most every 2 s, while no frame completes. The
            // dropped frames' own requests then keep the spacing busy, and
            // would always hide it from the PC's log.
            let spaced = reason == .startup
                || lastKeyframeRequestUs.map { now &- $0 >= Self.keyframeRequestSpacingUs } ?? true
            // A frame lost after a keyframe arrived is a new loss, which a PC
            // with `hostCapKeyframePerLoss` answers at once when the request
            // names a frame from that keyframe on; only GapLoss names one. It
            // goes once per keyframe and leaves the spacing as it was. An
            // older PC moves its 500 ms window for any grant, so it isn't
            // asked early.
            let newLoss = reason == .gapLoss && keyframeSinceRequest
                && hostCaps & HelloAck.hostCapKeyframePerLoss != 0
            guard spaced || newLoss else { return }
            // A decoder retry just before the five-second deadline can
            // take this slot. Count the hold only once its resume gets out.
            if let afterStall { resumedStall = afterStall }
            let maxMediaDgram = hostCaps & HelloAck.hostCapMediaSize != 0 ? maxMediaDgram : 0
            if spaced { lastKeyframeRequestUs = now }
            keyframeSinceRequest = false
            onDiagnostic?("Requesting keyframe (\(reason))" + (maxMediaDgram == 0 ? "" : " with media datagrams up to \(maxMediaDgram) bytes"))
            sendMessage(.keyframeRequest(KeyframeRequest(
                streamEpoch: streamEpoch,
                lastCompleteSeq: lastCompleteSeq,
                reason: reason,
                maxMediaDgram: maxMediaDgram
            )))
        }
    }

    /// Fire-and-forget goodbye, sent a few times for loss tolerance.
    /// Say goodbye so the host stops streaming at once instead of waiting out
    /// its liveness timeout.
    ///
    /// The first copy goes out SYNCHRONOUSLY. Callers tear the socket down on
    /// the very next line, so anything merely enqueued here was still sitting
    /// on the queue when the connection was cancelled — the host saw no BYE,
    /// kept sending into a dead peer for the full three seconds, held the
    /// virtual display up for the same three seconds, and answered an
    /// immediate reconnect with "busy".
    func sendBye(_ reason: ByeReason) {
        queue.sync { [self] in
            guard sessionId != 0 else { return }
            // Every copy goes out now, before the caller stops this channel
            // and the link. Copies delayed by 50 and 100 ms never left:
            // stop() clears the session first, so a single datagram had to
            // survive a busy host, and backgrounding the app could lose it.
            for _ in 0..<Self.byeCopies { sendMessage(.bye(reason)) }
        }
    }

    /// One BYE plus two for loss tolerance.
    static let byeCopies = 3

    private func startPinging() {
        burstPingsRemaining = Self.pingBurstCount
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: .milliseconds(Self.pingBurstSpacingMs))
        timer.setEventHandler { [weak self] in self?.pingTick() }
        pingTimer?.cancel()
        pingTimer = timer
        timer.resume()
    }

    private func pingTick() {
        guard sessionId != 0 else { return }
        let now = Self.clientNowUs()
        clockSnapshot.withLock { if $0.askedUs == nil { $0.askedUs = now } }
        sendMessage(.ping(WirePing(t1Us: now)))
        if burstPingsRemaining > 0 {
            burstPingsRemaining -= 1
            if burstPingsRemaining == 0 {
                // Burst done: settle into the steady cadence.
                pingTimer?.schedule(
                    deadline: .now() + .milliseconds(Self.pingIntervalMs),
                    repeating: .milliseconds(Self.pingIntervalMs)
                )
            }
        }
    }

    func stop() {
        queue.async { [self] in
            helloTimer?.cancel()
            helloTimer = nil
            reportTimer?.cancel()
            reportTimer = nil
            pingTimer?.cancel()
            pingTimer = nil
            talkTimer?.cancel()
            talkTimer = nil
            helloTemplate = nil
            helloBytes = Data()
            clientNonce = 0
            waitingForStream = false
            sessionId = 0
            hostCaps = 0
            estimator.reset()
            lastHeartbeatAtUs.withLock { $0 = 0 }
            receivedKeyframe.withLock { $0 = false }
            clockSnapshot.withLock { $0 = ClockSnapshot() }
        }
    }

    /// Fire-and-forget input relay event. Hot path (up to ~240 Hz while
    /// dragging) — no logging, silently dropped before the session is up.
    func sendInput(_ event: WireInputEvent) {
        sendInputs([event])
    }

    /// Keep a coalesced Pencil sample batch in order through one queue hop.
    func sendInputs(_ events: [WireInputEvent]) {
        queue.async { [self] in
            guard sessionId != 0 else { return }
            for event in events {
                if event.inputVer == 2 && self.hostCaps & HelloAck.hostCapPen == 0 { continue }
                // Only key and text events need a keyboard. Kind 6 is
                // absolute mouse hover, including the Pencil fallback.
                if (event.kind == 4 || event.kind == 5) && hostCaps & HelloAck.hostCapKeyboard == 0 { continue }
                sendMessage(.inputEvent(event))
            }
        }
    }

    /// How the fingers are, `copies` times. As hot as `sendInputs`.
    func sendFingers(_ fingers: Fingers, copies: Int) {
        queue.async { [self] in
            guard sessionId != 0, more & HelloAck.moreTouch != 0 else { return }
            for _ in 0..<copies { sendMessage(.fingers(fingers)) }
        }
    }

    private func sendMessage(_ message: ControlMessage) {
        msgSeq &+= 1
        send(Wire.encodeControl(sessionId: sessionId, msgSeq: msgSeq, message: message))
    }
}

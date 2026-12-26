import Foundation
import VideoToolbox
import CoreMedia
import os

/// Verbose per-frame decode logging. Off by default — these prints run on the decode hot path
/// (every submitted access unit and every decoded frame) and cause noticeable jank at 60 fps.
/// Flip to `true` only when debugging the decode pipeline.
private let verboseDecodeLogging = false

/// H.264 hardware decoder using VideoToolbox.
/// Parses NAL units, extracts SPS/PPS, converts Annex B → AVCC, decodes to CVPixelBuffer (NV12).
///
/// Session lifecycle: ONE `VTDecompressionSession` per format description. When new SPS/PPS
/// arrive, an unchanged format is ignored, a compatible change is adopted in place
/// (`VTDecompressionSessionCanAcceptFormatDescription`), and only a genuinely incompatible
/// change tears the session down. The old per-IDR session recreation (the "AMD recovery
/// hammer") is gone — the host prepends fresh SPS/PPS on every IDR, so the format-change
/// path covers resync without rebuilding the hardware decoder twice a second.
final class VideoDecoder {
    /// `sequence` numbers the frame's submission: later submissions, in this
    /// or any later decoder, have higher numbers. Asynchronous output carries
    /// no promised order, so output can arrive after a newer frame's;
    /// `FrameSlot` refuses it.
    var onFrameDecoded: ((_ pixelBuffer: CVPixelBuffer, _ timestampUs: UInt64, _ sequence: UInt64) -> Void)?
    #if DEBUG
    /// Tests: given each frame's timestamp and output, which it must call
    /// exactly once, from any thread, to delay output as VideoToolbox may.
    var outputGate: ((_ timestampUs: UInt64, _ output: @escaping () -> Void) -> Void)?
    #endif
    var onEvent: ((String) -> Void)?
    /// Failures, which the owner logs once as errors. Without an owner they
    /// go to the support log directly. Both used to log each one, so every
    /// failure appeared twice.
    var onFailure: ((String) -> Void)?

    private func reportFailure(_ message: String) {
        if let onFailure { onFailure(message) } else { SupportDiagnostics.shared.record("error", "decode", message) }
    }
    /// The decoder cannot make progress until the next keyframe (session died, decode error).
    /// Protocol v2 turns this into a keyframe request to the host.
    var onNeedsKeyframe: (() -> Void)?
    /// The picture has been held `restartStreamAfterUs` with no keyframe
    /// decoded: ask the host to restart the stream. Repeats at each retry, as
    /// a request can be lost or coalesced like any other.
    var onRestartStream: (() -> Void)?
    /// The picture has been held `reconnectAfterUs`: this session can't recover.
    var onStalled: (() -> Void)?

    /// Which bitstream the host is sending. Sniffed from the NAL units
    /// themselves (an HEVC VPS or an H.264 SPS in a keyframe) because the
    /// host switches codecs via a live encoder reopen — the bitstream is the
    /// authority, not the last STREAM_CONFIG to arrive.
    enum StreamCodec { case h264, hevc }

    private var formatDescription: CMVideoFormatDescription?
    /// An older PC's colours: BT.601, whatever its stream says.
    private var isAlwaysBT601 = false
    private var decompressionSession: VTDecompressionSession?
    private var codec: StreamCodec = .h264
    private var vps: Data?
    private var sps: Data?
    private var pps: Data?
    private var loggedPacketizations = Set<String>()
    private var loggedNALTypes = Set<UInt8>()
    private var hasLoggedEmptyPayload = false
    private var hasLoggedFirstPacketPrefix = false
    private var hasLoggedFirstNALPrefix = false
    private var hasLoggedFirstPacketHex = false
    private var waitingForSyncSample = true
    /// Callbacks from before the latest sync sample or session cannot undo recovery.
    private var recoveryGeneration: UInt64 = 0
    private var isShutdown = false
    private var packetLogCounter: UInt64 = 0
    /// When the decoder last asked for a keyframe while holding the picture.
    private var lastKeyframeRequestUs: UInt64 = 0
    /// The last clean picture stays on screen from `start` until a frame
    /// decodes again. Only a frame submitted after the keyframe that ends the
    /// hold (`resumeGeneration`) counts: one already in flight, or a keyframe
    /// that fails to decode, is no progress. `nil` while decoding normally and
    /// before the first keyframe of a session.
    private struct Hold {
        var start: UInt64
        var resumeGeneration: UInt64?
        var restartedStream = false
        var reportedStall = false
    }
    private let hold = OSAllocatedUnfairLock<Hold?>(initialState: nil)
    /// When the decoder last put out a picture.
    private let lastDecodedUs = OSAllocatedUnfairLock<UInt64?>(initialState: nil)

    /// What started a hold, for the one line it logs.
    private enum HoldCause {
        /// The reference-continuity check turned a picture down.
        case continuity(ReferenceContinuity.Loss?)
        /// VideoToolbox refused a picture, at submission or in its output.
        case decodeError(stage: String, status: OSStatus, keyframe: Bool)
        /// A decoder session for new parameter sets didn't open.
        case sessionFailed(OSStatus)
        /// A new decoder session opened mid-stream, for new parameter sets,
        /// and waits for its keyframe.
        case sessionReplaced

        var fields: String {
            switch self {
            case .continuity(.frameSeqGap(let previous, _)?):
                return "reason=frame_seq_gap previous_seq=\(previous)"
            case .continuity(.streamRestarted(let previousEpoch, let epoch, let previousSeq, _)?):
                return "reason=stream_restarted previous_epoch=\(previousEpoch) epoch=\(epoch) previous_seq=\(previousSeq)"
            case .continuity(.frameNumJump(let expected, let got)?):
                return "reason=frame_num_jump expected_frame_num=\(expected) frame_num=\(got)"
            case .continuity(.pocStep(let expected, let got)?):
                return "reason=poc_step expected_step=\(expected) step=\(got)"
            case .continuity(nil):
                return "reason=continuity"
            case .decodeError(let stage, let status, let keyframe):
                return "reason=decode_error stage=\(stage) status=\(status) keyframe=\(keyframe)"
            case .sessionFailed(let status):
                return "reason=decoder_session_failed status=\(status)"
            case .sessionReplaced:
                return "reason=decoder_session_replaced"
            }
        }
    }
    private var recoveryTimer: DispatchSourceTimer?
    private let nowUs: () -> UInt64
    /// Whether each picture follows a lost reference picture.
    private var continuity = ReferenceContinuity()
    /// Session creation attempts that failed since a session last opened.
    private var failedSessionAttempts = 0
    /// Access units dropped while no session is ready: the first is logged,
    /// then a count at most every `notReadyLogIntervalUs`.
    private var notReadyDrops = 0
    private var lastNotReadyLogUs: UInt64?
    static let notReadyLogIntervalUs: UInt64 = 5_000_000

    typealias SessionFactory = (CMVideoFormatDescription, CFDictionary, CFDictionary) -> (OSStatus, VTDecompressionSession?)
    private let makeSession: SessionFactory

    /// While the picture is held: a request can be lost on Wi-Fi as easily as
    /// the frame it replaces, so one is sent again this often, on a timer, as
    /// the stream may also have gone silent. The host grants one request per
    /// 500 ms (`KEYFRAME_REQUEST_MIN_INTERVAL`); the timer's 100 ms tick sends
    /// the retry 600-700 ms after the last, so network jitter can't move one
    /// inside that window.
    static let keyframeRetryUs: UInt64 = 600_000
    /// Then the decoder session is rebuilt and the host asked to restart.
    static let restartStreamAfterUs: UInt64 = 2_000_000
    /// Then the connection is rebuilt.
    static let reconnectAfterUs: UInt64 = 5_000_000
    /// A hold this long shows Restoring the picture and is logged.
    static let showRestoringAfterUs: UInt64 = 1_000_000

    /// `runsRecoveryTimer` false: tests drive the timer with `runRecoveryTick`.
    init(nowUs: @escaping () -> UInt64 = ControlChannel.clientNowUs, makeSession: SessionFactory? = nil,
         runsRecoveryTimer: Bool = true) {
        self.nowUs = nowUs
        self.makeSession = makeSession ?? { format, specification, attributes in
            var session: VTDecompressionSession?
            let status = VTDecompressionSessionCreate(
                allocator: kCFAllocatorDefault,
                formatDescription: format,
                decoderSpecification: specification,
                imageBufferAttributes: attributes,
                outputCallback: nil,
                decompressionSessionOut: &session
            )
            return (status, session)
        }
        guard runsRecoveryTimer else { return }
        let timer = DispatchSource.makeTimerSource(queue: decodeQueue)
        timer.schedule(deadline: .now() + .milliseconds(100), repeating: .milliseconds(100), leeway: .milliseconds(10))
        timer.setEventHandler { [weak self] in self?.recoveryTick() }
        timer.resume()
        recoveryTimer = timer
    }

    /// How long the picture has been held waiting for a keyframe, if it is.
    var keyframeWaitUs: UInt64? {
        hold.withLock { $0 }.map { nowUs() &- $0.start }
    }

    private let decodeQueue = DispatchQueue(label: "com.eternal.decode", qos: .userInteractive)
    /// The last submission's `sequence`, shared by every decoder so a new
    /// connection's frames rank after the old one's.
    private static let submissions = OSAllocatedUnfairLock<UInt64>(initialState: 0)
    private let queued = OSAllocatedUnfairLock<Int>(initialState: 0)
    private let inFlight = OSAllocatedUnfairLock<Int>(initialState: 0)
    var decodeDepth: UInt8 { UInt8(clamping: queued.withLock { $0 } + inFlight.withLock { $0 }) }

    deinit {
        recoveryTimer?.cancel()
        // `shutdown()` is the proper teardown; this is the safety net if an owner
        // drops the decoder without calling it. No callbacks can be in flight at
        // deinit (the session retains its output handlers' captures weakly).
        if let session = decompressionSession {
            VTDecompressionSessionInvalidate(session)
        }
    }

    func decode(packet: FramePacket) {
        queued.withLock { $0 += 1 }
        decodeQueue.async { [weak self] in
            guard let self else { return }
            self.queued.withLock { $0 -= 1 }
            self.decodeOnQueue(packet: packet)
        }
    }

    /// The session's PC numbers sent frames contiguously per epoch.
    func setFrameSeqContiguous(_ contiguous: Bool) {
        decodeQueue.async { [weak self] in self?.continuity.frameSeqContiguous = contiguous }
    }

    /// The session's PC is an older one (`SessionInfo.isAlwaysBT601`).
    func setAlwaysBT601(_ always: Bool) {
        decodeQueue.async { [weak self] in self?.isAlwaysBT601 = always }
    }

    /// `seq`: the wire frame number of the picture that started it, when one did.
    private func beginWaitingForKeyframe(_ cause: HoldCause, seq: UInt32? = nil) {
        guard !waitingForSyncSample else { return }
        waitingForSyncSample = true
        let now = nowUs()
        // A keyframe that failed to decode continues the same hold.
        let started = hold.withLock { current -> Bool in
            if current == nil { current = Hold(start: now); return true }
            current?.resumeGeneration = nil
            return false
        }
        guard started else { return }
        // Once per hold: which check started it, whatever the hold then does.
        let frame = seq.map { " frame_seq=\($0)" } ?? ""
        let since = lastDecodedUs.withLock { $0 }.map { String((now &- $0) / 1000) } ?? "-"
        onEvent?("Picture hold started \(cause.fields)\(frame) since_decoded_ms=\(since)")
    }

    /// One timer tick, queued behind the frames already given to `decode`.
    func runRecoveryTick(then done: @escaping () -> Void) {
        decodeQueue.async { [weak self] in
            self?.recoveryTick()
            done()
        }
    }

    /// Recovery while the picture is held, driven by time alone, so a silent
    /// stream recovers too: ask again every `keyframeRetryUs`, rebuild at
    /// `restartStreamAfterUs`, give the session up at `reconnectAfterUs`.
    private func recoveryTick() {
        guard !isShutdown, let current = hold.withLock({ $0 }) else { return }
        let now = nowUs()
        if now &- current.start >= Self.reconnectAfterUs {
            guard !current.reportedStall else { return }
            hold.withLock { $0?.reportedStall = true }
            onStalled?()
            return
        }
        rebuildIfHeldTooLong(at: now)
        guard now &- lastKeyframeRequestUs >= Self.keyframeRetryUs else { return }
        requestKeyframe(at: now)
    }

    /// Ask (again) for a keyframe the host has not sent: a frame arrived that
    /// cannot be decoded without one. At the start of a session this means
    /// the host's first keyframe was lost.
    private func requestKeyframeIfOverdue() {
        let now = nowUs()
        rebuildIfHeldTooLong(at: now)
        guard lastKeyframeRequestUs == 0 || now &- lastKeyframeRequestUs >= Self.keyframeRetryUs else { return }
        requestKeyframe(at: now)
    }

    /// Every keyframe request, from the timer, a held frame or a decode
    /// error, takes its reason from the hold's age: from
    /// `restartStreamAfterUs` it asks the host to restart the stream. Which
    /// path happens to use a retry slot must not decide that.
    private func requestKeyframe(at now: UInt64) {
        lastKeyframeRequestUs = now
        if let start = hold.withLock({ $0?.start }), now &- start >= Self.restartStreamAfterUs {
            onRestartStream?()
        } else {
            onNeedsKeyframe?()
        }
    }

    /// Once per hold, when it first reaches `restartStreamAfterUs`, whether
    /// or not a request may go out yet: a fresh session from the next
    /// keyframe's parameter sets, in case this one keeps rejecting them.
    private func rebuildIfHeldTooLong(at now: UInt64) {
        guard let current = hold.withLock({ $0 }), !current.restartedStream,
              now &- current.start >= Self.restartStreamAfterUs else { return }
        hold.withLock { $0?.restartedStream = true }
        onEvent?("Picture held \((now &- current.start) / 1000) ms; rebuilding the decoder and asking the PC to restart the stream")
        teardownSession(waitForFrames: false)
        formatDescription = nil
        waitingForSyncSample = true
    }

    /// Tear down on the decode queue, provably after any in-flight decode call.
    /// Captures `self` strongly so the session cannot be freed under a live callback;
    /// `isShutdown` makes any decode enqueued after this a no-op.
    func shutdown(completion: (() -> Void)? = nil) {
        decodeQueue.async {
            self.isShutdown = true
            self.recoveryTimer?.cancel()
            self.teardownSession(waitForFrames: true)
            self.formatDescription = nil
            self.codec = .h264
            self.vps = nil
            self.sps = nil
            self.pps = nil
            self.waitingForSyncSample = true
            self.hold.withLock { $0 = nil }
            self.continuity = ReferenceContinuity()
            self.loggedPacketizations.removeAll()
            self.loggedNALTypes.removeAll()
            self.hasLoggedEmptyPayload = false
            self.hasLoggedFirstPacketPrefix = false
            self.hasLoggedFirstNALPrefix = false
            self.hasLoggedFirstPacketHex = false
            self.packetLogCounter = 0
            completion?()
        }
    }

    // MARK: - Internal

    private func teardownSession(waitForFrames: Bool) {
        guard let session = decompressionSession else { return }
        if waitForFrames {
            VTDecompressionSessionWaitForAsynchronousFrames(session)
        }
        VTDecompressionSessionInvalidate(session)
        decompressionSession = nil
    }

    private func decodeOnQueue(packet: FramePacket) {
        guard !isShutdown else { return }
        if verboseDecodeLogging && !hasLoggedFirstPacketHex {
            hasLoggedFirstPacketHex = true
            let hex = packet.data.prefix(16).map { String(format: "%02X", $0) }.joined(separator: " ")
            print("[VideoDecoder] First packet hex (\(packet.data.count) bytes): \(hex)")
        }
        let parsed = parseNALUnits(from: packet.data)
        logPacketPrefixIfNeeded(packet.data)
        if loggedPacketizations.insert(parsed.packetization).inserted {
            onEvent?("Detected \(parsed.packetization) H.264 packetization")
        }

        let nalUnits = parsed.units
        guard !nalUnits.isEmpty else {
            if let parameterSets = parseAVCCConfigurationRecord(packet.data) {
                sps = parameterSets.sps
                pps = parameterSets.pps
                onEvent?(
                    "Parsed AVCC configuration record SPS=\(parameterSets.sps.count)B PPS=\(parameterSets.pps.count)B"
                )
                tryCreateFormatDescription()
                return
            }
            if !hasLoggedEmptyPayload {
                onEvent?("No H.264 NAL units parsed from packet bytes=\(packet.data.count)")
                hasLoggedEmptyPayload = true
            }
            return
        }
        hasLoggedEmptyPayload = false

        logFirstNALPrefixIfNeeded(nalUnits[0])

        if let detected = Self.sniffCodec(nalUnits), detected != codec {
            onEvent?("Bitstream codec switched to \(detected == .hevc ? "HEVC" : "H.264")")
            codec = detected
            vps = nil
            sps = nil
            pps = nil
            waitingForSyncSample = true
            let contiguous = continuity.frameSeqContiguous
            continuity = ReferenceContinuity()
            continuity.frameSeqContiguous = contiguous
        }
        if codec == .hevc {
            decodeHEVCNALs(nalUnits, timestampUs: packet.timestampUs, seq: packet.seq, epoch: packet.streamEpoch)
            return
        }

        var accessUnitNALs: [Data] = []
        var hasSliceNAL = false
        var sawParameterSets = false
        var nalTypesInPacket: [UInt8] = []
        for nal in nalUnits {
            let nalType = nal[0] & 0x1F
            nalTypesInPacket.append(nalType)
            logNALTypeIfNeeded(nalType)

            switch nalType {
            case 6, 9:
                // Strip SEI(6) and AUD(9) — VideoToolbox on some iPad models trips on AUDs and
                // SEIs in the submitted sample buffer, particularly around format-description
                // re-creation. They carry no decode info.
                continue
            case 7: // SPS
                sawParameterSets = true
                sps = nal
            case 8: // PPS
                sawParameterSets = true
                pps = nal
            case 1, 5: // Non-IDR slice, IDR slice
                hasSliceNAL = true
                accessUnitNALs.append(nal)
            default:
                accessUnitNALs.append(nal)
            }
        }

        // Adopt the access unit's parameter sets together. One at a time, a
        // new SPS met the old PPS first: a format that never existed, which
        // could rebuild the session or be accepted by it in place.
        if sawParameterSets {
            tryCreateFormatDescription()
            continuity.adoptH264(sps: sps)
        }

        if hasSliceNAL {
            let isSyncSample = isRandomAccessAccessUnit(accessUnitNALs)
            packetLogCounter += 1
            if verboseDecodeLogging && (packetLogCounter <= 20 || packetLogCounter % 300 == 0) {
                let typesString = nalTypesInPacket.map { String($0) }.joined(separator: ",")
                print(
                    "[VT] pkt seq=\(packet.seq) isKey=\(isSyncSample) nalCount=\(accessUnitNALs.count) nalTypes=\(typesString)"
                )
            }
            decodeAccessUnit(accessUnitNALs, timestampUs: packet.timestampUs, isSyncSample: isSyncSample,
                             seq: packet.seq, epoch: packet.streamEpoch)
        }
    }

    // MARK: - HEVC

    /// The codec whose parameter sets appear in this access unit, if any.
    /// Exactly `0x40` (HEVC VPS, layer 0) marks HEVC — the byte reads as NAL
    /// type 0 in H.264, which no encoder emits. NOT `0x41`: that is a common
    /// H.264 P-slice (type 1, ref_idc 2) that merely shares the VPS type bits.
    /// `x & 0x9F == 0x07` is a classic H.264 SPS. The host guarantees a VPS on
    /// every HEVC switch keyframe, so VPS-only detection is sufficient.
    static func sniffCodec(_ nalUnits: [Data]) -> StreamCodec? {
        for nal in nalUnits {
            guard let first = nal.first else { continue }
            if first == 0x40 { return .hevc }
            if first & 0x9F == 0x07 { return .h264 }
        }
        return nil
    }

    private func decodeHEVCNALs(_ nalUnits: [Data], timestampUs: UInt64, seq: UInt32, epoch: UInt32) {
        var accessUnitNALs: [Data] = []
        var hasSliceNAL = false
        var isSyncSample = false
        var sawParameterSets = false
        for nal in nalUnits {
            guard let first = nal.first else { continue }
            let nalType = (first >> 1) & 0x3F
            switch nalType {
            case 32:
                sawParameterSets = true
                vps = nal
            case 33:
                sawParameterSets = true
                sps = nal
            case 34:
                sawParameterSets = true
                pps = nal
            case 35, 39, 40:
                // AUD and SEI — same VideoToolbox hygiene as the H.264 path.
                continue
            default:
                if nalType <= 31 {
                    hasSliceNAL = true
                    if (16...21).contains(nalType) {
                        isSyncSample = true // IRAP: BLA/IDR/CRA
                    }
                }
                accessUnitNALs.append(nal)
            }
        }
        // VPS, SPS and PPS together, as for H.264.
        if sawParameterSets {
            tryCreateHEVCFormatDescription()
            continuity.adoptHEVC(sps: sps, pps: pps)
        }
        if hasSliceNAL {
            decodeAccessUnit(accessUnitNALs, timestampUs: timestampUs, isSyncSample: isSyncSample, seq: seq, epoch: epoch)
        }
    }

    private func tryCreateHEVCFormatDescription() {
        guard let vps, let sps, let pps else { return }
        let parameterSets: [Data] = [vps, sps, pps]
        var newFormat: CMFormatDescription?
        let status = parameterSets.withUnsafeBufferPointers { pointers, sizes in
            CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                allocator: kCFAllocatorDefault,
                parameterSetCount: 3,
                parameterSetPointers: pointers,
                parameterSetSizes: sizes,
                nalUnitHeaderLength: 4,
                extensions: nil,
                formatDescriptionOut: &newFormat
            )
        }
        guard status == noErr, let newFormat else {
            reportFailure("Failed to create HEVC format description status=\(status)")
            return
        }
        adoptFormatDescription(
            newFormat,
            describing: "VPS=\(vps.count)B SPS=\(sps.count)B PPS=\(pps.count)B"
        )
    }

    // MARK: - NAL unit parsing (Annex B → individual NAL units)

    private func parseNALUnits(from data: Data) -> (packetization: String, units: [Data]) {
        let annexBUnits = parseAnnexBNALUnits(from: data)
        if !annexBUnits.isEmpty {
            return ("AnnexB", annexBUnits)
        }

        for lengthFieldBytes in [4, 2, 1] {
            if let units = parseLengthPrefixedNALUnits(from: data, lengthFieldBytes: lengthFieldBytes) {
                return ("AVCC(len=\(lengthFieldBytes))", units)
            }
        }

        return ("Unknown", [])
    }

    private func parseAnnexBNALUnits(from data: Data) -> [Data] {
        var units: [Data] = []
        let count = data.count

        data.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)

            guard let first = findStartCode(in: bytes, count: count, from: 0) else { return }
            var i = first.offset + first.length

            while i < count {
                if let next = findStartCode(in: bytes, count: count, from: i) {
                    let nalData = Data(bytes: raw.baseAddress! + i, count: next.offset - i).trimmingTrailingZeros()
                    if !nalData.isEmpty { units.append(nalData) }
                    i = next.offset + next.length
                } else {
                    let nalData = Data(bytes: raw.baseAddress! + i, count: count - i).trimmingTrailingZeros()
                    if !nalData.isEmpty { units.append(nalData) }
                    break
                }
            }
        }

        return units
    }

    private func parseLengthPrefixedNALUnits(from data: Data, lengthFieldBytes: Int) -> [Data]? {
        guard (1...4).contains(lengthFieldBytes), data.count >= lengthFieldBytes else { return nil }

        var units: [Data] = []
        var cursor = 0
        while cursor + lengthFieldBytes <= data.count {
            let nalLength = readBigEndianLength(from: data, offset: cursor, width: lengthFieldBytes)
            cursor += lengthFieldBytes

            guard nalLength > 0, cursor + nalLength <= data.count else { return nil }
            units.append(data.subdata(in: cursor..<(cursor + nalLength)))
            cursor += nalLength
        }

        return cursor == data.count && !units.isEmpty ? units : nil
    }

    private func logNALTypeIfNeeded(_ nalType: UInt8) {
        guard loggedNALTypes.insert(nalType).inserted else { return }
        onEvent?("First observed NAL type \(nalType) (\(describeNALType(nalType)))")
    }

    private func describeNALType(_ nalType: UInt8) -> String {
        switch nalType {
        case 1:
            return "non-IDR slice"
        case 5:
            return "IDR slice"
        case 6:
            return "SEI"
        case 7:
            return "SPS"
        case 8:
            return "PPS"
        case 9:
            return "AUD"
        default:
            return "other"
        }
    }

    // MARK: - Format description

    private func tryCreateFormatDescription() {
        guard let sps, let pps else { return }

        let parameterSets: [Data] = [sps, pps]
        var newFormat: CMFormatDescription?

        let status = parameterSets.withUnsafeBufferPointers { pointers, sizes in
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                allocator: kCFAllocatorDefault,
                parameterSetCount: 2,
                parameterSetPointers: pointers,
                parameterSetSizes: sizes,
                nalUnitHeaderLength: 4,
                formatDescriptionOut: &newFormat
            )
        }

        guard status == noErr, let newFormat else {
            print("[VideoDecoder] Failed to create format description: \(status)")
            reportFailure("Failed to create H.264 format description status=\(status)")
            return
        }

        adoptFormatDescription(newFormat, describing: "SPS=\(sps.count)B PPS=\(pps.count)B")
    }

    private func adoptFormatDescription(_ newFormat: CMFormatDescription, describing detail: String) {
        if let existing = formatDescription,
           CMFormatDescriptionEqual(existing, otherFormatDescription: newFormat) {
            return
        }

        formatDescription = newFormat
        let dimensions = CMVideoFormatDescriptionGetDimensions(newFormat)
        onEvent?("Updated format description codec=\(codec) size=\(dimensions.width)x\(dimensions.height) \(detail)")

        // Adopt a compatible format change without rebuilding the hardware decoder;
        // only an incompatible change (e.g. resolution switch) costs a session rebuild.
        if let session = decompressionSession,
           VTDecompressionSessionCanAcceptFormatDescription(session, formatDescription: newFormat) {
            onEvent?("Format change accepted by the live session — no rebuild needed")
        } else {
            createDecompressionSession()
        }
    }

    // MARK: - Decompression session

    private func createDecompressionSession() {
        teardownSession(waitForFrames: false)

        guard let formatDescription else { return }

        let outputAttributes: [String: Any] = [
            // NV12: what hardware H.264 decoders natively emit. BGRA forced a
            // VideoToolbox-internal conversion pass and 2.7x the memory bandwidth.
            kCVPixelBufferPixelFormatTypeKey as String:
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferMetalCompatibilityKey as String: true,
            kCVPixelBufferIOSurfacePropertiesKey as String: [:] as [String: Any],
        ]

        let (status, created) = makeSession(
            formatDescription,
            [
                // Enable (not Require): hardware on device, silent software fallback in
                // the simulator — which is what makes the automated E2E possible at all.
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: true
            ] as CFDictionary,
            outputAttributes as CFDictionary
        )

        guard status == noErr, let session = created else {
            // Forget the format, so the next keyframe's parameter sets (and
            // only those) try again instead of matching it and being ignored.
            // Until then the last picture stays, with keyframe requests.
            self.formatDescription = nil
            beginWaitingForKeyframe(.sessionFailed(status))
            failedSessionAttempts += 1
            if failedSessionAttempts == 1 {
                reportFailure("Failed to create VideoToolbox session status=\(status); retrying on the next keyframe")
            }
            return
        }

        let realTimeStatus = VTSessionSetProperty(session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue!)
        if realTimeStatus != noErr { reportFailure("VideoToolbox real-time property status=\(realTimeStatus)") }

        var usingHardware: Unmanaged<CFTypeRef>?
        let hardwareStatus = VTSessionCopyProperty(
            session,
            key: kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
            allocator: kCFAllocatorDefault,
            valueOut: &usingHardware
        )
        let hardware = (usingHardware?.takeRetainedValue() as? Bool) == true
        let hardwareKind = hardwareStatus == noErr ? (hardware ? "hardware" : "software") : "unknown"
        decompressionSession = session
        recoveryGeneration &+= 1
        beginWaitingForKeyframe(.sessionReplaced)
        if notReadyDrops > 0 {
            onEvent?("Dropped \(notReadyDrops) more access units because decoder was not ready")
        }
        notReadyDrops = 0
        lastNotReadyLogUs = nil
        let retried = failedSessionAttempts > 0 ? " after \(failedSessionAttempts) failed attempts" : ""
        failedSessionAttempts = 0
        let dimensions = CMVideoFormatDescriptionGetDimensions(formatDescription)
        onEvent?("VideoToolbox session ready (\(hardwareKind) decoder)\(retried) hardware_query_status=\(hardwareStatus) codec=\(codec) size=\(dimensions.width)x\(dimensions.height)")
        if E2E.enabled {
            E2E.emit("E2E_DECODER kind=\(hardwareStatus == noErr ? (hardware ? "hw" : "sw") : "unknown")")
        }
    }

    // MARK: - Decode an access unit

    private func decodeAccessUnit(_ nalUnits: [Data], timestampUs: UInt64, isSyncSample: Bool, seq: UInt32, epoch: UInt32) {
        guard let session = decompressionSession, let formatDescription else {
            requestKeyframeIfOverdue()
            let now = nowUs()
            if lastNotReadyLogUs == nil {
                lastNotReadyLogUs = now
                let totalBytes = nalUnits.reduce(0) { $0 + $1.count }
                onEvent?(
                    "Dropped access unit nalCount=\(nalUnits.count) bytes=\(totalBytes) timestampUs=\(timestampUs) because decoder is not ready"
                )
            } else if let last = lastNotReadyLogUs, now &- last >= Self.notReadyLogIntervalUs {
                lastNotReadyLogUs = now
                onEvent?("Dropped \(notReadyDrops + 1) more access units in \((now &- last) / 1_000_000) s because decoder is not ready")
                notReadyDrops = 0
            } else {
                notReadyDrops += 1
            }
            return
        }

        let totalBytes = nalUnits.reduce(0) { $0 + $1.count }
        if waitingForSyncSample && !isSyncSample {
            requestKeyframeIfOverdue()
            return
        }
        if !admitted(nalUnits, isSyncSample: isSyncSample, seq: seq, epoch: epoch) {
            // A reference picture before this one never arrived (lost whole,
            // or dropped unfinished). Hold and ask for a keyframe now.
            beginWaitingForKeyframe(.continuity(continuity.lastLoss), seq: seq)
            requestKeyframe(at: nowUs())
            return
        }
        if isSyncSample {
            recoveryGeneration &+= 1
            waitingForSyncSample = false
            let resume = recoveryGeneration
            hold.withLock { $0?.resumeGeneration = resume }
        }
        let generation = recoveryGeneration

        // VideoToolbox expects a full access unit as consecutive AVCC length-prefixed NALs.
        var avccData = Data()
        avccData.reserveCapacity(totalBytes + (nalUnits.count * 4))
        for nalData in nalUnits {
            var nalLength = UInt32(nalData.count).bigEndian
            avccData.append(Data(bytes: &nalLength, count: 4))
            avccData.append(nalData)
        }

        // Create CMBlockBuffer
        var blockBuffer: CMBlockBuffer?
        var blockStatus: OSStatus = noErr
        var replaceStatus: OSStatus = noErr
        let totalLen = avccData.count
        avccData.withUnsafeMutableBytes { rawBuffer in
            guard let ptr = rawBuffer.baseAddress else { return }
            blockStatus = CMBlockBufferCreateWithMemoryBlock(
                allocator: kCFAllocatorDefault,
                memoryBlock: nil,
                blockLength: totalLen,
                blockAllocator: kCFAllocatorDefault,
                customBlockSource: nil,
                offsetToData: 0,
                dataLength: totalLen,
                flags: 0,
                blockBufferOut: &blockBuffer
            )
            if let blockBuffer {
                replaceStatus = CMBlockBufferReplaceDataBytes(
                    with: ptr,
                    blockBuffer: blockBuffer,
                    offsetIntoDestination: 0,
                    dataLength: totalLen
                )
            }
        }

        guard blockStatus == noErr, replaceStatus == noErr, let blockBuffer else {
            reportFailure("Failed to allocate block buffer for access unit bytes=\(totalLen) status=\(blockStatus) replace_status=\(replaceStatus)")
            return
        }

        // Create CMSampleBuffer
        var sampleBuffer: CMSampleBuffer?
        var sampleSize = totalLen
        let sampleStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: formatDescription,
            sampleCount: 1,
            sampleTimingEntryCount: 0,
            sampleTimingArray: nil,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )

        guard sampleStatus == noErr, let sampleBuffer else {
            reportFailure("Failed to create sample buffer for access unit bytes=\(totalLen) status=\(sampleStatus)")
            return
        }

        if let attachmentsArray = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: true) {
            let attachments = unsafeBitCast(
                CFArrayGetValueAtIndex(attachmentsArray, 0),
                to: CFMutableDictionary.self
            )
            let syncFlag = isSyncSample ? kCFBooleanFalse! : kCFBooleanTrue!
            CFDictionarySetValue(
                attachments,
                Unmanaged.passUnretained(kCMSampleAttachmentKey_NotSync).toOpaque(),
                Unmanaged.passUnretained(syncFlag).toOpaque()
            )
            CFDictionarySetValue(
                attachments,
                Unmanaged.passUnretained(kCMSampleAttachmentKey_DependsOnOthers).toOpaque(),
                Unmanaged.passUnretained(syncFlag).toOpaque()
            )
        }

        if verboseDecodeLogging {
            let nalCount = nalUnits.count
            print("[VT] Submitting sample: size=\(totalLen) isKeyframe=\(isSyncSample) nalCount=\(nalCount)")
        }

        var infoFlags = VTDecodeInfoFlags()
        inFlight.withLock { $0 += 1 }
        let finished = OSAllocatedUnfairLock<Bool>(initialState: false)
        let finish: () -> Void = { [weak self] in
            let first = finished.withLock { value in
                if value { return false }
                value = true
                return true
            }
            if first { self?.inFlight.withLock { $0 -= 1 } }
        }
        let sequence = Self.submissions.withLock { last in
            last &+= 1
            return last
        }
        let isAlwaysBT601 = isAlwaysBT601
        let status = VTDecompressionSessionDecodeFrame(
            session,
            sampleBuffer: sampleBuffer,
            flags: [._EnableAsynchronousDecompression],
            infoFlagsOut: &infoFlags
        ) { [weak self] status, _, imageBuffer, _, _ in
            finish()
            guard let self else { return }
            if verboseDecodeLogging {
                print("[VT] Output callback fired: status=\(status)")
            }
            guard status == noErr else {
                self.decodeQueue.async {
                    self.recoverFromDecodeFailure(
                        status, generation: generation, source: "Decoder callback", onSyncSample: isSyncSample, seq: seq
                    )
                }
                return
            }
            guard let pixelBuffer = imageBuffer else { return }
            if isAlwaysBT601 {
                CVBufferSetAttachment(pixelBuffer, kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_601_4, .shouldPropagate)
            }
            self.lastDecodedUs.withLock { $0 = self.nowUs() }
            let ended = self.hold.withLock { current -> UInt64? in
                guard let held = current, held.resumeGeneration == generation else { return nil }
                current = nil
                return held.start
            }
            if let start = ended, self.nowUs() &- start >= Self.showRestoringAfterUs {
                self.onEvent?("Picture held \((self.nowUs() &- start) / 1000) ms waiting for a keyframe")
            }
            #if DEBUG
            if let outputGate = self.outputGate {
                outputGate(timestampUs) { self.onFrameDecoded?(pixelBuffer, timestampUs, sequence) }
                return
            }
            #endif
            self.onFrameDecoded?(pixelBuffer, timestampUs, sequence)
        }

        if status != noErr || infoFlags.contains(.frameDropped) { finish() }
        if status != noErr {
            recoverFromDecodeFailure(status, generation: generation, source: "VTDecodeFrame", onSyncSample: isSyncSample, seq: seq)
        }
    }

    private func admitted(_ nalUnits: [Data], isSyncSample: Bool, seq: UInt32, epoch: UInt32) -> Bool {
        switch codec {
        case .h264:
            guard let slice = nalUnits.first(where: { [1, 5].contains($0[$0.startIndex] & 0x1F) }) else { return true }
            return continuity.admitH264(firstSlice: slice, isKeyframe: isSyncSample, seq: seq, epoch: epoch)
        case .hevc:
            guard let slice = nalUnits.first(where: { ($0[$0.startIndex] >> 1) & 0x3F <= 31 }) else { return true }
            let wasReliable = !continuity.pocUnreliable
            let admitted = continuity.admitHEVC(firstSlice: slice, isKeyframe: isSyncSample, seq: seq, epoch: epoch)
            if wasReliable && continuity.pocUnreliable {
                onEvent?("HEVC picture order is not constant on this stream; a frame lost whole is no longer detected until the stream restarts")
            }
            return admitted
        }
    }

    /// Both submission and asynchronous output errors arrive here on decodeQueue.
    /// Hold dependent frames until a replacement sync sample, and coalesce errors
    /// already in flight so one damaged frame cannot cause a request storm.
    private func recoverFromDecodeFailure(_ status: OSStatus, generation: UInt64, source: String,
                                          onSyncSample: Bool, seq: UInt32) {
        guard !isShutdown, generation == recoveryGeneration, !waitingForSyncSample else { return }
        let stage = source == "VTDecodeFrame" ? "submit" : "output"
        beginWaitingForKeyframe(.decodeError(stage: stage, status: status, keyframe: onSyncSample), seq: seq)
        reportFailure("\(source) status=\(status) codec=\(codec) depth=\(decodeDepth) generation=\(generation) sync=\(onSyncSample); waiting for a keyframe")
        if status == kVTInvalidSessionErr || onSyncSample {
            // The session died underneath us (typical after app backgrounding),
            // or it rejected a keyframe: a session in that state rejected every
            // later IDR too. Bad data in a dependent frame alone does not
            // rebuild a healthy session.
            createDecompressionSession()
        }
        requestKeyframe(at: nowUs())
    }

    private func isRandomAccessAccessUnit(_ nalUnits: [Data]) -> Bool {
        var sawVCL = false

        for nal in nalUnits where !nal.isEmpty {
            let nalType = nal[0] & 0x1F
            switch nalType {
            case 5:
                return true
            case 1...4:
                sawVCL = true
                guard let sliceKind = sliceKind(for: nal), sliceKind.isIntra else {
                    return false
                }
            default:
                break
            }
        }

        return sawVCL
    }

    private func sliceKind(for nal: Data) -> H264SliceKind? {
        guard let nalHeader = nal.first else { return nil }
        let nalType = nalHeader & 0x1F
        switch nalType {
        case 5:
            return .i
        case 1...4:
            let rbsp = rbspPayload(from: nal.dropFirst())
            var reader = H264BitReader(bytes: rbsp)
            guard reader.readUE() != nil else { return nil }
            guard let sliceType = reader.readUE() else { return nil }
            switch sliceType % 5 {
            case 0:
                return .p
            case 1:
                return .b
            case 2:
                return .i
            case 3:
                return .sp
            case 4:
                return .si
            default:
                return nil
            }
        default:
            return nil
        }
    }

    private func rbspPayload<S: Sequence>(from bytes: S) -> [UInt8] where S.Element == UInt8 {
        var rbsp: [UInt8] = []
        rbsp.reserveCapacity(16)
        var zeroCount = 0

        for byte in bytes {
            if zeroCount >= 2 && byte == 0x03 {
                zeroCount = 0
                continue
            }

            rbsp.append(byte)
            if byte == 0 {
                zeroCount += 1
            } else {
                zeroCount = 0
            }
        }

        return rbsp
    }

    private func parseAVCCConfigurationRecord(_ data: Data) -> (sps: Data, pps: Data)? {
        guard data.count >= 7, data.first == 1 else { return nil }

        var cursor = 5
        let spsCount = Int(data[cursor] & 0x1F)
        cursor += 1

        var sps: Data?
        for _ in 0..<spsCount {
            guard cursor + 2 <= data.count else { return nil }
            let length = readBigEndianLength(from: data, offset: cursor, width: 2)
            cursor += 2
            guard cursor + length <= data.count else { return nil }
            if sps == nil {
                sps = data.subdata(in: cursor..<(cursor + length))
            }
            cursor += length
        }

        guard cursor < data.count else { return nil }
        let ppsCount = Int(data[cursor])
        cursor += 1

        var pps: Data?
        for _ in 0..<ppsCount {
            guard cursor + 2 <= data.count else { return nil }
            let length = readBigEndianLength(from: data, offset: cursor, width: 2)
            cursor += 2
            guard cursor + length <= data.count else { return nil }
            if pps == nil {
                pps = data.subdata(in: cursor..<(cursor + length))
            }
            cursor += length
        }

        guard let sps, let pps else { return nil }
        return (sps, pps)
    }

    private func logPacketPrefixIfNeeded(_ data: Data) {
        guard !hasLoggedFirstPacketPrefix else { return }
        hasLoggedFirstPacketPrefix = true
        onEvent?("First packet prefix \(hexPrefix(data, maxBytes: 16))")
    }

    private func logFirstNALPrefixIfNeeded(_ nal: Data) {
        guard !hasLoggedFirstNALPrefix else { return }
        hasLoggedFirstNALPrefix = true
        onEvent?("First NAL prefix \(hexPrefix(nal, maxBytes: 16))")
    }

    private func hexPrefix(_ data: Data, maxBytes: Int) -> String {
        data.prefix(maxBytes)
            .map { String(format: "%02X", $0) }
            .joined(separator: " ")
    }
}

private enum H264SliceKind {
    case p
    case b
    case i
    case sp
    case si

    var isIntra: Bool {
        self == .i || self == .si
    }
}

/// Exp-Golomb bit reader for H.264 and HEVC headers (RBSP bytes).
struct H264BitReader {
    let bytes: [UInt8]
    var bitOffset = 0

    mutating func readBit() -> UInt8? {
        guard bitOffset / 8 < bytes.count else { return nil }
        let byte = bytes[bitOffset / 8]
        let shift = 7 - (bitOffset % 8)
        bitOffset += 1
        return (byte >> shift) & 1
    }

    mutating func readBits(_ count: Int) -> UInt32? {
        var value: UInt32 = 0
        for _ in 0..<count {
            guard let bit = readBit() else { return nil }
            value = (value << 1) | UInt32(bit)
        }
        return value
    }

    mutating func readUE() -> UInt32? {
        var leadingZeroBits = 0
        while readBit() == 0 {
            leadingZeroBits += 1
            if leadingZeroBits >= 32 {
                return nil
            }
        }

        let suffix: UInt32
        if leadingZeroBits == 0 {
            suffix = 0
        } else {
            guard let bits = readBits(leadingZeroBits) else { return nil }
            suffix = bits
        }

        return ((UInt32(1) << UInt32(leadingZeroBits)) - 1) + suffix
    }

    mutating func readSE() -> Int32? {
        guard let code = readUE() else { return nil }
        let magnitude = Int32(bitPattern: (code &+ 1) / 2)
        return code % 2 == 1 ? magnitude : -magnitude
    }

    /// Skips `count` bits; false if fewer remain.
    mutating func skip(_ count: Int) -> Bool {
        guard bitOffset + count <= bytes.count * 8 else { return false }
        bitOffset += count
        return true
    }
}

private func findStartCode(
    in bytes: UnsafeBufferPointer<UInt8>,
    count: Int,
    from position: Int
) -> (offset: Int, length: Int)? {
    var index = position
    while index < count - 2 {
        if bytes[index] == 0 && bytes[index + 1] == 0 {
            if bytes[index + 2] == 1 {
                return (index, 3)
            }
            if index + 3 < count && bytes[index + 2] == 0 && bytes[index + 3] == 1 {
                return (index, 4)
            }
        }
        index += 1
    }
    return nil
}

private func readBigEndianLength(from data: Data, offset: Int, width: Int) -> Int {
    var value = 0
    for index in 0..<width {
        value = (value << 8) | Int(data[offset + index])
    }
    return value
}

// MARK: - Helper for parameter set creation

private extension Array where Element == Data {
    /// Runs `body` with a C array of pointers to EVERY element's bytes, all
    /// simultaneously live — what `CMVideoFormatDescriptionCreateFrom*ParameterSets`
    /// needs. Recursion nests one `withUnsafeBytes` scope per element, so this
    /// works for H.264's [SPS, PPS] and HEVC's [VPS, SPS, PPS] alike (an older
    /// version hardcoded two elements and handed VideoToolbox a nil third
    /// pointer, which it rejects as -12712).
    func withUnsafeBufferPointers<R>(
        _ body: (UnsafePointer<UnsafePointer<UInt8>>, UnsafePointer<Int>) -> R
    ) -> R {
        var collected: [UnsafePointer<UInt8>] = []
        collected.reserveCapacity(count)

        func recurse(_ index: Int) -> R {
            if index == count {
                let sizes = map(\.count)
                return collected.withUnsafeBufferPointer { ptrBuf in
                    sizes.withUnsafeBufferPointer { sizeBuf in
                        body(ptrBuf.baseAddress!, sizeBuf.baseAddress!)
                    }
                }
            }
            return self[index].withUnsafeBytes { raw in
                collected.append(raw.bindMemory(to: UInt8.self).baseAddress!)
                return recurse(index + 1)
            }
        }

        return recurse(0)
    }
}

private extension Data {
    func trimmingTrailingZeros() -> Data {
        var trimmed = self
        while trimmed.last == 0 {
            trimmed.removeLast()
        }
        return trimmed
    }
}

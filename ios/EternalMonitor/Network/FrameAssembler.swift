import Foundation
import os

/// Reassembles fragmented UDP datagrams into complete Annex B access units.
/// Called exclusively from the UDP receiver's serial queue — no locking needed.
///
/// Hardened against malformed/hostile input: fragment counts, in-flight frame
/// counts, and total buffered bytes are all capped, so no packet sequence can
/// balloon memory. (`eternal-wire`'s `reassembly.rs` mirrors these semantics
/// for the host-side tests; this file is the specification.)
final class FrameAssembler {
    /// Completed access unit: raw Annex B payload + the frame metadata every
    /// fragment carried (protocol v2 repeats it per datagram).
    var onFrameAssembled: ((Data, _ seq: UInt32, _ captureTimestampUs: UInt64, _ isKeyframe: Bool) -> Void)?
    var onDiagnostic: ((String) -> Void)?
    /// Expected events, such as the reset after a PC pipeline restart.
    var onInfo: ((String) -> Void)?
    var onNack: ((Nack) -> Void)?
    var onNeedsKeyframe: ((_ epoch: UInt32, _ lastCompleteSeq: UInt32) -> Void)?
    /// Video has arrived for `noFrameYetUs` and no frame has completed, and
    /// again after each further `noFrameYetUs` while video still arrives,
    /// but never while a frame is still arriving in order. `missing` names the fragments the latest incomplete frames lack.
    var onNoFrameYet: ((_ epoch: UInt32, _ missing: String) -> Void)?
    var repairEnabled = false
    var framePeriodUs: UInt64 = 16_667
    var rttUs: () -> UInt64 = { 10_000 }
    private let nowUs: () -> UInt64

    init(nowUs: @escaping () -> UInt64 = ControlChannel.clientNowUs) {
        self.nowUs = nowUs
    }

    /// A frame may span at most this many fragments. This MUST match the
    /// protocol cap the host fragments against and the wire parser enforces:
    /// a tighter value here silently discards legitimately large access units
    /// (a 1440p/4K scene-change IDR runs past 1024 fragments), and because the
    /// decoder then never receives a sync sample, every later frame is dropped
    /// too — a permanent freeze with healthy heartbeats. `maxPendingBytes` is
    /// the real memory guard; the u16 field alone would allow ≈90 MB.
    static let maxFragmentCount: UInt16 = MediaHeader.maxFragCount
    /// At most this many frames in flight; the oldest is dropped first. The
    /// repair window holds completed frames behind an incomplete one under
    /// the same bound. WiFi reorders fragments by a few milliseconds and
    /// releases stalled frames in bursts, so a tighter bound evicted frames
    /// just before their last fragment arrived. The repair deadline, not the
    /// frame count, limits how long a gap may delay newer frames, so the bound
    /// covers the longest deadline (25 ms plus the 100 ms stall allowance) at
    /// 120 fps twice over. Eight frames lasted 67 ms on a 120 Hz iPad and
    /// evicted frames whose repair was still on its way.
    static let maxPendingFrames = 32
    /// Hard ceiling on buffered fragment bytes across all partial frames.
    static let maxPendingBytes = 8 * 1024 * 1024
    /// WiFi can hold traffic in either direction for about 100 ms and then
    /// release it at once. Dropping a frame then gains nothing: its repair and
    /// any keyframe request wait in the same queue. The repair deadline stops
    /// while media stops arriving for longer than a frame period, or while no
    /// repair arrives for any frame although this frame's request is overdue,
    /// by up to this much per frame. A frame that is truly lost is dropped
    /// after at most its deadline plus this allowance.
    static let maxStallAllowanceUs: UInt64 = 100_000
    /// A frame with no complete frame behind it waits this long at most for
    /// its repair; see `hold(_:now:)`.
    static let maxHoldUs: UInt64 = 1_000_000
    /// Longest wait between repeated requests for a held frame.
    static let maxHoldRetryUs: UInt64 = 200_000
    /// Without repair, a partial frame is dropped when no fragment of it has
    /// arrived for this long.
    static let staleFrameUs: UInt64 = 100_000
    /// The first keyframe is the largest frame of a session. On lossy Wi-Fi,
    /// or a path that drops full-size datagrams, it can lose fragments every
    /// time while the frames after it wait for it.
    static let noFrameYetUs: UInt64 = 2_000_000

    /// Cumulative per-connection loss accounting, safe to read from any
    /// thread (feeds receiver reports and the HUD).
    struct Counters {
        var framesComplete: UInt64 = 0
        var framesDropped: UInt64 = 0
        var fragsReceived: UInt64 = 0
        var fragsLost: UInt64 = 0
        var fragsRepaired: UInt64 = 0
        var nacksSent: UInt64 = 0
        var highestSeq: UInt32 = 0
        var streamEpoch: UInt32 = 0
        var assemblerDepth: UInt8 = 0
        var jitterUs: UInt32 = 0
    }

    let counters = OSAllocatedUnfairLock<Counters>(initialState: Counters())
    /// Fragments ignored for a fragment count that differs from their
    /// frame's, as an older PC sends, in this assembler's session. Only the
    /// first is logged; the stream summary gives the count. `reset()` keeps it.
    let mismatchedCountFragments = OSAllocatedUnfairLock<Int>(initialState: 0)

    /// Local support log only, cumulative across this session's epochs.
    struct ExtraRepairs {
        var alreadyPresent: UInt64 = 0
        var afterDelivery: UInt64 = 0
        var originalAfterRepair: UInt64 = 0
    }
    let extraRepairs = OSAllocatedUnfairLock(initialState: ExtraRepairs())

    /// Only deliveries count. A sequence below the high water mark may
    /// have been abandoned. Keep indices, never the image bytes.
    private struct Delivery {
        let seq: UInt32
        let count: UInt16
        let repairs: Set<UInt16>
    }
    private var delivered = [Delivery?](repeating: nil, count: Int(streamRestartGap) + 1)

    private func latePiece(_ seq: UInt32, index: UInt16, count: UInt16, repair: Bool) {
        guard let frame = delivered[Int(seq) % delivered.count], frame.seq == seq,
              frame.count == count, index < count else { return }
        if repair {
            extraRepairs.withLock { $0.afterDelivery += 1 }
        } else if frame.repairs.contains(index) {
            extraRepairs.withLock { $0.originalAfterRepair += 1 }
        }
    }

    private var pending: [UInt32: PendingFrame] = [:]
    private var pendingBytes = 0
    private var latestCompletedSeq: UInt32 = 0
    private var retiredSeq: UInt32 = 0
    private var previousTransit: Double?
    /// When the latest media fragment and the latest repair arrived; see
    /// `maxStallAllowanceUs`.
    private var lastArrivalUs: UInt64?
    private var lastRepairUs: UInt64?
    private struct GapProbe {
        let through: UInt32
        let deadline: UInt64
        var tryPairAt: UInt64?
    }
    private var probedGap: GapProbe?
    private var jitter = 0.0
    /// The host stamps a per-pipeline-run `stream_epoch` into each fragment header. When it
    /// changes we know the host restarted (seq reset toward 1) and drop the old stream's state
    /// immediately — more reliable than inferring a restart from a sequence gap. `nil` until the
    /// first fragment; `0` from older hosts that don't set it (those rely on `streamRestartGap`).
    private var currentEpoch: UInt32?

    /// A backward jump in sequence numbers larger than this means the host restarted its
    /// pipeline (capture-display switch, resolution change, etc.) and reset seq toward 0.
    /// Without this, every frame of the new stream is `<= latestCompletedSeq` and gets
    /// dropped forever — the app appears frozen until it's force-quit.
    private static let streamRestartGap: UInt32 = 256

    /// Consecutive stale-epoch drops, and the count after which the epoch we are
    /// holding is treated as bogus and re-synced to whatever is arriving.
    ///
    /// One corrupted or spoofed fragment carrying a high epoch would otherwise
    /// latch an epoch the host will never reach, and every real fragment would
    /// be dropped for the rest of the session. Nothing would notice: control
    /// heartbeats keep flowing, so the liveness watchdog stays happy while the
    /// video is frozen. Genuine stragglers from a previous run can't trip this,
    /// because the new run's fragments interleave and reset the streak.
    private var staleEpochStreak: UInt32 = 0
    private static let epochResyncThreshold: UInt32 = 512

    /// Until a frame completes: when the first fragment arrived, then when
    /// `onNoFrameYet` last ran. The incomplete frames dropped so far, as
    /// `onNoFrameYet` words them, and the largest fragment payload, which
    /// is smaller than the PC sends when full-size datagrams are lost.
    /// `reset()` keeps them: they span the attempt, not one stream epoch.
    private var noFrameSince: UInt64?
    private var deliveredAny = false
    private var droppedBeforeFirstFrame: [String] = []
    private var largestPayload = 0

    struct PendingFrame {
        let fragmentCount: UInt16
        let isKeyframe: Bool
        let captureTimestampUs: UInt64
        var fragments: [UInt16: Data]
        var byteCount: Int
        let createdAt: UInt64  // monotonic microseconds
        var lastFragmentAt: UInt64 = 0
        var contiguous: UInt16 = 0
        var highestIndex: UInt16 = 0
        var repairs = Set<UInt16>()
        var gapAt: UInt64?
        var deadline: UInt64?
        var retryAt: UInt64?
        var requestedAt: UInt64?
        /// The latest request for this frame; see `keyframeRetryDue(_:at:)`.
        var askedAt: UInt64?
        var completedAt: UInt64?
        var stallAllowanceUsed: UInt64 = 0
        var stallCountedUntil: UInt64 = 0
        /// Indices already requested; each is requested when first seen
        /// missing and at most once more by the frame's single retry. A
        /// keyframe retries until it completes; see `keyframeRetryDue(_:at:)`.
        var requested = Set<UInt16>()
        var retried = false
        var keyframeRequested = false
        /// The wait before the next request while held; 0 when not held.
        var holdRetryUs: UInt64 = 0
        /// When a held frame goes once a complete frame waits behind it: one
        /// repair window after the first newer frame began, or when it was
        /// held if newer frames already waited.
        var dropBy: UInt64?

        var isComplete: Bool {
            fragments.count == Int(fragmentCount)
        }
    }

    func addFragment(
        seq: UInt32,
        index: UInt16,
        count: UInt16,
        epoch: UInt32,
        isKeyframe: Bool,
        captureTimestampUs: UInt64,
        payload: Data,
        isRetransmit: Bool = false
    ) {
        // Primary restart signal: the host's stream epoch increases monotonically per pipeline
        // run. A HIGHER epoch means a brand-new run — drop all old state instantly so a fast
        // restart (within the seq-gap window) can't stall the stream. A LOWER epoch is a stale or
        // reordered fragment from the previous run; drop it (never roll currentEpoch backward, or
        // late old-run packets would ping-pong the reset against the new run). Older hosts send a
        // constant 0 here, so this stays a no-op for them and the seq-gap fallback takes over.
        if let current = currentEpoch {
            if epoch > current {
                onInfo?("Stream epoch changed (\(current) -> \(epoch)) — resetting reassembly")
                reset()
                currentEpoch = epoch
            } else if epoch < current {
                staleEpochStreak += 1
                guard staleEpochStreak >= Self.epochResyncThreshold else { return }
                // Nothing has been accepted across a long run of drops, so the
                // epoch we are holding can't be the live one. Re-sync to the
                // stream that is actually arriving rather than stay frozen.
                onDiagnostic?(
                    "Epoch \(current) never resumed after \(staleEpochStreak) dropped fragments"
                        + " — re-syncing to epoch \(epoch)"
                )
                reset()
                currentEpoch = epoch
            } else {
                staleEpochStreak = 0
            }
        } else {
            currentEpoch = epoch
        }

        // Any current-stream datagram shows media flowing; any replacement shows
        // repairs flowing, including one that lost the race to its original.
        let now = nowUs()
        if repairEnabled { resumeAfterStall(at: now) }
        lastArrivalUs = now
        if isRetransmit { lastRepairUs = now }
        if !deliveredAny && noFrameSince == nil { noFrameSince = now }

        let latestRetired = max(latestCompletedSeq, retiredSeq)
        if latestRetired > 0 {
            if seq == latestRetired {
                latePiece(seq, index: index, count: count, repair: isRetransmit)
                return
            }
            if seq < latestRetired {
                if latestRetired - seq > Self.streamRestartGap {
                    // Host restarted its stream (seq reset toward 0). Drop the old stream's
                    // state and accept this fragment as the start of the new stream.
                    onDiagnostic?("Stream restart detected (seq \(latestCompletedSeq) -> \(seq)) — resetting reassembly")
                    let epoch = currentEpoch
                    reset()
                    currentEpoch = epoch
                } else {
                    latePiece(seq, index: index, count: count, repair: isRetransmit)
                    return
                }
            }
        }

        guard count > 0 else {
            onDiagnostic?("Dropped fragment for seq=\(seq) with zero fragment count")
            return
        }
        guard count <= Self.maxFragmentCount else {
            onDiagnostic?("Dropped fragment for seq=\(seq): fragment count \(count) exceeds cap \(Self.maxFragmentCount)")
            return
        }
        guard index < count else {
            onDiagnostic?("Dropped fragment for seq=\(seq) with out-of-range index \(index)/\(count)")
            return
        }

        // If a request is due for this frame, count its holes after
        // storing this piece. Expired frames still follow the hold and
        // retirement schedule shared with the PC.
        let due = tick(at: now, incoming: (seq, index, count, payload.count))
        if repairEnabled && retiredSeq > 0 && seq <= retiredSeq {
            latePiece(seq, index: index, count: count, repair: isRetransmit)
            return
        }
        if let existing = pending[seq], existing.fragmentCount != count {
            let ignored = mismatchedCountFragments.withLock { $0 += 1; return $0 }
            if ignored == 1 {
                onDiagnostic?("Ignored fragment for seq=\(seq) with mismatched count \(count) (frame has \(existing.fragmentCount));"
                    + " later ones this session are counted in the stream summary")
            }
            return
        }
        if let frame = pending[seq], frame.fragments[index] != nil {
            if isRetransmit {
                extraRepairs.withLock { $0.alreadyPresent += 1 }
            } else if frame.repairs.contains(index) {
                extraRepairs.withLock { $0.originalAfterRepair += 1 }
            }
            return
        }
        guard payload.count <= Self.maxPendingBytes else { return }
        while (pending[seq] == nil && pending.count >= Self.maxPendingFrames)
            || pendingBytes + payload.count > Self.maxPendingBytes {
            guard let oldest = pending.keys.min() else { break }
            onDiagnostic?("Dropped partial frame seq=\(oldest) to admit seq=\(seq) (capacity)")
            dropPending(oldest)
            if repairEnabled {
                retiredSeq = max(retiredSeq, oldest)
                drainReady(at: now)
                if seq <= retiredSeq { return }
            }
        }
        let isNewest = pending.keys.allSatisfy { $0 < seq }
        var frame = pending.removeValue(forKey: seq) ?? PendingFrame(
            fragmentCount: count, isKeyframe: isKeyframe, captureTimestampUs: captureTimestampUs,
            fragments: [:], byteCount: 0, createdAt: now
        )
        if repairEnabled && frame.fragments.isEmpty && isNewest {
            // A held frame now delays a newer one: one more repair window
            // once a complete frame waits.
            let latest = now + repairWindow()
            for held in pending.keys where pending[held]?.holdRetryUs ?? 0 > 0 && pending[held]?.isKeyframe == false {
                let dropBy = min(pending[held]?.dropBy ?? latest, latest)
                pending[held]?.dropBy = dropBy
            }
        }
        frame.fragments[index] = payload
        frame.lastFragmentAt = now
        frame.byteCount += payload.count
        frame.highestIndex = max(frame.highestIndex, index)
        largestPayload = max(largestPayload, payload.count)
        while frame.contiguous < count && frame.fragments[frame.contiguous] != nil {
            frame.contiguous += 1
        }
        pendingBytes += payload.count
        if isRetransmit {
            frame.repairs.insert(index)
        } else {
            // RFC 3550 A.8, using microseconds in both clock domains. A fixed
            // clock offset cancels when successive transit times are diffed.
            let transit = Double(now) - Double(captureTimestampUs)
            if let previousTransit { jitter += (abs(transit - previousTransit) - jitter) / 16 }
            previousTransit = transit
        }
        if frame.isComplete { frame.completedAt = now }
        pending[seq] = frame
        counters.withLock {
            if !isRetransmit { $0.fragsReceived += 1 }
            $0.highestSeq = max($0.highestSeq, seq)
            $0.streamEpoch = epoch
            $0.jitterUs = UInt32(clamping: UInt64(jitter))
        }

        if repairEnabled {
            if !frame.isComplete, let due { send(due, for: seq, count: count, now: now) }
            if !frame.isComplete && frame.contiguous < frame.highestIndex {
                beginGap(seq, through: frame.highestIndex, now: now)
            }
            if frame.isComplete && isKeyframe {
                // A complete keyframe needs no earlier frame. It is shown at
                // once, and everything older, held, partial or waiting behind
                // a gap, is retired without asking for another keyframe; it
                // used to wait out a held frame's repair window first.
                for older in pending.keys.sorted() where older < seq { dropPending(older) }
            } else if frame.isComplete {
                // Completion of a newer frame also proves older trailing
                // fragments are absent, even if no later index exposed them.
                // A held frame now delays a complete one: it goes at its
                // `dropBy`, at once if that has passed.
                for older in pending.keys.sorted() where older < seq {
                    if let partial = pending[older], !partial.isComplete {
                        beginGap(older, through: partial.fragmentCount - 1, now: now)
                        if partial.holdRetryUs > 0, let dropBy = partial.dropBy {
                            let deadline = min(pending[older]?.deadline ?? dropBy, dropBy)
                            pending[older]?.deadline = deadline
                        }
                    }
                }
                tick(at: now)
            }
            drainReady(at: now)
        } else if frame.isComplete {
            deliver(seq)
            for stale in pending.keys where stale <= seq {
                // A delivered keyframe already replaces the lost references.
                if isKeyframe { pending[stale]?.keyframeRequested = true }
                dropPending(stale)
            }
        }
        updateDepth()
    }

    func reset() {
        pending.removeAll()
        delivered = [Delivery?](repeating: nil, count: delivered.count)
        pendingBytes = 0
        latestCompletedSeq = 0
        retiredSeq = 0
        previousTransit = nil
        lastArrivalUs = nil
        lastRepairUs = nil
        probedGap = nil
        jitter = 0
        currentEpoch = nil
        staleEpochStreak = 0
        counters.withLock { $0 = Counters() }
    }

    /// Called by the receiver's timer even when the last fragment was lost.
    func tick(at instant: UInt64? = nil) {
        _ = tick(at: instant ?? nowUs(), incoming: nil)
    }

    private enum DueRepair { case first, retry }

    private func send(_ due: DueRepair, for seq: UInt32, count: UInt16, now: UInt64) {
        switch due {
        case .first: beginGap(seq, through: count - 1, now: now)
        case .retry: retry(seq, now: now)
        }
    }

    private func tick(
        at now: UInt64, incoming: (seq: UInt32, index: UInt16, count: UInt16, bytes: Int)?
    ) -> DueRepair? {
        var afterInsertion: DueRepair?
        for seq in pending.keys.sorted() {
            guard let frame = pending[seq], !frame.isComplete else { continue }
            if repairEnabled {
                var due: DueRepair?
                if let deadline = frame.deadline, now >= deadline + stall(of: frame, at: now) {
                    // Retire in sequence order. Expiring a later partial
                    // first must not make an older repair look stale.
                    if pending.keys.min() == seq {
                        // Every frame up to the next keyframe refers to this
                        // keyframe, so a complete one behind it is no reason
                        // to drop it: the decoder would hold the picture
                        // until another keyframe, and on lossy WiFi each
                        // replacement arrived incomplete too, for seconds.
                        // It is held, as a frame alone is.
                        let blocking = !frame.isKeyframe && pending.values.contains { $0.isComplete }
                        if !blocking, let gap = frame.gapAt, now < gap + Self.maxHoldUs {
                            hold(seq, now: now)
                        } else if blocking {
                            dropPending(seq)
                            retiredSeq = max(retiredSeq, seq)
                            drainReady(at: now)
                        } else {
                            // Held for `maxHoldUs`: the incomplete frames
                            // behind it need it and go with it, under one
                            // keyframe request. A keyframe needs no earlier
                            // frame, so it and the frames after it stay.
                            let behind = pending.keys.sorted().dropFirst()
                                .prefix(while: { pending[$0]?.isKeyframe == false })
                            for later in behind { pending[later]?.keyframeRequested = true }
                            dropPending(seq)
                            for stale in behind { dropPending(stale) }
                            retiredSeq = max(retiredSeq, behind.last ?? seq)
                        }
                    }
                } else if frame.gapAt == nil, now >= frame.createdAt + framePeriodUs {
                    due = .first
                } else if !frame.isKeyframe, let retryAt = frame.retryAt, now >= retryAt, !frame.retried {
                    due = .retry
                }
                // A keyframe's retry schedule is independent of its hold.
                if keyframeRetryDue(seq, at: now) { due = .retry }
                guard let due else { continue }
                if let incoming, incoming.seq == seq, incoming.count == frame.fragmentCount,
                   frame.fragments[incoming.index] == nil, incoming.bytes <= Self.maxPendingBytes - pendingBytes {
                    afterInsertion = due
                } else {
                    send(due, for: seq, count: frame.fragmentCount, now: now)
                }
            } else if now >= frame.lastFragmentAt + Self.staleFrameUs {
                // Timed from the latest fragment: over a slow USB tunnel a
                // big keyframe is still arriving long after its first one.
                dropPending(seq)
            }
        }
        if repairEnabled { drainReady(at: now) }
        updateDepth()
        reportNoFrameYet(at: now)
        return afterInsertion
    }

    /// See `onNoFrameYet`. Repeats only while fragments still arrive: a PC
    /// that went silent is the liveness and connect timeouts' business.
    private func reportNoFrameYet(at now: UInt64) {
        guard !deliveredAny, let since = noFrameSince, now >= since + Self.noFrameYetUs,
              let arrived = lastArrivalUs, arrived >= since else { return }
        // A frame that has been arriving in order for a while and still is,
        // as a large keyframe does over a slow cable, isn't lost: another
        // keyframe would only queue behind it. A frame with a hole, or one
        // whose fragments all came at once, doesn't count.
        let stillArriving = pending.values.contains { frame in
            !frame.isComplete && Int(frame.contiguous) == frame.fragments.count
                && now < frame.lastFragmentAt + Self.staleFrameUs && now >= frame.createdAt + Self.staleFrameUs
        }
        guard !stillArriving else { return }
        noFrameSince = now
        let waiting = pending.keys.sorted().compactMap { seq in
            pending[seq].flatMap { $0.isComplete ? nil : Self.describe(seq, $0, dropped: false) }
        }
        let frames = (droppedBeforeFirstFrame + waiting).suffix(3)
        onNoFrameYet?(currentEpoch ?? 0, (frames.isEmpty ? "no incomplete frame" : frames.joined(separator: "; "))
            + "; largest fragment \(largestPayload) bytes")
    }

    /// One incomplete frame for the support log, such as
    /// "seq=1 keyframe dropped with 95/97 fragments, missing 3,90".
    static func describe(_ seq: UInt32, _ frame: PendingFrame, dropped: Bool) -> String {
        let missing = (0..<frame.fragmentCount).filter { frame.fragments[$0] == nil }
        return "seq=\(seq)\(frame.isKeyframe ? " keyframe" : "") \(dropped ? "dropped with" : "has")"
            + " \(frame.fragments.count)/\(frame.fragmentCount) fragments, missing \(ranges(missing))"
    }

    /// Ascending indices as ranges, "3-5,7,90-96", the first eight only.
    static func ranges(_ indices: [UInt16]) -> String {
        var runs: [ClosedRange<UInt16>] = []
        for index in indices {
            if let last = runs.last, last.upperBound &+ 1 == index {
                runs[runs.count - 1] = last.lowerBound...index
            } else {
                runs.append(index...index)
            }
        }
        let shown = runs.prefix(8).map { $0.count == 1 ? "\($0.lowerBound)" : "\($0.lowerBound)-\($0.upperBound)" }
        return shown.joined(separator: ",") + (runs.count > 8 ? " and \(runs.count - 8) more ranges" : "")
    }

    /// How long this waiting frame has been stalled, not yet counted, within
    /// its remaining allowance: media silent beyond a frame period, or its
    /// request overdue while no repair arrives for any frame.
    private func stall(of frame: PendingFrame, at now: UInt64) -> UInt64 {
        guard let gap = frame.gapAt else { return 0 }
        var silentFrom = UInt64.max
        if let last = lastArrivalUs { silentFrom = last + framePeriodUs }
        if let asked = frame.requestedAt {
            let due = max(asked, lastRepairUs ?? 0) + min(rttUs(), 1_000_000) + 5_000
            silentFrom = min(silentFrom, due)
        }
        silentFrom = max(silentFrom, gap, frame.stallCountedUntil)
        guard now > silentFrom else { return 0 }
        return min(now - silentFrom, Self.maxStallAllowanceUs - frame.stallAllowanceUsed)
    }

    /// Traffic arrived: move each waiting frame's deadline past the stall so far.
    private func resumeAfterStall(at now: UInt64) {
        for seq in pending.keys {
            guard let frame = pending[seq], let deadline = frame.deadline else { continue }
            let extra = stall(of: frame, at: now)
            guard extra > 0 else { continue }
            pending[seq]?.deadline = deadline + extra
            pending[seq]?.stallAllowanceUsed += extra
            pending[seq]?.stallCountedUntil = now
        }
    }

    /// The first gap starts the frame's repair deadline and schedules its one
    /// retry. Every gap requests the fragments it newly shows missing: a frame
    /// can lose several fragments far apart, and waiting for the retry to ask
    /// for a later one left too little time before the deadline.
    private func beginGap(_ seq: UInt32, through index: UInt16, now: UInt64) {
        guard let frame = pending[seq] else { return }
        if frame.gapAt == nil {
            pending[seq]?.gapAt = now
            pending[seq]?.deadline = now + repairWindow()
            pending[seq]?.retryAt = now + min(rttUs(), 1_000_000) + 5_000
        }
        request(seq, through: index, again: false, now: now)
    }

    /// A keyframe has many fragments, and at 10% loss one round of requests
    /// and repairs leaves some missing, so a keyframe asks again every RTT
    /// plus 5 ms, not once: sooner, its repair can't have come back, and the
    /// PC resends a fragment at most every 5 ms. This one schedule covers all
    /// its repeated requests; its hold only moves its deadline. After its
    /// first retry it asks only once something has arrived since it last
    /// asked: while WiFi holds traffic, its request and the repair are still
    /// queued, and with nothing arriving it does not ask again. A fragment
    /// arriving now may be the missing one, so it asks only on a later tick.
    private func keyframeRetryDue(_ seq: UInt32, at now: UInt64) -> Bool {
        guard let frame = pending[seq], frame.isKeyframe, !frame.isComplete, let retryAt = frame.retryAt,
              now >= retryAt else { return false }
        guard frame.retried else { return true }
        guard let asked = frame.askedAt, let arrival = lastArrivalUs else { return false }
        return arrival > asked && arrival < now
    }

    /// Asks again for every missing fragment and schedules the next retry.
    private func retry(_ seq: UInt32, now: UInt64) {
        guard let frame = pending[seq] else { return }
        pending[seq]?.retried = true
        pending[seq]?.retryAt = now + min(rttUs(), 1_000_000) + 5_000
        request(seq, through: frame.fragmentCount - 1, again: true, now: now)
    }

    private func repairWindow() -> UInt64 {
        max(8_000, min(25_000, 2 * min(rttUs(), 1_000_000) + framePeriodUs * 3 / 2))
    }

    /// No complete frame waits behind this frame, so dropping it gains
    /// nothing: the frames after it would need it, and the keyframe asked for
    /// in its place arrives later than a repair. A still desktop sends a
    /// frame every few hundred milliseconds, and WiFi power saving can hold a
    /// repair that long; dropping at the deadline asked one iPad for 500
    /// keyframes in an afternoon. A starved PC can also stop sending for
    /// several hundred milliseconds with two frames incomplete and then send
    /// both repairs together. Ask again, less often each time, until a newer
    /// frame completes or the frame has waited `maxHoldUs`. A keyframe waits
    /// for a newer keyframe instead of a newer frame, and its hold only moves
    /// its deadline: its requests follow `keyframeRetryDue(_:at:)`.
    private func hold(_ seq: UInt32, now: UInt64) {
        guard let frame = pending[seq] else { return }
        let wait = frame.holdRetryUs == 0
            ? repairWindow() : min(frame.holdRetryUs * 2, Self.maxHoldRetryUs)
        pending[seq]?.holdRetryUs = wait
        pending[seq]?.deadline = now + wait
        if pending.count > 1 && !frame.isKeyframe { pending[seq]?.dropBy = min(frame.dropBy ?? now, now) }
        pending[seq]?.stallAllowanceUsed = Self.maxStallAllowanceUs
        guard !frame.isKeyframe else { return }
        pending[seq]?.retried = true
        request(seq, through: frame.fragmentCount - 1, again: true, now: now)
    }

    /// A NACK names at most 64 fragments, so a wider gap takes several. A
    /// large frame whose fragments are only late is still repaired or
    /// completed; a keyframe is requested only once a frame is dropped.
    private func request(_ seq: UInt32, through index: UInt16, again: Bool, now: UInt64) {
        guard let frame = pending[seq], frame.contiguous <= index else { return }
        let missing = (frame.contiguous...index).filter {
            frame.fragments[$0] == nil && (again || !frame.requested.contains($0))
        }
        guard !missing.isEmpty else { return }
        pending[seq]?.requested.formUnion(missing)
        if pending[seq]?.requestedAt == nil { pending[seq]?.requestedAt = now }
        pending[seq]?.askedAt = now
        for start in stride(from: 0, to: missing.count, by: 64) {
            counters.withLock { $0.nacksSent += 1 }
            onNack?(Nack(streamEpoch: currentEpoch ?? 0, frameSeq: seq, fragCount: frame.fragmentCount,
                         missing: Array(missing[start..<min(start + 64, missing.count)])))
        }
    }

    private func requestKeyframe(_ seq: UInt32) {
        guard pending[seq]?.keyframeRequested == false else { return }
        // A complete queued keyframe restores references after this loss.
        // Keep the repair deadline, but do not request another replacement.
        guard !pending.contains(where: { $0.key > seq && $0.value.isKeyframe && $0.value.isComplete }) else { return }
        pending[seq]?.keyframeRequested = true
        onNeedsKeyframe?(currentEpoch ?? 0, latestCompletedSeq)
    }

    /// A lost update leaves no header. Ask for one datagram first. If
    /// nothing comes back in a round trip plus 5 ms, try a pair. The host
    /// checks the exact count. Both missing frames share one deadline even
    /// if replies arrive in reverse order. Never infer a larger frame or gap.
    private func waitForGap(first: UInt32, next: UInt32, completed: UInt64, now: UInt64) -> Bool {
        let count: UInt16
        if let gap = probedGap, gap.through >= first {
            guard now < gap.deadline else { return false }
            guard let at = gap.tryPairAt, now >= at, gap.deadline - now >= max(1_000, rttUs()) else { return true }
            probedGap?.tryPairAt = nil
            count = 2
        } else {
            let recent = lastRepairUs.map { now >= $0 && now - $0 < 2_000_000 } ?? false
            guard next - first <= 2, first - 1 == latestCompletedSeq, recent else {
                return now < completed + framePeriodUs / 2
            }
            let deadline = completed + max(framePeriodUs / 2, repairWindow())
            guard now < deadline else { return false }
            probedGap = GapProbe(through: next - 1, deadline: deadline,
                                 tryPairAt: now + min(rttUs(), 1_000_000) + 5_000)
            count = 1
        }
        for missing in first..<next {
            counters.withLock { $0.nacksSent += 1 }
            onNack?(Nack(streamEpoch: currentEpoch ?? 0, frameSeq: missing,
                         fragCount: count, missing: Array(0..<count)))
        }
        return true
    }

    /// Give reordered frames half a frame period or a short burst of loss
    /// one repair window. A keyframe never needs an earlier reference.
    private func drainReady(at now: UInt64) {
        while let seq = pending.keys.min(), let frame = pending[seq], frame.isComplete {
            let resolved = max(latestCompletedSeq, retiredSeq)
            if resolved > 0, seq > resolved, seq - resolved > 1, !frame.isKeyframe,
               waitForGap(first: resolved + 1, next: seq, completed: frame.completedAt ?? now, now: now) {
                break
            }
            deliver(seq)
        }
    }

    private func deliver(_ seq: UInt32) {
        guard let frame = pending.removeValue(forKey: seq) else { return }
        pendingBytes -= frame.byteCount
        var assembled = Data(capacity: frame.byteCount)
        for index in 0..<frame.fragmentCount {
            guard let bytes = frame.fragments[index] else { return }
            assembled.append(bytes)
        }
        if repairEnabled {
            delivered[Int(seq) % delivered.count] = Delivery(seq: seq, count: frame.fragmentCount, repairs: frame.repairs)
        }
        latestCompletedSeq = seq
        retiredSeq = max(retiredSeq, seq)
        deliveredAny = true
        droppedBeforeFirstFrame = []
        counters.withLock {
            $0.framesComplete += 1
            $0.fragsRepaired += UInt64(frame.repairs.count)
        }
        onFrameAssembled?(assembled, seq, frame.captureTimestampUs, frame.isKeyframe)
    }

    private func dropPending(_ seq: UInt32) {
        requestKeyframe(seq)
        if let frame = pending.removeValue(forKey: seq) {
            if !deliveredAny && !frame.isComplete {
                droppedBeforeFirstFrame = Array(droppedBeforeFirstFrame.suffix(2)) + [Self.describe(seq, frame, dropped: true)]
            }
            pendingBytes -= frame.byteCount
            counters.withLock {
                $0.framesDropped += 1
                $0.fragsLost += UInt64(max(Int(frame.fragmentCount) - frame.fragments.count, 0))
            }
        }
    }

    private func updateDepth() {
        let depth = UInt8(clamping: pending.values.filter { !$0.isComplete }.count)
        counters.withLock { $0.assemblerDepth = depth }
    }
}

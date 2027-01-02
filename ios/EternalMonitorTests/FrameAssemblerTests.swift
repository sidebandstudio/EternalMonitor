import XCTest
@testable import EternalMonitor

final class FrameAssemblerTests: XCTestCase {
    private var assembler = FrameAssembler()
    private var completed: [Data] = []
    private var diagnostics: [String] = []
    private var now: UInt64 = 0
    private var nacks: [Nack] = []
    private var keyframes = 0

    override func setUp() {
        super.setUp()
        assembler = FrameAssembler()
        completed = []
        diagnostics = []
        assembler.onFrameAssembled = { [weak self] data, _, _, _ in self?.completed.append(data) }
        assembler.onDiagnostic = { [weak self] message in self?.diagnostics.append(message) }
    }

    private func add(seq: UInt32, index: UInt16, count: UInt16, epoch: UInt32 = 1, byte: UInt8, retransmit: Bool = false, keyframe: Bool = false) {
        assembler.addFragment(
            seq: seq, index: index, count: count, epoch: epoch,
            isKeyframe: keyframe, captureTimestampUs: 0, payload: Data([byte]), isRetransmit: retransmit
        )
    }

    private func enableRepair() {
        now = 0
        nacks = []
        keyframes = 0
        assembler = FrameAssembler(nowUs: { [weak self] in self?.now ?? 0 })
        assembler.repairEnabled = true
        assembler.onFrameAssembled = { [weak self] data, _, _, _ in self?.completed.append(data) }
        assembler.onNack = { [weak self] nack in self?.nacks.append(nack) }
        assembler.onNeedsKeyframe = { [weak self] _, _ in self?.keyframes += 1 }
    }

    func testOnlyACompleteKeyframeInThisEpochCountsForStartup() {
        enableRepair()
        add(seq: 1, index: 0, count: 2, byte: 1, keyframe: true)
        add(seq: 2, index: 0, count: 1, byte: 2, keyframe: true)
        let afterLoss = assembler.counters.withLock { $0 }
        XCTAssertEqual(afterLoss.keyframesIncomplete, 1)
        XCTAssertEqual(afterLoss.keyframesComplete, 1)
        XCTAssertFalse(afterLoss.missingKeyframe)

        add(seq: 1, index: 0, count: 2, epoch: 2, byte: 3, keyframe: true)
        let pending = assembler.counters.withLock { $0 }
        XCTAssertEqual(pending.keyframesIncomplete, 0)
        XCTAssertEqual(pending.keyframesComplete, 0)
        add(seq: 1, index: 1, count: 2, epoch: 2, byte: 4, retransmit: true, keyframe: true)
        add(seq: 2, index: 0, count: 1, epoch: 2, byte: 5)
        let repaired = assembler.counters.withLock { $0 }
        XCTAssertEqual(repaired.keyframesComplete, 1)
        XCTAssertEqual(repaired.keyframesIncomplete, 0)
        XCTAssertEqual(repaired.framesComplete, 2)
    }

    func testSharedRustSwiftRepairTraces() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "repair_vectors", withExtension: "txt", subdirectory: "testdata"))
        let text = try String(contentsOf: url, encoding: .utf8)
        var delivered: [UInt32] = []
        for (line, row) in text.components(separatedBy: .newlines).enumerated() {
            let fields = row.split(whereSeparator: { $0.isWhitespace }).map(String.init)
            guard let command = fields.first, !command.hasPrefix("#") else { continue }
            func number(_ index: Int) -> UInt64 { UInt64(fields[index])! }
            switch command {
            case "reset":
                enableRepair()
                assembler.framePeriodUs = number(1)
                let rtt = number(2)
                assembler.rttUs = { rtt }
                delivered = []
                assembler.onFrameAssembled = { _, seq, _, _ in delivered.append(seq) }
            case "add":
                now = number(1)
                add(seq: UInt32(number(3)), index: UInt16(number(4)), count: UInt16(number(5)),
                    epoch: UInt32(number(2)), byte: UInt8(number(7)), retransmit: number(6) != 0,
                    keyframe: fields.count > 8 && number(8) != 0)
            case "tick":
                assembler.tick(at: number(1))
            case "expect":
                let c = assembler.counters.withLock { $0 }
                XCTAssertEqual([c.framesComplete, c.framesDropped, c.fragsReceived, c.fragsLost,
                    c.fragsRepaired, c.nacksSent, UInt64(c.assemblerDepth)], (1...7).map(number), "line \(line + 1)")
                XCTAssertEqual(delivered.isEmpty ? "-" : delivered.map(String.init).joined(separator: ","), fields[8], "line \(line + 1)")
                XCTAssertEqual(UInt64(keyframes), number(9), "line \(line + 1)")
                let requests = nacks.map { "\($0.frameSeq):" + $0.missing.map(String.init).joined(separator: ",") }
                XCTAssertEqual(requests.isEmpty ? "-" : requests.joined(separator: "|"), fields[10], "line \(line + 1)")
            default: XCTFail("Unknown trace command \(command)")
            }
        }
    }

    func testRedundantRepairsAreSeparateFromDeliveredRepairsAndDrops() {
        enableRepair()
        add(seq: 1, index: 0, count: 3, byte: 1)
        add(seq: 1, index: 0, count: 3, byte: 1, retransmit: true)
        add(seq: 1, index: 2, count: 3, byte: 3, retransmit: true)
        add(seq: 1, index: 2, count: 3, byte: 3)
        add(seq: 1, index: 1, count: 3, byte: 2)
        add(seq: 2, index: 0, count: 2, byte: 4)
        add(seq: 3, index: 0, count: 1, byte: 6, keyframe: true)
        // One delivered and one abandoned. The latter is not a duplicate.
        add(seq: 1, index: 0, count: 3, byte: 1, retransmit: true)
        add(seq: 2, index: 1, count: 2, byte: 5, retransmit: true)
        add(seq: 1, index: 2, count: 3, byte: 3)
        add(seq: 1, index: 1, count: 3, byte: 2)
        add(seq: 1, index: 0, count: 2, byte: 1, retransmit: true)
        let counts = assembler.counters.withLock { $0 }
        XCTAssertEqual(counts.fragsRepaired, 1)
        XCTAssertEqual(counts.framesDropped, 1)
        XCTAssertEqual(counts.fragsLost, 1)
        XCTAssertEqual(completed, [Data([1, 2, 3]), Data([6])])
        // A new epoch can reuse the numbers. Old replies stay out of its totals.
        add(seq: 1, index: 0, count: 3, epoch: 2, byte: 1)
        add(seq: 1, index: 2, count: 3, epoch: 1, byte: 3, retransmit: true)
        add(seq: 1, index: 2, count: 3, epoch: 2, byte: 3)
        let extra = assembler.extraRepairs.withLock { $0 }
        XCTAssertEqual(extra.alreadyPresent, 1)
        XCTAssertEqual(extra.afterDelivery, 1)
        XCTAssertEqual(extra.originalAfterRepair, 2)
    }

    func testAnArrivingPieceIsExcludedFromTheFirstRequestAndRetry() {
        for fps in [60, 120] {
            enableRepair()
            assembler.framePeriodUs = 1_000_000 / UInt64(fps)
            assembler.rttUs = { 5_000 }
            add(seq: 1, index: 0, count: 4, byte: 0)
            now = assembler.framePeriodUs
            add(seq: 1, index: 1, count: 4, byte: 1)
            XCTAssertEqual(nacks.map(\.missing), [[2, 3]])
            now += 10_000
            add(seq: 1, index: 2, count: 4, byte: 2, retransmit: true)
            XCTAssertEqual(nacks.map(\.missing), [[2, 3], [3]])
            now += 5_000
            add(seq: 1, index: 3, count: 4, byte: 3, retransmit: true)
            XCTAssertEqual(completed.last, Data([0, 1, 2, 3]))
            XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
        }
    }

    func testAFrameCompletedAtItsRetryNeedsNoOtherRequest() {
        for key in [false, true] {
            enableRepair()
            assembler.rttUs = { 10_000 }
            add(seq: 1, index: 0, count: 3, byte: 0, keyframe: key)
            add(seq: 1, index: 2, count: 3, byte: 2, keyframe: key)
            now = 15_000
            add(seq: 1, index: 1, count: 3, byte: 1, retransmit: true, keyframe: key)
            XCTAssertEqual(nacks.map(\.missing), [[1]])
            XCTAssertEqual(completed.last, Data([0, 1, 2]))
        }
    }

    func testFirstGapRequestsOnlyProvenMissingIndices() {
        enableRepair()
        add(seq: 1, index: 2, count: 100, byte: 3)
        XCTAssertEqual(nacks, [Nack(streamEpoch: 1, frameSeq: 1, fragCount: 100, missing: [0, 1])])
        add(seq: 1, index: 2, count: 100, byte: 3)
        XCTAssertEqual(nacks.count, 1)
        XCTAssertEqual(assembler.counters.withLock { $0.fragsReceived }, 1)
    }

    func testRetransmitCompletesHeldFramesInOrder() {
        enableRepair()
        add(seq: 1, index: 0, count: 2, byte: 1)
        now = 10_000
        add(seq: 2, index: 0, count: 1, byte: 3)
        XCTAssertTrue(completed.isEmpty)
        XCTAssertEqual(nacks.first?.missing, [1])
        now = 12_000
        add(seq: 1, index: 1, count: 2, byte: 2, retransmit: true)
        XCTAssertEqual(completed, [Data([1, 2]), Data([3])])
        let counts = assembler.counters.withLock { $0 }
        XCTAssertEqual(counts.framesComplete, 2)
        XCTAssertEqual(counts.framesDropped, 0)
        XCTAssertEqual(counts.fragsRepaired, 1)
        XCTAssertEqual(counts.fragsReceived, 2)
        XCTAssertEqual(counts.assemblerDepth, 0)
    }

    /// While repairs keep arriving for other frames, a frame whose own
    /// replacement never comes expires at its deadline.
    func testDeadlineDropsMissingFrameAndReleasesQueue() {
        enableRepair()
        add(seq: 1, index: 1, count: 2, byte: 1)
        now = 2_000
        add(seq: 2, index: 1, count: 2, byte: 2)
        now = 4_000
        add(seq: 2, index: 0, count: 2, byte: 3, retransmit: true)
        now = 12_000
        add(seq: 3, index: 1, count: 2, byte: 4)
        now = 14_000
        add(seq: 3, index: 0, count: 2, byte: 5, retransmit: true)
        assembler.tick(at: 24_999)
        XCTAssertTrue(completed.isEmpty)
        assembler.tick(at: 25_000)
        XCTAssertEqual(completed, [Data([3, 2]), Data([5, 4])])
        XCTAssertEqual(keyframes, 1)
        now = 26_000
        add(seq: 1, index: 0, count: 2, byte: 6, retransmit: true)
        XCTAssertEqual(completed.count, 2)
        let counts = assembler.counters.withLock { $0 }
        XCTAssertEqual(counts.framesDropped, 1)
        XCTAssertEqual(counts.fragsLost, 1)
        XCTAssertEqual(counts.fragsRepaired, 2)
    }

    /// WiFi can hold the uplink for about 100 ms. With no repair arriving for
    /// any frame, the deadline waits and a late replacement still completes
    /// its frame; the wait is bounded at 100 ms past the deadline.
    func testSilentRepairPathDelaysTheDeadlineWithinItsAllowance() {
        enableRepair()
        add(seq: 1, index: 1, count: 2, byte: 2)
        now = 1_000
        add(seq: 2, index: 0, count: 1, byte: 3)
        assembler.tick(at: 60_000)
        XCTAssertTrue(completed.isEmpty)
        now = 61_000
        add(seq: 1, index: 0, count: 2, byte: 1, retransmit: true)
        XCTAssertEqual(completed, [Data([1, 2]), Data([3])])
        XCTAssertEqual(keyframes, 0)

        enableRepair()
        add(seq: 1, index: 1, count: 2, byte: 2)
        now = 1_000
        add(seq: 2, index: 0, count: 1, byte: 3)
        assembler.tick(at: 124_999)
        XCTAssertEqual(keyframes, 0)
        assembler.tick(at: 125_000)
        XCTAssertEqual(keyframes, 1)
    }

    func testNackRetriesOnceAfterRTTPlusFiveMilliseconds() {
        enableRepair()
        add(seq: 1, index: 1, count: 2, byte: 2)
        assembler.tick(at: 14_999)
        XCTAssertEqual(nacks.count, 1)
        assembler.tick(at: 15_000)
        XCTAssertEqual(nacks.count, 2)
        XCTAssertEqual(nacks[1].missing, [0])
        assembler.tick(at: 20_000)
        XCTAssertEqual(nacks.count, 2)
        assembler.tick(at: 60_000)
        XCTAssertEqual(nacks.count, 2, "one retry, even while the repair path is silent")
        // Nothing newer waits, so at its deadline the frame is asked for again.
        assembler.tick(at: 125_000)
        XCTAssertEqual(nacks.count, 3)
        XCTAssertEqual(keyframes, 0)
    }

    func testMissingTailIsDetectedWithoutAnotherDatagram() {
        enableRepair()
        add(seq: 1, index: 0, count: 2, byte: 1)
        assembler.tick(at: 16_666)
        XCTAssertTrue(nacks.isEmpty)
        assembler.tick(at: 16_667)
        XCTAssertEqual(nacks.first?.missing, [1])
        // Nothing else arrives, so the frame uses its stall allowance, and
        // then is held rather than dropped: nothing newer waits behind it.
        assembler.tick(at: 141_666)
        XCTAssertEqual(nacks.count, 2)
        assembler.tick(at: 141_667)
        XCTAssertEqual(nacks.count, 3)
        XCTAssertEqual(keyframes, 0)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
    }

    /// A still desktop sends a frame every few hundred milliseconds, and WiFi
    /// power saving can hold a repair as long. One iPad asked for 500
    /// keyframes in an afternoon, nearly all while its desktop was still.
    func testStillDesktopWaitsForALateRepairInsteadOfAKeyframe() {
        enableRepair()
        var seq: UInt32 = 1
        for frameStart in stride(from: UInt64(0), to: 2_000_000, by: 250_000) {
            now = frameStart
            add(seq: seq, index: 0, count: 2, byte: 1)
            // The tail is lost; its repair arrives 150 ms after the request.
            for at in stride(from: frameStart, to: frameStart + 167_000, by: 1_000) {
                assembler.tick(at: at)
            }
            now = frameStart + 167_000
            add(seq: seq, index: 1, count: 2, byte: 2, retransmit: true)
            seq += 1
        }
        XCTAssertEqual(completed.count, 8)
        XCTAssertEqual(keyframes, 0)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
    }

    /// A starved PC sent nothing for 350 ms while frames 352 and 353 were
    /// both incomplete, then both repairs. Nothing complete waited behind
    /// them, so dropping 352 gained nothing but an extra keyframe.
    func testTwoIncompleteFramesWaitOutASilentPCWithoutAKeyframe() {
        enableRepair()
        add(seq: 352, index: 1, count: 2, byte: 2)
        now = 16_667
        add(seq: 353, index: 1, count: 2, byte: 4)
        for at in stride(from: UInt64(16_667), to: 366_667, by: 1_000) { assembler.tick(at: at) }
        XCTAssertTrue(completed.isEmpty)
        XCTAssertEqual(keyframes, 0)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
        now = 366_667
        add(seq: 352, index: 0, count: 2, byte: 1, retransmit: true)
        add(seq: 353, index: 0, count: 2, byte: 3, retransmit: true)
        XCTAssertEqual(completed, [Data([1, 2]), Data([3, 4])])
        XCTAssertEqual(keyframes, 0)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
    }

    /// With a complete frame waiting behind them, the incomplete frames keep
    /// the stall allowance: each is dropped 100 ms past its deadline.
    func testACompleteFrameBehindIncompleteOnesIsNotHeldBack() {
        enableRepair()
        add(seq: 352, index: 1, count: 2, byte: 2)
        now = 16_667
        add(seq: 353, index: 1, count: 2, byte: 4)
        now = 33_334
        add(seq: 354, index: 0, count: 1, byte: 5)
        assembler.tick(at: 124_999)
        XCTAssertEqual(keyframes, 0)
        assembler.tick(at: 125_000)
        XCTAssertEqual(keyframes, 1)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
        assembler.tick(at: 141_666)
        XCTAssertTrue(completed.isEmpty)
        assembler.tick(at: 141_667)
        XCTAssertEqual(completed, [Data([5])])
        XCTAssertEqual(keyframes, 2)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 2)
    }

    /// A dead stream still recovers. The first hold deadline a second past
    /// the gap (1.1 s with the hold's retry cadence) retires both frames with
    /// one keyframe request, and the keyframe is shown.
    func testADeadStreamGivesUpOnceWithOneKeyframeRequest() {
        enableRepair()
        add(seq: 352, index: 1, count: 2, byte: 2)
        now = 16_667
        add(seq: 353, index: 1, count: 2, byte: 4)
        for at in stride(from: UInt64(16_667), to: 1_100_000, by: 1_000) { assembler.tick(at: at) }
        XCTAssertEqual(keyframes, 0)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
        for at in stride(from: UInt64(1_100_000), to: 3_000_000, by: 1_000) { assembler.tick(at: at) }
        XCTAssertEqual(keyframes, 1)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 2)
        let nacksBefore = nacks.count
        now = 3_000_000
        add(seq: 353, index: 0, count: 2, byte: 3, retransmit: true)
        XCTAssertTrue(completed.isEmpty, "a late repair for a retired frame is ignored")
        add(seq: 354, index: 0, count: 1, byte: 5, keyframe: true)
        XCTAssertEqual(completed, [Data([5])])
        XCTAssertEqual(keyframes, 1)
        XCTAssertEqual(nacks.count, nacksBefore, "and no longer asked for")
    }

    /// A frame held for a second is retired, but a keyframe arriving behind
    /// it needs no earlier frame. It used to be retired too, and its last
    /// fragment was then ignored.
    func testTheHoldBackstopKeepsAKeyframeThatIsStillArriving() {
        enableRepair()
        add(seq: 352, index: 1, count: 2, byte: 2)
        for at in stride(from: UInt64(1_000), to: 1_090_000, by: 1_000) { assembler.tick(at: at) }
        now = 1_090_000
        add(seq: 353, index: 0, count: 2, byte: 3, keyframe: true)
        assembler.tick(at: 1_100_000)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
        XCTAssertEqual(keyframes, 1)
        now = 1_105_000
        add(seq: 353, index: 1, count: 2, byte: 4, keyframe: true)
        XCTAssertEqual(completed, [Data([3, 4])])
        XCTAssertEqual(keyframes, 1)
    }

    /// A held frame with a complete frame behind it waits one repair window
    /// from the first newer frame's first fragment, partial or not. It used
    /// to wait from the complete frame's, 10 ms longer here.
    func testAHeldFrameWaitsOneWindowFromTheFirstNewerFrame() {
        enableRepair()
        add(seq: 352, index: 1, count: 2, byte: 2)
        assembler.tick(at: 125_000)
        assembler.tick(at: 150_000)
        now = 160_000
        add(seq: 353, index: 1, count: 2, byte: 4)
        now = 170_000
        add(seq: 354, index: 0, count: 1, byte: 5)
        assembler.tick(at: 184_999)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
        XCTAssertEqual(keyframes, 0)
        assembler.tick(at: 185_000)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
        XCTAssertEqual(keyframes, 1)
    }

    /// A frame held with newer frames already behind it goes as soon as a
    /// complete frame arrives: without them it would not have been held.
    func testACompleteFrameEndsAHoldThatNewerFramesOverran() {
        enableRepair()
        add(seq: 352, index: 1, count: 2, byte: 2)
        now = 16_667
        add(seq: 353, index: 1, count: 2, byte: 4)
        assembler.tick(at: 125_000)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
        now = 130_000
        add(seq: 354, index: 0, count: 1, byte: 5)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
        XCTAssertEqual(keyframes, 1)
    }

    /// A complete keyframe needs no earlier frame. Received at 320 ms behind a
    /// held frame, it used to wait out that frame's repair window until 345 ms.
    func testCompleteKeyframeIsShownAtOnceAndRetiresAHeldFrame() {
        enableRepair()
        add(seq: 1, index: 0, count: 2, byte: 1)
        for at in stride(from: UInt64(0), through: 316_667, by: 1_000) { assembler.tick(at: at) }
        XCTAssertTrue(completed.isEmpty)
        now = 320_000
        add(seq: 2, index: 0, count: 1, byte: 2, keyframe: true)
        XCTAssertEqual(completed, [Data([2])], "shown at once")
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
        XCTAssertEqual(keyframes, 0, "the keyframe already replaces the held frame")
        now = 321_000
        add(seq: 1, index: 1, count: 2, byte: 3, retransmit: true)
        XCTAssertEqual(completed.count, 1, "a late repair for a retired frame is ignored")
    }

    func testRepairHoldsAtMostThirtyTwoFrames() {
        enableRepair()
        let bound = UInt32(FrameAssembler.maxPendingFrames)
        XCTAssertEqual(bound, 32)
        add(seq: 1, index: 0, count: 2, byte: 1)
        for seq in UInt32(2)...bound { add(seq: seq, index: 0, count: 1, byte: UInt8(seq)) }
        XCTAssertTrue(completed.isEmpty)
        add(seq: bound + 1, index: 0, count: 1, byte: UInt8(bound + 1))
        XCTAssertEqual(completed, (2...(bound + 1)).map { Data([UInt8($0)]) })
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
        XCTAssertEqual(keyframes, 1)
    }

    private func enableClockWithoutRepair() {
        now = 0
        keyframes = 0
        assembler = FrameAssembler(nowUs: { [weak self] in self?.now ?? 0 })
        assembler.onFrameAssembled = { [weak self] data, _, _, _ in self?.completed.append(data) }
        assembler.onNeedsKeyframe = { [weak self] _, _ in self?.keyframes += 1 }
    }

    /// Over a slow USB tunnel a big keyframe arrives over hundreds of
    /// milliseconds, every fragment in order. Dropping it 100 ms after its
    /// first fragment asked for another keyframe, just as slow.
    func testWithoutRepairAFrameThatKeepsArrivingIsNotDropped() {
        enableClockWithoutRepair()
        for index in UInt16(0)..<10 {
            now = UInt64(index) * 30_000
            assembler.tick(at: now)
            add(seq: 1, index: index, count: 10, byte: UInt8(index), keyframe: true)
        }
        XCTAssertEqual(completed.count, 1)
        XCTAssertEqual(keyframes, 0)
        // A frame whose fragments stop is still dropped 100 ms later.
        now = 400_000
        add(seq: 2, index: 0, count: 2, byte: 1)
        assembler.tick(at: 499_999)
        XCTAssertEqual(keyframes, 0)
        assembler.tick(at: 500_000)
        XCTAssertEqual(keyframes, 1)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
    }

    /// The host sends a keyframe after a frame it could not finish. Once the
    /// keyframe is decoded, the partial frame is no reason for another.
    func testWithoutRepairADeliveredKeyframeDropsOlderPartialsWithoutAnotherRequest() {
        enableClockWithoutRepair()
        add(seq: 1, index: 0, count: 3, byte: 1, keyframe: true)
        add(seq: 2, index: 0, count: 1, byte: 2, keyframe: true)
        XCTAssertEqual(completed.count, 1)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 1)
        XCTAssertEqual(keyframes, 0)
        // A delta frame does not replace the lost reference.
        add(seq: 3, index: 0, count: 2, byte: 3)
        add(seq: 4, index: 0, count: 1, byte: 4)
        XCTAssertEqual(keyframes, 1)
    }

    /// Measured on a physical iPad over WiFi: fragments arrive a few
    /// milliseconds out of order, and a stall releases several frames at once.
    func testLateFragmentCompletesItsFrameAfterABurstOfNewerFrames() {
        enableRepair()
        add(seq: 1, index: 0, count: 2, byte: 1)
        now = 1_000
        for seq in UInt32(2)...4 { add(seq: seq, index: 0, count: 1, byte: UInt8(seq)) }
        XCTAssertTrue(completed.isEmpty)
        now = 3_000
        add(seq: 1, index: 1, count: 2, byte: 5)
        XCTAssertEqual(completed, [Data([1, 5]), Data([2]), Data([3]), Data([4])])
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
        XCTAssertEqual(keyframes, 0)
    }

    func testWideGapIsRequestedInNacksOfAtMostSixtyFour() {
        enableRepair()
        add(seq: 1, index: 65, count: 66, byte: 1)
        XCTAssertEqual(nacks.map(\.missing), [Array(0..<64), [64]])
        XCTAssertTrue(nacks.allSatisfy(\.isValid))
        XCTAssertEqual(keyframes, 0)
        now = 1_000
        add(seq: 2, index: 0, count: 1, byte: 2)
        assembler.tick(at: 125_000)
        XCTAssertEqual(keyframes, 1)
        XCTAssertEqual(assembler.counters.withLock { $0.fragsLost }, 65)
    }

    func testLateFragmentsCompleteAWideGapWithoutAKeyframe() {
        // A 40 Mbps frame is 72 fragments; WiFi held all but the first for
        // longer than a frame period, then delivered them.
        enableRepair()
        add(seq: 1, index: 0, count: 72, byte: 0)
        now = 17_000
        assembler.tick()
        XCTAssertEqual(nacks.map(\.missing), [Array(1...64), Array(65...71)])
        now = 20_000
        for index in UInt16(1)...71 { add(seq: 1, index: index, count: 72, byte: UInt8(index)) }
        XCTAssertEqual(completed.count, 1)
        XCTAssertEqual(keyframes, 0)
        XCTAssertEqual(assembler.counters.withLock { $0.framesDropped }, 0)
    }

    func testRepairDeadlineUsesRTTAndFramePeriodWithEightMillisecondFloor() {
        enableRepair()
        assembler.framePeriodUs = 1_000
        assembler.rttUs = { 100 }
        // Media and repairs keep flowing, so no stall stretches the deadline.
        add(seq: 1, index: 1, count: 2, byte: 1)
        for (at, seq, index, retransmit) in [
            (1_000, 2, 1, false), (2_000, 2, 0, true), (3_000, 3, 0, false), (4_000, 4, 0, false),
            (5_000, 5, 1, false), (6_000, 5, 0, true), (7_000, 6, 0, false),
        ] as [(UInt64, UInt32, UInt16, Bool)] {
            now = at
            let count: UInt16 = [2, 5].contains(seq) ? 2 : 1
            add(seq: seq, index: index, count: count, byte: UInt8(seq), retransmit: retransmit)
        }
        assembler.tick(at: 7_999)
        XCTAssertEqual(keyframes, 0)
        assembler.tick(at: 8_000)
        XCTAssertEqual(keyframes, 1)
    }

    func testJitterExcludesRetransmitsAndReportsActualDepth() {
        enableRepair()
        now = 100_000
        add(seq: 1, index: 0, count: 3, byte: 1)
        now = 101_000
        add(seq: 1, index: 1, count: 3, byte: 2)
        XCTAssertEqual(assembler.counters.withLock { $0.jitterUs }, 62)
        XCTAssertEqual(assembler.counters.withLock { $0.assemblerDepth }, 1)
        now = 102_000
        add(seq: 1, index: 2, count: 3, byte: 3, retransmit: true)
        XCTAssertEqual(assembler.counters.withLock { $0.jitterUs }, 62)
        XCTAssertEqual(assembler.counters.withLock { $0.assemblerDepth }, 0)
    }

    func testAssemblesInOrderAndOutOfOrder() {
        add(seq: 1, index: 0, count: 3, byte: 0xA)
        add(seq: 1, index: 2, count: 3, byte: 0xC)
        add(seq: 1, index: 1, count: 3, byte: 0xB)
        XCTAssertEqual(completed, [Data([0xA, 0xB, 0xC])])

        add(seq: 2, index: 0, count: 1, byte: 0xD)
        XCTAssertEqual(completed.last, Data([0xD]))
    }

    func testDuplicateOfCompletedFrameIsIgnored() {
        add(seq: 1, index: 0, count: 1, byte: 0xA)
        add(seq: 1, index: 0, count: 1, byte: 0xA)
        XCTAssertEqual(completed.count, 1)
    }

    func testStaleSeqDroppedButBigBackjumpResets() {
        add(seq: 500, index: 0, count: 1, byte: 0xA)
        add(seq: 499, index: 0, count: 1, byte: 0xB)
        XCTAssertEqual(completed.count, 1, "stale frame within the gap must be dropped")

        add(seq: 1, index: 0, count: 1, byte: 0xC)
        XCTAssertEqual(completed.count, 2, "seq back-jump beyond the gap is a stream restart")
        XCTAssertEqual(completed.last, Data([0xC]))
    }

    func testHigherEpochResetsLowerEpochDropped() {
        add(seq: 900, index: 0, count: 1, epoch: 5, byte: 0xA)
        add(seq: 1, index: 0, count: 1, epoch: 6, byte: 0xB)
        XCTAssertEqual(completed.count, 2, "new epoch must reset and accept small seq")

        add(seq: 901, index: 0, count: 1, epoch: 5, byte: 0xC)
        XCTAssertEqual(completed.count, 2, "stale-epoch fragment must be dropped")
    }

    func testAcceptsFramesUpToTheProtocolFragmentCap() {
        // A 1440p/4K scene-change IDR runs past 1024 fragments. The host
        // fragments against the protocol cap and the wire parser accepts up to
        // it, so an assembler cap below that silently dropped every fragment
        // of such a frame — and with no sync sample the decoder then discarded
        // everything after it too.
        XCTAssertEqual(
            FrameAssembler.maxFragmentCount, MediaHeader.maxFragCount,
            "the assembler cap must match the protocol cap the host sends against"
        )

        let count: UInt16 = 2000
        for index in 0..<count {
            add(seq: 1, index: index, count: count, byte: 0xA)
        }
        XCTAssertEqual(completed.count, 1, "a large but legal frame must assemble")
        XCTAssertEqual(completed.first?.count, Int(count))
    }

    func testOneBogusEpochCannotStrandTheStream() {
        add(seq: 10, index: 0, count: 1, epoch: 5, byte: 0xA)
        XCTAssertEqual(completed.count, 1)

        // One corrupted or spoofed fragment claiming the maximum epoch.
        add(seq: 11, index: 0, count: 1, epoch: .max, byte: 0xFF)
        let afterPoison = completed.count

        // The real stream is now "stale" against an epoch the host can never
        // reach. It must not stay that way for the rest of the session.
        for i in 0..<UInt32(600) {
            add(seq: 100 + i, index: 0, count: 1, epoch: 5, byte: 0xB)
        }
        XCTAssertGreaterThan(
            completed.count, afterPoison,
            "the assembler must re-sync to the live stream instead of freezing forever"
        )

        // And it keeps flowing afterwards.
        let beforeTail = completed.count
        add(seq: 900, index: 0, count: 1, epoch: 5, byte: 0xC)
        XCTAssertEqual(completed.count, beforeTail + 1)
        XCTAssertEqual(completed.last, Data([0xC]))
    }

    func testInterleavedStragglersNeverTripTheResync() {
        add(seq: 1, index: 0, count: 1, epoch: 7, byte: 0xA)

        // A real restart: epoch 8 is live while epoch-7 stragglers keep
        // arriving. Far more stale drops than the resync threshold, but the
        // accepted fragments in between must keep resetting the streak.
        for i in 0..<UInt32(1200) {
            add(seq: 1000 + i, index: 0, count: 1, epoch: 8, byte: 0xB)
            add(seq: 500 + i, index: 0, count: 1, epoch: 7, byte: 0xC)
        }
        XCTAssertFalse(
            completed.contains(Data([0xC])),
            "old-run stragglers must never be accepted while the new run is live"
        )
    }

    func testCompletionEvictsOlderPartials() {
        add(seq: 1, index: 0, count: 2, byte: 0xA)
        add(seq: 2, index: 0, count: 1, byte: 0xB)
        XCTAssertEqual(completed, [Data([0xB])])

        // The evicted frame's late fragment is now stale.
        add(seq: 1, index: 1, count: 2, byte: 0xC)
        XCTAssertEqual(completed.count, 1)
    }

    func testMismatchedFragmentCountDoesNotWipeProgress() {
        add(seq: 1, index: 0, count: 3, byte: 0xA)
        add(seq: 1, index: 1, count: 2, byte: 0xB) // conflicting count — ignored
        XCTAssertTrue(diagnostics.contains { $0.contains("mismatched count") })

        add(seq: 1, index: 1, count: 3, byte: 0xB)
        add(seq: 1, index: 2, count: 3, byte: 0xC)
        XCTAssertEqual(completed, [Data([0xA, 0xB, 0xC])], "first-seen count must win")
    }

    func testInvalidFragmentsRejected() {
        add(seq: 1, index: 0, count: 0, byte: 0xA)
        add(seq: 1, index: 2, count: 2, byte: 0xA)
        XCTAssertTrue(completed.isEmpty)
        XCTAssertEqual(diagnostics.count, 2)
    }

    func testFragmentCountAboveCapRejected() {
        add(seq: 1, index: 0, count: FrameAssembler.maxFragmentCount + 1, byte: 0xA)
        XCTAssertTrue(completed.isEmpty)
        XCTAssertTrue(diagnostics.contains { $0.contains("exceeds cap") })
    }

    func testPendingFrameCapDropsOldestFirst() {
        // Fill the pending table with partial frames.
        for seq in 1...UInt32(FrameAssembler.maxPendingFrames) {
            add(seq: seq, index: 0, count: 2, byte: UInt8(seq))
        }
        // One more forces the oldest (seq 1) out.
        add(seq: 100, index: 0, count: 2, byte: 0x64)
        XCTAssertTrue(diagnostics.contains { $0.contains("capacity") })

        // seq 1 can no longer complete…
        add(seq: 1, index: 1, count: 2, byte: 0x01)
        XCTAssertTrue(completed.isEmpty)

        // …but seq 100 still can.
        add(seq: 100, index: 1, count: 2, byte: 0x65)
        XCTAssertEqual(completed, [Data([0x64, 0x65])])
    }

    func testResetClearsEpochAndState() {
        add(seq: 5, index: 0, count: 2, epoch: 9, byte: 0xA)
        assembler.reset()
        add(seq: 1, index: 0, count: 1, epoch: 2, byte: 0xB)
        XCTAssertEqual(completed, [Data([0xB])], "any epoch must be accepted after reset")
    }

    /// An older PC sends these for every frame it fragments differently:
    /// the first is logged, the rest are counted for the stream summary,
    /// across a stream restart too.
    func testMismatchedCountsAreLoggedOnceAndCounted() {
        for seq in UInt32(1)...5 {
            add(seq: seq, index: 0, count: 3, byte: 0xA)
            add(seq: seq, index: 1, count: 2, byte: 0xB)
        }
        assembler.reset()
        add(seq: 9, index: 0, count: 3, byte: 0xA)
        add(seq: 9, index: 1, count: 2, byte: 0xB)
        let logged = diagnostics.filter { $0.contains("mismatched count") }
        XCTAssertEqual(logged, ["Ignored fragment for seq=1 with mismatched count 2 (frame has 3);"
            + " later ones this session are counted in the stream summary"])
        XCTAssertEqual(assembler.mismatchedCountFragments.withLock { $0 }, 6)
        XCTAssertEqual(FrameAssembler().mismatchedCountFragments.withLock { $0 }, 0, "a new session starts at zero")
    }

    /// The session's first keyframe loses fragments for good, and the frames
    /// after it never complete either. 2 s after the first fragment, and
    /// again every 2 s while fragments still arrive, the app hears which
    /// fragments are missing, so it can ask for a fresh keyframe. A
    /// completed frame ends it.
    func testAFirstFrameThatNeverCompletesIsReportedWithItsMissingFragments() {
        now = 0
        assembler = FrameAssembler(nowUs: { [weak self] in self?.now ?? 0 })
        assembler.onFrameAssembled = { [weak self] data, _, _, _ in self?.completed.append(data) }
        var reports: [(epoch: UInt32, missing: String)] = []
        assembler.onNoFrameYet = { reports.append(($0, $1)) }

        for index: UInt16 in [0, 1, 3] { add(seq: 1, index: index, count: 5, epoch: 7, byte: 1, keyframe: true) }
        now = 200_000
        assembler.tick()
        now = 1_000_000
        add(seq: 2, index: 0, count: 2, epoch: 7, byte: 2)
        now = 1_999_999
        assembler.tick()
        XCTAssertTrue(reports.isEmpty, "\(reports)")

        now = 2_000_000
        assembler.tick()
        XCTAssertEqual(reports.map(\.epoch), [7])
        XCTAssertEqual(reports.first?.missing, "seq=1 keyframe dropped with 3/5 fragments, missing 2,4;"
            + " seq=2 dropped with 1/2 fragments, missing 1; largest fragment 1 bytes")

        // Nothing arrived since: no second report, however long it waits.
        now = 9_000_000
        assembler.tick()
        XCTAssertEqual(reports.count, 1)
        // Video again: reported at once, as 2 s have passed.
        add(seq: 3, index: 1, count: 2, epoch: 7, byte: 3)
        XCTAssertEqual(reports.count, 2)

        add(seq: 4, index: 0, count: 1, epoch: 7, byte: 4)
        XCTAssertEqual(completed, [Data([4])])
        for step in UInt64(1)...5 {
            now = 9_000_000 + step * 2_000_000
            add(seq: 4 + UInt32(step), index: 0, count: 2, epoch: 7, byte: 5)
            assembler.tick()
        }
        XCTAssertEqual(reports.count, 2, "a frame completed")
    }

    /// With repair on, the missing fragment is asked for as before; the
    /// report names it once the frame has waited 2 s without completing.
    func testARepairedSessionAlsoReportsAFirstKeyframeThatNeverCompletes() {
        enableRepair()
        var reports: [String] = []
        assembler.onNoFrameYet = { _, missing in reports.append(missing) }
        add(seq: 1, index: 0, count: 3, byte: 1, keyframe: true)
        add(seq: 1, index: 2, count: 3, byte: 3, keyframe: true)
        while now < 1_990_000 {
            now += 10_000
            assembler.tick()
        }
        XCTAssertTrue(reports.isEmpty, "\(reports)")
        XCTAssertEqual(nacks.first?.missing, [1])
        now = 2_000_000
        add(seq: 2, index: 0, count: 2, byte: 4)
        XCTAssertEqual(reports.count, 1, "\(reports)")
        XCTAssertTrue(reports.first?.hasPrefix("seq=1 keyframe dropped with 2/3 fragments, missing 1;") == true, "\(reports)")
        XCTAssertTrue(completed.isEmpty)
    }

    /// Over the cable a large first keyframe can take longer than 2 s to
    /// arrive, in order and without loss. That isn't a frame that never
    /// completes: no report, so no request for another keyframe that would
    /// only queue behind it.
    func testAKeyframeStillArrivingInOrderIsNotReported() {
        now = 0
        assembler = FrameAssembler(nowUs: { [weak self] in self?.now ?? 0 })
        assembler.onFrameAssembled = { [weak self] data, _, _, _ in self?.completed.append(data) }
        var reports: [String] = []
        assembler.onNoFrameYet = { _, missing in reports.append(missing) }
        for index in UInt16(0)..<350 {
            now = UInt64(index) * 10_000
            add(seq: 1, index: index, count: 350, byte: 1, keyframe: true)
            now += 5_000
            assembler.tick()
        }
        XCTAssertEqual(reports, [])
        XCTAssertEqual(completed.count, 1, "the keyframe arrived whole after 3.5 s")
    }

    /// The same keyframe stalls with its tail missing for good: it is
    /// reported as soon as it has stopped arriving and is dropped.
    func testAKeyframeThatStopsArrivingIsReported() {
        now = 0
        assembler = FrameAssembler(nowUs: { [weak self] in self?.now ?? 0 })
        var reports: [String] = []
        assembler.onNoFrameYet = { _, missing in reports.append(missing) }
        for index in UInt16(0)..<250 {
            now = UInt64(index) * 10_000
            add(seq: 1, index: index, count: 350, byte: 1, keyframe: true)
            assembler.tick()
        }
        XCTAssertEqual(reports, [], "still arriving at 2.49 s")
        now = 2_600_000
        assembler.tick()
        XCTAssertEqual(reports, ["seq=1 keyframe dropped with 250/350 fragments, missing 250-349; largest fragment 1 bytes"])
    }

    func testMissingFragmentsAreListedAsRanges() {
        XCTAssertEqual(FrameAssembler.ranges([0, 1, 2, 5, 7, 8]), "0-2,5,7-8")
        XCTAssertEqual(FrameAssembler.ranges(stride(from: 0, to: 40, by: 4).map { UInt16($0) }),
                       "0,4,8,12,16,20,24,28 and 2 more ranges")
        XCTAssertEqual(FrameAssembler.ranges([UInt16.max - 1, UInt16.max]), "65534-65535")
        XCTAssertEqual(FrameAssembler.ranges([]), "")
    }
}

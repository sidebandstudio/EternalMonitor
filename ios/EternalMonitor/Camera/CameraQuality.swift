import Foundation

/// How sharp the camera's picture is: 1080 lines, or 720 when the program
/// takes no more, the device is warm or the network carries less.
struct CameraQuality: Equatable {
    /// Why the picture is less sharp than the program would take.
    enum Limit { case warm, network }

    /// Bits a second for each size, from the least that still looks right.
    private static let rates: [Int: ClosedRange<Int>] = [1080: 2_500_000...6_000_000, 720: 700_000...3_000_000]
    /// With less than this share of the pieces missing at the first try, the
    /// picture may need more. Wi-Fi always misses some, and they are sent
    /// again.
    private static let fewMissed = 0.02
    /// With more than this it needs less.
    private static let tooManyMissed = 0.1
    /// How long the network has to be good before the picture may need more.
    private static let goodFor: TimeInterval = 3
    /// 1080 lines come back only after this long, so that the picture doesn't
    /// change back and forth.
    private static let sharpAgainAfter: TimeInterval = 20

    /// The lines the program takes.
    var wanted = 1080
    var isWarm = false
    private(set) var rate = 5_000_000
    private var networkIsWeak = false
    private var good: Date?
    private var last: CameraReport?

    /// The short side of the picture.
    var lines: Int { wanted <= 720 || isWarm || networkIsWeak ? 720 : 1080 }

    var limit: Limit? {
        guard wanted > 720 else { return nil }
        return isWarm ? .warm : networkIsWeak ? .network : nil
    }

    var bitRate: Int {
        let range = Self.rates[lines]!
        return min(max(rate, range.lowerBound), range.upperBound)
    }

    /// The PC says what arrived. The numbers grow within an epoch.
    mutating func heard(_ report: CameraReport, at now: Date) {
        defer { last = report }
        guard let last, last.epoch == report.epoch, report.received >= last.received, report.missed >= last.missed else {
            good = nil
            return
        }
        let (arrived, missed) = (Double(report.received - last.received), Double(report.missed - last.missed))
        guard arrived + missed > 0 else { return }
        let share = missed / (arrived + missed)
        guard share <= Self.fewMissed else {
            good = nil
            // Sending again wasn't enough, either.
            let isBroken = report.needsWholePicture && !last.needsWholePicture
            guard share > Self.tooManyMissed || isBroken else { return }
            // Less than 720 lines need is less than anybody can use.
            rate = max(Int(Double(bitRate) * (1 - max(share, 0.2) / 2)), Self.rates[720]!.lowerBound)
            if rate < Self.rates[1080]!.lowerBound { networkIsWeak = true }
            return
        }
        let since = good ?? now
        good = since
        guard now.timeIntervalSince(since) >= Self.goodFor else { return }
        rate = min(rate * 21 / 20, Self.rates[1080]!.upperBound)
        if networkIsWeak, now.timeIntervalSince(since) >= Self.sharpAgainAfter { networkIsWeak = false }
    }
}

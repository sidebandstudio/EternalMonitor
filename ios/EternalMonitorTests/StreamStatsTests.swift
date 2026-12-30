import XCTest
@testable import EternalMonitor

final class StreamStatsTests: XCTestCase {
    func testLossBoundariesWithoutADelayMeasurement() {
        for (limit, bars) in [(1.0, 3), (3.0, 2), (10.0, 1)] {
            XCTAssertEqual(StreamStats.bars(lossPercent: limit.nextDown, rttMs: nil), bars + 1)
            XCTAssertEqual(StreamStats.bars(lossPercent: limit, rttMs: nil), bars)
            XCTAssertEqual(StreamStats.bars(lossPercent: limit, rttMs: 0), bars)
        }
    }

    func testDelayBoundariesOnALosslessLink() {
        for (limit, bars) in [(30.0, 3), (60.0, 2), (120.0, 1)] {
            XCTAssertEqual(StreamStats.bars(lossPercent: 0, rttMs: limit.nextDown), bars + 1)
            XCTAssertEqual(StreamStats.bars(lossPercent: 0, rttMs: limit), bars)
        }
    }

    func testTheWorseMeasurementWins() {
        XCTAssertEqual(StreamStats.bars(lossPercent: 1, rttMs: 60), 2)
        XCTAssertEqual(StreamStats.bars(lossPercent: 3, rttMs: 30), 2)
        XCTAssertEqual(StreamStats.bars(lossPercent: 3, rttMs: 120), 1)
        XCTAssertEqual(StreamStats.bars(lossPercent: 10, rttMs: 60), 1)
    }
}

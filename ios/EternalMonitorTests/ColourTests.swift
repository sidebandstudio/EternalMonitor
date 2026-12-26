import MetalKit
import XCTest
@testable import EternalMonitor

/// Known colours from a PC to the pixels on the screen. The streams in
/// `proto/testdata/colours` have 32 of them, eight in a row. The PC's tests
/// hold its own conversion against the same files (`encoder/colours.rs`), so
/// a side that changes its colour table alone fails.
final class ColourTests: XCTestCase {
    static let colours: [[Int]] = [
        [0, 0, 0], [255, 255, 255], [255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [0, 255, 255], [255, 0, 255],
        [200, 120, 40], [90, 60, 200], [240, 200, 180], [120, 80, 60], [30, 215, 96], [88, 101, 242], [255, 69, 0], [0, 120, 215],
    ] + (1...16).map { [Int](repeating: $0 * 15, count: 3) }

    /// What streams `name`, and the `more` and `hostCaps` of its session.
    private struct Computer {
        let name: String
        var more: UInt32 = 0
        var hostCaps: UInt16 = 0

        var isAlwaysBT601: Bool {
            ControlChannel.SessionInfo(sessionId: 1, hostName: "", heartbeatIntervalMs: 0, reportIntervalMs: 0, livenessTimeoutMs: 0,
                                       streamConfig: .init(), hostCaps: hostCaps, more: more, authToken: Data()).isAlwaysBT601
        }
    }

    private static let computers = [
        Computer(name: "bt709", more: HelloAck.moreColours),
        // The graphics card converts, with BT.601, and says so.
        Computer(name: "nvidia", more: HelloAck.moreColours),
        Computer(name: "nvidia"),
        // BT.601: one says nothing, the other, with an AMD card, BT.709.
        Computer(name: "older-pc"),
        Computer(name: "older-amd"),
        Computer(name: "bt709", hostCaps: HelloAck.hostCapMac),
    ]

    private func stream(_ computer: Computer, _ codec: String = "h264") throws -> Data {
        try Data(contentsOf: XCTUnwrap(Bundle(for: Self.self).url(
            forResource: computer.name, withExtension: codec, subdirectory: "testdata/colours")))
    }

    func testEveryComputersColoursAreShownRight() throws {
        let screen = try Screen()
        for codec in ["h264", "h265"] {
            for computer in Self.computers {
                let shown = try screen.shows([stream(computer, codec)], isAlwaysBT601: computer.isAlwaysBT601).colours()
                XCTAssertLessThanOrEqual(Self.furthest(shown), 3, "\(computer) \(codec)")
            }
        }
    }

    /// The PC picks another encoder in the middle: the live decoder can take
    /// the new format without a new session.
    func testTheTableChangesWithTheStream() throws {
        let screen = try Screen()
        let ours = try stream(Self.computers[0]), card = try stream(Self.computers[1])
        for streams in [[ours, card], [ours, card, ours], [card, ours]] {
            XCTAssertLessThanOrEqual(Self.furthest(try screen.shows(streams, isAlwaysBT601: false).colours()), 3)
        }
    }

    @MainActor
    func testTheSessionSaysHowThePCConverts() async throws {
        let screen = try Screen()
        for computer in Self.computers {
            let manager = ConnectionManager()
            let host = FakeUDPHost()
            manager.connect(host: "127.0.0.1", port: host.port)
            let accepted = await Task.detached { host.acceptSession(hostCaps: computer.hostCaps, more: computer.more) }.value
            XCTAssertTrue(accepted)
            let frame = try stream(computer)
            let sending = Task.detached { host.sendKeyframe(frame) { Task.isCancelled } }
            let deadline = Date().addingTimeInterval(20)
            var shown = manager.frameSlot.take()
            while shown == nil, Date() < deadline {
                try await Task.sleep(nanoseconds: 10_000_000)
                shown = manager.frameSlot.take()
            }
            sending.cancel()
            manager.cancel()
            let colours = try screen.drawn(XCTUnwrap(shown, computer.name)).colours()
            XCTAssertLessThanOrEqual(Self.furthest(colours), 3, "\(computer)")
            await sending.value
        }
    }

    /// The furthest any part of a colour is from what the PC had.
    static func furthest(_ shown: [[Int]]) -> Int {
        zip(shown, colours).flatMap { zip($0, $1).map { abs($0 - $1) } }.max() ?? 255
    }

    /// The app's decoder and renderer, without a window.
    final class Screen {
        private let device: MTLDevice
        private let view: MTKView
        private let renderer: MetalRenderer
        private let size: (width: Int, height: Int)

        init(width: Int = 256, height: Int = 128) throws {
            device = try XCTUnwrap(MTLCreateSystemDefaultDevice())
            view = MTKView(frame: CGRect(x: 0, y: 0, width: width, height: height), device: device)
            view.colorPixelFormat = .bgra8Unorm
            view.framebufferOnly = false
            view.isPaused = true
            view.autoResizeDrawable = false
            view.drawableSize = CGSize(width: width, height: height)
            renderer = MetalRenderer(device: device, view: view)
            size = (width, height)
        }

        struct Picture {
            let bgra: [UInt8]
            let width: Int
            let height: Int

            func colours() -> [[Int]] {
                (0..<32).map { index in
                    let x = (index % 8 * 2 + 1) * width / 16, y = (index / 8 * 2 + 1) * height / 8
                    let at = (y * width + x) * 4
                    return [Int(bgra[at + 2]), Int(bgra[at + 1]), Int(bgra[at])]
                }
            }
        }

        /// The last of these pictures, given to one decoder, as drawn.
        func shows(_ streams: [Data], isAlwaysBT601: Bool) throws -> Picture {
            let decoder = VideoDecoder()
            defer { decoder.shutdown() }
            decoder.setAlwaysBT601(isAlwaysBT601)
            var last: CVPixelBuffer?
            for (number, data) in streams.enumerated() {
                let decoded = XCTestExpectation(description: "picture \(number)")
                decoder.onFrameDecoded = { buffer, _, _ in
                    last = buffer
                    decoded.fulfill()
                }
                decoder.decode(packet: FramePacket(seq: UInt32(number), timestampUs: UInt64(number) * 16_667, data: data,
                                                   width: UInt32(size.width), height: UInt32(size.height), isKeyframe: true))
                XCTAssertEqual(XCTWaiter.wait(for: [decoded], timeout: 30), .completed)
            }
            return try drawn(XCTUnwrap(last))
        }

        func drawn(_ buffer: CVPixelBuffer) throws -> Picture {
            let texture = try XCTUnwrap(view.currentDrawable).texture
            let drawn = DispatchSemaphore(value: 0)
            renderer.completedHandlerGate = { drawn.signal() }
            renderer.draw(in: view, pixelBuffer: buffer)
            XCTAssertEqual(drawn.wait(timeout: .now() + 30), .success)

            let row = size.width * 4
            let copy = try XCTUnwrap(device.makeBuffer(length: row * size.height, options: .storageModeShared))
            let commands = try XCTUnwrap(device.makeCommandQueue()?.makeCommandBuffer())
            let blit = try XCTUnwrap(commands.makeBlitCommandEncoder())
            blit.copy(from: texture, sourceSlice: 0, sourceLevel: 0, sourceOrigin: MTLOrigin(),
                      sourceSize: MTLSize(width: size.width, height: size.height, depth: 1),
                      to: copy, destinationOffset: 0, destinationBytesPerRow: row, destinationBytesPerImage: row * size.height)
            blit.endEncoding()
            commands.commit()
            commands.waitUntilCompleted()
            let bytes = UnsafeRawBufferPointer(start: copy.contents(), count: row * size.height)
            return Picture(bgra: Array(bytes), width: size.width, height: size.height)
        }
    }
}

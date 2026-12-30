import AVFoundation
import SwiftUI
import XCTest
@testable import EternalMonitor

/// Oneself on the screen, with a real capture session. A simulator has no
/// camera, so the pictures are a test's.
@MainActor
final class CameraPreviewTests: XCTestCase {
    private final class SessionCamera: CameraSource {
        let pictures = TestCamera()
        let session = AVCaptureSession()
        let preview: CameraPreviewLayer?
        var onPicture: ((CVPixelBuffer, CMTime) -> Void)? {
            get { pictures.onPicture }
            set { pictures.onPicture = newValue }
        }
        var onEnd: ((CameraFeed.End) -> Void)?
        var onHeld: ((Bool) -> Void)?

        init() { preview = CameraPreviewLayer(session: session) }

        func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool {
            pictures.start(side, lines: lines, on: queue)
        }
        func restart() -> Bool { true }
        func stop() { pictures.stop() }
    }

    private func previews(in layer: CALayer) -> [AVCaptureVideoPreviewLayer] {
        ((layer as? AVCaptureVideoPreviewLayer).map { [$0] } ?? []) + (layer.sublayers ?? []).flatMap(previews)
    }

    private func wait(_ what: String, _ done: () -> Bool) async {
        let end = ContinuousClock.now + .seconds(30)
        while !done() {
            guard ContinuousClock.now < end else { return XCTFail("waited for \(what)") }
            try? await Task.sleep(for: .milliseconds(5))
        }
    }

    /// Each view with a layer of its own would connect it to the camera that
    /// runs, and take the last one's away: at the first picture, too.
    func testNoViewChangesTheSessionOfACameraThatRuns() async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        for overPicture in [true, false] {
            let camera = SessionCamera()
            camera.pictures.isDark = true
            let access = CameraModel.Access(status: { .authorized }, request: { true })
            let model = CameraModel(access: access, silence: .seconds(60), settling: .zero, darkness: .seconds(60)) { camera }
            model.connected(to: "STUDIO-PC") { _, _ in }
            let window = UIWindow(windowScene: scene)
            window.rootViewController = UIHostingController(
                rootView: CameraOverlay(model: model, microphone: MicCapture(), overPicture: overPicture, notice: .constant(nil)))
            window.isHidden = false
            defer { window.isHidden = true }

            func isShown() -> Bool {
                let shown = previews(in: window.layer)
                XCTAssertTrue(shown.allSatisfy { $0 === camera.preview }, "another layer has the session")
                XCTAssertTrue(camera.preview?.session === camera.session)
                return shown.count == 1 && shown[0].bounds.width > 0 && shown[0].frame == shown[0].superlayer?.bounds
            }
            /// Long enough for a view that fades out to be gone.
            func staysShown(_ when: String) async {
                await wait("oneself \(when)", isShown)
                let end = ContinuousClock.now + .seconds(1)
                while ContinuousClock.now < end {
                    XCTAssertTrue(isShown(), when)
                    try? await Task.sleep(for: .milliseconds(10))
                }
            }

            model.heard(CameraMessage.wanted, Data([1, 0, 0, 0, 0xD0, 2, 0, 0, 0, 0, 0, 0, 0]))
            model.start(.front)
            if overPicture {
                await wait("compact camera bar") { model.barHeight > 0 }
                XCTAssertFalse(model.previewExpanded)
                XCTAssertTrue(previews(in: window.layer).isEmpty)
                model.previewExpanded = true
            }
            await staysShown("before the first picture")
            camera.pictures.isDark = false
            await wait("the first picture") { model.isOn }
            await staysShown("with pictures")
            model.flip()
            await wait("the other side") { model.phase == .on(.back, limit: nil) }
            await staysShown("on the other side")

            // The bar makes room for a question and comes back.
            model.heard(CameraMessage.wanted, Data([1, 0, 0, 0, 0xD0, 2, 0, 2, 0, 0, 0, 0, 0]))
            await wait("the question") { model.asksAbout != nil }
            try? await Task.sleep(for: .milliseconds(500))
            XCTAssertTrue(camera.preview?.session === camera.session)
            model.answerOther(maySee: true)
            await staysShown("after the question")
            model.disconnected()
            XCTAssertFalse(model.previewExpanded)
        }
    }

    /// The layer is there before the camera is.
    func testTheDevicesCameraHasItsPreviewFromTheStart() throws {
        let preview = try XCTUnwrap(DeviceCamera().preview)
        XCTAssertNotNil(preview.session)
        XCTAssertEqual(preview.videoGravity, .resizeAspectFill)
    }
}

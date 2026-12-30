import AVFoundation

/// Where the pictures come from: the device's camera, or a test's.
protocol CameraSource: AnyObject {
    /// One picture, upright as the device is held. On the queue of `start`.
    var onPicture: ((CVPixelBuffer, CMTime) -> Void)? { get set }
    /// It ended by itself.
    var onEnd: ((CameraFeed.End) -> Void)? { get set }
    /// The system holds the pictures back, or no longer does. It goes on by
    /// itself.
    var onHeld: ((Bool) -> Void)? { get set }
    /// Oneself, for the screen. One for as long as the camera is on: a view
    /// that comes or goes only shows it, and changes nothing about the camera.
    var preview: CameraPreviewLayer? { get }

    /// False when there is no such camera. Also while it runs, to change the
    /// side or how sharp it is.
    func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool
    /// Stops and starts it as it is, after its pictures stayed away. False
    /// when it doesn't run then.
    func restart() -> Bool
    /// The camera is off when this returns.
    func stop()
}

/// The camera's picture of oneself. Views only put it somewhere and take it
/// away. Whoever gives it a session, or takes one, while the camera runs waits
/// for the camera, and on the main thread the camera waits for that in turn:
/// for seconds nothing moves and no picture comes.
final class CameraPreviewLayer: AVCaptureVideoPreviewLayer {
    /// It came to the screen. On the main thread.
    var onShown: (() -> Void)?
}

/// The device's own camera. Every call comes from one queue, and all that
/// changes the session happens there.
final class DeviceCamera: NSObject, CameraSource, AVCaptureVideoDataOutputSampleBufferDelegate {
    var onPicture: ((CVPixelBuffer, CMTime) -> Void)?
    var onEnd: ((CameraFeed.End) -> Void)?
    var onHeld: ((Bool) -> Void)?
    let preview: CameraPreviewLayer?

    private let capture = AVCaptureSession()
    private let output = AVCaptureVideoDataOutput()
    private var rotation: AVCaptureDevice.RotationCoordinator?
    private var rotates: NSKeyValueObservation?
    private var observers: [NSObjectProtocol] = []
    private var dropsSeen: Set<String> = []
    // On the main thread.
    private var filming: (device: AVCaptureDevice, queue: DispatchQueue)?
    private var level: AVCaptureDevice.RotationCoordinator?
    private var levels: NSKeyValueObservation?

    override init() {
        // Before there is a camera in the session, so that it is there from the
        // start and is never connected while the camera runs.
        let preview = CameraPreviewLayer(session: capture)
        preview.videoGravity = .resizeAspectFill
        self.preview = preview
        super.init()
        preview.onShown = { [weak self] in self?.levelsPreview() }
    }

    static func exists(_ side: CameraSide) -> Bool { device(side) != nil }

    private static func device(_ side: CameraSide) -> AVCaptureDevice? {
        AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: side == .front ? .front : .back)
            ?? AVCaptureDevice.DiscoverySession(deviceTypes: [.builtInUltraWideCamera], mediaType: .video,
                                                position: side == .front ? .front : .back).devices.first
    }

    func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool {
        guard let device = Self.device(side), let input = try? AVCaptureDeviceInput(device: device) else { return false }
        let preset: AVCaptureSession.Preset = lines > 720 ? .hd1920x1080 : .hd1280x720
        capture.beginConfiguration()
        // This camera is video-only. Leave the separate audio engines alone.
        capture.automaticallyConfiguresApplicationAudioSession = false
        if (capture.inputs.first as? AVCaptureDeviceInput)?.device != device {
            capture.inputs.forEach(capture.removeInput)
            guard capture.canAddInput(input) else {
                capture.commitConfiguration()
                return false
            }
            capture.addInput(input)
        }
        capture.sessionPreset = capture.canSetSessionPreset(preset) ? preset : .high
        if capture.outputs.isEmpty {
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange]
            output.setSampleBufferDelegate(self, queue: queue)
            guard capture.canAddOutput(output) else {
                capture.commitConfiguration()
                return false
            }
            capture.addOutput(output)
        }
        // Turning the pictures sets up the whole way they take again: while the
        // camera runs that is only for a device that is turned.
        follow(device, on: queue)
        capture.commitConfiguration()
        keepsPace(device)
        if observers.isEmpty { watch(on: queue) }
        if !capture.isRunning { capture.startRunning() }
        return capture.isRunning
    }

    func restart() -> Bool {
        capture.stopRunning()
        capture.startRunning()
        return capture.isRunning
    }

    func stop() {
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        (rotates, rotation) = (nil, nil)
        DispatchQueue.main.async { [self] in (filming, level, levels) = (nil, nil, nil) }
        capture.stopRunning()
        capture.inputs.forEach(capture.removeInput)
    }

    /// No more than 30 pictures a second. In the dark the camera takes fewer.
    private func keepsPace(_ device: AVCaptureDevice) {
        guard (try? device.lockForConfiguration()) != nil else { return }
        let fastest = CMTime(value: 1, timescale: CMTimeScale(CameraFeed.framesPerSecond))
        if device.activeFormat.videoSupportedFrameRateRanges.contains(where: { $0.maxFrameRate >= Double(CameraFeed.framesPerSecond) }) {
            device.activeVideoMinFrameDuration = fastest
        }
        device.unlockForConfiguration()
    }

    /// The picture is level however the device is held.
    private func follow(_ device: AVCaptureDevice, on queue: DispatchQueue) {
        let rotation = AVCaptureDevice.RotationCoordinator(device: device, previewLayer: nil)
        self.rotation = rotation
        let angle = rotation.videoRotationAngleForHorizonLevelCapture
        turn(output.connection(with: .video), to: angle)
        // Mostly the same, until the screen says it.
        turn(preview?.connection, to: angle)
        DispatchQueue.main.async { [self] in
            filming = (device, queue)
            levelsPreview()
        }
        rotates = rotation.observe(\.videoRotationAngleForHorizonLevelCapture) { [weak self] rotation, _ in
            let angle = rotation.videoRotationAngleForHorizonLevelCapture
            queue.async {
                if let self, self.rotation === rotation { self.turn(self.output.connection(with: .video), to: angle) }
            }
        }
    }

    /// Oneself is level on the screen, however the device is held. What the
    /// screen says is for the main thread, the turning isn't.
    private func levelsPreview() {
        guard let filming, let preview, preview.superlayer != nil else { return }
        let level = AVCaptureDevice.RotationCoordinator(device: filming.device, previewLayer: preview)
        self.level = level
        levels = level.observe(\.videoRotationAngleForHorizonLevelPreview, options: .initial) { [weak self] level, _ in
            let angle = level.videoRotationAngleForHorizonLevelPreview
            filming.queue.async {
                // Another camera's angle comes too late.
                guard let self, self.rotation?.device === level.device else { return }
                self.turn(self.preview?.connection, to: angle)
            }
        }
    }

    private func turn(_ connection: AVCaptureConnection?, to angle: CGFloat) {
        guard let connection, connection.videoRotationAngle != angle, connection.isVideoRotationAngleSupported(angle) else { return }
        connection.videoRotationAngle = angle
        CameraFeed.note("turned preview=\(connection.videoPreviewLayer != nil) angle=\(Int(angle)) running=\(capture.isRunning)")
    }

    func watch(on queue: DispatchQueue) {
        for name in [AVCaptureSession.wasInterruptedNotification, AVCaptureSession.runtimeErrorNotification] {
            observers.append(NotificationCenter.default.addObserver(forName: name, object: capture, queue: nil) { [weak self] note in
                CameraFeed.note(Self.words(note))
                let end = Self.end(note)
                queue.async { if let end { self?.onEnd?(end) } else { self?.onHeld?(true) } }
            })
        }
        observers.append(NotificationCenter.default.addObserver(
            forName: AVCaptureSession.interruptionEndedNotification, object: capture, queue: nil
        ) { [weak self] _ in
            CameraFeed.note("interruption ended")
            queue.async { self?.onHeld?(false) }
        })
    }

    /// For the diagnostics.
    static func words(_ note: Notification) -> String {
        if let error = note.userInfo?[AVCaptureSessionErrorKey] as? NSError { return "runtime error domain=\(error.domain) code=\(error.code)" }
        return "interrupted reason=\(note.userInfo?[AVCaptureSessionInterruptionReasonKey] as? Int ?? 0)"
    }

    /// Nil when the app isn't on the screen for the system. That may be for a
    /// moment only, as when it moves to a device's other screen.
    private static func end(_ note: Notification) -> CameraFeed.End? {
        let reason = (note.userInfo?[AVCaptureSessionInterruptionReasonKey] as? Int).flatMap(AVCaptureSession.InterruptionReason.init)
        return switch reason {
        case .videoDeviceNotAvailableInBackground: nil
        case .videoDeviceNotAvailableWithMultipleForegroundApps: .notAlone
        case .videoDeviceNotAvailableDueToSystemPressure: .tooWarm
        default: .noCamera
        }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard let picture = CMSampleBufferGetImageBuffer(sample) else { return }
        onPicture?(picture, CMSampleBufferGetPresentationTimeStamp(sample))
    }

    /// Says each reason once. Without buffers no picture ever comes again.
    func captureOutput(_ output: AVCaptureOutput, didDrop sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        let reason = CMGetAttachment(sample, key: kCMSampleBufferAttachmentKey_DroppedFrameReason, attachmentModeOut: nil) as? String ?? "unknown"
        if dropsSeen.insert(reason).inserted { CameraFeed.note("picture dropped reason=\(reason)") }
    }
}

#if DEBUG
/// A moving picture made here, for tests, screenshots and the simulator,
/// which has no camera: red on the left, blue on the right, and a white bar
/// that goes from left to right.
final class TestCamera: CameraSource {
    var onPicture: ((CVPixelBuffer, CMTime) -> Void)?
    var onEnd: ((CameraFeed.End) -> Void)?
    var onHeld: ((Bool) -> Void)?
    let preview: CameraPreviewLayer? = nil

    var isUpright = false
    /// Starts, and never gives a picture.
    var isDark = false
    private var timer: DispatchSourceTimer?
    private var count = 0

    func start(_ side: CameraSide, lines: Int, on queue: DispatchQueue) -> Bool {
        let long = lines * 16 / 9
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: 1 / Double(CameraFeed.framesPerSecond))
        timer.setEventHandler { [weak self] in
            guard let self, !self.isDark else { return }
            self.count += 1
            let (width, height) = self.isUpright ? (lines, long) : (long, lines)
            guard let picture = Self.picture(width: width, height: height, count: self.count) else { return }
            self.onPicture?(picture, CMTime(value: CMTimeValue(self.count), timescale: CMTimeScale(CameraFeed.framesPerSecond)))
        }
        self.timer?.cancel()
        self.timer = timer
        timer.resume()
        return true
    }

    func restart() -> Bool { true }

    func stop() {
        timer?.cancel()
        timer = nil
    }

    static func picture(width: Int, height: Int, count: Int) -> CVPixelBuffer? {
        var made: CVPixelBuffer?
        CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &made)
        guard let made else { return nil }
        CVPixelBufferLockBaseAddress(made, [])
        defer { CVPixelBufferUnlockBaseAddress(made, []) }
        let bar = width * (count % 60) / 60
        for (plane, rows) in [(0, height), (1, height / 2)] {
            guard let start = CVPixelBufferGetBaseAddressOfPlane(made, plane) else { return nil }
            var line = [UInt8](repeating: 0, count: width)
            for x in 0..<width {
                let isRed = x < width / 2
                line[x] = plane == 0
                    ? (bar..<bar + width / 40).contains(x) ? 235 : isRed ? 82 : 41
                    : x % 2 == 0 ? (isRed ? 90 : 240) : (isRed ? 240 : 110)
            }
            let stride = CVPixelBufferGetBytesPerRowOfPlane(made, plane)
            for row in 0..<rows { memcpy(start + row * stride, line, width) }
        }
        return made
    }
}
#endif

import SwiftUI
import MetalKit
import CoreVideo
import os

/// SwiftUI wrapper for MTKView that renders decoded video frames via Metal.
///
/// Draw-on-demand: the view is paused and redraws only when a new decoded
/// frame lands in the `FrameSlot` (or the drawable size changes) instead of
/// free-running at 120 Hz re-encoding the same texture.
struct MetalView: UIViewRepresentable {
    @EnvironmentObject var connectionManager: ConnectionManager
    @EnvironmentObject var settings: AppSettings

    func makeUIView(context: Context) -> MTKView {
        let view = MTKView()
        guard let device = MTLCreateSystemDefaultDevice() else {
            fatalError("Metal is not supported on this device")
        }

        view.device = device
        view.colorPixelFormat = .bgra8Unorm
        view.framebufferOnly = true
        // Redraw only when told to — new frame or size change.
        view.isPaused = true
        view.enableSetNeedsDisplay = true
        view.backgroundColor = UIColor(red: 0.024, green: 0.027, blue: 0.031, alpha: 1) // Theme.void
        view.clearColor = MTLClearColor(red: 0.024, green: 0.027, blue: 0.031, alpha: 1)

        let renderer = MetalRenderer(device: device, view: view)
        renderer.pictureFit = settings.pictureFit
        context.coordinator.renderer = renderer
        context.coordinator.frameSlot = connectionManager.frameSlot
        context.coordinator.pointer = connectionManager.pointerOverlay
        context.coordinator.attach(view: view)
        view.delegate = context.coordinator

        return view
    }

    func updateUIView(_ uiView: MTKView, context: Context) {
        // Draw-on-demand makes preferredFramesPerSecond irrelevant: presentation
        // cadence follows decoded frames (naturally capped by the stream fps).
        // Fit or Fill changed: redraw the held frame now, not at the next one.
        if let renderer = context.coordinator.renderer, renderer.pictureFit != settings.pictureFit {
            renderer.pictureFit = settings.pictureFit
            uiView.setNeedsDisplay()
        }
    }

    static func dismantleUIView(_ uiView: MTKView, coordinator: Coordinator) {
        coordinator.detach()
    }

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    final class Coordinator: NSObject, MTKViewDelegate {
        var renderer: MetalRenderer?
        /// Direct reference to the shared FrameSlot — avoids crossing @MainActor boundary on the render thread.
        var frameSlot: FrameSlot?
        /// The PC's pointer when this app draws it; each move redraws.
        var pointer: PointerOverlay?

        private weak var view: MTKView?
        private var memoryWarning: NSObjectProtocol?
        /// Coalesces redraw requests: many decoded frames between two main-loop
        /// turns become one setNeedsDisplay.
        private let redrawPending = OSAllocatedUnfairLock(initialState: false)

        func attach(view: MTKView) {
            self.view = view
            frameSlot?.onFrameStored = { [weak self] in
                self?.scheduleRedraw()
            }
            pointer?.onChange = { [weak self] in
                self?.scheduleRedraw()
            }
            // The next decoded frame redraws within a frame period, or the
            // PC's idle keepalive; the screen keeps showing the last one.
            memoryWarning = NotificationCenter.default.addObserver(
                // UIKit posts this on the main thread, where draws run.
                forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: nil
            ) { [weak self] _ in
                self?.renderer?.releaseCachedFrame()
            }
        }

        func detach() {
            frameSlot?.onFrameStored = nil
            pointer?.onChange = nil
            view = nil
            if let memoryWarning { NotificationCenter.default.removeObserver(memoryWarning) }
            memoryWarning = nil
        }

        /// Called from the VideoToolbox callback thread on every stored frame.
        private func scheduleRedraw() {
            let shouldSchedule = redrawPending.withLock { pending -> Bool in
                if pending { return false }
                pending = true
                return true
            }
            guard shouldSchedule else { return }
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.redrawPending.withLock { $0 = false }
                self.view?.setNeedsDisplay()
            }
        }

        func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
            // Redraw the held frame with the letterbox recomputed for the new size.
            view.setNeedsDisplay()
        }

        func draw(in view: MTKView) {
            guard let renderer else { return }
            let pixelBuffer = frameSlot?.take()
            renderer.draw(in: view, pixelBuffer: pixelBuffer, pointer: pointer)
        }
    }
}

// MARK: - Metal Renderer

/// Everything one draw needs, bundled so the pixel buffer and its texture
/// wrappers provably outlive GPU sampling: the command buffer's completion
/// handler retains this until the pass finishes. (Retaining only the raw
/// MTLTexture let VideoToolbox recycle the backing IOSurface mid-draw —
/// tearing and green frames.)
private struct FrameTextures {
    let luma: MTLTexture
    let chroma: MTLTexture
    let cvLuma: CVMetalTexture
    let cvChroma: CVMetalTexture
    let pixelBuffer: CVPixelBuffer
    let width: Int
    let height: Int
    /// 0 = BT.709, 1 = BT.601 — matches the shader's DisplayUniforms.
    let matrixIndex: UInt32
}

/// One draw's textures, held by its command buffer's completion handler
/// together with the texture cache that made them. A CVMetalTexture doesn't
/// keep its cache alive, and CoreVideo crashes if the cache is destroyed
/// while a completion handler is still releasing its textures, as when the
/// picture closes with GPU work outstanding. So the textures go first.
private final class InFlightFrame {
    private var frame: FrameTextures?
    private let cache: CVMetalTextureCache?

    init(_ frame: FrameTextures, cache: CVMetalTextureCache?) {
        self.frame = frame
        self.cache = cache
    }

    deinit { frame = nil }
}

private struct PointerUniforms {
    var rect: SIMD4<Float>
}

/// The current pointer image's textures, made once per image.
private struct PointerTextures {
    let id: UInt32
    let image: MTLTexture
    let invertMask: MTLTexture?
}

private struct DisplayUniforms {
    var scale: SIMD2<Float>
    var matrixIndex: UInt32
    // std140-ish padding so the struct matches the Metal-side layout.
    var _padding: UInt32 = 0
}

final class MetalRenderer {
    private let device: MTLDevice
    private let commandQueue: MTLCommandQueue
    private let pipelineState: MTLRenderPipelineState
    private let pointerPipeline: MTLRenderPipelineState
    private let pointerInvertPipeline: MTLRenderPipelineState
    private var pointerTextures: PointerTextures?
    private(set) var textureCache: CVMetalTextureCache?
    private var currentFrame: FrameTextures?
    /// Read on the main thread, where the paused MTKView draws.
    var pictureFit: PictureFit = .fit
    #if DEBUG
    /// Tests: runs at the start of each later draw's completion handler, on
    /// Metal's thread, to hold the handler past the renderer's teardown.
    var completedHandlerGate: (() -> Void)?
    #endif

    init(device: MTLDevice, view: MTKView) {
        self.device = device

        guard let queue = device.makeCommandQueue() else {
            fatalError("Failed to create Metal command queue")
        }
        self.commandQueue = queue

        // Load shaders
        guard let library = device.makeDefaultLibrary(),
              let vertexFunc = library.makeFunction(name: "fullscreen_vertex"),
              let fragmentFunc = library.makeFunction(name: "display_fragment") else {
            fatalError("Failed to load Metal shaders")
        }

        // Pipeline
        let pipelineDescriptor = MTLRenderPipelineDescriptor()
        pipelineDescriptor.vertexFunction = vertexFunc
        pipelineDescriptor.fragmentFunction = fragmentFunc
        pipelineDescriptor.colorAttachments[0].pixelFormat = view.colorPixelFormat

        do {
            pipelineState = try device.makeRenderPipelineState(descriptor: pipelineDescriptor)
            pointerPipeline = try device.makeRenderPipelineState(
                descriptor: Self.pointerDescriptor(library, fragment: "pointer_fragment", view: view, invert: false))
            pointerInvertPipeline = try device.makeRenderPipelineState(
                descriptor: Self.pointerDescriptor(library, fragment: "pointer_invert_fragment", view: view, invert: true))
        } catch {
            fatalError("Failed to create pipeline state: \(error)")
        }

        // Texture cache for zero-copy CVPixelBuffer → MTLTexture
        var cache: CVMetalTextureCache?
        CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
        textureCache = cache
    }

    // The held frame's textures go before the cache that made them.
    deinit { currentFrame = nil }

    /// Over: source + destination x (1 - source alpha). Invert: source
    /// x (1 - destination) + destination x (1 - source), so white inverts
    /// and black leaves the picture alone.
    private static func pointerDescriptor(_ library: MTLLibrary, fragment: String, view: MTKView,
                                          invert: Bool) -> MTLRenderPipelineDescriptor {
        let descriptor = MTLRenderPipelineDescriptor()
        descriptor.vertexFunction = library.makeFunction(name: "pointer_vertex")
        descriptor.fragmentFunction = library.makeFunction(name: fragment)
        let color = descriptor.colorAttachments[0]!
        color.pixelFormat = view.colorPixelFormat
        color.isBlendingEnabled = true
        color.rgbBlendOperation = .add
        color.alphaBlendOperation = .add
        color.sourceRGBBlendFactor = invert ? .oneMinusDestinationColor : .one
        color.destinationRGBBlendFactor = invert ? .oneMinusSourceColor : .oneMinusSourceAlpha
        color.sourceAlphaBlendFactor = .zero
        color.destinationAlphaBlendFactor = .one
        return descriptor
    }

    func draw(in view: MTKView, pixelBuffer: CVPixelBuffer?, pointer: PointerOverlay? = nil) {
        if let pixelBuffer, let frame = makeFrameTextures(from: pixelBuffer) {
            currentFrame = frame
            // Let the cache recycle textures released by completed draws.
            if let cache = textureCache {
                CVMetalTextureCacheFlush(cache, 0)
            }
        }

        // If no frame yet, skip the draw (paused view keeps its clear color).
        guard let frame = currentFrame else { return }

        guard let drawable = view.currentDrawable,
              let passDescriptor = view.currentRenderPassDescriptor,
              let commandBuffer = commandQueue.makeCommandBuffer(),
              let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: passDescriptor) else {
            return
        }

        var uniforms = DisplayUniforms(
            scale: Self.scale(
                pictureFit,
                video: CGSize(width: frame.width, height: frame.height),
                drawable: view.drawableSize
            ),
            matrixIndex: frame.matrixIndex
        )

        encoder.setRenderPipelineState(pipelineState)
        encoder.setVertexBytes(&uniforms, length: MemoryLayout<DisplayUniforms>.stride, index: 0)
        encoder.setFragmentBytes(&uniforms, length: MemoryLayout<DisplayUniforms>.stride, index: 0)
        encoder.setFragmentTexture(frame.luma, index: 0)
        encoder.setFragmentTexture(frame.chroma, index: 1)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        if let pointer {
            drawPointer(pointer, encoder: encoder, video: CGSize(width: frame.width, height: frame.height),
                        drawable: view.drawableSize)
        }
        encoder.endEncoding()

        // Keep the pixel buffer + texture wrappers alive until the GPU is done
        // sampling them, and their cache alive until they are released.
        let inFlight = InFlightFrame(frame, cache: textureCache)
        #if DEBUG
        let gate = completedHandlerGate
        #endif
        commandBuffer.addCompletedHandler { _ in
            #if DEBUG
            gate?()
            #endif
            _ = inFlight
        }

        commandBuffer.present(drawable)
        commandBuffer.commit()
    }

    private func drawPointer(_ pointer: PointerOverlay, encoder: MTLRenderCommandEncoder, video: CGSize,
                             drawable: CGSize) {
        let snapshot = pointer.snapshot()
        guard snapshot.visible, let image = snapshot.image, let textures = textures(for: image),
              let clip = PointerGeometry.clip(video: video, view: drawable, fit: pictureFit)
        else { return }
        let rect = PointerGeometry.rect(x: snapshot.x, y: snapshot.y, width: image.width, height: image.height,
                                        video: video, view: drawable, fit: pictureFit)
        var uniforms = PointerUniforms(rect: PointerGeometry.ndc(rect, view: drawable))
        // Both passes stay on the picture, out of the letterbox bars.
        encoder.setScissorRect(MTLScissorRect(x: clip.x, y: clip.y, width: clip.width, height: clip.height))
        encoder.setRenderPipelineState(pointerPipeline)
        encoder.setVertexBytes(&uniforms, length: MemoryLayout<PointerUniforms>.stride, index: 0)
        encoder.setFragmentTexture(textures.image, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        if let mask = textures.invertMask {
            encoder.setRenderPipelineState(pointerInvertPipeline)
            encoder.setFragmentTexture(mask, index: 0)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        }
        pointer.noteDrawn(x: snapshot.x, y: snapshot.y)
    }

    private func textures(for image: PointerOverlay.Image) -> PointerTextures? {
        if let cached = pointerTextures, cached.id == image.id { return cached }
        func texture(_ format: MTLPixelFormat, bytes: Data, bytesPerPixel: Int) -> MTLTexture? {
            let descriptor = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: format, width: image.width, height: image.height, mipmapped: false)
            descriptor.usage = .shaderRead
            guard let texture = device.makeTexture(descriptor: descriptor) else { return nil }
            bytes.withUnsafeBytes { raw in
                texture.replace(region: MTLRegionMake2D(0, 0, image.width, image.height), mipmapLevel: 0,
                                withBytes: raw.baseAddress!, bytesPerRow: image.width * bytesPerPixel)
            }
            return texture
        }
        guard let color = texture(.bgra8Unorm, bytes: image.pixels, bytesPerPixel: 4) else { return nil }
        let mask = image.invertMask.flatMap { texture(.r8Unorm, bytes: $0, bytesPerPixel: 1) }
        pointerTextures = PointerTextures(id: image.id, image: color, invertMask: mask)
        return pointerTextures
    }

    /// Whether a decoded frame is held for redraws (resize, rotation).
    var holdsFrame: Bool { currentFrame != nil }

    /// Memory warning: drop the held frame and the texture cache's recycled
    /// textures. At 1440p and up each held frame is several megabytes.
    func releaseCachedFrame() {
        currentFrame = nil
        if let cache = textureCache {
            CVMetalTextureCacheFlush(cache, 0)
        }
    }

    /// Scale that fits `video` inside `drawable` preserving aspect ratio
    /// (letterbox/pillarbox). Pure and unit-tested.
    static func aspectFitScale(video: CGSize, drawable: CGSize) -> SIMD2<Float> {
        guard video.width > 0, video.height > 0, drawable.width > 0, drawable.height > 0 else {
            return SIMD2<Float>(1, 1)
        }
        let videoAspect = video.width / video.height
        let drawableAspect = drawable.width / drawable.height
        if videoAspect > drawableAspect {
            // Video is wider: full width, shrink height (letterbox).
            return SIMD2<Float>(1, Float(drawableAspect / videoAspect))
        } else {
            // Video is taller: full height, shrink width (pillarbox).
            return SIMD2<Float>(Float(videoAspect / drawableAspect), 1)
        }
    }

    /// Scale that covers `drawable` with `video` preserving aspect ratio: one
    /// axis grows past 1 and the rasterizer clips the quad, trimming those
    /// edges. Pure and unit-tested against `ContentRectMapper`.
    static func aspectFillScale(video: CGSize, drawable: CGSize) -> SIMD2<Float> {
        guard video.width > 0, video.height > 0, drawable.width > 0, drawable.height > 0 else {
            return SIMD2<Float>(1, 1)
        }
        let videoAspect = video.width / video.height
        let drawableAspect = drawable.width / drawable.height
        if videoAspect > drawableAspect {
            // Video is wider: full height, grow width (sides trimmed).
            return SIMD2<Float>(Float(videoAspect / drawableAspect), 1)
        } else {
            // Video is taller: full width, grow height (top/bottom trimmed).
            return SIMD2<Float>(1, Float(drawableAspect / videoAspect))
        }
    }

    static func scale(_ fit: PictureFit, video: CGSize, drawable: CGSize) -> SIMD2<Float> {
        switch fit {
        case .fit: return aspectFitScale(video: video, drawable: drawable)
        case .fill: return aspectFillScale(video: video, drawable: drawable)
        }
    }

    private func makeFrameTextures(from pixelBuffer: CVPixelBuffer) -> FrameTextures? {
        guard let cache = textureCache else { return nil }
        let width = CVPixelBufferGetWidth(pixelBuffer)
        let height = CVPixelBufferGetHeight(pixelBuffer)
        guard CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 else { return nil }

        var cvLuma: CVMetalTexture?
        guard CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil,
            .r8Unorm, width, height, 0, &cvLuma
        ) == kCVReturnSuccess, let cvLuma, let luma = CVMetalTextureGetTexture(cvLuma) else {
            return nil
        }

        var cvChroma: CVMetalTexture?
        guard CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil,
            .rg8Unorm, width / 2, height / 2, 1, &cvChroma
        ) == kCVReturnSuccess, let cvChroma, let chroma = CVMetalTextureGetTexture(cvChroma) else {
            return nil
        }

        // BT.601 has two numbers. NVIDIA's encoder writes 5, for which Apple
        // has no constant, only a name made from the number.
        let matrixIndex: UInt32
        if let attachment = CVBufferCopyAttachment(pixelBuffer, kCVImageBufferYCbCrMatrixKey, nil),
           CFGetTypeID(attachment) == CFStringGetTypeID(),
           [5, 6].contains(CVYCbCrMatrixGetIntegerCodePointForString((attachment as! CFString))) {
            matrixIndex = 1
        } else {
            matrixIndex = 0 // BT.709 default
        }

        return FrameTextures(
            luma: luma,
            chroma: chroma,
            cvLuma: cvLuma,
            cvChroma: cvChroma,
            pixelBuffer: pixelBuffer,
            width: width,
            height: height,
            matrixIndex: matrixIndex
        )
    }
}

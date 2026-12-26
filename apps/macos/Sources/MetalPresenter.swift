import Foundation
import Darwin
import Metal
import QuartzCore
#if canImport(ODShared)
import ODShared
#endif

// Metal presentation for the S10-07 display viewer.
//
// A frame is copied once, from the shared-memory slot into a staging MTLTexture (replace(region:)).
// The staging texture becomes the shown texture only after the reader accepted the frame (generation
// unchanged after the copy, FRAME_TRANSPORT_V1.md 5.2 step 5-6); until then the previously shown
// texture stays untouched. A shown texture that an in-flight command buffer still reads is never
// reused as staging. Pipeline: fullscreen triangle drawn into a viewport (S10-11: aspect-preserving letterbox or
// pixel-exact, geometry in Viewport.swift), nearest-neighbour sampling, no blending.
//
// S10-14 cursor: the cursor image (BGRA8888_PREMUL, bytes copied unchanged into a `bgra8Unorm` texture) is uploaded only when its
// `shape_seq` changes and is drawn as a second draw in the same render pass, after the frame
// (FRAME_TRANSPORT_V1.md 10.8): viewport and texture coordinates from `CursorOverlay.placement`, blending
// `one` / `oneMinusSourceAlpha` on the colour channels, `writeMask` without alpha (the X byte of the frame is not changed).
//
// Byte order: the slot holds B, G, R, X per pixel; MTLPixelFormat.bgra8Unorm stores the same order, so the
// bytes go in unchanged and the X byte lands in the alpha channel without being interpreted.

enum MetalPresenterError: Error, CustomStringConvertible {
    case noDevice
    case setup(String)

    var description: String {
        switch self {
        case .noDevice: return "no Metal device"
        case let .setup(what): return "Metal setup: \(what)"
        }
    }
}

package final class MetalPresenter {
    private static let shaderSource = """
    #include <metal_stdlib>
    using namespace metal;

    struct VertexOut {
        float4 position [[position]];
        float2 uv;
    };

    // Fullscreen triangle: vertices (-1,-1), (3,-1), (-1,3); uv (0,1), (2,1), (0,-1), top row of the texture at v = 0.
    // uvRect = (u0, v0, du, dv): the part of the texture shown across the viewport (S10-11, pixel-exact crop).
    vertex VertexOut od_vertex(uint vertexID [[vertex_id]], constant float4 &uvRect [[buffer(0)]]) {
        float2 p = float2(float((vertexID << 1) & 2u), float(vertexID & 2u));
        VertexOut out;
        out.position = float4(p * 2.0 - 1.0, 0.0, 1.0);
        out.uv = uvRect.xy + float2(p.x, 1.0 - p.y) * uvRect.zw;
        return out;
    }

    fragment float4 od_fragment(VertexOut in [[stage_in]], texture2d<float> frame [[texture(0)]]) {
        constexpr sampler nearestSampler(coord::normalized, filter::nearest, address::clamp_to_edge);
        return frame.sample(nearestSampler, in.uv);
    }
    """

    package let device: MTLDevice
    private let queue: MTLCommandQueue
    private let pipeline: MTLRenderPipelineState
    /// Same shaders, blending on: the cursor draw (10.8 step 5).
    private let cursorPipeline: MTLRenderPipelineState

    private let lock = NSLock()
    private var shown: MTLTexture?
    /// Textures that are neither shown nor staged, reused when no in-flight command buffer reads them (S10-10 measures the pool size).
    private var spares: [MTLTexture] = []
    private static let maxSpares = 3
    private var staging: MTLTexture?
    private var inFlight: [ObjectIdentifier: Int] = [:]
    /// S10-14: the committed cursor texture (with the `shape_seq` of its bytes), the one being filled, and the accepted state.
    /// Cursor textures are small and allocated per shape change; an in-flight command buffer keeps its texture alive itself.
    private var cursorTexture: (texture: MTLTexture, shapeSeq: UInt64)?
    private var cursorStaging: (texture: MTLTexture, shapeSeq: UInt64)?
    private var cursorState: AcceptedCursor?
    /// Counters for tests and reports: frame texture uploads and cursor texture uploads.
    package private(set) var frameUploadCount = 0
    package private(set) var cursorUploadCount = 0
#if DEBUG
    /// DEBUG-only assertion seam for native AppKit resize tests; this is not part of presentation behavior.
    package var testShownGeneration: UInt64? {
        lock.lock()
        defer { lock.unlock() }
        return shownGeneration
    }
#endif
    /// Test-only S10-10 observation; installed only by the opt-in benchmark viewer.
    package var benchmarkPresented: ((UInt64, UInt64, UInt64, UInt64) -> Void)?
    private var shownGeneration: UInt64?
    private var benchmarkAcknowledgedGeneration: UInt64?

    package init() throws {
        guard let device = MTLCreateSystemDefaultDevice() else { throw MetalPresenterError.noDevice }
        guard let queue = device.makeCommandQueue() else { throw MetalPresenterError.setup("command queue") }
        self.device = device
        self.queue = queue
        let library: MTLLibrary
        do {
            library = try device.makeLibrary(source: MetalPresenter.shaderSource, options: nil)
        } catch {
            throw MetalPresenterError.setup("shader compilation: \(error)")
        }
        guard let vertex = library.makeFunction(name: "od_vertex"),
              let fragment = library.makeFunction(name: "od_fragment") else {
            throw MetalPresenterError.setup("shader functions")
        }
        let descriptor = MTLRenderPipelineDescriptor()
        descriptor.vertexFunction = vertex
        descriptor.fragmentFunction = fragment
        descriptor.colorAttachments[0].pixelFormat = .bgra8Unorm
        do {
            pipeline = try device.makeRenderPipelineState(descriptor: descriptor)
        } catch {
            throw MetalPresenterError.setup("pipeline: \(error)")
        }
        let cursorDescriptor = MTLRenderPipelineDescriptor()
        cursorDescriptor.vertexFunction = vertex
        cursorDescriptor.fragmentFunction = fragment
        guard let attachment = cursorDescriptor.colorAttachments[0] else { throw MetalPresenterError.setup("cursor attachment") }
        attachment.pixelFormat = .bgra8Unorm
        attachment.isBlendingEnabled = true
        attachment.rgbBlendOperation = .add
        attachment.sourceRGBBlendFactor = .one
        attachment.destinationRGBBlendFactor = .oneMinusSourceAlpha
        attachment.alphaBlendOperation = .add
        attachment.sourceAlphaBlendFactor = .zero
        attachment.destinationAlphaBlendFactor = .one
        attachment.writeMask = [.red, .green, .blue] // the alpha channel of the target holds the frame's X byte: untouched
        do {
            cursorPipeline = try device.makeRenderPipelineState(descriptor: cursorDescriptor)
        } catch {
            throw MetalPresenterError.setup("cursor pipeline: \(error)")
        }
    }

    // MARK: Frame upload (reader thread)

    /// Reader thread, inside the seqlock window: copies the slot into a staging texture. The frame is not shown yet.
    @discardableResult
    package func upload(pixels: UnsafeRawPointer, frame: AcceptedFrame) -> Bool {
        lock.lock()
        var texture: MTLTexture?
        spares.removeAll { $0.width != frame.width || $0.height != frame.height } // other sizes are stale
        if let index = spares.firstIndex(where: { (inFlight[ObjectIdentifier($0)] ?? 0) == 0 }) {
            texture = spares.remove(at: index)
        }
        lock.unlock()
        if texture == nil {
            let descriptor = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: .bgra8Unorm, width: frame.width, height: frame.height, mipmapped: false)
            descriptor.usage = .shaderRead
            descriptor.storageMode = .shared
            texture = device.makeTexture(descriptor: descriptor)
        }
        guard let texture else { return false }
        texture.replace(
            region: MTLRegionMake2D(0, 0, frame.width, frame.height),
            mipmapLevel: 0, withBytes: pixels, bytesPerRow: frame.stride)
        lock.lock()
        if let previous = staging { addSpare(previous) }
        staging = texture
        frameUploadCount += 1
        lock.unlock()
        return true
    }

    // MARK: Cursor (reader thread uploads, main thread draws)

    /// Reader thread, inside the cursor seqlock window (10.6 step 5): copies `width * height * 4` bytes of the cursor slot into a
    /// new staging texture. Called only for a new `shape_seq`; the texture is not drawn until `commitCursor`.
    /// Returns false when no texture was made (the reader then does not accept the shape and tries again at the next update).
    @discardableResult
    package func uploadCursor(pixels: UnsafeRawPointer, cursor: AcceptedCursor) -> Bool {
        guard cursor.width >= 1, cursor.height >= 1 else { return false }
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: cursor.width, height: cursor.height, mipmapped: false)
        descriptor.usage = .shaderRead
        descriptor.storageMode = .shared
        guard let texture = device.makeTexture(descriptor: descriptor) else { return false }
        texture.replace(
            region: MTLRegionMake2D(0, 0, cursor.width, cursor.height),
            mipmapLevel: 0, withBytes: pixels, bytesPerRow: cursor.width * 4)
        lock.lock()
        cursorStaging = (texture, cursor.shapeSeq)
        cursorUploadCount += 1
        lock.unlock()
        return true
    }

    /// The reader accepted a cursor update: its state becomes the drawn state, and the staged texture (if the shape changed)
    /// becomes the cursor texture. The frame texture is not touched.
    package func commitCursor(_ state: AcceptedCursor?) {
        lock.lock()
        defer { lock.unlock() }
        guard let state else {
            cursorState = nil
            cursorTexture = nil
            cursorStaging = nil
            return
        }
        if state.shapeSeq == 0 {
            cursorTexture = nil
        } else if let staged = cursorStaging, staged.shapeSeq == state.shapeSeq {
            cursorTexture = staged
        }
        cursorStaging = nil
        // A state whose shape has no texture is never drawn (10.8: shape_seq != 0 and an image).
        cursorState = state.shapeSeq != 0 && cursorTexture?.shapeSeq != state.shapeSeq ? nil : state
    }

    /// The reader discarded the cursor update (g2 != g1): the staged texture is dropped, the drawn state is unchanged.
    package func discardCursor() {
        lock.lock()
        cursorStaging = nil
        lock.unlock()
    }

    private func cursorSnapshot() -> (texture: MTLTexture, state: AcceptedCursor)? {
        lock.lock()
        defer { lock.unlock() }
        guard let state = cursorState, state.enabled, state.shapeSeq != 0, let held = cursorTexture,
              held.shapeSeq == state.shapeSeq else { return nil }
        return (held.texture, state)
    }

    /// Caller holds `lock`.
    private func addSpare(_ texture: MTLTexture) {
        spares.append(texture)
        if spares.count > MetalPresenter.maxSpares { spares.removeFirst() }
    }

    /// Reader accepted the frame: the staging texture becomes the shown one.
    package func commit(frameGeneration: UInt64? = nil) {
        lock.lock()
        if let staged = staging {
            if let old = shown { addSpare(old) }
            shown = staged
            staging = nil
            shownGeneration = frameGeneration
        }
        lock.unlock()
    }

    /// Reader discarded the frame: the staging texture is dropped, the shown one is unchanged.
    package func discard() {
        lock.lock()
        if let staged = staging {
            addSpare(staged)
            staging = nil
        }
        lock.unlock()
    }

    /// No frame is current (no signal, mode change, disconnect): nothing is shown as a frame.
    package func clear() {
        lock.lock()
        if let old = shown { addSpare(old) }
        shown = nil
        shownGeneration = nil
        lock.unlock()
    }

    package var shownSize: (width: Int, height: Int)? {
        lock.lock()
        defer { lock.unlock() }
        guard let shown else { return nil }
        return (shown.width, shown.height)
    }

    // MARK: Rendering

    private func retainShown() -> MTLTexture? {
        lock.lock()
        defer { lock.unlock() }
        guard let shown else { return nil }
        inFlight[ObjectIdentifier(shown), default: 0] += 1
        return shown
    }

    private func releaseShown(_ texture: MTLTexture) {
        lock.lock()
        let key = ObjectIdentifier(texture)
        let count = (inFlight[key] ?? 1) - 1
        if count <= 0 { inFlight[key] = nil } else { inFlight[key] = count }
        lock.unlock()
    }

    /// Draws the shown texture into `viewport` of the target (nothing when no frame is shown or the viewport is empty).
    /// The target is cleared to `background` first, so the margins around the viewport are plain background.
    /// A viewport that sticks out of the target (pixel-exact mode, small target) is clipped and the frame cropped (see below).
    /// Returns the full (unclipped, possibly negative-origin) viewport of the frame and where the cursor was drawn (nil when
    /// it was not), or nil when no frame was drawn. The cursor is the second draw of the same pass, after the frame, and
    /// only over a drawn frame (10.8).
    @discardableResult
    private func encode(
        into target: MTLTexture, background: MTLClearColor, mode: PresentMode, drawFrame: Bool = true, commandBuffer: MTLCommandBuffer
    ) -> (viewport: Viewport, cursor: CursorPlacement?)? {
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].clearColor = background
        pass.colorAttachments[0].storeAction = .store
        guard let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) else { return nil }
        var drawn: (viewport: Viewport, cursor: CursorPlacement?)?
        if drawFrame, let texture = retainShown() {
            let viewport = ViewportLayout.viewport(
                mode: mode, frameWidth: texture.width, frameHeight: texture.height,
                targetWidth: target.width, targetHeight: target.height)
            // The viewport handed to Metal never leaves the render pass: it is clipped to the target and the
            // texture coordinates are narrowed to the part of the frame that stays visible.
            let visible = viewport.clipped(targetWidth: target.width, targetHeight: target.height)
            if visible.isEmpty {
                releaseShown(texture)
            } else {
                let uv = ViewportLayout.visibleUV(full: viewport, visible: visible)
                var uvRect = SIMD4<Float>(Float(uv.u0), Float(uv.v0), Float(uv.du), Float(uv.dv))
                encoder.setViewport(MTLViewport(
                    originX: Double(visible.x), originY: Double(visible.y),
                    width: Double(visible.width), height: Double(visible.height), znear: 0, zfar: 1))
                encoder.setVertexBytes(&uvRect, length: MemoryLayout<SIMD4<Float>>.size, index: 0)
                encoder.setRenderPipelineState(pipeline)
                encoder.setFragmentTexture(texture, index: 0)
                encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
                commandBuffer.addCompletedHandler { [weak self] _ in self?.releaseShown(texture) }
                var placed: CursorPlacement?
                if let cursor = cursorSnapshot(),
                   let placement = CursorOverlay.placement(
                       frameWidth: texture.width, frameHeight: texture.height, posX: cursor.state.posX,
                       posY: cursor.state.posY, hotX: cursor.state.hotX, hotY: cursor.state.hotY,
                       width: cursor.state.width, height: cursor.state.height, full: viewport, visible: visible) {
                    // The viewport of the cursor is inside `visible`, so inside the render target; the scissor rect is a safety net.
                    var cursorUV = SIMD4<Float>(
                        Float(placement.u0), Float(placement.v0), Float(placement.du), Float(placement.dv))
                    encoder.setScissorRect(MTLScissorRect(x: visible.x, y: visible.y, width: visible.width, height: visible.height))
                    encoder.setViewport(MTLViewport(
                        originX: placement.x0, originY: placement.y0, width: placement.x1 - placement.x0,
                        height: placement.y1 - placement.y0, znear: 0, zfar: 1))
                    encoder.setVertexBytes(&cursorUV, length: MemoryLayout<SIMD4<Float>>.size, index: 0)
                    encoder.setRenderPipelineState(cursorPipeline)
                    encoder.setFragmentTexture(cursor.texture, index: 0)
                    encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
                    placed = placement
                }
                drawn = (viewport, placed)
            }
        }
        encoder.endEncoding()
        return drawn
    }

    /// Window path: draws the shown texture into the drawable (aspect-preserving or pixel-exact), margins are `background`.
    /// A resize only changes the drawable and the viewport; the shown texture is not touched or recreated.
    @discardableResult
    package func render(
        to drawable: CAMetalDrawable, background: MTLClearColor, mode: PresentMode, drawFrame: Bool = true,
        benchmarkGeneration: UInt64? = nil
    ) -> Viewport? {
        guard let commandBuffer = queue.makeCommandBuffer() else { return nil }
        lock.lock()
        let generation = benchmarkGeneration ?? shownGeneration
        let benchmarkCallback = benchmarkPresented
        let shouldAcknowledge = generation != nil && generation != benchmarkAcknowledgedGeneration
        if shouldAcknowledge, let generation { benchmarkAcknowledgedGeneration = generation }
        lock.unlock()
        let cpuStart = benchmarkCallback == nil ? 0 : s10PresenterThreadCPUTimeNs()
        let wallStart = benchmarkCallback == nil ? 0 : s10PresenterMachTimeNs()
        let drawn = encode(into: drawable.texture, background: background, mode: mode, drawFrame: drawFrame, commandBuffer: commandBuffer)
        if shouldAcknowledge, let generation, let benchmarkCallback {
            let renderCPU = s10PresenterThreadCPUTimeNs() &- cpuStart
            let renderWall = s10PresenterMachTimeNs() &- wallStart
            drawable.addPresentedHandler { drawable in
                let presented = drawable.presentedTime
                let presentedNs = presented > 0 ? UInt64(presented * 1_000_000_000.0) : 0
                benchmarkCallback(generation, presentedNs, renderWall, renderCPU)
            }
        }
        commandBuffer.present(drawable)
        commandBuffer.commit()
        return drawn?.viewport
    }

#if OD_GRAPHICS_LAB
    /// Renders the committed frame into this drawable, blits that same drawable
    /// texture to shared memory, and presents without waiting on the main thread.
    package func renderDrawableReadback(
        to drawable: CAMetalDrawable,
        completion: @escaping (_ pixels: [UInt8]?, _ presentedTime: Double?) -> Void
    ) {
        let width = drawable.texture.width
        let height = drawable.texture.height
        guard width == 800, height == 600,
              let commandBuffer = queue.makeCommandBuffer(),
              let drawn = encode(
                  into: drawable.texture,
                  background: MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1),
                  mode: .pixelExact,
                  commandBuffer: commandBuffer
              ),
              drawn.viewport.x == 0, drawn.viewport.y == 0,
              drawn.viewport.width == 800, drawn.viewport.height == 600 else {
            completion(nil, nil)
            return
        }
        let rowBytes = width * 4
        let bytesPerRow = (rowBytes + 255) & ~255
        let byteCount = bytesPerRow * height
        guard let buffer = device.makeBuffer(length: byteCount, options: .storageModeShared),
              let blit = commandBuffer.makeBlitCommandEncoder() else {
            completion(nil, nil)
            return
        }
        blit.copy(
            from: drawable.texture,
            sourceSlice: 0,
            sourceLevel: 0,
            sourceOrigin: MTLOrigin(x: 0, y: 0, z: 0),
            sourceSize: MTLSize(width: width, height: height, depth: 1),
            to: buffer,
            destinationOffset: 0,
            destinationBytesPerRow: bytesPerRow,
            destinationBytesPerImage: byteCount
        )
        blit.endEncoding()

        let gate = DrawableReadbackGate(completion: completion)
        drawable.addPresentedHandler { drawable in
            let time = drawable.presentedTime
            fputs("OD_GRAPHICS_DRAWABLE_DEBUG presented_time=\(time)\n", stderr)
            DispatchQueue.main.async { gate.setPresented(time) }
        }
        commandBuffer.addCompletedHandler { completed in
            fputs("OD_GRAPHICS_DRAWABLE_DEBUG command_status=\(completed.status.rawValue)\n", stderr)
            var pixels: [UInt8]?
            if completed.status == .completed {
                let source = buffer.contents().assumingMemoryBound(to: UInt8.self)
                var tight = [UInt8](repeating: 0, count: rowBytes * height)
                for y in 0..<height {
                    tight.withUnsafeMutableBytes { destination in
                        let dst = destination.baseAddress!.assumingMemoryBound(to: UInt8.self) + y * rowBytes
                        dst.update(from: source + y * bytesPerRow, count: rowBytes)
                    }
                }
                pixels = tight
            }
            DispatchQueue.main.async { gate.setCommand(pixels) }
        }
        commandBuffer.present(drawable)
        commandBuffer.commit()
    }
#endif

    /// Offscreen path: renders the shown texture into a `targetWidth` x `targetHeight` texture (physical pixels) and reads
    /// the bytes back. With the frame size as target in `.fit` mode this is the 1:1 dump (nearest sampling, no filtering).
    /// Returns tightly packed rows (stride = targetWidth * 4) in B, G, R, X order and the viewport that was drawn,
    /// or nil when nothing is shown. Margins are B, G, R, X = 0.
    package func renderOffscreen(
        targetWidth: Int, targetHeight: Int, mode: PresentMode
    ) -> (width: Int, height: Int, pixels: [UInt8], viewport: Viewport, cursor: CursorPlacement?)? {
        guard targetWidth > 0, targetHeight > 0 else { return nil }
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: targetWidth, height: targetHeight, mipmapped: false)
        descriptor.usage = .renderTarget
        descriptor.storageMode = .shared
        guard let target = device.makeTexture(descriptor: descriptor),
              let commandBuffer = queue.makeCommandBuffer() else { return nil }
        let drawn = encode(
            into: target, background: MTLClearColor(red: 0, green: 0, blue: 0, alpha: 0), mode: mode,
            commandBuffer: commandBuffer)
        commandBuffer.commit()
        commandBuffer.waitUntilCompleted()
        guard commandBuffer.status == .completed, let viewport = drawn else { return nil }
        var pixels = [UInt8](repeating: 0, count: targetWidth * targetHeight * 4)
        pixels.withUnsafeMutableBytes { raw in
            target.getBytes(
                raw.baseAddress!, bytesPerRow: targetWidth * 4,
                from: MTLRegionMake2D(0, 0, targetWidth, targetHeight), mipmapLevel: 0)
        }
        return (targetWidth, targetHeight, pixels, viewport.viewport, viewport.cursor)
    }

    /// Test seam for the no-frame states used by NO_SIGNAL and MODE_CHANGING. The caller clears the shown frame first;
    /// an accepted cursor may remain cached, but encode must leave this cleared target untouched without a shown frame.
    package func renderOffscreenNoFrame(targetWidth: Int, targetHeight: Int) -> [UInt8]? {
        guard targetWidth > 0, targetHeight > 0, shownSize == nil else { return nil }
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: targetWidth, height: targetHeight, mipmapped: false)
        descriptor.usage = .renderTarget
        descriptor.storageMode = .shared
        guard let target = device.makeTexture(descriptor: descriptor),
              let commandBuffer = queue.makeCommandBuffer() else { return nil }
        _ = encode(
            into: target, background: MTLClearColor(red: 0, green: 0, blue: 0, alpha: 0), mode: .fit,
            commandBuffer: commandBuffer)
        commandBuffer.commit()
        commandBuffer.waitUntilCompleted()
        guard commandBuffer.status == .completed else { return nil }
        var pixels = [UInt8](repeating: 0, count: targetWidth * targetHeight * 4)
        pixels.withUnsafeMutableBytes { raw in
            target.getBytes(
                raw.baseAddress!, bytesPerRow: targetWidth * 4,
                from: MTLRegionMake2D(0, 0, targetWidth, targetHeight), mipmapLevel: 0)
        }
        return pixels
    }
}

#if OD_GRAPHICS_LAB
/// Callback state is only touched by blocks dispatched to the main queue.
package final class DrawableReadbackGate {
    private let completion: ([UInt8]?, Double?) -> Void
    private var commandFinished = false
    private var pixels: [UInt8]?
    private var presentedTime: Double = 0
    private var presentationReceived = false
    private var finished = false

    package init(completion: @escaping ([UInt8]?, Double?) -> Void) {
        self.completion = completion
    }

    package func setCommand(_ pixels: [UInt8]?) {
        commandFinished = true
        self.pixels = pixels
        finishIfReady()
    }

    package func setPresented(_ time: Double) {
        presentedTime = time
        presentationReceived = true
        finishIfReady()
    }

    private func finishIfReady() {
        guard !finished, commandFinished, presentationReceived else { return }
        finished = true
        completion(pixels, presentedTime)
    }
}

package enum DrawableAttemptResult {
    case retryNextTick
    case accepted([UInt8])
    case failed(String)
    case ignored
}

/// Owns the identity and deadline rules for the opt-in visible drawable retry.
/// Calls are serialized on the main queue, like DrawableReadbackGate callbacks.
package final class DrawableReadbackAttempts {
    private let deadline: UInt64
    private var nextID: UInt64 = 1
    private var activeID: UInt64?
    private var retryPending = false
    private var stopped = false

    package init(deadline: UInt64) { self.deadline = deadline }
    package var hasStarted: Bool { nextID != 1 }

    package func beginIfReady(now: UInt64, visible: Bool, sizeMatches: Bool) -> UInt64? {
        guard !stopped, activeID == nil, now < deadline, visible, sizeMatches else { return nil }
        guard nextID == 1 || retryPending else { return nil }
        retryPending = false
        return begin()
    }

    package func complete(id: UInt64, pixels: [UInt8]?, presentedTime: Double?, now: UInt64) -> DrawableAttemptResult {
        guard !stopped, activeID == id else { return .ignored }
        guard now < deadline else { stopped = true; activeID = nil; return .failed("drawable callback arrived after the shared deadline") }
        guard let presentedTime else { stopped = true; activeID = nil; return .failed("drawable presentation callback did not provide a time") }
        guard presentedTime.isFinite, presentedTime >= 0 else {
            stopped = true; activeID = nil
            return .failed("drawable presentation callback reported presentedTime=\(presentedTime)")
        }
        guard let pixels, pixels.count == 1_920_000 else {
            stopped = true; activeID = nil
            return .failed("drawable GPU readback failed")
        }
        activeID = nil
        if presentedTime == 0 {
            retryPending = true
            return .retryNextTick
        }
        stopped = true
        return .accepted(pixels)
    }

    package func stop() {
        stopped = true
        activeID = nil
        retryPending = false
    }

    private func begin() -> UInt64 {
        let id = nextID
        nextID &+= 1
        activeID = id
        return id
    }
}
#endif

private func s10PresenterMachTimeNs() -> UInt64 {
    var timebase = mach_timebase_info_data_t()
    mach_timebase_info(&timebase)
    guard timebase.denom != 0 else { return 0 }
    return mach_absolute_time() &* UInt64(timebase.numer) / UInt64(timebase.denom)
}

private func s10PresenterThreadCPUTimeNs() -> UInt64 {
    var value = timespec()
    guard clock_gettime(CLOCK_THREAD_CPUTIME_ID, &value) == 0 else { return 0 }
    return UInt64(value.tv_sec) &* 1_000_000_000 &+ UInt64(value.tv_nsec)
}

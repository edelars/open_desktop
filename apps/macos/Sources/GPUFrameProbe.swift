import AppKit
import CryptoKit
import Foundation
import IOSurface
import Metal
import QuartzCore

/// Test-only C3 primitive. The caller serializes reservations and retains each
/// lease until *both* GPU and any drawable callback are resolved. A callback
/// never releases a lease, advances a generation, or establishes a deadline.
package final class GPUFrameProbe {
    package enum Failure: Error {
        case unsupported, invalidSurface, texture, pipeline, command, encoder, drawable, gpu
    }
    package struct Readback {
        package let token: Data
        /// SHA-256 of 640x480 top-to-bottom BGRA bytes, with alpha forced to 255.
        package let sha256: String
    }
    private let device: MTLDevice
    private let queue: MTLCommandQueue
    private let pipeline: MTLRenderPipelineState
    private let textures: [MTLTexture]
    private let surfaces: [IOSurface]
    private static let width = 640, height = 480, stride = 2560

    package init(surfaces: [IOSurface]) throws {
        #if !arch(arm64)
        throw Failure.unsupported
        #else
        guard surfaces.count == 2,
              surfaces.allSatisfy({ $0.width == Self.width && $0.height == Self.height &&
                  $0.bytesPerRow == Self.stride && $0.bytesPerElement == 4 &&
                  $0.planeCount == 0 && $0.pixelFormat == 0x42475241 &&
                  $0.allocationSize >= 1_228_800 && $0.allocationSize <= 4_194_304 }),
              IOSurfaceGetID(surfaces[0] as IOSurfaceRef) != 0,
              IOSurfaceGetID(surfaces[1] as IOSurfaceRef) != 0,
              IOSurfaceGetID(surfaces[0] as IOSurfaceRef) != IOSurfaceGetID(surfaces[1] as IOSurfaceRef)
        else { throw Failure.invalidSurface }
        guard let device = MTLCreateSystemDefaultDevice(), device.hasUnifiedMemory,
              device.supportsFamily(.apple1), let queue = device.makeCommandQueue() else {
            throw Failure.unsupported
        }
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm,
                                                                   width: Self.width, height: Self.height,
                                                                   mipmapped: false)
        descriptor.storageMode = .shared
        descriptor.usage = .shaderRead
        var imported: [MTLTexture] = []
        for surface in surfaces {
            guard let texture = device.makeTexture(descriptor: descriptor, iosurface: surface as IOSurfaceRef, plane: 0),
                  texture.width == Self.width, texture.height == Self.height,
                  texture.pixelFormat == .bgra8Unorm, texture.storageMode == .shared,
                  texture.textureType == .type2D else { throw Failure.texture }
            imported.append(texture)
        }
        let source = """
        #include <metal_stdlib>
        using namespace metal;
        struct VertexOut { float4 position [[position]]; float2 uv; };
        vertex VertexOut probeVertex(uint id [[vertex_id]]) {
            const float2 p[] = { float2(-1, 1), float2(-1, -1), float2(1, 1), float2(1, -1) };
            const float2 t[] = { float2(0, 0), float2(0, 1), float2(1, 0), float2(1, 1) };
            return { float4(p[id], 0, 1), t[id] };
        }
        fragment float4 probeFragment(VertexOut in [[stage_in]], texture2d<float> image [[texture(0)]]) {
            constexpr sampler s(coord::normalized, address::clamp_to_edge, filter::nearest);
            return float4(image.sample(s, in.uv).rgb, 1.0);
        }
        """
        let library = try device.makeLibrary(source: source, options: nil)
        guard let vertex = library.makeFunction(name: "probeVertex"),
              let fragment = library.makeFunction(name: "probeFragment") else { throw Failure.pipeline }
        let pipelineDescriptor = MTLRenderPipelineDescriptor()
        pipelineDescriptor.vertexFunction = vertex; pipelineDescriptor.fragmentFunction = fragment
        pipelineDescriptor.colorAttachments[0].pixelFormat = .bgra8Unorm
        self.pipeline = try device.makeRenderPipelineState(descriptor: pipelineDescriptor)
        self.device = device; self.queue = queue; self.textures = imported; self.surfaces = surfaces
        #endif
    }

    /// The drawable, if supplied, must come from a real BGRA8 CAMetalLayer on
    /// the main thread. Its presented callback is independent of GPU completion.
    /// A missing callback is the caller's deadline failure, never a release.
    package func render(slot: Int, token: Data, drawable: CAMetalDrawable? = nil,
                completion: @escaping (Result<Readback, Error>) -> Void,
                presented: @escaping (Data, Double) -> Void) throws {
        guard textures.indices.contains(slot), token.count == 80 else { throw Failure.invalidSurface }
        if let drawable = drawable {
            guard Thread.isMainThread, drawable.texture.pixelFormat == .bgra8Unorm,
                  drawable.texture.width > 0, drawable.texture.height > 0 else { throw Failure.drawable }
        }
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm,
                                                                   width: Self.width, height: Self.height,
                                                                   mipmapped: false)
        descriptor.storageMode = .shared; descriptor.usage = .renderTarget
        guard let output = device.makeTexture(descriptor: descriptor),
              let command = queue.makeCommandBuffer() else { throw Failure.command }
        let source = textures[slot]
        let surface = surfaces[slot]
        func encode(_ target: MTLTexture) throws {
            let pass = MTLRenderPassDescriptor()
            pass.colorAttachments[0].texture = target
            pass.colorAttachments[0].loadAction = .dontCare
            pass.colorAttachments[0].storeAction = .store
            guard let encoder = command.makeRenderCommandEncoder(descriptor: pass) else { throw Failure.encoder }
            encoder.setRenderPipelineState(pipeline)
            encoder.setFragmentTexture(source, index: 0)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
            encoder.endEncoding()
        }
        try encode(output)
        if let drawable = drawable {
            try encode(drawable.texture)
            drawable.addPresentedHandler { shown in
                // Retain the exact token and surface through the callback, even
                // when command completion preceded drawable presentation.
                _ = surface; _ = source
                presented(token, shown.presentedTime)
            }
            command.present(drawable)
        }
        command.addCompletedHandler { finished in
            _ = surface; _ = source
            guard finished.status == .completed else { completion(.failure(Failure.gpu)); return }
            var bytes = [UInt8](repeating: 0, count: Self.stride * Self.height)
            bytes.withUnsafeMutableBytes { raw in
                output.getBytes(raw.baseAddress!, bytesPerRow: Self.stride,
                                from: MTLRegionMake2D(0, 0, Self.width, Self.height), mipmapLevel: 0)
            }
            for i in Swift.stride(from: 3, to: bytes.count, by: 4) { bytes[i] = 255 }
            let digest = SHA256.hash(data: Data(bytes)).map { String(format: "%02x", $0) }.joined()
            completion(.success(Readback(token: token, sha256: digest)))
        }
        command.commit()
    }
}

import Foundation
import IOSurface
import Metal
import CryptoKit

// Isolated synthetic API prerequisite, not a guest frame, XPC, presentation,
// or performance test. Run outside the workspace sandbox on Apple Silicon.
let w = 640, h = 480, bpr = 2560
let props: [String: Any] = [kIOSurfaceWidth as String:w, kIOSurfaceHeight as String:h, kIOSurfaceBytesPerElement as String:4, kIOSurfaceBytesPerRow as String:bpr, kIOSurfacePixelFormat as String:0x42475241, kIOSurfaceAllocSize as String:bpr*h]
guard let surface = IOSurfaceCreate(props as CFDictionary) else { fatalError("IOSurfaceCreate returned nil") }
guard let device = MTLCreateSystemDefaultDevice() else { fatalError("MTLCreateSystemDefaultDevice returned nil") }
guard device.hasUnifiedMemory, device.supportsFamily(.apple1) else { fatalError("unsupported GPU profile") }
guard let queue = device.makeCommandQueue() else { fatalError("makeCommandQueue returned nil") }
print("device=\(device.name) unified=\(device.hasUnifiedMemory)")
print("surface width=\(IOSurfaceGetWidth(surface)) height=\(IOSurfaceGetHeight(surface)) bpe=\(IOSurfaceGetBytesPerElement(surface)) bpr=\(IOSurfaceGetBytesPerRow(surface)) alloc=\(IOSurfaceGetAllocSize(surface)) pixelFormat=\(String(IOSurfaceGetPixelFormat(surface),radix:16)) planeCount=\(IOSurfaceGetPlaneCount(surface))")
precondition(IOSurfaceGetWidth(surface)==w && IOSurfaceGetHeight(surface)==h && IOSurfaceGetBytesPerElement(surface)==4 && IOSurfaceGetBytesPerRow(surface)==bpr && IOSurfaceGetPixelFormat(surface)==0x42475241 && IOSurfaceGetPlaneCount(surface)==0)
let desc = MTLTextureDescriptor.texture2DDescriptor(pixelFormat:.bgra8Unorm, width:w, height:h, mipmapped:false)
desc.storageMode = .shared; desc.usage = [.shaderRead]
guard let texture = device.makeTexture(descriptor:desc, iosurface:surface, plane:0) else { fatalError("IOSurface texture creation failed") }
print("texture width=\(texture.width) height=\(texture.height) format=\(texture.pixelFormat.rawValue) storage=\(texture.storageMode.rawValue) usage=\(texture.usage.rawValue) plane=0")
precondition(texture.width==w && texture.height==h && texture.pixelFormat == .bgra8Unorm && texture.storageMode == .shared && texture.usage.contains(.shaderRead))
let shader = """
#include <metal_stdlib>
using namespace metal;
kernel void samplePixels(texture2d<float, access::read> src [[texture(0)]], device uchar4 *dst [[buffer(0)]], uint2 p [[thread_position_in_grid]]) {
 if (p.x >= 640 || p.y >= 480) return;
 float4 c = src.read(p);
 dst[p.y * 640 + p.x] = uchar4(round(c.b * 255.0f), round(c.g * 255.0f), round(c.r * 255.0f), round(c.a * 255.0f));
}
"""
let lib = try device.makeLibrary(source:shader, options:nil)
let pipeline = try device.makeComputePipelineState(function:lib.makeFunction(name:"samplePixels")!)
let output = device.makeBuffer(length:bpr*h, options:.storageModeShared)!
for cycle in 0..<3 {
 var expected = [UInt8](repeating:0,count:bpr*h)
 for i in 0..<expected.count { expected[i] = UInt8(truncatingIfNeeded: (i &* 37) ^ (i >> 8) ^ (cycle &* 83)) }
 var seed: UInt32 = 0
 let lock = IOSurfaceLock(surface, [], &seed); precondition(lock == 0, "lock=\(lock)")
 let base = IOSurfaceGetBaseAddress(surface)
 expected.withUnsafeBytes { base.copyMemory(from:$0.baseAddress!, byteCount:expected.count) }
 let unlock = IOSurfaceUnlock(surface, [], &seed); precondition(unlock == 0, "unlock=\(unlock)")
 memset(output.contents(), 0, bpr*h)
 let cb = queue.makeCommandBuffer()!; let encoder = cb.makeComputeCommandEncoder()!
 encoder.setComputePipelineState(pipeline); encoder.setTexture(texture,index:0); encoder.setBuffer(output,offset:0,index:0)
 encoder.dispatchThreads(MTLSize(width:w,height:h,depth:1), threadsPerThreadgroup:MTLSize(width:16,height:16,depth:1)); encoder.endEncoding()
 cb.commit(); cb.waitUntilCompleted(); precondition(cb.status == .completed, "command status=\(cb.status.rawValue) error=\(String(describing:cb.error))")
 let actual = Array(UnsafeBufferPointer(start:output.contents().assumingMemoryBound(to:UInt8.self),count:bpr*h))
 let mismatches = zip(expected,actual).filter{$0 != $1}.count
 let hashExpected = SHA256.hash(data:Data(expected)).map{String(format:"%02x",$0)}.joined()
 let hashActual = SHA256.hash(data:Data(actual)).map{String(format:"%02x",$0)}.joined()
 print("cycle=\(cycle) bytes=\(expected.count) mismatches=\(mismatches) expected_sha256=\(hashExpected) actual_sha256=\(hashActual) status=completed")
 precondition(mismatches==0 && hashExpected==hashActual)
}

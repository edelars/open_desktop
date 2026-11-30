import CryptoKit
import Foundation
import IOSurface

/// Fixed, bounded CPU-only specimen for the private C1 capability proof.
public enum IOSurfaceTransferProof {
    public static let hashes = ["dffb468c8b41f81358bbbf9d710036419a36818ac662481720a665ea5b410073", "add4fa3e6dbfb8723b21cfe7debadbed5d5f2ca1ab88c666470daed16afbe21a"]
    public static func valid(_ s: IOSurface) -> Bool {
        s.width == 64 && s.height == 64 && s.bytesPerRow == 256 && s.bytesPerElement == 4 &&
        s.allocationSize == 16384 && s.pixelFormat == 0x42475241 && s.planeCount == 0
    }
    public static func fill(_ s: IOSurface, value: UInt8) -> Bool {
        guard valid(s), s.lock(options: [], seed: nil) == 0 else { return false }
        memset(s.baseAddress, Int32(value), 16384)
        return s.unlock(options: [], seed: nil) == 0
    }
    public static func digest(_ s: IOSurface) -> String? {
        guard valid(s), s.lock(options: .readOnly, seed: nil) == 0 else { return nil }
        let digest = SHA256.hash(data: Data(bytes: s.baseAddress, count: 16384))
        guard s.unlock(options: .readOnly, seed: nil) == 0 else { return nil }
        return digest.map { String(format: "%02x", $0) }.joined()
    }
}

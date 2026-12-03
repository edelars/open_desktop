import Dispatch
import Foundation
import ODHostABI

/// One bounded capture at a time. The result is collected on the control
/// thread; waiting never holds the worker's lock or runs on its queue.
final class PreparedToolsMediaOwner {
    enum Failure: Error {
        case busy, releaseUnavailable, abiVersion, prepare(UInt32)
    }
    private let lock = NSLock()
    private let done = DispatchGroup()
    private let capture: (String) throws -> UInt64
    private var pending = false
    private var result: Result<UInt64, Error>?

    init() { capture = Self.capture }

    #if DEBUG
    // The product route always constructs the production owner above.
    init(testCapture: @escaping (String) throws -> UInt64) { capture = testCapture }
    #endif

    func prepare(release: String) throws {
        lock.lock()
        guard !pending else { lock.unlock(); throw Failure.busy }
        pending = true
        result = nil
        done.enter()
        lock.unlock()
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            let captured = Result { try capture(release) }
            lock.lock(); result = captured; lock.unlock()
            done.leave()
        }
    }

    func takeResult() -> Result<UInt64, Error>? {
        lock.lock(); defer { lock.unlock() }
        guard result != nil else { return nil }
        lock.unlock()
        done.wait()
        lock.lock()
        guard let result else { return nil }
        self.result = nil
        pending = false
        return result
    }

    func wait() -> Result<UInt64, Error>? {
        done.wait()
        return takeResult()
    }

    static func release(_ handle: UInt64) {
        let status = od_tools_media_release_v1(handle)
        precondition(status == vmhost_tools_media_ok_v1(),
                     "prepared tools media ownership invariant violated")
    }

    private static func capture(_ releaseSelector: String) throws -> UInt64 {
        guard od_tools_media_abi_version() == vmhost_tools_media_abi_version_v1() else { throw Failure.abiVersion }
        let candidate = try ToolsCatalogTrust.production(release: releaseSelector)
        let catalog = candidate.catalog
        guard catalog.release == releaseSelector else { throw Failure.releaseUnavailable }
        var metadata = od_tools_media_metadata_v1()
        metadata.struct_size = vmhost_tools_media_metadata_size_v1()
        metadata.image_size_bytes = catalog.image.size
        let release = Array(catalog.release.utf8)
        metadata.release_len = UInt32(release.count)
        withUnsafeMutableBytes(of: &metadata.release) { $0.copyBytes(from: release) }
        func digest(_ hex: String) -> [UInt8] {
            let bytes = Array(hex.utf8)
            func nibble(_ b: UInt8) -> UInt8 { b <= 57 ? b - 48 : b - 87 }
            return stride(from: 0, to: bytes.count, by: 2).map { (nibble(bytes[$0]) << 4) | nibble(bytes[$0 + 1]) }
        }
        withUnsafeMutableBytes(of: &metadata.image_sha256) { $0.copyBytes(from: digest(catalog.image.sha256)) }
        withUnsafeMutableBytes(of: &metadata.clipboard_bridge_sha256) { $0.copyBytes(from: digest(catalog.files[0].sha256)) }
        withUnsafeMutableBytes(of: &metadata.guest_agent_sha256) { $0.copyBytes(from: digest(catalog.files[1].sha256)) }
        withUnsafeMutableBytes(of: &metadata.installer_sha256) { $0.copyBytes(from: digest(catalog.files[2].sha256)) }
        var handle: UInt64 = 0
        let status = withExtendedLifetime(candidate) {
            od_tools_media_prepare_v1(candidate.rawFD, &metadata, &handle)
        }
        guard status == vmhost_tools_media_ok_v1() else { throw Failure.prepare(status) }
        precondition(handle != 0, "prepare succeeded without a handle")
        return handle
    }
}

import Dispatch
import Foundation
import ODHostABI

/// Owns the single preparatory ABI token. No token crosses the control protocol.
final class PreparedToolsMediaOwner {
    enum Failure: Error {
        case busy, closed, generationExhausted, cancelled, abiVersion, prepare(UInt32)
    }
    private enum Slot {
        case empty
        case preparing(UInt64, Bool)
        case ready(UInt64)
    }
    private final class Mailbox {
        let queue = DispatchQueue(label: "org.opendesktop.tools-media-owner")
        let key = DispatchSpecificKey<UInt8>()
        var slot: Slot = .empty
        var closed = false
        var nextGeneration: UInt64 = 1
        init() { queue.setSpecific(key: key, value: 1) }
        func sync<T>(_ body: () throws -> T) rethrows -> T {
            if DispatchQueue.getSpecific(key: key) != nil { return try body() }
            return try queue.sync(execute: body)
        }
    }
    private let mailbox = Mailbox()

    /// Delivery and state transitions share a serial queue. Reentrant calls
    /// from a completion execute on that queue without deadlocking. Completions
    /// must not block waiting for another thread that calls this owner.
    func prepare(completion: @escaping (Result<Void, Error>) -> Void) throws {
        let box = mailbox
        let generation = try box.sync { () throws -> UInt64 in
            guard !box.closed else { throw Failure.closed }
            guard case .empty = box.slot else { throw Failure.busy }
            guard box.nextGeneration != 0 else { throw Failure.generationExhausted }
            let generation = box.nextGeneration
            box.nextGeneration = generation == UInt64.max ? 0 : generation + 1
            box.slot = .preparing(generation, false)
            return generation
        }
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result { try Self.capture() }
            box.sync {
                guard case let .preparing(current, cancelled) = box.slot, current == generation else {
                    if case let .success(handle) = result { Self.release(handle) }
                    return
                }
                if box.closed || cancelled {
                    if case let .success(handle) = result { Self.release(handle) }
                    box.slot = .empty
                    if !box.closed { completion(.failure(Failure.cancelled)) }
                    return
                }
                switch result {
                case let .success(handle): box.slot = .ready(handle)
                case .failure: box.slot = .empty
                }
                completion(result.map { _ in () })
            }
        }
    }

    func cancel() {
        mailbox.sync {
            if case let .preparing(generation, _) = mailbox.slot {
                mailbox.slot = .preparing(generation, true)
            }
        }
    }

    func releaseReady() {
        mailbox.sync {
            if case let .ready(handle) = mailbox.slot {
                Self.release(handle)
                mailbox.slot = .empty
            }
        }
    }

    func close() {
        mailbox.sync {
            mailbox.closed = true
            if case let .ready(handle) = mailbox.slot {
                Self.release(handle)
                mailbox.slot = .empty
            }
        }
    }
    deinit { close() }

    private static func release(_ handle: UInt64) {
        let status = od_tools_media_release_v1(handle)
        precondition(status == vmhost_tools_media_ok_v1(),
                     "prepared tools media ownership invariant violated")
    }

    private static func capture() throws -> UInt64 {
        guard od_tools_media_abi_version() == vmhost_tools_media_abi_version_v1() else { throw Failure.abiVersion }
        let candidate = try ToolsCatalogTrust.production()
        let catalog = candidate.catalog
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

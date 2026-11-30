import CryptoKit
import Foundation
import IOSurface
import ODHostABI
#if canImport(ODShared)
import ODShared
#endif

/// C2 fixture producer. XPC callbacks only enqueue bounded replies. The
/// calling serial guest owner performs all slot transitions and frame reads.
final class IOSurfaceFrameProducer {
    private struct Result { let token: IOSurfaceFrameWire.Token; let response: Data? }
    private let lock = NSLock()
    private var results: [Result] = []
    private var overflow = false
    private let available = DispatchSemaphore(value: 0)
    private let remote: IOSurfaceDirectRPC
    private let isAlive: () -> Bool
    private let lockSurface: (IOSurface) -> Bool
    private let unlockSurface: (IOSurface) -> Bool
    private var surfaces: [IOSurface]
    private(set) var state: IOSurfaceFrameProducerState
    private var deadlines: [UInt64: UInt64] = [:]
    private(set) var reads = 0
    init?(record: IOSurfaceRelayRecord, remote: IOSurfaceDirectRPC, isAlive: @escaping () -> Bool,
          createSurface: () -> IOSurface? = { IOSurface(properties: [.width: 640, .height: 480, .bytesPerElement: 4, .bytesPerRow: 2560, .pixelFormat: 0x42475241]) },
          lockSurface: @escaping (IOSurface) -> Bool = { $0.lock(options: [], seed: nil) == 0 },
          unlockSurface: @escaping (IOSurface) -> Bool = { $0.unlock(options: [], seed: nil) == 0 }) {
        guard let run = UUID(uuidString: record.run),
              let identity = IOSurfaceFrameWire.Identity(runUUID: run, epoch: record.epoch, poolUUID: UUID()),
              let descriptor = IOSurfaceFrameWire.Descriptor(identity: identity, modeEpoch: 1),
              let a = createSurface(), let b = createSurface(),
              IOSurfaceGetID(a as IOSurfaceRef) != 0,
              IOSurfaceGetID(b as IOSurfaceRef) != 0,
              IOSurfaceGetID(a as IOSurfaceRef) != IOSurfaceGetID(b as IOSurfaceRef) else { return nil }
        self.remote = remote; self.isAlive = isAlive; self.lockSurface = lockSurface; self.unlockSurface = unlockSurface
        surfaces = [a, b]; state = IOSurfaceFrameProducerState(descriptor: descriptor)
        fputs("C2 PRODUCER CREATES=2 SLOT0=\(IOSurfaceGetID(a as IOSurfaceRef)) SLOT1=\(IOSurfaceGetID(b as IOSurfaceRef))\n", stderr)
    }
    func install() -> Bool {
        let request = state.descriptor.encode(), result = IOSurfaceOneShot<Data>()
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        remote.installPool(request, surfaces: surfaces) { result.resolve($0) }
        guard let response = result.wait(seconds: 5), DispatchTime.now().uptimeNanoseconds < deadline,
              isAlive(), IOSurfaceFrameWire.isSuccessReply(response, to: request) else {
            state.close(); return false
        }
        return true
    }
    /// A lack of FREE slots returns nil without invoking `read`.
    func publish(read: (UnsafeMutablePointer<UInt8>, Int, inout od_display_frame_info) -> UInt32) -> UInt64? {
        let now = DispatchTime.now().uptimeNanoseconds
        if !isAlive() || deadlines.values.contains(where: { $0 <= now }) { state.close(); return nil }
        guard let index = state.beginWrite() else { return nil }
        let surface = surfaces[index]
        guard surface.width == 640, surface.height == 480, surface.bytesPerRow == 2560,
              surface.bytesPerElement == 4, surface.pixelFormat == 0x42475241, surface.planeCount == 0,
              surface.allocationSize >= 1_228_800, surface.allocationSize <= 4_194_304,
              lockSurface(surface) else { state.close(); return nil }
        let base = surface.baseAddress
        guard UInt(bitPattern: base) != 0 else {
            _ = unlockSurface(surface); state.close(); return nil
        }
        var info = od_display_frame_info()
        reads += 1
        let status = read(base.assumingMemoryBound(to: UInt8.self), 1_228_800, &info)
        let digest = SHA256.hash(data: Data(bytes: base, count: 1_228_800))
            .map { String(format: "%02x", $0) }.joined()
        let unlocked = unlockSurface(surface)
        guard status == OD_DISPLAY_STATUS_OK.rawValue, unlocked, isAlive(), info.width == 640, info.height == 480,
              info.stride == 2560, info.format == 1, info.mode_change_count == 1,
              let token = state.publish(slot: index, generation: info.generation, modeEpoch: info.mode_change_count) else {
            state.close(); return nil
        }
        let request = token.encode()
        deadlines[token.lease] = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        remote.present(request) { [weak self] response in self?.enqueue(Result(token: token, response: response)) }
        let wire = token.encode().map { String(format: "%02x", $0) }.joined()
        fputs("C2 PRODUCER slot=\(token.slot) generation=\(token.generation) lease=\(token.lease) sha256=\(digest) surface=\(IOSurfaceGetID(surface as IOSurfaceRef)) token=\(wire)\n", stderr)
        return token.generation
    }
    private func enqueue(_ result: Result) {
        lock.lock()
        if results.count < 2 { results.append(result) } else { overflow = true }
        lock.unlock(); available.signal()
    }
    func awaitRelease(seconds: TimeInterval = 5) -> IOSurfaceFrameWire.Token? {
        let now = DispatchTime.now().uptimeNanoseconds
        guard isAlive(), let deadline = deadlines.values.min(), now < deadline,
              available.wait(timeout: .now() + min(seconds, Double(deadline - now) / 1e9)) == .success else { state.close(); return nil }
        lock.lock(); let overloaded = overflow; let result = results.isEmpty ? nil : results.removeFirst(); lock.unlock()
        let checkedAt = DispatchTime.now().uptimeNanoseconds
        guard !overloaded, isAlive(), let result, let ownDeadline = deadlines[result.token.lease],
              checkedAt < ownDeadline, deadlines.values.allSatisfy({ checkedAt < $0 }),
              let response = result.response,
              IOSurfaceFrameWire.isSuccessReply(response, to: result.token.encode()), state.release(result.token) else {
            state.close(); return nil
        }
        deadlines.removeValue(forKey: result.token.lease)
        return result.token
    }
    func close() -> Bool {
        guard isAlive(), !state.closed, deadlines.isEmpty, state.slots.allSatisfy({ $0 == .free }) else { state.close(); return false }
        let request = IOSurfaceFrameWire.closeRequest(state.descriptor.identity), result = IOSurfaceOneShot<Data>()
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        remote.closePool(request) { result.resolve($0) }
        let ok = result.wait(seconds: 5).map { DispatchTime.now().uptimeNanoseconds < deadline && IOSurfaceFrameWire.isSuccessReply($0, to: request) } ?? false
        state.close(); return ok
    }
    func shutdown() {
        state.close(); let drops = surfaces.count; surfaces.removeAll()
        if drops > 0 { fputs("C2 PRODUCER DROPS=\(drops) TEXTURES=0\n", stderr) }
    }
}

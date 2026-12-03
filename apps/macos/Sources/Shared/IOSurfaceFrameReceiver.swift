import CryptoKit
import Foundation
import IOSurface

/// CPU-only C2 receiver. All validation, CPU reads, close and lease transitions
/// share one lock; no callback accesses the surface after that lock is released.
final class IOSurfaceFrameReceiver {
    private struct Pending {
        let token: IOSurfaceFrameWire.Token
        let bytes: Data
        let reply: (Data) -> Void
        let timeout: DispatchWorkItem
        let deadline: UInt64
    }
    private let lock = NSLock()
    private let expectedRun: Data
    private let expectedEpoch: UInt64
    private let onFailure: () -> Void
    private let lockRead: (IOSurface) -> Bool
    private let unlockRead: (IOSurface) -> Bool
    private var state: IOSurfaceFrameConsumerState?
    private var surfaces: [IOSurface] = []
    private var pending: [Pending?] = [nil, nil]
    private var terminal = false
    private var releases = 0

    init(run: UUID, epoch: UInt64,
         lockRead: @escaping (IOSurface) -> Bool = { $0.lock(options: .readOnly, seed: nil) == 0 },
         unlockRead: @escaping (IOSurface) -> Bool = { $0.unlock(options: .readOnly, seed: nil) == 0 },
         onFailure: @escaping () -> Void) {
        var raw = run.uuid; expectedRun = withUnsafeBytes(of: &raw) { Data($0) }
        expectedEpoch = epoch; self.onFailure = onFailure; self.lockRead = lockRead; self.unlockRead = unlockRead
    }
    private static func valid(_ surface: IOSurface) -> Bool {
        surface.width == 640 && surface.height == 480 && surface.bytesPerRow == 2560 &&
        surface.bytesPerElement == 4 && surface.planeCount == 0 && surface.pixelFormat == 0x42475241 &&
        surface.allocationSize >= 1_228_800 && surface.allocationSize <= 4_194_304
    }
    func install(_ request: Data, surfaces offered: [IOSurface], reply: @escaping (Data) -> Void) {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        lock.lock()
        guard !terminal, DispatchTime.now().uptimeNanoseconds < deadline,
              state == nil, let d = IOSurfaceFrameWire.Descriptor.decode(request),
              d.identity.run == expectedRun, d.identity.epoch == expectedEpoch,
              offered.count == 2, offered.allSatisfy(Self.valid),
              IOSurfaceGetID(offered[0] as IOSurfaceRef) != 0,
              IOSurfaceGetID(offered[1] as IOSurfaceRef) != 0,
              IOSurfaceGetID(offered[0] as IOSurfaceRef) != IOSurfaceGetID(offered[1] as IOSurfaceRef),
              let response = IOSurfaceFrameWire.successReply(to: request),
              DispatchTime.now().uptimeNanoseconds < deadline else {
            terminal = true; lock.unlock(); onFailure(); return
        }
        surfaces = offered; state = IOSurfaceFrameConsumerState(descriptor: d)
        fputs("C2 CONSUMER IMPORTS=2 SLOT0=\(IOSurfaceGetID(offered[0] as IOSurfaceRef)) SLOT1=\(IOSurfaceGetID(offered[1] as IOSurfaceRef))\n", stderr)
        reply(response); lock.unlock()
    }
    func present(_ request: Data, reply: @escaping (Data) -> Void) {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        lock.lock()
        guard !terminal, DispatchTime.now().uptimeNanoseconds < deadline, let token = IOSurfaceFrameWire.Token.decode(request),
              var current = state, current.accept(token), surfaces.count == 2,
              Self.valid(surfaces[Int(token.slot)]), pending[Int(token.slot)] == nil else {
            terminal = true; lock.unlock(); onFailure(); return
        }
        state = current
        let surface = surfaces[Int(token.slot)]
        guard lockRead(surface) else { terminal = true; lock.unlock(); onFailure(); return }
        let base = surface.baseAddress
        guard UInt(bitPattern: base) != 0 else {
            _ = unlockRead(surface); terminal = true; lock.unlock(); onFailure(); return
        }
        let digest = SHA256.hash(data: Data(bytes: base, count: 1_228_800))
            .map { String(format: "%02x", $0) }.joined()
        guard unlockRead(surface),
              DispatchTime.now().uptimeNanoseconds < deadline else { terminal = true; lock.unlock(); onFailure(); return }
        let timer = DispatchWorkItem { [weak self] in self?.expire(token) }
        pending[Int(token.slot)] = Pending(token: token, bytes: Data(request), reply: reply, timeout: timer, deadline: deadline)
        let wire = token.encode().map { String(format: "%02x", $0) }.joined()
        fputs("C2 CONSUMER slot=\(token.slot) generation=\(token.generation) lease=\(token.lease) sha256=\(digest) surface=\(IOSurfaceGetID(surface as IOSurfaceRef)) token=\(wire)\n", stderr)
        lock.unlock()
        DispatchQueue.global().asyncAfter(deadline: DispatchTime(uptimeNanoseconds: deadline), execute: timer)
    }
    func release(slot: Int) -> Bool {
        lock.lock()
        guard !terminal, pending.indices.contains(slot), let item = pending[slot],
              DispatchTime.now().uptimeNanoseconds < item.deadline, var current = state,
              current.finish(item.token), let response = IOSurfaceFrameWire.successReply(to: item.bytes) else {
            let fail = !terminal; terminal = true; lock.unlock(); if fail { onFailure() }; return false
        }
        state = current; pending[slot] = nil; item.timeout.cancel(); releases += 1
        item.reply(response); lock.unlock(); return true
    }
    func pendingMask() -> Int {
        lock.lock(); defer { lock.unlock() }
        guard !terminal else { return 0 }
        return pending.enumerated().reduce(0) { $0 | ($1.element == nil ? 0 : 1 << $1.offset) }
    }
    func closePool(_ request: Data, reply: @escaping (Data) -> Void) {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        lock.lock()
        guard !terminal, DispatchTime.now().uptimeNanoseconds < deadline,
              let identity = IOSurfaceFrameWire.decodeClose(request),
              let current = state, current.descriptor.identity == identity,
              pending.allSatisfy({ $0 == nil }), let response = IOSurfaceFrameWire.successReply(to: request),
              DispatchTime.now().uptimeNanoseconds < deadline else {
            terminal = true; lock.unlock(); onFailure(); return
        }
        terminal = true; state = nil; let drops = surfaces.count; surfaces.removeAll()
        fputs("C2 CONSUMER DROPS=\(drops) RELEASES=\(releases) TEXTURES=0\n", stderr)
        reply(response); lock.unlock()
    }
    private func expire(_ token: IOSurfaceFrameWire.Token) {
        lock.lock()
        let shouldFail = !terminal && pending[Int(token.slot)]?.token == token
        if shouldFail { terminal = true }
        lock.unlock()
        if shouldFail { onFailure() }
    }
    func close() {
        lock.lock(); terminal = true
        pending.forEach { $0?.timeout.cancel() }; pending = [nil, nil]; state = nil
        let drops = surfaces.count; surfaces.removeAll()
        if drops > 0 { fputs("C2 CONSUMER TERMINAL_DROPS=\(drops) TEXTURES=0\n", stderr) }
        lock.unlock()
    }
}

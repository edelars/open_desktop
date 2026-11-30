import CryptoKit
import Darwin
import Foundation
import IOSurface
import ODHostABI
#if canImport(ODShared)
import ODShared
#endif

/// Private C3 prerequisite fixture. Guest reads occur only on the caller's
/// serial owner; XPC callbacks update the bounded lease ledger under its lock.
final class IOSurfaceGPUFixtureProducer: NSObject, IOSurfaceGPUHelperRPC {
    private let lock = NSLock()
    private let changed = DispatchSemaphore(value: 0)
    private let alive: () -> Bool
    private let failConnection: () -> Void
    private var remote: IOSurfaceGPUAppRPC?
    private let surfaces: [IOSurface]
    private var state: IOSurfaceFrameProducerState
    private var outstanding: [UInt64: IOSurfaceGPUWire.Token] = [:]
    private var deadlines: [UInt64: UInt64] = [:]
    private var presentedLeases = Set<UInt64>()
    private var releasedLeases = Set<UInt64>()
    private var terminal = false
    private var drainRequested = false
    private var drainRequestReply: ((Data) -> Void)?
    private var draining = false
    private var drainReply = false
    private var drainDeadline: UInt64 = 0
    private let timeout: UInt64 = 5_000_000_000
    private(set) var reads = 0

    init?(record: IOSurfaceRelayRecord, alive: @escaping () -> Bool, failConnection: @escaping () -> Void) {
        guard let run = UUID(uuidString: record.run),
              let identity = IOSurfaceGPUWire.Identity(runUUID: run, epoch: record.epoch, poolUUID: UUID()),
              let descriptor = IOSurfaceGPUWire.Descriptor(identity: identity, modeEpoch: 1),
              let a = IOSurface(properties: [.width: 640, .height: 480, .bytesPerElement: 4, .bytesPerRow: 2560, .pixelFormat: 0x42475241]),
              let b = IOSurface(properties: [.width: 640, .height: 480, .bytesPerElement: 4, .bytesPerRow: 2560, .pixelFormat: 0x42475241]),
              IOSurfaceGetID(a as IOSurfaceRef) != 0, IOSurfaceGetID(b as IOSurfaceRef) != 0,
              IOSurfaceGetID(a as IOSurfaceRef) != IOSurfaceGetID(b as IOSurfaceRef) else { return nil }
        self.alive = alive; self.failConnection = failConnection
        surfaces = [a, b]; state = IOSurfaceFrameProducerState(descriptor: descriptor)
        super.init()
    }
    func attach(_ remote: IOSurfaceGPUAppRPC) { lock.lock(); self.remote = remote; lock.unlock() }
    private func now() -> UInt64 { DispatchTime.now().uptimeNanoseconds }
    private func validLocked(_ time: UInt64) -> Bool {
        !terminal && remote != nil && alive() && deadlines.values.allSatisfy { time < $0 } && (!draining || time < drainDeadline)
    }
    private func failLocked() { terminal = true; state.close() }
    private func fail() {
        lock.lock(); failLocked(); lock.unlock(); changed.signal(); failConnection()
    }
    func install() -> Bool {
        guard let remote else { return false }
        let request = IOSurfaceGPUWire.descriptor(state.descriptor), result = IOSurfaceOneShot<Data>()
        let deadline = now() + timeout
        remote.installPool(request, surfaces: surfaces) { result.resolve($0) }
        guard let response = result.wait(seconds: 5), now() < deadline, alive(),
              IOSurfaceGPUWire.isSuccess(response, request: request) else { fail(); return false }
        return true
    }
    func publish(read: (UnsafeMutablePointer<UInt8>, Int, inout od_display_frame_info) -> UInt32) -> UInt64? {
        lock.lock()
        guard validLocked(now()), !draining, !drainRequested, let slot = state.beginWrite() else {
            if !validLocked(now()) { failLocked() }
            lock.unlock(); return nil
        }
        lock.unlock()
        let surface = surfaces[slot]
        guard surface.width == 640, surface.height == 480, surface.bytesPerRow == 2560,
              surface.bytesPerElement == 4, surface.pixelFormat == 0x42475241, surface.planeCount == 0,
              surface.allocationSize >= 1_228_800, surface.allocationSize <= 4_194_304,
              surface.lock(options: [], seed: nil) == 0 else { fail(); return nil }
        let base = surface.baseAddress
        guard UInt(bitPattern: base) != 0 else { _ = surface.unlock(options: [], seed: nil); fail(); return nil }
        var info = od_display_frame_info()
        reads += 1
        let status = read(base.assumingMemoryBound(to: UInt8.self), 1_228_800, &info)
        let digest = SHA256.hash(data: Data(bytes: base, count: 1_228_800)).map { String(format: "%02x", $0) }.joined()
        let unlocked = surface.unlock(options: [], seed: nil) == 0
        lock.lock()
        guard validLocked(now()), !drainRequested, status == OD_DISPLAY_STATUS_OK.rawValue, unlocked,
              info.width == 640, info.height == 480, info.stride == 2560, info.format == 1,
              info.mode_change_count == 1,
              let token = state.publish(slot: slot, generation: info.generation, modeEpoch: info.mode_change_count),
              let remote else { failLocked(); lock.unlock(); changed.signal(); failConnection(); return nil }
        outstanding[token.lease] = token; deadlines[token.lease] = now() + timeout
        let request = IOSurfaceGPUWire.token(token)
        // Dispatch under the ledger lock so DRAIN cannot snapshot an undispatched lease.
        remote.present(request) { [weak self] response in self?.release(token, response: response) }
        lock.unlock()
        let wire = request.map { String(format: "%02x", $0) }.joined()
        fputs("C3 PRODUCER slot=\(token.slot) generation=\(token.generation) lease=\(token.lease) sha256=\(digest) surface=\(IOSurfaceGetID(surface as IOSurfaceRef)) token=\(wire)\n", stderr)
        return token.generation
    }
    private func release(_ token: IOSurfaceGPUWire.Token, response: Data) {
        lock.lock()
        if validLocked(now()), outstanding[token.lease] == token,
           IOSurfaceGPUWire.isSuccess(response, request: IOSurfaceGPUWire.token(token)), state.release(token) {
            outstanding.removeValue(forKey: token.lease); deadlines.removeValue(forKey: token.lease)
            releasedLeases.insert(token.lease)
        } else { failLocked() }
        let failed = terminal
        lock.unlock(); changed.signal(); if failed { failConnection() }
    }
    func presented(_ evidence: Data, reply: @escaping (Data) -> Void) {
        lock.lock()
        let decoded = IOSurfaceGPUWire.decodePresented(evidence)
        let success: Data?
        if validLocked(now()), let (token, _) = decoded, outstanding[token.lease] == token,
           !presentedLeases.contains(token.lease), let response = IOSurfaceGPUWire.successReply(evidence) {
            presentedLeases.insert(token.lease); success = response
        } else { failLocked(); success = nil }
        reply(success ?? Data())
        lock.unlock(); changed.signal(); if success == nil { failConnection() }
    }
    func requestDrain(_ identity: Data, reply: @escaping (Data) -> Void) {
        lock.lock()
        if validLocked(now()), !drainRequested,
           IOSurfaceGPUWire.decodeRequestDrain(identity) == state.descriptor.identity,
           IOSurfaceGPUWire.successReply(identity) != nil {
            drainRequested = true
            if draining, let response = IOSurfaceGPUWire.successReply(identity) {
                reply(response); lock.unlock(); changed.signal()
            } else {
                drainRequestReply = reply
                lock.unlock(); changed.signal()
            }
        } else {
            failLocked(); lock.unlock(); reply(Data()); changed.signal(); failConnection()
        }
    }
    var needsDrain: Bool {
        lock.lock(); defer { lock.unlock() }
        return drainRequested && !draining && !terminal
    }
    private func wait(until predicate: () -> Bool) -> Bool {
        while true {
            lock.lock()
            let time = now(), ok = validLocked(time), done = predicate(), requested = drainRequested && !draining
            let deadline = min(deadlines.values.min() ?? (time + timeout), draining ? drainDeadline : UInt64.max)
            if !ok { failLocked() }
            lock.unlock()
            if !ok { failConnection(); return false }
            if done { return true }
            if requested { return false }
            guard deadline > time, changed.wait(timeout: .now() + Double(deadline - time) / 1e9) == .success else { fail(); return false }
        }
    }
    func awaitPresented(_ lease: UInt64) -> Bool { wait { presentedLeases.contains(lease) } }
    func awaitRelease(_ lease: UInt64) -> Bool { wait { releasedLeases.contains(lease) } }
    var finalLeaseOutstanding: Bool {
        lock.lock(); defer { lock.unlock() }
        return outstanding[3]?.generation == 4
    }
    var presentedCount: Int { lock.lock(); defer { lock.unlock() }; return presentedLeases.count }
    func drainAndClose() -> Bool {
        lock.lock()
        guard validLocked(now()), !draining, let remote,
              let request = IOSurfaceGPUWire.drainRequest(identity: state.descriptor.identity,
                  tokens: outstanding.values.sorted { $0.lease < $1.lease }) else {
            failLocked(); lock.unlock(); failConnection(); return false
        }
        draining = true; drainDeadline = now() + timeout
        remote.drainPool(request) { [weak self] response in
            guard let self else { return }
            self.lock.lock()
            if self.validLocked(self.now()), IOSurfaceGPUWire.isSuccess(response, request: request) { self.drainReply = true }
            else { self.failLocked() }
            let failed = self.terminal
            self.lock.unlock(); self.changed.signal(); if failed { self.failConnection() }
        }
        let pendingReply = drainRequestReply
        drainRequestReply = nil
        let requestReply = IOSurfaceGPUWire.successReply(IOSurfaceGPUWire.requestDrainRecord(state.descriptor.identity))
        if let pendingReply, let requestReply { pendingReply(requestReply) }
        lock.unlock()
        guard wait(until: { drainReply && outstanding.isEmpty }) else { return false }
        let requestClose = IOSurfaceGPUWire.close(state.descriptor.identity), result = IOSurfaceOneShot<Data>()
        let deadline = now() + timeout
        remote.closePool(requestClose) { result.resolve($0) }
        guard let response = result.wait(seconds: 5), now() < deadline, alive(),
              IOSurfaceGPUWire.isSuccess(response, request: requestClose) else { fail(); return false }
        lock.lock(); state.close(); terminal = true; lock.unlock()
        return true
    }
}

enum IOSurfaceGPUFixture {
    static func run(imagePath: String, offscreen: Bool = false) -> Int32 {
        guard var record = IOSurfaceRelayRecord.receive(from: STDIN_FILENO) else { return 2 }
        defer { record.clearCapability() }
        let monitor = IOSurfaceDirectMonitor(controlFD: STDIN_FILENO)
        guard let producer = IOSurfaceGPUFixtureProducer(record: record, alive: { monitor.isAlive() }, failConnection: { monitor.lost() }),
              let channels = IOSurfaceBrokerClient.connect(record: record, monitor: monitor,
                  exportedInterface: IOSurfaceGPUInterfaces.helper(), exportedObject: producer,
                  remoteInterface: IOSurfaceGPUInterfaces.app()) else { return 3 }
        defer { monitor.disarm(); channels.direct.invalidate(); channels.broker.invalidate() }
        guard let proxy = channels.direct.remoteObjectProxyWithErrorHandler({ error in
            fputs("C3 XPC ERROR: \(error)\n", stderr); monitor.lost()
        }) as? IOSurfaceGPUAppRPC else { return 4 }
        producer.attach(proxy)
        let owner = FirmwareInputOwner(shouldContinue: { monitor.isAlive() })
        defer { if producer.needsDrain { _ = producer.drainAndClose() }; owner.close() }
        do {
            try owner.start(imagePath: imagePath, withXHCI: true, primeQueueFull: false, conInProbe: true)
            guard producer.install(), producer.publish(read: owner.readFrameInto) == 2,
                  offscreen || producer.awaitPresented(1) else { return 5 }
            guard case .accepted = owner.submit(.usage(InputUsage(page: 7, id: 4, down: true)), currentMode: owner.mode) else { return 6 }
            try owner.publishPendingConInStage { _ in producer.publish(read: owner.readFrameInto) }
            guard producer.reads == 2 else { return 7 }
            if offscreen {
                let before = producer.reads
                guard producer.publish(read: owner.readFrameInto) == nil, producer.reads == before else { return 7 }
                fputs("C3 OFFSCREEN BOTH_HELD NO_READ=2\n", stderr)
                var checked: UInt8 = 0x42
                guard write(STDIN_FILENO, &checked, 1) == 1 else { return 7 }
            }
            guard (offscreen || producer.awaitPresented(2)), producer.awaitRelease(1) else { return 7 }
            guard case .accepted = owner.submit(.usage(InputUsage(page: 7, id: 4, down: false)), currentMode: owner.mode) else { return 8 }
            try owner.publishPendingConInStage { _ in producer.publish(read: owner.readFrameInto) }
            if offscreen {
                var p = pollfd(fd: STDIN_FILENO, events: Int16(POLLIN), revents: 0)
                var byte: UInt8 = 0
                guard poll(&p, 1, 5000) > 0, read(STDIN_FILENO, &byte, 1) == 1, byte == 0x47 else { return 9 }
            }
            guard producer.reads == 3, (offscreen ? producer.presentedCount == 0 : producer.awaitPresented(3)), owner.conInComplete,
                  producer.finalLeaseOutstanding, producer.drainAndClose() else { return 9 }
            try owner.closeChecked()
            fputs(offscreen ? "C3 OWNER OFFSCREEN=3 PRESENTED=0 DRAIN CLOSE PASS\n" : "C3 OWNER COMPLETE PRESENTED=3 DRAIN CLOSE PASS\n", stdout); fflush(stdout)
            return 0
        } catch { fputs("C3 OWNER ERROR: \(error)\n", stderr); return 10 }
    }
}

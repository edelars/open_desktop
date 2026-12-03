import Darwin
import Foundation
import IOSurface
#if canImport(ODShared)
import ODShared
#endif

/// CPU-only opt-in capability specimen over the authenticated direct channel.
enum IOSurfaceTransferFixture {
    static func run(hold: Bool = false) -> Int32 {
        guard var record = IOSurfaceRelayRecord.receive(from: STDIN_FILENO) else { return 2 }
        defer { record.clearCapability() }
        let monitor = IOSurfaceDirectMonitor(controlFD: STDIN_FILENO)
        guard let channels = IOSurfaceBrokerClient.connect(record: record, monitor: monitor) else { return 3 }
        defer { monitor.disarm(); channels.direct.invalidate(); channels.broker.invalidate() }
        guard let proxy = channels.direct.remoteObjectProxyWithErrorHandler({ error in fputs("SURFACE XPC ERROR: \(error)\n", stderr) }) as? IOSurfaceDirectRPC else { return 4 }
        guard autoreleasepool(invoking: { sendFirst(proxy: proxy) }) else { fputs("SURFACE FIRST OFFER FAILED\n", stderr); return 5 }
        if hold {
            fputs("SURFACE HELD PID=\(getpid())\n", stdout); fflush(stdout)
            var waiter = pollfd(fd: STDIN_FILENO, events: Int16(POLLIN), revents: 0)
            guard poll(&waiter, 1, 5000) > 0 else { return 10 }
            var command: UInt8 = 0
            guard read(STDIN_FILENO, &command, 1) == 1, command == 0x43 else { return 10 }
        }
        guard autoreleasepool(invoking: { exchange(proxy: proxy) }) else { fputs("SURFACE RELEASE OR SECOND OFFER FAILED\n", stderr); return 7 }
        let finished = IOSurfaceOneShot<Bool>()
        proxy.finishSurface { finished.resolve($0) }
        guard finished.wait(seconds: 5) == true, monitor.isAlive() else { return 9 }
        fputs("SURFACE 64x64 BGRA STRIDE=256 ALLOC=16384 PLANES=0 GEN1=\(IOSurfaceTransferProof.hashes[0]) GEN2=\(IOSurfaceTransferProof.hashes[1]) RELEASE PASS HELPER_CREATED=1 HELPER_DROPPED=1 HELPER_RETURNED=1 HELPER_RETURNED_DROPPED=1 TEXTURES=0\n", stdout); fflush(stdout)
        return 0
    }
    private static func sendFirst(proxy: IOSurfaceDirectRPC) -> Bool {
        guard let initial = IOSurface(properties: [.width: 64, .height: 64, .bytesPerElement: 4,
                                                     .bytesPerRow: 256, .pixelFormat: 0x42475241]),
              IOSurfaceTransferProof.fill(initial, value: 0x11) else { fputs("SURFACE CREATE OR FILL FAILED\n", stderr); return false }
        let first = IOSurfaceOneShot<Bool>()
        proxy.offerSurface([initial], generation: 1) { first.resolve($0) }
        return first.wait(seconds: 5) == true
    }
    private static func exchange(proxy: IOSurfaceDirectRPC) -> Bool {
        let released = IOSurfaceOneShot<[IOSurface]>()
        proxy.releaseSurface { released.resolve($0) }
        guard let array = released.wait(seconds: 5), array.count == 1,
              IOSurfaceTransferProof.digest(array[0]) == IOSurfaceTransferProof.hashes[0],
              IOSurfaceTransferProof.fill(array[0], value: 0xa5) else { return false }
        let second = IOSurfaceOneShot<Bool>()
        proxy.offerSurface(array, generation: 2) { second.resolve($0) }
        return second.wait(seconds: 5) == true
    }
}

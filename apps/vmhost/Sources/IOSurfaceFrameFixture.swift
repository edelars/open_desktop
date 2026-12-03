import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif

/// Test-only serial guest owner → IOSurface pool. stdin is bootstrap followed
/// by a separate one-byte orchestration channel; frame callbacks never run guest.
enum IOSurfaceFrameFixture {
    static func run(imagePath: String) -> Int32 {
        guard var record = IOSurfaceRelayRecord.receive(from: STDIN_FILENO) else { return 2 }
        defer { record.clearCapability() }
        let monitor = IOSurfaceDirectMonitor(controlFD: STDIN_FILENO)
        guard let channels = IOSurfaceBrokerClient.connect(record: record, monitor: monitor) else { return 3 }
        defer { monitor.disarm(); channels.direct.invalidate(); channels.broker.invalidate() }
        guard let proxy = channels.direct.remoteObjectProxyWithErrorHandler({ error in
            fputs("C2 XPC ERROR: \(error)\n", stderr); monitor.lost()
        }) as? IOSurfaceDirectRPC,
              let producer = IOSurfaceFrameProducer(record: record, remote: proxy, isAlive: { monitor.isAlive() }) else { return 4 }
        defer { producer.shutdown() }
        let owner = FirmwareInputOwner(shouldContinue: { monitor.isAlive() })
        defer { owner.close() }
        do {
            try owner.start(imagePath: imagePath, withXHCI: true, primeQueueFull: false, conInProbe: true)
            guard monitor.isAlive(), producer.install(), producer.publish(read: owner.readFrameInto) == 2 else { return 5 }
            guard case .accepted = owner.submit(.usage(InputUsage(page: 7, id: 4, down: true)), currentMode: owner.mode) else { return 6 }
            try owner.publishPendingConInStage { _ in producer.publish(read: owner.readFrameInto) }
            guard producer.reads == 2 else { return 7 }
            let before = producer.reads
            guard producer.publish(read: owner.readFrameInto) == nil, producer.reads == before, !producer.state.closed else { return 8 }
            fputs("C2 BOTH_HELD NO_READ=\(producer.reads)\n", stdout); fflush(stdout)
            guard let first = producer.awaitRelease(), first.slot == 0, first.generation == 2 else { return 9 }
            guard case .accepted = owner.submit(.usage(InputUsage(page: 7, id: 4, down: false)), currentMode: owner.mode) else { return 10 }
            try owner.publishPendingConInStage { _ in producer.publish(read: owner.readFrameInto) }
            guard producer.reads == 3 else { return 11 }
            fputs("C2 REUSED_SLOT=0 GENERATION=4 READS=3\n", stdout); fflush(stdout)
            guard let second = producer.awaitRelease(), let third = producer.awaitRelease(),
                  Set([second.generation, third.generation]) == Set([3, 4]),
                  owner.conInComplete, producer.close() else { return 12 }
            try owner.closeChecked()
            fputs("C2 OWNER COMPLETE RELEASES=3 CLOSE PASS\n", stdout); fflush(stdout)
            return 0
        } catch { fputs("C2 OWNER ERROR: \(error)\n", stderr); return 13 }
    }
}

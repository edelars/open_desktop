import Darwin
import Foundation
import ODShared

/// Retains an actual endpoint object across listener close and a new run.
enum IOSurfaceStaleSmoke {
    private static func readLine(_ fd: Int32) -> String? {
        var result = [UInt8]()
        let deadline = DispatchTime.now().uptimeNanoseconds + 15_000_000_000
        while result.count < 512 {
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { return nil }
            var waiter = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            guard poll(&waiter, 1, Int32((deadline - now) / 1_000_000)) > 0 else { return nil }
            var byte: UInt8 = 0
            guard read(fd, &byte, 1) == 1 else { return nil }
            if byte == 10 { return String(bytes: result, encoding: .utf8) }
            result.append(byte)
        }
        return nil
    }

    private static func samePIDRevocation(helper: String) throws {
        let lease = try IOSurfaceBrokerLease(vmhost: helper)
        let process = Process(); let input = Pipe(); let output = Pipe()
        process.executableURL = URL(fileURLWithPath: helper)
        process.arguments = ["--iosurface-revocation-fixture"]
        process.standardInput = input; process.standardOutput = output
        let done = DispatchSemaphore(value: 0)
        process.terminationHandler = { _ in done.signal() }
        try process.run()
        defer {
            _ = lease.close()
            try? input.fileHandleForWriting.close(); try? output.fileHandleForReading.close()
            if process.isRunning { _ = kill(process.processIdentifier, SIGKILL); _ = done.wait(timeout: .now() + 2) }
        }
        let pid = process.processIdentifier
        guard lease.register(vmhostPID: pid), var record = lease.bootstrapRecord() else { throw POSIXError(.EIO) }
        let sent = record.send(to: input.fileHandleForWriting.fileDescriptor)
        record.clearCapability()
        guard sent, let pre = readLine(output.fileHandleForReading.fileDescriptor),
              pre == "PRE_CLOSE PID=\(pid) AUTHENTICATED_PING PASS", lease.close() else { throw POSIXError(.EIO) }
        var command: UInt8 = 0x43
        guard write(input.fileHandleForWriting.fileDescriptor, &command, 1) == 1,
              let post = readLine(output.fileHandleForReading.fileDescriptor),
              post == "POST_CLOSE PID=\(pid) OLD_PING REJECTED OLD_ENDPOINT AUTH REJECTED",
              done.wait(timeout: .now() + 5) == .success, process.terminationStatus == 0 else { throw POSIXError(.EIO) }
        fputs("\(pre)\n\(post)\nSAME_PID CLOSE BOOTOUT REAP PASS\n", stderr)
    }

    static func surfaceTransfer(hold: Bool = false) -> Never {
        DispatchQueue.global().async {
            let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/od-vmhost").path
            do {
                let lease = try IOSurfaceBrokerLease(vmhost: helper, testSurface: true)
                let process = Process(); let input = Pipe(); let output = Pipe()
                process.executableURL = URL(fileURLWithPath: helper)
                process.arguments = [hold ? "--iosurface-transfer-fixture-hold" : "--iosurface-transfer-fixture"]
                process.standardInput = input; process.standardOutput = output
                let done = DispatchSemaphore(value: 0)
                process.terminationHandler = { _ in done.signal() }
                try process.run()
                defer {
                    _ = lease.close(); try? input.fileHandleForWriting.close(); try? output.fileHandleForReading.close()
                    if process.isRunning { _ = kill(process.processIdentifier, SIGKILL); _ = done.wait(timeout: .now() + 2) }
                }
                let pid = process.processIdentifier
                guard lease.register(vmhostPID: pid), var record = lease.bootstrapRecord() else { throw POSIXError(.EIO) }
                let sent = record.send(to: input.fileHandleForWriting.fileDescriptor); record.clearCapability()
                if hold {
                    guard sent, let held = readLine(output.fileHandleForReading.fileDescriptor),
                          held == "SURFACE HELD PID=\(pid)" else { throw POSIXError(.EIO) }
                    fputs("\(held) SERVICE=\(lease.service)\n", stderr); fflush(stderr)
                    guard done.wait(timeout: .now() + 8) == .success else { throw POSIXError(.ETIMEDOUT) }
                    guard lease.close() else { throw POSIXError(.EIO) }
                    fputs("SURFACE HOLD CLEANUP HELPER=\(pid) BOOTOUT REAP PASS\n", stderr)
                    exit(1)
                }
                guard sent, let result = readLine(output.fileHandleForReading.fileDescriptor), result.contains("RELEASE PASS"),
                      done.wait(timeout: .now() + 5) == .success, process.terminationStatus == 0,
                      lease.close() else { throw POSIXError(.EIO) }
                fputs("\(result)\nSURFACE HELPER=\(pid) EXIT0 REAP BOOTOUT PASS\n", stderr)
                exit(0)
            } catch { fputs("SURFACE FAIL: \(error)\n", stderr); exit(1) }
        }
        dispatchMain()
    }

    static func run(bundle: String) -> Never {
        DispatchQueue.global().async {
            let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/od-vmhost").path
            do {
                try samePIDRevocation(helper: helper)
                let oldEvents = DispatchQueue(label: "od.stale.old.events")
                oldEvents.suspend()
                let oldDone = DispatchSemaphore(value: 0)
                var oldClient: ControlClientV2?
                var oldExit: ControlClientExit?
                var endpoint: NSXPCListenerEndpoint?
                oldClient = try ControlClientV2.launch(ControlClientLaunch(vmhostPath: helper, bundlePath: bundle,
                    displayChannel: false, iosurfaceBrokerRelayTest: true), deliveryQueue: oldEvents) { event in
                        if event == .ready {
                            endpoint = oldClient?.relayEndpointForStaleSmoke()
                            fputs("STALE OLD AUTHENTICATED PING PASS\n", stderr)
                            oldClient?.closeConnection()
                        }
                        if case .exited(let exit) = event { oldExit = exit; oldDone.signal() }
                    }
                oldEvents.resume()
                guard oldDone.wait(timeout: .now() + 15) == .success, let endpoint,
                      oldExit?.termination == .exited(0), oldClient?.relayCleanupSucceeded == true else {
                    oldClient?.terminate(); fputs("STALE FAIL old authenticated run or cleanup\n", stderr); exit(1)
                }
                let staleEvents = DispatchQueue(label: "od.stale.events")
                staleEvents.suspend()
                let done = DispatchSemaphore(value: 0)
                var ready = false
                var exited: ControlClientExit?
                let stale = try ControlClientV2.launch(ControlClientLaunch(vmhostPath: helper, bundlePath: bundle,
                    displayChannel: false, iosurfaceBrokerRelayTest: true, iosurfaceStaleEndpointTest: endpoint),
                    deliveryQueue: staleEvents) { event in
                        if event == .ready { ready = true }
                        if case .exited(let exit) = event { exited = exit; done.signal() }
                    }
                staleEvents.resume()
                guard done.wait(timeout: .now() + 15) == .success, !ready,
                      exited?.termination == .exited(2), stale.relayCleanupSucceeded == true else {
                    stale.terminate(); fputs("STALE FAIL stale endpoint accepted or cleanup failed\n", stderr); exit(1)
                }
                fputs("STALE FORMERLY AUTHENTICATED ENDPOINT REJECTED; OLD AND NEW JOBS REMOVED; HELPER REAPED\n", stderr)
                let fresh = Process()
                fresh.executableURL = Bundle.main.executableURL
                fresh.arguments = ["--iosurface-relay-smoke", bundle]
                let freshDone = DispatchSemaphore(value: 0)
                fresh.terminationHandler = { _ in freshDone.signal() }
                try fresh.run()
                guard freshDone.wait(timeout: .now() + 25) == .success else {
                    fresh.terminate(); fputs("STALE FAIL fresh run timeout\n", stderr); exit(1)
                }
                guard fresh.terminationStatus == 0 else { fputs("STALE FAIL fresh run\n", stderr); exit(1) }
                fputs("STALE ENDPOINT RESTART PASS\n", stderr); exit(0)
            } catch {
                fputs("STALE FAIL: \(error)\n", stderr); exit(1)
            }
        }
        dispatchMain()
    }
}

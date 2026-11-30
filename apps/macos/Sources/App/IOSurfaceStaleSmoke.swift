import Darwin
import Foundation
import ODShared

/// Retains an actual endpoint object across listener close and a new run.
enum IOSurfaceStaleSmoke {
    static func run(bundle: String) -> Never {
        DispatchQueue.global().async {
            let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/od-vmhost").path
            do {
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

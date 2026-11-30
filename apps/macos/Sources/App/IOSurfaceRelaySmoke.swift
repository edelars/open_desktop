import Darwin
import Foundation
import ODShared

/// Explicit private process smoke, never enabled by the normal application flow.
enum IOSurfaceRelaySmoke {
    static func run(bundle: String, mode: String, crossService: String?) -> Never {
        let delivery = DispatchQueue(label: "dev.opendesk.s10-17.smoke")
        delivery.suspend()
        DispatchQueue.global().async {
            let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/od-vmhost").path
            var client: ControlClientV2?
            var failure: String?
            func fail(_ reason: String) {
                guard failure == nil else { return }
                failure = reason
                fputs("S10-17 RELAY failure: \(reason)\n", stderr)
                guard let client else { exit(1) }
                client.terminate()
                DispatchQueue.global().asyncAfter(deadline: .now() + 10) {
                    fputs("S10-17 RELAY FAIL: cleanup deadline\n", stderr); exit(2)
                }
            }
            do {
                client = try ControlClientV2.launch(
                    ControlClientLaunch(vmhostPath: helper, bundlePath: bundle, displayChannel: false,
                                        iosurfaceBrokerRelayTest: true, iosurfaceBrokerAdversaryTest: mode == "adversary",
                                        iosurfaceBrokerCrossService: crossService,
                                        iosurfaceTimeoutTest: mode == "broker-timeout" ? "broker" : mode == "direct-timeout" ? "direct" : nil), deliveryQueue: delivery) { event in
                    switch event {
                    case .ready:
                        if mode == "broker-timeout" || mode == "direct-timeout" { fail("unexpected READY"); return }
                        fputs("S10-17 RELAY READY\n", stderr)
                        if mode == "fail" { fail("injected failure"); return }
                        if mode == "timeout" { return }
                        if mode == "hold" {
                            fputs("S10-17 RELAY HOLD ACTIVE\n", stderr)
                            delivery.asyncAfter(deadline: .now() + 10) { client?.closeConnection() }
                            return
                        }
                        if mode == "interrupt" {
                            fputs("S10-17 RELAY INJECT XPC INTERRUPTION\n", stderr)
                            client?.interruptIOSurfaceRelayForSmoke()
                            return
                        }
                        client?.configure(ControlV2Configure(machineProfile: 1, memoryMiB: 256)) { result in
                            guard case .success = result else { fail("configure \(result)"); return }
                            client?.start { result in
                                guard case .success = result else { fail("start \(result)"); return }
                                fputs("S10-17 RELAY START\n", stderr)
                                client?.stop { result in
                                    guard case .success = result else { fail("stop \(result)"); return }
                                    fputs("S10-17 RELAY STOP\n", stderr)
                                    client?.closeConnection()
                                }
                            }
                        }
                    case .exited(let status):
                        let service = client?.relayService ?? "missing"
                        let cleaned = client?.relayCleanupSucceeded == true
                        fputs("S10-17 RELAY SERVICE \(service) BOOTOUT_AND_ABSENCE \(cleaned ? "PASS" : "FAIL")\n", stderr)
                        guard cleaned else { fputs("S10-17 RELAY FAIL: cleanup\n", stderr); exit(2) }
                        if mode == "broker-timeout" || mode == "direct-timeout" {
                            guard status.termination == .exited(2) else { fputs("S10-17 RELAY FAIL expected handshake timeout\n", stderr); exit(1) }
                            fputs("S10-17 RELAY \(mode) CLOSED AND REAPED PASS\n", stderr); exit(0)
                        }
                        if let failure { fputs("S10-17 RELAY CLEANED AFTER \(failure) REAP PASS\n", stderr); exit(1) }
                        if mode == "interrupt" {
                            guard status.termination != .unavailable else { fputs("S10-17 RELAY FAIL: missing reap\n", stderr); exit(1) }
                            fputs("S10-17 RELAY INTERRUPTION CLOSED AND REAPED \(status.termination) PASS\n", stderr); exit(0)
                        }
                        guard status.termination == .exited(0) else { fputs("S10-17 RELAY FAIL: exit \(status)\n", stderr); exit(1) }
                        fputs("S10-17 RELAY EXIT 0 REAP PASS\n", stderr); exit(0)
                    case .startRejected(let reason): fail("rejected \(reason)")
                    case .protocolViolation(let text): fail(text)
                    default: break
                    }
                }
                fputs("S10-17 RELAY ACTIVE SERVICE \(client?.relayService ?? "missing")\n", stderr)
                delivery.asyncAfter(deadline: .now() + (mode == "timeout" ? 2 : 20)) { fail("timeout") }
                delivery.resume()
            } catch {
                fputs("S10-17 RELAY FAIL: launch \(error)\n", stderr)
                delivery.resume(); exit(1)
            }
        }
        dispatchMain()
    }
}

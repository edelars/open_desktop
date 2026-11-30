import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif

/// Private bounded process probe. stdin is a dedicated control pipe, never XPC.
enum IOSurfaceRevocationFixture {
    static func run() -> Int32 {
        guard var record = IOSurfaceRelayRecord.receive(from: STDIN_FILENO) else { return 2 }
        defer { record.clearCapability() }
        let monitor = IOSurfaceDirectMonitor(controlFD: STDIN_FILENO)
        var saved: NSXPCListenerEndpoint?
        guard let channels = IOSurfaceBrokerClient.connect(record: record, monitor: monitor,
                                                            endpointObserver: { saved = $0 }),
              let endpoint = saved else { return 3 }
        defer { monitor.disarm(); channels.direct.invalidate(); channels.broker.invalidate() }
        fputs("PRE_CLOSE PID=\(getpid()) AUTHENTICATED_PING PASS\n", stdout); fflush(stdout)
        var poller = pollfd(fd: STDIN_FILENO, events: Int16(POLLIN), revents: 0)
        guard poll(&poller, 1, 15_000) > 0 else { return 4 }
        var command: UInt8 = 0
        guard read(STDIN_FILENO, &command, 1) == 1, command == 0x43 else { return 5 }

        let ping = IOSurfaceOneShot<Bool>()
        let old = channels.direct.remoteObjectProxyWithErrorHandler { _ in ping.resolve(false) } as? IOSurfaceDirectRPC
        old?.ping { ping.resolve($0) }
        guard ping.wait(seconds: 3) == false else { return 6 }

        let reconnect = NSXPCConnection(listenerEndpoint: endpoint)
        guard IOSurfaceIdentity.pin(reconnect, cdhash: record.app.cdhash),
              let nonce = IOSurfaceIdentity.random(32) else { return 7 }
        reconnect.remoteObjectInterface = IOSurfaceDirectInterface.make()
        reconnect.resume()
        let challenge = IOSurfaceOneShot<Bool>()
        let peer = reconnect.remoteObjectProxyWithErrorHandler { _ in challenge.resolve(false) } as? IOSurfaceDirectRPC
        peer?.challenge(nonce) { appNonce, appMAC in
            guard let appNonce, let appMAC else { challenge.resolve(false); return }
            challenge.resolve(IOSurfaceAuth.verify(appMAC, capability: record.capability, role: "app",
                run: record.run, epoch: record.epoch, helperNonce: nonce, appNonce: appNonce))
        }
        let accepted = challenge.wait(seconds: 3)
        reconnect.invalidate()
        guard accepted == false else { return 8 }
        fputs("POST_CLOSE PID=\(getpid()) OLD_PING REJECTED OLD_ENDPOINT AUTH REJECTED\n", stdout); fflush(stdout)
        return 0
    }
}

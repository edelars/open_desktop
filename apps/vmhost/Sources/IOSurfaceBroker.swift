import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif

/// One transient launchd Mach service.  It owns at most one REGISTERed endpoint
/// and releases it after one GET; it never receives the fd8 capability.
final class IOSurfaceBroker: NSObject, NSXPCListenerDelegate, IOSurfaceBrokerRPC {
    private let expectedAppPID: pid_t
    private let expectedEUID: uid_t
    private let expectedASID: au_asid_t
    private let appHash: Data
    private let helperHash: Data
    private var endpoint: NSXPCListenerEndpoint?
    private var helperPID: pid_t?
    private var accepted: [NSXPCConnection] = []
    private let lock = NSLock()
    private var registered = false

    init(appPID: pid_t, euid: uid_t, asid: au_asid_t, appHash: Data, helperHash: Data) {
        expectedAppPID = appPID; expectedEUID = euid; expectedASID = asid
        self.appHash = appHash; self.helperHash = helperHash
    }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        guard connection.effectiveUserIdentifier == expectedEUID,
              connection.auditSessionIdentifier == expectedASID else { return false }
        lock.lock()
        let hash: Data? = connection.processIdentifier == expectedAppPID ? appHash :
            connection.processIdentifier == helperPID ? helperHash : nil
        lock.unlock()
        guard let hash, IOSurfaceIdentity.pin(connection, cdhash: hash) else { return false }
        connection.exportedInterface = IOSurfaceBrokerInterfaces.broker()
        connection.exportedObject = self
        connection.invalidationHandler = { [weak self, weak connection] in
            guard let self, let connection else { return }
            self.lock.lock(); self.accepted.removeAll { $0 === connection }; self.lock.unlock()
        }
        lock.lock(); accepted.append(connection); lock.unlock()
        connection.resume(); return true
    }

    func register(_ endpoint: NSXPCListenerEndpoint, vmhostPID: Int32, reply: @escaping (Bool) -> Void) {
        guard let peerPID = NSXPCConnection.current()?.processIdentifier, peerPID == expectedAppPID, vmhostPID > 0 else {
            reply(false); return
        }
        lock.lock()
        guard !registered else { lock.unlock(); reply(false); return }
        registered = true; self.endpoint = endpoint; helperPID = vmhostPID
        lock.unlock(); reply(true)
    }

    func get(_ reply: @escaping (NSXPCListenerEndpoint?) -> Void) {
        guard let peerPID = NSXPCConnection.current()?.processIdentifier else { reply(nil); return }
        lock.lock()
        guard peerPID == helperPID else { lock.unlock(); reply(nil); return }
        let value = endpoint; endpoint = nil; helperPID = nil
        lock.unlock(); reply(value)
    }
}

enum IOSurfaceBrokerMode {
    static func run(_ args: [String]) -> Int32? {
        guard args.first == "--iosurface-broker" else { return nil }
        guard args.count == 13, args[1] == "--service", args[3] == "--app-pid", args[5] == "--app-euid", args[7] == "--app-asid", args[9] == "--app-cdhash", args[11] == "--helper-cdhash" else { return VMHostExitStatus.usage }
        // The service name is declared by the private LaunchAgent plist; serviceListener obtains it from launchd.
        guard let pid = pid_t(args[4]), pid > 0, let euid = uid_t(args[6]), let asid = au_asid_t(args[8]) else { return VMHostExitStatus.usage }
        func parseHash(_ hex: String) -> Data? {
            guard hex.utf8.count == 40 else { return nil }
            var result = Data(); var cursor = hex.startIndex
            for _ in 0..<20 {
                let next = hex.index(cursor, offsetBy: 2)
                guard let value = UInt8(hex[cursor..<next], radix: 16) else { return nil }
                result.append(value); cursor = next
            }
            return result
        }
        guard let appHash = parseHash(args[10]), let helperHash = parseHash(args[12]) else { return VMHostExitStatus.usage }
        let listener = NSXPCListener(machServiceName: args[2])
        let broker = IOSurfaceBroker(appPID: pid, euid: euid, asid: asid, appHash: appHash, helperHash: helperHash)
        listener.delegate = broker
        listener.resume()
        dispatchMain()
    }
}

/// Handler is installed before resume; closure is latched even during handshake.
final class IOSurfaceDirectMonitor {
    private let lock = NSLock()
    private let controlFD: Int32
    private var terminal = false
    private var armed = true
    init(controlFD: Int32) { self.controlFD = controlFD }
    func lost() {
        lock.lock()
        guard armed else { lock.unlock(); return }
        terminal = true
        _ = shutdown(controlFD, SHUT_RDWR)
        lock.unlock()
    }
    func isAlive() -> Bool { lock.lock(); defer { lock.unlock() }; return armed && !terminal }
    func disarm() { lock.lock(); armed = false; lock.unlock() }
}

enum IOSurfaceBrokerClient {
    /// Explicit smoke-only: a second instance of this same signed helper must not GET the endpoint.
    static func adversary(args: [String]) -> Int32? {
        guard args.first == "--iosurface-broker-adversary" else { return nil }
        guard args.count == 2, let hash = IOSurfaceIdentity.cdhash(path: CommandLine.arguments[0]) else { return EXIT_FAILURE }
        let connection = NSXPCConnection(machServiceName: args[1], options: [])
        guard IOSurfaceIdentity.pin(connection, cdhash: hash) else { return EXIT_FAILURE }
        connection.remoteObjectInterface = IOSurfaceBrokerInterfaces.broker(); connection.resume()
        let result = IOSurfaceOneShot<Bool>()
        let remote = connection.remoteObjectProxyWithErrorHandler { _ in result.resolve(true) } as? IOSurfaceBrokerRPC
        remote?.get { endpoint in result.resolve(endpoint == nil) }
        let rejected = result.wait(seconds: 5) == true
        connection.invalidate()
        return rejected ? EXIT_SUCCESS : EXIT_FAILURE
    }
    /// Keep the authenticated direct connection for the full ControlV2 lifetime.
    static func connect(record: IOSurfaceRelayRecord, monitor: IOSurfaceDirectMonitor) -> NSXPCConnection? {
        if let crossService = record.testCrossService {
            guard crossService != record.service,
                  adversary(args: ["--iosurface-broker-adversary", crossService]) == EXIT_SUCCESS else { return nil }
            fputs("S10-17 RELAY CROSS-RUN GET REJECTED\n", stderr)
        }
        let broker = NSXPCConnection(machServiceName: record.service, options: [])
        guard IOSurfaceIdentity.pin(broker, cdhash: record.broker.cdhash) else { return nil }
        broker.remoteObjectInterface = IOSurfaceBrokerInterfaces.broker(); broker.resume()
        let getResult = IOSurfaceOneShot<NSXPCListenerEndpoint?>()
        let proxy = broker.remoteObjectProxyWithErrorHandler { _ in getResult.resolve(nil) } as? IOSurfaceBrokerRPC
        proxy?.get { getResult.resolve($0) }
        guard let response = getResult.wait(seconds: 5), let endpoint = response,
              record.broker.matches(broker) else { broker.invalidate(); return nil }
        broker.invalidate()
        let direct = NSXPCConnection(listenerEndpoint: endpoint)
        guard IOSurfaceIdentity.pin(direct, cdhash: record.app.cdhash),
              let helperNonce = IOSurfaceIdentity.random(32) else { direct.invalidate(); return nil }
        direct.remoteObjectInterface = IOSurfaceDirectInterface.make()
        direct.invalidationHandler = { monitor.lost() }
        direct.interruptionHandler = { monitor.lost() }
        direct.resume()
        let challenge = IOSurfaceOneShot<(Data?, Data?)>()
        let object = direct.remoteObjectProxyWithErrorHandler { _ in challenge.resolve((nil, nil)) } as? IOSurfaceDirectRPC
        object?.challenge(helperNonce) { challenge.resolve(($0, $1)) }
        guard let (appNonce, appMAC) = challenge.wait(seconds: 5),
              let appNonce, let appMAC, record.app.matches(direct),
              DispatchTime.now().uptimeNanoseconds < record.deadline,
              IOSurfaceAuth.verify(appMAC, capability: record.capability, role: "app", run: record.run,
                                   epoch: record.epoch, helperNonce: helperNonce, appNonce: appNonce),
              let helperMAC = IOSurfaceAuth.sign(capability: record.capability, role: "helper", run: record.run,
                                                  epoch: record.epoch, helperNonce: helperNonce, appNonce: appNonce) else {
            direct.invalidate(); return nil
        }
        let authentication = IOSurfaceOneShot<Bool>()
        object?.authenticate(helperMAC) { authentication.resolve($0) }
        guard authentication.wait(seconds: 5) == true else { direct.invalidate(); return nil }
        let ping = IOSurfaceOneShot<Bool>()
        object?.ping { ping.resolve($0) }
        guard ping.wait(seconds: 5) == true, monitor.isAlive() else { direct.invalidate(); return nil }
        return direct
    }
}

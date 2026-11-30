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
    private var endpoint: NSXPCListenerEndpoint?
    private var helperPID: pid_t?
    private var accepted: [NSXPCConnection] = []
    private let lock = NSLock()
    private var registered = false

    init(appPID: pid_t, euid: uid_t, asid: au_asid_t) {
        expectedAppPID = appPID; expectedEUID = euid; expectedASID = asid
    }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        guard connection.effectiveUserIdentifier == expectedEUID,
              connection.auditSessionIdentifier == expectedASID else { return false }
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
        guard args.count == 9, args[1] == "--service", args[3] == "--app-pid", args[5] == "--app-euid", args[7] == "--app-asid" else { return VMHostExitStatus.usage }
        // The service name is declared by the private LaunchAgent plist; serviceListener obtains it from launchd.
        guard let pid = pid_t(args[4]), pid > 0, let euid = uid_t(args[6]), let asid = au_asid_t(args[8]) else { return VMHostExitStatus.usage }
        _ = args[2]
        let listener = NSXPCListener(machServiceName: args[2])
        let broker = IOSurfaceBroker(appPID: pid, euid: euid, asid: asid)
        listener.delegate = broker
        listener.resume()
        dispatchMain()
    }
}

enum IOSurfaceBrokerClient {
    static func ping(service: String) -> Bool {
        let broker = NSXPCConnection(machServiceName: service, options: [])
        broker.remoteObjectInterface = IOSurfaceBrokerInterfaces.broker(); broker.resume()
        let getResult = IOSurfaceOneShot<NSXPCListenerEndpoint?>()
        let proxy = broker.remoteObjectProxyWithErrorHandler { _ in getResult.resolve(nil) } as? IOSurfaceBrokerRPC
        proxy?.get { getResult.resolve($0) }
        guard let response = getResult.wait(seconds: 5), let endpoint = response else { broker.invalidate(); return false }
        broker.invalidate()
        let direct = NSXPCConnection(listenerEndpoint: endpoint); direct.remoteObjectInterface = IOSurfaceDirectInterface.make(); direct.resume()
        let pingResult = IOSurfaceOneShot<Bool>()
        let directProxy = direct.remoteObjectProxyWithErrorHandler { _ in pingResult.resolve(false) } as? IOSurfaceDirectRPC
        directProxy?.ping { pingResult.resolve($0) }
        let ok = pingResult.wait(seconds: 5) ?? false
        direct.invalidate(); return ok
    }
}

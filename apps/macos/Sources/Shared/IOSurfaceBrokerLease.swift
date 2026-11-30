import Darwin
import Foundation

/// Transient per-run LaunchAgent lease for S10-17 Stage A.  No capability is
/// placed in its plist or arguments; this object is only the typed endpoint relay.
public final class IOSurfaceBrokerLease: NSObject, NSXPCListenerDelegate {
    public let service: String
    public let run: String
    public let epoch: UInt64 = 1
    private let appIdentity: IOSurfacePeerIdentity
    private let helperHash: Data
    private var capability: Data
    private var brokerIdentity: IOSurfacePeerIdentity?
    private var directClaimed = false
    private let deadline: UInt64
    private let directory: URL
    private let plist: URL
    private let listener = NSXPCListener.anonymous()
    private var accepted: [NSXPCConnection] = []
    private var expectedVMHostPID: pid_t?
    private let lock = NSLock()
    private var closed = false
    private var cleanupResult = false
    private let cleanupDone = DispatchGroup()
    private var cleanupStarted = false

    public init(vmhost: String) throws {
        let id = UUID().uuidString.lowercased().replacingOccurrences(of: "-", with: "")
        guard let executable = Bundle.main.executableURL?.path,
              let appHash = IOSurfaceIdentity.cdhash(path: executable),
              let vmhostHash = IOSurfaceIdentity.cdhash(path: vmhost),
              let asid = IOSurfaceIdentity.sessionID(),
              let secret = IOSurfaceIdentity.random(32) else { throw POSIXError(.EACCES) }
        appIdentity = IOSurfacePeerIdentity(pid: getpid(), euid: geteuid(), asid: asid, cdhash: appHash)
        helperHash = vmhostHash
        capability = secret
        deadline = DispatchTime.now().uptimeNanoseconds + 20_000_000_000
        run = UUID().uuidString
        service = "dev.opendesk.s10-17.\(getuid()).\(id)"
        directory = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("od-s10-17-\(id)", isDirectory: true)
        plist = directory.appendingPathComponent("agent.plist")
        super.init()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        do {
        var audit = auditinfo_addr()
        guard getaudit_addr(&audit, Int32(MemoryLayout<auditinfo_addr>.size)) == 0 else { throw POSIXError(.EIO) }
        let job: [String: Any] = ["Label": service, "MachServices": [service: true], "RunAtLoad": true,
                                  "KeepAlive": false, "LimitLoadToSessionType": "Aqua",
                                  "ProgramArguments": [vmhost, "--iosurface-broker", "--service", service,
                                                       "--app-pid", "\(getpid())", "--app-euid", "\(geteuid())",
                                                       "--app-asid", "\(audit.ai_asid)",
                                                       "--app-cdhash", appHash.map { String(format: "%02x", $0) }.joined(),
                                                       "--helper-cdhash", vmhostHash.map { String(format: "%02x", $0) }.joined()]]
        let data = try PropertyListSerialization.data(fromPropertyList: job, format: .xml, options: 0)
        try data.write(to: plist, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: plist.path)
        listener.delegate = self; listener.resume()
        try launchctl(["bootstrap", "gui/\(getuid())", plist.path])
        } catch {
            listener.invalidate()
            _ = try? launchctl(["bootout", "gui/\(getuid())/\(service)"])
            if (try? launchctlExit(["print", "gui/\(getuid())/\(service)"])) == 113 {
                try? FileManager.default.removeItem(at: directory)
            }
            closed = true
            throw error
        }
    }
    deinit { close() }
    public func register(vmhostPID: pid_t, timeout: TimeInterval = 5) -> Bool {
        lock.lock(); expectedVMHostPID = vmhostPID; lock.unlock()
        let connection = NSXPCConnection(machServiceName: service, options: [])
        guard IOSurfaceIdentity.pin(connection, cdhash: helperHash) else { return false }
        connection.remoteObjectInterface = IOSurfaceBrokerInterfaces.broker(); connection.resume()
        let result = IOSurfaceOneShot<Bool>()
        let proxy = connection.remoteObjectProxyWithErrorHandler { _ in result.resolve(false) } as? IOSurfaceBrokerRPC
        proxy?.register(listener.endpoint, vmhostPID: vmhostPID) { result.resolve($0) }
        let accepted = result.wait(seconds: timeout) ?? false
        let brokerPID = connection.processIdentifier
        let identity = IOSurfacePeerIdentity(pid: brokerPID, euid: appIdentity.euid, asid: appIdentity.asid, cdhash: helperHash)
        let valid = accepted && brokerPID > 0 && brokerPID != vmhostPID && identity.matches(connection)
        if valid { lock.lock(); brokerIdentity = identity; lock.unlock() }
        connection.invalidate(); return valid
    }
    /// A second copy of the signed helper is the wrong PID and must not GET the endpoint.
    public func probeWrongHelperPID(executable: String) -> Bool {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: executable)
        process.arguments = ["--iosurface-broker-adversary", service]
        process.standardOutput = FileHandle.nullDevice; process.standardError = FileHandle.nullDevice
        let done = DispatchSemaphore(value: 0)
        process.terminationHandler = { _ in done.signal() }
        do { try process.run() } catch { return false }
        guard done.wait(timeout: .now() + 7) == .success else {
            _ = kill(process.processIdentifier, SIGKILL); _ = done.wait(timeout: .now() + 1); return false
        }
        return process.terminationStatus == 0
    }
    public func bootstrapRecord(testCrossService: String? = nil) -> IOSurfaceRelayRecord? {
        lock.lock(); defer { lock.unlock() }
        guard !closed, let brokerIdentity else { return nil }
        return IOSurfaceRelayRecord(service: service, run: run, epoch: epoch, capability: capability,
                                    app: appIdentity, broker: brokerIdentity, deadline: deadline, testCrossService: testCrossService)
    }
    @discardableResult
    public func close() -> Bool {
        lock.lock()
        if closed {
            let wait = cleanupStarted
            lock.unlock()
            if wait { cleanupDone.wait() }
            lock.lock(); let result = cleanupResult; lock.unlock(); return result
        }
        cleanupStarted = true; cleanupDone.enter()
        closed = true
        IOSurfaceIdentity.erase(&capability)
        let connections = accepted
        accepted.removeAll()
        lock.unlock()
        connections.forEach {
            ($0.exportedObject as? IOSurfaceDirectService)?.close()
            $0.invalidate()
        }
        listener.invalidate()
        var ok = false
        do {
            try launchctl(["bootout", "gui/\(getuid())/\(service)"])
            ok = try launchctlExit(["print", "gui/\(getuid())/\(service)"]) == 113
        } catch { fputs("S10-17 broker cleanup failed: \(error)\n", stderr) }
        if ok { try? FileManager.default.removeItem(at: directory) }
        lock.lock(); cleanupResult = ok; lock.unlock()
        cleanupDone.leave()
        return ok
    }
    public func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        lock.lock()
        guard !closed, !directClaimed, connection.processIdentifier == expectedVMHostPID,
              connection.effectiveUserIdentifier == appIdentity.euid,
              connection.auditSessionIdentifier == appIdentity.asid,
              DispatchTime.now().uptimeNanoseconds < deadline,
              IOSurfaceIdentity.pin(connection, cdhash: helperHash) else { lock.unlock(); return false }
        directClaimed = true
        let service = IOSurfaceDirectService(capability: capability, run: run, epoch: epoch, deadline: deadline)
        connection.exportedInterface = IOSurfaceDirectInterface.make()
        connection.exportedObject = service
        connection.invalidationHandler = { [weak self, weak connection, weak service] in
            service?.close()
            guard let self, let connection else { return }
            self.lock.lock(); self.accepted.removeAll { $0 === connection }; let wasClosed = self.closed; self.lock.unlock()
            if !wasClosed { DispatchQueue.global().async { _ = self.close() } }
        }
        accepted.append(connection)
        connection.resume()
        lock.unlock()
        return true
    }
}
final class IOSurfaceDirectService: NSObject, IOSurfaceDirectRPC {
    private let lock = NSLock()
    private var capability: Data
    private let run: String
    private let epoch: UInt64
    private let deadline: UInt64
    private var helperNonce: Data?
    private var appNonce: Data?
    private var authenticated = false
    private var attempted = false
    init(capability: Data, run: String, epoch: UInt64, deadline: UInt64) {
        self.capability = capability; self.run = run; self.epoch = epoch; self.deadline = deadline
    }
    deinit { close() }
    func close() {
        lock.lock(); defer { lock.unlock() }
        IOSurfaceIdentity.erase(&capability)
        authenticated = false; attempted = true; helperNonce = nil; appNonce = nil
    }
    func challenge(_ nonce: Data, reply: @escaping (Data?, Data?) -> Void) {
        lock.lock(); defer { lock.unlock() }
        guard !attempted, DispatchTime.now().uptimeNanoseconds < deadline, nonce.count == 32,
              let fresh = IOSurfaceIdentity.random(32),
              let mac = IOSurfaceAuth.sign(capability: capability, role: "app", run: run, epoch: epoch,
                                           helperNonce: nonce, appNonce: fresh) else { reply(nil, nil); return }
        attempted = true; helperNonce = nonce; appNonce = fresh; reply(fresh, mac)
    }
    func authenticate(_ mac: Data, reply: @escaping (Bool) -> Void) {
        lock.lock(); defer { lock.unlock() }
        guard !authenticated, let helperNonce, let appNonce,
              DispatchTime.now().uptimeNanoseconds < deadline else { reply(false); return }
        self.helperNonce = nil; self.appNonce = nil
        authenticated = IOSurfaceAuth.verify(mac, capability: capability, role: "helper", run: run, epoch: epoch,
                                             helperNonce: helperNonce, appNonce: appNonce)
        reply(authenticated)
    }
    func ping(_ reply: @escaping (Bool) -> Void) {
        lock.lock(); let ok = authenticated; lock.unlock(); reply(ok)
    }
}

private func launchctl(_ arguments: [String]) throws {
    guard try launchctlExit(arguments) == 0 else { throw POSIXError(.EIO) }
}
private func launchctlExit(_ arguments: [String]) throws -> Int32 {
    let process = Process(); process.executableURL = URL(fileURLWithPath: "/bin/launchctl"); process.arguments = arguments
    process.standardOutput = FileHandle.nullDevice; process.standardError = FileHandle.nullDevice
    let done = DispatchSemaphore(value: 0)
    process.terminationHandler = { _ in done.signal() }
    try process.run()
    guard done.wait(timeout: .now() + 3) == .success else {
        _ = kill(process.processIdentifier, SIGKILL)
        _ = done.wait(timeout: .now() + 1)
        throw POSIXError(.ETIMEDOUT)
    }
    return process.terminationStatus
}

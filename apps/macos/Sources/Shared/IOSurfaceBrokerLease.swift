import Darwin
import Foundation
import IOSurface

public protocol IOSurfaceGPUReceiver: AnyObject {
    func install(_ descriptor: Data, surfaces: [IOSurface], reply: @escaping (Data) -> Void)
    func present(_ token: Data, reply: @escaping (Data) -> Void)
    func drain(_ snapshot: Data, reply: @escaping (Data) -> Void)
    func closePool(_ identity: Data, reply: @escaping (Data) -> Void)
    func close()
}

/// Transient per-run LaunchAgent lease for S10-17 Stage A.  No capability is
/// placed in its plist or arguments; this object is only the typed endpoint relay.
public final class IOSurfaceBrokerLease: NSObject, NSXPCListenerDelegate {
    public let service: String
    public let run: String
    public let epoch: UInt64 = 1
    private let appIdentity: IOSurfacePeerIdentity
    private let helperHash: Data
    private let testTimeout: String?
    private let testSurface: Bool
    private let testFramePool: Bool
    private let gpuFactory: ((UUID, UInt64, IOSurfaceGPUHelperRPC, @escaping () -> Void) -> IOSurfaceGPUReceiver)?
    private var capability: Data
    private var brokerIdentity: IOSurfacePeerIdentity?
    private var brokerConnection: NSXPCConnection?
    private var brokerLost = false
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

    public init(vmhost: String, testTimeout: String? = nil, testSurface: Bool = false, testFramePool: Bool = false,
                gpuFactory: ((UUID, UInt64, IOSurfaceGPUHelperRPC, @escaping () -> Void) -> IOSurfaceGPUReceiver)? = nil) throws {
        let id = UUID().uuidString.lowercased().replacingOccurrences(of: "-", with: "")
        guard let executable = Bundle.main.executableURL?.path,
              let appHash = IOSurfaceIdentity.cdhash(path: executable),
              let vmhostHash = IOSurfaceIdentity.cdhash(path: vmhost),
              let asid = IOSurfaceIdentity.sessionID(),
              let secret = IOSurfaceIdentity.random(32) else { throw POSIXError(.EACCES) }
        appIdentity = IOSurfacePeerIdentity(pid: getpid(), euid: geteuid(), asid: asid, cdhash: appHash)
        helperHash = vmhostHash
        self.testTimeout = testTimeout
        self.testSurface = testSurface
        self.testFramePool = testFramePool
        self.gpuFactory = gpuFactory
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
        var job: [String: Any] = ["Label": service, "MachServices": [service: true], "RunAtLoad": true,
                                  "KeepAlive": false, "LimitLoadToSessionType": "Aqua",
                                  "ProgramArguments": [vmhost, "--iosurface-broker", "--service", service,
                                                       "--app-pid", "\(getpid())", "--app-euid", "\(geteuid())",
                                                       "--app-asid", "\(audit.ai_asid)",
                                                       "--app-cdhash", appHash.map { String(format: "%02x", $0) }.joined(),
                                                       "--helper-cdhash", vmhostHash.map { String(format: "%02x", $0) }.joined()]]
        if testTimeout == "broker" {
            var arguments = job["ProgramArguments"] as! [String]
            arguments += ["--smoke-timeout", "broker"]
            job["ProgramArguments"] = arguments
        }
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
    public func register(vmhostPID: pid_t, timeout: TimeInterval = 5, testEndpoint: NSXPCListenerEndpoint? = nil) -> Bool {
        lock.lock(); expectedVMHostPID = vmhostPID; lock.unlock()
        let connection = NSXPCConnection(machServiceName: service, options: [])
        guard IOSurfaceIdentity.pin(connection, cdhash: helperHash) else { return false }
        let lost: () -> Void = { [weak self] in
            guard let self else { return }
            self.lock.lock(); self.brokerLost = true; let shouldClose = !self.closed && self.brokerConnection != nil; self.lock.unlock()
            if shouldClose { DispatchQueue.global().async { _ = self.close() } }
        }
        connection.interruptionHandler = lost
        connection.invalidationHandler = lost
        connection.remoteObjectInterface = IOSurfaceBrokerInterfaces.broker(); connection.resume()
        let result = IOSurfaceOneShot<Bool>()
        let proxy = connection.remoteObjectProxyWithErrorHandler { _ in result.resolve(false) } as? IOSurfaceBrokerRPC
        proxy?.register(testEndpoint ?? listener.endpoint, vmhostPID: vmhostPID) { result.resolve($0) }
        let accepted = result.wait(seconds: timeout) ?? false
        let brokerPID = connection.processIdentifier
        let identity = IOSurfacePeerIdentity(pid: brokerPID, euid: appIdentity.euid, asid: appIdentity.asid, cdhash: helperHash)
        lock.lock()
        let valid = accepted && brokerPID > 0 && brokerPID != vmhostPID && identity.matches(connection) && !brokerLost && !closed
        if valid { brokerIdentity = identity; brokerConnection = connection }
        lock.unlock()
        if !valid { connection.invalidate() }
        return valid
    }
    /// Only the private process smoke retains this object beyond listener closure.
    public func endpointForStaleSmoke() -> NSXPCListenerEndpoint { listener.endpoint }
    /// Explicitly controlled only by the private C2 process fixture.
    public func releaseFrameForTesting(slot: Int) -> Bool {
        lock.lock(); let service = accepted.first?.exportedObject as? IOSurfaceDirectService; lock.unlock()
        return service?.releaseFrameForTesting(slot: slot) ?? false
    }
    public func pendingFramesForTesting() -> Int {
        lock.lock(); let service = accepted.first?.exportedObject as? IOSurfaceDirectService; lock.unlock()
        return service?.pendingFramesForTesting() ?? 0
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
        let broker = brokerConnection
        brokerConnection = nil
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
        broker?.invalidate()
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
        if gpuFactory != nil { connection.remoteObjectInterface = IOSurfaceGPUInterfaces.helper() }
        let service = IOSurfaceDirectService(capability: capability, run: run, epoch: epoch, deadline: deadline,
                                             testTimeout: testTimeout == "direct", testSurface: testSurface,
                                             testFramePool: testFramePool, onPoolFailure: { [weak self] in
            DispatchQueue.global().async { _ = self?.close() }
        })
        if let factory = gpuFactory, let uuid = UUID(uuidString: run),
           let helper = connection.remoteObjectProxyWithErrorHandler({ [weak service] _ in service?.close() }) as? IOSurfaceGPUHelperRPC {
            service.gpuReceiver = factory(uuid, epoch, helper, { [weak service, weak self] in
                service?.close(); DispatchQueue.global().async { _ = self?.close() }
            })
        }
        connection.exportedInterface = gpuFactory == nil ? IOSurfaceDirectInterface.make() : IOSurfaceGPUInterfaces.app()
        connection.exportedObject = service
        let lost: () -> Void = { [weak self, weak connection, weak service] in
            service?.close()
            guard let self, let connection else { return }
            self.lock.lock(); self.accepted.removeAll { $0 === connection }; let wasClosed = self.closed; self.lock.unlock()
            connection.invalidate()
            if !wasClosed { DispatchQueue.global().async { _ = self.close() } }
        }
        connection.invalidationHandler = lost
        connection.interruptionHandler = lost
        accepted.append(connection)
        connection.resume()
        lock.unlock()
        return true
    }
}
final class IOSurfaceDirectService: NSObject, IOSurfaceGPUAppRPC {
    private let lock = NSLock()
    private var capability: Data
    private let run: String
    private let epoch: UInt64
    private let deadline: UInt64
    private var helperNonce: Data?
    private var appNonce: Data?
    private var authenticated = false
    private var attempted = false
    private let testTimeout: Bool
    private let testSurface: Bool
    private var heldSurface: IOSurface?
    private var surfaceStage = 0
    private var surfaceReleased = false
    private var surfaceID: UInt32?
    private var surfaceImports = 0
    private var surfaceDrops = 0
    private var frameReceiver: IOSurfaceFrameReceiver?
    var gpuReceiver: IOSurfaceGPUReceiver?
    private let onPoolFailure: () -> Void
    init(capability: Data, run: String, epoch: UInt64, deadline: UInt64, testTimeout: Bool = false, testSurface: Bool = false,
         testFramePool: Bool = false, onPoolFailure: @escaping () -> Void = {}) {
        self.capability = capability; self.run = run; self.epoch = epoch; self.deadline = deadline; self.testTimeout = testTimeout
        self.testSurface = testSurface
        self.onPoolFailure = onPoolFailure
        super.init()
        if testFramePool, let uuid = UUID(uuidString: run) {
            frameReceiver = IOSurfaceFrameReceiver(run: uuid, epoch: epoch, onFailure: { [weak self] in
                self?.close(); onPoolFailure()
            })
        }
    }
    deinit { close() }
    func close() {
        lock.lock()
        IOSurfaceIdentity.erase(&capability)
        frameReceiver?.close(); frameReceiver = nil
        let gpu = gpuReceiver; gpuReceiver = nil
        if heldSurface != nil { heldSurface = nil; surfaceDrops += 1 }
        if testSurface && surfaceImports > 0 && surfaceStage != 3 {
            fputs("SURFACE APP_CLOSE IMPORTS=\(surfaceImports) DROPS=\(surfaceDrops) TEXTURES=0\n", stderr)
        }
        authenticated = false; attempted = true; helperNonce = nil; appNonce = nil
        lock.unlock(); gpu?.close()
    }
    func challenge(_ nonce: Data, reply: @escaping (Data?, Data?) -> Void) {
        if testTimeout { return }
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
    func offerSurface(_ surfaces: [IOSurface], generation: Int, reply: @escaping (Bool) -> Void) {
        lock.lock(); defer { lock.unlock() }
        guard authenticated, testSurface, surfaces.count == 1, generation == surfaceStage + 1,
              generation != 2 || surfaceReleased,
              generation <= 2, let surface = surfaces.first,
              generation == 1 || surfaceID == IOSurfaceGetID(surface as IOSurfaceRef),
              IOSurfaceTransferProof.digest(surface) == IOSurfaceTransferProof.hashes[generation - 1] else { reply(false); return }
        if heldSurface != nil { heldSurface = nil; surfaceDrops += 1 }
        heldSurface = surface; surfaceImports += 1; surfaceID = IOSurfaceGetID(surface as IOSurfaceRef); surfaceStage = generation
        reply(true)
    }
    func releaseSurface(reply: @escaping ([IOSurface]) -> Void) {
        lock.lock(); defer { lock.unlock() }
        guard authenticated, testSurface, surfaceStage == 1, !surfaceReleased, let surface = heldSurface,
              IOSurfaceTransferProof.digest(surface) == IOSurfaceTransferProof.hashes[0] else { reply([]); return }
        surfaceReleased = true; reply([surface])
    }
    func finishSurface(reply: @escaping (Bool) -> Void) {
        lock.lock(); defer { lock.unlock() }
        guard authenticated, testSurface, surfaceStage == 2, let surface = heldSurface,
              IOSurfaceTransferProof.digest(surface) == IOSurfaceTransferProof.hashes[1] else { reply(false); return }
        heldSurface = nil; surfaceDrops += 1; surfaceStage = 3
        fputs("SURFACE APP_IMPORTS=\(surfaceImports) APP_DROPS=\(surfaceDrops) TEXTURES=0\n", stderr)
        reply(surfaceImports == 2 && surfaceDrops == 2)
    }
    private func authorizedFrameReceiver() -> IOSurfaceFrameReceiver? {
        lock.lock(); defer { lock.unlock() }; return authenticated ? frameReceiver : nil
    }
    private func authorizedGPUReceiver() -> IOSurfaceGPUReceiver? {
        lock.lock(); defer { lock.unlock() }; return authenticated ? gpuReceiver : nil
    }
    func installPool(_ descriptor: Data, surfaces: [IOSurface], reply: @escaping (Data) -> Void) {
        if let gpu = authorizedGPUReceiver() { gpu.install(descriptor, surfaces: surfaces, reply: reply); return }
        guard let receiver = authorizedFrameReceiver() else { close(); reply(Data()); onPoolFailure(); return }
        receiver.install(descriptor, surfaces: surfaces, reply: reply)
    }
    func present(_ token: Data, reply: @escaping (Data) -> Void) {
        if let gpu = authorizedGPUReceiver() { gpu.present(token, reply: reply); return }
        guard let receiver = authorizedFrameReceiver() else { close(); reply(Data()); onPoolFailure(); return }
        receiver.present(token, reply: reply)
    }
    func closePool(_ identity: Data, reply: @escaping (Data) -> Void) {
        if let gpu = authorizedGPUReceiver() { gpu.closePool(identity, reply: reply); return }
        guard let receiver = authorizedFrameReceiver() else { close(); reply(Data()); onPoolFailure(); return }
        receiver.closePool(identity, reply: reply)
    }
    func drainPool(_ snapshot: Data, reply: @escaping (Data) -> Void) {
        guard let gpu = authorizedGPUReceiver() else { close(); reply(Data()); onPoolFailure(); return }
        gpu.drain(snapshot, reply: reply)
    }
    func releaseFrameForTesting(slot: Int) -> Bool { authorizedFrameReceiver()?.release(slot: slot) ?? false }
    func pendingFramesForTesting() -> Int { authorizedFrameReceiver()?.pendingMask() ?? 0 }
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

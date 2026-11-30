import Darwin
import Foundation

/// Transient per-run LaunchAgent lease for S10-17 Stage A.  No capability is
/// placed in its plist or arguments; this object is only the typed endpoint relay.
public final class IOSurfaceBrokerLease: NSObject, NSXPCListenerDelegate {
    public let service: String
    public let run: String
    public let epoch: UInt64 = 1
    private let directory: URL
    private let plist: URL
    private let listener = NSXPCListener.anonymous()
    private var accepted: [NSXPCConnection] = []
    private var expectedVMHostPID: pid_t?
    private let lock = NSLock()
    private var closed = false
    private var cleanupResult = false

    public init(vmhost: String) throws {
        let id = UUID().uuidString.lowercased().replacingOccurrences(of: "-", with: "")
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
                                                       "--app-asid", "\(audit.ai_asid)"]]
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
        connection.remoteObjectInterface = IOSurfaceBrokerInterfaces.broker(); connection.resume()
        let result = IOSurfaceOneShot<Bool>()
        let proxy = connection.remoteObjectProxyWithErrorHandler { _ in result.resolve(false) } as? IOSurfaceBrokerRPC
        proxy?.register(listener.endpoint, vmhostPID: vmhostPID) { result.resolve($0) }
        let accepted = result.wait(seconds: timeout) ?? false
        connection.invalidate(); return accepted
    }
    @discardableResult
    public func close() -> Bool {
        lock.lock()
        guard !closed else { let result = cleanupResult; lock.unlock(); return result }
        closed = true
        let connections = accepted
        accepted.removeAll()
        lock.unlock()
        connections.forEach { $0.invalidate() }
        listener.invalidate()
        var ok = false
        do {
            try launchctl(["bootout", "gui/\(getuid())/\(service)"])
            ok = try launchctlExit(["print", "gui/\(getuid())/\(service)"]) == 113
        } catch { fputs("S10-17 broker cleanup failed: \(error)\n", stderr) }
        if ok { try? FileManager.default.removeItem(at: directory) }
        lock.lock(); cleanupResult = ok; lock.unlock()
        return ok
    }
    public func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        lock.lock()
        guard !closed, connection.processIdentifier == expectedVMHostPID else { lock.unlock(); return false }
        accepted.append(connection)
        lock.unlock()
        connection.exportedInterface = IOSurfaceDirectInterface.make()
        connection.exportedObject = IOSurfaceDirectService()
        connection.invalidationHandler = { [weak self, weak connection] in
            guard let self, let connection else { return }
            self.lock.lock(); self.accepted.removeAll { $0 === connection }; self.lock.unlock()
        }
        connection.resume(); return true
    }
}
private final class IOSurfaceDirectService: NSObject, IOSurfaceDirectRPC { func ping(_ reply: @escaping (Bool) -> Void) { reply(true) } }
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
